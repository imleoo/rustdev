//! 远程宿主机视图：登录同一账号后，像手机端一样操作账号下另一台宿主机的项目、文件、git 与 AI 会话。
//! 数据与连接在 `rd_workbench::remote`，这里只管绘制与交互。设计与约束见 docs/Host-UI-Remote-Hosts.md。

use crate::{
    ai_panel,
    git_view::{self, GitAction, PushInfo, PushState},
    panes, terminal,
    tree_view::{self, TreeAction, TreeEdit, TreeEditKind},
    widgets,
};
use eframe::egui::{self, Color32, RichText};
use rd_core::proto::{
    Change, EntryToken, ExternalInfo, ExternalStatus, FEATURE_FILE_OPS, FEATURE_GIT_WRITE,
    FEATURE_WRITE_TEXT,
};
use rd_workbench::{
    highlight::{self, Run},
    remote::{
        AccountView, ClientCfg, HostEntry, Load, Login, Remote, RemoteHost, RemotePush, Status,
    },
    terminals::{assess, Assess, Caveat},
    workbench::{status_of, EditState, Tone, TreeRow},
    Notify,
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::{Duration, Instant},
};

/// 超过这个行数的文件不做语法着色（在界面线程里着色，太大会卡）。
const MAX_HIGHLIGHT_LINES: usize = 5000;
/// 会话、可接管进程、git 状态的轮询间隔。
const POLL: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Side {
    #[default]
    Files,
    Git,
}

#[derive(Clone, PartialEq, Eq)]
enum Open {
    File {
        project: String,
        path: String,
    },
    Diff {
        project: String,
        path: Option<String>,
    },
    /// 单个文件在暂存区或工作区的差异（协议 8 起）
    Change {
        project: String,
        path: String,
        staged: bool,
    },
}

/// 正在编辑的 Markdown：`rev` 是读取时的版本号，保存时带回去做冲突检测。
struct EditBuf {
    project: String,
    path: String,
    ed: EditState,
    /// 已发出、还没收到回执的保存。回执只带版本号，靠 [`InFlight::rev`] 对应到某一次发送：
    /// 只留最后一次的话，连续保存时前一次的回执会对不上号，下一次保存就拿旧版本号、被宿主机判为冲突。
    in_flight: VecDeque<InFlight>,
}

struct InFlight {
    text: String,
    /// `text` 的 SHA-256（hex），和回执里的 rev 比对
    rev: String,
    at: Instant,
}

/// 同时记住的在途保存请求上限，更早的不再等它的回执。
const MAX_IN_FLIGHT: usize = 8;
/// 刚发出保存时不再发新的（连点、基础版本还是旧的必然冲突）；超过这么久没回执（多半被拒绝了，比如冲突）就允许再保存。
/// 再慢的回执也不会错配：回执按内容哈希对应请求。
const SAVE_RETRY_AFTER: Duration = Duration::from_secs(3);

impl EditBuf {
    fn new(project: &str, path: &str, source: &str, rev: &str) -> Self {
        Self {
            project: project.into(),
            path: path.into(),
            ed: EditState::open(path, source, rev),
            in_flight: VecDeque::new(),
        }
    }

    fn dirty(&self) -> bool {
        self.ed.dirty()
    }

    /// 登记一次已发出的保存，`text` 是实际写回的内容（原来的换行风格）。
    fn sent(&mut self, text: &str) {
        let rev = rd_host::files::rev_of(text.as_bytes());
        self.in_flight.retain(|f| f.rev != rev);
        self.in_flight.push_back(InFlight {
            text: text.to_string(),
            rev,
            at: Instant::now(),
        });
        while self.in_flight.len() > MAX_IN_FLIGHT {
            self.in_flight.pop_front();
        }
    }

    /// 正在等某次保存的回执（刚发出不久）。
    fn saving(&self) -> bool {
        self.in_flight
            .back()
            .is_some_and(|f| f.at.elapsed() < SAVE_RETRY_AFTER)
    }

    /// 收到一次保存回执 `rev`：磁盘上现在就是那一次发送的文本，只有编辑缓冲仍和它一致才算保存完。
    /// 返回磁盘上的文本；回执对不上任何已登记的请求（已被忘掉的旧请求）时返回 `None`，
    /// 这时版本号和“未保存”状态都不动。
    fn on_saved(&mut self, rev: &str) -> Option<String> {
        // 只有对上自己发出的那一次保存才能推进基础版本；对不上的回执（比如放弃编辑后又重新开始编辑，旧回执才到）
        // 不能让新缓冲的基础版本变成它：否则下一次保存会越过冲突检查，静默覆盖那次保存写进去的内容
        let i = self.in_flight.iter().position(|f| f.rev == rev)?;
        let sent = self.in_flight.drain(..=i).next_back()?.text;
        self.ed.saved(&sent, rev);
        Some(sent)
    }
}

struct ViewCache {
    key: String,
    lines: Vec<String>,
    hl: Vec<Vec<Run>>,
}

/// 一台宿主机的状态：它的所有项目标签共用（同一条连接同一时刻只挂接一个会话），关掉标签后仍保留。
#[derive(Default)]
struct HostState {
    /// 远程会话 ID → 所属项目 ID（协议里不带项目归属，客户端在新建 / 接管 / 手动切换时记住）
    session_projects: HashMap<u64, String>,
    /// 项目 ID → 该项目在 AI 栏最后挂接的会话 ID
    last_ai: HashMap<String, u64>,
    /// 用户主动关闭（点 ×）的已结束会话，避免 `ListSessions` 回来后又重新出现在页签条上
    dismissed_sessions: HashSet<u64>,
    /// 刚刚发起新建会话、等待对端 `Attached` 回执的所属项目
    pending_new_project: Option<String>,
    /// 刚刚发起接管并同时打开其工作目录，等 `Opened` 回执把接管出来的会话归属到该项目
    pending_takeover_open: bool,
    /// AI 栏当前已经为哪个项目同步过；和目标标签的项目不同就重新跟随，重连时清空
    followed_project: Option<String>,
    /// 上次浏览到的目录：下次打开对话框从这里继续；空串是对端主目录
    last_browse: String,
}

/// 每个远程项目标签自己的界面状态：断线重连后原样保留。
#[derive(Default)]
struct TabState {
    project: Option<String>,
    side: Side,
    expanded: HashSet<(String, String)>,
    /// 已经向对端请求过的目录，避免每帧重复请求；重连与刷新时清空
    asked: HashSet<(String, String)>,
    /// 已经向对端请求过的文件，避免每帧重复请求；重连与刷新时清空
    asked_files: HashSet<(String, String)>,
    open: Option<Open>,
    edit: Option<EditBuf>,
    tool: String,
    cache: Option<ViewCache>,
    kill_confirm: Option<u64>,
    takeover: Option<ExternalInfo>,
    picker: Option<Picker>,
    /// 最近一次 AI 面板可用的行列数：新建/挂接/接管时直接带上，避免先以 30×100 启动再重排
    last_grid: (u16, u16),
    /// 共享会话挂接后，宿主机可能因挂接数变化重设 PTY；只补发一次最终尺寸。
    refit_at: Option<Instant>,
    tree_edit: Option<TreeEdit>,
    tree_edit_focus: bool,
    /// 刚提交的新建 / 改名要在成功后打开或展开的路径：（路径，是不是文件）
    pending_open: Option<(String, bool)>,
    /// 删除确认框：（项目，路径，名字，条目身份）
    delete_confirm: Option<(String, String, String, EntryToken)>,
    commit_msg: String,
    commits_seen: u64,
    collapsed: [bool; 2],
}

/// "打开远程目录"对话框的状态。
struct Picker {
    /// 路径栏里正在编辑的文字
    input: String,
    /// 最近一次同步进路径栏的目录（对端回来的目录变了才覆盖输入）
    synced: String,
    hidden: bool,
    new_name: String,
    init_git: bool,
    /// 新建目录后要自动进入的完整路径
    pending_enter: Option<String>,
    /// 已发出打开请求，等对端回应
    opening: bool,
    /// 新建目录后“自动进入”的那个目录：它的列表到达时保留“初始化 git”的意图，其余目录的列表到达都要清掉
    entering: Option<String>,
    /// 开始等对端回应（打开 / 创建 / 进入新目录）的时刻：对端报错或没有回应时没有别的东西会复位这些状态，按钮会一直卡着
    waiting_since: Option<Instant>,
}

/// 等对端回应最长多久：超过就放弃这次等待，让用户可以重试。
const PICKER_WAIT: Duration = Duration::from_secs(15);

impl Picker {
    /// 对端的目录列表换了目录：草稿（新文件夹名、初始化 git 的勾选）是针对**上一个**目录写的，不能带到这个目录里去创建 / 初始化。
    /// 唯一的例外是刚新建、自动进入的那个目录。
    fn on_listing_path(&mut self, path: &str) {
        if self.synced == path {
            return;
        }
        self.synced = path.to_string();
        self.input = path.to_string();
        self.new_name.clear();
        if self.entering.as_deref() == Some(path) {
            // 刚新建、自动进入的那个目录的列表到了：这时才默认勾上“初始化 git”（它多半是个新项目）
            self.entering = None;
            self.init_git = true;
        } else {
            self.init_git = false;
        }
    }

    fn waiting(&self) -> bool {
        self.opening || self.pending_enter.is_some() || self.entering.is_some()
    }

    /// 每帧调用：等对端回应超过 [`PICKER_WAIT`] 就复位等待状态，返回“刚刚超时”。
    /// 对端对打开 / 创建报错，或者根本没有回应时，`opening` / `pending_enter` / `entering` 不会被任何回执复位，
    /// “打开此目录”按钮就永久灰着。
    fn expire_stuck(&mut self, now: Instant) -> bool {
        if !self.waiting() {
            self.waiting_since = None;
            return false;
        }
        let since = *self.waiting_since.get_or_insert(now);
        if now.saturating_duration_since(since) < PICKER_WAIT {
            return false;
        }
        self.opening = false;
        self.pending_enter = None;
        self.entering = None;
        self.waiting_since = None;
        true
    }

    /// 创建 / 进入新目录的请求还在途：当前显示的仍是旧目录，这时候“打开此目录”会把意图落到错误的目录上。
    fn busy_switching(&self) -> bool {
        self.entering.is_some() || self.pending_enter.is_some()
    }
}

/// 对端回的“已打开”要不要在这个选择器里处理：只有这个选择器自己发过打开请求（`opening`）才认。
/// 以前任何到达的回执都会被新打开的选择器吃掉——上一次请求迟到的回应把界面切到别的项目。
fn accepts_opened(pk: &Picker) -> bool {
    pk.opening
}

/// 一个远程标签 = 一台宿主机上的一个项目；`st.project` 为空表示项目还没读到或这台机器没有项目。
struct RemoteTab {
    entry: HostEntry,
    st: TabState,
    /// 项目名：断线或显示别的宿主机时标签上仍要能认出项目
    title: Option<String>,
}

#[derive(Default)]
struct Dialog {
    target: String,
    code: String,
    error: Option<String>,
}

/// 标签栏里一个远程标签的显示信息。
pub struct StripTab {
    pub title: String,
    pub tooltip: String,
    pub active: bool,
    pub dirty: bool,
}

pub struct RemoteUi {
    cfg: Option<ClientCfg>,
    remote: Option<Remote>,
    notify: Notify,
    tabs: Vec<RemoteTab>,
    hosts: HashMap<Vec<u8>, HostState>,
    active: Option<usize>,
    /// 当前标签所在宿主机的连接，同一宿主机的标签共用。同一时刻只保持一条（server 上同一密钥只留一条连接）
    host: Option<RemoteHost>,
    dialog: Option<Dialog>,
    notices: Vec<(String, bool)>,
    last_poll: Instant,
    last_sessions: Instant,
}

fn green() -> Color32 {
    Color32::from_rgb(60, 190, 100)
}

fn red() -> Color32 {
    Color32::from_rgb(230, 100, 90)
}

fn is_markdown(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".md") || p.ends_with(".markdown")
}

/// `git status --short --branch` 的一行：`(状态字母, 路径)`。重命名取新路径；`##` 开头的分支行不算。
/// `git status --short` 的一行。协议 8 之前的宿主机只给这种文本。
fn parse_status_line(line: &str) -> Option<Change> {
    if line.starts_with("##") || line.len() < 4 {
        return None;
    }
    let (xy, rest) = line.split_at(2);
    let mut xy = xy.chars();
    let (index, worktree) = (xy.next()?, xy.next()?);
    let path = rest.trim_start();
    let (orig, path) = match path.split_once(" -> ") {
        Some((old, new)) => (Some(old.trim_matches('"').to_string()), new),
        None => (None, path),
    };
    let path = path.trim_matches('"');
    (!path.is_empty()).then(|| Change {
        path: path.to_string(),
        orig,
        index,
        worktree,
    })
}

