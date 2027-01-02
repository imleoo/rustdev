//! 远程宿主机视图：登录同一账号后，像手机端一样操作账号下另一台宿主机的项目、文件、git 与 AI 会话。
//! 数据与连接在 `rd_workbench::remote`，这里只管绘制与交互。设计与约束见 docs/Host-UI-Remote-Hosts.md。

use crate::{
    ai_panel,
    panes::{self, UiState},
    shell_panel, terminal, widgets,
};
use eframe::egui::{self, Color32, RichText};
use rd_core::proto::{ExternalInfo, ExternalStatus, SessionInfo};
use rd_workbench::terminals::owner_by_cwd;
use rd_workbench::{
    remote::{self, AccountView, ClientCfg, HostEntry, Login, Remote, RemoteHost, Status},
    terminals::{assess, is_shell_tool, Assess, Caveat, TermSlot},
    workbench::{Tone, Workbench},
    Notify,
};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

/// 会话、可接管进程的轮询间隔。
const POLL: Duration = Duration::from_secs(5);
const SLOTS: [TermSlot; 2] = [TermSlot::Ai, TermSlot::Shell];

/// 一台宿主机的状态：它的所有项目标签共用（同一条连接同一时刻只挂接一个会话），关掉标签后仍保留。
#[derive(Default)]
struct HostState {
    /// 远程会话 ID → 所属项目 ID（协议里不带项目归属，客户端在新建 / 接管 / 手动切换时记住）
    session_projects: HashMap<u64, String>,
    /// 归属由工作目录确定的会话；手动点标签改不动它们
    by_cwd: HashSet<u64>,
    /// “结束会话并关闭”：等项目确实从宿主机列表里消失才结束这些会话（宿主机可能拒绝关闭）
    pending_end: Option<(String, Vec<u64>, Instant)>,
    /// 项目 ID → 该项目在 AI 栏最后挂接的会话 ID
    last_ai: HashMap<String, u64>,
    /// 用户主动关闭（点 ×）的已结束会话，避免 `ListSessions` 回来后又重新出现在页签条上
    dismissed_sessions: HashSet<u64>,
    /// 刚刚发起新建会话、等待对端 `Attached` 回执的所属项目
    pending_new_project: Option<String>,
    /// 同 `pending_new_project`，给底部 Shell 里新建的会话
    pending_new_shell: Option<String>,
    /// 刚刚发起接管并同时打开其工作目录，等 `Opened` 回执把接管出来的会话归属到该项目
    pending_takeover_open: bool,
    /// AI 栏当前已经为哪个项目同步过；和目标标签的项目不同就重新跟随，重连时清空
    followed_project: Option<String>,
    /// 同 `followed_project` 与 `last_ai`，给底部 Shell
    followed_shell_project: Option<String>,
    last_shell: HashMap<String, u64>,
    /// 上次浏览到的目录：下次打开对话框从这里继续；空串是对端主目录
    last_browse: String,
}

impl HostState {
    /// 项目关掉了才结束它的会话；迟迟没关（被宿主机拒绝）就作废，免得以后别处关闭时误杀。
    fn end_closed_sessions(&mut self, host: &mut RemoteHost) {
        let Some((project, ids, at)) = &self.pending_end else {
            return;
        };
        if host.projects_loaded && !host.projects.iter().any(|p| &p.id == project) {
            for id in ids {
                host.kill_session(*id);
            }
            self.pending_end = None;
        } else if at.elapsed() > Duration::from_secs(10) {
            self.pending_end = None;
        }
    }

    /// 按工作目录认领会话，认领结果盖过此前猜的归属。当前项目的归属有增减，就让两个面板重新跟随一次。
    fn adopt(
        &mut self,
        sessions: &[SessionInfo],
        roots: &[(String, String)],
        open: &[String],
        current: Option<&str>,
    ) {
        for s in sessions {
            let roots = roots.iter().map(|(id, root)| (id.as_str(), root.as_str()));
            let Some(id) = owner_by_cwd(&s.cwd, roots) else {
                self.by_cwd.remove(&s.id);
                continue;
            };
            // 项目刚关掉、它的标签还在时，不认领到不在打开列表里的项目；列表还没到时不拦
            if !open.is_empty() && !open.iter().any(|p| p == id) {
                continue;
            }
            self.by_cwd.insert(s.id);
            let old = self.session_projects.insert(s.id, id.to_string());
            if old.as_deref() != Some(id)
                && current.is_some_and(|c| c == id || old.as_deref() == Some(c))
            {
                self.followed_project = None;
                self.followed_shell_project = None;
            }
        }
    }

    /// 用户在 `project` 里点了会话标签：目录认不出归属的会话记到这个项目下。
    fn pick(&mut self, id: u64, project: &str) {
        if !self.by_cwd.contains(&id) {
            self.session_projects.insert(id, project.to_string());
        }
        self.last_ai.insert(project.to_string(), id);
    }
}

/// 远程标签里和 AI 会话、目录选择有关的状态；文件、改动和编辑在标签自己的 [`Workbench`] 里。
#[derive(Default)]
struct TabState {
    project: Option<String>,
    tool: String,
    kill_confirm: Option<u64>,
    /// 等用户确认要关闭的项目（里面还有运行中的会话）
    close_confirm: Option<String>,
    takeover: Option<ExternalInfo>,
    picker: Option<Picker>,
    /// 最近一次 AI 面板可用的行列数：新建/挂接/接管时直接带上，避免先以 30×100 启动再重排
    last_grid: (u16, u16),
    /// 终端里 ⌘/Ctrl+点中的路径：（会话，面板，路径），应用取走处理
    path_hit: Option<(u64, TermSlot, terminal::PathHit)>,
    /// 底部 Shell 栏里待确认结束的会话
    shell_kill: Option<u64>,
    /// 共享会话挂接后，宿主机可能因挂接数变化重设 PTY；只补发一次最终尺寸。
    refit_at: Option<Instant>,
}

/// 底部 Shell 栏这一帧要应用做的事。
#[derive(Default)]
pub(crate) struct ShellOutcome {
    pub focus: bool,
    pub hide: bool,
    pub toggle_max: bool,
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
    /// 和本机项目同一套工作台与界面状态
    wb: Workbench,
    view: UiState,
    /// 工作台已经按哪一次连接同步过
    connection: u64,
    /// 项目名：断线或显示别的宿主机时标签上仍要能认出项目
    title: Option<String>,
    /// 标签上显示的 AI 工具名；切走后没有实时连接，保留最后一次看到的
    cli: Option<String>,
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
    pub cli: Option<String>,
    /// 这个项目里有会话停下来等人
    pub attention: bool,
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
    /// 每建立一次连接加一：标签据此知道要重新要一遍内容
    connection: u64,
}

fn green() -> Color32 {
    Color32::from_rgb(60, 190, 100)
}

