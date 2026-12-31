//! 右栏的会话管理：选工具、在当前项目里新建会话、切换、关闭。
//! 会话在宿主机的 `SessionManager` 里，手机端的会话列表里同样看得到、也能挂接同一个会话。

use crate::{order_tools, term::TermCore, Notify};
use rd_core::proto::{ExternalInfo, ExternalStatus};
use rd_host::projects::Project;
use rd_host::{
    handler,
    session::{Session, SessionInfo},
    HostState,
};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        mpsc::{channel, Receiver},
        Arc,
    },
    time::{Duration, Instant},
};

/// 桌面端双终端槽位：右侧 AI 栏与中栏底部 Shell 栏各自独立。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TermSlot {
    Ai,
    Shell,
}

impl TermSlot {
    fn index(self) -> usize {
        match self {
            Self::Ai => 0,
            Self::Shell => 1,
        }
    }
}

/// 会话展示元数据：启动时所属项目与用户自定义名称。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionMeta {
    /// 会话所属项目的稳定 ID（桌面端创建的会话才有）
    pub project_id: Option<String>,
    pub project: Option<String>,
    pub cwd: Option<PathBuf>,
    pub custom_name: Option<String>,
    pub is_shell: bool,
}

/// 工作目录落在哪个项目里：`roots` 是（项目 ID，根目录绝对路径），嵌套时取最深的那个。
/// 会话列表不带项目归属，别处启动的会话靠这个认领。
pub fn owner_by_cwd<'a>(
    cwd: &str,
    roots: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Option<&'a str> {
    // 对端可能是 Windows
    let norm = |p: &str| p.replace('\\', "/").trim_end_matches('/').to_string();
    let cwd = norm(cwd);
    roots
        .into_iter()
        .map(|(id, root)| (id, norm(root)))
        .filter(|(_, root)| !root.is_empty())
        .filter(|(_, root)| {
            cwd.strip_prefix(root.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
        .max_by_key(|(_, root)| root.len())
        .map(|(id, _)| id)
}

pub fn is_shell_tool(name: &str) -> bool {
    matches!(
        name,
        "shell" | "sh" | "bash" | "zsh" | "fish" | "powershell" | "pwsh" | "cmd"
    )
}

/// 多久重新找一次别的终端里的 AI 工具（要跑 `ps` 与 `lsof`，不能太勤）。
const EXTERNAL_POLL: Duration = Duration::from_secs(5);

/// 接管前要让用户知道的风险。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Caveat {
    /// 原进程正在工作，现在结束会丢掉进行中的内容
    Busy,
    /// 无法判断原进程是否空闲
    StatusUnknown,
    /// 会话是按目录和启动时间推测的，可能不是用户正在用的那个
    Inferred,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Assess {
    /// 不能接管：没有可靠的会话映射（agy），或者还没有保存的会话（刚打开的 codex）
    Unavailable { no_mapping: bool },
    /// 可以接管。`caveats` 为空才是安全的；非空时必须让用户明确确认，接管会带 `force`
    Takeable { caveats: Vec<Caveat> },
}

/// 评估一个外部进程能不能接管、有什么风险。与 `External::take_over` 的拒绝规则一致。
pub fn assess(info: &ExternalInfo) -> Assess {
    if info.session_id.is_none() {
        return Assess::Unavailable {
            no_mapping: info.tool == "agy",
        };
    }
    let mut caveats = vec![];
    match info.status {
        ExternalStatus::Idle => {}
        ExternalStatus::Busy => caveats.push(Caveat::Busy),
        ExternalStatus::Unknown => caveats.push(Caveat::StatusUnknown),
    }
    if !info.confirmed {
        caveats.push(Caveat::Inferred);
    }
    Assess::Takeable { caveats }
}

pub struct Terminals {
    notify: Notify,
    /// 新建 AI 会话用的工具
    pub tool: String,
    /// 新建底部 Shell 会话用的工具
    pub shell_tool: String,
    /// 最近一次失败的原因（工具不存在、会话数到上限等）
    pub error: Option<String>,
    active: Option<TermCore>,
    shell_active: Option<TermCore>,
    meta: HashMap<u64, SessionMeta>,
    externals: Vec<ExternalInfo>,
    ext_rx: Option<Receiver<Vec<ExternalInfo>>>,
    ext_at: Option<Instant>,
    take_rx: Option<Receiver<Result<Arc<Session>, String>>>,
    /// 发起接管时的活动会话：结果回来时用户已经切到别的会话，就不自动切过去
    take_started_on: Option<Option<u64>>,
    /// 发起接管时原进程的工作目录：接管成功后用来关联或自动打开对应项目
    take_cwd: Option<String>,
    /// 最近一次接管完成的结果 `(session_id, cwd, switched)`，供界面打开/关联项目页签
    taken_event: Option<(u64, String, bool)>,
    /// 正在接管的工具名（接管要等原进程退出，最多十几秒）
    pub taking: Option<String>,
    /// 关闭会话后台等它结束时报出的失败（信号发不出去、强杀后仍有成员…）；[`poll`](Self::poll) 收进 `error` 显示给用户。
    failures: Arc<std::sync::Mutex<Vec<String>>>,
    /// 新建 / 接管会话时先传给 PTY 的初始行列数（按槽位分开，AI 与底部 Shell 面板大小不同）；
    /// 界面每帧按当前面板更新，避免新会话先以 30×100 启动再重排。
    initial_size: [(u16, u16); 2],
    /// 每个项目里 AI 栏 / 底部终端最后挂接的会话（按槽位）：切走再切回项目时挂回它，而不是项目里最新的那个
    last: [HashMap<String, u64>; 2],
    /// 用户最后一次看着某个会话的时刻
    seen: HashMap<u64, Instant>,
}

impl Terminals {
    pub fn new(notify: Notify) -> Self {
        Self {
            notify,
            tool: String::new(),
            shell_tool: String::new(),
            error: None,
            active: None,
            shell_active: None,
            meta: HashMap::new(),
            externals: vec![],
            ext_rx: None,
            ext_at: None,
            take_rx: None,
            take_started_on: None,
            take_cwd: None,
            taken_event: None,
            taking: None,
            failures: Arc::default(),
            initial_size: [(30, 100); 2],
            last: Default::default(),
            seen: HashMap::new(),
        }
    }

    /// 可选工具：AI 工具在前，shell 在最后。
    pub fn tool_names(host: &HostState) -> Vec<String> {
        order_tools(host.tools.names())
    }

    /// 仅 AI 工具列表（非 shell 工具）。
    pub fn ai_tool_names(host: &HostState) -> Vec<String> {
        Self::tool_names(host)
            .into_iter()
            .filter(|n| !is_shell_tool(n))
            .collect()
    }

    /// 仅 Shell 工具列表。
    pub fn shell_tool_names(host: &HostState) -> Vec<String> {
        Self::tool_names(host)
            .into_iter()
            .filter(|n| is_shell_tool(n))
            .collect()
    }

    /// 没选过工具时默认第一个（有 AI 工具就是它）；同时确保 shell_tool 有合理默认值。
    pub fn ensure_tool(&mut self, host: &HostState) {
        let names = Self::tool_names(host);
        if !names.contains(&self.tool) {
            self.tool = names.first().cloned().unwrap_or_default();
        }
        let shells = Self::shell_tool_names(host);
        if !shells.contains(&self.shell_tool) {
            self.shell_tool = shells
                .first()
                .cloned()
                .or_else(|| names.last().cloned())
                .unwrap_or_default();
        }
    }

    pub fn sessions(host: &HostState) -> Vec<SessionInfo> {
        host.mgr.list()
    }

    /// 按槽位筛出会话：AI 槽显示非 shell 会话，Shell 槽显示 shell 会话。
    pub fn sessions_for(&self, host: &HostState, slot: TermSlot) -> Vec<SessionInfo> {
        host.mgr
            .list()
            .into_iter()
            .filter(|s| {
                let is_sh = self
                    .meta
                    .get(&s.id)
                    .map(|m| m.is_shell)
                    .unwrap_or_else(|| is_shell_tool(&s.name));
                match slot {
                    TermSlot::Ai => !is_sh,
                    TermSlot::Shell => is_sh,
                }
            })
            .collect()
    }

    /// 需要用户处理的 AI 会话。`watching` 是用户此刻正看着的会话，它记为已看过。
    pub fn attention(&mut self, host: &HostState, watching: Option<u64>) -> HashSet<u64> {
        if let Some(id) = watching {
            self.seen.insert(id, Instant::now());
        }
        self.sessions_for(host, TermSlot::Ai)
            .into_iter()
            .filter(|s| {
                let seen = self.seen.get(&s.id).copied();
                host.mgr.get(s.id).is_some_and(|x| x.needs_attention(seen))
            })
            .map(|s| s.id)
            .collect()
    }

    pub fn meta(&self, id: u64) -> Option<&SessionMeta> {
        self.meta.get(&id)
    }

    pub fn rename(&mut self, id: u64, name: String) {
        let trimmed = name.trim().to_string();
        let entry = self.meta.entry(id).or_default();
        entry.custom_name = (!trimmed.is_empty()).then_some(trimmed);
    }

    /// 展示名：优先自定义名称，其次 `工具#id`。
    pub fn display_name(&self, s: &SessionInfo) -> String {
        if let Some(custom) = self.meta.get(&s.id).and_then(|m| m.custom_name.as_deref()) {
            return custom.to_string();
        }
        format!("{}#{}", s.name, rd_core::proto::short_session_id(s.id))
    }

    /// 查询某会话当前挂接在哪个槽位（用于去重定位，避免双端争抢同一进程尺寸）。
    pub fn slot_of_active(&self, id: u64) -> Option<TermSlot> {
        if self.active.as_ref().is_some_and(|t| t.session_id() == id) {
            Some(TermSlot::Ai)
        } else if self
            .shell_active
            .as_ref()
            .is_some_and(|t| t.session_id() == id)
        {
            Some(TermSlot::Shell)
        } else {
            None
        }
    }

    /// 更新指定槽位新建/接管会话时使用的初始行列数（由界面按当前面板大小计算）。
    pub fn set_initial_size(&mut self, slot: TermSlot, rows: u16, cols: u16) {
        self.initial_size[slot.index()] = (rows.max(2), cols.max(2));
    }

    /// 在 `cwd`（当前项目目录）里用当前工具新建会话并切过去（兼容旧入口，落入 AI 槽）。
    pub fn create(&mut self, host: &Arc<HostState>, cwd: Option<PathBuf>) {
        self.create_in(TermSlot::Ai, host, cwd, None, None);
    }

    /// 在指定槽位新建会话并记录所属项目（显示名与稳定 ID）。返回新建成功的会话 ID。
    pub fn create_in(
        &mut self,
        slot: TermSlot,
        host: &Arc<HostState>,
        cwd: Option<PathBuf>,
        project: Option<String>,
        project_id: Option<String>,
    ) -> Option<u64> {
        let tool = match slot {
            TermSlot::Ai => self.tool.clone(),
            TermSlot::Shell => {
                if self.shell_tool.is_empty() {
                    self.ensure_tool(host);
                }
                self.shell_tool.clone()
            }
        };
        let proj_name = project.or_else(|| {
            cwd.as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
        });
        let (rows, cols) = self.initial_size[slot.index()];
        match handler::create_session(&host.mgr, &host.tools, &tool, cwd.clone(), rows, cols) {
            Ok(s) => {
                let id = s.id;
                self.meta.insert(
                    id,
                    SessionMeta {
                        project_id,
                        project: proj_name,
                        cwd,
                        custom_name: None,
                        is_shell: slot == TermSlot::Shell || is_shell_tool(&tool),
                    },
                );
                self.attach_in(slot, id, host);
                Some(id)
            }
            Err(e) => {
                self.error = Some(crate::lang::render(&e));
                None
            }
        }
    }

    pub fn attach(&mut self, id: u64, host: &HostState) {
        self.attach_in(TermSlot::Ai, id, host);
    }

    /// 挂接到指定槽位；若该会话已在另一槽位打开，直接返回已有槽位，不重复挂接。
    pub fn attach_in(&mut self, slot: TermSlot, id: u64, host: &HostState) -> TermSlot {
        if let Some(existing) = self.slot_of_active(id) {
            return existing;
        }
        self.error = None;
        let Some(s) = host.mgr.get(id) else {
            return slot;
        };
        match TermCore::attach(s, self.notify.clone()) {
            Ok(t) => {
                match slot {
                    TermSlot::Ai => self.active = Some(t),
                    TermSlot::Shell => self.shell_active = Some(t),
                }
                self.remember(slot, id);
            }
            Err(e) => self.error = Some(crate::lang::error(&e)),
        }
        slot
    }

    /// 记下“这个项目的这个面板最后看的是它”。来源不明（没有所属项目）的会话不记。
    fn remember(&mut self, slot: TermSlot, id: u64) {
        if let Some(pid) = self.meta.get(&id).and_then(|m| m.project_id.clone()) {
            self.last[slot.index()].insert(pid, id);
        }
    }

    /// 项目里 AI 栏最后挂接的会话（可能已经结束或被移除，调用方要和现有会话列表核对）。
    pub fn last_ai_in(&self, project_id: &str) -> Option<u64> {
        self.last_in(TermSlot::Ai, project_id)
    }

    pub fn last_in(&self, slot: TermSlot, project_id: &str) -> Option<u64> {
        self.last[slot.index()].get(project_id).copied()
    }

    /// 仅从界面分离会话，不结束宿主机进程。
    pub fn detach_in(&mut self, slot: TermSlot) {
        match slot {
            TermSlot::Ai => self.active = None,
            TermSlot::Shell => self.shell_active = None,
        }
    }

    /// 结束并移除会话：先发结束信号，**等它真的结束（含进程组清空）再移除管理记录**，
    /// 这期间记录留着（列表里看得到、宿主机退出时 shutdown 也管得到）。发信号失败返回原因，记录保留，用户可以再处理。
    pub fn close(&mut self, id: u64, host: &HostState) -> Option<String> {
        if self.active.as_ref().is_some_and(|t| t.session_id() == id) {
            self.active = None;
        }
        if self
            .shell_active
            .as_ref()
            .is_some_and(|t| t.session_id() == id)
        {
            self.shell_active = None;
        }
        // 名称等元数据不在这里清：记录真正移除后由 `sync` 清理；发信号失败时记录保留，名称也得还在。
        if let Some(s) = host.mgr.get(id) {
            if let Err(e) = s.kill() {
                return Some(crate::lang::error(&e));
            }
        }
        let (failures, notify) = (self.failures.clone(), self.notify.clone());
        host.mgr.remove_when_ended(id, move |why| {
            failures.lock().unwrap().push(why);
            notify(); // 界面静止时也要重绘，用户才看得到
        });
        None
    }

    /// 别的终端里正在运行的 AI 工具（不含宿主机自己会话里的）。
    pub fn externals(&self) -> &[ExternalInfo] {
        &self.externals
    }

    /// 直接设置外部进程列表，给界面测试用（真实运行时列表由 [`poll`](Self::poll) 刷新）。
    pub fn inject_externals(&mut self, list: Vec<ExternalInfo>) {
        self.externals = list;
        self.ext_at = Some(Instant::now());
    }

    /// 每帧调用：收后台结果；`visible` 为真（右栏正在显示）时才定期刷新外部进程列表。
    ///
    /// 返回这一次新收到的后台失败原因（关闭会话时没能结束）：`error` 只在没有活动终端时才画得出来，
    /// 界面要把返回值同时放进自己的消息栏，否则正在看别的会话的用户看不到。
    pub fn poll(&mut self, host: Option<&Arc<HostState>>, visible: bool) -> Option<String> {
        // 关闭会话时后台发现的失败：留着记录的同时让用户看到原因
        let failed: Vec<String> = std::mem::take(&mut *self.failures.lock().unwrap());
        let newly = (!failed.is_empty())
            .then(|| crate::lang::render(&failed.join(crate::lang::t("；", "; "))));
        if newly.is_some() {
            self.error = newly.clone();
        }
        let Some(host) = host else {
            self.externals.clear();
            self.ext_rx = None;
            self.take_rx = None;
            self.taking = None;
            return newly;
        };
        if let Some(rx) = &self.ext_rx {
            if let Ok(list) = rx.try_recv() {
                self.externals = list;
                self.ext_rx = None;
            }
        }
        if visible
            && self.ext_rx.is_none()
            && self.ext_at.is_none_or(|t| t.elapsed() >= EXTERNAL_POLL)
        {
            self.ext_at = Some(Instant::now());
            let (tx, rx) = channel();
            let (h, notify) = (host.clone(), self.notify.clone());
            std::thread::spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    let ttys = h.mgr.ttys();
                    let pids = h.mgr.own_pids();
                    let _ =
                        tx.send(rt.block_on(h.external.list_excluding_all(&h.tools, &ttys, &pids)));
                }
                notify();
            });
            self.ext_rx = Some(rx);
        }
        if let Some(rx) = &self.take_rx {
            if let Ok(res) = rx.try_recv() {
                self.take_rx = None;
                self.taking = None;
                self.ext_at = None; // 原进程没了，马上刷新列表
                let cwd = self.take_cwd.take().unwrap_or_default();
                let switched = self
                    .take_started_on
                    .is_none_or(|started_on| started_on == self.active_id());
                match res {
                    // 等待期间用户已经主动切到别的会话（或关掉了当前的）：不替他切回来，但仍上报以便关联项目
                    Ok(s) if !switched => {
                        if !cwd.is_empty() {
                            self.meta.entry(s.id).or_default().cwd = Some(PathBuf::from(&cwd));
                        }
                        self.taken_event = Some((s.id, cwd, false));
                        self.error = Some(crate::tf!(
                            "接管完成：新会话 #{} 已在列表里，没有自动切换（你已经切到别的会话）",
                            "Taken over: session #{} is in the list but was not switched to (you moved to another one)",
                            rd_core::proto::short_session_id(s.id)
                        ));
                    }
                    Ok(s) => {
                        if !cwd.is_empty() {
                            self.meta.entry(s.id).or_default().cwd = Some(PathBuf::from(&cwd));
                        }
                        self.taken_event = Some((s.id, cwd, true));
                        self.attach(s.id, host);
                    }
                    Err(e) => self.error = Some(crate::lang::render(&e)),
                }
                self.take_started_on = None;
            }
        }
        newly
    }

    /// 取出最近一次接管完成的会话 `(session_id, cwd, should_switch_project)`。
    pub fn take_taken(&mut self) -> Option<(u64, String, bool)> {
        self.taken_event.take()
    }

    /// 不是本界面启动的会话（手机、其他电脑、`rd-host run`）没有项目归属：按工作目录认领。
    pub fn adopt(&mut self, host: &HostState, projects: &[Project]) {
        let roots: Vec<(&str, String)> = projects
            .iter()
            .flat_map(|p| {
                p.roots.all().iter().map(|r| {
                    let dir = rd_host::simplified_path(r.dir.clone());
                    (p.id.as_str(), dir.display().to_string())
                })
            })
            .collect();
        for s in host.mgr.list() {
            // 归属的项目还开着才算数：关掉再打开的项目会换一个 ID，旧归属要按目录重新认领
            let owner = self.meta.get(&s.id).and_then(|m| m.project_id.as_deref());
            if owner.is_some_and(|id| projects.iter().any(|p| p.id == id)) {
                continue;
            }
            let roots = roots.iter().map(|(id, root)| (*id, root.as_str()));
            let Some(id) = owner_by_cwd(&s.cwd, roots) else {
                continue;
            };
            let Some(project) = projects.iter().find(|p| p.id == id) else {
                continue;
            };
            let m = self.meta.entry(s.id).or_insert_with(|| SessionMeta {
                // 有了记录就以它分栏，新建记录时不能把 Shell 会话记成 AI
                is_shell: is_shell_tool(&s.name),
                ..Default::default()
            });
            m.project_id = Some(project.id.clone());
            m.project = Some(project.name.clone());
            m.cwd = Some(PathBuf::from(&s.cwd));
        }
    }

    /// 把已存在的会话（例如接管来的会话）关联到指定项目页签。
    pub fn bind_project(&mut self, id: u64, project_id: String, project: String, cwd: PathBuf) {
        let m = self.meta.entry(id).or_default();
        m.project_id = Some(project_id);
        m.project = Some(project);
        m.cwd = Some(cwd);
        m.is_shell = false;
        // 接管来的会话是先挂接、后关联项目的：此刻它正在 AI 栏里，就算这个项目最后看的会话
        if self.active.as_ref().is_some_and(|t| t.session_id() == id) {
            self.remember(TermSlot::Ai, id);
        }
    }

    /// 接管：结束原进程，在宿主机的 PTY 里 resume 同一个会话。`force` 由界面在用户看过风险并确认后才传真。
    /// 后台执行，结果在 [`poll`](Self::poll) 里收；成功后自动切到新会话。
    pub fn take_over(&mut self, host: &Arc<HostState>, info: &ExternalInfo, force: bool) {
        if self.take_rx.is_some() {
            return;
        }
        self.error = None;
        let (tx, rx) = channel();
        // 用户确认时看到的恢复对象：宿主机重新发现之后对不上就拒绝，不去恢复另一个会话
        let Some(expect) = rd_host::external::Expected::of(info) else {
            self.error = Some(
                crate::lang::t(
                    "这个进程没有可恢复的会话，不能接管",
                    "This process has no resumable session",
                )
                .into(),
            );
            return;
        };
        let (h, notify, (pid, started), (rows, cols)) = (
            host.clone(),
            self.notify.clone(),
            (info.pid, info.started),
            self.initial_size[TermSlot::Ai.index()],
        );
        std::thread::spawn(move || {
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                let _ = tx.send(rt.block_on(h.external.take_over_checked(
                    &h.mgr,
                    &h.tools,
                    pid,
                    started,
                    Some(&expect),
                    force,
                    rows,
                    cols,
                )));
            }
            notify();
        });
        self.take_rx = Some(rx);
        self.taking = Some(info.tool.clone());
        self.take_started_on = Some(self.active_id());
        self.take_cwd = Some(info.cwd.clone());
    }

    /// 宿主机停止、或当前会话被别处移除后，丢掉挂接。
    pub fn sync(&mut self, host: Option<&HostState>) {
        let gone_ai = match (&self.active, host) {
            (Some(_), None) => true,
            (Some(t), Some(h)) => h.mgr.get(t.session_id()).is_none(),
            _ => false,
        };
        if gone_ai {
            self.active = None;
        }
        let gone_shell = match (&self.shell_active, host) {
            (Some(_), None) => true,
            (Some(t), Some(h)) => h.mgr.get(t.session_id()).is_none(),
            _ => false,
        };
        if gone_shell {
            self.shell_active = None;
        }
        if let Some(h) = host {
            self.meta.retain(|id, _| h.mgr.get(*id).is_some());
            for last in &mut self.last {
                last.retain(|_, id| h.mgr.get(*id).is_some());
            }
        } else {
            self.meta.clear();
            self.last = Default::default();
        }
    }

    pub fn active(&mut self) -> Option<&mut TermCore> {
        self.active.as_mut()
    }

    pub fn active_id(&self) -> Option<u64> {
        self.active.as_ref().map(|t| t.session_id())
    }

    pub fn active_in(&mut self, slot: TermSlot) -> Option<&mut TermCore> {
        match slot {
            TermSlot::Ai => self.active.as_mut(),
            TermSlot::Shell => self.shell_active.as_mut(),
        }
    }

    pub fn active_id_in(&self, slot: TermSlot) -> Option<u64> {
        match slot {
            TermSlot::Ai => self.active.as_ref().map(|t| t.session_id()),
            TermSlot::Shell => self.shell_active.as_ref().map(|t| t.session_id()),
        }
    }

    /// 计算除本桌面端自己挂接之外的其他挂接总数（例如手机或其他本地终端）。
    pub fn external_attachments(&self, host: &HostState) -> usize {
        host.mgr
            .list()
            .into_iter()
            .map(|s| {
                let local = usize::from(self.slot_of_active(s.id).is_some());
                s.attached.saturating_sub(local)
            })
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_belong_to_the_deepest_project_containing_their_folder() {
        let roots = [("a", "/w/app"), ("b", "/w/app/sub"), ("c", "C:\\code\\x\\")];
        let owner = |cwd| owner_by_cwd(cwd, roots);
        assert_eq!(owner("/w/app"), Some("a"));
        assert_eq!(owner("/w/app/src"), Some("a"));
        assert_eq!(owner("/w/app/sub/y"), Some("b"));
        assert_eq!(owner("C:\\code\\x\\lib"), Some("c"));
        assert_eq!(owner("/w/app-old"), None, "同前缀的兄弟目录不算");
        assert_eq!(owner(""), None);
        assert_eq!(owner_by_cwd("/w", [("a", "")]), None, "根还不知道时不认领");
    }
    #[cfg(unix)]
    use rd_core::noise::Identity;
    #[cfg(unix)]
    use rd_host::{
        config::{Tool, ToolRegistry},
        external::{External, ProcInfo, System},
    };
    #[cfg(unix)]
    use std::{collections::HashMap, sync::Mutex};

    const SID: &str = "11111111-2222-3333-4444-555555555555";

    fn info(
        tool: &str,
        session: Option<&str>,
        confirmed: bool,
        status: ExternalStatus,
    ) -> ExternalInfo {
        ExternalInfo {
            pid: 1,
            started: 1,
            tool: tool.into(),
            cwd: "/x".into(),
            session_id: session.map(str::to_string),
            confirmed,
            status,
            tty: "ttys001".into(),
        }
    }

    #[test]
    fn display_name_shows_only_the_sequence_of_a_session_id() {
        let t = Terminals::new(std::sync::Arc::new(|| {}));
        let s = SessionInfo {
            id: (0x22a5_u64 << rd_core::proto::SESSION_SEQ_BITS) | 3,
            name: "claude".into(),
            rows: 30,
            cols: 100,
            running: true,
            exit_code: None,
            attached: 0,
            cwd: String::new(),
        };
        assert_eq!(t.display_name(&s), "claude#3");
    }

    #[test]
    fn assess_matches_what_the_host_would_refuse() {
        assert_eq!(
            assess(&info("claude", Some(SID), true, ExternalStatus::Idle)),
            Assess::Takeable { caveats: vec![] }
        );
        assert_eq!(
            assess(&info("claude", Some(SID), true, ExternalStatus::Busy)),
            Assess::Takeable {
                caveats: vec![Caveat::Busy]
            }
        );
        assert_eq!(
            assess(&info("codebuddy", Some(SID), true, ExternalStatus::Unknown)),
            Assess::Takeable {
                caveats: vec![Caveat::StatusUnknown]
            }
        );
        assert_eq!(
            assess(&info("codex", Some(SID), false, ExternalStatus::Unknown)),
            Assess::Takeable {
                caveats: vec![Caveat::StatusUnknown, Caveat::Inferred]
            }
        );
        assert_eq!(
            assess(&info("agy", None, false, ExternalStatus::Unknown)),
            Assess::Unavailable { no_mapping: true }
        );
        assert_eq!(
            assess(&info("codex", None, false, ExternalStatus::Unknown)),
            Assess::Unavailable { no_mapping: false }
        );
    }

    /// 假进程表：一个在别的终端里的 claude；收到 SIGTERM 就消失。
    #[cfg(unix)]
    struct Sys(Mutex<Vec<ProcInfo>>);
    #[cfg(unix)]
    impl System for Sys {
        fn processes(&self) -> Vec<ProcInfo> {
            self.0.lock().unwrap().clone()
        }
        fn process(&self, pid: u32) -> Option<ProcInfo> {
            self.0
                .lock()
                .unwrap()
                .iter()
                .find(|p| p.pid == pid)
                .cloned()
        }
        fn terminate(&self, pid: u32, _started: i64) -> std::io::Result<()> {
            self.0.lock().unwrap().retain(|p| p.pid != pid);
            Ok(())
        }
    }

    #[cfg(unix)]
    fn wait<T>(mut f: impl FnMut() -> Option<T>) -> T {
        for _ in 0..400 {
            if let Some(v) = f() {
                return v;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("等待超时");
    }

    /// 关闭会话时后台发现没能结束，`error` 只在没有活动终端时才画得出来；`poll` 把新收到的原因返回，
    /// 由界面放进自己的消息栏。只返回新收到的那次（不重复）。
    #[test]
    fn a_background_close_failure_is_returned_once_by_poll() {
        let mut t = Terminals::new(Arc::new(|| {}));
        assert_eq!(t.poll(None, false), None);
        t.failures
            .lock()
            .unwrap()
            .push("会话 #1 没能结束：x".into());
        t.failures
            .lock()
            .unwrap()
            .push("会话 #2 等了 5 秒还没有结束".into());
        let got = t.poll(None, false).expect("应当返回失败原因");
        assert!(got.contains("#1") && got.contains("#2"), "{got}");
        assert_eq!(t.error.as_deref(), Some(got.as_str()));
        assert_eq!(t.poll(None, false), None, "同一批失败不重复返回");
    }

    /// 干活（持续输出几秒）后停下来的会话要提醒；看过之后不再提醒。
    #[cfg(unix)]
    #[test]
    fn a_session_that_stops_after_working_needs_attention_until_watched() {
        let host = HostState::new(
            Arc::new(Identity::generate().unwrap()),
            Arc::new(ToolRegistry::from_tools([])),
            rd_host::projects::ProjectRegistry::new(),
        );
        let spec = rd_host::session::SpawnSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "i=0; while [ $i -lt 8 ]; do echo working; i=$((i+1)); sleep 0.5; done; sleep 30"
                    .into(),
            ],
            cwd: None,
            env: Vec::new(),
            rows: 24,
            cols: 80,
        };
        let id = host.mgr.create("worker", spec).unwrap().id;
        let mut t = Terminals::new(Arc::new(|| {}));
        assert!(t.attention(&host, None).is_empty(), "刚启动不提醒");
        wait(|| t.attention(&host, None).contains(&id).then_some(()));
        assert!(t.attention(&host, Some(id)).is_empty(), "正看着就清掉");
        assert!(t.attention(&host, None).is_empty(), "看过之后不再提醒");
        t.close(id, &host);
    }

    #[test]
    fn initial_size_is_kept_separately_for_ai_and_shell_panes() {
        let mut t = Terminals::new(Arc::new(|| {}));
        assert_eq!(t.initial_size, [(30, 100), (30, 100)]);
        t.set_initial_size(TermSlot::Ai, 36, 40);
        t.set_initial_size(TermSlot::Shell, 20, 120);
        assert_eq!(t.initial_size, [(36, 40), (20, 120)], "两个槽位互不覆盖");
        t.set_initial_size(TermSlot::Ai, 0, 1);
        assert_eq!(t.initial_size[TermSlot::Ai.index()], (2, 2), "最小 2×2");
    }

    /// 关闭会话要等它真的结束才移除管理记录；这期间会话还在列表里，自定义名称不能先丢
    /// （发信号失败时记录保留、用户再处理，名字也得还在）。记录移除后，`sync` 才清掉这条元数据。
    #[cfg(unix)]
    #[test]
    fn closing_a_session_keeps_its_name_until_the_record_is_really_gone() {
        let host = HostState::new(
            Arc::new(Identity::generate().unwrap()),
            Arc::new(ToolRegistry::from_tools([])),
            rd_host::projects::ProjectRegistry::new(),
        );
        let ready = std::env::temp_dir().join(format!("rd-term-keepname-{}", std::process::id()));
        let _ = std::fs::remove_file(&ready);
        let spec = rd_host::session::SpawnSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!(
                    "trap '' HUP; touch '{}'; while :; do sleep 1; done",
                    ready.display()
                ),
            ],
            cwd: None,
            env: Vec::new(),
            rows: 24,
            cols: 80,
        };
        let s = host.mgr.create("stubborn", spec).unwrap();
        let id = s.id;
        wait(|| ready.exists().then_some(())); // 先等它装好忽略 SIGHUP 的陷阱，否则 SIGHUP 可能直接把它结束
        let mut t = Terminals::new(Arc::new(|| {}));
        t.rename(id, "我的会话".into());
        assert_eq!(t.close(id, &host), None);
        assert!(
            host.mgr.get(id).is_some(),
            "忽略 SIGHUP 的会话在宽限期内记录还在"
        );
        assert_eq!(
            t.meta(id).and_then(|m| m.custom_name.as_deref()),
            Some("我的会话"),
            "记录还在，名称不能先被清掉"
        );
        wait(|| {
            t.sync(Some(&host));
            host.mgr.get(id).is_none().then_some(())
        });
        t.sync(Some(&host));
        assert!(t.meta(id).is_none(), "记录移除后元数据随之清理");
        let _ = std::fs::remove_file(&ready);
    }

    #[cfg(unix)]
    #[test]
    fn external_tools_are_listed_in_the_background_and_taken_over_into_a_new_session() {
        let dir = std::env::temp_dir().join(format!("rd-term-ext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("100.json"), serde_json::json!({"pid": 100, "sessionId": SID, "cwd": dir.to_string_lossy(), "startedAt": 1_000_000_000_000_i64, "kind": "interactive", "status": "idle"}).to_string()).unwrap();
        let sys = Arc::new(Sys(Mutex::new(vec![ProcInfo {
            pid: 100,
            ppid: None,
            started: 1_000_000_000,
            tty: "ttys099".into(),
            argv0: "claude".into(),
            args: vec![],
        }])));
        let tool = Tool {
            program: "sh".into(),
            args: vec![
                "-c".into(),
                "echo RESUMED \"$@\"; exec cat".into(),
                "sh".into(),
            ],
            env: HashMap::new(),
        };
        let tools = Arc::new(ToolRegistry::from_tools([("claude".to_string(), tool)]));
        let host = HostState::new(
            Arc::new(Identity::generate().unwrap()),
            tools,
            rd_host::projects::ProjectRegistry::new(),
        )
        .with_external(External::new(
            sys.clone(),
            Some(dir.clone()),
            Duration::from_secs(2),
        ));

        let mut t = Terminals::new(Arc::new(|| {}));
        t.poll(Some(&host), false);
        std::thread::sleep(Duration::from_millis(100));
        t.poll(Some(&host), false);
        assert!(t.externals().is_empty(), "右栏不可见时不去扫描");
        let list = wait(|| {
            t.poll(Some(&host), true);
            (!t.externals().is_empty()).then(|| t.externals().to_vec())
        });
        assert_eq!(
            (
                list[0].tool.as_str(),
                list[0].session_id.as_deref(),
                assess(&list[0])
            ),
            ("claude", Some(SID), Assess::Takeable { caveats: vec![] })
        );

        t.take_over(&host, &list[0], false);
        assert_eq!(t.taking.as_deref(), Some("claude"));
        wait(|| {
            t.poll(Some(&host), true);
            t.active_id()
        });
        assert!(t.taking.is_none() && t.error.is_none(), "{:?}", t.error);
        assert_eq!(
            host.mgr.list().len(),
            1,
            "接管后宿主机里多了一个会话，手机也能看到"
        );
        // 原进程已被结束；下一轮扫描列表为空
        t.ext_at = None;
        wait(|| {
            t.poll(Some(&host), true);
            t.externals().is_empty().then_some(())
        });
        // 宿主机停止后清空
        t.poll(None, true);
        assert!(t.externals().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 等接管结果的这段时间用户已经切到别的会话：迟到的结果不能夺走输入目标。
    #[cfg(unix)]
    #[test]
    fn a_takeover_that_finishes_after_the_user_switched_does_not_steal_the_input_target() {
        let dir = std::env::temp_dir().join(format!("rd-term-ext4-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("100.json"), serde_json::json!({"pid": 100, "sessionId": SID, "cwd": dir.to_string_lossy(), "startedAt": 1_000_000_000_000_i64, "kind": "interactive", "status": "idle"}).to_string()).unwrap();
        let sys = Arc::new(Sys(Mutex::new(vec![ProcInfo {
            pid: 100,
            ppid: None,
            started: 1_000_000_000,
            tty: "ttys099".into(),
            argv0: "claude".into(),
            args: vec![],
        }])));
        let tool = Tool {
            program: "sh".into(),
            args: vec![
                "-c".into(),
                "echo RESUMED \"$@\"; exec cat".into(),
                "sh".into(),
            ],
            env: HashMap::new(),
        };
        let tools = Arc::new(ToolRegistry::from_tools([("claude".to_string(), tool)]));
        let host = HostState::new(
            Arc::new(Identity::generate().unwrap()),
            tools,
            rd_host::projects::ProjectRegistry::new(),
        )
        .with_external(External::new(
            sys.clone(),
            Some(dir.clone()),
            Duration::from_secs(2),
        ));
        let mut t = Terminals::new(Arc::new(|| {}));
        let list = wait(|| {
            t.poll(Some(&host), true);
            (!t.externals().is_empty()).then(|| t.externals().to_vec())
        });
        // 用户已经有一个会话在看
        let other = host
            .mgr
            .create(
                "other",
                rd_host::session::SpawnSpec {
                    program: "sh".into(),
                    args: vec!["-c".into(), "exec cat".into()],
                    cwd: None,
                    env: vec![],
                    rows: 24,
                    cols: 80,
                },
            )
            .unwrap();
        t.attach(other.id, &host);
        assert_eq!(t.active_id(), Some(other.id));
        t.take_over(&host, &list[0], false);
        // 用户在等待期间又切到了另一个会话（这里：脱离当前会话）
        t.detach_in(TermSlot::Ai);
        let switched_to = t.active_id();
        wait(|| {
            t.poll(Some(&host), true);
            t.taking.is_none().then_some(())
        });
        assert_eq!(t.active_id(), switched_to, "迟到的接管结果夺走了输入目标");
        assert_eq!(host.mgr.list().len(), 2, "接管本身是成功的，新会话在列表里");
        assert!(
            t.error
                .as_deref()
                .is_some_and(|e| e.contains("没有自动切换")),
            "{:?}",
            t.error
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 用户在界面里确认的是会话 A，宿主机执行时重新发现得到的是 B——本机接管同样要在发信号之前拒绝，原进程原样不动。
    #[cfg(unix)]
    #[test]
    fn a_local_takeover_confirmed_for_another_session_leaves_the_process_alone() {
        let dir = std::env::temp_dir().join(format!("rd-term-ext3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("100.json"), serde_json::json!({"pid": 100, "sessionId": SID, "cwd": dir.to_string_lossy(), "startedAt": 1_000_000_000_000_i64, "kind": "interactive", "status": "idle"}).to_string()).unwrap();
        let sys = Arc::new(Sys(Mutex::new(vec![ProcInfo {
            pid: 100,
            ppid: None,
            started: 1_000_000_000,
            tty: "ttys099".into(),
            argv0: "claude".into(),
            args: vec![],
        }])));
        let tools = Arc::new(ToolRegistry::from_tools([(
            "claude".to_string(),
            Tool {
                program: "sh".into(),
                args: vec![],
                env: HashMap::new(),
            },
        )]));
        let host = HostState::new(
            Arc::new(Identity::generate().unwrap()),
            tools,
            rd_host::projects::ProjectRegistry::new(),
        )
        .with_external(External::new(
            sys.clone(),
            Some(dir.clone()),
            Duration::from_secs(1),
        ));
        let mut t = Terminals::new(Arc::new(|| {}));
        let mut list = wait(|| {
            t.poll(Some(&host), true);
            (!t.externals().is_empty()).then(|| t.externals().to_vec())
        });
        // 界面上显示、用户确认的是另一个会话
        list[0].session_id = Some("99999999-aaaa-bbbb-cccc-dddddddddddd".into());
        t.take_over(&host, &list[0], true);
        let err = wait(|| {
            t.poll(Some(&host), true);
            t.error.clone()
        });
        assert!(err.starts_with("changed:"), "{err}");
        assert_eq!(sys.0.lock().unwrap().len(), 1, "原进程没有被结束");
        assert!(host.mgr.list().is_empty(), "没有启动恢复会话");
        // 没有可恢复的会话：根本不提交后台任务，也不会拿一个空对象去比较
        list[0].session_id = None;
        t.error = None;
        t.take_over(&host, &list[0], true);
        assert!(
            t.taking.is_none()
                && t.error
                    .as_deref()
                    .is_some_and(|e| e.contains("没有可恢复的会话")),
            "{:?}",
            t.error
        );
        assert_eq!(sys.0.lock().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_takeover_surfaces_the_reason_and_leaves_the_process_alone() {
        let dir = std::env::temp_dir().join(format!("rd-term-ext2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("100.json"), serde_json::json!({"pid": 100, "sessionId": SID, "cwd": dir.to_string_lossy(), "startedAt": 1_000_000_000_000_i64, "kind": "interactive", "status": "busy"}).to_string()).unwrap();
        let sys = Arc::new(Sys(Mutex::new(vec![ProcInfo {
            pid: 100,
            ppid: None,
            started: 1_000_000_000,
            tty: "ttys099".into(),
            argv0: "claude".into(),
            args: vec![],
        }])));
        let tools = Arc::new(ToolRegistry::from_tools([(
            "claude".to_string(),
            Tool {
                program: "sh".into(),
                args: vec![],
                env: HashMap::new(),
            },
        )]));
        let host = HostState::new(
            Arc::new(Identity::generate().unwrap()),
            tools,
            rd_host::projects::ProjectRegistry::new(),
        )
        .with_external(External::new(
            sys.clone(),
            Some(dir.clone()),
            Duration::from_secs(1),
        ));
        let mut t = Terminals::new(Arc::new(|| {}));
        let list = wait(|| {
            t.poll(Some(&host), true);
            (!t.externals().is_empty()).then(|| t.externals().to_vec())
        });
        assert_eq!(
            assess(&list[0]),
            Assess::Takeable {
                caveats: vec![Caveat::Busy]
            }
        );
        t.take_over(&host, &list[0], false); // 没带 force：忙的进程被拒绝
        wait(|| {
            t.poll(Some(&host), true);
            t.error.clone()
        });
        assert!(
            t.error.as_deref().unwrap().starts_with("busy"),
            "{:?}",
            t.error
        );
        assert_eq!(sys.0.lock().unwrap().len(), 1, "原进程还在");
        assert!(host.mgr.list().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