/// 当前项目的改动：协议 8 用结构化的元数据，旧宿主机解析状态文本。
fn changes_of(host: &RemoteHost, pid: &str) -> Vec<Change> {
    match host.project_state(pid).and_then(|s| s.meta.as_ref()) {
        Some(m) => m.changes.clone(),
        None => host
            .git_status
            .get(pid)
            .map(|t| t.lines().filter_map(parse_status_line).collect())
            .unwrap_or_default(),
    }
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

fn ensure_dir(host: &RemoteHost, st: &mut TabState, pid: &str, path: &str) {
    let key = (pid.to_string(), path.to_string());
    if !host.dirs.contains_key(&key) && st.asked.insert(key) {
        host.list_dir(pid, path);
    }
}

fn ensure_file(host: &RemoteHost, st: &mut TabState, pid: &str, path: &str) {
    let key = (pid.to_string(), path.to_string());
    if !host.files.contains_key(&key) && st.asked_files.insert(key) {
        host.read_file(pid, path);
    }
}

fn open_file(
    host: &RemoteHost,
    st: &mut TabState,
    notices: &mut Vec<(String, bool)>,
    pid: &str,
    path: &str,
) {
    if st.edit.as_ref().is_some_and(|e| e.dirty()) {
        notices.push(("当前文件有未保存的修改：先保存或放弃".into(), true));
        return;
    }
    st.edit = None;
    st.open = Some(Open::File {
        project: pid.into(),
        path: path.into(),
    });
    st.asked_files.insert((pid.into(), path.into()));
    host.read_file(pid, path);
}

fn open_diff(
    host: &mut RemoteHost,
    st: &mut TabState,
    notices: &mut Vec<(String, bool)>,
    pid: &str,
    path: Option<&str>,
) {
    if st.edit.as_ref().is_some_and(|e| e.dirty()) {
        notices.push(("当前文件有未保存的修改：先保存或放弃".into(), true));
        return;
    }
    st.edit = None;
    st.open = Some(Open::Diff {
        project: pid.into(),
        path: path.map(str::to_string),
    });
    host.request_diff(pid, path);
}

fn caveat_text(c: Caveat, e: &ExternalInfo) -> String {
    let id8: String = e
        .session_id
        .as_deref()
        .unwrap_or("")
        .chars()
        .take(8)
        .collect();
    match c {
        Caveat::Busy => "原进程正在工作，现在结束会丢掉进行中的内容。".into(),
        Caveat::StatusUnknown => "无法判断原进程是否空闲，结束它可能丢掉进行中的内容。".into(),
        Caveat::Inferred => {
            format!("会话是按目录和启动时间推测的（{id8}…），可能不是正在用的那个。")
        }
    }
}

impl RemoteUi {
    pub fn new(notify: Notify) -> Self {
        Self {
            cfg: None,
            remote: None,
            notify,
            tabs: vec![],
            hosts: HashMap::new(),
            active: None,
            host: None,
            dialog: None,
            notices: vec![],
            last_poll: Instant::now(),
            last_sessions: Instant::now(),
        }
    }

    /// 设置（或更新）连接配置。server、钉扎或设备名变了就丢掉旧连接与客户端，下次使用时重建。
    pub fn set_cfg(&mut self, cfg: ClientCfg) {
        let same = self.cfg.as_ref().is_some_and(|c| {
            c.server == cfg.server
                && c.pin == cfg.pin
                && c.device_name == cfg.device_name
                && c.key_path == cfg.key_path
        });
        if !same {
            self.host = None;
            self.remote = None;
        }
        self.cfg = Some(cfg);
    }

    #[cfg(test)]
    pub(crate) fn remote(&self) -> Option<&Remote> {
        self.remote.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn dialog_error(&self) -> Option<String> {
        self.dialog.as_ref().and_then(|d| d.error.clone())
    }

    #[cfg(test)]
    pub(crate) fn host_mut(&mut self) -> Option<&mut RemoteHost> {
        self.host.as_mut()
    }

    /// 测试用：当前标签的项目。
    #[cfg(test)]
    pub(crate) fn active_project(&self) -> Option<String> {
        self.active.and_then(|i| self.tabs[i].st.project.clone())
    }

    /// 测试用：在当前标签里点开一个文件（走和点文件树相同的函数）。
    #[cfg(test)]
    pub(crate) fn click_file(&mut self, path: &str) {
        let st = &mut self.tabs[self.active.unwrap()].st;
        let pid = st.project.clone().unwrap();
        let host = self.host.as_ref().unwrap();
        open_file(host, st, &mut self.notices, &pid, path);
    }

    /// 测试用：把当前标签打开的文件改成 `text` 并发出保存。
    #[cfg(test)]
    pub(crate) fn edit_and_save(&mut self, text: &str) {
        let st = &mut self.tabs[self.active.unwrap()].st;
        let Some(Open::File { project, path }) = st.open.clone() else {
            panic!("当前标签没有打开文件");
        };
        let host = self.host.as_ref().unwrap();
        let rev = host.files[&(project.clone(), path.clone())].rev.clone();
        host.write_file(&project, &path, text, &rev);
        let f = &self.host.as_ref().unwrap().files[&(project.clone(), path.clone())];
        let mut e = EditBuf::new(&project, &path, &f.text, &f.rev);
        e.ed.text = text.to_string();
        let disk = e.ed.disk_text();
        self.host
            .as_mut()
            .unwrap()
            .save_file(&project, &path, &disk, e.ed.base_rev());
        e.sent(&disk);
        st.edit = Some(e);
    }

    /// 测试用：在当前标签的项目里新建会话，和右栏“新建会话”记同样的账。
    #[cfg(test)]
    pub(crate) fn new_session_in_tab(&mut self, tool: &str) {
        let a = self.active.unwrap();
        let pid = self.tabs[a].st.project.clone();
        let host = self.host.as_mut().unwrap();
        self.hosts
            .entry(self.tabs[a].entry.id.clone())
            .or_default()
            .pending_new_project = pid.clone();
        host.new_session(tool, pid.as_deref(), 24, 80);
    }

    /// 测试用：当前标签文件树画出来的那些行。
    #[cfg(test)]
    pub(crate) fn tree_view_rows(&self) -> Vec<TreeRow> {
        let (Some(a), Some(host)) = (self.active, self.host.as_ref()) else {
            return vec![];
        };
        let st = &self.tabs[a].st;
        st.project
            .as_deref()
            .map(|p| tree_rows(host, st, p))
            .unwrap_or_default()
    }

    /// 测试用：和右键“删除…”发同样的请求。
    #[cfg(test)]
    pub(crate) fn identify_in_tab(&mut self, path: &str) {
        let pid = self.active_project().unwrap();
        self.host.as_mut().unwrap().identify_entry(&pid, path);
    }

    #[cfg(test)]
    pub(crate) fn open_in_tab(&self) -> Option<(String, String)> {
        match self.active.and_then(|i| self.tabs[i].st.open.clone()) {
            Some(Open::File { project, path }) => Some((project, path)),
            _ => None,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// 测试用：当前远程标签正在等确认结束的会话。
    #[cfg(test)]
    pub fn kill_confirm(&self) -> Option<u64> {
        self.active
            .and_then(|i| self.tabs.get(i))
            .and_then(|t| t.st.kill_confirm)
    }

    /// 有没有远程标签里的 Markdown 还没保存（退出应用前要确认）。
    pub fn has_unsaved(&self) -> bool {
        self.tabs
            .iter()
            .any(|t| t.st.edit.as_ref().is_some_and(|e| e.dirty()))
    }

    /// 屏幕上**真的有**一个远程对话框：账号 / 连接面板，或当前显示的、已连接的远程标签里的目录选择 / 接管确认。
    /// 别的标签、断线的标签、切回本机之后留着的 picker / takeover 不会被画出来，也就不是模态——
    /// 把它们算进去，应用会因为一个看不见的对话框拿掉本机全部键盘输入，Esc 也解不开。
    pub fn has_dialog(&self) -> bool {
        if self.dialog.is_some() {
            return true;
        }
        let ready = matches!(self.host.as_ref().map(|h| &h.status), Some(Status::Ready));
        ready
            && self.active.and_then(|i| self.tabs.get(i)).is_some_and(|t| {
                t.st.takeover.is_some()
                    || t.st.picker.is_some()
                    || t.st.delete_confirm.is_some()
                    || t.st.project.as_deref().is_some_and(|p| {
                        self.host
                            .as_ref()
                            .and_then(|h| h.project_state(p))
                            .is_some_and(|s| s.push != RemotePush::Idle)
                    })
            })
    }

    pub fn strip(&self) -> Vec<StripTab> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, t)| StripTab {
                title: t.title.clone().unwrap_or_else(|| t.entry.name.clone()),
                tooltip: match &t.title {
                    Some(p) => format!("远程宿主机 · {} · {p}", t.entry.name),
                    None => format!("远程宿主机 · {}", t.entry.name),
                },
                active: self.active == Some(i),
                dirty: t.st.edit.as_ref().is_some_and(|e| e.dirty()),
            })
            .collect()
    }

    pub fn take_notices(&mut self) -> Vec<(String, bool)> {
        std::mem::take(&mut self.notices)
    }

    fn ensure_remote(&mut self) -> bool {
        if self.remote.is_none() {
            let Some(cfg) = self
                .cfg
                .clone()
                .filter(|c| c.server.starts_with("ws://") || c.server.starts_with("wss://"))
            else {
                self.notices.push((
                    "还没有配置服务器地址：先在「设备 → 设置」里填写".into(),
                    true,
                ));
                return false;
            };
            match Remote::new(cfg, self.notify.clone()) {
                Ok(r) => self.remote = Some(r),
                Err(e) => {
                    self.notices.push((format!("{e:#}"), true));
                    return false;
                }
            }
        }
        true
    }

    /// 打开"连接远程宿主机"面板。没有连着宿主机时顺带查询账号与宿主机列表。
    pub fn open_picker(&mut self) {
        if !self.ensure_remote() {
            return;
        }
        self.dialog = Some(Dialog::default());
        let r = self.remote.as_ref().unwrap();
        let v = r.view();
        // 已连着宿主机时不自动查询：账号请求会占用 server 连接，把当前连接顶掉
        if self.host.is_none() && v.busy.is_none() && !v.hosts_loaded {
            r.refresh();
        }
    }

    pub fn deactivate(&mut self) {
        self.active = None;
        self.host = None;
    }

    /// 切到第 `i` 个标签。同一宿主机的连接还活着就接着用，否则重新连接。
    pub fn activate(&mut self, i: usize) {
        if i >= self.tabs.len() || self.active == Some(i) {
            return;
        }
        self.active = Some(i);
        let tab = &mut self.tabs[i];
        let live = self
            .host
            .as_mut()
            .filter(|h| h.entry.id == tab.entry.id && !matches!(h.status, Status::Closed(_)));
        let Some(host) = live else {
            self.connect_active();
            return;
        };
        // 离开期间目录缓存可能被刷新清掉过，让它按需重新请求
        tab.st.asked.clear();
        tab.st.asked_files.clear();
        if let Some(p) = &tab.st.project {
            host.refresh_git(p);
        }
    }

    pub fn close_tab(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        if self.tabs[i].st.edit.as_ref().is_some_and(|e| e.dirty()) {
            self.notices.push((
                "这个标签里的 Markdown 有未保存的修改：先保存或放弃".into(),
                true,
            ));
            return;
        }
        let tab = self.tabs.remove(i);
        match self.active {
            Some(a) if a == i => {
                // 同一宿主机还有别的项目标签就切过去（优先左边那个），否则回本机
                let same = |t: &RemoteTab| t.entry.id == tab.entry.id;
                let next = self.tabs[..i]
                    .iter()
                    .rposition(same)
                    .or_else(|| self.tabs[i..].iter().position(same).map(|p| p + i));
                match next {
                    Some(n) => {
                        self.active = None;
                        self.activate(n);
                    }
                    None => self.deactivate(),
                }
            }
            Some(a) if a > i => self.active = Some(a - 1),
            _ => {}
        }
    }

    /// 为当前标签（重新）建立连接。
    fn connect_active(&mut self) {
        self.host = None;
        let Some(i) = self.active else { return };
        if !self.ensure_remote() {
            return;
        }
        let entry = self.tabs[i].entry.clone();
        for tab in self.tabs.iter_mut().filter(|t| t.entry.id == entry.id) {
            tab.st.asked.clear();
            tab.st.asked_files.clear();
        }
        let hs = self.hosts.entry(entry.id.clone()).or_default();
        hs.followed_project = None;
        hs.pending_new_project = None;
        hs.pending_takeover_open = false;
        self.host = Some(self.remote.as_ref().unwrap().connect(&entry));
    }

    /// 选中账号里的一台宿主机：已有它的标签就切过去，没有就新开一个。
    pub(crate) fn open_host(&mut self, entry: HostEntry) {
        self.dialog = None;
        let same = |t: &RemoteTab| t.entry.id == entry.id;
        let i = match self
            .active
            .filter(|&a| self.tabs.get(a).is_some_and(same))
            .or_else(|| self.tabs.iter().position(same))
        {
            Some(i) => i,
            None => {
                self.tabs.push(RemoteTab {
                    entry,
                    st: TabState::default(),
                    title: None,
                });
                self.tabs.len() - 1
            }
        };
        self.active = None; // 强制重连，哪怕点的就是当前标签
        self.host = None;
        self.activate(i);
    }

    /// 在当前宿主机上显示项目 `pid`：已有它的标签就切过去；当前标签还没有项目就用当前标签；否则新开一个。
    pub(crate) fn show_project(&mut self, pid: &str) {
        let Some(a) = self.active else { return };
        let entry = self.tabs[a].entry.clone();
        let found = self
            .tabs
            .iter()
            .position(|t| t.entry.id == entry.id && t.st.project.as_deref() == Some(pid));
        let i = match found {
            Some(i) => i,
            None if self.tabs[a].st.project.is_none() => {
                self.tabs[a].st.project = Some(pid.to_string());
                if let Some(h) = self.host.as_mut() {
                    h.refresh_git(pid);
                }
                a
            }
            None => {
                let st = TabState {
                    project: Some(pid.to_string()),
                    tool: self.tabs[a].st.tool.clone(),
                    last_grid: self.tabs[a].st.last_grid,
                    ..Default::default()
                };
                self.tabs.push(RemoteTab {
                    entry,
                    st,
                    title: None,
                });
                self.tabs.len() - 1
            }
        };
        self.activate(i);
        self.sync_tabs();
    }

    /// 让当前宿主机的标签和它的项目列表一致：收掉已关闭项目的标签，给没有项目的标签配一个，更新标题。
    /// 有未保存修改的标签原样保留。
    fn sync_tabs(&mut self) {
        let Some(host) = self.host.as_ref().filter(|h| h.projects_loaded) else {
            return;
        };
        let id = host.entry.id.clone();
        let projects: Vec<(String, String)> = host
            .projects
            .iter()
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        let listed = |p: &str| projects.iter().any(|(x, _)| x == p);
        for i in (0..self.tabs.len()).rev() {
            let t = &self.tabs[i];
            let gone = t.entry.id == id
                && t.st.project.as_deref().is_some_and(|p| !listed(p))
                && !t.st.edit.as_ref().is_some_and(|e| e.dirty());
            if !gone {
                continue;
            }
            if self.tabs.iter().filter(|t| t.entry.id == id).count() > 1 {
                self.close_tab(i);
            } else {
                let t = &mut self.tabs[i];
                t.st.project = None;
                t.st.open = None;
                t.st.edit = None;
                t.title = None;
            }
        }
        for i in 0..self.tabs.len() {
            if self.tabs[i].entry.id != id {
                continue;
            }
            if self.tabs[i].st.project.is_none() {
                let free = projects.iter().find(|(p, _)| {
                    !self
                        .tabs
                        .iter()
                        .any(|t| t.entry.id == id && t.st.project.as_ref() == Some(p))
                });
                self.tabs[i].st.project = free.map(|(p, _)| p.clone());
            }
            let t = &mut self.tabs[i];
            if let Some((_, name)) = projects
                .iter()
                .find(|(p, _)| Some(p) == t.st.project.as_ref())
            {
                t.title = Some(name.clone());
            }
        }
    }

    /// 每帧调用：收取连接上的消息，把提示转给界面。
    pub fn pump(&mut self) {
        if let Some(h) = self.host.as_mut() {
            h.pump();
            self.notices.extend(h.take_notices());
        }
        if let (Some(r), Some(d)) = (self.remote.as_ref(), self.dialog.as_mut()) {
            if let Some(e) = r.take_error() {
                d.error = Some(e);
            }
        }
    }

    // ───────────── 面板：登录与选宿主机 ─────────────

    pub fn dialog(&mut self, ctx: &egui::Context) {
        if self.dialog.is_none() {
            return;
        }
        let Some(remote) = self.remote.as_ref() else {
            self.dialog = None;
            return;
        };
        let view: AccountView = remote.view();
        if view.busy.is_some() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        let connected = self.host.is_some();
        let device_name = self
            .cfg
            .as_ref()
            .map(|c| c.device_name.clone())
            .unwrap_or_default();
        let mut close = false;
        let mut pick: Option<HostEntry> = None;
        let mut refresh = false;
        let mut logout = false;
        let mut send_code = false;
        let mut verify = false;
        let dlg = self.dialog.as_mut().unwrap();
        widgets::dialog(ctx, "remote_connect", "连接远程宿主机", 460.0, |ui| {
            if let Some(b) = view.busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(b).color(panes::weak_color()));
                });
            }
            if let Some(e) = &dlg.error {
                ui.label(RichText::new(e).color(red()));
            }
            match &view.login {
                Login::Unknown => {
                    if view.busy.is_none() {
                        widgets::dialog_hint(ui, "还没有查询账号状态。");
                        widgets::dialog_actions(ui, |ui| {
                            if widgets::primary_button(ui, "查询").clicked() {
                                refresh = true;
                            }
                            if widgets::secondary_button(ui, "关闭").clicked() {
                                close = true;
                            }
                        });
                    } else {
                        widgets::dialog_actions(ui, |ui| {
                            if widgets::secondary_button(ui, "关闭").clicked() {
                                close = true;
                            }
                        });
                    }
                }
                Login::LoggedOut => {
                    widgets::dialog_hint(
                        ui,
                        "用和手机端相同的邮箱或手机号登录，登录后可以连接这个账号下的所有宿主机。",
                    );
                    let target_box = ui.add(
                        egui::TextEdit::singleline(&mut dlg.target)
                            .hint_text("邮箱或手机号")
                            .desired_width(f32::INFINITY)
                            .margin(egui::Margin::symmetric(10, 7)),
                    );
                    // 模态对话框开着时键盘输入只给对话框里有焦点的控件：没有别的控件有焦点就让第一个输入框拿着，打开就能直接打字
                    if ui.memory(|m| m.focused().is_none()) {
                        target_box.request_focus();
                    }
                    let wait = view
                        .code_sent
                        .as_ref()
                        .and_then(|(_, at)| at.checked_duration_since(Instant::now()))
                        .map(|d| d.as_secs() + 1);
                    ui.horizontal(|ui| {
                        let label = match wait {
                            Some(s) => format!("{s} 秒后可重发"),
                            None => "发送验证码".into(),
                        };
                        let can_send =
                            wait.is_none() && view.busy.is_none() && !dlg.target.trim().is_empty();
                        let code_w =
                            (ui.available_width() - 130.0 - ui.spacing().item_spacing.x).max(100.0);
                        let r = ui.add_enabled(
                            view.code_sent.is_some(),
                            egui::TextEdit::singleline(&mut dlg.code)
                                .hint_text("验证码")
                                .desired_width(code_w)
                                .margin(egui::Margin::symmetric(10, 7)),
                        );
                        if r.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            && view.busy.is_none()
                            && !dlg.code.trim().is_empty()
                        {
                            verify = true;
                        }
                        if ui
                            .add_enabled(
                                can_send,
                                egui::Button::new(label).min_size(egui::vec2(130.0, 32.0)),
                            )
                            .clicked()
                        {
                            send_code = true;
                        }
                    });
                    widgets::dialog_hint(
                        ui,
                        format!("本机将以「{device_name}」登记到账号，之后不用再登录。"),
                    );
                    widgets::dialog_actions(ui, |ui| {
                        let ready = view.busy.is_none()
                            && view.code_sent.is_some()
                            && !dlg.code.trim().is_empty();
                        if ui
                            .add_enabled(
                                ready,
                                egui::Button::new(
                                    RichText::new("登录").color(Color32::WHITE).strong(),
                                )
                                .fill(widgets::ACCENT)
                                .min_size(egui::vec2(84.0, 32.0)),
                            )
                            .clicked()
                        {
                            verify = true;
                        }
                        if widgets::secondary_button(ui, "关闭").clicked() {
                            close = true;
                        }
                    });
                }
                Login::LoggedIn { contact } => {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("已登录 · {contact}"))
                                .small()
                                .color(panes::weak_color()),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.link(RichText::new("退出登录").small()).clicked() {
                                logout = true;
                            }
                        });
                    });
                    if view.hosts.is_empty() && view.hosts_loaded && view.busy.is_none() {
                        widgets::dialog_hint(ui, "账号下还没有别的宿主机。先在那台机器上装好宿主机程序，并用设备码加入这个账号。");
                    }
                    for h in &view.hosts {
                        egui::Frame::new()
                            .fill(ui.visuals().faint_bg_color)
                            .stroke(egui::Stroke::new(
                                1.0,
                                ui.visuals().widgets.noninteractive.bg_stroke.color,
                            ))
                            .corner_radius(10)
                            .inner_margin(egui::Margin::symmetric(12, 9))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("●").color(if h.online {
                                        green()
                                    } else {
                                        panes::weak_color()
                                    }));
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 1.0;
                                        ui.label(RichText::new(&h.name).strong());
                                        ui.label(
                                            RichText::new(if h.online {
                                                format!("在线 · {}", h.fingerprint)
                                            } else {
                                                format!("离线 · {}", h.fingerprint)
                                            })
                                            .small()
                                            .color(panes::weak_color()),
                                        );
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let b = egui::Button::new(
                                                RichText::new("连接")
                                                    .color(if h.online {
                                                        Color32::WHITE
                                                    } else {
                                                        panes::weak_color()
                                                    })
                                                    .strong(),
                                            )
                                            .fill(if h.online {
                                                widgets::ACCENT
                                            } else {
                                                ui.visuals().widgets.inactive.weak_bg_fill
                                            })
                                            .min_size(egui::vec2(72.0, 30.0));
                                            if ui
                                                .add_enabled(h.online, b)
                                                .on_disabled_hover_text("这台宿主机当前不在线")
                                                .clicked()
                                            {
                                                pick = Some(h.clone());
                                            }
                                        },
                                    );
                                });
                            });
                    }
                    widgets::dialog_actions(ui, |ui| {
                        if widgets::secondary_button(ui, "关闭").clicked() {
                            close = true;
                        }
                        let tip = if connected {
                            "刷新列表会占用与 server 的连接，当前远程连接会断开，点连接后重新建立"
                        } else {
                            "重新获取账号下的宿主机列表"
                        };
                        if ui
                            .add_enabled(
                                view.busy.is_none(),
                                egui::Button::new("⟳ 刷新").min_size(egui::vec2(84.0, 32.0)),
                            )
                            .on_hover_text(tip)
                            .clicked()
                        {
                            refresh = true;
                        }
                    });
                }
            }
        });
        if widgets::escape_pressed(ctx) {
            close = true;
        }
        if send_code {
            dlg.error = None;
            remote.send_code(dlg.target.clone());
        }
        if verify {
            dlg.error = None;
            remote.verify(dlg.target.clone(), dlg.code.clone());
        }
        if refresh {
            dlg.error = None;
            // 账号请求会顶掉当前连接：先放掉，用户点"连接"时再建立
            let dropped = self.host.take().is_some();
            remote.refresh();
            if dropped {
                self.notices
                    .push(("已断开当前远程连接，点「连接」重新建立".into(), false));
            }
        }
        if logout && self.has_unsaved() {
            // 注销会清空全部远程标签：有未保存的 Markdown 时拒绝，先保存或放弃
            self.notices.push((
                "有远程 Markdown 未保存：先保存或放弃再退出登录".into(),
                true,
            ));
        } else if logout {
            self.host = None;
            self.active = None;
            self.tabs.clear();
            remote.logout();
        }
        if let Some(e) = pick {
            self.dialog = None;
            self.open_host(e);
        } else if close {
            self.dialog = None;
        }
    }

    // ───────────── 主视图 ─────────────

    /// 画远程视图（左栏项目与文件、中栏文件或 diff、右栏 AI 终端）。没有激活的远程标签时什么也不画。
    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.sync_tabs();
        let Some(i) = self.active else { return };
        let ctx = ui.ctx().clone();
        ctx.request_repaint_after(Duration::from_secs(1));
        let mut leave = false;
        let mut reconnect = false;
        match self.host.as_ref().map(|h| h.status.clone()) {
            None | Some(Status::Closed(_)) | Some(Status::Connecting) => {
                let status = self.host.as_ref().map(|h| h.status.clone());
                let name = self.tabs[i].entry.name.clone();
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::NONE
                            .fill(ui.visuals().extreme_bg_color)
                            .inner_margin(8),
                    )
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space((ui.available_height() * 0.3).max(20.0));
                            match &status {
                                Some(Status::Connecting) => {
                                    ui.spinner();
                                    ui.label(format!("正在连接 {name}…"));
                                }
                                Some(Status::Closed(reason)) => {
                                    ui.label(
                                        RichText::new(format!("与 {name} 的连接已断开")).strong(),
                                    );
                                    if !reason.is_empty() {
                                        ui.label(RichText::new(reason).small().color(red()));
                                    }
                                    ui.label(
                                        RichText::new(
                                            "宿主机上的会话还在运行，重新连接后可以接着用。",
                                        )
                                        .small()
                                        .color(panes::weak_color()),
                                    );
                                }
                                _ => {
                                    ui.label(format!("尚未连接 {name}"));
                                }
                            }
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                ui.add_space((ui.available_width() / 2.0 - 90.0).max(0.0));
                                if !matches!(status, Some(Status::Connecting))
                                    && ui.button("重新连接").clicked()
                                {
                                    reconnect = true;
                                }
                                if ui.button("返回本机").clicked() {
                                    leave = true;
                                }
                            });
                        });
                    });
                if reconnect {
                    self.connect_active();
                }
                if leave {
                    self.deactivate();
                }
                return;
            }
            Some(Status::Ready) => {}
        }

        let tabs_id = self.tabs[i].entry.id.clone();
        let notify = self.notify.clone();
        let (tabs, host, hs, notices) = (
            &mut self.tabs,
            self.host.as_mut().unwrap(),
            self.hosts.entry(tabs_id).or_default(),
            &mut self.notices,
        );
        // 这一帧里要切到（或新开标签显示）的项目
        let mut goto: Option<String> = None;

        // 接管时自动打开的工作目录：对端回执到了、项目也列出来了就切到它（选择器开着时由选择器认领）
        if tabs[i].st.picker.is_none() {
            if let Some(id) = host.opened.take() {
                if !host.projects.iter().any(|p| p.id == id) {
                    host.opened = Some(id); // 项目列表还没到，下一帧再选
                } else {
                    if std::mem::take(&mut hs.pending_takeover_open) {
                        hs.pending_new_project = Some(id.clone());
                    }
                    goto = Some(id);
                }
            }
        }
        // 保存成功：编辑缓冲回到干净状态，视图里的文本同步。回执发给这台机器的所有标签——保存后可能已经切走了
        for (p, path, rev) in std::mem::take(&mut host.written) {
            let edit = tabs
                .iter_mut()
                .filter(|t| t.entry.id == host.entry.id)
                .filter_map(|t| t.st.edit.as_mut())
                .find(|e| e.project == p && e.path == path);
            if let (Some(e), Some(f)) = (edit, host.files.get_mut(&(p.clone(), path.clone()))) {
                if let Some(on_disk) = e.on_saved(&rev) {
                    // 文本与版本号一起更新，缓存始终满足 版本号 == SHA256(文本)
                    f.text = on_disk;
                    f.rev = rev;
                }
            }
        }
        host.last_written = None;
        let tab = &mut tabs[i];
        let name = tab.entry.name.clone();
        let st = &mut tab.st;
        if !host.tools.contains(&st.tool) {
            st.tool = host
                .tools
                .iter()
                .find(|t| rd_workbench::AI_TOOLS.contains(&t.as_str()))
                .or(host.tools.first())
                .cloned()
                .unwrap_or_default();
        }
        apply_project_state(host, st, notices);
        // 显示终端时及时发现其他端的加入、退出和键盘引起的行列变化。
        let interval = if host.term.is_some() {
            Duration::from_secs(1)
        } else {
            POLL
        };
        if self.last_sessions.elapsed() >= interval {
            self.last_sessions = Instant::now();
            host.send(rd_core::proto::ClientMsg::ListSessions);
        }
        if self.last_poll.elapsed() >= POLL {
            self.last_poll = Instant::now();
            host.send(rd_core::proto::ClientMsg::ListExternal);
            // 上一次请求还没回（或失败了）就不再自动发：慢仓库上否则请求越积越多，失败的由用户手动刷新
            if let Some(p) = st.project.clone() {
                if host.supports_project_requests() {
                    host.ensure_meta(&p, POLL);
                } else if st.side == Side::Git {
                    host.poll_git(&p);
                }
            }
            if let Some(Open::Change {
                project,
                path,
                staged,
            }) = st.open.clone()
            {
                host.request_file_diff(&project, &path, staged);
            }
            if let Some(Open::Diff { project, path }) = st.open.clone() {
                host.poll_diff(&project, path.as_deref());
            }
        }

        // 左栏
        let width = ui.available_width();
        let (left_max, right_max) = (
            (width * 0.30).clamp(210.0, 440.0),
            (width * 0.48).clamp(360.0, 600.0),
        );
        egui::Panel::left("remote_side")
            .resizable(true)
            .default_size(270.0_f32.min(left_max))
            .size_range(180.0..=left_max)
            .show(ui, |ui| {
                side_pane(ui, host, st, hs, notices, &name, &mut leave, &mut goto);
            });
        // 仅在首次显示快照时展开右栏，下一帧恢复可拖动的最小宽度。
        let font = egui::FontId::monospace(14.0);
        let (cw, _) = terminal::cell_metrics(ui, &font);
        let padding = 17.0; // 左右各 8 点内边距，加上 1 点分隔线
        let max_cols = ((right_max - padding) / cw).floor() as u16;
        let mut right_min = 300.0;
        if let Some(t) = host.term.as_ref().filter(|t| t.last_fit().is_none()) {
            right_min = (f32::from(t.size().1) * cw + padding)
                .ceil()
                .clamp(300.0, right_max);
            st.refit_at = Some(Instant::now() + Duration::from_millis(350));
        }
        egui::Panel::right("remote_ai")
            .resizable(true)
            .default_size(360.0_f32.min(right_max))
            .size_range(right_min..=right_max)
            .show(ui, |ui| {
                ai_pane(ui, host, st, hs, font, max_cols);
            });
        // 中栏
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(ui.visuals().extreme_bg_color)
                    .inner_margin(8),
            )
            .show(ui, |ui| {
                center_pane(ui, host, st, &notify);
            });

        picker_dialog(&ctx, host, st, hs, &name, notices, &mut goto);
        project_dialogs(&ctx, host, st);
        // 接管确认
        if let Some(info) = st.takeover.clone() {
            let mut decision = None;
            takeover_dialog(&ctx, &info, &mut decision);
            match decision {
                Some(true) => {
                    let force = matches!(assess(&info), Assess::Takeable { caveats } if !caveats.is_empty());
                    let (rows, cols) = if st.last_grid.0 >= 2 {
                        st.last_grid
                    } else {
                        (30, 100)
                    };
                    host.take_over(&info, force, rows, cols);
                    // 自动在对端打开接管进程的工作目录（open_project 对已打开目录幂等）：
                    // 等 Opened 回执到了再切项目，保证打开的项目与恢复出来的 AI 会话一致
                    if !info.cwd.is_empty() {
                        hs.pending_takeover_open = true;
                        host.open_project(&info.cwd, false);
                    }
                    st.takeover = None;
                }
                Some(false) => st.takeover = None,
                None => {}
            }
        }
        if leave {
            self.deactivate();
        } else if let Some(p) = goto {
            self.show_project(&p);
            ctx.request_repaint();
        }
    }
}

