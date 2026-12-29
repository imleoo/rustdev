//! 工作台：项目、文件树、打开的文件与 diff、Git 改动。只读，不含任何绘制代码。
//!
//! 文件读取沿用宿主机给手机用的那套检查（`files::safe_join`、敏感文件名过滤、读取上限）；
//! Git 调用走 `rd_host::git`（关掉了外部 diff、fsmonitor 等会执行仓库里命令的入口）。

use crate::{
    git_write::{self, PushPlan},
    highlight::{self, Run},
    live::{self, LiveHighlight},
    Notify,
};
use rd_core::proto::DirEntry;
use rd_host::{
    files::{self, Access},
    git::{self, Change},
    projects::{Project, ProjectRegistry, SavedProject},
    workspace::{is_workspace_file, ProjectRoots},
};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    path::PathBuf,
    sync::{
        mpsc::{channel, Receiver},
        Arc,
    },
    time::{Duration, Instant, SystemTime},
};

mod format;
pub use format::FormatOutcome;
use format::FormatState;
mod source;
pub use source::{RemoteCmd, RemoteContent, RemoteEvent};
use source::{RemoteOp, RemoteSource};

const GIT_POLL: Duration = Duration::from_secs(3);
const FILE_POLL: Duration = Duration::from_secs(1);

/// 后台高亮结果；内容已过期时为 `None`。
type HighlightResult = Option<Vec<Vec<Run>>>;
/// 一次 Git 轮询的结果：改动列表与分支信息。
type GitPoll = (
    Result<Vec<Change>, String>,
    git::Info,
    HashSet<String>,
    Option<Vec<git::Branch>>,
);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    Files,
    Git,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TabKind {
    File,
    Diff { staged: bool },
}

/// 状态字母的颜色类别，由各界面映射成自己的颜色。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Modified,
    Added,
    Deleted,
    Renamed,
    Conflict,
}

/// 保存文件时写的同目录临时文件（`rd_host::files` 先写它再改名）。它只存在几毫秒，
/// 不能出现在文件树和改动列表里，否则恰好赶上刷新时用户会对一个马上消失的文件执行暂存。
pub fn is_transient(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.starts_with(".rd-write-") && name.ends_with(".tmp")
}

/// 一行文件树。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeRow {
    pub rel: String,
    pub name: String,
    pub depth: usize,
    pub is_dir: bool,
    pub expanded: bool,
    /// 文件的 Git 状态；目录里有改动时 `dirty` 为真
    pub status: Option<(char, Tone)>,
    pub dirty: bool,
    /// 被 `.gitignore` 等忽略规则排除（忽略目录里的内容同样算）
    pub ignored: bool,
}

/// 正在编辑的文件。`text` 是编辑缓冲（统一用 `\n` 换行），桌面界面直接绑定它；
/// 控制台界面自己维护光标，保存前把内容写回 `text`。
pub struct EditState {
    pub text: String,
    orig: String,
    base_rev: String,
    crlf: bool,
    /// 有未保存的修改时，文件在磁盘上又被别处改过（例如 AI 在写）；保存时会报冲突
    pub changed_on_disk: bool,
    /// 缓冲每被磁盘内容整体替换一次加一；自带编辑缓冲的界面（TUI）据此重建
    disk_generation: u64,
    /// 编辑缓冲的实时语法高亮。缓冲变了，界面调用 `live.on_change(行)`
    pub live: LiveHighlight,
    /// 撤销栈：每项是改动前的（文本，光标区间，字符下标）。切走再回来仍能撤销。
    undo: Vec<(String, Option<(usize, usize)>)>,
    /// 重做栈：撤销后被改掉的内容，按时间序
    redo: Vec<(String, Option<(usize, usize)>)>,
    /// 上次记录时间：连续敲键在窗口期内合并成一条撤销
    last_record: Option<Instant>,
}

/// 连续打字合并成一条撤销记录的时间窗
const TYPE_GROUP: Duration = Duration::from_millis(500);
/// 撤销栈上限
const MAX_UNDO: usize = 200;

impl EditState {
    /// 从磁盘内容起一份编辑缓冲（远程文件编辑用）：缓冲统一 `\n` 换行，写回时按原来的换行风格。
    pub fn open(rel: &str, source: &str, base_rev: &str) -> Self {
        let crlf = source.contains("\r\n");
        let text = source.replace("\r\n", "\n");
        let live = LiveHighlight::new(rel, text.split('\n').map(str::to_string).collect(), None);
        Self {
            orig: text.clone(),
            text,
            base_rev: base_rev.to_string(),
            crlf,
            changed_on_disk: false,
            disk_generation: 0,
            live,
            undo: Vec::new(),
            redo: Vec::new(),
            last_record: None,
        }
    }

    pub fn disk_generation(&self) -> u64 {
        self.disk_generation
    }

    /// 读到了磁盘上现在的内容：缓冲里没有未保存的修改就直接换成它，否则保留缓冲、只标记冲突。
    /// 返回缓冲是否和这份磁盘内容一致（可以据此更新查看用的内容）。
    fn sync_disk(&mut self, disk: &str, rev: &str) -> bool {
        if rev == self.base_rev {
            self.changed_on_disk = false; // 只是时间戳变了，内容没变
            return true;
        }
        if self.dirty() {
            self.changed_on_disk = true;
            return false;
        }
        self.crlf = disk.contains("\r\n");
        self.text = disk.replace("\r\n", "\n");
        self.orig = self.text.clone();
        self.base_rev = rev.to_string();
        self.changed_on_disk = false;
        // 旧的撤销记录是相对旧内容的，留着会让一次撤销把别处的改动整个抹掉
        self.undo.clear();
        self.redo.clear();
        self.last_record = None;
        self.disk_generation += 1;
        self.live
            .on_change(self.text.split('\n').map(str::to_string).collect());
        true
    }

    /// 写回磁盘的内容。
    pub fn disk_text(&self) -> String {
        if self.crlf {
            self.text.replace('\n', "\r\n")
        } else {
            self.text.clone()
        }
    }

    /// 保存时用的基础版本号。
    pub fn base_rev(&self) -> &str {
        &self.base_rev
    }

    /// 磁盘上现在是 `disk`（版本 `rev`）：之后的“未保存”以它为准。
    pub fn saved(&mut self, disk: &str, rev: &str) {
        self.orig = disk.replace("\r\n", "\n");
        self.base_rev = rev.to_string();
        self.changed_on_disk = false;
    }

    pub fn dirty(&self) -> bool {
        self.text != self.orig
    }

    /// 界面检测到文本发生变化后调用：`before` 是改动前的文本，`cursor` 是改动前的光标区间（字符下标）。
    /// `coalesce` 为真且距上次记录很近时合并进上一条（连续打字只占一条撤销）；粘贴、缩进等大改动单独成条并清空重做栈。
    pub fn record(&mut self, before: String, cursor: Option<(usize, usize)>, coalesce: bool) {
        if coalesce && self.last_record.is_some_and(|t| t.elapsed() < TYPE_GROUP) {
            self.last_record = Some(Instant::now());
            return;
        }
        self.last_record = Some(Instant::now());
        // 与栈顶相同的快照不重复压栈（例如重做后又立刻记录同一状态），避免多出一次空撤销
        if self.undo.last().is_some_and(|(t, _)| *t == before) {
            return;
        }
        self.undo.push((before, cursor));
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// 把这些字节范围（从左到右、互不重叠）换成 `with`，整体记一步撤销。返回实际换了几处。
    pub fn replace_ranges(&mut self, ranges: &[std::ops::Range<usize>], with: &str) -> usize {
        let before = self.text.clone();
        let mut count = 0;
        // 从后往前换，前面的下标不受影响
        for r in ranges.iter().rev() {
            if self.text.get(r.clone()).is_some() {
                self.text.replace_range(r.clone(), with);
                count += 1;
            }
        }
        if self.text != before {
            self.record(before, None, false);
        }
        count
    }

    /// 回到上一条记录之前的文本；返回（新文本，需恢复的光标）。撤销后内容可重做。
    pub fn undo(
        &mut self,
        cursor: Option<(usize, usize)>,
    ) -> Option<(String, Option<(usize, usize)>)> {
        let (text, at) = self.undo.pop()?;
        self.redo
            .push((std::mem::replace(&mut self.text, text), cursor));
        self.last_record = None;
        Some((self.text.clone(), at))
    }

    /// 取消最近一次撤销。
    pub fn redo(
        &mut self,
        cursor: Option<(usize, usize)>,
    ) -> Option<(String, Option<(usize, usize)>)> {
        let (text, at) = self.redo.pop()?;
        self.undo
            .push((std::mem::replace(&mut self.text, text), cursor));
        self.last_record = None;
        Some((self.text.clone(), at))
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SaveResult {
    Saved,
    /// 远程项目：写入已经发出，结果稍后到达
    Pending,
    /// 文件在磁盘上已经不是打开时的内容：可以覆盖，或放弃修改重新载入
    Conflict,
    Error(String),
}

/// 一次 Git 写操作的结果，界面显示 `output`（git 与钩子的原始输出）。
#[derive(Clone, Debug)]
pub struct OpResult {
    pub title: String,
    pub ok: bool,
    pub output: String,
}

enum CommitBaseState {
    Reading(Receiver<Option<git_write::CommitBase>>),
    Ready(git_write::CommitBase),
    /// 读不出来：不绑定
    Unbound,
}

pub enum PlanState {
    Idle,
    Loading,
    Ready(PushPlan),
    Failed(String),
}

pub struct Tab {
    pub kind: TabKind,
    /// 相对项目根目录
    pub rel: String,
    /// 是否临时预览标签（单击打开复用，双击或首次编辑固定）
    pub preview: bool,
    /// 请求跳转到的 1-based 行号（由界面消费后清空）
    pub goto_line: Option<usize>,
    /// 切换项目后要恢复的（光标区间，纵向滚动偏移）；界面消费一次后置空
    pub restore_view: Option<(Option<(usize, usize)>, f32)>,
    pub lines: Vec<String>,
    /// 读取失败、二进制、被截断等提示
    pub note: Option<String>,
    /// 每行的高亮段，与 `lines` 逐行对应；还没算完或没有语法时为空（按纯文本显示）
    pub hl: Vec<Vec<Run>>,
    /// 完整内容的 SHA-256；二进制或被截断时为空，表示不可编辑
    rev: String,
    /// 可编辑文件的原文（含原来的换行），不可编辑时为 `None`
    source: Option<String>,
    pub edit: Option<EditState>,
    mtime: Option<SystemTime>,
    git_version: u64,
    pending: Option<Receiver<Result<(String, bool), String>>>,
    /// 内容每变一次加一，高亮结果只在代数一致时采用
    generation: u64,
    hl_dirty: bool,
    hl_pending: Option<(u64, Receiver<HighlightResult>)>,
}

impl Tab {
    /// 换内容。没变的行沿用旧的高亮（文件被连续改写时不会先闪成纯文本），新的高亮在后台重算。
    fn set_lines(&mut self, new: Vec<String>) {
        let old = std::mem::take(&mut self.lines);
        let old_hl = std::mem::take(&mut self.hl);
        if !new.is_empty() {
            self.hl = live::remap(&old, &old_hl, &new);
        }
        if old != new {
            self.generation += 1;
            self.hl_dirty = true;
        }
        self.lines = new;
    }

    /// 收后台高亮结果；有新内容且没有在算时再开一个任务（同一时间最多一个）。
    fn poll_highlight(&mut self, notify: &Notify) {
        if let Some((generation, rx)) = &self.hl_pending {
            match rx.try_recv() {
                Ok(res) => {
                    let generation = *generation;
                    self.hl_pending = None;
                    if generation == self.generation {
                        if let Some(h) = res {
                            self.hl = h;
                        }
                    } else {
                        self.hl_dirty = true; // 算的时候内容又变了，再算一次
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.hl_pending = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.hl_dirty && self.hl_pending.is_none() {
            self.hl_dirty = false;
            if self.lines.is_empty() || !highlight::supported(&self.rel) {
                return;
            }
            let (rel, lines, diff, generation) = (
                self.rel.clone(),
                self.lines.clone(),
                matches!(self.kind, TabKind::Diff { .. }),
                self.generation,
            );
            let (tx, rx) = channel();
            let notify = notify.clone();
            std::thread::spawn(move || {
                let _ = tx.send(highlight::highlight(&rel, &lines, diff));
                notify();
            });
            self.hl_pending = Some((generation, rx));
        }
    }

    /// 原文的换行符：`LF` 或 `CRLF`；不是文本文件时 `None`。
    pub fn eol(&self) -> Option<&'static str> {
        self.source
            .as_ref()
            .map(|s| if s.contains("\r\n") { "CRLF" } else { "LF" })
    }

    pub fn editable(&self) -> bool {
        self.kind == TabKind::File && self.source.is_some() && !self.rev.is_empty()
    }

    pub fn title(&self) -> String {
        let name = self.rel.rsplit('/').next().unwrap_or(&self.rel);
        if self.rel.is_empty() {
            return "All Changes".into();
        }
        match self.kind {
            TabKind::File if self.edit.as_ref().is_some_and(EditState::dirty) => {
                format!("● {name}")
            }
            TabKind::File => name.to_string(),
            TabKind::Diff { staged } => {
                format!("{name} ({})", if staged { "Staged" } else { "Diff" })
            }
        }
    }
}

#[derive(Default)]
struct GitState {
    changes: Vec<Change>,
    /// `git::ignored` 的结果：目录项带结尾的 `/`
    ignored: HashSet<String>,
    branch: Option<String>,
    /// 只在界面要看时读（`want_branches`）
    branches: Vec<git::Branch>,
    error: Option<String>,
    version: u64,
    last_poll: Option<Instant>,
    inflight: Option<(PathBuf, Receiver<GitPoll>)>,
}

/// 项目内容全局搜索命中。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub rel: String,
    pub line: usize,
    pub text: String,
}

impl From<rd_core::proto::SearchHit> for SearchHit {
    fn from(h: rd_core::proto::SearchHit) -> Self {
        Self {
            rel: h.rel,
            line: h.line as usize,
            text: h.text,
        }
    }
}

/// 解析快速打开输入里的 `path:line`（例如 `src/app.rs:215`）。
pub fn parse_quick_query(raw: &str) -> (&str, Option<usize>) {
    let s = raw.trim();
    if let Some((head, tail)) = s.rsplit_once(':') {
        if !head.is_empty() {
            if let Ok(line) = tail.parse::<usize>() {
                if line > 0 {
                    return (head, Some(line));
                }
            }
        }
    }
    (s, None)
}

/// 拆出编译器与测试输出里常见的 `path:行` 与 `path:行:列`，返回路径和行号（列号丢弃）。
pub fn split_loc(token: &str) -> (&str, Option<usize>) {
    let mut rest = token;
    let mut nums: Vec<Option<usize>> = Vec::new();
    while nums.len() < 2 {
        match rest.rsplit_once(':') {
            Some((head, tail))
                if !head.is_empty()
                    && !tail.is_empty()
                    && tail.bytes().all(|b| b.is_ascii_digit()) =>
            {
                nums.push(tail.parse().ok());
                rest = head;
            }
            _ => break,
        }
    }
    // 最后压入的是最左边的数字，即行号
    (rest, nums.last().copied().flatten().filter(|&n| n > 0))
}

/// 终端里点到的路径对应到哪个项目文件。
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PathResolution {
    /// 唯一确定，值为项目内相对路径
    Open(String),
    /// 只能按文件名后缀猜，交给用户选
    Candidates(Vec<String>),
    /// 项目内没有这个文件
    NotFound,
    /// 绝对路径落在项目外，不自动打开
    Outside,
}

/// 词法归一：去掉 `.`、折叠 `..`，退出基准目录时返回 `None`。
fn join_norm(base: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = base.split('/').filter(|c| !c.is_empty()).collect();
    for c in rel.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            c => parts.push(c),
        }
    }
    Some(parts.join("/"))
}

/// 把终端输出里的路径文本解析成项目内文件。
/// 顺序：绝对路径按项目前缀折回相对路径 → 会话启动目录 → 项目根 → 按文件名后缀在索引里找。
/// 所有结果都要再过 `safe_join`，敏感文件与越界路径不会被打开。
pub fn resolve_terminal_path(
    project_dir: &std::path::Path,
    session_cwd: Option<&std::path::Path>,
    index: &[String],
    raw: &str,
) -> PathResolution {
    let roots = ProjectRoots::single(project_dir.to_path_buf());
    resolve_in_roots(&roots, session_cwd, index, raw)
}

/// [`resolve_terminal_path`] 的多根版本：结果是虚拟路径。
fn resolve_in_roots(
    roots: &ProjectRoots,
    session_cwd: Option<&std::path::Path>,
    index: &[String],
    raw: &str,
) -> PathResolution {
    use std::path::Path;
    let mut s = raw.trim().replace('\\', "/");
    if let Some(r) = s.strip_prefix("file://") {
        s = r.to_string();
    }
    while let Some(r) = s.strip_prefix("./") {
        s = r.to_string();
    }
    if s.is_empty() {
        return PathResolution::NotFound;
    }
    let usable = |rel: &str| {
        !rel.is_empty()
            && roots
                .resolve_as(Access::Owner, rel)
                .is_ok_and(|p| p.is_file())
    };

    let is_abs =
        s.starts_with('/') || (s.len() >= 3 && s.as_bytes()[1] == b':' && s.as_bytes()[2] == b'/');
    if is_abs {
        return match roots.virtual_of(Path::new(&s)) {
            Some(r) if usable(&r) => PathResolution::Open(r),
            Some(_) => PathResolution::NotFound,
            None => PathResolution::Outside,
        };
    }

    // 会话启动目录在项目里的位置；不在项目内时忽略
    let cwd_rel = session_cwd.and_then(|c| roots.virtual_of(c));
    let mut bases: Vec<String> = Vec::new();
    bases.extend(cwd_rel);
    if roots.is_workspace() {
        bases.extend(roots.all().iter().map(|r| r.name.clone()));
    } else if !bases.iter().any(|b| b.is_empty()) {
        bases.push(String::new());
    }
    for base in &bases {
        // 工作区里 `..` 要按磁盘上的位置算，虚拟路径里相邻的文件夹在磁盘上未必相邻
        let rel = if roots.is_workspace() {
            roots
                .absolute(base)
                .and_then(|d| d.join(&s).canonicalize().ok())
                .and_then(|p| roots.virtual_of(&p))
        } else {
            join_norm(base, &s)
        };
        if let Some(rel) = rel {
            if usable(&rel) {
                return PathResolution::Open(rel);
            }
        }
    }

    // 兜底：按文件名后缀在索引里找（git diff 的 a/ b/ 前缀、从子目录运行命令时都会走到这里）
    let comps: Vec<&str> = s
        .split('/')
        .filter(|c| !c.is_empty() && *c != "." && *c != "..")
        .collect();
    if comps.is_empty() {
        return PathResolution::NotFound;
    }
    // 先试完整后缀；git diff 的 a/ b/ 前缀只多试一次去掉首段，不逐级放宽以免误配同名文件
    let mut tails = vec![comps.join("/")];
    if comps.len() > 1 && matches!(comps[0], "a" | "b") {
        tails.push(comps[1..].join("/"));
    }
    let mut hits: Vec<String> = Vec::new();
    for tail in &tails {
        let suffix = format!("/{tail}");
        hits = index
            .iter()
            .filter(|e| *e == tail || e.ends_with(&suffix))
            .cloned()
            .collect();
        if !hits.is_empty() {
            break;
        }
    }
    hits.sort();
    hits.dedup();
    match hits.len() {
        0 => PathResolution::NotFound,
        1 if usable(&hits[0]) => PathResolution::Open(hits.remove(0)),
        1 => PathResolution::NotFound,
        _ => {
            hits.truncate(30);
            PathResolution::Candidates(hits)
        }
    }
}

/// 每个已打开项目自己的工作区状态。切换项目时整份移入/移出，不丢标签、撤销记录与 Git 状态。
struct WorkspaceState {
    expanded: HashSet<String>,
    listings: HashMap<String, Vec<DirEntry>>,
    git: GitState,
    tabs: Vec<Tab>,
    active: usize,
    last_file_poll: Instant,
    op: Option<(String, Receiver<OpResult>)>,
    last_op: Option<OpResult>,
    commits_made: u64,
    plan: PlanState,
    plan_rx: Option<Receiver<Result<PushPlan, String>>>,
    views: HashMap<String, (Option<(usize, usize)>, f32)>,
    file_index: Vec<String>,
    recent: Vec<String>,
    index_rx: Option<(PathBuf, Receiver<Vec<String>>)>,
}

pub struct Workbench {
    /// 最近一次保存冲突时的（项目, 文件, 磁盘版本）：随后的覆盖保存以它为基准。
    /// 带项目：另一个项目里同路径的文件保存成功，不能把这个项目的冲突依据清掉。
    conflict_seen: Option<(Option<String>, String, String)>,
    /// 正在跑自动保存（不是用户点的保存）：它遇到冲突不能更新 `conflict_seen`，
    /// 否则冲突框开着时磁盘又变了，下一轮自动保存就把用户没见过的新版本记成“看到的”
    autosaving: bool,
    notify: Notify,
    /// 与宿主机进程共享的项目注册表；打开/关闭目录后两边同时看到变化。
    registry: Arc<ProjectRegistry>,
    projects: Vec<Project>,
    selected: Option<usize>,
    active_id: Option<String>,
    // 当前激活项目的工作区字段（其余项目在 `inactive` 里）
    expanded: HashSet<String>,
    listings: HashMap<String, Vec<DirEntry>>,
    /// 分支列表展开着：git 轮询时顺带读分支
    want_branches: bool,
    git: GitState,
    tabs: Vec<Tab>,
    active: usize,
    last_file_poll: Instant,
    op: Option<(String, Receiver<OpResult>)>,
    pub last_op: Option<OpResult>,
    /// 提交成功的次数；界面据此清空提交说明输入框
    pub commits_made: u64,
    plan: PlanState,
    plan_rx: Option<Receiver<Result<PushPlan, String>>>,
    /// 用户打开“写提交说明”时看到的仓库状态（属于哪个项目、读出来没有）；提交只作用在它上面，见 `begin_commit`
    commit_base: Option<(Option<String>, CommitBaseState)>,
    /// 当前项目每个文件的（光标区间，滚动偏移）；切项目时随工作区保存
    views: HashMap<String, (Option<(usize, usize)>, f32)>,
    /// 当前项目异步扫描出的可见文件列表（用于快速打开与项目搜索）
    file_index: Vec<String>,
    /// 文件树发现条目增减，快速打开用的清单要重建
    index_stale: bool,
    /// 最近打开的文件（MRU，最多 20 条）；每个项目各自维护
    recent: Vec<String>,
    index_rx: Option<(PathBuf, Receiver<Vec<String>>)>,
    /// 其它已打开项目的完整工作区
    inactive: HashMap<String, WorkspaceState>,
    /// 提示文字的语言
    pub cjk: bool,
    /// 有值表示这是远程宿主机上的项目，读写走协议而不是本地磁盘
    remote: Option<Box<RemoteSource>>,
    /// 在途的格式化与它的结果
    format: FormatState,
}

/// 在后台线程里跑一个 async 任务（git 调用是 async 的，界面线程没有运行时）。
fn background<T: Send + 'static>(
    notify: &Notify,
    fut: impl Future<Output = T> + Send + 'static,
) -> Receiver<T> {
    let (tx, rx) = channel();
    let notify = notify.clone();
    std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            let _ = tx.send(rt.block_on(fut));
        }
        notify();
    });
    rx
}