fn red() -> Color32 {
    Color32::from_rgb(230, 100, 90)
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
        Caveat::Busy => rd_workbench::lang::t("原进程正在工作，现在结束会丢掉进行中的内容。", "The original process is working; ending it now loses work in progress.").into(),
        Caveat::StatusUnknown => rd_workbench::lang::t("无法判断原进程是否空闲，结束它可能丢掉进行中的内容。", "Cannot tell whether the original process is idle; ending it may lose work in progress.").into(),
        Caveat::Inferred => {
            rd_workbench::tf!("会话是按目录和启动时间推测的（{id8}…），可能不是正在用的那个。", "The session was guessed from the folder and start time ({id8}…); it may not be the one in use.")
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
            connection: 0,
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

    /// 当前远程标签对应的连接。
    pub(crate) fn host_mut(&mut self) -> Option<&mut RemoteHost> {
        self.host.as_mut()
    }

    /// 测试用：当前标签的项目。
    #[cfg(test)]
    pub(crate) fn active_project(&self) -> Option<String> {
        self.active.and_then(|i| self.tabs[i].st.project.clone())
    }

    /// 测试用：在当前标签里打开一个文件（和点文件树走同一个入口）。
    #[cfg(test)]
    pub(crate) fn click_file(&mut self, path: &str) {
        self.workbench().open_file(path);
    }

    /// 测试用：把当前打开的文件改成 `text` 并保存。
    #[cfg(test)]
    pub(crate) fn edit_and_save(&mut self, text: &str) {
        let wb = self.workbench();
        wb.begin_edit().unwrap();
        wb.active_tab_mut().unwrap().edit.as_mut().unwrap().text = text.to_string();
        wb.save_edit(false);
    }

    /// 测试用：当前标签打开的（项目，文件）。
    #[cfg(test)]
    pub(crate) fn open_in_tab(&mut self) -> Option<(String, String)> {
        let wb = self.workbench();
        let pid = wb.active_project_id()?.to_string();
        wb.active_tab().map(|t| (pid, t.rel.clone()))
    }

    /// 测试用：当前标签里这个文件的内容到了没有。
    #[cfg(test)]
    pub(crate) fn file_loaded(&mut self, rel: &str) -> bool {
        self.workbench()
            .tabs()
            .iter()
            .any(|t| t.rel == rel && !t.lines.is_empty())
    }

    /// 测试用：和在底部 Shell 里 ⌘/Ctrl+点中一个路径同样的记录。
    #[cfg(test)]
    pub(crate) fn click_shell_path(&mut self, path: &str) {
        let sid = self.host.as_ref().unwrap().attached_id(TermSlot::Shell);
        let hit = terminal::PathHit {
            path: path.to_string(),
            line: None,
            start_col: 0,
            end_col: 0,
        };
        self.tabs[self.active.unwrap()].st.path_hit =
            Some((sid.expect("底部没有终端"), TermSlot::Shell, hit));
    }

    /// 测试用：当前标签文件树的行。
    #[cfg(test)]
    pub(crate) fn tree_view_rows(&mut self) -> Vec<rd_workbench::workbench::TreeRow> {
        self.workbench().tree_rows()
    }

    /// 测试用：和右键“删除…”一样，取身份并弹确认框。
    #[cfg(test)]
    pub(crate) fn identify_in_tab(&mut self, path: &str) {
        let pid = self.active_project();
        let (wb, st) = self.view_mut().unwrap();
        let _ = wb.entry_identity(path);
        st.arm_delete_confirm(path, pid.as_deref());
    }

    /// 测试用：当前标签的工作台。
    #[cfg(test)]
    pub(crate) fn workbench(&mut self) -> &mut Workbench {
        &mut self.tabs[self.active.unwrap()].wb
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

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// 当前远程标签的工作台与界面状态：界面用画本机项目的同一套代码画它。
    pub fn view_mut(&mut self) -> Option<(&mut Workbench, &mut UiState)> {
        let t = self.tabs.get_mut(self.active?)?;
        Some((&mut t.wb, &mut t.view))
    }

    /// 只读访问当前远程标签的工作台。
    pub fn view(&self) -> Option<(&Workbench, &UiState)> {
        let t = self.tabs.get(self.active?)?;
        Some((&t.wb, &t.view))
    }

    /// 自动保存：所有远程标签里的脏文件。只发给当前连接着的那台宿主机。
    pub fn save_all(&mut self) {
        let Some(host) = self.host.as_mut() else {
            return;
        };
        for t in &mut self.tabs {
            if t.entry.id == host.entry.id && t.connection == self.connection {
                t.wb.save_all();
                remote::sync(&mut t.wb, host);
            }
        }
    }

    /// 测试用：等价于在确认框里选“结束会话并关闭”（`end`）或“只关闭项目”。
    #[cfg(test)]
    pub fn close_project_ending(&mut self, id: &str, end: bool) {
        let (Some(i), Some(host)) = (self.active, self.host.as_mut()) else {
            return;
        };
        let hs = self.hosts.entry(self.tabs[i].entry.id.clone()).or_default();
        send_close(host, hs, &mut self.notices, id, end);
    }

    /// 测试用：会话在当前宿主机上归属的项目。
    #[cfg(test)]
    pub fn session_project(&self, id: u64) -> Option<&str> {
        let tab = self.tabs.get(self.active?)?;
        let hs = self.hosts.get(&tab.entry.id)?;
        hs.session_projects.get(&id).map(String::as_str)
    }

    /// 测试用：当前远程标签正在等确认结束的会话。
    #[cfg(test)]
    pub fn kill_confirm(&self) -> Option<u64> {
        self.active
            .and_then(|i| self.tabs.get(i))
            .and_then(|t| t.st.kill_confirm)
    }

    /// 有没有远程标签里的文件还没保存（退出应用前要确认）。
    pub fn has_unsaved(&self) -> bool {
        self.tabs.iter().any(|t| t.wb.has_unsaved())
    }

    /// 屏幕上**真的有**一个远程专属对话框：账号 / 连接面板，或当前显示的、已连接的远程标签里的目录选择 / 接管确认。
    /// 别的标签、断线的标签、切回本机之后留着的 picker / takeover 不会被画出来，也就不是模态——
    /// 把它们算进去，应用会因为一个看不见的对话框拿掉本机全部键盘输入，Esc 也解不开。
    pub fn has_dialog(&self) -> bool {
        if self.dialog.is_some() {
            return true;
        }
        let ready = matches!(self.host.as_ref().map(|h| &h.status), Some(Status::Ready));
        ready
            && self.active.and_then(|i| self.tabs.get(i)).is_some_and(|t| {
                t.st.takeover.is_some() || t.st.picker.is_some() || t.st.close_confirm.is_some()
            })
    }

    /// 把当前远程标签的 AI 工具记到标签上。连接或会话归属还没同步好时保留原值。
    fn record_cli(&mut self) {
        let Some(tab) = self.active.and_then(|i| self.tabs.get_mut(i)) else {
            return;
        };
        let Some(host) = self.host.as_ref().filter(|h| {
            h.entry.id == tab.entry.id
                && h.sessions_loaded
                && !matches!(h.status, Status::Closed(_))
        }) else {
            return;
        };
        let Some(hs) = self.hosts.get(&tab.entry.id) else {
            return;
        };
        let attached = host.attached_id(TermSlot::Ai).filter(|id| {
            let owner = hs.session_projects.get(id);
            owner.is_none_or(|p| Some(p) == tab.st.project.as_ref())
        });
        let exited = host.term(TermSlot::Ai).is_some_and(|t| t.exited.is_some());
        let session = attached.and_then(|id| host.sessions.iter().find(|s| s.id == id));
        match session {
            Some(s) => {
                tab.cli = (s.running && !exited && !is_shell_tool(&s.name)).then(|| s.name.clone());
            }
            // 没挂接：这个项目已经跟随过（或宿主机上根本没有在跑的 AI 会话）才能断定没有
            None => {
                let any_ai = host
                    .sessions
                    .iter()
                    .any(|s| s.running && !is_shell_tool(&s.name));
                if !any_ai || hs.followed_project == tab.st.project {
                    tab.cli = None;
                }
            }
        }
    }

    pub fn strip(&mut self) -> Vec<StripTab> {
        self.record_cli();
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, t)| StripTab {
                cli: t.cli.clone(),
                title: t.title.clone().unwrap_or_else(|| t.entry.name.clone()),
                tooltip: match &t.title {
                    Some(p) => rd_workbench::tf!(
                        "远程宿主机 · {} · {p}",
                        "Remote host · {} · {p}",
                        t.entry.name
                    ),
                    None => rd_workbench::tf!("远程宿主机 · {}", "Remote host · {}", t.entry.name),
                },
                active: self.active == Some(i),
                dirty: t.wb.has_unsaved(),
                attention: self.tab_attention(t),
            })
            .collect()
    }

    pub fn take_notices(&mut self) -> Vec<(String, bool)> {
        std::mem::take(&mut self.notices)
    }

    fn tab_attention(&self, tab: &RemoteTab) -> bool {
        let connected = self.host.as_ref().filter(|h| h.entry.id == tab.entry.id);
        let (Some(host), Some(hs)) = (connected, self.hosts.get(&tab.entry.id)) else {
            return false;
        };
        host.waiting
            .iter()
            .any(|id| hs.session_projects.get(id) == tab.st.project.as_ref())
    }

    /// 新到的“在等你”，返回通知正文。`ai_visible`：窗口在前台且 AI 栏显示着。
    pub fn take_waiting(&mut self, ai_visible: bool) -> Vec<String> {
        let visible = ai_visible && self.active.is_some();
        let Some(host) = self.host.as_mut() else {
            return Vec::new();
        };
        let watching = host.attached_id(TermSlot::Ai).filter(|_| visible);
        let name = host.entry.name.clone();
        host.take_waiting(watching)
            .into_iter()
            .map(|tool| format!("{tool} [{name}]"))
            .collect()
    }

    fn ensure_remote(&mut self) -> bool {
        if self.remote.is_none() {
            let Some(cfg) = self
                .cfg
                .clone()
                .filter(|c| c.server.starts_with("ws://") || c.server.starts_with("wss://"))
            else {
                self.notices.push((
                    rd_workbench::lang::t(
                        "还没有配置服务器地址：先在「设备 → 设置」里填写",
                        "No server URL configured: fill it in under Devices → Settings",
                    )
                    .into(),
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
        // 账号请求会占用 server 连接，把当前连接顶掉：只在没有活着的连接时查询。
        // 每次打开都查：本机可能在别处被移出了账号，缓存的“已登录”会误导
        let idle = self
            .host
            .as_ref()
            .is_none_or(|h| matches!(h.status, Status::Closed(_)));
        if idle && v.busy.is_none() {
            r.refresh();
        }
    }

    /// 切回本机标签：连接留着，远程会话停下来等人时照样提醒。
    pub fn background(&mut self) {
        self.active = None;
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
        // 离开期间对端可能改过东西：树和改动列表重新要一遍
        if tab.connection == self.connection {
            tab.wb.rescan();
        }
        host.drop_events();
    }

    pub fn close_tab(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        if self.tabs[i].wb.has_unsaved() {
            self.notices.push((
                rd_workbench::lang::t(
                    "这个标签里有未保存的修改：先保存或放弃",
                    "This tab has unsaved edits: save or discard them first",
                )
                .into(),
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
        // 这台宿主机的标签关光了：后台保留着的连接也断开
        let orphaned = self
            .host
            .as_ref()
            .is_some_and(|h| !self.tabs.iter().any(|t| t.entry.id == h.entry.id));
        if orphaned {
            self.host = None;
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
        self.connection += 1;
        let hs = self.hosts.entry(entry.id.clone()).or_default();
        hs.followed_project = None;
        hs.followed_shell_project = None;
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
                let tab = self.new_tab(entry, TabState::default());
                self.tabs.push(tab);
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
                a
            }
            None => {
                let st = TabState {
                    project: Some(pid.to_string()),
                    tool: self.tabs[a].st.tool.clone(),
                    last_grid: self.tabs[a].st.last_grid,
                    ..Default::default()
                };
                let tab = self.new_tab(entry, st);
                self.tabs.push(tab);
                self.tabs.len() - 1
            }
        };
        self.activate(i);
        self.sync_tabs();
    }

    fn new_tab(&self, entry: HostEntry, st: TabState) -> RemoteTab {
        RemoteTab {
            entry,
            st,
            wb: self.new_workbench("", ""),
            view: UiState::new(),
            connection: 0,
            title: None,
            cli: None,
        }
    }

    fn new_workbench(&self, project: &str, name: &str) -> Workbench {
        Workbench::remote(project, name, true, self.notify.clone())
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
                && !t.wb.has_unsaved();
            if !gone {
                continue;
            }
            if self.tabs.iter().filter(|t| t.entry.id == id).count() > 1 {
                self.close_tab(i);
            } else {
                let t = &mut self.tabs[i];
                t.st.project = None;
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
            let found = projects
                .iter()
                .find(|(p, _)| Some(p) == self.tabs[i].st.project.as_ref())
                .cloned();
            // 工作台跟着标签指的项目走；换了项目就换一个新的
            let bound = self.tabs[i].wb.active_project_id().unwrap_or_default();
            let want = self.tabs[i].st.project.as_deref().unwrap_or_default();
            if bound != want {
                let name = found.as_ref().map(|(_, n)| n.as_str()).unwrap_or_default();
                let wb = self.new_workbench(want, name);
                let t = &mut self.tabs[i];
                t.wb = wb;
                t.view = UiState::new();
                t.connection = self.connection;
            }
            if let Some((_, name)) = found {
                self.tabs[i].title = Some(name);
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
        widgets::dialog(
            ctx,
            "remote_connect",
            rd_workbench::lang::t("连接远程宿主机", "Connect to a remote host"),
            460.0,
            |ui| {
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
                            widgets::dialog_hint(
                                ui,
                                rd_workbench::lang::t(
                                    "还没有查询账号状态。",
                                    "Account status has not been checked.",
                                ),
                            );
                            widgets::dialog_actions(ui, |ui| {
                                if widgets::primary_button(
                                    ui,
                                    rd_workbench::lang::t("查询", "Check"),
                                )
                                .clicked()
                                {
                                    refresh = true;
                                }
                                if widgets::secondary_button(
                                    ui,
                                    rd_workbench::lang::t("关闭", "Close"),
                                )
                                .clicked()
                                {
                                    close = true;
                                }
                            });
                        } else {
                            widgets::dialog_actions(ui, |ui| {
                                if widgets::secondary_button(
                                    ui,
                                    rd_workbench::lang::t("关闭", "Close"),
                                )
                                .clicked()
                                {
                                    close = true;
                                }
                            });
                        }
                    }
                    Login::LoggedOut => {
                        widgets::dialog_hint(
                        ui,
                        rd_workbench::lang::t("用和手机端相同的邮箱或手机号登录，登录后可以连接这个账号下的所有宿主机。", "Sign in with the same email or phone number as the phone app to reach every host on the account."),
                    );
                        let target_box = ui.add(
                            egui::TextEdit::singleline(&mut dlg.target)
                                .hint_text(rd_workbench::lang::t(
                                    "邮箱或手机号",
                                    "Email or phone number",
                                ))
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
                                Some(s) => rd_workbench::tf!("{s} 秒后可重发", "Resend in {s}s"),
                                None => rd_workbench::lang::t("发送验证码", "Send code").into(),
                            };
                            let can_send = wait.is_none()
                                && view.busy.is_none()
                                && !dlg.target.trim().is_empty();
                            let code_w =
                                (ui.available_width() - 130.0 - ui.spacing().item_spacing.x)
                                    .max(100.0);
                            let r = ui.add_enabled(
                                view.code_sent.is_some(),
                                egui::TextEdit::singleline(&mut dlg.code)
                                    .hint_text(rd_workbench::lang::t("验证码", "Code"))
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
                        rd_workbench::tf!("本机将以「{device_name}」登记到账号，之后不用再登录。", "This computer joins the account as “{device_name}”; no need to sign in again."),
                    );
                        widgets::dialog_actions(ui, |ui| {
                            let ready = view.busy.is_none()
                                && view.code_sent.is_some()
                                && !dlg.code.trim().is_empty();
                            if ui
                                .add_enabled(
                                    ready,
                                    egui::Button::new(
                                        RichText::new(rd_workbench::lang::t("登录", "Sign in"))
                                            .color(Color32::WHITE)
                                            .strong(),
                                    )
                                    .fill(widgets::ACCENT)
                                    .min_size(egui::vec2(84.0, 32.0)),
                                )
                                .clicked()
                            {
                                verify = true;
                            }
                            if widgets::secondary_button(ui, rd_workbench::lang::t("关闭", "Close"))
                                .clicked()
                            {
                                close = true;
                            }
                        });
                    }
                    Login::LoggedIn { contact } => {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(rd_workbench::tf!(
                                    "已登录 · {contact}",
                                    "Signed in · {contact}"
                                ))
                                .small()
                                .color(panes::weak_color()),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .link(
                                            RichText::new(rd_workbench::lang::t(
                                                "退出登录",
                                                "Sign out",
                                            ))
                                            .small(),
                                        )
                                        .clicked()
                                    {
                                        logout = true;
                                    }
                                },
                            );
                        });
                        if view.hosts.is_empty() && view.hosts_loaded && view.busy.is_none() {
                            widgets::dialog_hint(ui, rd_workbench::lang::t("账号下还没有别的宿主机。先在那台机器上装好宿主机程序，并用设备码加入这个账号。", "No other hosts on this account. Install the host on that machine and add it with its device code."));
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
                                                    rd_workbench::tf!(
                                                        "在线 · {}",
                                                        "Online · {}",
                                                        h.fingerprint
                                                    )
                                                } else {
                                                    rd_workbench::tf!(
                                                        "离线 · {}",
                                                        "Offline · {}",
                                                        h.fingerprint
                                                    )
                                                })
                                                .small()
                                                .color(panes::weak_color()),
                                            );
                                        });
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let b = egui::Button::new(
                                                    RichText::new(rd_workbench::lang::t(
                                                        "连接", "Connect",
                                                    ))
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
                                                    .add_enabled(h.online && view.busy.is_none(), b)
                                                    .on_disabled_hover_text(rd_workbench::lang::t(
                                                        "这台宿主机当前不在线",
                                                        "This host is offline",
                                                    ))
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
                            if widgets::secondary_button(ui, rd_workbench::lang::t("关闭", "Close"))
                                .clicked()
                            {
                                close = true;
                            }
                            let tip = if connected {
                                rd_workbench::lang::t("刷新列表会占用与 server 的连接，当前远程连接会断开，点连接后重新建立", "Refreshing uses the server connection: the current remote connection drops until you press Connect")
                            } else {
                                rd_workbench::lang::t(
                                    "重新获取账号下的宿主机列表",
                                    "Reload the account's host list",
                                )
                            };
                            if ui
                                .add_enabled(
                                    view.busy.is_none(),
                                    egui::Button::new(rd_workbench::lang::t("⟳ 刷新", "⟳ Refresh"))
                                        .min_size(egui::vec2(84.0, 32.0)),
                                )
                                .on_hover_text(tip)
                                .clicked()
                            {
                                refresh = true;
                            }
                        });
                    }
                }
            },
        );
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
                self.notices.push((
                    rd_workbench::lang::t(
                        "已断开当前远程连接，点「连接」重新建立",
                        "The remote connection was closed; press Connect to reopen it",
                    )
                    .into(),
                    false,
                ));
            }
        }
        if logout && self.has_unsaved() {
            // 注销会清空全部远程标签：有未保存的 Markdown 时拒绝，先保存或放弃
            self.notices.push((
                rd_workbench::lang::t(
                    "有远程 Markdown 未保存：先保存或放弃再退出登录",
                    "A remote Markdown file is unsaved: save or discard it before signing out",
                )
                .into(),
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
    /// 当前远程标签连上了、并且指着一个项目：三栏可以照常画。
    pub fn is_ready(&self) -> bool {
        matches!(self.host.as_ref().map(|h| &h.status), Some(Status::Ready))
            && self
                .active
                .and_then(|i| self.tabs.get(i))
                .is_some_and(|t| t.st.project.is_some())
    }

    /// 每帧在画之前调用：收发数据、推进工作台。
    pub fn update(&mut self, ctx: &egui::Context) {
        self.sync_tabs();
        let Some(i) = self.active else { return };
        ctx.request_repaint_after(Duration::from_secs(1));
        if !matches!(self.host.as_ref().map(|h| &h.status), Some(Status::Ready)) {
            return;
        }
        let id = self.tabs[i].entry.id.clone();
        let (tabs, host, hs) = (
            &mut self.tabs,
            self.host.as_mut().unwrap(),
            self.hosts.entry(id).or_default(),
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
        let st = &mut tabs[i].st;
        if !host.tools.contains(&st.tool) {
            st.tool = host
                .tools
                .iter()
                .find(|t| rd_workbench::AI_TOOLS.contains(&t.as_str()))
                .or(host.tools.first())
                .cloned()
                .unwrap_or_default();
        }
        // 显示终端时及时发现其他端的加入、退出和键盘引起的行列变化。
        let interval = if SLOTS.iter().any(|s| host.term(*s).is_some()) {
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
        }
        let connection = self.connection;
        for (j, t) in tabs.iter_mut().enumerate() {
            if t.entry.id != host.entry.id || t.st.project.is_none() {
                continue;
            }
            if t.connection != connection {
                t.connection = connection;
                t.wb.remote_connected();
            }
            // 不在前台的标签只收它自己的应答，不主动轮询
            if j == i {
                t.wb.tick();
            }
            remote::sync(&mut t.wb, host);
            self.notices.extend(t.wb.take_notices());
        }
        // 项目根要等对端的元数据回来才知道，所以放在上面同步之后
        let roots: Vec<(String, String)> = tabs
            .iter()
            .filter(|t| t.entry.id == host.entry.id)
            .filter_map(|t| Some((t.st.project.clone()?, t.wb.root_display()?)))
            .collect();
        let open: Vec<String> = host.projects.iter().map(|p| p.id.clone()).collect();
        let hs = self.hosts.entry(host.entry.id.clone()).or_default();
        hs.adopt(&host.sessions, &roots, &open, tabs[i].st.project.as_deref());
        hs.end_closed_sessions(host);
        host.drop_events();
        if let Some(p) = goto {
            self.show_project(&p);
            ctx.request_repaint();
        }
    }

    /// 还不能显示三栏时（连接中、断开、这台宿主机没有项目）占住中间区域，返回 `true`。
    pub fn blocking_page(&mut self, ui: &mut egui::Ui) -> bool {
        let Some(i) = self.active else { return false };
        if self.is_ready() {
            return false;
        }
        let mut leave = false;
        let mut reconnect = false;
        let mut sign_in = false;
        let mut open = false;
        let signed_out = self
            .remote
            .as_ref()
            .is_some_and(|r| r.view().login == Login::LoggedOut);
        let status = self.host.as_ref().map(|h| h.status.clone());
        let empty = self
            .host
            .as_ref()
            .is_some_and(|h| h.projects_loaded && h.projects.is_empty());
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
                            ui.label(rd_workbench::tf!("正在连接 {name}…", "Connecting to {name}…"));
                        }
                        Some(Status::Closed(reason)) => {
                            ui.label(RichText::new(rd_workbench::tf!("与 {name} 的连接已断开", "Disconnected from {name}")).strong());
                            if !reason.is_empty() {
                                ui.label(RichText::new(reason).small().color(red()));
                            }
                            ui.label(
                                RichText::new(rd_workbench::lang::t("宿主机上的会话还在运行，重新连接后可以接着用。", "Sessions keep running on the host; reconnect to continue."))
                                    .small()
                                    .color(panes::weak_color()),
                            );
                        }
                        Some(Status::Ready) if empty => {
                            widgets::spark(ui);
                            ui.add_space(8.0);
                            ui.label(RichText::new(rd_workbench::lang::t("还没有项目", "No projects yet")).size(16.0).strong());
                            ui.label(
                                RichText::new(
                                    rd_workbench::lang::t("在这台宿主机上选一个目录，或者新建一个文件夹作为项目。", "Pick a folder on this host, or create one, to use as a project."),
                                )
                                .small()
                                .color(panes::weak_color()),
                            );
                            ui.add_space(10.0);
                            open = widgets::primary_button(ui, rd_workbench::lang::t("打开目录…", "Open folder…")).clicked();
                        }
                        Some(Status::Ready) => {
                            ui.spinner();
                            ui.label(rd_workbench::lang::t("正在读取项目…", "Loading projects…"));
                        }
                        None => {
                            ui.label(rd_workbench::tf!("尚未连接 {name}", "Not connected to {name}"));
                        }
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.add_space((ui.available_width() / 2.0 - 90.0).max(0.0));
                        if matches!(status, None | Some(Status::Closed(_))) {
                            // 没登录时重连必然被拒，换成去登录
                            if signed_out {
                                sign_in = ui.button(rd_workbench::lang::t("重新登录", "Sign in")).clicked();
                            } else {
                                reconnect = ui.button(rd_workbench::lang::t("重新连接", "Reconnect")).clicked();
                            }
                        }
                        if ui.button(rd_workbench::lang::t("返回本机", "Back to this computer")).clicked() {
                            leave = true;
                        }
                    });
                });
            });
        if open {
            let id = self.tabs[i].entry.id.clone();
            if let Some(host) = self.host.as_mut() {
                let hs = self.hosts.entry(id).or_default();
                open_picker(host, &mut self.tabs[i].st, hs);
            }
        }
        if reconnect {
            self.connect_active();
        }
        if sign_in {
            self.open_picker();
        }
        if leave {
            self.deactivate();
        }
        true
    }

    /// 侧栏顶部：宿主机名、项目下拉、打开与关闭项目。下面接和本机一样的资源管理器。
    pub fn explorer_header(&mut self, ui: &mut egui::Ui) {
        let (Some(i), Some(host)) = (self.active, self.host.as_mut()) else {
            return;
        };
        let tab = &mut self.tabs[i];
        let name = tab.entry.name.clone();
        let hs = self.hosts.entry(tab.entry.id.clone()).or_default();
        let mut leave = false;
        let mut goto = None;
        side_header(
            ui,
            host,
            tab,
            hs,
            &mut self.notices,
            &name,
            &mut leave,
            &mut goto,
        );
        if leave {
            self.deactivate();
        } else if let Some(p) = goto {
            self.show_project(&p);
            ui.ctx().request_repaint();
        }
    }

    /// 右栏 AI 会话。宽度跟着对端终端走，所以远程用自己的面板。
    pub fn right_panel(&mut self, ui: &mut egui::Ui, focused: bool) -> bool {
        let width = ui.available_width();
        let right_max = (width * 0.48).clamp(360.0, 600.0);
        let font = egui::FontId::monospace(14.0);
        let (cw, _) = terminal::cell_metrics(ui, &font);
        let padding = 17.0; // 左右各 8 点内边距，加上 1 点分隔线
        let max_cols = ((right_max - padding) / cw).floor() as u16;
        let mut right_min = 300.0;
        let (Some(i), Some(host)) = (self.active, self.host.as_mut()) else {
            return false;
        };
        let tab = &mut self.tabs[i];
        let hs = self.hosts.entry(tab.entry.id.clone()).or_default();
        // 仅在首次显示快照时展开右栏，下一帧恢复可拖动的最小宽度。
        if let Some(t) = host.term(TermSlot::Ai).filter(|t| t.last_fit().is_none()) {
            right_min = (f32::from(t.size().1) * cw + padding)
                .ceil()
                .clamp(300.0, right_max);
            tab.st.refit_at = Some(Instant::now() + Duration::from_millis(350));
        }
        egui::Panel::right("remote_ai")
            .resizable(true)
            .default_size(360.0_f32.min(right_max))
            .size_range(right_min..=right_max)
            .show(ui, |ui| {
                ai_pane(ui, host, &mut tab.st, hs, font, max_cols, focused)
            })
            .inner
    }

    /// 终端里点中的路径（取走即清）。
    pub fn take_path_hit(&mut self) -> Option<(u64, TermSlot, terminal::PathHit)> {
        self.tabs.get_mut(self.active?)?.st.path_hit.take()
    }

    /// 会话的启动目录（宿主机上的绝对路径）。
    pub fn session_cwd(&self, id: u64) -> String {
        self.host
            .as_ref()
            .and_then(|h| h.sessions.iter().find(|s| s.id == id))
            .map(|s| s.cwd.clone())
            .unwrap_or_default()
    }

    /// 在当前项目里新建一个 Shell 会话。
    pub fn new_shell(&mut self) {
        let (Some(i), Some(host)) = (self.active, self.host.as_mut()) else {
            return;
        };
        let tab = &mut self.tabs[i];
        let Some(tool) = host.tools.iter().find(|t| is_shell_tool(t)).cloned() else {
            self.notices.push((
                rd_workbench::lang::t(
                    "宿主机没有配置 Shell 工具",
                    "The host has no shell tool configured",
                )
                .into(),
                true,
            ));
            return;
        };
        let pid = tab.st.project.clone();
        if !host.is_switching() {
            self.hosts
                .entry(tab.entry.id.clone())
                .or_default()
                .pending_new_shell = pid.clone();
        }
        let (rows, cols) = tab.st.last_grid;
        let (rows, cols) = if rows == 0 { (12, 100) } else { (rows, cols) };
        host.new_session(&tool, pid.as_deref(), rows, cols);
    }

    /// 底部 Shell 栏：和本机项目同一条标题行，会话在对端。
    pub fn shell_pane(
        &mut self,
        ui: &mut egui::Ui,
        focused: bool,
        maximized: bool,
    ) -> ShellOutcome {
        let mut out = ShellOutcome::default();
        let (Some(i), Some(host)) = (self.active, self.host.as_mut()) else {
            return out;
        };
        let tab = &mut self.tabs[i];
        let hs = self.hosts.entry(tab.entry.id.clone()).or_default();
        if let Some(p) = hs.pending_new_shell.clone() {
            if let Some(id) = host.attached_id(TermSlot::Shell) {
                hs.session_projects.insert(id, p.clone());
                hs.last_shell.insert(p.clone(), id);
                hs.followed_shell_project = Some(p);
                hs.pending_new_shell = None;
            } else if !host.is_switching() {
                // 新建失败：不清掉会让后面的跟随一直等它
                hs.pending_new_shell = None;
            }
        }
        let pid = tab.st.project.clone();
        // 切换项目后底部终端跟着换；AI 栏的切换还在途时等下一帧（两个切换不能同时在途）
        if host.sessions_loaded
            && !host.is_switching()
            && hs.pending_new_shell.is_none()
            && hs.followed_shell_project != pid
        {
            let project_of = |id| hs.session_projects.get(&id).map(String::as_str);
            let current = host
                .attached_id(TermSlot::Shell)
                .map(|id| (id, project_of(id)));
            let shells: Vec<_> = host
                .sessions
                .iter()
                .filter(|s| is_shell_tool(&s.name))
                .map(|s| (s.id, project_of(s.id)))
                .collect();
            let remembered = pid.as_ref().and_then(|p| hs.last_shell.get(p).copied());
            match ai_panel::ai_follow(current, &shells, pid.as_deref(), remembered) {
                ai_panel::AiFollow::Keep => {}
                ai_panel::AiFollow::Attach(id) => {
                    let (rows, cols) = tab.st.last_grid;
                    let (rows, cols) = if rows == 0 { (12, 100) } else { (rows, cols) };
                    host.attach(id, rows, cols);
                }
                ai_panel::AiFollow::Detach => host.clear_term(TermSlot::Shell),
            }
            hs.followed_shell_project = pid.clone();
        }
        let open_projects: HashSet<&str> = host.projects.iter().map(|p| p.id.as_str()).collect();
        let tabs: Vec<shell_panel::ShellTab> = host
            .sessions
            .iter()
            .filter(|s| is_shell_tool(&s.name))
            .filter(|s| s.running || !hs.dismissed_sessions.contains(&s.id))
            .filter(|s| {
                hs.session_projects.get(&s.id).is_none_or(|p| {
                    pid.as_ref().is_none_or(|now| now == p) || !open_projects.contains(p.as_str())
                })
            })
            .map(|s| {
                let dot = if s.running { "●" } else { "○" };
                let name = format!("{}#{}", s.name, rd_core::proto::short_session_id(s.id));
                let project = hs
                    .session_projects
                    .get(&s.id)
                    .filter(|p| Some(*p) != pid.as_ref())
                    .and_then(|p| host.projects.iter().find(|x| &x.id == p))
                    .map(|p| format!(" [{}]", p.name))
                    .unwrap_or_default();
                let mine = u32::from(host.attached_id(TermSlot::Shell) == Some(s.id));
                shell_panel::ShellTab {
                    id: s.id,
                    label: format!("{dot} {name}{project}"),
                    name,
                    custom: String::new(),
                    other: s.attached.saturating_sub(mine) as usize,
                    running: s.running,
                }
            })
            .collect();
        let ev = shell_panel::header(
            ui,
            &shell_panel::ShellHeader {
                tabs: &tabs,
                active: host.attached_id(TermSlot::Shell),
                focused,
                maximized,
                can_create: host.tools.iter().any(|t| is_shell_tool(t)),
                can_rename: false,
                cjk: rd_workbench::lang::zh(),
            },
        );
        out.focus = ev.focus;
        out.hide = ev.hide;
        out.toggle_max = ev.toggle_max;
        let font = egui::FontId::monospace(14.0);
        let grid = terminal::available_grid(ui, &font).unwrap_or((12, 100));
        if let Some(id) = ev.pick {
            if let Some(p) = pid.as_ref() {
                hs.last_shell.insert(p.clone(), id);
            }
            host.attach(id, grid.0, grid.1);
            out.focus = true;
        }
        if ev.detach {
            host.clear_term(TermSlot::Shell);
        }
        if ev.fit {
            if let Some(t) = host.term_mut(TermSlot::Shell) {
                t.force_fit();
            }
        }
        if let Some((id, ..)) = ev.kill {
            if host.sessions.iter().any(|s| s.id == id && s.running) {
                tab.st.shell_kill = Some(id);
            } else {
                hs.dismissed_sessions.insert(id);
                if host.attached_id(TermSlot::Shell) == Some(id) {
                    host.clear_term(TermSlot::Shell);
                }
            }
        }
        if let Some(id) = tab.st.shell_kill {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(rd_workbench::tf!(
                        "结束会话 #{}？正在运行的程序会被终止。",
                        "End session #{}? Running programs will be terminated.",
                        rd_core::proto::short_session_id(id)
                    ))
                    .small()
                    .color(red()),
                );
                if ui
                    .small_button(rd_workbench::lang::t("结束", "End"))
                    .clicked()
                {
                    host.kill_session(id);
                    tab.st.shell_kill = None;
                }
                if ui
                    .small_button(rd_workbench::lang::t("取消", "Cancel"))
                    .clicked()
                {
                    tab.st.shell_kill = None;
                }
            });
        }
        let mut create = ev.create;
        match host.term_mut(TermSlot::Shell) {
            Some(t) => {
                let sid = t.session_id();
                let shown = terminal::show(t, ui, &font, focused);
                out.focus |= shown.clicked;
                if let Some(hit) = shown.open_path {
                    tab.st.path_hit = Some((sid, TermSlot::Shell, hit));
                }
            }
            None => create |= shell_panel::empty_state(ui, true),
        }
        if create {
            tab.st.last_grid = grid;
            out.focus = true;
            self.new_shell();
        }
        out
    }

    /// 窄窗口里 AI 会话单独占满中间。
    pub fn ai_contents(&mut self, ui: &mut egui::Ui, focused: bool) -> bool {
        let (Some(i), Some(host)) = (self.active, self.host.as_mut()) else {
            return false;
        };
        let tab = &mut self.tabs[i];
        let hs = self.hosts.entry(tab.entry.id.clone()).or_default();
        let font = egui::FontId::monospace(14.0);
        let (cw, _) = terminal::cell_metrics(ui, &font);
        let max_cols = (ui.available_width() / cw).floor() as u16;
        ai_pane(ui, host, &mut tab.st, hs, font, max_cols, focused)
    }

    /// 目录选择与接管确认。
    pub fn overlays(&mut self, ctx: &egui::Context) {
        let (Some(i), Some(host)) = (self.active, self.host.as_mut()) else {
            return;
        };
        if host.status != Status::Ready {
            return;
        }
        let tab = &mut self.tabs[i];
        let name = tab.entry.name.clone();
        let hs = self.hosts.entry(tab.entry.id.clone()).or_default();
        let st = &mut tab.st;
        let mut goto = None;
        picker_dialog(ctx, host, st, hs, &name, &mut self.notices, &mut goto);
        // 接管确认
        if let Some(info) = st.takeover.clone() {
            let mut decision = None;
            takeover_dialog(ctx, &info, &mut decision);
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
        if let Some(p) = goto {
            self.show_project(&p);
            ctx.request_repaint();
        }
    }
}