// ───────────── 左栏 ─────────────

#[allow(clippy::too_many_arguments)]
fn side_pane(
    ui: &mut egui::Ui,
    host: &mut RemoteHost,
    st: &mut TabState,
    hs: &mut HostState,
    notices: &mut Vec<(String, bool)>,
    name: &str,
    leave: &mut bool,
    goto: &mut Option<String>,
) {
    ui.add_space(4.0);
    egui::containers::Sides::new().shrink_left().show(
        ui,
        |ui| {
            ui.label(RichText::new("●").color(green()));
            ui.add(egui::Label::new(RichText::new(name).strong()).truncate());
        },
        |ui| {
            if ui
                .small_button("⏏")
                .on_hover_text("断开并返回本机")
                .clicked()
            {
                *leave = true;
            }
            if ui
                .small_button("⟳")
                .on_hover_text("刷新项目、文件与会话")
                .clicked()
            {
                st.asked.clear();
                st.asked_files.clear();
                host.dirs.clear();
                host.git_status.clear();
                host.refresh_all();
                if let Some(p) = &st.project {
                    host.refresh_git(p);
                    host.refresh_meta(p);
                }
                match &st.open {
                    Some(Open::File { project, path })
                        if !st.edit.as_ref().is_some_and(|e| e.dirty()) =>
                    {
                        host.read_file(project, path)
                    }
                    Some(Open::Diff { project, path }) => {
                        host.request_diff(project, path.as_deref())
                    }
                    _ => {}
                }
            }
        },
    );
    ui.separator();

    if !host.projects_loaded {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(
                RichText::new("正在读取项目…")
                    .small()
                    .color(panes::weak_color()),
            );
        });
        return;
    }
    if host.projects.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(24.0);
            widgets::spark(ui);
            ui.add_space(8.0);
            ui.label(RichText::new("还没有项目").size(16.0).strong());
            ui.add(
                egui::Label::new(
                    RichText::new("在这台宿主机上选一个目录，或者新建一个文件夹作为项目。")
                        .small()
                        .color(panes::weak_color()),
                )
                .wrap(),
            );
            ui.add_space(10.0);
            if widgets::primary_button(ui, "打开目录…").clicked() {
                open_picker(host, st, hs);
            }
        });
        return;
    }
    let current = st.project.clone();
    let title = host
        .projects
        .iter()
        .find(|p| Some(&p.id) == current.as_ref())
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "选择项目".into());
    let mut close_project: Option<String> = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        egui::ComboBox::from_id_salt("remote_project")
            .width((ui.available_width() - 92.0).max(80.0))
            .selected_text(title)
            .show_ui(ui, |ui| {
                for p in &host.projects {
                    let label = format!(
                        "{}{}{}",
                        p.name,
                        p.branch
                            .as_ref()
                            .map(|b| format!("  · {b}"))
                            .unwrap_or_default(),
                        if p.dirty { "  ●" } else { "" }
                    );
                    if ui
                        .selectable_label(Some(&p.id) == current.as_ref(), label)
                        .clicked()
                    {
                        *goto = Some(p.id.clone());
                    }
                }
                ui.separator();
                if ui.button("＋ 打开其他目录…").clicked() {
                    open_picker(host, st, hs);
                    ui.close();
                }
            });
        if ui
            .button("＋")
            .on_hover_text("打开目录 / 新建项目")
            .clicked()
        {
            open_picker(host, st, hs);
        }
        ui.menu_button("⋯", |ui| {
            if let Some(id) = &current {
                if ui
                    .button("关闭此项目")
                    .on_hover_text("只是不再列出，目录和文件都保留")
                    .clicked()
                {
                    close_project = Some(id.clone());
                    ui.close();
                }
            }
        });
    });
    if st.edit.as_ref().is_some_and(|e| e.dirty()) && close_project.is_some() {
        notices.push((
            "当前文件有未保存的修改：先保存或放弃，再关闭项目".into(),
            true,
        ));
        close_project = None;
    }
    if let Some(id) = close_project {
        // 只发请求：宿主机可能拒绝（本机有未保存的修改），等它的项目列表不再含这个项目时再收起标签
        host.close_project(&id);
        notices.push((
            "已请求关闭项目；宿主机确认后会收起（目录和文件都还在）".into(),
            false,
        ));
    }
    let Some(pid) = st.project.clone() else {
        return;
    };

    // 协议 8：第一次显示这个项目就要元数据（根路径、忽略项、改动）
    host.ensure_meta(&pid, Duration::MAX);
    let changes = changes_of(host, &pid);
    let file_ops = host.has_feature(&pid, FEATURE_FILE_OPS);
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        if ui
            .selectable_label(st.side == Side::Files, "文件")
            .clicked()
        {
            st.side = Side::Files;
        }
        let git_label = if changes.is_empty() {
            "改动".to_string()
        } else {
            format!("改动 {}", changes.len())
        };
        if ui
            .selectable_label(st.side == Side::Git, git_label)
            .clicked()
        {
            st.side = Side::Git;
            host.refresh_git(&pid);
            host.refresh_meta(&pid);
        }
        if file_ops && st.side == Side::Files {
            let mut kind = None;
            ui.menu_button("＋", |ui| {
                if ui.button("新建文件").clicked() {
                    kind = Some(TreeEditKind::NewFile);
                    ui.close();
                }
                if ui.button("新建文件夹").clicked() {
                    kind = Some(TreeEditKind::NewDir);
                    ui.close();
                }
            })
            .response
            .on_hover_text("在项目根新建文件或文件夹");
            if let Some(kind) = kind {
                st.tree_edit = Some(TreeEdit {
                    kind,
                    rel: String::new(),
                    draft: String::new(),
                    pid: Some(pid.clone()),
                });
                st.tree_edit_focus = true;
            }
        }
    });
    ui.separator();
    match st.side {
        Side::Files => file_tree(ui, host, st, notices, &pid),
        Side::Git => git_list(ui, host, st, notices, &pid, &changes),
    }
}