/// 一条改动在某个分组里显示的状态字母与类别。
pub fn status_of(c: &Change, staged_view: bool) -> (char, Tone) {
    let ch = if c.conflicted() {
        '!'
    } else if c.untracked() {
        'U'
    } else if staged_view {
        c.index
    } else {
        c.worktree
    };
    let tone = match ch {
        'A' | 'U' => Tone::Added,
        'D' => Tone::Deleted,
        'R' | 'C' => Tone::Renamed,
        '!' => Tone::Conflict,
        _ => Tone::Modified,
    };
    (ch, tone)
}

impl Workbench {
    /// 用共享注册表创建；已保存的项目立即可切换。
    pub fn new(registry: Arc<ProjectRegistry>, cjk: bool, notify: Notify) -> Self {
        let projects = registry.list();
        let mut w = Self {
            notify,
            conflict_seen: None,
            autosaving: false,
            registry,
            projects,
            selected: None,
            active_id: None,
            expanded: HashSet::new(),
            listings: HashMap::new(),
            git: GitState::default(),
            want_branches: false,
            tabs: vec![],
            active: 0,
            last_file_poll: Instant::now(),
            op: None,
            last_op: None,
            commits_made: 0,
            plan: PlanState::Idle,
            plan_rx: None,
            commit_base: None,
            views: HashMap::new(),
            recent: Vec::new(),
            file_index: vec![],
            index_stale: false,
            index_rx: None,
            inactive: HashMap::new(),
            cjk,
            remote: None,
            format: FormatState::default(),
        };
        w.sync_projects();
        w
    }

    /// 每个目录作为一个打开项目（测试与简单工具使用）。
    pub fn with_dirs(dirs: Vec<PathBuf>, cjk: bool, notify: Notify) -> Self {
        Self::new(ProjectRegistry::from_dirs(&dirs), cjk, notify)
    }

    /// 切换界面语言。
    pub fn set_cjk(&mut self, cjk: bool) {
        self.cjk = cjk;
    }

    /// 界面用中文。
    pub fn cjk(&self) -> bool {
        self.cjk
    }