// ───────────── 左栏 ─────────────

fn running_sessions_in(host: &RemoteHost, hs: &HostState, project: &str) -> Vec<u64> {
    host.sessions
        .iter()
        .filter(|s| s.running && hs.session_projects.get(&s.id).is_some_and(|p| p == project))
        .map(|s| s.id)
        .collect()
}

/// 只发请求：宿主机可能拒绝（本机有未保存的修改），等它的项目列表不再含这个项目时再收起标签。
fn send_close(
    host: &mut RemoteHost,
    hs: &mut HostState,
    notices: &mut Vec<(String, bool)>,
    project: &str,
    end_sessions: bool,
) {
    hs.pending_end = end_sessions.then(|| {
        let ids = running_sessions_in(host, hs, project);
        (project.to_string(), ids, Instant::now())
    });
    host.close_project(project);
    notices.push((
        rd_workbench::lang::t(
            "已请求关闭项目；宿主机确认后会收起（目录和文件都还在）",
            "Close requested; it disappears once the host confirms (files are kept)",
        )
        .into(),
        false,
    ));
}

#[allow(clippy::too_many_arguments)]
fn side_header(
    ui: &mut egui::Ui,
    host: &mut RemoteHost,
    tab: &mut RemoteTab,
    hs: &mut HostState,
    notices: &mut Vec<(String, bool)>,
    name: &str,
    leave: &mut bool,
    goto: &mut Option<String>,
) {
    let st = &mut tab.st;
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
                .on_hover_text(rd_workbench::lang::t(
                    "断开并返回本机",
                    "Disconnect and go back",
                ))
                .clicked()
            {
                *leave = true;
            }
            if ui
                .small_button("⟳")
                .on_hover_text(rd_workbench::lang::t(
                    "刷新项目、文件与会话",
                    "Refresh projects, files and sessions",
                ))
                .clicked()
            {
                host.refresh_all();
                tab.wb.rescan();
            }
        },
    );
    ui.separator();

    let current = st.project.clone();
    let title = host
        .projects
        .iter()
        .find(|p| Some(&p.id) == current.as_ref())
        .map(|p| p.name.clone())
        .unwrap_or_else(|| rd_workbench::lang::t("选择项目", "Choose a project").into());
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
                if ui
                    .button(rd_workbench::lang::t(
                        "＋ 打开其他目录…",
                        "＋ Open another folder…",
                    ))
                    .clicked()
                {
                    open_picker(host, st, hs);
                    ui.close();
                }
            });
        if ui
            .button("＋")
            .on_hover_text(rd_workbench::lang::t(
                "打开目录 / 新建项目",
                "Open folder / new project",
            ))
            .clicked()
        {
            open_picker(host, st, hs);
        }
        ui.menu_button("⋯", |ui| {
            if let Some(id) = &current {
                if ui
                    .button(rd_workbench::lang::t("关闭此项目", "Close this project"))
                    .on_hover_text(rd_workbench::lang::t(
                        "只是不再列出，目录和文件都保留",
                        "Only removes it from the list; folder and files are kept",
                    ))
                    .clicked()
                {
                    close_project = Some(id.clone());
                    ui.close();
                }
            }
        });
    });
    if tab.wb.has_unsaved() && close_project.is_some() {
        notices.push((
            rd_workbench::lang::t(
                "当前文件有未保存的修改：先保存或放弃，再关闭项目",
                "The file has unsaved edits: save or discard them before closing the project",
            )
            .into(),
            true,
        ));
        close_project = None;
    }
    if let Some(id) = close_project {
        if running_sessions_in(host, hs, &id).is_empty() {
            send_close(host, hs, notices, &id, false);
        } else {
            st.close_confirm = Some(id);
        }
    }
    if let Some(id) = st.close_confirm.clone() {
        let count = running_sessions_in(host, hs, &id).len();
        let mut choice = None;
        widgets::dialog(
            ui.ctx(),
            "remote_close_project",
            rd_workbench::lang::t("关闭项目？", "Close project?"),
            420.0,
            |ui| {
                ui.label(rd_workbench::tf!(
                    "这个项目还有 {count} 个运行中的终端会话。只关闭项目时它们继续运行，重新打开项目即可看到。\n远程宿主机上结束的对话不会提示接回。",
                    "This project has {count} running terminal session(s). If you only close the project they keep running and show up when you reopen it.\nConversations ended on a remote host are not offered for resume."
                ));
                widgets::dialog_actions(ui, |ui| {
                    let t = rd_workbench::lang::t;
                    if widgets::primary_button(ui, t("只关闭项目", "Close project only")).clicked()
                    {
                        choice = Some(Some(false));
                    }
                    if widgets::danger_button(ui, t("结束会话并关闭", "End sessions & close"))
                        .clicked()
                    {
                        choice = Some(Some(true));
                    }
                    if widgets::secondary_button(ui, t("取消", "Cancel")).clicked() {
                        choice = Some(None);
                    }
                });
            },
        );
        if widgets::escape_pressed(ui.ctx()) {
            choice = Some(None);
        }
        if let Some(choice) = choice {
            st.close_confirm = None;
            if let Some(end) = choice {
                send_close(host, hs, notices, &id, end);
            }
        }
    }
    ui.separator();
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
            rd_workbench::lang::t(
                "宿主机没有回应这次打开 / 新建，已取消等待，可以重试",
                "The host did not answer the open / create request; you can retry",
            )
            .into(),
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
    widgets::dialog(
        ctx,
        "remote_picker",
        rd_workbench::lang::t("打开远程目录", "Open remote folder"),
        540.0,
        |ui| {
            widgets::dialog_hint(ui, rd_workbench::tf!("在「{host_name}」上选一个目录作为项目。找不到合适的目录，可以在当前位置新建文件夹。", "Pick a folder on “{host_name}” as a project, or create a new folder here."));
            // 路径栏：上一级、主目录、可编辑的路径
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let parent = listing.as_ref().and_then(|l| l.parent.clone());
                if ui
                    .add_enabled(
                        parent.is_some(),
                        egui::Button::new("↑").min_size(egui::vec2(32.0, 30.0)),
                    )
                    .on_hover_text(rd_workbench::lang::t("上一级", "Up"))
                    .clicked()
                {
                    go = parent;
                }
                if ui
                    .add_enabled(
                        listing.is_some(),
                        egui::Button::new("⌂").min_size(egui::vec2(32.0, 30.0)),
                    )
                    .on_hover_text(rd_workbench::lang::t("主目录", "Home"))
                    .clicked()
                {
                    go = listing.as_ref().map(|l| l.home.clone());
                }
                let r = ui.add(
                    egui::TextEdit::singleline(&mut pk.input)
                        .desired_width(f32::INFINITY)
                        .margin(egui::Margin::symmetric(8, 6))
                        .hint_text(rd_workbench::lang::t("/绝对/路径", "/absolute/path")),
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
                                            RichText::new(rd_workbench::lang::t("这里没有子目录", "No subfolders here"))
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
                                            rd_workbench::lang::t("目录太多，只列出了前面一部分；可以直接在路径栏输入", "Too many folders, only some are listed; type a path instead"),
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
                if ui
                    .checkbox(
                        &mut pk.hidden,
                        rd_workbench::lang::t("显示隐藏目录", "Show hidden folders"),
                    )
                    .changed()
                {
                    rebrowse = true;
                }
            });
            // 新建文件夹
            ui.horizontal(|ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut pk.new_name)
                        .hint_text(rd_workbench::lang::t("新文件夹名称", "New folder name"))
                        .desired_width((ui.available_width() - 116.0).max(80.0))
                        .margin(egui::Margin::symmetric(8, 6)),
                );
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui
                    .add_enabled(
                        listing.is_some() && !pk.new_name.trim().is_empty(),
                        egui::Button::new(rd_workbench::lang::t("＋ 新建文件夹", "＋ New folder"))
                            .min_size(egui::vec2(108.0, 30.0)),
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
                            RichText::new(rd_workbench::lang::t("git 仓库", "git repo"))
                                .small()
                                .color(panes::tone_color(Tone::Added)),
                        );
                    }
                });
                if !l.is_git {
                    ui.checkbox(
                        &mut pk.init_git,
                        rd_workbench::lang::t(
                            "同时初始化 git 仓库（git init）",
                            "Also initialize a git repository (git init)",
                        ),
                    );
                }
            }
            widgets::dialog_actions(ui, |ui| {
                let ok = listing.is_some() && !pk.opening && !pk.busy_switching();
                let label = if pk.opening {
                    rd_workbench::lang::t("正在打开…", "Opening…")
                } else {
                    rd_workbench::lang::t("打开此目录", "Open this folder")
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
                if widgets::secondary_button(ui, rd_workbench::lang::t("取消", "Cancel")).clicked()
                {
                    close = true;
                }
            });
        },
    );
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