/// 打开"选目录"对话框，并向对端要上次的目录（第一次是对端的主目录）。
fn open_picker(host: &mut RemoteHost, st: &mut TabState, hs: &HostState) {
    host.browse = None;
    host.opened = None;
    host.browse_dir(&hs.last_browse, false);
    host.opened = None; // 之前请求迟到的回执不属于这个新选择器
    st.picker = Some(Picker {
        input: String::new(),
        synced: String::new(),
        hidden: false,
        new_name: String::new(),
        init_git: false,
        pending_enter: None,
        opening: false,
        entering: None,
        waiting_since: None,
    });
}

/// 在 `parent` 下新建 `pk.new_name`，并记下新建后要自动进入的路径。
fn start_create(host: &RemoteHost, pk: &mut Picker, parent: &str) {
    let name = pk.new_name.trim().to_string();
    host.create_dir(parent, &name);
    pk.pending_enter = Some(
        std::path::Path::new(parent)
            .join(&name)
            .to_string_lossy()
            .into_owned(),
    );
    pk.new_name.clear();
}

/// 把 `path` 作为项目打开；已经是 git 仓库就不再 `git init`。
fn start_open(host: &RemoteHost, pk: &mut Picker, path: &str, is_git: bool) {
    host.open_project(path, pk.init_git && !is_git);
    pk.opening = true;
}