    pub fn t(&self, zh: &'static str, en: &'static str) -> &'static str {
        if self.cjk {
            zh
        } else {
            en
        }
    }

    /// 与宿主机共享的注册表，供打开/关闭项目后同步给界面。
    pub fn registry(&self) -> Arc<ProjectRegistry> {
        self.registry.clone()
    }

    pub fn saved_projects(&self) -> Vec<SavedProject> {
        self.registry.saved()
    }

    pub fn sync_projects(&mut self) {
        if self.remote.is_some() {
            return;
        }
        // 别处（手机、另一台桌面）可以随时关掉项目，而本机有未保存修改的项目不能因此丢工作区。
        // `tick` 里登记的保护只覆盖上一帧的状态，用户刚输入的第一处修改要靠这里兜住：
        // 把所有有未保存修改的项目一并交给注册表，在同一把锁里补回缺的并取列表，
        // 读列表之后再有项目被关掉也不会让这份列表缺项。
        let dirty: Vec<Project> = self
            .projects
            .iter()
            .filter(|p| self.project_has_unsaved(&p.id))
            .cloned()
            .collect();
        let list = if dirty.is_empty() {
            self.registry.list()
        } else {
            self.registry.restore_and_list(dirty)
        };
        if list == self.projects {
            if self.active_id.is_none() && !self.projects.is_empty() {
                self.select(Some(0));
            }
            return;
        }
        let active_id = self.active_id.clone();
        let ids: HashSet<String> = list.iter().map(|p| p.id.clone()).collect();
        self.projects = list;
        self.inactive.retain(|id, _| ids.contains(id));
        match active_id {
            Some(id) if ids.contains(&id) => {
                self.selected = self.projects.iter().position(|p| p.id == id);
            }
            Some(_) => {
                // 当前项目被关闭：丢掉它的工作区，切到剩下的第一个项目
                self.active_id = None;
                self.selected = None;
                self.clear_active();
                if !self.projects.is_empty() {
                    self.select(Some(0));
                }
            }
            None => {
                if !self.projects.is_empty() {
                    self.select(Some(0));
                } else {
                    self.selected = None;
                }
            }
        }
    }

    /// 打开一个目录并切换过去；已在列表里则直接聚焦已有项目。
    pub fn open_dir(&mut self, dir: &std::path::Path) -> anyhow::Result<Project> {
        let p = if is_workspace_file(dir) {
            self.registry.open_workspace(dir)?
        } else {
            self.registry.open(dir)?
        };
        self.sync_projects();
        if let Some(i) = self.projects.iter().position(|x| x.id == p.id) {
            self.select(Some(i));
        }
        Ok(p)
    }

    /// 关闭项目工作区（不结束会话）。调用方先处理未保存确认。
    pub fn close_project(&mut self, id: &str) -> Option<Project> {
        let p = self.registry.remove(id)?;
        // 本机主动关闭（调用方已经确认过未保存的修改）：丢掉工作区，免得 sync_projects 把有脏内容的项目当成“被别处关掉”而放回去
        self.inactive.remove(id);
        if self.active_id.as_deref() == Some(id) {
            self.clear_active();
        }
        self.sync_projects();
        Some(p)
    }

    /// 从注册表刷新项目列表（外部修改配置后调用）。
    pub fn reload_projects(&mut self) {
        self.sync_projects();
    }

    fn clear_active(&mut self) {
        self.expanded.clear();
        self.listings.clear();
        self.git = GitState::default();
        self.tabs.clear();
        self.active = 0;
        self.last_file_poll = Instant::now();
        self.op = None;
        self.last_op = None;
        self.commits_made = 0;
        self.plan = PlanState::Idle;
        self.plan_rx = None;
        self.views.clear();
        self.file_index.clear();
        self.recent.clear();
        self.index_rx = None;
    }

    fn take_workspace(&mut self) -> WorkspaceState {
        WorkspaceState {
            expanded: std::mem::take(&mut self.expanded),
            listings: std::mem::take(&mut self.listings),
            git: std::mem::take(&mut self.git),
            tabs: std::mem::take(&mut self.tabs),
            active: std::mem::replace(&mut self.active, 0),
            last_file_poll: std::mem::replace(&mut self.last_file_poll, Instant::now()),
            op: self.op.take(),
            last_op: self.last_op.take(),
            commits_made: std::mem::replace(&mut self.commits_made, 0),
            plan: std::mem::replace(&mut self.plan, PlanState::Idle),
            plan_rx: self.plan_rx.take(),
            views: std::mem::take(&mut self.views),
            file_index: std::mem::take(&mut self.file_index),
            recent: std::mem::take(&mut self.recent),
            index_rx: self.index_rx.take(),
        }
    }

    fn install_workspace(&mut self, ws: WorkspaceState) {
        self.expanded = ws.expanded;
        self.listings = ws.listings;
        self.git = ws.git;
        self.tabs = ws.tabs;
        self.active = ws.active;
        self.last_file_poll = ws.last_file_poll;
        self.op = ws.op;
        self.last_op = ws.last_op;
        self.commits_made = ws.commits_made;
        self.plan = ws.plan;
        self.plan_rx = ws.plan_rx;
        self.views = ws.views;
        self.file_index = ws.file_index;
        self.recent = ws.recent;
        self.index_rx = ws.index_rx;
        // 切回来时把上次记录的阅读位置交给编辑器消费一次
        for t in &mut self.tabs {
            if let Some(v) = self.views.get(&t.rel) {
                t.restore_view = Some(*v);
            }
        }
    }

    pub fn is_scanning(&self) -> bool {
        false
    }

    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub fn active_project_id(&self) -> Option<&str> {
        self.active_id.as_deref()
    }

    pub fn project_by_id(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    pub fn project_index(&self, id: &str) -> Option<usize> {
        self.projects.iter().position(|p| p.id == id)
    }

    /// 本机项目目录；远程项目恒为 `None`。
    pub fn project_dir(&self) -> Option<PathBuf> {
        if self.remote.is_some() {
            return None;
        }
        self.selected
            .and_then(|i| self.projects.get(i))
            .map(|p| p.dir().to_path_buf())
    }

    /// 本机当前项目的根；远程项目恒为 `None`。
    pub fn roots(&self) -> Option<&ProjectRoots> {
        if self.remote.is_some() {
            return None;
        }
        self.selected
            .and_then(|i| self.projects.get(i))
            .map(|p| &p.roots)
    }

    /// 项目内路径 ->（磁盘上的根目录，根内路径）。
    fn locate(&self, rel: &str) -> Result<(PathBuf, String), String> {
        let Some(roots) = self.roots() else {
            return Err(crate::lang::t("没有选择项目", "No project selected").into());
        };
        roots
            .locate_as(Access::Owner, rel)
            .map(|(dir, inner)| (dir.to_path_buf(), inner))
            .map_err(|e| crate::lang::error(&e))
    }

    /// 同 [`locate`](Self::locate)，用于增删改名：工作区的顶层和文件夹本身不能动。
    fn locate_entry(&self, rel: &str) -> Result<(PathBuf, String), String> {
        if self.roots().is_some_and(ProjectRoots::is_workspace)
            && !rel.trim_matches('/').contains('/')
        {
            return Err(crate::lang::t(
                "工作区顶层只放它的文件夹，这里不能新建、改名或删除",
                "The workspace top level only holds its folders; nothing can be created, renamed or deleted here",
            )
            .into());
        }
        self.locate(rel)
    }

    /// 文档预览用：读图片等资源的根目录，以及文档在这个根里的路径。
    pub fn preview_doc(&self, rel: &str) -> (Option<PathBuf>, String) {
        if self.remote.is_some() {
            return (self.preview_root(), rel.to_string());
        }
        match self.locate(rel) {
            Ok((dir, inner)) => (Some(dir), inner),
            Err(_) => (None, rel.to_string()),
        }
    }

    /// 切换激活项目：把当前工作区整份收进 `inactive`，换出目标工作区（没有就新建）。
    pub fn select(&mut self, idx: Option<usize>) {
        let new_idx = idx.filter(|i| *i < self.projects.len());
        let new_id = new_idx
            .and_then(|i| self.projects.get(i))
            .map(|p| p.id.clone());
        if new_id == self.active_id {
            self.selected = new_idx;
            return;
        }
        if let Some(old_id) = self.active_id.take() {
            let ws = self.take_workspace();
            self.inactive.insert(old_id, ws);
        }
        self.selected = new_idx;
        self.active_id = new_id;
        self.clear_active();
        let mut fresh = true;
        if let Some(id) = self.active_id.clone() {
            if let Some(ws) = self.inactive.remove(&id) {
                self.install_workspace(ws);
                fresh = false;
            }
            if fresh {
                self.start_file_index();
            }
        }
    }

    /// 项目里有没有打开着的编辑（哪怕还没改）。远程关闭项目要看它：编辑器开着的项目被别处关掉，
    /// 界面上的编辑缓冲就没有归属了（TUI 的缓冲不在工作台里，工作台自己看不出来）。
    pub fn project_is_editing(&self, id: &str) -> bool {
        if self.active_id.as_deref() == Some(id) {
            return self.tabs.iter().any(|t| t.edit.is_some());
        }
        self.inactive
            .get(id)
            .is_some_and(|ws| ws.tabs.iter().any(|t| t.edit.is_some()))
    }

    /// 当前项目（或指定项目）有没有未保存修改。
    pub fn project_has_unsaved(&self, id: &str) -> bool {
        if self.active_id.as_deref() == Some(id) {
            return self
                .tabs
                .iter()
                .any(|t| t.edit.as_ref().is_some_and(EditState::dirty));
        }
        self.inactive.get(id).is_some_and(|ws| {
            ws.tabs
                .iter()
                .any(|t| t.edit.as_ref().is_some_and(EditState::dirty))
        })
    }

    /// 刷新当前项目的文件树与文件索引。
    pub fn rescan(&mut self) {
        if self.remote.is_some() {
            self.git.last_poll = None;
            self.remote_rescan();
            return;
        }
        // 工作区文件可能改过：重新读一遍。读不出来时保留原来的根
        let workspace = self
            .selected
            .and_then(|i| self.projects.get(i))
            .filter(|p| p.roots.is_workspace())
            .map(|p| p.source.clone());
        if let Some(file) = workspace {
            let _ = self.registry.open_workspace(&file);
        }
        self.sync_projects();
        self.listings.clear();
        self.git.last_poll = None;
        self.last_file_poll = Instant::now() - FILE_POLL;
        self.file_index.clear();
        self.start_file_index();
    }

    /// 界面每帧回报当前编辑器的（光标区间，纵向滚动偏移）；切项目时随快照带走，切回来恢复。
    pub fn note_view(&mut self, rel: &str, cursor: Option<(usize, usize)>, scroll_y: f32) {
        self.views.insert(rel.to_string(), (cursor, scroll_y));
    }

    fn start_file_index(&mut self) {
        let (Some(dir), Some(roots)) = (self.project_dir(), self.roots().cloned()) else {
            return;
        };
        let (tx, rx) = channel();
        let notify = self.notify.clone();
        std::thread::spawn(move || {
            let _ = tx.send(roots.files(rd_host::search::FILE_LIMIT));
            notify();
        });
        self.index_rx = Some((dir, rx));
    }

    pub fn file_index(&self) -> &[String] {
        &self.file_index
    }

    /// 解析终端里点到的路径；`session_cwd` 是该会话的启动目录。
    pub fn resolve_terminal_path(
        &self,
        session_cwd: Option<&std::path::Path>,
        raw: &str,
    ) -> PathResolution {
        match self.roots() {
            Some(roots) => resolve_in_roots(roots, session_cwd, &self.file_index, raw),
            None => match &self.remote {
                Some(r) => source::resolve_in_index(
                    r.root(),
                    &session_cwd.map(|c| c.to_string_lossy()).unwrap_or_default(),
                    &self.file_index,
                    raw,
                ),
                None => PathResolution::NotFound,
            },
        }
    }

    /// 最近打开的文件（MRU，新的在前）。
    pub fn recent_files(&self) -> &[String] {
        &self.recent
    }

    /// 快速打开匹配：支持 `path:line`，按文件名精确 > 前缀 > 路径包含排序。
    /// 空查询先返回最近打开的文件，再按索引顺序补齐。
    pub fn search_files(&self, raw_query: &str, limit: usize) -> (Vec<String>, Option<usize>) {
        let (q_raw, line) = parse_quick_query(raw_query);
        let q = q_raw.to_lowercase();
        if q.is_empty() {
            let mut out = self.recent.clone();
            for rel in &self.file_index {
                if out.len() >= limit {
                    break;
                }
                let base = rel.rsplit('/').next().unwrap_or(rel);
                if matches!(base, ".DS_Store" | "Thumbs.db" | "desktop.ini") {
                    continue;
                }
                if !out.contains(rel) {
                    out.push(rel.clone());
                }
            }
            out.truncate(limit);
            return (out, line);
        }
        let mut scored: Vec<(u8, usize, &String)> = Vec::new();
        for rel in &self.file_index {
            let low = rel.to_lowercase();
            let base = low.rsplit('/').next().unwrap_or(&low);
            let rank = if q.is_empty() {
                2
            } else if base == q {
                0
            } else if base.starts_with(&q) {
                1
            } else if low.contains(&q) {
                2
            } else {
                continue;
            };
            scored.push((rank, rel.len(), rel));
        }
        scored.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(b.2)));
        let out = scored
            .into_iter()
            .take(limit)
            .map(|x| x.2.clone())
            .collect();
        (out, line)
    }

    /// 在当前项目已索引文本文件中搜索内容（大小写不敏感）。
    pub fn search_in_project(&mut self, query: &str, limit: usize) -> Vec<SearchHit> {
        if self.remote.is_some() {
            return self.remote_search(query, limit);
        }
        let Some(roots) = self.roots() else {
            return vec![];
        };
        roots
            .search(&self.file_index, query, limit)
            .into_iter()
            .map(SearchHit::from)
            .collect()
    }

    // ───────────── 刷新 ─────────────

    /// 每帧（或每个事件循环）调用：同步项目列表、定时刷新当前项目 git 状态、检查已打开文件是否被改动（AI 正在改文件时要能看到）。
    /// 非活动项目的完整状态保留在 `inactive`，不在这里高频轮询。
    pub fn tick(&mut self) {
        if self.remote.is_some() {
            self.poll_ops();
            self.poll_remote();
            self.reload_changed_tabs();
            self.poll_format();
            self.poll_tabs();
            return;
        }
        self.sync_projects();
        // 受保护：有未保存的修改、或者编辑器还开着（没改也算）——别处的关闭不能把它的工作区抽走
        let dirty: HashSet<String> = self
            .projects
            .iter()
            .filter(|p| self.project_has_unsaved(&p.id) || self.project_is_editing(&p.id))
            .map(|p| p.id.clone())
            .collect();
        self.registry.set_protected(dirty);
        if let Some((dir, rx)) = &self.index_rx {
            if let Ok(list) = rx.try_recv() {
                if self.project_dir().as_ref() == Some(dir) {
                    self.file_index = list;
                }
                self.index_rx = None;
            }
        }
        self.poll_ops();
        self.poll_format();
        self.poll_git();
        if self.last_file_poll.elapsed() >= FILE_POLL {
            self.last_file_poll = Instant::now();
            self.reload_changed_tabs();
            self.refresh_listings();
        }
        if self.index_stale && self.index_rx.is_none() {
            self.index_stale = false;
            self.start_file_index();
        }
        self.poll_tabs();
    }

    fn poll_tabs(&mut self) {
        for i in 0..self.tabs.len() {
            let Some(rx) = &self.tabs[i].pending else {
                continue;
            };
            let Ok(r) = rx.try_recv() else { continue };
            self.tabs[i].pending = None;
            self.apply_diff(i, r);
        }
        for tab in &mut self.tabs {
            tab.poll_highlight(&self.notify);
            if let Some(e) = &mut tab.edit {
                e.live.poll(&self.notify);
            }
        }
    }

    /// 把一份 diff（或读取错误）放进第 `i` 个标签。
    fn apply_diff(&mut self, i: usize, result: Result<(String, bool), String>) {
        let cjk = self.cjk;
        let Some(tab) = self.tabs.get_mut(i) else {
            return;
        };
        match result {
            Ok((text, truncated)) => {
                tab.set_lines(text.lines().map(|l| l.replace('\t', "    ")).collect());
                tab.note = if truncated {
                    Some(
                        if cjk {
                            "diff 太长，只显示了前面一部分"
                        } else {
                            "Diff is large; showing the first part"
                        }
                        .into(),
                    )
                } else if text.is_empty() {
                    Some(
                        if cjk {
                            "没有差异"
                        } else {
                            "No differences"
                        }
                        .into(),
                    )
                } else {
                    None
                };
            }
            Err(e) => {
                tab.set_lines(vec![]);
                tab.note = Some(e);
            }
        }
    }

    /// 编辑缓冲的高亮还在等重算：界面应缩短刷新间隔，让颜色尽快出现。
    pub fn wants_fast_tick(&self) -> bool {
        self.tabs
            .iter()
            .any(|t| t.edit.as_ref().is_some_and(|e| e.live.waiting()))
    }

    fn poll_git(&mut self) {
        let Some(dir) = self.project_dir() else {
            return;
        };
        if let Some((d, rx)) = &self.git.inflight {
            if let Ok((res, info, ignored, branches)) = rx.try_recv() {
                let same = *d == dir;
                self.git.inflight = None;
                if same {
                    self.git.branch = info.branch;
                    self.git.ignored = ignored;
                    if let Some(b) = branches {
                        self.git.branches = b;
                    }
                    match res {
                        Ok(mut c) => {
                            c.retain(|c| !is_transient(&c.path));
                            self.git.error = None;
                            if c != self.git.changes {
                                self.git.changes = c;
                                self.git.version += 1;
                            }
                        }
                        Err(e) => self.git.error = Some(e),
                    }
                }
            }
            return;
        }
        if self.git.last_poll.is_none_or(|t| t.elapsed() >= GIT_POLL) {
            self.git.last_poll = Some(Instant::now());
            let d = dir.clone();
            let Some(roots) = self.roots().cloned() else {
                return;
            };
            let want_branches = self.want_branches;
            let rx = background(&self.notify, async move {
                let info = git::info(&d).await;
                let branches = if want_branches {
                    // 读不出来和“没有分支”一样处理：原因已经由改动列表那一路报告
                    Some(git::branches(&d).await.unwrap_or_default())
                } else {
                    None
                };
                // 改动路径换成项目内路径，忽略清单合并所有文件夹
                let primary = roots.primary();
                let changes = git::changes(&d).await.map(|mut list| {
                    for c in &mut list {
                        c.path = roots.join(primary, &c.path);
                        c.orig = c.orig.take().map(|o| roots.join(primary, &o));
                    }
                    list
                });
                let mut ignored = HashSet::new();
                for r in roots.all() {
                    // 不是仓库时读不出来：当作没有忽略项，错误已经由改动列表那一路报告
                    let found = git::ignored(&r.dir).await.unwrap_or_default();
                    ignored.extend(found.into_iter().map(|p| roots.join(r, &p)));
                }
                (
                    changes.map_err(|e| crate::lang::error(&e)),
                    info,
                    ignored,
                    branches,
                )
            });
            self.git.inflight = Some((dir, rx));
        }
    }

    /// 立即重新读取 git 状态。
    pub fn refresh_git(&mut self) {
        self.git.last_poll = None;
    }

    fn mtime_of(&self, rel: &str) -> Option<SystemTime> {
        std::fs::metadata(self.roots()?.absolute(rel)?)
            .and_then(|m| m.modified())
            .ok()
    }

    fn reload_changed_tabs(&mut self) {
        for i in 0..self.tabs.len() {
            let (rel, kind, mt, gv) = {
                let t = &self.tabs[i];
                (t.rel.clone(), t.kind, t.mtime, t.git_version)
            };
            let stale = self.mtime_of(&rel) != mt
                || (matches!(kind, TabKind::Diff { .. }) && gv != self.git.version);
            if self.tabs[i].edit.is_some() {
                if stale {
                    self.reload_edited_tab(i);
                }
                continue;
            }
            if stale && self.tabs[i].pending.is_none() {
                self.load_tab(i);
            }
        }
    }

    /// 编辑器开着的本机标签发现磁盘上有变化：没改过就换成新内容，改过就保留缓冲并提醒。
    fn reload_edited_tab(&mut self, i: usize) {
        let tab = &self.tabs[i];
        let seen = tab.mtime;
        // 已经提醒过的脏缓冲不用反复读盘；撤销回干净之后下一轮会走到下面换成新内容
        if tab
            .edit
            .as_ref()
            .is_none_or(|e| e.changed_on_disk && e.dirty())
        {
            return;
        }
        self.load_tab(i);
        let tab = &mut self.tabs[i];
        let Some(edit) = tab.edit.as_mut() else {
            return;
        };
        let synced = match &tab.source {
            Some(source) => edit.sync_disk(source, &tab.rev),
            // 变成了二进制或过大：没改过就退出编辑，让查看区说明原因
            None if !edit.dirty() && tab.mtime.is_some() => {
                tab.edit = None;
                true
            }
            // 被删掉了，或脏缓冲对应的文件已经读不成文本：缓冲留着
            None => {
                edit.changed_on_disk = true;
                false
            }
        };
        if !synced {
            tab.mtime = seen; // 仍算过期，缓冲变干净后再读
        }
    }

    fn load_tab(&mut self, i: usize) {
        if self.remote.is_some() {
            self.remote_load_tab(i);
            return;
        }
        let Some(roots) = self.roots().cloned() else {
            return;
        };
        let (rel, kind) = (self.tabs[i].rel.clone(), self.tabs[i].kind);
        let mtime = self.mtime_of(&rel);
        let version = self.git.version;
        match kind {
            TabKind::File => {
                let cjk = self.cjk;
                let (lines, note, rev, source) = match roots
                    .resolve_as(Access::Owner, &rel)
                    .and_then(|p| files::read_file(&p, files::MAX_READ))
                {
                    Ok(f) if f.binary => (
                        vec![],
                        Some(format!(
                            "{}（{} B）",
                            if cjk {
                                "二进制文件，不显示"
                            } else {
                                "Binary file, not shown"
                            },
                            f.size
                        )),
                        String::new(),
                        None,
                    ),
                    Ok(f) => {
                        let text = String::from_utf8_lossy(&f.data);
                        let note = f.truncated.then(|| {
                            if cjk {
                                "文件超过 1 MB，只显示了前面一部分"
                            } else {
                                "File is over 1 MB; showing the first part"
                            }
                            .to_string()
                        });
                        // 只有完整读入、且是合法 UTF-8 才允许编辑（有损转换后写回会改坏文件）
                        let source = (!f.truncated && std::str::from_utf8(&f.data).is_ok())
                            .then(|| text.to_string());
                        (
                            text.lines().map(|l| l.replace('\t', "    ")).collect(),
                            note,
                            if source.is_some() {
                                f.rev
                            } else {
                                String::new()
                            },
                            source,
                        )
                    }
                    Err(e) => (vec![], Some(crate::lang::error(&e)), String::new(), None),
                };
                let t = &mut self.tabs[i];
                t.rev = rev;
                t.source = source;
                t.set_lines(lines);
                t.note = note;
                t.mtime = mtime;
                t.git_version = version;
            }
            TabKind::Diff { staged } => {
                let rx = background(&self.notify, async move {
                    // 空路径是“全部改动”：整个项目相对 HEAD 的差异
                    let dir = &roots.primary().dir;
                    let diff = if rel.is_empty() {
                        git::diff(dir, None).await
                    } else {
                        match roots.in_primary(&rel) {
                            Ok(inner) => git::diff_file(dir, &inner, staged).await,
                            Err(_) => Err(anyhow::anyhow!(crate::lang::t(
                                "源代码管理目前只覆盖工作区的第一个文件夹",
                                "Source control covers only the first workspace folder"
                            ))),
                        }
                    };
                    diff.map_err(|e| crate::lang::error(&e))
                });
                let t = &mut self.tabs[i];
                t.pending = Some(rx);
                t.mtime = mtime;
                t.git_version = version;
            }
        }
    }

    // ───────────── 标签页 ─────────────

    fn open_with(&mut self, rel: &str, kind: TabKind, preview: bool, goto_line: Option<usize>) {
        if kind == TabKind::File && self.defer_open_until_created(rel) {
            return;
        }
        if kind == TabKind::File {
            self.recent.retain(|r| r != rel);
            self.recent.insert(0, rel.to_string());
            self.recent.truncate(20);
        }
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.rel == rel && t.kind == kind)
        {
            self.active = i;
            if !preview {
                self.tabs[i].preview = false;
            }
            if goto_line.is_some() {
                self.tabs[i].goto_line = goto_line;
            }
            return;
        }
        // 单击临时打开时，复用已有的干净临时标签（绝不替换脏标签）
        if preview {
            if let Some(i) = self
                .tabs
                .iter()
                .position(|t| t.preview && t.edit.as_ref().is_none_or(|e| !e.dirty()))
            {
                self.tabs[i] = Tab {
                    kind,
                    rel: rel.to_string(),
                    preview: true,
                    goto_line,
                    restore_view: None,
                    lines: vec![],
                    note: None,
                    hl: vec![],
                    rev: String::new(),
                    source: None,
                    edit: None,
                    mtime: None,
                    git_version: 0,
                    pending: None,
                    generation: 0,
                    hl_dirty: false,
                    hl_pending: None,
                };
                self.active = i;
                self.load_tab(i);
                return;
            }
        }
        self.tabs.push(Tab {
            kind,
            rel: rel.to_string(),
            preview,
            goto_line,
            restore_view: None,
            lines: vec![],
            note: None,
            hl: vec![],
            rev: String::new(),
            source: None,
            edit: None,
            mtime: None,
            git_version: 0,
            pending: None,
            generation: 0,
            hl_dirty: false,
            hl_pending: None,
        });
        self.active = self.tabs.len() - 1;
        self.load_tab(self.active);
    }

    pub fn open_file(&mut self, rel: &str) {
        self.open_with(rel, TabKind::File, false, None);
    }

    /// 单击文件树打开临时预览标签（复用已有干净临时标签，不替换脏标签）。
    pub fn open_file_preview(&mut self, rel: &str) {
        self.open_with(rel, TabKind::File, true, None);
    }

    /// 打开文件并跳转到指定 1-based 行号。
    pub fn open_file_at(&mut self, rel: &str, line: usize, preview: bool) {
        self.open_with(rel, TabKind::File, preview, Some(line.max(1)));
    }

    /// 固定指定标签页（双击或首次编辑时调用）。
    pub fn pin_tab(&mut self, i: usize) {
        if let Some(t) = self.tabs.get_mut(i) {
            t.preview = false;
        }
    }

    /// 整个项目相对 HEAD 的改动。
    pub fn open_all_diff(&mut self) {
        self.open_with("", TabKind::Diff { staged: false }, false, None);
    }

    pub fn open_diff(&mut self, rel: &str, staged: bool) {
        self.open_with(rel, TabKind::Diff { staged }, false, None);
    }

    /// 打开一条改动：未跟踪文件没有 diff，直接看内容。
    pub fn open_change(&mut self, c: &Change, staged_view: bool) {
        if c.untracked() {
            self.open_file(&c.path);
        } else {
            self.open_diff(&c.path, staged_view);
        }
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn active(&self) -> usize {
        self.active
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    pub fn set_active(&mut self, i: usize) {
        if i < self.tabs.len() {
            self.active = i;
        }
    }

    pub fn close_tab(&mut self, i: usize) {
        if i < self.tabs.len() {
            self.tabs.remove(i);
            self.active = self.active.min(self.tabs.len().saturating_sub(1));
        }
    }

    // ───────────── 编辑 ─────────────

    /// 开始编辑当前标签页。只有完整读入的 UTF-8 文本文件能编辑。
    pub fn begin_edit(&mut self) -> Result<(), String> {
        let cjk = self.cjk;
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return Err(crate::lang::t("没有打开的文件", "No open file").into());
        };
        if tab.edit.is_some() {
            return Ok(());
        }
        if !tab.editable() {
            return Err(if cjk {
                "这个文件不能编辑（二进制、过大或不是 UTF-8）"
            } else {
                "This file can't be edited (binary, too large or not UTF-8)"
            }
            .into());
        }
        let src = tab.source.clone().unwrap_or_default();
        let crlf = src.contains("\r\n");
        let text = src.replace("\r\n", "\n");
        // 编辑缓冲保留原来的 tab 字符，而查看用的行已经把 tab 展开成空格，所以只有内容完全一致时才能直接沿用现成高亮。
        // 查看用的高亮还没算完（可编辑文件打开即进入编辑，这一刻通常还在等后台）就不能沿用：
        // 把“还没算出来的空高亮”当成现成结果会让这份缓冲不再重算，整个文件一直是黑白的。
        let raw: Vec<String> = text.split('\n').map(str::to_string).collect();
        let hl_ready = !tab.hl_dirty && tab.hl_pending.is_none();
        let seed = (hl_ready
            && raw.len() == tab.lines.len() + 1
            && raw.iter().zip(&tab.lines).all(|(a, b)| a == b)
            && raw.last().is_some_and(String::is_empty))
        .then(|| {
            let mut h = tab.hl.clone();
            h.resize(raw.len(), Vec::new());
            h
        });
        let live = LiveHighlight::new(&tab.rel, raw, seed);
        tab.edit = Some(EditState {
            orig: text.clone(),
            text,
            base_rev: tab.rev.clone(),
            crlf,
            changed_on_disk: false,
            disk_generation: 0,
            live,
            undo: Vec::new(),
            redo: Vec::new(),
            last_record: None,
        });
        Ok(())
    }

    /// 放弃修改、退出编辑，并从磁盘重新读取。
    pub fn discard_edit(&mut self) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.edit = None;
            tab.mtime = None; // 下一轮刷新会重新读取
        }
        if self.remote.is_some() {
            self.load_tab(self.active);
        }
        self.last_file_poll = Instant::now() - FILE_POLL;
    }

    pub fn end_edit_if_clean(&mut self) -> bool {
        match self.tabs.get_mut(self.active) {
            Some(t) if t.edit.as_ref().is_some_and(EditState::dirty) => false,
            Some(t) => {
                t.edit = None;
                true
            }
            None => true,
        }
    }

    /// 有没有未保存的修改（关闭项目、退出前要先确认）；所有已打开项目都算。
    pub fn has_unsaved(&self) -> bool {
        self.tabs
            .iter()
            .any(|t| t.edit.as_ref().is_some_and(EditState::dirty))
            || self.inactive.values().any(|ws| {
                ws.tabs
                    .iter()
                    .any(|t| t.edit.as_ref().is_some_and(EditState::dirty))
            })
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    /// 保存当前编辑。`force` 为真时忽略“文件已被改动”的冲突，按磁盘上现在的内容为基准覆盖。
    pub fn save_edit(&mut self, force: bool) -> SaveResult {
        if self.remote.is_some() {
            return self.remote_save(force);
        }
        let Some((dir, inner)) = self
            .tabs
            .get(self.active)
            .and_then(|t| self.locate(&t.rel).ok())
        else {
            return SaveResult::Error(
                crate::lang::t("没有可保存的项目文件", "No project file to save").into(),
            );
        };
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return SaveResult::Error(crate::lang::t("没有打开的文件", "No open file").into());
        };
        let Some(edit) = tab.edit.as_mut() else {
            return SaveResult::Error(crate::lang::t("没有在编辑", "Not editing").into());
        };
        let path = match files::safe_join_as(Access::Owner, &dir, &inner) {
            Ok(p) => p,
            Err(e) => return SaveResult::Error(crate::lang::error(&e)),
        };
        let out = if edit.crlf {
            edit.text.replace('\n', "\r\n")
        } else {
            edit.text.clone()
        };
        // 用户看到的冲突是“磁盘上是版本 B”。点覆盖时以 B 为基准：之后磁盘又变成 C，覆盖就再次冲突、不动 C，
        // 而不是重新读到 C、把它当基准写下去（用户从没看到过 C）
        // 只有覆盖保存才取走它；普通保存 / 自动保存不动（自动保存遇到冲突也不更新，见 `autosaving`）
        // 匹配才取：别的项目 / 别的文件的记录不能被这次保存顺手消耗掉
        let mine = self
            .conflict_seen
            .as_ref()
            .is_some_and(|(pid, rel, _)| *pid == self.active_id && *rel == tab.rel);
        let confirmed = if force && mine {
            self.conflict_seen.take().map(|(_, _, rev)| rev)
        } else {
            None
        };
        let base = if force {
            match confirmed {
                Some(rev) => rev,
                None => match files::read_file(&path, files::MAX_READ) {
                    Ok(f) if !f.binary && !f.truncated => f.rev,
                    Ok(_) => {
                        return SaveResult::Error(
                            crate::lang::t(
                                "磁盘上的文件已变成二进制或过大，不能覆盖",
                                "The file on disk is now binary or too large; not overwritten",
                            )
                            .into(),
                        )
                    }
                    Err(e) => return SaveResult::Error(crate::lang::error(&e)),
                },
            }
        } else {
            edit.base_rev.clone()
        };
        match files::save_local_as(Access::Owner, &dir, &inner, out.as_bytes(), &base) {
            Ok((_, rev)) => {
                edit.orig = edit.text.clone();
                edit.base_rev = rev.clone();
                edit.changed_on_disk = false;
                let lines = edit.text.lines().map(|l| l.replace('\t', "    ")).collect();
                tab.rev = rev;
                tab.source = Some(out);
                tab.set_lines(lines);
                tab.mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
                self.git.last_poll = None; // 马上刷新 Git 改动列表
                if self
                    .conflict_seen
                    .as_ref()
                    .is_some_and(|(pid, rel, _)| *pid == self.active_id && *rel == tab.rel)
                {
                    self.conflict_seen = None; // 冲突已经解决
                }
                SaveResult::Saved
            }
            Err(e) => {
                let m = crate::lang::error(&e);
                if m.contains("conflict") {
                    // 记下用户此刻看到的磁盘版本，随后的“覆盖”以它为基准
                    if !self.autosaving {
                        if let Ok(f) = files::read_file(&path, files::MAX_READ) {
                            if !f.binary && !f.truncated {
                                self.conflict_seen =
                                    Some((self.active_id.clone(), tab.rel.clone(), f.rev));
                            }
                        }
                    }
                    SaveResult::Conflict
                } else {
                    SaveResult::Error(m)
                }
            }
        }
    }

    /// 保存指定项目的所有脏标签（关闭项目前用）；不会改变当前激活项目。
    pub fn save_project(&mut self, id: &str) -> Vec<(String, String)> {
        self.sync_projects();
        let orig = self.active_id.clone();
        let mut failed = Vec::new();
        if let Some(idx) = self.projects.iter().position(|p| p.id == id) {
            if self.active_id.as_deref() == Some(id) {
                failed = self.save_all_active();
            } else if self.project_has_unsaved(id) {
                self.select(Some(idx));
                failed = self.save_all_active();
                if let Some(orig) = orig {
                    if let Some(i) = self.projects.iter().position(|p| p.id == orig) {
                        self.select(Some(i));
                    }
                }
            }
        }
        failed
    }

    fn save_all_active(&mut self) -> Vec<(String, String)> {
        let mut failed = Vec::new();
        for i in 0..self.tabs.len() {
            if self.tabs[i].edit.as_ref().is_some_and(EditState::dirty) {
                let prev = self.active;
                self.active = i;
                let rel = self.tabs[i].rel.clone();
                self.autosaving = true;
                let res = self.save_edit(false);
                self.autosaving = false;
                self.active = prev;
                match res {
                    SaveResult::Saved | SaveResult::Pending => {}
                    SaveResult::Conflict => failed.push((rel, "conflict".into())),
                    SaveResult::Error(e) => failed.push((rel, e)),
                }
            }
        }
        failed
    }

    /// 全部保存：依次保存所有已打开项目的脏标签；返回（项目名/相对路径，错误）列表。
    /// 自动保存走同一个入口，失败静默不打断输入。
    pub fn save_all(&mut self) -> Vec<(String, String)> {
        self.sync_projects();
        let orig_id = self.active_id.clone();
        let mut failed = Vec::new();
        let ids: Vec<(String, String)> = self
            .projects
            .iter()
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        for (id, name) in ids {
            if self.active_id.as_deref() == Some(&id) {
                for (rel, e) in self.save_all_active() {
                    failed.push((format!("{name}/{rel}"), e));
                }
                continue;
            }
            if !self.project_has_unsaved(&id) {
                continue;
            }
            let Some(idx) = self.projects.iter().position(|p| p.id == id) else {
                continue;
            };
            self.select(Some(idx));
            for (rel, e) in self.save_all_active() {
                failed.push((format!("{name}/{rel}"), e));
            }
        }
        if let Some(orig_id) = orig_id {
            if let Some(idx) = self.projects.iter().position(|p| p.id == orig_id) {
                self.select(Some(idx));
            }
        }
        failed
    }

    /// 另存为：把当前编辑缓冲写到 `rel`（项目内相对路径）。目标不存在就创建；已存在则要求磁盘内容能读出 rev，
    /// 否则报冲突。成功后当前标签改指向新文件，撤销记录清空（另存为是一条新的编辑起点）。
    pub fn save_edit_as(&mut self, rel: &str) -> SaveResult {
        if self.remote.is_some() {
            return self.remote_save_as(rel);
        }
        let (dir, inner) = match self.locate(rel) {
            Ok(v) => v,
            Err(e) => return SaveResult::Error(e),
        };
        let out = {
            let Some(tab) = self.tabs.get(self.active) else {
                return SaveResult::Error(crate::lang::t("没有打开的文件", "No open file").into());
            };
            let Some(edit) = tab.edit.as_ref() else {
                return SaveResult::Error(crate::lang::t("没有在编辑", "Not editing").into());
            };
            if edit.crlf {
                edit.text.replace('\n', "\r\n")
            } else {
                edit.text.clone()
            }
        };
        // 目标文件如果已经在另一个标签里打开：那个标签有没保存的修改就不能被顶掉；干净的保存之后就没用了，一并关掉。
        // 同一个文件不能同时有两个标签（关标签的确认靠“路径 + 种类”认标签）。
        let rel_clean = rel.trim_start_matches("./");
        let others: Vec<usize> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(i, t)| *i != self.active && t.kind == TabKind::File && t.rel == rel_clean)
            .map(|(i, _)| i)
            .collect();
        if others
            .iter()
            .any(|&i| self.tabs[i].edit.as_ref().is_some_and(EditState::dirty))
        {
            return SaveResult::Error(
                crate::lang::t(
                    "目标文件在另一个标签里有未保存的修改，先保存或关闭那个标签",
                    "The target has unsaved edits in another tab; save or close it first",
                )
                .into(),
            );
        }
        // 已存在的目标按磁盘现状校验（不覆盖别人的改动）；不存在的是新文件：先建出来，以空内容为基准
        let base = match files::safe_join_as(Access::Owner, &dir, &inner) {
            Ok(target) => match files::read_file(&target, files::MAX_READ) {
                Ok(f) if !f.binary && !f.truncated => f.rev,
                Ok(_) => {
                    return SaveResult::Error(
                        crate::lang::t(
                            "目标文件是二进制或过大，不能覆盖",
                            "The target is binary or too large; not overwritten",
                        )
                        .into(),
                    )
                }
                Err(e) => return SaveResult::Error(crate::lang::error(&e)),
            },
            Err(_) => match files::create_file_as(Access::Owner, &dir, &inner) {
                Ok(_) => files::rev_of(b""),
                Err(e) => return SaveResult::Error(crate::lang::error(&e)),
            },
        };
        let write_res = files::save_local_as(Access::Owner, &dir, &inner, out.as_bytes(), &base);
        match write_res {
            Ok((_, rev)) => {
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    tab.rel = rel.to_string();
                    if let Some(edit) = tab.edit.as_mut() {
                        edit.orig = edit.text.clone();
                        edit.base_rev = rev.clone();
                        edit.changed_on_disk = false;
                    }
                    tab.rev = rev;
                    tab.source = Some(out);
                    tab.mtime = files::safe_join_as(Access::Owner, &dir, &inner)
                        .ok()
                        .and_then(|t| std::fs::metadata(t).ok())
                        .and_then(|m| m.modified().ok());
                    if let Some(edit) = tab.edit.as_mut() {
                        edit.undo.clear();
                        edit.redo.clear();
                        edit.last_record = None;
                    }
                }
                // 目标原来的标签（干净的）已经被这次保存取代：关掉，活动下标跟着挪
                for &i in others.iter().rev() {
                    self.tabs.remove(i);
                    if i < self.active {
                        self.active -= 1;
                    }
                }
                self.git.last_poll = None;
                SaveResult::Saved
            }
            Err(e) => {
                let m = crate::lang::error(&e);
                if m.contains("conflict") {
                    SaveResult::Conflict
                } else {
                    SaveResult::Error(m)
                }
            }
        }
    }

    // ───────────── Git 写操作 ─────────────

    pub fn busy_op(&self) -> Option<&str> {
        self.op
            .as_ref()
            .map(|(t, _)| t.as_str())
            .or(matches!(self.plan, PlanState::Loading).then_some("push"))
    }

    fn start_op<F>(&mut self, title: &str, f: impl FnOnce(PathBuf) -> F) -> bool
    where
        F: Future<Output = anyhow::Result<git_write::Out>> + Send + 'static,
    {
        if self.op.is_some() {
            return false;
        }
        let Some(dir) = self.project_dir() else {
            return false;
        };
        let t = title.to_string();
        let fut = f(dir);
        let rx = background(&self.notify, async move {
            match fut.await {
                Ok(o) => OpResult {
                    title: t,
                    ok: o.ok,
                    output: o.text,
                },
                Err(e) => OpResult {
                    title: t,
                    ok: false,
                    output: crate::lang::error(&e),
                },
            }
        });
        self.op = Some((title.to_string(), rx));
        true
    }

    /// 项目内路径 -> 仓库内路径；不属于第一个文件夹的丢掉。
    fn repo_paths(&self, paths: Vec<String>) -> Vec<String> {
        let Some(roots) = self.roots() else {
            return vec![];
        };
        paths
            .iter()
            .filter_map(|p| roots.in_primary(p).ok())
            .collect()
    }

    pub fn git_stage(&mut self, paths: Vec<String>) -> bool {
        if self.remote.is_some() {
            return self.remote_start_op("stage", RemoteOp::Stage(paths));
        }
        let paths = self.repo_paths(paths);
        if paths.is_empty() {
            return false;
        }
        self.start_op(
            "stage",
            |d| async move { git_write::stage(&d, &paths).await },
        )
    }

    pub fn git_unstage(&mut self, paths: Vec<String>) -> bool {
        if self.remote.is_some() {
            return self.remote_start_op("unstage", RemoteOp::Unstage(paths));
        }
        let paths = self.repo_paths(paths);
        if paths.is_empty() {
            return false;
        }
        self.start_op("unstage", |d| async move {
            git_write::unstage(&d, &paths).await
        })
    }

    pub fn git_stage_all(&mut self) -> bool {
        if self.remote.is_some() {
            return self.remote_start_op("stage", RemoteOp::StageAll);
        }
        self.start_op("stage", |d| async move { git_write::stage_all(&d).await })
    }

    pub fn git_unstage_all(&mut self) -> bool {
        if self.remote.is_some() {
            return self.remote_start_op("unstage", RemoteOp::UnstageAll);
        }
        self.start_op(
            "unstage",
            |d| async move { git_write::unstage_all(&d).await },
        )
    }

    /// 用户打开“写提交说明”：记下此刻的暂存内容、分支、HEAD。之后的 [`git_commit`](Self::git_commit) 只提交这份内容。
    pub fn begin_commit(&mut self) {
        let Some(dir) = self.project_dir() else {
            return;
        };
        let rx = background(&self.notify, async move {
            git_write::commit_base(&dir).await.ok()
        });
        self.commit_base = Some((
            self.active_project_id().map(str::to_string),
            CommitBaseState::Reading(rx),
        ));
    }

    /// 放弃这次提交说明（弹窗关了）。
    pub fn cancel_commit(&mut self) {
        self.commit_base = None;
    }

    /// 绑定的暂存状态还在读取：这时提交会等一下（返回 `false`）。
    pub fn commit_base_pending(&self) -> bool {
        matches!(&self.commit_base, Some((_, CommitBaseState::Reading(_))))
    }

    /// 提交。打开说明时记过状态（[`begin_commit`](Self::begin_commit)）就只提交那份；没记过（桌面端实时显示暂存列表的提交按钮）按当前暂存区提交。
    pub fn git_commit(&mut self, message: String) -> bool {
        if self.remote.is_some() {
            return self.remote_start_op("commit", RemoteOp::Commit(message));
        }
        if self.commit_base_pending() {
            return false;
        }
        let active = self.active_project_id().map(str::to_string);
        // 记录属于别的项目：不能拿来约束这个项目的提交（也不能被这次提交消耗）
        let expect = match self.commit_base.take() {
            Some((pid, CommitBaseState::Ready(b))) if pid == active => Some(b),
            Some((pid, state)) if pid != active => {
                self.commit_base = Some((pid, state));
                None
            }
            _ => None,
        };
        match expect {
            Some(base) => self.start_op("commit", |d| async move {
                git_write::commit_expecting(&d, &message, &base).await
            }),
            None => self.start_op("commit", |d| async move {
                git_write::commit(&d, &message).await
            }),
        }
    }

    /// 查出推送计划（推哪个分支、到哪、多少个提交）；结果出来后由界面显示并让用户确认。
    pub fn request_push_plan(&mut self) {
        if self.remote.is_some() {
            self.remote_push_plan();
            return;
        }
        let Some(dir) = self.project_dir() else {
            return;
        };
        if self.op.is_some() || matches!(self.plan, PlanState::Loading) {
            return;
        }
        self.plan = PlanState::Loading;
        self.plan_rx = Some(background(&self.notify, async move {
            git_write::push_plan(&dir)
                .await
                .map_err(|e| crate::lang::error(&e))
        }));
    }

    pub fn push_plan(&self) -> &PlanState {
        &self.plan
    }

    pub fn dismiss_push_plan(&mut self) {
        self.plan = PlanState::Idle;
        self.plan_rx = None;
    }

    /// 用户确认后推送。只会推送当时显示给用户的那个计划。
    pub fn confirm_push(&mut self) -> bool {
        let PlanState::Ready(plan) = std::mem::replace(&mut self.plan, PlanState::Idle) else {
            return false;
        };
        if self.remote.is_some() {
            return self.remote_start_op("push", RemoteOp::Push);
        }
        self.start_op("push", |d| async move { git_write::push(&d, &plan).await })
    }

    pub fn clear_last_op(&mut self) {
        self.last_op = None;
    }

    fn poll_ops(&mut self) {
        if let Some((_, rx)) = &self.op {
            if let Ok(r) = rx.try_recv() {
                self.op = None;
                if r.ok && r.title == "commit" {
                    self.commits_made += 1;
                }
                self.last_op = Some(r);
                self.git.last_poll = None;
            }
        }
        if let Some((pid, CommitBaseState::Reading(rx))) = &self.commit_base {
            if let Ok(r) = rx.try_recv() {
                let pid = pid.clone();
                // 读不出来（不是仓库、有未合并的条目）：不绑定，由 git 自己拒绝
                self.commit_base = Some((
                    pid,
                    r.map_or(CommitBaseState::Unbound, CommitBaseState::Ready),
                ));
            }
        }
        if let Some(rx) = &self.plan_rx {
            if let Ok(r) = rx.try_recv() {
                self.plan_rx = None;
                self.plan = match r {
                    Ok(p) => PlanState::Ready(p),
                    Err(e) => PlanState::Failed(e),
                };
            }
        }
    }

    // ───────────── 文件树 ─────────────

    /// 目录内容（本机读盘；远程没有缓存时排一次请求，应答前为空）。
    pub fn listing(&mut self, rel: &str) -> Vec<DirEntry> {
        if self.remote.is_some() {
            return self.remote_listing(rel);
        }
        if !self.listings.contains_key(rel) {
            let list = self.read_listing(rel).unwrap_or_default();
            self.listings.insert(rel.to_string(), list);
        }
        self.listings[rel].clone()
    }

    fn read_listing(&self, rel: &str) -> Option<Vec<DirEntry>> {
        let list = self.roots()?.list_dir_as(Access::Owner, rel).ok()?;
        Some(
            list.into_iter()
                .filter(|e| e.name != ".git" && e.name != ".DS_Store" && !is_transient(&e.name))
                .collect(),
        )
    }

    /// 文件树里现在看得见的目录：根，加上逐级展开且仍然存在的子目录。
    fn visible_dirs(&self) -> Vec<String> {
        let mut dirs = vec![String::new()];
        let mut i = 0;
        while i < dirs.len() {
            if let Some(list) = self.listings.get(&dirs[i]) {
                let children: Vec<String> = list
                    .iter()
                    .filter(|e| e.is_dir)
                    .map(|e| match dirs[i].as_str() {
                        "" => e.name.clone(),
                        dir => format!("{dir}/{}", e.name),
                    })
                    .filter(|child| self.expanded.contains(child))
                    .collect();
                dirs.extend(children);
            }
            i += 1;
        }
        dirs
    }

    /// 别处（AI、终端、其他程序）增删改名之后让文件树跟上：重读看得见的目录，看不见的丢掉缓存。
    fn refresh_listings(&mut self) {
        let visible = self.visible_dirs();
        self.listings.retain(|dir, _| visible.contains(dir));
        for dir in visible {
            let new = self.read_listing(&dir);
            let Some(old) = self.listings.get(&dir) else {
                continue;
            };
            match new {
                Some(new) => {
                    self.index_stale |= !same_entries(old, &new);
                    self.listings.insert(dir, new);
                }
                None => {
                    self.index_stale = true;
                    self.listings.remove(&dir);
                }
            }
        }
    }

    pub fn toggle_dir(&mut self, rel: &str) {
        if !self.expanded.remove(rel) {
            self.expanded.insert(rel.to_string());
        }
    }

    /// 确保目录处于展开状态（新建文件夹后自动展开用）。
    pub fn expand_dir(&mut self, rel: &str) {
        self.expanded.insert(rel.to_string());
    }

    // ───────────── 文件树：新建 / 重命名 / 删除 ─────────────

    /// 在 `parent_rel` 目录（空串 = 项目根）下新建文件；成功返回新文件的相对路径。
    /// 同名冲突、非法或敏感名字一律报错（底层沿用 `files.rs` 的全部防线）。
    pub fn create_file(&mut self, parent_rel: &str, name: &str) -> Result<String, String> {
        if self.remote.is_some() {
            return self.remote_create(parent_rel, name, false);
        }
        let rel = if parent_rel.is_empty() {
            name.to_string()
        } else {
            format!("{parent_rel}/{name}")
        };
        let (dir, inner) = self.locate_entry(&rel)?;
        files::create_file_as(Access::Owner, &dir, &inner).map_err(|e| crate::lang::error(&e))?;
        self.listings.remove(parent_rel);
        Ok(rel)
    }

    /// 在 `parent_rel` 目录下新建文件夹（支持 `a/b` 多级）；成功返回相对路径。
    pub fn create_dir(&mut self, parent_rel: &str, name: &str) -> Result<String, String> {
        if self.remote.is_some() {
            return self.remote_create(parent_rel, name, true);
        }
        let rel = if parent_rel.is_empty() {
            name.to_string()
        } else {
            format!("{parent_rel}/{name}")
        };
        let (dir, inner) = self.locate_entry(&rel)?;
        files::create_dir_as(Access::Owner, &dir, &inner).map_err(|e| crate::lang::error(&e))?;
        self.listings.remove(parent_rel);
        Ok(rel)
    }

    /// 重命名文件或文件夹；返回新的相对路径。打开的标签、展开目录与列表缓存同步更新。
    pub fn rename_entry(&mut self, rel: &str, new_name: &str) -> Result<String, String> {
        if self.remote.is_some() {
            return self.remote_rename(rel, new_name);
        }
        let (dir, inner) = self.locate_entry(rel)?;
        let parent = rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        let new_rel = if parent.is_empty() {
            new_name.to_string()
        } else {
            format!("{parent}/{new_name}")
        };
        // 目标路径上已经有标签（磁盘上的文件被外部删掉后，标签还留着）：有没保存的修改就不能顶掉；干净的改名之后就没用了。
        // 同一个路径不能同时有两个标签（关标签的确认靠“路径 + 种类”认标签）。
        let new_prefix = format!("{new_rel}/");
        let at_target = |t: &Tab| t.rel == new_rel || t.rel.starts_with(&new_prefix);
        if self
            .tabs
            .iter()
            .any(|t| at_target(t) && t.edit.as_ref().is_some_and(EditState::dirty))
        {
            return Err(crate::tf!(
                "{new_rel} 在另一个标签里有未保存的修改，先保存或关闭那个标签",
                "{new_rel} has unsaved edits in another tab; save or close it first"
            ));
        }
        files::rename_entry_as(Access::Owner, &dir, &inner, new_name)
            .map_err(|e| crate::lang::error(&e))?;
        self.apply_rename(rel, &new_rel);
        self.listings.clear();
        Ok(new_rel)
    }

    /// 条目已改名：标签和展开记录跟着走；目标路径上原来的标签收掉。
    fn apply_rename(&mut self, rel: &str, new_rel: &str) {
        let new_prefix = format!("{new_rel}/");
        for i in (0..self.tabs.len()).rev() {
            let t = &self.tabs[i];
            if t.rel == new_rel || t.rel.starts_with(&new_prefix) {
                self.tabs.remove(i);
                if i < self.active {
                    self.active -= 1;
                }
            }
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        // 标签按路径前缀改名：改的是目录时，里面所有打开的文件标签都要跟着走（以前只改了路径完全相等的那个，
        // 目录里的脏标签还指着旧路径，保存会写回旧目录）
        let old_prefix = format!("{rel}/");
        for t in &mut self.tabs {
            if t.rel == rel {
                t.rel = new_rel.to_string();
            } else if let Some(rest) = t.rel.strip_prefix(&old_prefix) {
                t.rel = format!("{new_rel}/{rest}");
            }
        }
        let moved: Vec<String> = self
            .expanded
            .iter()
            .filter(|k| k.starts_with(&old_prefix))
            .cloned()
            .collect();
        for k in moved {
            self.expanded.remove(&k);
            self.expanded
                .insert(format!("{new_rel}{}", &k[rel.len()..]));
        }
        if self.expanded.remove(rel) {
            self.expanded.insert(new_rel.to_string());
        }
    }

    /// 删除文件或整个文件夹。有未保存修改的标签会被打开时先拒绝（界面层负责确认）；
    /// 受影响的标签与展开目录一并清理。
    /// 打开删除确认时调用：记下要删的这个条目现在是哪一个对象，执行时靠它核对。
    pub fn entry_identity(&mut self, rel: &str) -> Result<files::EntryId, String> {
        if self.remote.is_some() {
            // 身份在对端：先问，删除时用存下的那份
            self.remote_identify(rel);
            return Err(String::new());
        }
        let (dir, inner) = self.locate_entry(rel)?;
        files::entry_identity_as(Access::Owner, &dir, &inner).map_err(|e| crate::lang::error(&e))
    }

    /// 删除。`expect` 是确认时记下的对象：现在这个路径上已经是别的对象就拒绝（`None` 表示没有确认环节，不核对）。
    pub fn delete_entry(
        &mut self,
        rel: &str,
        expect: Option<&files::EntryId>,
    ) -> Result<(), String> {
        let under = |r: &str| r == rel || r.starts_with(&format!("{rel}/"));
        if self
            .tabs
            .iter()
            .any(|t| under(&t.rel) && t.edit.as_ref().is_some_and(EditState::dirty))
        {
            return Err(crate::lang::t(
                "有未保存的修改，先保存或关闭再删除",
                "Unsaved edits: save or close before deleting",
            )
            .into());
        }
        if self.remote.is_some() {
            return self.remote_delete(rel);
        }
        let (dir, inner) = self.locate_entry(rel)?;
        match expect {
            Some(e) => files::delete_entry_expecting_as(Access::Owner, &dir, &inner, e),
            None => files::delete_entry_as(Access::Owner, &dir, &inner),
        }
        .map_err(|e| crate::lang::error(&e))?;
        self.apply_delete(rel);
        self.listings.clear();
        Ok(())
    }

    /// 条目已删除：收掉它名下的标签和展开记录。
    fn apply_delete(&mut self, rel: &str) {
        let under = |r: &str| r == rel || r.starts_with(&format!("{rel}/"));
        self.tabs.retain(|t| !under(&t.rel));
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        self.expanded.retain(|k| !under(k));
    }

    /// 展开状态下的整棵树，按显示顺序平铺。
    pub fn tree_rows(&mut self) -> Vec<TreeRow> {
        let mut out = Vec::new();
        self.push_rows("", 0, false, &mut out);
        out
    }

    fn push_rows(&mut self, rel: &str, depth: usize, in_ignored: bool, out: &mut Vec<TreeRow>) {
        for e in self.listing(rel) {
            let child = if rel.is_empty() {
                e.name.clone()
            } else {
                format!("{rel}/{}", e.name)
            };
            let expanded = e.is_dir && self.expanded.contains(&child);
            let status = (!e.is_dir)
                .then(|| {
                    self.git
                        .changes
                        .iter()
                        .find(|c| c.path == child)
                        .map(|c| status_of(c, false))
                })
                .flatten();
            let dirty = e.is_dir && {
                let prefix = format!("{child}/");
                self.git.changes.iter().any(|c| c.path.starts_with(&prefix))
            };
            let ignored = in_ignored
                || if e.is_dir {
                    self.git.ignored.contains(&format!("{child}/"))
                } else {
                    self.git.ignored.contains(&child)
                };
            out.push(TreeRow {
                rel: child.clone(),
                name: e.name,
                depth,
                is_dir: e.is_dir,
                expanded,
                status,
                dirty,
                ignored,
            });
            if expanded {
                self.push_rows(&child, depth + 1, ignored, out);
            }
        }
    }

    // ───────────── Git ─────────────

    pub fn branch(&self) -> Option<&str> {
        self.git.branch.as_deref()
    }

    /// 界面展开 / 收起分支列表。刚展开时马上读一次。
    pub fn show_branches(&mut self, show: bool) {
        if show && !self.want_branches {
            self.git.last_poll = None;
        }
        self.want_branches = show;
    }

    /// 本机项目的分支；远程项目读不到，返回 `None`。
    pub fn branches(&self) -> Option<&[git::Branch]> {
        (!self.is_remote()).then_some(self.git.branches.as_slice())
    }

    pub fn git_error(&self) -> Option<&str> {
        self.git.error.as_deref()
    }

    pub fn change_count(&self) -> usize {
        self.git.changes.len()
    }

    /// (暂存的更改, 更改)。
    pub fn change_groups(&self) -> (Vec<Change>, Vec<Change>) {
        let staged = self
            .git
            .changes
            .iter()
            .filter(|c| c.staged())
            .cloned()
            .collect();
        let unstaged = self
            .git
            .changes
            .iter()
            .filter(|c| c.unstaged())
            .cloned()
            .collect();
        (staged, unstaged)
    }
}

