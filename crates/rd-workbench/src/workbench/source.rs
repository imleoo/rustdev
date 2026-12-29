//! 远程项目的数据来源。[`Workbench`] 对界面的接口与本机项目完全一样，区别只在这里：
//! 读写不落本地磁盘，而是排成 [`RemoteCmd`]，应答以 [`RemoteEvent`] 回来。
//! 这里不碰网络：命令怎么发、事件从哪来由 [`crate::remote::sync`] 负责。
//!
//! 远程项目的 [`Workbench::project_dir`] 恒为 `None`，对端的路径永远不会被拿去操作本机磁盘。

use super::*;
use rd_core::proto::{
    CommitBase, EntryToken, ProjectMeta, ProjectRequest, ProjectResult, MAX_PREVIEW_BYTES,
};
use rd_host::workspace::ProjectRoots;
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicU64, Ordering},
};

/// 在途的保存最久等多久：超过就认为丢了，下一次保存重发。
const SAVE_RETRY_AFTER: Duration = Duration::from_secs(5);
/// 当前文件所在目录多久重新列一次，用来发现对端的改动（本机项目是每秒看一次修改时间）。
const WATCH_EVERY: Duration = Duration::from_secs(2);
/// 元数据请求最久等多久：超过就允许再问。
const META_STUCK: Duration = Duration::from_secs(15);

/// 要发给宿主机的一件事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteCmd {
    ListDir(String),
    ReadFile(String),
    Request(ProjectRequest),
}

/// 宿主机发回来的一个文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteContent {
    pub size: u64,
    pub truncated: bool,
    pub binary: bool,
    pub text: String,
    /// 空串表示不可写回（二进制、被截断、不是 UTF-8）
    pub rev: String,
}

/// 宿主机发来的、属于这个项目的一件事。
#[derive(Debug, Clone)]
pub enum RemoteEvent {
    Dir {
        path: String,
        entries: Vec<DirEntry>,
    },
    File {
        path: String,
        file: RemoteContent,
    },
    Reply {
        req: ProjectRequest,
        result: ProjectResult,
    },
    /// 不带编号的错误（列目录、读文件失败）
    Error(String),
}

struct Write {
    path: String,
    disk: String,
    rev: String,
    at: Instant,
    /// 自动保存发出的：冲突时不弹框
    auto: bool,
}

#[derive(Default)]
struct Download {
    data: Vec<u8>,
    done: bool,
    failed: bool,
}

pub(super) struct RemoteSource {
    project: String,
    /// 和这台宿主机协商出的协议小版本；还不知道时是 0
    minor: u16,
    root: String,
    out: Vec<RemoteCmd>,
    dirs_asked: HashSet<String>,
    meta_asked: Option<Instant>,
    creating: HashSet<String>,
    open_when_created: Option<String>,
    identity: Option<(String, Option<EntryToken>)>,
    writes: VecDeque<Write>,
    /// 撞上冲突、正在读对端现在的内容
    conflict_reading: Option<String>,
    conflict: Option<String>,
    conflict_quiet: bool,
    /// 另存为：（原标签路径，新路径，要写的内容）
    save_as: Option<(String, String, String)>,
    op_tx: Option<std::sync::mpsc::Sender<OpResult>>,
    commit_msg: Option<String>,
    push_id: u64,
    plan_tx: Option<std::sync::mpsc::Sender<Result<PushPlan, String>>>,
    search_asked: Option<String>,
    search: (String, Vec<SearchHit>),
    /// 文件的（大小，修改时间）：变了就重读
    stamps: HashMap<String, (u64, Option<i64>)>,
    watched: Instant,
    cache_dir: Option<PathBuf>,
    downloads: HashMap<String, Download>,
    assets: u64,
    notices: Vec<(String, bool)>,
    /// 等文件清单刷新的路径点击：（会话目录，原文，行号）
    waiting_path: Option<(String, String, Option<usize>)>,
    resolved_path: Option<(PathResolution, String, Option<usize>)>,
}