fn picker_dialog(
    ctx: &egui::Context,
    host: &mut RemoteHost,
    st: &mut TabState,
    hs: &mut HostState,
    host_name: &str,
    notices: &mut Vec<(String, bool)>,
    goto: &mut Option<String>,
) {
    if st.picker.is_none() {
        return;
    }
    // 对端已经打开了：选中新项目，收起对话框。没发过打开请求的选择器收到的回执是别的请求留下的，丢掉
    if !st.picker.as_ref().is_some_and(accepts_opened) {
        host.opened = None;
    }
    if let Some(id) = host.opened.take() {
        if host.projects.iter().any(|p| p.id == id) {
            st.picker = None;
            *goto = Some(id);
            return;
        }
        host.opened = Some(id); // 项目列表还没到，下一帧再开标签
    }
    let listing = host.browse.clone();
    let pk = st.picker.as_mut().unwrap();
    if pk.expire_stuck(Instant::now()) {
        notices.push((
            "宿主机没有回应这次打开 / 新建，已取消等待，可以重试".into(),
            true,
        ));
    }
    // 对端换了目录：把路径栏同步过去；新建目录后自动进入它
    let mut go: Option<String> = None;
    if let Some(l) = &listing {
        if pk.synced != l.path {
            pk.on_listing_path(&l.path);
            hs.last_browse = l.path.clone();
        }
        if let Some(target) = pk.pending_enter.clone() {
            // 要等对端新的目录列表里真的出现了新目录，不能只看路径：新建请求刚发出时列表还是旧的
            let t = std::path::Path::new(&target);
            let listed = t
                .parent()
                .is_some_and(|p| p == std::path::Path::new(&l.path))
                && t.file_name()
                    .is_some_and(|n| l.dirs.iter().any(|d| std::ffi::OsStr::new(&d.name) == n));
            if listed {
                pk.pending_enter = None;
                pk.entering = Some(target.clone()); // “初始化 git”要等这个目录自己的列表到达再默认勾上
                go = Some(target);
            }
        }
    }
    let (mut open, mut close, mut create) = (false, false, false);
    let mut rebrowse = false;
    widgets::dialog(ctx, "remote_picker", "打开远程目录", 540.0, |ui| {
        widgets::dialog_hint(ui, format!("在「{host_name}」上选一个目录作为项目。找不到合适的目录，可以在当前位置新建文件夹。"));
        // 路径栏：上一级、主目录、可编辑的路径
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let parent = listing.as_ref().and_then(|l| l.parent.clone());
            if ui
                .add_enabled(
                    parent.is_some(),
                    egui::Button::new("↑").min_size(egui::vec2(32.0, 30.0)),
                )
                .on_hover_text("上一级")
                .clicked()
            {
                go = parent;
            }
            if ui
                .add_enabled(
                    listing.is_some(),
                    egui::Button::new("⌂").min_size(egui::vec2(32.0, 30.0)),
                )
                .on_hover_text("主目录")
                .clicked()
            {
                go = listing.as_ref().map(|l| l.home.clone());
            }
            let r = ui.add(
                egui::TextEdit::singleline(&mut pk.input)
                    .desired_width(f32::INFINITY)
                    .margin(egui::Margin::symmetric(8, 6))
                    .hint_text("/绝对/路径"),
            );
            if ui.memory(|m| m.focused().is_none()) {
                r.request_focus(); // 同上：打开就能直接输入路径
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                go = Some(pk.input.trim().to_string());
            }
        });
        // 子目录列表：高度固定，翻页时对话框不跳
        egui::Frame::new()
            .stroke(egui::Stroke::new(
                1.0,
                ui.visuals().widgets.noninteractive.bg_stroke.color,
            ))
            .corner_radius(8)
            .inner_margin(egui::Margin::symmetric(2, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(268.0);
                ui.set_max_height(268.0);
                match &listing {
                    None => {
                        ui.add_space(100.0);
                        ui.vertical_centered(|ui| {
                            ui.spinner();
                        });
                    }
                    Some(l) => {
                        egui::ScrollArea::vertical()
                            .auto_shrink(false)
                            .id_salt("remote_picker_list")
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                if l.dirs.is_empty() {
                                    ui.add_space(90.0);
                                    ui.vertical_centered(|ui| {
                                        ui.label(
                                            RichText::new("这里没有子目录")
                                                .color(panes::weak_color()),
                                        )
                                    });
                                }
                                for d in &l.dirs {
                                    let mut row = widgets::Row::new(&d.name);
                                    row.tree_entry = true;
                                    row.chevron = Some(false);
                                    row.guides = false;
                                    if d.is_git {
                                        row.right = Some(("git", panes::tone_color(Tone::Added)));
                                    }
                                    if widgets::row(ui, &row, &[]).response.clicked() {
                                        go = Some(
                                            std::path::Path::new(&l.path)
                                                .join(&d.name)
                                                .to_string_lossy()
                                                .into_owned(),
                                        );
                                    }
                                }
                                if l.truncated {
                                    ui.label(
                                        RichText::new(
                                            "目录太多，只列出了前面一部分；可以直接在路径栏输入",
                                        )
                                        .small()
                                        .color(panes::weak_color()),
                                    );
                                }
                            });
                    }
                }
            });
        ui.horizontal(|ui| {
            if ui.checkbox(&mut pk.hidden, "显示隐藏目录").changed() {
                rebrowse = true;
            }
        });
        // 新建文件夹
        ui.horizontal(|ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut pk.new_name)
                    .hint_text("新文件夹名称")
                    .desired_width((ui.available_width() - 116.0).max(80.0))
                    .margin(egui::Margin::symmetric(8, 6)),
            );
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui
                .add_enabled(
                    listing.is_some() && !pk.new_name.trim().is_empty(),
                    egui::Button::new("＋ 新建文件夹").min_size(egui::vec2(108.0, 30.0)),
                )
                .clicked()
                || enter)
                && !pk.new_name.trim().is_empty()
            {
                create = true;
            }
        });
        ui.separator();
        // 当前选择
        if let Some(l) = &listing {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(&l.path).strong()).truncate());
                if l.is_git {
                    ui.label(
                        RichText::new("git 仓库")
                            .small()
                            .color(panes::tone_color(Tone::Added)),
                    );
                }
            });
            if !l.is_git {
                ui.checkbox(&mut pk.init_git, "同时初始化 git 仓库（git init）");
            }
        }
        widgets::dialog_actions(ui, |ui| {
            let ok = listing.is_some() && !pk.opening && !pk.busy_switching();
            let label = if pk.opening {
                "正在打开…"
            } else {
                "打开此目录"
            };
            if ui
                .add_enabled(
                    ok,
                    egui::Button::new(RichText::new(label).color(Color32::WHITE).strong())
                        .fill(widgets::ACCENT)
                        .min_size(egui::vec2(104.0, 32.0)),
                )
                .clicked()
            {
                open = true;
            }
            if widgets::secondary_button(ui, "取消").clicked() {
                close = true;
            }
        });
    });
    if widgets::escape_pressed(ctx) {
        close = true;
    }
    if let (true, Some(l)) = (create, &listing) {
        start_create(host, pk, &l.path);
    }
    if let Some(path) = go {
        host.browse_dir(&path, pk.hidden);
    } else if rebrowse {
        host.browse_dir(listing.as_ref().map_or("", |l| l.path.as_str()), pk.hidden);
    }
    if let (true, Some(l)) = (open, &listing) {
        start_open(host, pk, &l.path, l.is_git);
    }
    if close {
        st.picker = None;
    }
}

/// 远程项目的树，摊平成和本机一样的行。
fn tree_rows(host: &RemoteHost, st: &TabState, pid: &str) -> Vec<TreeRow> {
    fn walk(
        host: &RemoteHost,
        st: &TabState,
        pid: &str,
        changes: &[Change],
        dir: (&str, usize, bool),
        out: &mut Vec<TreeRow>,
    ) {
        let (dir, depth, in_ignored) = dir;
        let Some(entries) = host.dirs.get(&(pid.to_string(), dir.to_string())) else {
            return;
        };
        let mut sorted: Vec<_> = entries
            .iter()
            .filter(|e| e.name != ".git" && e.name != ".DS_Store")
            .collect();
        sorted.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        let ignored_set = host.project_state(pid).map(|s| &s.ignored);
        for e in sorted {
            let rel = join(dir, &e.name);
            let expanded = e.is_dir && st.expanded.contains(&(pid.to_string(), rel.clone()));
            let key = if e.is_dir {
                format!("{rel}/")
            } else {
                rel.clone()
            };
            let ignored = in_ignored || ignored_set.is_some_and(|s| s.contains(&key));
            let status = (!e.is_dir)
                .then(|| changes.iter().find(|c| c.path == rel))
                .flatten()
                .map(|c| status_of(c, false));
            let dirty = e.is_dir && changes.iter().any(|c| c.path.starts_with(&key));
            out.push(TreeRow {
                rel: rel.clone(),
                name: e.name.clone(),
                depth,
                is_dir: e.is_dir,
                expanded,
                status,
                dirty,
                ignored,
            });
            if expanded {
                walk(host, st, pid, changes, (&rel, depth + 1, ignored), out);
            }
        }
    }
    let mut out = vec![];
    walk(
        host,
        st,
        pid,
        &changes_of(host, pid),
        ("", 0, false),
        &mut out,
    );
    out
}

fn file_tree(
    ui: &mut egui::Ui,
    host: &mut RemoteHost,
    st: &mut TabState,
    notices: &mut Vec<(String, bool)>,
    pid: &str,
) {
    ensure_dir(host, st, pid, "");
    for (project, dir) in st.expanded.clone() {
        // 改名、删除之后缓存被丢掉、或重连后：展开着的目录重新要一遍
        if project == pid {
            ensure_dir(host, st, pid, &dir);
        }
    }
    if !host.dirs.contains_key(&(pid.to_string(), String::new())) {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(
                RichText::new("正在读取文件…")
                    .small()
                    .color(panes::weak_color()),
            );
        });
        return;
    }
    let active = match &st.open {
        Some(Open::File { project, path }) if project == pid => Some(path.clone()),
        _ => None,
    };
    let rows = tree_rows(host, st, pid);
    let root = host
        .project_state(pid)
        .and_then(|s| s.meta.as_ref())
        .map(|m| m.root.clone());
    let actions = tree_view::show(
        ui,
        "remote_tree",
        &tree_view::Tree {
            rows: &rows,
            selected: active.as_deref(),
            pid: Some(pid),
            root: root.as_deref(),
            file_ops: host.has_feature(pid, FEATURE_FILE_OPS),
            cjk: true,
        },
        &mut st.tree_edit,
        &mut st.tree_edit_focus,
    );
    for a in actions {
        match a {
            TreeAction::Toggle(rel) => {
                let key = (pid.to_string(), rel.clone());
                if !st.expanded.remove(&key) {
                    st.expanded.insert(key);
                    ensure_dir(host, st, pid, &rel);
                }
            }
            TreeAction::Expand(rel) => {
                st.expanded.insert((pid.to_string(), rel.clone()));
                ensure_dir(host, st, pid, &rel);
            }
            TreeAction::Open { rel, .. } => open_file(host, st, notices, pid, &rel),
            TreeAction::Commit(edit, name) => commit_tree_edit(host, st, notices, pid, edit, &name),
            TreeAction::Delete { rel, .. } => {
                if unsaved_under(st, pid, &rel) {
                    notices.push(("有未保存的修改，先保存或放弃再删除".into(), true));
                } else {
                    host.identify_entry(pid, &rel);
                }
            }
        }
    }
}