/// 文件树只显示名字和类型：这两样没变就不算条目变化。
pub(crate) fn same_entries(a: &[DirEntry], b: &[DirEntry]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.name == b.name && a.is_dir == b.is_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rd-wb-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap()
    }

    /// 另存为以前直接改当前标签的路径，能造出两个同路径标签；关其中一个的确认按路径找，会关错、丢另一份脏稿。
    /// 另存为一个不存在的新名字也走不通（解析要求目标已存在）。
    #[test]
    fn save_as_never_leaves_two_tabs_for_one_file_and_can_create_a_new_file() {
        let repo = tmp("save-as");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        std::fs::write(repo.join("b.txt"), "b\n").unwrap();
        let mut w = Workbench::with_dirs(vec![repo.clone()], false, Arc::new(|| {}));
        wait(&mut w, |w| w.selected().is_some());
        let names = |w: &Workbench| w.tabs().iter().map(|t| t.rel.clone()).collect::<Vec<_>>();
        let set_text = |w: &mut Workbench, t: &str| {
            w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = t.into()
        };

        // a.txt 有未保存的修改；b.txt 里另存为 a.txt：被拒绝，谁也不丢
        w.open_file("a.txt");
        w.begin_edit().unwrap();
        set_text(&mut w, "dirty-A\n");
        w.open_file("b.txt");
        w.begin_edit().unwrap();
        set_text(&mut w, "from-B\n");
        assert!(
            matches!(w.save_edit_as("a.txt"), SaveResult::Error(m) if m.contains("未保存")),
            "目标在另一个标签里有未保存修改，必须拒绝"
        );
        assert_eq!(names(&w), ["a.txt", "b.txt"]);
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "a\n",
            "什么都没写"
        );
        assert!(w.tabs()[0].edit.as_ref().unwrap().dirty(), "A 的脏稿还在");

        // a.txt 的标签是干净的：另存为之后只剩一个 a.txt 标签（就是当前这个）
        w.close_tab(0);
        w.open_file("a.txt");
        w.set_active(1);
        assert_eq!(names(&w), ["b.txt", "a.txt"]);
        w.set_active(0);
        assert!(matches!(w.save_edit_as("a.txt"), SaveResult::Saved));
        assert_eq!(names(&w), ["a.txt"], "同一个文件只能有一个标签");
        assert_eq!(w.active(), 0);
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "from-B\n"
        );

        // 另存为一个还不存在的新文件名
        assert!(
            matches!(w.save_edit_as("sub-new.txt"), SaveResult::Saved),
            "新文件名也要能另存为"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("sub-new.txt")).unwrap(),
            "from-B\n"
        );
        assert_eq!(names(&w), ["sub-new.txt"]);
        let _ = std::fs::remove_dir_all(repo);
    }

    /// 打开提交说明之后别处改了暂存区，提交被拒绝、不产生提交；重新打开说明（看到新状态）才能提交；
    /// 没打开过说明的提交（桌面端实时显示暂存列表的提交按钮）不受旧记录约束。
    #[test]
    fn a_commit_is_refused_when_the_index_changed_while_the_message_was_being_written() {
        let repo = tmp("commit-bound");
        let git = |args: &[&str]| {
            let o = std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(
                o.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "t"]);
        git(&["config", "user.email", "t@t"]);
        git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        std::fs::write(repo.join("b.txt"), "b\n").unwrap();
        git(&["add", "a.txt"]);
        let mut w = Workbench::with_dirs(vec![repo.clone()], false, Arc::new(|| {}));
        wait(&mut w, |w| w.selected().is_some());

        w.begin_commit();
        wait(&mut w, |w| !w.commit_base_pending());
        git(&["add", "b.txt"]); // 说明写到一半，另一个终端又暂存了 b.txt
        assert!(w.git_commit("msg".into()));
        wait(&mut w, |w| w.last_op.is_some());
        let r = w.last_op.take().unwrap();
        assert!(!r.ok && r.output.contains("暂存区"), "应当拒绝：{r:?}");
        assert!(
            std::process::Command::new("git")
                .args(["rev-parse", "-q", "--verify", "HEAD"])
                .current_dir(&repo)
                .output()
                .unwrap()
                .stdout
                .is_empty(),
            "不能产生提交"
        );

        // 重新打开说明 = 看到了新状态，才能提交；这一次 a、b 都在里面
        w.begin_commit();
        wait(&mut w, |w| !w.commit_base_pending());
        assert!(w.git_commit("msg".into()));
        wait(&mut w, |w| w.last_op.is_some());
        assert!(w.last_op.take().unwrap().ok);
        assert_eq!(
            git(&["show", "--name-only", "--format=", "HEAD"]),
            "a.txt\nb.txt"
        );

        // 对照：没打开过说明的提交不被旧记录约束（上一次的记录已经被消耗）
        std::fs::write(repo.join("c.txt"), "c\n").unwrap();
        git(&["add", "c.txt"]);
        assert!(w.git_commit("plain".into()));
        wait(&mut w, |w| w.last_op.is_some());
        assert!(w.last_op.take().unwrap().ok);
        let _ = std::fs::remove_dir_all(repo);
    }

    /// 覆盖保存绑定的是用户看到冲突时的磁盘版本。冲突框开着时磁盘又变了（C），点覆盖不能把 C 当基准直接写下去。
    #[test]
    fn overwrite_is_bound_to_the_disk_version_the_user_saw_in_the_conflict() {
        let repo = tmp("conflict-version");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join("a.txt"), "v0").unwrap();
        let mut w = Workbench::with_dirs(vec![repo.clone()], false, Arc::new(|| {}));
        wait(&mut w, |w| w.selected().is_some());
        w.open_file("a.txt");
        w.begin_edit().unwrap();
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "mine".into();
        std::fs::write(repo.join("a.txt"), "disk B - longer").unwrap(); // 别人改成了 B
        assert!(matches!(w.save_edit(false), SaveResult::Conflict));
        std::fs::write(repo.join("a.txt"), "disk C - changed again!!").unwrap(); // 冲突框开着时又变成 C
                                                                                 // 冲突框开着期间自动保存照常每几秒跑一轮：它遇到冲突不能把 C 记成“用户看到的”
        assert!(
            !w.save_all_active().is_empty(),
            "自动保存遇到冲突，只是失败、不打断"
        );
        assert!(
            matches!(w.save_edit(true), SaveResult::Conflict),
            "覆盖的是用户没看到过的版本 C，必须再次冲突"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "disk C - changed again!!",
            "C 被覆盖了"
        );
        // 对照：冲突之后磁盘没再变，覆盖照常
        assert!(matches!(w.save_edit(false), SaveResult::Conflict));
        assert!(matches!(w.save_edit(true), SaveResult::Saved));
        assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "mine");
        let _ = std::fs::remove_dir_all(repo);
    }

    /// 覆盖依据绑定项目：另一个项目里同路径的文件保存成功，不能把这个项目的冲突依据清掉。
    #[test]
    fn a_save_in_another_project_does_not_clear_this_projects_conflict_basis() {
        let root = tmp("conflict-two-projects");
        let (a, b) = (root.join("a"), root.join("b"));
        for d in [&a, &b] {
            std::fs::create_dir_all(d.join(".git")).unwrap();
            std::fs::write(d.join("same.txt"), "v0").unwrap();
        }
        let mut w = Workbench::with_dirs(vec![a.clone(), b.clone()], false, Arc::new(|| {}));
        wait(&mut w, |w| w.selected().is_some());
        // 项目 A：冲突，看到的是磁盘版本 B
        w.open_file("same.txt");
        w.begin_edit().unwrap();
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "mine-in-a".into();
        std::fs::write(a.join("same.txt"), "disk B in A").unwrap();
        assert!(matches!(w.save_edit(false), SaveResult::Conflict));
        // 切到项目 B：同路径的文件正常保存成功
        w.select(Some(1));
        w.open_file("same.txt");
        w.begin_edit().unwrap();
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "mine-in-b".into();
        assert!(matches!(w.save_edit(false), SaveResult::Saved));
        // B 里自己的覆盖保存：不能取走 A 的冲突依据、也不能拿它当基准（B 没有冲突，应当照常保存）
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "mine-in-b again".into();
        assert!(
            matches!(w.save_edit(true), SaveResult::Saved),
            "B 的覆盖保存拿了 A 的冲突依据"
        );
        // 回到 A：冲突框还开着时 A 的磁盘又变成 C，覆盖不能把 C 当基准
        w.select(Some(0));
        std::fs::write(a.join("same.txt"), "disk C in A - again").unwrap();
        assert!(
            matches!(w.save_edit(true), SaveResult::Conflict),
            "B 项目里的保存把 A 的冲突依据清掉了"
        );
        assert_eq!(
            std::fs::read_to_string(a.join("same.txt")).unwrap(),
            "disk C in A - again"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// 重命名也不能造出两个同路径标签，改目录名时里面打开的标签要跟着走。
    #[test]
    fn renaming_keeps_tab_paths_unique_and_follows_directories() {
        let repo = tmp("rename-tabs");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        for n in ["a.txt", "b.txt", "src/x.rs"] {
            std::fs::write(repo.join(n), n).unwrap();
        }
        let mut w = Workbench::with_dirs(vec![repo.clone()], false, Arc::new(|| {}));
        wait(&mut w, |w| w.selected().is_some());
        let names = |w: &Workbench| w.tabs().iter().map(|t| t.rel.clone()).collect::<Vec<_>>();
        let edit = |w: &mut Workbench, rel: &str, text: &str| {
            w.open_file(rel);
            w.begin_edit().unwrap();
            w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = text.into();
        };
        // 目标路径上有一个脏标签（磁盘上的 b.txt 已经被删）：改名被拒绝，谁也不丢
        edit(&mut w, "a.txt", "dirty-a");
        edit(&mut w, "b.txt", "dirty-b");
        std::fs::remove_file(repo.join("b.txt")).unwrap();
        let err = w.rename_entry("a.txt", "b.txt").unwrap_err();
        assert!(err.contains("未保存"), "{err}");
        assert!(repo.join("a.txt").exists(), "被拒绝时磁盘上的文件没动");
        assert_eq!(names(&w), ["a.txt", "b.txt"]);
        // 目标路径上的标签是干净的：改名之后只剩一个
        w.close_tab(1);
        w.open_file("b.txt");
        std::fs::write(repo.join("b.txt"), "back").unwrap();
        std::fs::remove_file(repo.join("b.txt")).unwrap();
        assert!(w.rename_entry("a.txt", "b.txt").is_ok());
        assert_eq!(
            names(&w).iter().filter(|n| *n == "b.txt").count(),
            1,
            "同一个路径只能有一个标签：{:?}",
            names(&w)
        );
        // 改目录名：里面打开的脏标签跟着走，保存写进新目录
        w.close_tab(0);
        edit(&mut w, "src/x.rs", "edited");
        assert!(w.rename_entry("src", "lib").is_ok());
        assert!(
            names(&w).contains(&"lib/x.rs".to_string())
                && !names(&w).iter().any(|n| n.starts_with("src/")),
            "{:?}",
            names(&w)
        );
        assert!(matches!(w.save_edit(false), SaveResult::Saved));
        assert_eq!(
            std::fs::read_to_string(repo.join("lib/x.rs")).unwrap(),
            "edited"
        );
        assert!(!repo.join("src").exists(), "旧目录不能被写回来");
        let _ = std::fs::remove_dir_all(repo);
    }

    fn git(dir: &std::path::Path, args: &[&str]) {
        let st = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .status()
            .unwrap();
        assert!(st.success());
    }

    fn wait(w: &mut Workbench, cond: impl Fn(&Workbench) -> bool) {
        for _ in 0..200 {
            w.tick();
            if cond(w) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("等待超时");
    }

    #[test]
    fn a_workspace_file_opens_as_one_project_with_every_folder_usable() {
        let base = tmp("workspace");
        for d in ["a", "b"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(base.join("a"))
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(base.join("a/one.txt"), "needle one\n").unwrap();
        std::fs::write(base.join("b/two.txt"), "needle two\n").unwrap();
        let file = base.join("demo.code-workspace");
        std::fs::write(
            &file,
            r#"{ "folders": [{ "path": "a" }, { "path": "b" }] }"#,
        )
        .unwrap();

        let mut w = Workbench::with_dirs(vec![], false, Arc::new(|| {}));
        assert_eq!(w.open_dir(&file).unwrap().name, "demo");
        wait(&mut w, |w| w.file_index().len() == 2);

        let names = |w: &mut Workbench, rel: &str| -> Vec<String> {
            w.listing(rel).into_iter().map(|e| e.name).collect()
        };
        assert_eq!(names(&mut w, ""), ["a", "b"]);
        assert_eq!(names(&mut w, "b"), ["two.txt"]);
        assert_eq!(w.search_in_project("needle", 10).len(), 2);

        // 第二个文件夹里的文件：打开、编辑、保存写到它自己的位置
        w.open_file("b/two.txt");
        w.begin_edit().unwrap();
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "changed\n".into();
        assert!(matches!(w.save_edit(false), SaveResult::Saved));
        assert_eq!(
            std::fs::read_to_string(base.join("b/two.txt")).unwrap(),
            "changed\n"
        );
        assert!(matches!(w.save_edit_as("b/copy.txt"), SaveResult::Saved));
        assert!(base.join("b/copy.txt").is_file());
        assert_eq!(
            w.preview_doc("b/copy.txt"),
            (Some(base.join("b")), "copy.txt".to_string())
        );

        // 增删改名只在文件夹里面；顶层和文件夹本身不能动
        assert_eq!(w.create_file("b", "new.txt").unwrap(), "b/new.txt");
        assert_eq!(
            w.rename_entry("b/new.txt", "kept.txt").unwrap(),
            "b/kept.txt"
        );
        assert!(base.join("b/kept.txt").is_file());
        w.delete_entry("b/kept.txt", None).unwrap();
        assert!(!base.join("b/kept.txt").exists());
        assert!(w.create_file("", "stray.txt").is_err());
        assert!(w.create_dir("", "stray").is_err());
        assert!(w.rename_entry("b", "c").is_err());
        assert!(w.delete_entry("b", None).is_err());
        assert!(base.join("b/two.txt").is_file());

        // 终端里点到的路径
        let open = |r: &str| PathResolution::Open(r.into());
        let abs = base.join("b/two.txt").display().to_string();
        assert_eq!(w.resolve_terminal_path(None, &abs), open("b/two.txt"));
        let cwd = base.join("b");
        assert_eq!(
            w.resolve_terminal_path(Some(&cwd), "two.txt"),
            open("b/two.txt")
        );
        assert_eq!(
            w.resolve_terminal_path(Some(&cwd), "../a/one.txt"),
            open("a/one.txt")
        );

        // 源代码管理：第一个文件夹的改动带上文件夹名，暂存时换回仓库内路径
        w.refresh_git();
        wait(&mut w, |w| w.change_groups().1.len() == 1);
        assert_eq!(w.change_groups().1[0].path, "a/one.txt");
        assert!(w.git_stage(vec!["a/one.txt".into()]));
        wait(&mut w, |w| w.change_groups().0.len() == 1);
        assert!(!w.git_stage(vec!["b/two.txt".into()]));

        // 改了工作区文件，刷新后生效
        std::fs::write(&file, r#"{ "folders": [{ "path": "b" }] }"#).unwrap();
        w.rescan();
        assert_eq!(names(&mut w, ""), ["b"]);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn find_replace_is_undoable_and_reports_the_count() {
        let mut e = EditState {
            text: "a b a b a\n".into(),
            orig: "a b a b a\n".into(),
            base_rev: String::new(),
            crlf: false,
            changed_on_disk: false,
            disk_generation: 0,
            live: crate::live::LiveHighlight::new("t.rs", vec!["a b a b a".into()], None),
            undo: Vec::new(),
            redo: Vec::new(),
            last_record: None,
        };
        let all = |e: &EditState, q: &str| crate::editing::find_matches(&e.text, q, false);
        let first = all(&e, "a")[..1].to_vec();
        assert_eq!(e.replace_ranges(&first, "x"), 1);
        assert_eq!(e.text, "x b a b a\n");
        let rest = all(&e, "A");
        assert_eq!(e.replace_ranges(&rest, "yy"), 2);
        assert_eq!(e.text, "x b yy b yy\n");
        assert_eq!(e.replace_ranges(&[], "q"), 0, "没有匹配不动文本也不压栈");
        // 每次替换单独一条撤销，⌘Z 逐步回到原文
        e.undo(None);
        assert_eq!(e.text, "x b a b a\n");
        e.undo(None);
        assert_eq!(e.text, "a b a b a\n");
        assert!(!e.dirty());
        e.redo(None);
        assert_eq!(e.text, "x b a b a\n");
    }

    #[test]
    fn undo_redo_walks_back_and_forth_and_survives_record() {
        let mut e = EditState {
            text: "one\n".into(),
            orig: "one\n".into(),
            base_rev: String::new(),
            crlf: false,
            changed_on_disk: false,
            disk_generation: 0,
            live: crate::live::LiveHighlight::new("t.rs", vec!["one".into()], None),
            undo: Vec::new(),
            redo: Vec::new(),
            last_record: None,
        };
        // 连续两次单字符打字在窗口期内合并成一条撤销
        e.text = "oneX\n".into();
        e.record("one\n".into(), Some((3, 3)), true);
        e.text = "oneXY\n".into();
        e.record("oneX\n".into(), Some((4, 4)), true);
        assert_eq!(e.undo.len(), 1, "连续打字只占一条");

        // 粘贴类大改动单独成条，并清空重做
        e.undo(Some((5, 5)));
        assert_eq!(e.text, "one\n");
        assert!(!e.dirty(), "撤销回原文后不再是脏的");
        assert_eq!(e.redo.len(), 1);
        e.redo(Some((3, 3)));
        assert_eq!(e.text, "oneXY\n");
        // 粘贴：文本先被改，界面随后用改动前的文本记录
        e.text = "oneXY\npasted\n".into();
        e.record("oneXY\n".into(), Some((5, 5)), false);
        assert!(e.can_undo() && !e.can_redo(), "新改动清空重做栈");

        // 连续撤销能逐条回到更早的状态
        e.undo(None);
        assert_eq!(e.text, "oneXY\n");
        e.undo(None);
        assert_eq!(e.text, "one\n", "合并的打字一次退回打字前");
        assert!(!e.can_undo());
    }

    #[test]
    fn undo_stack_is_capped() {
        let mut e = EditState {
            text: String::new(),
            orig: String::new(),
            base_rev: String::new(),
            crlf: false,
            changed_on_disk: false,
            disk_generation: 0,
            live: crate::live::LiveHighlight::new("t.rs", vec![], None),
            undo: Vec::new(),
            redo: Vec::new(),
            last_record: None,
        };
        for i in 0..250 {
            let before = e.text.clone();
            e.text = "x".repeat(i + 1);
            e.record(before, None, false);
        }
        assert_eq!(e.undo.len(), 200, "撤销栈有上限");
    }

    #[test]
    fn tree_create_rename_and_delete_update_tabs_and_state() {
        let root = tmp("fsmgmt");
        let repo = root.join("p");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        let mut w = Workbench::with_dirs(vec![repo.clone()], false, Arc::new(|| {}));
        wait(&mut w, |w| w.selected().is_some());

        // 新建：成功返回相对路径；重复、敏感名被拒绝
        assert_eq!(w.create_file("", "new.rs").unwrap(), "new.rs");
        assert!(repo.join("new.rs").exists());
        assert!(w.create_file("", "new.rs").is_err(), "重复创建拒绝");
        assert_eq!(
            w.create_file("", ".env").unwrap(),
            ".env",
            "本机用户可以建 .env"
        );
        assert!(w.create_file("", ".git").is_err(), ".git 仍然拒绝");
        assert_eq!(w.create_dir("", "docs/guide").unwrap(), "docs/guide");

        // 重命名：打开的标签跟随改名
        w.open_file("new.rs");
        assert_eq!(
            w.rename_entry("new.rs", "renamed.rs").unwrap(),
            "renamed.rs"
        );
        assert_eq!(w.active_tab().unwrap().rel, "renamed.rs", "标签跟随改名");
        assert!(repo.join("renamed.rs").exists() && !repo.join("new.rs").exists());

        // 删除：脏标签拒绝；保存后放行并关闭受影响标签
        w.begin_edit().unwrap();
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "x\n".into();
        assert!(
            w.delete_entry("renamed.rs", None).is_err(),
            "有未保存修改时拒绝删除"
        );
        assert_eq!(w.save_edit(false), SaveResult::Saved);
        w.discard_edit();
        assert!(w.delete_entry("renamed.rs", None).is_ok());
        assert!(w.tabs().is_empty(), "受影响标签被关闭");
        assert!(!repo.join("renamed.rs").exists());

        // 删除目录连子树：子树里的标签被关闭，其他标签保留
        w.create_file("", "keep.txt").unwrap();
        w.create_file("docs/guide", "d.md").unwrap();
        w.open_file("keep.txt");
        w.open_file("docs/guide/d.md");
        w.delete_entry("docs", None).unwrap();
        assert!(!repo.join("docs").exists());
        let rels: Vec<&str> = w.tabs().iter().map(|t| t.rel.as_str()).collect();
        assert_eq!(rels, ["keep.txt"], "子树标签被关闭，其他保留");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn split_loc_takes_line_and_drops_column() {
        assert_eq!(split_loc("src/app.rs"), ("src/app.rs", None));
        assert_eq!(split_loc("src/app.rs:215"), ("src/app.rs", Some(215)));
        assert_eq!(
            split_loc("src/app.rs:215:5"),
            ("src/app.rs", Some(215)),
            "编译器输出带列号，行号取左边那个"
        );
        assert_eq!(
            split_loc("C:/proj/a.rs:7"),
            ("C:/proj/a.rs", Some(7)),
            "盘符冒号不当作行号"
        );
        assert_eq!(split_loc("a.rs:0"), ("a.rs", None), "行号从 1 开始");
        assert_eq!(split_loc(":12"), (":12", None));
    }

    #[test]
    fn terminal_paths_resolve_inside_the_project_only() {
        let root = tmp("termpath");
        let proj = root.join("proj");
        std::fs::create_dir_all(proj.join("crates/a/src")).unwrap();
        std::fs::create_dir_all(proj.join("crates/b/src")).unwrap();
        std::fs::write(proj.join("crates/a/src/lib.rs"), "a\n").unwrap();
        std::fs::write(proj.join("crates/b/src/lib.rs"), "b\n").unwrap();
        std::fs::write(proj.join("README.md"), "r\n").unwrap();
        std::fs::write(proj.join(".env"), "SECRET=1\n").unwrap();
        std::fs::write(root.join("outside.rs"), "x\n").unwrap();
        let index: Vec<String> = ["README.md", "crates/a/src/lib.rs", "crates/b/src/lib.rs"]
            .map(String::from)
            .to_vec();
        let r = |cwd: Option<&std::path::Path>, raw: &str| {
            resolve_terminal_path(&proj, cwd, &index, raw)
        };

        assert_eq!(
            r(None, "./README.md"),
            PathResolution::Open("README.md".into()),
            "项目根相对路径"
        );
        assert_eq!(
            r(None, "crates\\a\\src\\lib.rs"),
            PathResolution::Open("crates/a/src/lib.rs".into()),
            "Windows 分隔符"
        );
        let abs = proj.join("crates/b/src/lib.rs");
        assert_eq!(
            r(None, &abs.to_string_lossy()),
            PathResolution::Open("crates/b/src/lib.rs".into()),
            "项目内绝对路径折回相对路径"
        );
        assert_eq!(
            r(None, &format!("file://{}", abs.display())),
            PathResolution::Open("crates/b/src/lib.rs".into())
        );
        let cwd = proj.join("crates/a");
        assert_eq!(
            r(Some(&cwd), "src/lib.rs"),
            PathResolution::Open("crates/a/src/lib.rs".into()),
            "优先按会话启动目录解析，同名文件不会选错"
        );
        assert_eq!(
            r(Some(&cwd), "../b/src/lib.rs"),
            PathResolution::Open("crates/b/src/lib.rs".into())
        );
        assert_eq!(
            r(None, "a/crates/a/src/lib.rs"),
            PathResolution::Open("crates/a/src/lib.rs".into()),
            "git diff 的 a/ 前缀走后缀匹配"
        );
        assert_eq!(
            r(None, "src/lib.rs"),
            PathResolution::Candidates(vec![
                "crates/a/src/lib.rs".into(),
                "crates/b/src/lib.rs".into()
            ]),
            "无法确认时列出候选"
        );
        assert_eq!(r(None, "nope.rs"), PathResolution::NotFound);
        assert_eq!(
            r(None, &root.join("outside.rs").to_string_lossy()),
            PathResolution::Outside,
            "项目外绝对路径不自动打开"
        );
        assert_eq!(
            r(None, "../outside.rs"),
            PathResolution::NotFound,
            "相对路径逃出项目不会打开"
        );
        assert_eq!(
            r(None, ".env"),
            PathResolution::Open(".env".into()),
            "本机用户可以从终端路径打开 .env"
        );
    }

    #[test]
    fn project_tree_git_changes_and_diff_tabs_work_together() {
        let root = tmp("flow");
        let repo = root.join("proj");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("src/a.rs"), "one\n").unwrap();
        std::fs::write(repo.join(".env"), "SECRET=1\n").unwrap();
        git(&repo, &["add", "src"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        std::fs::write(repo.join("src/a.rs"), "one\ntwo\n").unwrap();
        std::fs::write(repo.join("new.txt"), "n\n").unwrap();

        let mut w = Workbench::with_dirs(vec![repo.clone()], false, Arc::new(|| {}));
        wait(&mut w, |w| w.selected().is_some());
        assert_eq!(w.projects()[0].name, "proj");
        wait(&mut w, |w| w.change_count() == 3); // a.rs、new.txt，以及 git 眼里同样是未跟踪的 .env
        assert_eq!(w.branch(), Some("main"));

        let rows = w.tree_rows();
        assert!(
            rows.iter().any(|r| r.name == "src" && r.is_dir && r.dirty),
            "含改动的目录有标记"
        );
        assert!(rows.iter().any(|r| r.name == ".env"), "本机文件树显示 .env");
        assert!(!rows.iter().any(|r| r.name == ".git"), "不显示 .git");
        assert_eq!(
            rows.iter().find(|r| r.name == "new.txt").unwrap().status,
            Some(('U', Tone::Added))
        );

        w.toggle_dir("src");
        let rows = w.tree_rows();
        let a = rows.iter().find(|r| r.rel == "src/a.rs").unwrap();
        assert_eq!((a.depth, a.status), (1, Some(('M', Tone::Modified))));

        let (staged, unstaged) = w.change_groups();
        assert!(staged.is_empty() && unstaged.len() == 3);
        let c = unstaged
            .iter()
            .find(|c| c.path == "src/a.rs")
            .unwrap()
            .clone();
        w.open_change(&c, false);
        wait(&mut w, |w| {
            w.active_tab()
                .is_some_and(|t| t.lines.iter().any(|l| l == "+two"))
        });
        w.open_file("src/a.rs");
        assert_eq!(w.tabs().len(), 2);
        assert_eq!(w.active_tab().unwrap().lines, ["one", "two"]);

        // 文件被改动后（例如 AI 在写）标签页会自动刷新
        std::thread::sleep(Duration::from_millis(1100));
        std::fs::write(repo.join("src/a.rs"), "one\ntwo\nthree\n").unwrap();
        w.last_file_poll = Instant::now() - FILE_POLL;
        wait(&mut w, |w| {
            w.active_tab().is_some_and(|t| t.lines.len() == 3)
        });

        w.open_file(".env");
        assert_eq!(
            w.active_tab().unwrap().lines,
            ["SECRET=1"],
            "本机可以读 .env"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn local_quick_open_and_search_cover_env_files() {
        let repo = tmp("search-env");
        std::fs::write(repo.join(".env"), "API_TOKEN=abc\n").unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join(".git/config"), "API_TOKEN=git\n").unwrap();
        let mut w = Workbench::with_dirs(vec![repo.clone()], false, Arc::new(|| {}));
        wait(&mut w, |w| w.file_index().iter().any(|f| f == ".env"));
        let hits: Vec<String> = w
            .search_in_project("api_token", 10)
            .into_iter()
            .map(|h| h.rel)
            .collect();
        assert_eq!(hits, [".env"], "搜得到 .env，搜不到 .git 内部");
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn ignored_entries_are_marked_in_the_tree_but_tracked_files_are_not() {
        let repo = tmp("ignored");
        git(&repo, &["init", "-q", "-b", "main"]);
        for d in ["build/sub", "src"] {
            std::fs::create_dir_all(repo.join(d)).unwrap();
        }
        for (f, text) in [
            (".gitignore", "build/\n*.log\n!keep.log\nkept.txt\n"),
            ("build/sub/out.bin", "x"),
            ("src/a.log", "x"),
            ("src/a.rs", "x"),
            ("keep.log", "x"),
            ("kept.txt", "x"),
        ] {
            std::fs::write(repo.join(f), text).unwrap();
        }
        git(&repo, &["add", "-f", "kept.txt"]); // 匹配忽略规则但已被跟踪
        let mut w = Workbench::with_dirs(vec![repo.clone()], true, Arc::new(|| {}));
        w.select(Some(0));
        for d in ["build", "build/sub", "src"] {
            w.expand_dir(d);
        }
        wait(&mut w, |w| !w.git.ignored.is_empty());
        let mut got: Vec<String> = w
            .tree_rows()
            .into_iter()
            .filter(|r| r.ignored)
            .map(|r| r.rel)
            .collect();
        got.sort();
        assert_eq!(
            got,
            ["build", "build/sub", "build/sub/out.bin", "src/a.log"]
        );
        std::fs::remove_dir_all(&repo).ok();
    }

    #[test]
    fn highlight_arrives_in_the_background_and_unchanged_lines_keep_their_colors_on_reload() {
        let root = tmp("hl");
        let repo = root.join("p");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.rs"), "fn a() {}\nlet x = 1;\n").unwrap();
        let mut w = Workbench::with_dirs(vec![repo.clone()], false, Arc::new(|| {}));
        wait(&mut w, |w| w.selected().is_some());
        w.open_file("a.rs");
        assert!(
            w.active_tab().unwrap().hl.iter().all(|r| r.is_empty()),
            "刚打开时还是纯文本，不阻塞界面"
        );
        wait(&mut w, |w| {
            w.active_tab()
                .is_some_and(|t| t.hl.len() == 2 && t.hl.iter().all(|r| !r.is_empty()))
        });

        // 改写第二行：第一行没变，旧颜色立刻保留；第二行里改动之前的部分保留，新内容等新的高亮到达
        std::thread::sleep(Duration::from_millis(1100));
        std::fs::write(repo.join("a.rs"), "fn a() {}\nlet y = 22;\n").unwrap();
        w.last_file_poll = Instant::now() - FILE_POLL;
        w.tick();
        let t = w.active_tab().unwrap();
        assert_eq!(t.lines[1], "let y = 22;");
        assert!(!t.hl[0].is_empty(), "第一行沿用旧高亮");
        assert!(
            t.hl[1]
                .iter()
                .any(|r| r.class == crate::highlight::Class::Keyword)
                && !t.hl[1]
                    .iter()
                    .any(|r| r.class == crate::highlight::Class::Number),
            "第二行里没变的 let 保持着色，新的 22 等重算：{:?}",
            t.hl[1]
        );
        wait(&mut w, |w| {
            w.active_tab().is_some_and(|t| {
                t.hl.len() == 2
                    && t.hl[1]
                        .iter()
                        .any(|r| r.class == crate::highlight::Class::Number)
            })
        });
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn opening_a_file_straight_into_edit_mode_still_gets_its_colors() {
        // 可编辑文件打开即进入编辑：此刻查看用的后台高亮还没算完，编辑缓冲不能把“空高亮”当成现成结果沿用
        let root = tmp("hl-edit-first");
        let repo = root.join("p");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(
            repo.join("a.py"),
            "import os\n\ndef main():\n    return \"x\"\n",
        )
        .unwrap();
        let mut w = Workbench::with_dirs(vec![repo.clone()], false, Arc::new(|| {}));
        wait(&mut w, |w| w.selected().is_some());
        w.open_file("a.py");
        assert!(
            w.active_tab().unwrap().hl.is_empty()
                || w.active_tab().unwrap().hl.iter().all(|r| r.is_empty()),
            "刚打开时高亮还没到"
        );
        w.begin_edit().unwrap();
        wait(&mut w, |w| {
            w.active_tab()
                .and_then(|t| t.edit.as_ref())
                .is_some_and(|e| {
                    e.live.runs().iter().any(|r| {
                        r.iter()
                            .any(|x| x.class == crate::highlight::Class::Keyword)
                    })
                })
        });
        let _ = std::fs::remove_dir_all(root);
    }

    fn wait_idle(w: &mut Workbench) {
        wait(w, |w| w.busy_op().is_none());
    }

    #[test]
    fn switching_projects_keeps_dirty_edits_undo_and_reading_position() {
        let root = tmp("switch");
        let p1 = root.join("p1");
        let p2 = root.join("p2");
        std::fs::create_dir_all(&p1).unwrap();
        std::fs::create_dir_all(&p2).unwrap();
        git(&p1, &["init", "-q", "-b", "main"]);
        git(&p2, &["init", "-q", "-b", "main"]);
        std::fs::write(p1.join("a.txt"), "one\n").unwrap();
        std::fs::write(p1.join("b.txt"), "bee\n").unwrap();
        std::fs::write(p2.join("c.txt"), "sea\n").unwrap();
        let mut w = Workbench::with_dirs(vec![p1.clone(), p2.clone()], false, Arc::new(|| {}));
        let i1 = w.projects().iter().position(|p| p.name == "p1").unwrap();
        let i2 = w.projects().iter().position(|p| p.name == "p2").unwrap();

        // 项目 A：两个标签，b.txt 有未保存修改与撤销记录，并回报了阅读位置
        w.open_file("a.txt");
        w.open_file("b.txt");
        w.begin_edit().unwrap();
        {
            let e = w.active_tab_mut().unwrap().edit.as_mut().unwrap();
            e.text = "BEE\n".into();
            e.record("bee\n".into(), Some((1, 1)), false);
        }
        w.note_view("b.txt", Some((1, 3)), 42.0);

        // A → B → A：标签顺序、活动标签、脏内容、撤销记录与阅读位置原样恢复
        w.select(Some(i2));
        assert_eq!(w.selected(), Some(i2));
        w.open_file("c.txt");
        w.select(Some(i1));
        let rels: Vec<&str> = w.tabs().iter().map(|t| t.rel.as_str()).collect();
        assert_eq!(rels, ["a.txt", "b.txt"], "标签顺序保持");
        assert_eq!(w.active(), 1, "回到离开时的活动标签");
        let t = w.active_tab().unwrap();
        assert!(
            t.restore_view == Some((Some((1, 3)), 42.0)),
            "阅读位置带回来：{:?}",
            t.restore_view
        );
        assert!(
            t.edit
                .as_ref()
                .is_some_and(|e| e.dirty() && e.text == "BEE\n"),
            "脏文件的编辑缓冲保留"
        );
        let e = w.active_tab_mut().unwrap().edit.as_mut().unwrap();
        e.undo(None);
        assert_eq!(e.text, "bee\n", "撤销记录跟着走");

        // 再切到 B：快照再次保存（撤销后变干净的内容也一样）
        w.select(Some(i2));
        w.select(Some(i1));
        assert_eq!(
            w.active_tab().unwrap().edit.as_ref().unwrap().text,
            "bee\n",
            "干净后的内容同步保留"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn edit_save_conflict_force_and_line_endings() {
        let root = tmp("edit");
        let repo = root.join("p");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(repo.join("win.txt"), "a\r\nb\r\n").unwrap();
        std::fs::write(repo.join("bin.dat"), [0u8, 1, 2]).unwrap();
        std::fs::write(repo.join("latin.txt"), [0x66u8, 0xe9, 0x0a]).unwrap(); // 不是 UTF-8
        std::fs::write(repo.join(".env"), "K=1\n").unwrap();
        let mut w = Workbench::with_dirs(vec![repo.clone()], false, Arc::new(|| {}));
        wait(&mut w, |w| w.selected().is_some());

        w.open_file(".env");
        w.begin_edit().expect("本机可以编辑 .env");
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "K=2\n".into();
        assert!(matches!(w.save_edit(false), SaveResult::Saved));
        assert_eq!(std::fs::read_to_string(repo.join(".env")).unwrap(), "K=2\n");

        for f in ["bin.dat", "latin.txt"] {
            w.open_file(f);
            assert!(w.begin_edit().is_err(), "{f} 不能编辑");
            assert!(w.active_tab().unwrap().edit.is_none());
        }

        w.open_file("a.txt");
        w.begin_edit().unwrap();
        assert!(!w.active_tab().unwrap().edit.as_ref().unwrap().dirty());
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "one\nTWO\nthree\n".into();
        assert!(
            w.active_tab().unwrap().edit.as_ref().unwrap().dirty()
                && w.active_tab().unwrap().title().starts_with('●'),
            "未保存有标记"
        );
        assert!(!w.end_edit_if_clean(), "有未保存的修改时不能直接退出编辑");
        assert_eq!(w.save_edit(false), SaveResult::Saved);
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "one\nTWO\nthree\n"
        );
        assert_eq!(
            w.active_tab().unwrap().lines,
            ["one", "TWO", "three"],
            "查看内容同步更新"
        );
        assert!(w.end_edit_if_clean());

        // CRLF 文件保存后仍是 CRLF
        w.open_file("win.txt");
        w.begin_edit().unwrap();
        assert_eq!(
            w.active_tab().unwrap().edit.as_ref().unwrap().text,
            "a\nb\n"
        );
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "a\nB\n".into();
        assert_eq!(w.save_edit(false), SaveResult::Saved);
        assert_eq!(std::fs::read(repo.join("win.txt")).unwrap(), b"a\r\nB\r\n");

        // 编辑期间文件被别处改了（例如 AI）：保存报冲突，磁盘内容不被覆盖；强制覆盖后才写入
        w.open_file("a.txt");
        w.begin_edit().unwrap();
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "mine\n".into();
        std::thread::sleep(Duration::from_millis(1100));
        std::fs::write(repo.join("a.txt"), "theirs\n").unwrap();
        w.last_file_poll = Instant::now() - FILE_POLL;
        w.tick();
        assert!(
            w.active_tab()
                .unwrap()
                .edit
                .as_ref()
                .unwrap()
                .changed_on_disk,
            "提醒磁盘上已变化"
        );
        assert_eq!(
            w.active_tab().unwrap().edit.as_ref().unwrap().text,
            "mine\n",
            "自动刷新不会冲掉编辑缓冲"
        );
        assert_eq!(w.save_edit(false), SaveResult::Conflict);
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "theirs\n"
        );
        assert_eq!(w.save_edit(true), SaveResult::Saved);
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "mine\n"
        );

        // 放弃修改：回到磁盘上的内容
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "junk".into();
        w.discard_edit();
        wait(&mut w, |w| {
            w.active_tab()
                .is_some_and(|t| t.edit.is_none() && t.lines == ["mine"])
        });
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn stage_commit_and_push_through_the_workbench_with_confirmation() {
        let root = tmp("ops");
        let remote = root.join("remote.git");
        let repo = root.join("p");
        std::fs::create_dir_all(&remote).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        git(&remote, &["init", "-q", "--bare", "-b", "main"]);
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "t"]);
        git(&repo, &["config", "user.email", "t@t"]);
        git(&repo, &["remote", "add", "origin", "../remote.git"]);
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        std::fs::write(repo.join("b.txt"), "2\n").unwrap();
        let mut w = Workbench::with_dirs(vec![repo.clone()], false, Arc::new(|| {}));
        wait(&mut w, |w| w.selected().is_some());
        wait(&mut w, |w| w.change_count() == 2);

        assert!(w.git_stage(vec!["a.txt".into()]));
        assert!(!w.git_stage(vec!["b.txt".into()]), "同一时间只跑一个操作");
        wait_idle(&mut w);
        wait(&mut w, |w| w.change_groups().0.len() == 1);
        assert!(w.git_commit("  ".into()), "空说明会启动但以错误结束");
        wait_idle(&mut w);
        assert!(!w.last_op.as_ref().unwrap().ok);
        assert_eq!(w.commits_made, 0);
        assert!(w.git_commit("first".into()));
        wait_idle(&mut w);
        assert!(w.last_op.as_ref().unwrap().ok, "{:?}", w.last_op);
        assert_eq!(w.commits_made, 1);
        wait(&mut w, |w| {
            w.change_groups().0.is_empty() && w.change_count() == 1
        });

        // 没有经过确认不能推送
        assert!(!w.confirm_push());
        w.request_push_plan();
        wait(&mut w, |w| matches!(w.push_plan(), PlanState::Ready(_)));
        let PlanState::Ready(plan) = w.push_plan() else {
            unreachable!()
        };
        assert_eq!(
            (plan.ahead, plan.remote.as_str(), plan.new_upstream),
            (1, "origin", true)
        );
        w.dismiss_push_plan();
        assert!(!w.confirm_push(), "取消后不能推送");
        assert!(
            std::process::Command::new("git")
                .args(["rev-parse", "--verify", "-q", "main"])
                .current_dir(&remote)
                .status()
                .unwrap()
                .code()
                != Some(0),
            "取消时远端什么都没收到"
        );

        w.request_push_plan();
        wait(&mut w, |w| matches!(w.push_plan(), PlanState::Ready(_)));
        assert!(w.confirm_push());
        wait_idle(&mut w);
        assert!(w.last_op.as_ref().unwrap().ok, "{:?}", w.last_op);
        let top = std::process::Command::new("git")
            .args(["log", "-1", "--format=%s", "main"])
            .current_dir(&remote)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&top.stdout).trim(), "first");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_save_temp_file_never_shows_up_in_the_tree_or_the_change_list() {
        assert!(is_transient(".rd-write-0123abcd.tmp") && is_transient("src/.rd-write-ff.tmp"));
        assert!(
            !is_transient("rd-write.tmp")
                && !is_transient(".rd-write-x.txt")
                && !is_transient("a.tmp")
        );
        let root = tmp("transient");
        let repo = root.join("p");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("real.txt"), "x").unwrap();
        std::fs::write(repo.join(".rd-write-0123abcd.tmp"), "half written").unwrap();
        let mut w = Workbench::with_dirs(vec![repo.clone()], false, Arc::new(|| {}));
        wait(&mut w, |w| w.selected().is_some());
        wait(&mut w, |w| w.change_count() >= 1);
        std::thread::sleep(Duration::from_millis(100));
        w.tick();
        let (_, unstaged) = w.change_groups();
        assert_eq!(
            unstaged.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
            ["real.txt"]
        );
        assert!(!w.tree_rows().iter().any(|r| r.name.contains(".rd-write-")));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn remote_close_is_refused_while_the_host_has_unsaved_edits_in_that_project() {
        let root = tmp("remote_close");
        let p1 = root.join("p1");
        std::fs::create_dir_all(&p1).unwrap();
        git(&p1, &["init", "-q", "-b", "main"]);
        std::fs::write(p1.join("a.txt"), "one\n").unwrap();
        let mut w = Workbench::with_dirs(vec![p1.clone()], false, Arc::new(|| {}));
        let id = w.projects()[0].id.clone();
        w.open_file("a.txt");
        w.begin_edit().unwrap();
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "ONE\n".into();
        w.tick();
        let reg = w.registry();
        assert!(reg.try_remove(&id).is_err(), "有未保存修改时远程不能关闭");
        assert_eq!(w.projects().len(), 1);
        assert!(w.project_has_unsaved(&id), "编辑内容仍在");

        w.active_tab_mut().unwrap().edit = None;
        w.tick();
        assert!(reg.try_remove(&id).is_ok(), "没有未保存修改后可以关闭");
    }

    #[test]
    fn a_remote_close_racing_the_first_edit_does_not_drop_the_workspace() {
        let root = tmp("remote_close_race");
        let p1 = root.join("p1");
        std::fs::create_dir_all(&p1).unwrap();
        git(&p1, &["init", "-q", "-b", "main"]);
        std::fs::write(p1.join("a.txt"), "one\n").unwrap();
        let mut w = Workbench::with_dirs(vec![p1.clone()], false, Arc::new(|| {}));
        let id = w.projects()[0].id.clone();
        w.tick(); // 此时还没有脏编辑，保护名单是空的
        w.open_file("a.txt");
        w.begin_edit().unwrap();
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "ONE\n".into();
        // 在下一次 tick 登记保护之前，远程关闭到达并成功
        assert!(w.registry().try_remove(&id).is_ok());
        w.tick();
        assert_eq!(w.projects().len(), 1, "有未保存修改的项目被放回");
        assert!(w.project_has_unsaved(&id), "编辑内容原样保留");
        assert_eq!(w.active_project_id(), Some(id.as_str()));
    }

    #[test]
    fn two_dirty_projects_closed_remotely_are_both_kept() {
        let root = tmp("two_dirty");
        let (p1, p2) = (root.join("p1"), root.join("p2"));
        for (d, f) in [(&p1, "a.txt"), (&p2, "b.txt")] {
            std::fs::create_dir_all(d).unwrap();
            git(d, &["init", "-q", "-b", "main"]);
            std::fs::write(d.join(f), "one\n").unwrap();
        }
        let mut w = Workbench::with_dirs(vec![p1.clone(), p2.clone()], false, Arc::new(|| {}));
        let (id1, id2) = (w.projects()[0].id.clone(), w.projects()[1].id.clone());
        w.open_file("a.txt");
        w.begin_edit().unwrap();
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "ONE\n".into();
        w.select(Some(1));
        w.open_file("b.txt");
        w.begin_edit().unwrap();
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "TWO\n".into();
        // 保护名单还没来得及登记，两个项目先后被远程关掉
        let reg = w.registry();
        assert!(reg.try_remove(&id1).is_ok() && reg.try_remove(&id2).is_ok());
        w.tick();
        assert_eq!(w.projects().len(), 2, "两个有未保存修改的项目都放回");
        assert!(
            w.project_has_unsaved(&id1) && w.project_has_unsaved(&id2),
            "两份编辑内容都在"
        );
        let _ = w;
    }

    #[test]
    fn close_project_drops_only_its_workspace_and_save_all_covers_inactive_projects() {
        let root = tmp("close");
        let p1 = root.join("p1");
        let p2 = root.join("p2");
        std::fs::create_dir_all(&p1).unwrap();
        std::fs::create_dir_all(&p2).unwrap();
        git(&p1, &["init", "-q", "-b", "main"]);
        git(&p2, &["init", "-q", "-b", "main"]);
        std::fs::write(p1.join("a.txt"), "one\n").unwrap();
        std::fs::write(p2.join("b.txt"), "two\n").unwrap();
        let mut w = Workbench::with_dirs(vec![p1.clone(), p2.clone()], false, Arc::new(|| {}));
        let id1 = w.projects()[0].id.clone();
        let id2 = w.projects()[1].id.clone();

        // p1 编辑成脏文件后切到 p2：p1 的状态和未保存修改仍在
        w.open_file("a.txt");
        w.begin_edit().unwrap();
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "ONE\n".into();
        assert!(w.project_has_unsaved(&id1));
        w.select(Some(1));
        w.open_file("b.txt");
        assert!(w.has_unsaved(), "非活动项目的未保存修改也算未保存");
        assert!(w.project_has_unsaved(&id1) && !w.project_has_unsaved(&id2));

        // save_all 覆盖所有已打开项目，且保存后仍回到原激活项目
        let failed = w.save_all();
        assert!(failed.is_empty(), "{failed:?}");
        assert_eq!(std::fs::read_to_string(p1.join("a.txt")).unwrap(), "ONE\n");
        assert_eq!(
            w.active_project_id(),
            Some(id2.as_str()),
            "保存其它项目不改变当前激活项目"
        );
        assert_eq!(w.tabs().len(), 1, "p2 的标签仍在");

        // 关闭 p1 只丢掉它的工作区，p2 保持原样
        assert!(w.close_project(&id1).is_some());
        assert_eq!(w.projects().len(), 1);
        assert_eq!(w.active_project_id(), Some(id2.as_str()));
        assert_eq!(w.tabs().len(), 1);
        assert!(!w.project_has_unsaved(&id1));
        assert_eq!(w.saved_projects().len(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn selecting_another_project_resets_tabs_and_changes() {
        let root = tmp("select");
        for n in ["a", "b"] {
            let d = root.join(n);
            std::fs::create_dir_all(&d).unwrap();
            git(&d, &["init", "-q", "-b", "main"]);
            std::fs::write(d.join("f.txt"), "x").unwrap();
        }
        let mut w =
            Workbench::with_dirs(vec![root.join("a"), root.join("b")], true, Arc::new(|| {}));
        wait(&mut w, |w| w.change_count() == 1);
        w.open_file("f.txt");
        w.select(Some(1));
        assert!(w.tabs().is_empty() && w.change_count() == 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn branches_are_read_only_while_the_list_is_open() {
        let repo = std::env::temp_dir().join(format!("rd-wb-branches-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["commit", "-q", "--allow-empty", "-m", "one"],
        ] {
            let st = std::process::Command::new("git")
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .current_dir(&repo)
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?}");
        }
        let mut w = Workbench::with_dirs(vec![repo.clone()], false, Arc::new(|| {}));
        wait(&mut w, |w| w.branch() == Some("main"));
        assert_eq!(w.branches(), Some(&[][..]), "没展开就不读");

        w.show_branches(true);
        wait(&mut w, |w| w.branches().is_some_and(|b| !b.is_empty()));
        assert_eq!(w.branches().unwrap()[0].name, "main");
        let _ = std::fs::remove_dir_all(&repo);
    }

    fn repo_with(tag: &str, files: &[(&str, &str)]) -> (PathBuf, Workbench) {
        let repo = tmp(tag).join("p");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        for (name, body) in files {
            std::fs::write(repo.join(name), body).unwrap();
        }
        let mut w = Workbench::with_dirs(vec![repo.clone()], false, Arc::new(|| {}));
        wait(&mut w, |w| w.selected().is_some());
        (repo, w)
    }

    fn poll_disk(w: &mut Workbench) {
        w.last_file_poll = Instant::now() - FILE_POLL;
        w.tick();
    }

    fn rewrite(path: PathBuf, body: &str) {
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(path, body).unwrap();
    }

    fn edit(w: &Workbench) -> &EditState {
        w.active_tab().unwrap().edit.as_ref().unwrap()
    }

    #[test]
    fn an_untouched_editor_follows_the_file_on_disk() {
        let (repo, mut w) = repo_with("follow-clean", &[("a.txt", "one\n")]);
        w.open_file("a.txt");
        w.begin_edit().unwrap();
        rewrite(repo.join("a.txt"), "two\r\nthree\r\n");
        poll_disk(&mut w);
        assert_eq!(edit(&w).text, "two\nthree\n");
        assert!(!edit(&w).dirty() && !edit(&w).changed_on_disk);
        assert_eq!(w.active_tab().unwrap().lines, ["two", "three"]);
        // 基准版本和换行风格都跟着换：接着改、直接保存不报冲突
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "two\nfour\n".into();
        assert_eq!(w.save_edit(false), SaveResult::Saved);
        assert_eq!(
            std::fs::read(repo.join("a.txt")).unwrap(),
            b"two\r\nfour\r\n"
        );
    }

    #[test]
    fn a_touched_file_with_the_same_content_is_not_reported_as_changed() {
        let (repo, mut w) = repo_with("follow-touch", &[("a.txt", "one\n")]);
        w.open_file("a.txt");
        w.begin_edit().unwrap();
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "mine\n".into();
        rewrite(repo.join("a.txt"), "one\n");
        poll_disk(&mut w);
        assert_eq!(edit(&w).text, "mine\n");
        assert!(!edit(&w).changed_on_disk);
    }

    #[test]
    fn an_edited_buffer_is_kept_until_it_is_clean_again() {
        let (repo, mut w) = repo_with("follow-dirty", &[("a.txt", "one\n")]);
        w.open_file("a.txt");
        w.begin_edit().unwrap();
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "mine\n".into();
        rewrite(repo.join("a.txt"), "theirs\n");
        poll_disk(&mut w);
        poll_disk(&mut w);
        assert_eq!(edit(&w).text, "mine\n");
        assert!(edit(&w).changed_on_disk);
        // 手动改回原样：没有要保护的东西了，换成磁盘内容
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "one\n".into();
        poll_disk(&mut w);
        assert_eq!(edit(&w).text, "theirs\n");
        assert!(!edit(&w).changed_on_disk);
    }

    #[test]
    fn a_deleted_file_keeps_the_buffer_and_a_binary_one_leaves_edit_mode() {
        let (repo, mut w) = repo_with("follow-gone", &[("a.txt", "one\n")]);
        w.open_file("a.txt");
        w.begin_edit().unwrap();
        std::fs::remove_file(repo.join("a.txt")).unwrap();
        poll_disk(&mut w);
        assert_eq!(edit(&w).text, "one\n");
        assert!(edit(&w).changed_on_disk);
        rewrite(repo.join("a.txt"), "back\n");
        poll_disk(&mut w);
        assert_eq!(edit(&w).text, "back\n");
        rewrite(repo.join("a.txt"), "\0\0\0");
        poll_disk(&mut w);
        assert!(w.active_tab().unwrap().edit.is_none());
    }

    #[test]
    fn the_file_tree_follows_changes_made_outside_the_app() {
        let (repo, mut w) = repo_with("tree-follow", &[("a.txt", "")]);
        std::fs::create_dir(repo.join("sub")).unwrap();
        let names =
            |w: &mut Workbench| w.tree_rows().into_iter().map(|r| r.rel).collect::<Vec<_>>();
        poll_disk(&mut w);
        w.toggle_dir("sub");
        assert_eq!(names(&mut w), ["sub", "a.txt"]);
        std::fs::write(repo.join("b.txt"), "").unwrap();
        std::fs::write(repo.join("sub/c.txt"), "").unwrap();
        std::fs::remove_file(repo.join("a.txt")).unwrap();
        poll_disk(&mut w);
        assert_eq!(names(&mut w), ["sub", "sub/c.txt", "b.txt"]);
        wait(&mut w, |w| w.file_index().iter().any(|f| f == "sub/c.txt"));
        std::fs::remove_dir_all(repo.join("sub")).unwrap();
        poll_disk(&mut w);
        assert_eq!(names(&mut w), ["b.txt"]);
    }
}