impl Drop for RemoteSource {
    fn drop(&mut self) {
        if let Some(d) = &self.cache_dir {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

impl RemoteSource {
    pub(super) fn root(&self) -> &str {
        &self.root
    }

    pub(super) fn minor(&self) -> u16 {
        self.minor
    }

    pub(super) fn send_format(&mut self, path: String, text: String) {
        let project = self.project.clone();
        self.request(ProjectRequest::Format {
            project,
            path,
            text,
        });
    }

    fn request(&mut self, req: ProjectRequest) {
        self.out.push(RemoteCmd::Request(req));
    }
}

fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map(|(p, _)| p).unwrap_or("")
}

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

impl Workbench {
    /// 远程宿主机上的一个项目。
    pub fn remote(id: &str, name: &str, cjk: bool, notify: Notify) -> Self {
        let mut w = Self::new(ProjectRegistry::from_dirs(&[]), cjk, notify);
        w.projects = vec![Project {
            id: id.to_string(),
            name: name.to_string(),
            rel: ".".into(),
            source: PathBuf::new(),
            roots: ProjectRoots::single(PathBuf::new()),
        }];
        w.selected = Some(0);
        w.active_id = Some(id.to_string());
        w.remote = Some(Box::new(RemoteSource {
            project: id.to_string(),
            minor: 0,
            root: String::new(),
            out: vec![],
            dirs_asked: HashSet::new(),
            meta_asked: None,
            creating: HashSet::new(),
            open_when_created: None,
            identity: None,
            writes: VecDeque::new(),
            conflict_reading: None,
            conflict: None,
            conflict_quiet: false,
            save_as: None,
            op_tx: None,
            commit_msg: None,
            push_id: 0,
            plan_tx: None,
            search_asked: None,
            search: Default::default(),
            stamps: HashMap::new(),
            watched: Instant::now(),
            cache_dir: None,
            downloads: HashMap::new(),
            assets: 0,
            notices: vec![],
            waiting_path: None,
            resolved_path: None,
        }));
        w.remote_connected();
        w
    }

    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    /// 连接协商出的协议小版本；据此决定能不能发新增的请求。
    pub fn set_host_minor(&mut self, minor: u16) {
        if let Some(r) = self.remote.as_mut() {
            r.minor = minor;
        }
    }

    /// （重新）连上宿主机：在途的请求随旧连接作废，需要的内容重新要一遍。编辑缓冲和撤销记录不动。
    pub fn remote_connected(&mut self) {
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        r.out.clear();
        r.dirs_asked.clear();
        r.meta_asked = None;
        r.creating.clear();
        r.open_when_created = None;
        r.identity = None;
        r.writes.clear();
        r.conflict_reading = None;
        r.save_as = None;
        r.op_tx = None;
        r.commit_msg = None;
        r.plan_tx = None;
        r.search_asked = None;
        r.downloads.clear();
        self.format.cancel();
        self.op = None;
        self.plan = PlanState::Idle;
        self.plan_rx = None;
        self.git.last_poll = None;
        self.rescan();
        // 编辑中的标签也要读：缓冲不会被覆盖，对端变了只做提醒
        for i in 0..self.tabs.len() {
            self.load_tab(i);
        }
    }

    /// 取走要发给宿主机的命令。
    pub fn take_remote_cmds(&mut self) -> Vec<RemoteCmd> {
        self.remote
            .as_mut()
            .map(|r| std::mem::take(&mut r.out))
            .unwrap_or_default()
    }

    /// 取走要提示用户的话。
    pub fn take_notices(&mut self) -> Vec<(String, bool)> {
        self.remote
            .as_mut()
            .map(|r| std::mem::take(&mut r.notices))
            .unwrap_or_default()
    }

    fn notice(&mut self, text: impl Into<String>, error: bool) {
        if let Some(r) = self.remote.as_mut() {
            r.notices.push((text.into(), error));
        }
    }

    /// 项目根的绝对路径，只用于显示和复制。
    pub fn root_display(&self) -> Option<String> {
        match &self.remote {
            Some(r) => (!r.root.is_empty()).then(|| r.root.clone()),
            None => self
                .project_dir()
                .map(|d| rd_host::simplified_path(d).display().to_string()),
        }
    }

    // ───────────── 事件 ─────────────

    pub fn on_remote(&mut self, ev: RemoteEvent) {
        if self.remote.is_none() {
            return;
        }
        match ev {
            RemoteEvent::Dir { path, entries } => self.on_dir(path, entries),
            RemoteEvent::File { path, file } => self.on_file(&path, file),
            RemoteEvent::Reply { req, result } => self.on_reply(req, result),
            RemoteEvent::Error(e) => self.notice(e, true),
        }
    }

    fn on_dir(&mut self, path: String, entries: Vec<DirEntry>) {
        let mut reload = Vec::new();
        if let Some(r) = self.remote.as_mut() {
            for e in entries.iter().filter(|e| !e.is_dir) {
                let rel = if path.is_empty() {
                    e.name.clone()
                } else {
                    format!("{path}/{}", e.name)
                };
                if !self.tabs.iter().any(|t| t.rel == rel) {
                    continue;
                }
                let stamp = (e.size, e.modified);
                if r.stamps
                    .insert(rel.clone(), stamp)
                    .is_some_and(|s| s != stamp)
                {
                    reload.push(rel);
                }
            }
        }
        let entries: Vec<DirEntry> = entries
            .into_iter()
            .filter(|e| e.name != ".git" && e.name != ".DS_Store" && !is_transient(&e.name))
            .collect();
        let changed = self
            .listings
            .get(&path)
            .is_some_and(|old| !same_entries(old, &entries));
        self.listings.insert(path, entries);
        // 条目增减了：快速打开用的清单也要重新要一份
        if let Some(r) = self.remote.as_mut().filter(|_| changed) {
            let project = r.project.clone();
            r.request(ProjectRequest::Files { project });
        }
        for rel in reload {
            if let Some(r) = self.remote.as_mut() {
                r.downloads.remove(&rel);
            }
            for i in 0..self.tabs.len() {
                if self.tabs[i].rel == rel {
                    // 编辑中的缓冲读回来后比对版本号：没改过才换成新内容
                    self.load_tab(i);
                }
            }
        }
    }

    fn on_file(&mut self, path: &str, file: RemoteContent) {
        let cjk = self.cjk;
        let conflicted = self
            .remote
            .as_ref()
            .is_some_and(|r| r.conflict_reading.as_deref() == Some(path));
        if conflicted {
            self.conflict_seen = Some((self.active_id.clone(), path.to_string(), file.rev.clone()));
            if let Some(r) = self.remote.as_mut() {
                r.conflict_reading = None;
                if !r.conflict_quiet {
                    r.conflict = Some(path.to_string());
                }
            }
        }
        let version = self.git.version;
        // 自己的保存还在途：读到的可能是旧内容，不能拿它换缓冲
        let saving = self
            .remote
            .as_ref()
            .is_some_and(|r| r.writes.iter().any(|w| w.path == path));
        for t in &mut self.tabs {
            if t.kind != TabKind::File || t.rel != path {
                continue;
            }
            t.git_version = version;
            if let Some(e) = &mut t.edit {
                if saving || e.dirty() {
                    e.changed_on_disk |= file.rev != e.base_rev;
                    continue;
                }
                if !file.binary && !file.truncated && !file.rev.is_empty() {
                    e.sync_disk(&file.text, &file.rev);
                } else {
                    t.edit = None;
                }
            }
            let (lines, note, rev, source) = if file.binary {
                let what = if cjk {
                    "二进制文件，不显示"
                } else {
                    "Binary file, not shown"
                };
                (
                    vec![],
                    Some(format!("{what}（{} B）", file.size)),
                    String::new(),
                    None,
                )
            } else {
                let source = (!file.truncated && !file.rev.is_empty()).then(|| file.text.clone());
                let note = if file.truncated {
                    Some(if cjk {
                        "文件超过 1 MB，只显示了前面一部分"
                    } else {
                        "File is over 1 MB; showing the first part"
                    })
                } else if source.is_none() && file.rev.is_empty() {
                    Some(if cjk {
                        "不是 UTF-8 编码，只读"
                    } else {
                        "Not UTF-8; read only"
                    })
                } else {
                    None
                };
                (
                    file.text.lines().map(|l| l.replace('\t', "    ")).collect(),
                    note.map(str::to_string),
                    if source.is_some() {
                        file.rev.clone()
                    } else {
                        String::new()
                    },
                    source,
                )
            };
            t.rev = rev;
            t.source = source;
            t.set_lines(lines);
            t.note = note;
        }
    }

    fn on_conflict(&mut self, w: Write) {
        if let Some(t) = self.tabs.iter_mut().find(|t| t.rel == w.path) {
            if let Some(e) = &mut t.edit {
                e.changed_on_disk = true;
            }
        }
        if let Some(r) = self.remote.as_mut() {
            r.conflict_quiet = w.auto;
            r.conflict_reading = Some(w.path.clone());
            r.out.push(RemoteCmd::ReadFile(w.path));
        }
    }

    /// 保存撞上冲突、且已经读到对端现在的版本：界面据此弹出冲突框。
    pub fn take_remote_conflict(&mut self) -> Option<String> {
        self.remote.as_mut().and_then(|r| r.conflict.take())
    }

    fn on_written(&mut self, path: &str, rev: &str) {
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        // 只认自己发出的那一次：版本号是内容的 SHA-256
        let Some(i) = r.writes.iter().position(|w| w.path == path && w.rev == rev) else {
            return;
        };
        let Some(w) = r.writes.drain(..=i).next_back() else {
            return;
        };
        r.stamps.remove(path);
        let save_as = r
            .save_as
            .take_if(|(_, new, _)| new == path)
            .map(|(old, _, _)| old);
        let tab_path = save_as.as_deref().unwrap_or(path);
        let Some(t) = self
            .tabs
            .iter_mut()
            .find(|t| t.kind == TabKind::File && t.rel == tab_path)
        else {
            return;
        };
        t.rel = path.to_string();
        if let Some(e) = &mut t.edit {
            e.saved(&w.disk, rev);
        }
        t.rev = rev.to_string();
        let lines = w.disk.lines().map(|l| l.replace('\t', "    ")).collect();
        t.source = Some(w.disk);
        t.set_lines(lines);
        if self
            .conflict_seen
            .as_ref()
            .is_some_and(|(_, p, _)| p == path)
        {
            self.conflict_seen = None;
        }
        self.git.last_poll = None;
        if !w.auto {
            let done = if self.cjk { "已保存" } else { "Saved" };
            self.notice(format!("{done} {path}"), false);
        }
    }

    fn set_changes(&mut self, mut changes: Vec<Change>) {
        changes.retain(|c| !is_transient(&c.path));
        if changes != self.git.changes {
            self.git.changes = changes;
            self.git.version += 1;
        }
    }

    /// diff 应答落到标签上。`staged` 为 `None` 表示旧消息（相对 HEAD），两种 diff 标签都收。
    fn set_diff(
        &mut self,
        rel: &str,
        staged: Option<bool>,
        result: Result<(String, bool), String>,
    ) {
        for i in 0..self.tabs.len() {
            let t = &self.tabs[i];
            let wanted = match t.kind {
                TabKind::Diff { staged: s } => t.rel == rel && staged.is_none_or(|x| x == s),
                TabKind::File => false,
            };
            if wanted {
                self.apply_diff(i, result.clone());
            }
        }
    }

    fn on_reply(&mut self, req: ProjectRequest, result: ProjectResult) {
        use ProjectRequest as Q;
        use ProjectResult as R;
        match (req, result) {
            (Q::Meta { .. }, R::Meta(m)) => self.on_meta(m),
            (Q::Meta { .. }, R::Failed(e)) => {
                if let Some(r) = self.remote.as_mut() {
                    r.meta_asked = None;
                }
                self.git.error = Some(e);
            }
            (Q::CreateFile { parent, .. } | Q::CreateDir { parent, .. }, R::Path(path)) => {
                self.relist(&parent);
                self.on_created(path);
            }
            (
                Q::CreateFile { parent, name, .. } | Q::CreateDir { parent, name, .. },
                R::Failed(e),
            ) => {
                let path = if parent.is_empty() {
                    name
                } else {
                    format!("{parent}/{name}")
                };
                if let Some(r) = self.remote.as_mut() {
                    r.creating.remove(&path);
                    r.save_as = None;
                    r.open_when_created = None;
                }
                self.notice(e, true);
            }
            (Q::Rename { path: old, .. }, R::Path(new)) => {
                self.apply_rename(&old, &new);
                self.relist(parent_of(&old));
            }
            (Q::Delete { path, .. }, R::Deleted) => {
                self.apply_delete(&path);
                self.relist(parent_of(&path));
            }
            (Q::Identify { path, .. }, R::Identity(token)) => {
                if let Some((p, slot)) = self.remote.as_mut().and_then(|r| r.identity.as_mut()) {
                    if *p == path {
                        *slot = Some(token);
                    }
                }
            }
            (Q::WriteText { path, .. }, R::Written { rev }) => self.on_written(&path, &rev),
            (Q::WriteText { path, .. }, R::Failed(e)) => {
                let write = self.remote.as_mut().and_then(|r| {
                    let i = r.writes.iter().position(|w| w.path == path)?;
                    r.writes.remove(i)
                });
                match write {
                    Some(w) if e.starts_with("conflict") => self.on_conflict(w),
                    _ => self.notice(e, true),
                }
            }
            (Q::Diff { path, staged, .. }, R::Diff { text, truncated }) => {
                self.set_diff(&path, Some(staged), Ok((text, truncated)));
            }
            (Q::Diff { path, staged, .. }, R::Failed(e)) => {
                self.set_diff(&path, Some(staged), Err(e));
            }
            (Q::DiffHead { path, .. }, R::Diff { text, truncated }) => {
                self.set_diff(&path.unwrap_or_default(), None, Ok((text, truncated)));
            }
            (Q::DiffHead { path, .. }, R::Failed(e)) => {
                self.set_diff(&path.unwrap_or_default(), None, Err(e));
            }
            (Q::Format { path, text, .. }, R::Formatted { text: out }) => {
                self.on_formatted(&path, &text, Ok(out));
            }
            (Q::Format { path, text, .. }, R::Failed(e)) => {
                self.on_formatted(&path, &text, Err(crate::lang::render(&e)));
            }
            (Q::CommitBase { .. }, R::CommitBase(base)) => self.on_commit_base(base),
            (Q::PushPlan { .. }, R::PushPlan(p)) => {
                if let Some(r) = self.remote.as_mut() {
                    r.push_id = p.plan;
                    if let Some(tx) = r.plan_tx.take() {
                        let _ = tx.send(Ok(PushPlan::preview_only(p)));
                    }
                }
            }
            (Q::PushPlan { .. }, R::Failed(e)) => {
                if let Some(tx) = self.remote.as_mut().and_then(|r| r.plan_tx.take()) {
                    let _ = tx.send(Err(e));
                }
            }
            (_, R::GitOp { ok, output }) => self.finish_remote_op(ok, output),
            (Q::Files { .. }, R::Files(list)) => {
                self.file_index = list;
                self.retry_path();
            }
            (Q::Search { query, .. }, R::Hits(hits)) => {
                if let Some(r) = self.remote.as_mut() {
                    r.search_asked = None;
                    r.search = (query, hits.into_iter().map(SearchHit::from).collect());
                }
            }
            (Q::ReadBytes { path, .. }, R::Bytes { data, total }) => {
                self.on_bytes(path, data, total)
            }
            (Q::ReadBytes { path, .. }, R::Failed(e)) => {
                if let Some(d) = self
                    .remote
                    .as_mut()
                    .and_then(|r| r.downloads.get_mut(&path))
                {
                    d.failed = true;
                }
                self.notice(format!("{path}: {e}"), true);
            }
            (req, R::Failed(e)) => {
                // git 操作的失败和成功显示在同一个地方
                if req.is_write() && self.op.is_some() {
                    self.finish_remote_op(false, e);
                } else {
                    self.notice(e, true);
                }
            }
            _ => self.notice("protocol error: reply does not match the request", true),
        }
    }

    fn on_meta(&mut self, m: ProjectMeta) {
        if let Some(r) = self.remote.as_mut() {
            r.meta_asked = None;
            r.root = m.root;
        }
        self.git.branch = m.branch;
        self.git.error = m.git_error;
        self.git.ignored = m.ignored.into_iter().collect();
        self.set_changes(m.changes);
    }

    fn on_created(&mut self, path: String) {
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        if !r.creating.remove(&path) {
            return;
        }
        if let Some((_, new, disk)) = &r.save_as {
            if *new == path {
                // 另存为：空文件建好了，写入内容
                let (new, disk) = (new.clone(), disk.clone());
                self.send_write(&new, disk, files::rev_of(b""), false);
                return;
            }
        }
        let open = r.open_when_created.take_if(|p| *p == path).is_some();
        if open {
            self.open_file(&path);
        }
        self.git.last_poll = None;
    }

    fn on_commit_base(&mut self, base: CommitBase) {
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        let Some(message) = r.commit_msg.take() else {
            return;
        };
        let project = r.project.clone();
        r.request(ProjectRequest::Commit {
            project,
            message,
            base,
        });
    }

    fn finish_remote_op(&mut self, ok: bool, output: String) {
        let title = self.op.as_ref().map(|(t, _)| t.clone()).unwrap_or_default();
        if let Some(tx) = self.remote.as_mut().and_then(|r| r.op_tx.take()) {
            let _ = tx.send(OpResult { title, ok, output });
        }
    }

    // ───────────── 轮询 ─────────────

    /// 对应本机的 git 轮询：到点了就要一次元数据。
    pub(super) fn poll_remote(&mut self) {
        let version_due = self.git.last_poll.is_none_or(|t| t.elapsed() >= GIT_POLL);
        // 看得见的目录和当前文件所在目录都要定期重列
        let watch = self
            .remote
            .as_ref()
            .is_some_and(|r| r.watched.elapsed() >= WATCH_EVERY)
            .then(|| {
                let mut dirs = self.visible_dirs();
                if let Some(t) = self.active_tab() {
                    let parent = parent_of(&t.rel).to_string();
                    if !dirs.contains(&parent) {
                        dirs.push(parent);
                    }
                }
                dirs
            });
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        if let Some(dirs) = watch {
            r.watched = Instant::now();
            // 收起的目录下次展开时重新列
            r.dirs_asked.retain(|d| dirs.contains(d));
            r.out.extend(dirs.into_iter().map(RemoteCmd::ListDir));
        }
        if version_due && r.meta_asked.is_none_or(|t| t.elapsed() >= META_STUCK) {
            self.git.last_poll = Some(Instant::now());
            r.meta_asked = Some(Instant::now());
            let project = r.project.clone();
            r.request(ProjectRequest::Meta { project });
        }
    }

    // ───────────── 文件树 ─────────────

    pub(super) fn remote_listing(&mut self, rel: &str) -> Vec<DirEntry> {
        if let Some(r) = self.remote.as_mut() {
            if r.dirs_asked.insert(rel.to_string()) {
                r.out.push(RemoteCmd::ListDir(rel.to_string()));
            }
        }
        self.listings.get(rel).cloned().unwrap_or_default()
    }

    /// 终端里点到的路径。远程的文件清单可能比终端输出旧（AI 刚生成的文件）：
    /// 找不到时先记下，重新要一遍清单，结果之后由 [`Workbench::take_resolved_path`] 给出；返回 `None` 表示在等。
    pub fn click_terminal_path(
        &mut self,
        session_cwd: &str,
        raw: &str,
        line: Option<usize>,
    ) -> Option<PathResolution> {
        let cwd = (!session_cwd.is_empty()).then(|| std::path::Path::new(session_cwd));
        let found = self.resolve_terminal_path(cwd, raw);
        match self.remote.as_mut() {
            Some(r) if found == PathResolution::NotFound => {
                r.waiting_path = Some((session_cwd.to_string(), raw.to_string(), line));
                let project = r.project.clone();
                r.request(ProjectRequest::Files { project });
                None
            }
            _ => Some(found),
        }
    }

    fn retry_path(&mut self) {
        let Some((cwd, raw, line)) = self.remote.as_mut().and_then(|r| r.waiting_path.take())
        else {
            return;
        };
        let found = self.resolve_terminal_path(Some(std::path::Path::new(&cwd)), &raw);
        if let Some(r) = self.remote.as_mut() {
            r.resolved_path = Some((found, raw, line));
        }
    }

    /// 等清单刷新后得出的解析结果：（结果，原文，行号）。
    pub fn take_resolved_path(&mut self) -> Option<(PathResolution, String, Option<usize>)> {
        self.remote.as_mut()?.resolved_path.take()
    }

    /// 刷新：旧内容留着显示，应答回来再换掉。
    pub(super) fn remote_rescan(&mut self) {
        if let Some(r) = self.remote.as_mut() {
            r.dirs_asked.clear();
            r.meta_asked = None;
            let project = r.project.clone();
            r.request(ProjectRequest::Files { project });
        }
    }

    fn relist(&mut self, dir: &str) {
        if let Some(r) = self.remote.as_mut() {
            r.out.push(RemoteCmd::ListDir(dir.to_string()));
            let project = r.project.clone();
            r.request(ProjectRequest::Files { project });
        }
        self.git.last_poll = None;
    }

    pub(super) fn remote_create(
        &mut self,
        parent: &str,
        name: &str,
        dir: bool,
    ) -> Result<String, String> {
        let Some(r) = self.remote.as_mut() else {
            return Err(String::new());
        };
        let rel = if parent.is_empty() {
            name.to_string()
        } else {
            format!("{parent}/{name}")
        };
        r.creating.insert(rel.clone());
        let (project, parent, name) = (r.project.clone(), parent.to_string(), name.to_string());
        r.request(if dir {
            ProjectRequest::CreateDir {
                project,
                parent,
                name,
            }
        } else {
            ProjectRequest::CreateFile {
                project,
                parent,
                name,
            }
        });
        Ok(rel)
    }

    /// 新建中的文件：先记下要打开它，建好了再读。
    pub(super) fn defer_open_until_created(&mut self, rel: &str) -> bool {
        let Some(r) = self.remote.as_mut() else {
            return false;
        };
        let pending = r.creating.contains(rel);
        if pending {
            r.open_when_created = Some(rel.to_string());
        }
        pending
    }

    pub(super) fn remote_rename(&mut self, rel: &str, new_name: &str) -> Result<String, String> {
        let under = |r: &str| r == rel || r.starts_with(&format!("{rel}/"));
        if self
            .tabs
            .iter()
            .any(|t| under(&t.rel) && t.edit.as_ref().is_some_and(EditState::dirty))
        {
            return Err(self
                .t(
                    "有未保存的修改，先保存或放弃再重命名",
                    "Save or discard your changes before renaming",
                )
                .to_string());
        }
        let Some(r) = self.remote.as_mut() else {
            return Err(String::new());
        };
        let project = r.project.clone();
        r.request(ProjectRequest::Rename {
            project,
            path: rel.to_string(),
            new_name: new_name.to_string(),
        });
        let parent = parent_of(rel);
        Ok(if parent.is_empty() {
            new_name.to_string()
        } else {
            format!("{parent}/{new_name}")
        })
    }

    /// 打开删除确认框时向对端要条目身份；身份存在工作台里，删除时带上。
    pub(super) fn remote_identify(&mut self, rel: &str) {
        if let Some(r) = self.remote.as_mut() {
            r.identity = Some((rel.to_string(), None));
            let project = r.project.clone();
            r.request(ProjectRequest::Identify {
                project,
                path: rel.to_string(),
            });
        }
    }

    pub(super) fn remote_delete(&mut self, rel: &str) -> Result<(), String> {
        let checking = self
            .t(
                "还在向宿主机核对这个条目，请再删一次",
                "Still checking the entry with the host; delete again",
            )
            .to_string();
        let Some(r) = self.remote.as_mut() else {
            return Err(String::new());
        };
        // 应答还没到时这条记录要留着
        let token = match &r.identity {
            Some((p, Some(t))) if p == rel => *t,
            _ => return Err(checking),
        };
        r.identity = None;
        let project = r.project.clone();
        r.request(ProjectRequest::Delete {
            project,
            path: rel.to_string(),
            expect: token,
        });
        Ok(())
    }

    // ───────────── 标签与保存 ─────────────

    pub(super) fn remote_load_tab(&mut self, i: usize) {
        let loading = self.t("正在读取…", "Loading…").to_string();
        let Some(t) = self.tabs.get_mut(i) else {
            return;
        };
        let (rel, kind) = (t.rel.clone(), t.kind);
        if t.source.is_none() && t.lines.is_empty() {
            t.note = Some(loading);
        }
        t.git_version = self.git.version;
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        match kind {
            TabKind::File => r.out.push(RemoteCmd::ReadFile(rel)),
            TabKind::Diff { .. } if rel.is_empty() => r.request(ProjectRequest::DiffHead {
                project: r.project.clone(),
                path: None,
            }),
            TabKind::Diff { staged } => r.request(ProjectRequest::Diff {
                project: r.project.clone(),
                path: rel,
                staged,
            }),
        }
    }

    fn send_write(&mut self, path: &str, disk: String, base: String, auto: bool) {
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        r.writes.push_back(Write {
            path: path.to_string(),
            rev: files::rev_of(disk.as_bytes()),
            disk: disk.clone(),
            at: Instant::now(),
            auto,
        });
        let project = r.project.clone();
        r.request(ProjectRequest::WriteText {
            project,
            path: path.to_string(),
            data: disk.into_bytes(),
            base_rev: base,
        });
    }

    fn write_in_flight(&mut self, path: &str) -> bool {
        let Some(r) = self.remote.as_mut() else {
            return false;
        };
        r.writes.retain(|w| w.at.elapsed() < SAVE_RETRY_AFTER);
        r.writes.iter().any(|w| w.path == path)
    }

    pub(super) fn remote_save(&mut self, force: bool) -> SaveResult {
        let Some(tab) = self.tabs.get(self.active) else {
            return SaveResult::Error(crate::lang::t("没有打开的文件", "No open file").into());
        };
        let Some(edit) = tab.edit.as_ref() else {
            return SaveResult::Error(crate::lang::t("没有在编辑", "Not editing").into());
        };
        let (rel, disk, dirty, base, edit_changed) = (
            tab.rel.clone(),
            edit.disk_text(),
            edit.dirty(),
            edit.base_rev.clone(),
            edit.changed_on_disk,
        );
        if !dirty && !force {
            return SaveResult::Saved;
        }
        // 已知对端改过：自动保存不再反复去撞，等用户手动决定
        let auto = self.autosaving;
        if auto && edit_changed {
            return SaveResult::Conflict;
        }
        if self.write_in_flight(&rel) {
            return SaveResult::Pending;
        }
        // 覆盖保存以用户看到过的那个对端版本为基准：之后又变了就再次冲突
        let base = match &self.conflict_seen {
            Some((_, p, rev)) if force && *p == rel => rev.clone(),
            _ => base,
        };
        self.send_write(&rel, disk, base, auto);
        SaveResult::Pending
    }

    pub(super) fn remote_save_as(&mut self, rel: &str) -> SaveResult {
        let rel = rel.trim_start_matches("./").to_string();
        let Some((old, disk)) = self
            .tabs
            .get(self.active)
            .and_then(|t| Some((t.rel.clone(), t.edit.as_ref()?.disk_text())))
        else {
            return SaveResult::Error(crate::lang::t("没有在编辑", "Not editing").into());
        };
        // 远程另存为不覆盖已有文件
        if rel.is_empty()
            || self.file_index.contains(&rel)
            || self.tabs.iter().any(|t| t.rel == rel)
        {
            return SaveResult::Error(
                self.t("目标已经存在，换一个名字", "The target already exists")
                    .to_string(),
            );
        }
        if let Err(e) = self.remote_create("", &rel, false) {
            return SaveResult::Error(e);
        }
        if let Some(r) = self.remote.as_mut() {
            r.save_as = Some((old, rel, disk));
        }
        SaveResult::Pending
    }

    // ───────────── git ─────────────

    pub(super) fn remote_start_op(&mut self, title: &str, req: RemoteOp) -> bool {
        if self.op.is_some() {
            return false;
        }
        let Some(r) = self.remote.as_mut() else {
            return false;
        };
        let (tx, rx) = channel();
        let project = r.project.clone();
        let req = match req {
            RemoteOp::Stage(paths) => ProjectRequest::Stage { project, paths },
            RemoteOp::Unstage(paths) => ProjectRequest::Unstage { project, paths },
            RemoteOp::StageAll => ProjectRequest::StageAll { project },
            RemoteOp::UnstageAll => ProjectRequest::UnstageAll { project },
            // 提交先取此刻的暂存状态，拿到后按它提交
            RemoteOp::Commit(message) => {
                r.commit_msg = Some(message);
                ProjectRequest::CommitBase { project }
            }
            RemoteOp::Push => ProjectRequest::Push {
                project,
                plan: r.push_id,
            },
        };
        r.op_tx = Some(tx);
        r.request(req);
        self.op = Some((title.to_string(), rx));
        true
    }

    pub(super) fn remote_push_plan(&mut self) {
        if self.op.is_some() || matches!(self.plan, PlanState::Loading) {
            return;
        }
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        let (tx, rx) = channel();
        r.plan_tx = Some(tx);
        let project = r.project.clone();
        r.request(ProjectRequest::PushPlan { project });
        self.plan = PlanState::Loading;
        self.plan_rx = Some(rx);
    }

    // ───────────── 搜索与预览资源 ─────────────

    /// 上一次搜索的结果；换了关键词就向对端发一次（同一时间只有一个在途）。
    pub(super) fn remote_search(&mut self, query: &str, limit: usize) -> Vec<SearchHit> {
        let q = query.trim().to_string();
        let Some(r) = self.remote.as_mut() else {
            return vec![];
        };
        if !q.is_empty() && r.search.0 != q && r.search_asked.is_none() {
            r.search_asked = Some(q.clone());
            let project = r.project.clone();
            r.request(ProjectRequest::Search {
                project,
                query: q.clone(),
                limit: limit as u32,
            });
        }
        if r.search.0 == q {
            r.search.1.clone()
        } else {
            vec![]
        }
    }

    /// 预览读图片、PDF 的目录：本机就是项目目录；远程是下载缓存。
    pub fn preview_root(&self) -> Option<PathBuf> {
        match &self.remote {
            Some(r) => r.cache_dir.clone(),
            None => self.project_dir(),
        }
    }

    /// 缓存里的资源每多一个加一，预览据此重新加载。
    pub fn asset_version(&self) -> u64 {
        self.remote.as_ref().map_or(0, |r| r.assets)
    }

    /// 预览要用 `rel`：本机直接可读；远程没下载过就开始下载。返回现在能不能读。
    pub fn want_asset(&mut self, rel: &str) -> bool {
        let Some(r) = self.remote.as_mut() else {
            return true;
        };
        if let Some(d) = r.downloads.get(rel) {
            return d.done;
        }
        if r.cache_dir.is_none() {
            r.cache_dir = make_cache_dir();
        }
        r.downloads.insert(rel.to_string(), Download::default());
        let project = r.project.clone();
        r.request(ProjectRequest::ReadBytes {
            project,
            path: rel.to_string(),
            offset: 0,
        });
        false
    }

    fn on_bytes(&mut self, path: String, data: Vec<u8>, total: u64) {
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        let Some(d) = r.downloads.get_mut(&path) else {
            return;
        };
        let more = !data.is_empty();
        d.data.extend_from_slice(&data);
        let got = d.data.len() as u64;
        if got < total && more && total <= MAX_PREVIEW_BYTES {
            let project = r.project.clone();
            r.request(ProjectRequest::ReadBytes {
                project,
                path,
                offset: got,
            });
            return;
        }
        let data = std::mem::take(&mut d.data);
        // 路径来自自己发出的请求；仍然只接受缓存目录内的相对路径
        let target = files::clean_rel(&path)
            .ok()
            .zip(r.cache_dir.as_ref())
            .map(|(p, dir)| dir.join(p));
        let written = target.is_some_and(|t| {
            t.parent()
                .is_some_and(|p| std::fs::create_dir_all(p).is_ok())
                && std::fs::write(&t, data).is_ok()
        });
        d.done = written;
        d.failed = !written;
        r.assets += 1;
    }
}

/// 只有自己能读的临时目录。
fn make_cache_dir() -> Option<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "rd-preview-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    // 已经存在就不用：可能是别人放的
    b.create(&dir).ok().map(|()| dir)
}

/// 远程 git 写操作的种类。
pub(super) enum RemoteOp {
    Stage(Vec<String>),
    Unstage(Vec<String>),
    StageAll,
    UnstageAll,
    Commit(String),
    Push,
}

/// 远程终端里点到的路径。对端磁盘看不到，只能和文件清单比对：
/// 项目根内的绝对路径直接换成相对路径；相对路径先按会话的启动目录拼，再按后缀匹配。
pub(super) fn resolve_in_index(
    root: &str,
    cwd: &str,
    index: &[String],
    raw: &str,
) -> PathResolution {
    let unix = |p: &str| p.trim().replace('\\', "/");
    let (root, cwd, mut s) = (unix(root), unix(cwd), unix(raw));
    if let Some(r) = s.strip_prefix("file://") {
        s = r.to_string();
    }
    let under = |p: &str| {
        p.strip_prefix(root.trim_end_matches('/'))
            .filter(|_| !root.is_empty())
            .and_then(|r| r.strip_prefix('/'))
            .map(str::to_string)
    };
    if s.starts_with('/') || s.as_bytes().get(1) == Some(&b':') {
        return match under(&s) {
            Some(rel) if index.contains(&rel) => PathResolution::Open(rel),
            Some(_) => PathResolution::NotFound,
            None => PathResolution::Outside,
        };
    }
    let s = s.trim_start_matches("./").to_string();
    if let Some(dir) = under(&cwd) {
        let joined = format!("{dir}/{s}");
        if index.contains(&joined) {
            return PathResolution::Open(joined);
        }
    }
    let name = name_of(&s);
    if name.is_empty() {
        return PathResolution::NotFound;
    }
    if index.contains(&s) {
        return PathResolution::Open(s);
    }
    let suffix = format!("/{s}");
    let mut hits: Vec<String> = index
        .iter()
        .filter(|e| e.ends_with(&suffix) || s.ends_with(&format!("/{e}")))
        .cloned()
        .collect();
    hits.sort();
    match hits.len() {
        0 => PathResolution::NotFound,
        1 => PathResolution::Open(hits.remove(0)),
        _ => {
            hits.truncate(30);
            PathResolution::Candidates(hits)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote() -> Workbench {
        Workbench::remote("p", "p", false, std::sync::Arc::new(|| {}))
    }

    fn file(text: &str) -> RemoteContent {
        RemoteContent {
            size: text.len() as u64,
            truncated: false,
            binary: false,
            text: text.into(),
            rev: files::rev_of(text.as_bytes()),
        }
    }

    fn meta(w: &mut Workbench) {
        w.on_remote(RemoteEvent::Reply {
            req: ProjectRequest::Meta {
                project: "p".into(),
            },
            result: ProjectResult::Meta(ProjectMeta {
                root: "/r".into(),
                ignored: vec![],
                branch: None,
                changes: vec![],
                git_error: None,
            }),
        });
    }

    fn opened(path: &str, text: &str) -> Workbench {
        let mut w = remote();
        meta(&mut w);
        w.open_file(path);
        w.on_remote(RemoteEvent::File {
            path: path.into(),
            file: file(text),
        });
        w.take_remote_cmds();
        w
    }

    fn ack(w: &mut Workbench, rev: String) {
        w.on_remote(RemoteEvent::Reply {
            req: ProjectRequest::WriteText {
                project: "p".into(),
                path: "a.rs".into(),
                data: vec![],
                base_rev: String::new(),
            },
            result: ProjectResult::Written { rev },
        });
    }

    fn type_text(w: &mut Workbench, text: &str) {
        w.begin_edit().unwrap();
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = text.into();
    }

    /// 回执只认自己发出的那一次内容；发出之后又敲的字仍算未保存。
    #[test]
    fn terminal_paths_resolve_against_the_session_directory_and_the_host_root() {
        let index = vec!["sub/a.rs".to_string(), "a.rs".to_string()];
        let hit = |raw: &str| resolve_in_index("/h/p", "/h/p/sub", &index, raw);
        assert_eq!(hit("a.rs"), PathResolution::Open("sub/a.rs".into()));
        assert_eq!(hit("/h/p/a.rs"), PathResolution::Open("a.rs".into()));
        assert_eq!(hit("/h/p2/a.rs"), PathResolution::Outside);
        assert_eq!(hit("gone.rs"), PathResolution::NotFound);
    }

    /// 清单里还没有的文件（AI 刚生成的）：刷新清单后再给结果。
    #[test]
    fn a_click_on_a_new_file_waits_for_a_fresh_listing() {
        let mut w = remote();
        meta(&mut w);
        w.take_remote_cmds();
        assert_eq!(w.click_terminal_path("/r", "new.rs", Some(3)), None);
        assert_eq!(w.take_remote_cmds().len(), 1);
        w.on_remote(RemoteEvent::Reply {
            req: ProjectRequest::Files {
                project: "p".into(),
            },
            result: ProjectResult::Files(vec!["new.rs".into()]),
        });
        assert_eq!(
            w.take_resolved_path(),
            Some((
                PathResolution::Open("new.rs".into()),
                "new.rs".into(),
                Some(3)
            ))
        );
    }

    #[test]
    fn a_save_ack_only_confirms_the_text_that_was_sent() {
        let mut w = opened("a.rs", "one");
        type_text(&mut w, "two");
        assert_eq!(w.save_edit(false), SaveResult::Pending);
        // 在途时不重复发
        assert_eq!(w.save_edit(false), SaveResult::Pending);
        assert_eq!(w.take_remote_cmds().len(), 1);
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "three".into();
        ack(&mut w, files::rev_of(b"other"));
        assert!(w.has_unsaved());
        ack(&mut w, files::rev_of(b"two"));
        assert!(w.has_unsaved(), "three 还没保存");
        type_text(&mut w, "two");
        assert!(!w.has_unsaved());
    }

    #[test]
    fn reconnecting_keeps_the_dirty_buffer_and_autosave_stops_after_a_change() {
        let mut w = opened("a.rs", "one");
        type_text(&mut w, "mine");
        w.remote_connected();
        assert!(w
            .take_remote_cmds()
            .contains(&RemoteCmd::ReadFile("a.rs".into())));
        w.on_remote(RemoteEvent::File {
            path: "a.rs".into(),
            file: file("theirs"),
        });
        let e = w.active_tab().unwrap().edit.as_ref().unwrap();
        assert_eq!(e.text, "mine");
        assert!(e.changed_on_disk);
        assert!(w.save_all().len() == 1);
        assert!(
            w.take_remote_cmds().is_empty(),
            "自动保存不能去撞对端的改动"
        );
    }

    #[test]
    fn a_delete_waits_for_the_entry_identity() {
        let mut w = remote();
        meta(&mut w);
        assert!(w.entry_identity("a").is_err());
        assert!(w.delete_entry("a", None).is_err());
        // 应答晚到：记录还在，接得上
        w.on_remote(RemoteEvent::Reply {
            req: ProjectRequest::Identify {
                project: "p".into(),
                path: "a".into(),
            },
            result: ProjectResult::Identity(EntryToken {
                kind: 0,
                a: 1,
                b: 2,
            }),
        });
        w.take_remote_cmds();
        assert!(w.delete_entry("a", None).is_ok());
        assert_eq!(w.take_remote_cmds().len(), 1);
    }

    #[test]
    fn an_untouched_remote_editor_takes_the_new_host_content() {
        let mut w = opened("a.rs", "one");
        w.begin_edit().unwrap();
        w.on_remote(RemoteEvent::File {
            path: "a.rs".into(),
            file: file("theirs"),
        });
        let t = w.active_tab().unwrap();
        let e = t.edit.as_ref().unwrap();
        assert_eq!(e.text, "theirs");
        assert!(!e.dirty() && !e.changed_on_disk);
        assert_eq!(t.lines, ["theirs"]);
    }

    #[test]
    fn expanded_remote_folders_are_listed_again() {
        let mut w = remote();
        meta(&mut w);
        let dir = |name: &str| DirEntry {
            name: name.into(),
            is_dir: true,
            size: 0,
            modified: None,
        };
        w.tree_rows();
        w.on_remote(RemoteEvent::Dir {
            path: String::new(),
            entries: vec![dir("sub"), dir("closed")],
        });
        w.toggle_dir("sub");
        w.tree_rows();
        w.take_remote_cmds();
        w.remote.as_mut().unwrap().watched = Instant::now() - WATCH_EVERY;
        w.tick();
        let cmds = w.take_remote_cmds();
        for listed in ["", "sub"] {
            assert!(
                cmds.contains(&RemoteCmd::ListDir(listed.into())),
                "{cmds:?}"
            );
        }
        assert!(!cmds.contains(&RemoteCmd::ListDir("closed".into())));
    }
}