fn under(path: &str, rel: &str) -> bool {
    path.strip_prefix(rel)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn unsaved_under(st: &TabState, pid: &str, rel: &str) -> bool {
    st.edit
        .as_ref()
        .is_some_and(|e| e.dirty() && e.project == pid && under(&e.path, rel))
}

/// 改名或删除的目标正开着：关掉视图，免得对着一个不存在的路径反复读取。
fn close_under(st: &mut TabState, pid: &str, rel: &str) {
    let hit = match &st.open {
        Some(Open::File { project, path }) | Some(Open::Change { project, path, .. }) => {
            project == pid && under(path, rel)
        }
        _ => false,
    };
    if hit {
        st.open = None;
        st.edit = None;
    }
}

fn commit_tree_edit(
    host: &mut RemoteHost,
    st: &mut TabState,
    notices: &mut Vec<(String, bool)>,
    pid: &str,
    edit: TreeEdit,
    name: &str,
) {
    if edit.pid.as_deref() != Some(pid) {
        notices.push(("项目已切换，这次新建 / 重命名已取消".into(), true));
        return;
    }
    let name = name.trim();
    if name.is_empty() {
        return; // 空名字等于取消
    }
    match edit.kind {
        TreeEditKind::NewFile | TreeEditKind::NewDir => {
            let is_file = edit.kind == TreeEditKind::NewFile;
            st.pending_open = Some((join(&edit.rel, name), is_file));
            host.create_entry(pid, &edit.rel, name, !is_file);
        }
        TreeEditKind::Rename => {
            if unsaved_under(st, pid, &edit.rel) {
                notices.push(("有未保存的修改，先保存或放弃再重命名".into(), true));
                return;
            }
            close_under(st, pid, &edit.rel);
            st.pending_open = None;
            host.rename_entry(pid, &edit.rel, name);
        }
    }
}

/// 项目请求的结果里需要界面接手的部分。
fn apply_project_state(
    host: &mut RemoteHost,
    st: &mut TabState,
    notices: &mut Vec<(String, bool)>,
) {
    let Some(pid) = st.project.clone() else {
        return;
    };
    if host.project_state(&pid).is_none() {
        return;
    }
    let state = host.project_state_mut(&pid);
    let (created, identity, commits) = (
        state.created.take(),
        state.identity.take(),
        state.commits_made,
    );
    if commits != st.commits_seen {
        st.commits_seen = commits;
        st.commit_msg.clear();
    }
    if let Some((path, token)) = identity {
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        st.delete_confirm = Some((pid.clone(), path, name, token));
    }
    if let Some(path) = created {
        match st.pending_open.take() {
            Some((want, true)) if want == path => open_file(host, st, notices, &pid, &path),
            Some((want, false)) if want == path => {
                st.expanded.insert((pid.clone(), path));
            }
            other => st.pending_open = other,
        }
    }
}

/// 删除与推送的确认框。
fn project_dialogs(ctx: &egui::Context, host: &mut RemoteHost, st: &mut TabState) {
    if let Some((pid, path, name, token)) = st.delete_confirm.clone() {
        let mut decision = None;
        widgets::dialog(ctx, "remote_delete", "删除？", 400.0, |ui| {
            ui.label(tree_view::delete_body(&name, true));
            widgets::dialog_actions(ui, |ui| {
                if widgets::danger_button(ui, "删除").clicked() {
                    decision = Some(true);
                }
                if widgets::secondary_button(ui, "取消").clicked() {
                    decision = Some(false);
                }
            });
        });
        if decision.is_none() && widgets::escape_pressed(ctx) {
            decision = Some(false);
        }
        if let Some(yes) = decision {
            st.delete_confirm = None;
            if yes {
                close_under(st, &pid, &path);
                host.delete_entry(&pid, &path, token);
            }
        }
    }
    let Some(pid) = st.project.clone() else {
        return;
    };
    let Some(push) = host.project_state(&pid).map(|s| s.push.clone()) else {
        return;
    };
    let state = match &push {
        RemotePush::Idle => return,
        RemotePush::Loading => PushState::Loading,
        RemotePush::Failed(e) => PushState::Failed(e),
        RemotePush::Ready(p) => PushState::Ready(PushInfo {
            branch: &p.branch,
            remote: &p.remote,
            remote_branch: &p.remote_branch,
            url: &p.url,
            ahead: p.ahead as usize,
            new_upstream: p.new_upstream,
            commits: &p.commits,
        }),
    };
    match git_view::push_dialog(ctx, &state, true) {
        Some(true) => host.confirm_push(&pid),
        Some(false) => host.dismiss_push_plan(&pid),
        None => {}
    }
}

fn git_list(
    ui: &mut egui::Ui,
    host: &mut RemoteHost,
    st: &mut TabState,
    notices: &mut Vec<(String, bool)>,
    pid: &str,
    changes: &[Change],
) {
    let structured = host.supports_project_requests();
    let meta = host.project_state(pid).and_then(|s| s.meta.as_ref());
    let loaded = if structured {
        meta.is_some()
    } else {
        host.git_status.contains_key(pid)
    };
    if !loaded {
        // 每帧都会走到这里：只在第一次发请求，之后等应答；宿主机回了失败就显示原因，由用户点 ⟳ 重试
        let load = (!structured).then(|| host.ensure_git(pid));
        if let Some(Load::Failed(e)) = load {
            ui.label(
                RichText::new(format!("读取 git 状态失败：{e}"))
                    .small()
                    .color(panes::warn_color()),
            );
            ui.label(
                RichText::new("这个项目可能不是 git 仓库，或宿主机正忙。点上方 ⟳ 重试")
                    .small()
                    .color(panes::weak_color()),
            );
        } else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(
                    RichText::new("正在读取 git 状态…")
                        .small()
                        .color(panes::weak_color()),
                );
            });
            // 第一次请求就卡住：没有内容时也要说明，不能只有一个一直转的圈
            if let Some(note) = host.git_note(pid) {
                ui.label(RichText::new(note).small().color(panes::warn_color()));
            }
        }
        return;
    }
    let state = host.project_state(pid);
    let meta = state.and_then(|s| s.meta.as_ref());
    let not_a_repo =
        meta.is_some_and(|m| m.git_error.is_some() && m.branch.is_none()) && changes.is_empty();
    let note = (!structured)
        .then(|| host.git_note(pid))
        .flatten()
        .map(|n| (format!("{n}；点上方 ⟳ 重试"), true));
    let selected = match &st.open {
        Some(Open::Change {
            project,
            path,
            staged,
        }) if project == pid => Some((path.as_str(), Some(*staged))),
        Some(Open::Diff {
            project,
            path: Some(path),
        }) if project == pid => Some((path.as_str(), Some(false))),
        _ => None,
    };
    let all_active = matches!(&st.open, Some(Open::Diff { project, path: None }) if project == pid);
    let staged: Vec<Change> = changes.iter().filter(|c| c.staged()).cloned().collect();
    let unstaged: Vec<Change> = changes.iter().filter(|c| c.unstaged()).cloned().collect();
    let actions = git_view::show(
        ui,
        &git_view::Git {
            staged: &staged,
            unstaged: &unstaged,
            error: meta.and_then(|m| m.git_error.as_deref()),
            not_a_repo,
            busy: state.and_then(|s| s.busy),
            last_op: state.and_then(|s| s.last_op.as_ref()),
            message: note.as_ref(),
            selected,
            can_write: host.has_feature(pid, FEATURE_GIT_WRITE),
            all_changes: Some(all_active),
            cjk: true,
        },
        &mut st.commit_msg,
        &mut st.collapsed,
    );
    for a in actions {
        match a {
            GitAction::Open(c, staged) if structured => {
                if st.edit.as_ref().is_some_and(|e| e.dirty()) {
                    notices.push(("当前文件有未保存的修改：先保存或放弃".into(), true));
                    continue;
                }
                st.edit = None;
                host.request_file_diff(pid, &c.path, staged);
                st.open = Some(Open::Change {
                    project: pid.into(),
                    path: c.path,
                    staged,
                });
            }
            GitAction::Open(c, _) => open_diff(host, st, notices, pid, Some(&c.path)),
            GitAction::OpenAll => open_diff(host, st, notices, pid, None),
            GitAction::Stage(p) => host.git_stage(pid, p),
            GitAction::Unstage(p) => host.git_unstage(pid, p),
            GitAction::StageAll => host.git_stage_all(pid),
            GitAction::UnstageAll => host.git_unstage_all(pid),
            GitAction::Commit => host.git_commit(pid, st.commit_msg.clone()),
            GitAction::Push => host.request_push_plan(pid),
            GitAction::ClearOp => host.project_state_mut(pid).last_op = None,
        }
    }
}

// ───────────── 中栏 ─────────────

/// 缓存键里用：长度相同、内容不同的两次 diff（`true` 改成 `null`）也要能区分。
fn text_hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

fn rebuild_cache(
    cache: &mut Option<ViewCache>,
    key: String,
    text: &str,
    rel: Option<&str>,
    diff: bool,
) {
    if cache.as_ref().is_some_and(|c| c.key == key) {
        return;
    }
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    let hl = if lines.len() <= MAX_HIGHLIGHT_LINES {
        rel.and_then(|r| highlight::highlight(r, &lines, diff))
            .unwrap_or_default()
    } else {
        vec![]
    };
    *cache = Some(ViewCache { key, lines, hl });
}