// ───────────── 右栏：AI 会话 ─────────────

fn ai_pane(
    ui: &mut egui::Ui,
    host: &mut RemoteHost,
    st: &mut TabState,
    hs: &mut HostState,
    font: egui::FontId,
    max_cols: u16,
    focused: bool,
) -> bool {
    // 用户点了终端或在这里开 / 切了会话：应用焦点交给 AI 栏，快捷键让给 CLI（和本机一致）
    let mut wants_focus = false;
    let pid = st.project.clone();
    let proj_name = pid
        .as_ref()
        .and_then(|id| host.projects.iter().find(|p| &p.id == id))
        .map(|p| p.name.clone());
    let active = host.attached_id(TermSlot::Ai);
    let active_exited = host.term(TermSlot::Ai).is_some_and(|t| t.exited.is_some());
    // Shell 在底部面板里，AI 栏只列 AI 工具（宿主机一个都没有时才退回全部）
    let mut tools: Vec<String> = host
        .tools
        .iter()
        .filter(|t| !is_shell_tool(t))
        .cloned()
        .collect();
    if tools.is_empty() {
        tools = host.tools.clone();
    }
    // 顶行的外观（会话标签、新建、工具选择）在 ai_panel，和本机界面共用；这里只提供数据并执行事件
    let tabs: Vec<ai_panel::AiTab> = host
        .sessions
        .iter()
        .filter(|s| !is_shell_tool(&s.name))
        .filter(|s| s.running || !hs.dismissed_sessions.contains(&s.id))
        .map(|s| {
            let running = s.running && !(active == Some(s.id) && active_exited);
            ai_panel::AiTab {
                attention: host.waiting.contains(&s.id),
                id: s.id,
                title: if s.attached > 0 {
                    format!("{} +{}", s.name, s.attached)
                } else {
                    s.name.clone()
                },
                tooltip: if running {
                    s.name.clone()
                } else {
                    rd_workbench::tf!("{}（已结束）", "{} (ended)", s.name)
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
    let new_tip = rd_workbench::tf!(
        "在{}新建会话",
        "New session in {}",
        proj_name.as_deref().map_or(
            rd_workbench::lang::t("宿主机默认目录", " the host's default folder"),
            |_| rd_workbench::lang::t("当前项目", " the current project")
        )
    );
    let header = ai_panel::AiHeader {
        tabs: &tabs,
        active,
        tools: &tools,
        new_tip: &new_tip,
        id_salt: "remote_ai",
        cjk: rd_workbench::lang::zh(),
        local_actions: false,
    };
    let ev = ai_panel::header(ui, &header, &mut st.tool, |ui| {
        if externals.is_empty() {
            return;
        }
        ui.menu_button(
            RichText::new(rd_workbench::tf!(
                "接管 {}",
                "Take over {}",
                externals.len()
            ))
            .small(),
            |ui| {
                for e in &externals {
                    let (status, color) = match e.status {
                        ExternalStatus::Idle => (rd_workbench::lang::t("空闲", "idle"), green()),
                        ExternalStatus::Busy => {
                            (rd_workbench::lang::t("忙", "busy"), panes::warn_color())
                        }
                        ExternalStatus::Unknown => (
                            rd_workbench::lang::t("状态未知", "status unknown"),
                            panes::weak_color(),
                        ),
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
                                if ui
                                    .small_button(rd_workbench::lang::t("接管…", "Take over…"))
                                    .clicked()
                                {
                                    st.takeover = Some(e.clone());
                                    ui.close();
                                }
                            }
                            Assess::Unavailable { no_mapping } => {
                                let why = if no_mapping {
                                    rd_workbench::lang::t(
                                        "这个工具没有可靠的进程到会话映射",
                                        "This tool has no reliable process-to-session mapping",
                                    )
                                } else {
                                    rd_workbench::lang::t(
                                        "还没有保存的会话（刚打开，还没说过话）",
                                        "No saved conversation yet (just opened)",
                                    )
                                };
                                ui.label(
                                    RichText::new(rd_workbench::lang::t(
                                        "无法接管",
                                        "Cannot take over",
                                    ))
                                    .small()
                                    .color(panes::weak_color()),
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
    wants_focus |= ev.create || ev.pick.is_some() || ev.focus;
    if ev.create && !st.tool.is_empty() {
        create(host, st, hs);
    }
    if let Some(id) = ev.pick {
        if !host.is_switching() {
            if let Some(p) = pid.as_ref() {
                hs.pick(id, p);
            }
            hs.pending_new_project = None;
            hs.followed_project = pid.clone();
        }
        attach(host, id);
    }
    // 新建/接管的会话拿到 Attached 回执后，记下它属于哪个项目
    if let Some(proj) = hs.pending_new_project.clone() {
        if let Some(id) = host.attached_id(TermSlot::Ai) {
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
            ai_panel::AiFollow::Detach => host.clear_term(TermSlot::Ai),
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
                host.clear_term(TermSlot::Ai);
            }
        }
    }
    if let Some(id) = st.kill_confirm {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(rd_workbench::tf!(
                    "结束会话 #{}？正在运行的程序会被终止。",
                    "End session #{}? Running programs will be terminated.",
                    rd_core::proto::short_session_id(id)
                ))
                .small()
                .color(red()),
            );
            if ui
                .small_button(rd_workbench::lang::t("结束", "End"))
                .clicked()
            {
                host.kill_session(id);
                st.kill_confirm = None;
            }
            if ui
                .small_button(rd_workbench::lang::t("取消", "Cancel"))
                .clicked()
            {
                st.kill_confirm = None;
            }
        });
    }
    ui.separator();

    match host.term_mut(TermSlot::Ai) {
        Some(t) => {
            let sid = t.session_id();
            let out = terminal::show(t, ui, &font, focused);
            wants_focus |= out.clicked;
            st.path_hit = out.open_path.map(|hit| (sid, TermSlot::Ai, hit));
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
            let hint = has_sessions.then_some(rd_workbench::lang::t(
                "或点上方标签切到已有的会话",
                "or pick an existing session in the tabs above",
            ));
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
    wants_focus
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
        &rd_workbench::tf!("接管 {}", "Take over {}", info.tool),
        460.0,
        |ui| {
            widgets::dialog_hint(
                ui,
                format!("pid {} · {} · {}", info.pid, info.tty, info.cwd),
            );
            ui.label(rd_workbench::tf!("会结束那台宿主机上那个终端里的进程，并在它的后台用 `{cmd}` 继续同一个对话。只延续对话，不延续屏幕和进行中的工具调用。", "Ends the process in that terminal on the host and continues the same conversation there with `{cmd}`. Only the conversation carries over, not the screen or running tool calls."));
            for c in &caveats {
                ui.label(
                    RichText::new(format!("⚠ {}", caveat_text(*c, info)))
                        .color(panes::warn_color()),
                );
            }
            widgets::dialog_actions(ui, |ui| {
                let label = rd_workbench::lang::t(
                    "接管并结束原进程",
                    "Take over and end the original process",
                );
                let clicked = if caveats.is_empty() {
                    widgets::primary_button(ui, label)
                } else {
                    widgets::danger_button(ui, label)
                }
                .clicked();
                if clicked {
                    *decision = Some(true);
                }
                if widgets::secondary_button(ui, rd_workbench::lang::t("取消", "Cancel")).clicked()
                {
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
        let tab = ui.new_tab(
            HostEntry {
                id: vec![1],
                name: "h".into(),
                online: true,
                fingerprint: String::new(),
            },
            st,
        );
        ui.tabs.push(tab);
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

    fn session(id: u64, cwd: &str) -> SessionInfo {
        SessionInfo {
            id,
            name: "codebuddy".into(),
            rows: 24,
            cols: 80,
            running: true,
            exit_code: None,
            attached: 0,
            cwd: cwd.into(),
        }
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    /// 先前记错的归属（点过别的项目的标签、父目录项目先认领）要被工作目录纠正。
    #[test]
    fn the_working_directory_overrides_an_earlier_guess() {
        let open = ["temp".to_string(), "other".to_string()];
        let mut hs = HostState::default();
        hs.pick(1, "other");
        hs.followed_project = Some("temp".into());
        hs.adopt(
            &[session(1, "/w/temp/sub")],
            &pairs(&[("temp", "/w/temp"), ("other", "/w/other")]),
            &open,
            Some("temp"),
        );
        assert_eq!(hs.session_projects[&1], "temp");
        assert_eq!(
            hs.followed_project, None,
            "当前项目认领到了会话，要重新跟随"
        );
        // 认定之后，在别的项目里点它只是查看
        hs.pick(1, "other");
        assert_eq!(hs.session_projects[&1], "temp");
    }

    /// 目录认不出归属的会话，在哪个项目里点就关联到哪个项目。
    #[test]
    fn picking_an_unmatched_session_moves_it_to_the_current_project() {
        let mut hs = HostState::default();
        hs.adopt(
            &[session(1, "")],
            &pairs(&[("temp", "/w/temp")]),
            &["temp".to_string()],
            Some("temp"),
        );
        hs.pick(1, "other");
        hs.pick(1, "temp");
        assert_eq!(hs.session_projects[&1], "temp");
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
                let c = u.ctx().clone();
                ui.update(&c);
                if !ui.blocking_page(u) {
                    ui.right_panel(u, true);
                }
                ui.overlays(&c);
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