fn center_pane(ui: &mut egui::Ui, host: &mut RemoteHost, st: &mut TabState, notify: &Notify) {
    let Some(open) = st.open.clone() else {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.38).max(20.0));
            ui.label(RichText::new("从左边选一个文件或改动").color(panes::weak_color()));
            ui.label(
                RichText::new("右边是这台宿主机上的 AI 会话")
                    .small()
                    .color(panes::weak_color()),
            );
        });
        return;
    };
    match open {
        Open::Change {
            project,
            path,
            staged,
        } => {
            widgets::breadcrumb(ui, &path);
            let key = (project.clone(), path.clone(), staged);
            let Some(d) = host.file_diffs.get(&key).cloned() else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("正在读取 diff…");
                });
                return;
            };
            if d.text.trim().is_empty() {
                ui.label(RichText::new("没有改动").color(panes::weak_color()));
                return;
            }
            if d.truncated {
                ui.label(
                    RichText::new("diff 过大，只显示了前面一部分")
                        .small()
                        .color(panes::warn_color()),
                );
            }
            rebuild_cache(
                &mut st.cache,
                format!(
                    "change\0{project}\0{path}\0{staged}\0{}",
                    text_hash(&d.text)
                ),
                &d.text,
                Some(&path),
                true,
            );
            let c = st.cache.as_ref().unwrap();
            panes::lines_view(
                ui,
                ("remote_change", &project, &path),
                &c.lines,
                &c.hl,
                true,
            );
        }
        Open::Diff { project, path } => {
            let title = path.clone().unwrap_or_else(|| "全部改动".into());
            widgets::breadcrumb(ui, &title);
            let Some(d) = host.diffs.get(&(project.clone(), path.clone())).cloned() else {
                match host.diff_load(&project, path.as_deref()) {
                    Load::Failed(e) => {
                        ui.label(
                            RichText::new(format!("读取 diff 失败：{e}"))
                                .color(panes::warn_color()),
                        );
                        ui.label(
                            RichText::new("点左边的文件重试，或点 ⟳ 刷新")
                                .small()
                                .color(panes::weak_color()),
                        );
                    }
                    _ => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("正在读取 diff…");
                        });
                        if let Some(note) = host.diff_note(&project, path.as_deref()) {
                            ui.label(RichText::new(note).small().color(panes::warn_color()));
                        }
                    }
                }
                return;
            };
            if let Some(note) = host.diff_note(&project, path.as_deref()) {
                ui.label(
                    RichText::new(format!("{note}；点 ⟳ 重试"))
                        .small()
                        .color(panes::warn_color()),
                );
            }
            if d.text.trim().is_empty() {
                // 被截断时空文本不代表没有改动：改动路径太多，宿主机没有给出正文
                let (msg, color) = if d.truncated {
                    ("改动的文件太多，宿主机没有给出 diff 正文；请在宿主机上查看，或缩小到单个文件", panes::warn_color())
                } else {
                    ("没有改动", panes::weak_color())
                };
                ui.label(RichText::new(msg).color(color));
                return;
            }
            if d.truncated {
                ui.label(
                    RichText::new("diff 过大，只显示了前面一部分")
                        .small()
                        .color(panes::warn_color()),
                );
            }
            rebuild_cache(
                &mut st.cache,
                format!(
                    "diff\0{project}\0{title}\0{}\0{}",
                    d.text.len(),
                    text_hash(&d.text)
                ),
                &d.text,
                path.as_deref(),
                true,
            );
            let c = st.cache.as_ref().unwrap();
            panes::lines_view(ui, ("remote_diff", &project, &title), &c.lines, &c.hl, true);
        }
        Open::File { project, path } => {
            let key = (project.clone(), path.clone());
            let editing = st
                .edit
                .as_ref()
                .is_some_and(|e| e.project == project && e.path == path);
            let mut start_edit = false;
            let mut save = false;
            let mut discard = false;
            let file = host.files.get(&key).cloned();
            let can_edit = file
                .as_ref()
                .is_some_and(|f| !f.binary && !f.truncated && !f.rev.is_empty())
                && (is_markdown(&path) || host.has_feature(&project, FEATURE_WRITE_TEXT));
            egui::containers::Sides::new().shrink_left().show(
                ui,
                |ui| widgets::breadcrumb(ui, &path),
                |ui| {
                    if editing {
                        let dirty = st.edit.as_ref().is_some_and(|e| e.dirty());
                        if ui
                            .add_enabled(dirty, egui::Button::new("保存"))
                            .on_hover_text("⌘S / Ctrl+S")
                            .clicked()
                        {
                            save = true;
                        }
                        if ui
                            .button(if dirty {
                                "放弃修改"
                            } else {
                                "退出编辑"
                            })
                            .clicked()
                        {
                            discard = true;
                        }
                        if dirty {
                            ui.label(RichText::new("● 未保存").small().color(panes::warn_color()));
                        }
                    } else if can_edit && ui.button("编辑").clicked() {
                        start_edit = true;
                    } else if !can_edit
                        && is_markdown(&path)
                        && file
                            .as_ref()
                            .is_some_and(|f| !f.binary && !f.truncated && f.rev.is_empty())
                    {
                        ui.label(
                            RichText::new("不是 UTF-8 编码，只读")
                                .small()
                                .color(panes::warn_color()),
                        )
                        .on_hover_text(
                            "在这里保存会把无法识别的字节永久替换成乱码，所以不提供编辑",
                        );
                    }
                },
            );
            let Some(f) = file else {
                // 切回页签或重连后 RemoteHost 是新建的，files 缓存为空；这里自动补发一次读取请求
                if host.projects_loaded && host.projects.iter().any(|p| p.id == project) {
                    ensure_file(host, st, &project, &path);
                }
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("正在读取文件…");
                });
                return;
            };
            if start_edit {
                st.edit = Some(EditBuf::new(&project, &path, &f.text, &f.rev));
            }
            if discard {
                st.edit = None;
            }
            if let Some(e) = st
                .edit
                .as_mut()
                .filter(|e| e.project == project && e.path == path)
            {
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) {
                    save = true;
                }
                if save && e.dirty() && !e.saving() {
                    let disk = e.ed.disk_text();
                    host.save_file(&e.project, &e.path, &disk, e.ed.base_rev());
                    e.sent(&disk);
                }
                e.ed.live.poll(notify);
                let font = egui::TextStyle::Monospace.resolve(ui.style());
                let dark = ui.visuals().dark_mode;
                let base = ui.visuals().text_color();
                let id = egui::Id::unique(("remote_edit", project.as_str(), path.as_str()));
                // 与本机界面同一个编辑器：行号、实时高亮、缩进键、撤销重做
                panes::code_editor_with_gutter(
                    ui, &mut e.ed, id, &font, dark, base, true, None, None,
                );
                return;
            }
            if f.binary {
                ui.label(
                    RichText::new(format!("二进制文件，{} 字节，不显示内容", f.size))
                        .color(panes::weak_color()),
                );
                return;
            }
            if f.truncated {
                ui.label(
                    RichText::new(format!(
                        "文件较大（{} 字节），只显示前面一部分，不能编辑",
                        f.size
                    ))
                    .small()
                    .color(panes::warn_color()),
                );
            }
            rebuild_cache(
                &mut st.cache,
                format!("file\0{project}\0{path}\0{}\0{}", f.rev, f.text.len()),
                &f.text,
                Some(&path),
                false,
            );
            let c = st.cache.as_ref().unwrap();
            panes::lines_view(ui, ("remote_file", &project, &path), &c.lines, &c.hl, false);
        }
    }
}

// ───────────── 右栏：AI 会话 ─────────────

fn ai_pane(
    ui: &mut egui::Ui,
    host: &mut RemoteHost,
    st: &mut TabState,
    hs: &mut HostState,
    font: egui::FontId,
    max_cols: u16,
) {
    let pid = st.project.clone();
    let proj_name = pid
        .as_ref()
        .and_then(|id| host.projects.iter().find(|p| &p.id == id))
        .map(|p| p.name.clone());
    let active = host.attached_id();
    let active_exited = host.term.as_ref().is_some_and(|t| t.exited.is_some());
    // 顶行的外观（会话标签、新建、工具选择）在 ai_panel，和本机界面共用；这里只提供数据并执行事件
    let tabs: Vec<ai_panel::AiTab> = host
        .sessions
        .iter()
        .filter(|s| s.running || !hs.dismissed_sessions.contains(&s.id))
        .map(|s| {
            let running = s.running && !(active == Some(s.id) && active_exited);
            ai_panel::AiTab {
                id: s.id,
                title: if s.attached > 0 {
                    format!("{} +{}", s.name, s.attached)
                } else {
                    s.name.clone()
                },
                tooltip: if running {
                    s.name.clone()
                } else {
                    format!("{}（已结束）", s.name)
                },
                running,
                name: s.name.clone(),
                custom: String::new(),
                other: 0,
            }
        })
        .collect();
    let has_sessions = !tabs.is_empty();
    let externals = host.externals.clone();
    let new_tip = format!(
        "在{}新建会话",
        proj_name
            .as_deref()
            .map_or("宿主机默认目录", |_| "当前项目")
    );
    let header = ai_panel::AiHeader {
        tabs: &tabs,
        active,
        tools: &host.tools,
        new_tip: &new_tip,
        id_salt: "remote_ai",
        cjk: true,
        local_actions: false,
    };
    let ev = ai_panel::header(ui, &header, &mut st.tool, |ui| {
        if externals.is_empty() {
            return;
        }
        ui.menu_button(
            RichText::new(format!("接管 {}", externals.len())).small(),
            |ui| {
                for e in &externals {
                    let (status, color) = match e.status {
                        ExternalStatus::Idle => ("空闲", green()),
                        ExternalStatus::Busy => ("忙", panes::warn_color()),
                        ExternalStatus::Unknown => ("状态未知", panes::weak_color()),
                    };
                    let short = e
                        .cwd
                        .rsplit('/')
                        .take(2)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect::<Vec<_>>()
                        .join("/");
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&e.tool).strong());
                        ui.label(RichText::new(status).small().color(color));
                        ui.label(RichText::new(short).small().color(panes::weak_color()))
                            .on_hover_text(format!("pid {} · {} · {}", e.pid, e.tty, e.cwd));
                        match assess(e) {
                            Assess::Takeable { .. } => {
                                if ui.small_button("接管…").clicked() {
                                    st.takeover = Some(e.clone());
                                    ui.close();
                                }
                            }
                            Assess::Unavailable { no_mapping } => {
                                let why = if no_mapping {
                                    "这个工具没有可靠的进程到会话映射"
                                } else {
                                    "还没有保存的会话（刚打开，还没说过话）"
                                };
                                ui.label(
                                    RichText::new("无法接管").small().color(panes::weak_color()),
                                )
                                .on_hover_text(why);
                            }
                        }
                    });
                }
            },
        );
    });
    // 标题条已经占掉高度：新建/挂接用的初始行列从标题条以下的实际终端区域算
    let (initial_rows, initial_cols) = terminal::available_grid(ui, &font).unwrap_or((30, 100));
    st.last_grid = (initial_rows, initial_cols);
    // 挂接前就按已有列数请求快照，避免先压窄输入框再展开。
    let attach = |host: &mut RemoteHost, id| {
        let cols = host
            .sessions
            .iter()
            .find(|s| s.id == id)
            .map_or(initial_cols, |s| s.cols.min(max_cols).max(initial_cols));
        host.attach(id, initial_rows, cols);
    };
    let create = |host: &mut RemoteHost, st: &TabState, hs: &mut HostState| {
        if !host.is_switching() {
            hs.pending_new_project = pid.clone();
        }
        host.new_session(&st.tool, pid.as_deref(), initial_rows, initial_cols);
    };
    if ev.create && !st.tool.is_empty() {
        create(host, st, hs);
    }
    if let Some(id) = ev.pick {
        if !host.is_switching() {
            if let Some(p) = pid.as_ref() {
                hs.session_projects.entry(id).or_insert_with(|| p.clone());
                hs.last_ai.insert(p.clone(), id);
            }
            hs.pending_new_project = None;
            hs.followed_project = pid.clone();
        }
        attach(host, id);
    }
    // 新建/接管的会话拿到 Attached 回执后，记下它属于哪个项目
    if let Some(proj) = hs.pending_new_project.clone() {
        if let Some(id) = host.attached_id() {
            hs.session_projects.insert(id, proj.clone());
            hs.last_ai.insert(proj.clone(), id);
            hs.pending_new_project = None;
            hs.followed_project = Some(proj);
        } else if !host.is_switching() {
            hs.pending_new_project = None;
        }
    }
    // 切换项目、切回远程页签或重连后，AI 栏自动跟随到目标项目关联的会话
    if host.projects_loaded
        && host.sessions_loaded
        && hs.pending_new_project.is_none()
        && !hs.pending_takeover_open
        && !host.is_switching()
        // 首次列表可能为空，等有会话后再完成跟随。切离已有终端仍需及时摘下。
        && (has_sessions || active.is_some())
        && hs.followed_project != pid
    {
        let project_of = |id| hs.session_projects.get(&id).map(String::as_str);
        // 首连时自动展示的未知会话只跟随当前视图，切换项目时摘下，不写入项目归属。
        let current = active.map(|id| (id, project_of(id).or(hs.followed_project.as_deref())));
        let session_refs: Vec<_> = tabs.iter().map(|s| (s.id, project_of(s.id))).collect();
        let remembered = pid.as_ref().and_then(|p| hs.last_ai.get(p).copied());
        match ai_panel::ai_follow(current, &session_refs, pid.as_deref(), remembered) {
            ai_panel::AiFollow::Keep => {
                // 协议不带项目归属。多项目首次连接时，仅自动展示唯一运行中的未知会话。
                if active.is_none() && hs.followed_project.is_none() && host.projects.len() > 1 {
                    let mut running = tabs.iter().filter(|s| s.running);
                    if let (Some(tab), None) = (running.next(), running.next()) {
                        if project_of(tab.id).is_none() {
                            attach(host, tab.id);
                        }
                    }
                } else if active.is_none() && host.projects.len() == 1 {
                    if let Some(tab) = tabs
                        .iter()
                        .filter(|s| s.running && project_of(s.id).is_none())
                        .max_by_key(|s| s.id)
                    {
                        hs.session_projects
                            .insert(tab.id, host.projects[0].id.clone());
                        attach(host, tab.id);
                    }
                }
            }
            ai_panel::AiFollow::Attach(id) => attach(host, id),
            ai_panel::AiFollow::Detach => host.clear_term(),
        }
        hs.followed_project = pid.clone();
    }
    // 已结束的会话点 × 直接关闭并从页签条移除；仍在运行的先走下面的确认条
    if let Some((id, _, _)) = ev.kill {
        let is_running = tabs.iter().find(|t| t.id == id).is_some_and(|t| t.running);
        if is_running {
            st.kill_confirm = Some(id);
        } else {
            hs.dismissed_sessions.insert(id);
            if st.kill_confirm == Some(id) {
                st.kill_confirm = None;
            }
            if active == Some(id) {
                host.clear_term();
            }
        }
    }
    if let Some(id) = st.kill_confirm {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "结束会话 #{}？正在运行的程序会被终止。",
                    rd_core::proto::short_session_id(id)
                ))
                .small()
                .color(red()),
            );
            if ui.small_button("结束").clicked() {
                host.kill_session(id);
                st.kill_confirm = None;
            }
            if ui.small_button("取消").clicked() {
                st.kill_confirm = None;
            }
        });
    }
    ui.separator();

    match host.term.as_mut() {
        Some(t) => {
            // 路径点击：远程文件暂不支持从终端跳转，忽略
            let _ = terminal::show(t, ui, &font, true);
            if let Some(at) = st.refit_at {
                let wait = at.saturating_duration_since(Instant::now());
                if wait.is_zero() {
                    st.refit_at = None;
                    t.force_fit();
                } else {
                    ui.ctx().request_repaint_after(wait);
                }
            }
        }
        None => {
            let hint = has_sessions.then_some("或点上方标签切到已有的会话");
            if ai_panel::empty_state(
                ui,
                true,
                proj_name.as_deref(),
                &new_tip,
                !st.tool.is_empty(),
                hint,
            ) {
                create(host, st, hs);
            }
        }
    }
}

fn takeover_dialog(ctx: &egui::Context, info: &ExternalInfo, decision: &mut Option<bool>) {
    let Assess::Takeable { caveats } = assess(info) else {
        *decision = Some(false);
        return;
    };
    let id = info.session_id.clone().unwrap_or_default();
    let cmd = if info.tool == "codex" {
        format!("{} resume {id}", info.tool)
    } else {
        format!("{} --resume {id}", info.tool)
    };
    widgets::dialog(
        ctx,
        "remote_takeover",
        &format!("接管 {}", info.tool),
        460.0,
        |ui| {
            widgets::dialog_hint(
                ui,
                format!("pid {} · {} · {}", info.pid, info.tty, info.cwd),
            );
            ui.label(format!("会结束那台宿主机上那个终端里的进程，并在它的后台用 `{cmd}` 继续同一个对话。只延续对话，不延续屏幕和进行中的工具调用。"));
            for c in &caveats {
                ui.label(
                    RichText::new(format!("⚠ {}", caveat_text(*c, info)))
                        .color(panes::warn_color()),
                );
            }
            widgets::dialog_actions(ui, |ui| {
                let label = "接管并结束原进程";
                let clicked = if caveats.is_empty() {
                    widgets::primary_button(ui, label)
                } else {
                    widgets::danger_button(ui, label)
                }
                .clicked();
                if clicked {
                    *decision = Some(true);
                }
                if widgets::secondary_button(ui, "取消").clicked() {
                    *decision = Some(false);
                }
            });
        },
    );
    if decision.is_none() && widgets::escape_pressed(ctx) {
        *decision = Some(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 别的标签 / 断线的标签 / 切回本机之后残留的 picker、takeover 不是屏幕上的对话框，不能让应用拿掉本机键盘。
    #[test]
    fn a_hidden_remote_dialog_is_not_a_modal() {
        let mut ui = RemoteUi::new(std::sync::Arc::new(|| {}));
        let st = TabState {
            picker: Some(Picker {
                input: String::new(),
                synced: String::new(),
                hidden: false,
                new_name: String::new(),
                init_git: false,
                pending_enter: None,
                opening: false,
                entering: None,
                waiting_since: None,
            }),
            ..Default::default()
        };
        ui.tabs.push(RemoteTab {
            entry: HostEntry {
                id: vec![1],
                name: "h".into(),
                online: true,
                fingerprint: String::new(),
            },
            st,
            title: None,
        });
        // 本机视图（没有显示任何远程标签）：残留的 picker 不算
        assert!(
            !ui.has_dialog(),
            "切回本机之后残留的目录选择不该让本机键盘被拿掉"
        );
        // 显示着这个标签、但没有连上（断线 / 连接中）：对话框没有被画出来，同样不算
        ui.active = Some(0);
        assert!(
            !ui.has_dialog(),
            "断线的标签里残留的对话框没有被画出来，不算模态"
        );
        // 账号 / 连接面板是实实在在画出来的
        ui.dialog = Some(Dialog::default());
        assert!(ui.has_dialog());
    }

    fn picker() -> Picker {
        Picker {
            input: String::new(),
            synced: String::new(),
            hidden: false,
            new_name: String::new(),
            init_git: false,
            pending_enter: None,
            opening: false,
            entering: None,
            waiting_since: None,
        }
    }

    /// 目录选择器里为上一个目录写的草稿（新文件夹名、“初始化 git”勾选）不能带到别的目录里去创建 / 初始化。
    #[test]
    fn a_picker_draft_belongs_to_the_directory_it_was_written_in() {
        let mut pk = picker();
        pk.on_listing_path("/work/a");
        pk.new_name = "draft".into();
        pk.init_git = true;
        // 请求进入 b 的回应到达：原来的草稿作废
        pk.on_listing_path("/work/b");
        assert!(
            pk.new_name.is_empty() && !pk.init_git,
            "草稿带进了别的目录：{:?} {}",
            pk.new_name,
            pk.init_git
        );
        assert_eq!(pk.input, "/work/b");
        // 例外：刚新建、自动进入的目录，它自己的列表到达时才默认勾上“初始化 git”，只此一次
        pk.entering = Some("/work/b/new-project".into());
        assert!(
            pk.busy_switching() && !pk.init_git,
            "进入新目录的请求还在途：不能先勾上，也不能打开"
        );
        pk.on_listing_path("/work/b/new-project");
        assert!(pk.init_git && pk.entering.is_none() && !pk.busy_switching());
        pk.on_listing_path("/work/c");
        assert!(!pk.init_git, "意图只属于那个新目录");
    }

    /// 对端报错或没有回应时，“打开此目录”不能永久灰着。
    #[test]
    fn a_picker_stuck_waiting_for_the_host_gives_up_after_a_while() {
        let mut pk = picker();
        let t0 = Instant::now();
        pk.opening = true;
        pk.entering = Some("/work/new".into());
        assert!(!pk.expire_stuck(t0) && pk.waiting(), "刚开始等，不能超时");
        assert!(!pk.expire_stuck(t0 + Duration::from_secs(5)) && pk.waiting());
        assert!(
            pk.expire_stuck(t0 + Duration::from_secs(16)),
            "等了太久要放弃"
        );
        assert!(
            !pk.waiting() && !pk.busy_switching(),
            "放弃之后按钮要能再用"
        );
        // 没在等的时候不会误报
        assert!(!pk.expire_stuck(t0 + Duration::from_secs(60)));
    }

    /// 只有自己发过打开请求的选择器才认“已打开”回执。
    #[test]
    fn a_stale_opened_receipt_is_not_accepted_by_a_picker_that_never_asked() {
        let mut pk = picker();
        assert!(!accepts_opened(&pk), "没发过打开请求，回执是别的请求留下的");
        pk.opening = true;
        assert!(accepts_opened(&pk));
    }

    #[test]
    fn save_ack_only_confirms_the_text_that_was_sent() {
        let mut e = EditBuf::new("p", "a.md", "", "r0");
        e.ed.text = "A".into();
        // 发送 A，等待回执期间继续输入成 AB
        let rev = |t: &str| rd_host::files::rev_of(t.as_bytes());
        e.sent("A");
        e.ed.text = "AB".into();
        assert!(e.saving());
        assert_eq!(e.on_saved(&rev("A")).as_deref(), Some("A"));
        assert!(e.dirty(), "AB 还没写到磁盘，不能标成已保存");
        assert_eq!(
            e.ed.base_rev(),
            rev("A"),
            "版本号要跟上磁盘，否则下一次保存会被判冲突"
        );
        // 再保存 AB，回执到达后才算干净
        e.sent("AB");
        assert_eq!(e.on_saved(&rev("AB")).as_deref(), Some("AB"));
        assert!(!e.dirty());
        // 对不上任何请求的回执（被忘掉的旧请求迟到）：不能清脏标记，也不能把别的请求当成它
        e.ed.text = "AB!".into();
        e.sent("AB!");
        let base = e.ed.base_rev().to_string();
        assert_eq!(e.on_saved(&rev("old")), None);
        assert_eq!(
            e.ed.base_rev(),
            base,
            "对不上的回执不能推进基础版本，否则下一次保存会越过冲突检查"
        );
        assert!(e.dirty(), "旧回执不能清除 AB! 的未保存状态");
        assert!(e.saving(), "AB! 仍在等它自己的回执");
        assert_eq!(e.on_saved(&rev("AB!")).as_deref(), Some("AB!"));
        assert!(!e.dirty());
    }

    #[test]
    fn status_lines_parse_into_changes() {
        let c = parse_status_line("MM src/a.rs").unwrap();
        assert!(c.staged() && c.unstaged() && c.path == "src/a.rs");
        let c = parse_status_line("R  old.rs -> new.rs").unwrap();
        assert_eq!(
            (c.path.as_str(), c.orig.as_deref()),
            ("new.rs", Some("old.rs"))
        );
        assert!(parse_status_line("?? \"with space.txt\"")
            .unwrap()
            .untracked());
        assert!(parse_status_line("## main...origin/main").is_none());
    }

    #[test]
    fn only_markdown_files_are_editable() {
        assert!(is_markdown("README.md") && is_markdown("docs/A.MARKDOWN"));
        assert!(!is_markdown("src/main.rs") && !is_markdown("notes.mdx"));
    }

    #[test]
    fn paths_join_without_a_leading_slash() {
        assert_eq!(join("", "a"), "a");
        assert_eq!(join("src", "main.rs"), "src/main.rs");
    }

    /// 选目录对话框的整条路径：浏览、新建文件夹并自动进入、勾选 git init、打开为项目。真实 server 与宿主机。
    #[cfg(unix)]
    #[test]
    fn the_folder_picker_browses_creates_a_folder_and_opens_it_as_a_project() {
        use rd_workbench::testkit;
        let w = testkit::world("picker");
        let ctx = egui::Context::default();
        let mut ui = RemoteUi::new(std::sync::Arc::new(|| {}));
        ui.set_cfg(ClientCfg {
            server: w.url.clone(),
            pin: None,
            key_path: w.dir.join("picker-client.key"),
            device_name: "测试 Mac · 桌面端".into(),
        });
        ui.open_picker();
        let entry = testkit::login(&w, ui.remote.as_ref().unwrap());
        ui.dialog = None;
        ui.open_host(entry);
        let mut frame = |ui: &mut RemoteUi| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1400.0, 900.0),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |u| {
                ui.pump();
                ui.show(u);
            });
            out.textures_delta.clear();
        };
        let until = |ui: &mut RemoteUi,
                     frame: &mut dyn FnMut(&mut RemoteUi),
                     what: &str,
                     f: &mut dyn FnMut(&mut RemoteUi) -> bool| {
            let end = Instant::now() + testkit::TMO;
            loop {
                frame(ui);
                if f(ui) {
                    return;
                }
                assert!(Instant::now() < end, "等待超时：{what}");
                std::thread::sleep(Duration::from_millis(15));
            }
        };
        until(&mut ui, &mut frame, "连接就绪", &mut |u| {
            u.host
                .as_ref()
                .is_some_and(|h| h.status == Status::Ready && h.projects_loaded)
        });
        let base = w.dir.canonicalize().unwrap().to_string_lossy().into_owned();

        // 打开对话框：从对端主目录开始
        {
            let (host, st) = (ui.host.as_mut().unwrap(), &mut ui.tabs[0].st);
            open_picker(host, st, &HostState::default());
        }
        until(&mut ui, &mut frame, "主目录列表", &mut |u| {
            u.host.as_ref().unwrap().browse.is_some()
                && !u.tabs[0].st.picker.as_ref().unwrap().synced.is_empty()
        });
        assert_eq!(
            ui.tabs[0].st.picker.as_ref().unwrap().input,
            ui.host.as_ref().unwrap().browse.as_ref().unwrap().home,
            "路径栏显示当前目录"
        );

        // 进入测试目录，新建文件夹：新目录自动进入，并默认勾上 git init
        ui.host.as_ref().unwrap().browse_dir(&base, false);
        until(&mut ui, &mut frame, "进入测试目录", &mut |u| {
            u.tabs[0].st.picker.as_ref().unwrap().synced == base
        });
        {
            let (host, st) = (ui.host.as_ref().unwrap(), &mut ui.tabs[0].st);
            let pk = st.picker.as_mut().unwrap();
            pk.new_name = "fresh-app".into();
            start_create(host, pk, &base);
        }
        let fresh = std::path::Path::new(&base)
            .join("fresh-app")
            .to_string_lossy()
            .into_owned();
        until(&mut ui, &mut frame, "自动进入新目录", &mut |u| {
            u.tabs[0].st.picker.as_ref().unwrap().synced == fresh
        });
        let pk = ui.tabs[0].st.picker.as_ref().unwrap();
        assert!(pk.init_git && pk.pending_enter.is_none() && pk.new_name.is_empty());
        assert!(!ui.host.as_ref().unwrap().browse.as_ref().unwrap().is_git);

        // 打开为项目：对话框关闭，新项目被选中，目录里有 .git
        {
            let (host, st) = (ui.host.as_ref().unwrap(), &mut ui.tabs[0].st);
            start_open(host, st.picker.as_mut().unwrap(), &fresh, false);
        }
        let before = ui.tabs[0].st.project.clone();
        assert!(before.is_some(), "原标签已经显示着宿主机上的项目");
        until(
            &mut ui,
            &mut frame,
            "对话框关闭并新开标签",
            &mut |u| u.tabs[0].st.picker.is_none() && u.tabs.len() == 2,
        );
        assert_eq!(ui.tabs[0].st.project, before, "原标签的项目不被替换");
        assert_eq!(ui.active, Some(1), "切到新项目的标签");
        let id = ui.tabs[1].st.project.clone().unwrap();
        until(&mut ui, &mut frame, "项目列表含新项目", &mut |u| {
            u.host
                .as_ref()
                .unwrap()
                .projects
                .iter()
                .any(|p| p.id == id && p.name == "fresh-app")
        });
        assert!(std::path::Path::new(&fresh).join(".git").exists());
        let _ = std::fs::remove_dir_all(&w.dir);
    }
}
