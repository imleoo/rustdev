//! 桌面界面连接账号下的另一台宿主机：像手机端一样操作它的项目、文件、git 与 AI 会话。
//!
//! 与界面无关，分三层：
//! - [`Remote`]：客户端身份（独立密钥）、账号登录、同账号宿主机列表，以及发起连接；
//! - `Conn`（内部）：一条到宿主机的连接，后台任务收发协议消息，界面线程只碰通道；
//! - [`RemoteHost`]：把收到的消息汇总成可直接绘制的模型，并提供各种请求。
//!
//! 约束（见 docs/Host-UI-Remote-Hosts.md §3）：server 上同一设备密钥只保留一条连接，
//! 所以账号请求与宿主机连接互相顶掉。本模块用与内嵌宿主机**不同**的密钥，并且一次只保持一条宿主机连接。

use crate::{
    term::{RemoteIo, TermCore},
    Notify,
};
use anyhow::{anyhow, Context, Result};
use rd_core::{
    account::{clean_device_name, ctl_call, describe_error, CtlError, CtlReply, CtlRequest, DeviceKind},
    client::connect_host,
    link::Link,
    noise::Identity,
    proto::{BrowseListing, ClientMsg, DirEntry, ExternalInfo, HostMsg, ProjectInfo, SessionInfo},
};
use rd_host::session::SessionEvent;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, Receiver, Sender},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::{runtime::Runtime, sync::mpsc::UnboundedSender, task::JoinHandle};

const CTL_TIMEOUT: Duration = Duration::from_secs(20);

// ───────────────────────────── 账号 ─────────────────────────────

/// 连接所需的配置：用哪个 server、钉扎哪把公钥、客户端密钥存哪、以什么名字登记。
#[derive(Clone)]
pub struct ClientCfg {
    pub server: String,
    pub pin: Option<Vec<u8>>,
    pub key_path: PathBuf,
    /// 在账号里显示的设备名
    pub device_name: String,
}

/// 客户端密钥文件名（在配置目录下）。与内嵌宿主机的 `host.key` 不是同一把。
pub const CLIENT_KEY_FILE: &str = "client.key";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Login {
    /// 还没问过 server
    Unknown,
    LoggedOut,
    /// 掩码后的登录标识，如 `a***@example.com`
    LoggedIn { contact: String },
}

/// 账号下的一台宿主机。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostEntry {
    pub id: Vec<u8>,
    pub name: String,
    pub online: bool,
    pub fingerprint: String,
}

#[derive(Debug, Clone)]
pub struct AccountView {
    pub login: Login,
    pub hosts: Vec<HostEntry>,
    /// 正在进行的操作（界面据此禁用按钮并显示进度）
    pub busy: Option<&'static str>,
    /// 验证码已发到哪里，以及最早什么时候可以重发
    pub code_sent: Option<(String, Instant)>,
    pub hosts_loaded: bool,
}

struct Shared {
    login: Login,
    hosts: Vec<HostEntry>,
    busy: Option<&'static str>,
    error: Option<String>,
    code_sent: Option<(String, Instant)>,
    hosts_loaded: bool,
}

/// 客户端：持有身份与运行时，负责账号请求和发起宿主机连接。
pub struct Remote {
    cfg: Arc<ClientCfg>,
    id: Arc<Identity>,
    rt: Arc<Runtime>,
    notify: Notify,
    shared: Arc<Mutex<Shared>>,
}

#[derive(Debug)]
struct NotLoggedIn;
impl std::fmt::Display for NotLoggedIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&describe_error(CtlError::NotLoggedIn, 0))
    }
}
impl std::error::Error for NotLoggedIn {}

/// 发一条账号请求。`NotLoggedIn` 保留成独立的错误类型，其余错误转成中文提示。
async fn ctl(link: &mut Link, req: CtlRequest) -> Result<CtlReply> {
    match ctl_call(link, &req, CTL_TIMEOUT).await? {
        CtlReply::Error { code: CtlError::NotLoggedIn, .. } => Err(NotLoggedIn.into()),
        CtlReply::Error { code, retry_after_secs, .. } => Err(anyhow!("{}", describe_error(code, retry_after_secs))),
        ok => Ok(ok),
    }
}

async fn list_hosts(link: &mut Link) -> Result<Vec<HostEntry>> {
    match ctl(link, CtlRequest::ListDevices).await? {
        CtlReply::Devices(d) => Ok(d
            .into_iter()
            .filter(|d| d.kind == DeviceKind::Host && !d.is_self)
            .map(|d| HostEntry { id: d.id, name: d.name, online: d.online, fingerprint: d.fingerprint })
            .collect()),
        other => Err(anyhow!("服务返回了意料之外的内容：{other:?}")),
    }
}

/// 在账号里登记的设备名：本机宿主机名 + 桌面端，不超过 64 个字符。
pub fn client_device_name(host_name: &str) -> String {
    let base: String = host_name.chars().filter(|c| !c.is_control()).collect();
    let suffix = " · 桌面端";
    let room = 64 - suffix.chars().count();
    let base: String = base.trim().chars().take(room).collect();
    clean_device_name(&format!("{base}{suffix}")).unwrap_or_else(|| "桌面端".into())
}

impl Remote {
    pub fn new(cfg: ClientCfg, notify: Notify) -> Result<Self> {
        let id = Arc::new(Identity::load_or_create(&cfg.key_path).context("读取客户端密钥")?);
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().thread_name("remote-rt").build()?;
        Ok(Self {
            cfg: Arc::new(cfg),
            id,
            rt: Arc::new(rt),
            notify,
            shared: Arc::new(Mutex::new(Shared { login: Login::Unknown, hosts: vec![], busy: None, error: None, code_sent: None, hosts_loaded: false })),
        })
    }

    pub fn key_path(&self) -> &Path {
        &self.cfg.key_path
    }

    pub fn view(&self) -> AccountView {
        let s = self.shared.lock().unwrap();
        AccountView { login: s.login.clone(), hosts: s.hosts.clone(), busy: s.busy, code_sent: s.code_sent.clone(), hosts_loaded: s.hosts_loaded }
    }

    /// 取走最近一次失败的提示（取走后清空）。
    pub fn take_error(&self) -> Option<String> {
        self.shared.lock().unwrap().error.take()
    }

    /// 在后台跑一个账号操作：同一时刻只允许一个，期间 `busy` 有值。
    fn spawn_op<F, Fut>(&self, what: &'static str, f: F)
    where
        F: FnOnce(Arc<ClientCfg>, Arc<Identity>, Arc<Mutex<Shared>>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<()>> + Send + 'static,
    {
        {
            let mut s = self.shared.lock().unwrap();
            if s.busy.is_some() {
                return;
            }
            s.busy = Some(what);
            s.error = None;
        }
        let (cfg, id, shared, notify) = (self.cfg.clone(), self.id.clone(), self.shared.clone(), self.notify.clone());
        self.rt.spawn(async move {
            let res = f(cfg, id, shared.clone()).await;
            {
                let mut s = shared.lock().unwrap();
                s.busy = None;
                if let Err(e) = res {
                    s.error = Some(format!("{e:#}"));
                }
            }
            notify();
        });
    }

    async fn open(cfg: &ClientCfg, id: &Identity) -> Result<Link> {
        Link::connect(&cfg.server, id, cfg.pin.as_deref()).await.context("连接 server 失败")
    }

    /// 查询是否已登录；已登录就顺带拉取宿主机列表。会占用 server 连接，所以正在连宿主机时调用会把它顶掉。
    pub fn refresh(&self) {
        self.spawn_op("正在查询账号…", |cfg, id, shared| async move {
            let mut link = Self::open(&cfg, &id).await?;
            match ctl(&mut link, CtlRequest::Whoami).await {
                Ok(CtlReply::Account(a)) => {
                    let hosts = list_hosts(&mut link).await?;
                    let mut s = shared.lock().unwrap();
                    s.login = Login::LoggedIn { contact: a.contact };
                    s.hosts = hosts;
                    s.hosts_loaded = true;
                    Ok(())
                }
                Ok(other) => Err(anyhow!("服务返回了意料之外的内容：{other:?}")),
                Err(e) if e.is::<NotLoggedIn>() => {
                    let mut s = shared.lock().unwrap();
                    s.login = Login::LoggedOut;
                    s.hosts.clear();
                    s.hosts_loaded = true;
                    Ok(())
                }
                Err(e) => Err(e),
            }
        });
    }

    /// 向邮箱或手机号发验证码。
    pub fn send_code(&self, target: String) {
        let target = target.trim().to_string();
        self.spawn_op("正在发送验证码…", move |cfg, id, shared| async move {
            let mut link = Self::open(&cfg, &id).await?;
            match ctl(&mut link, CtlRequest::SendCode { target: target.clone() }).await? {
                CtlReply::CodeSent { resend_after_secs } => {
                    shared.lock().unwrap().code_sent = Some((target, Instant::now() + Duration::from_secs(resend_after_secs as u64)));
                    Ok(())
                }
                other => Err(anyhow!("服务返回了意料之外的内容：{other:?}")),
            }
        });
    }

    /// 校验验证码并把本客户端登记到账号，成功后拉取宿主机列表。
    pub fn verify(&self, target: String, code: String) {
        let (target, code) = (target.trim().to_string(), code.trim().to_string());
        self.spawn_op("正在登录…", move |cfg, id, shared| async move {
            let mut link = Self::open(&cfg, &id).await?;
            let r = ctl(&mut link, CtlRequest::Verify { target, code, device_name: cfg.device_name.clone(), kind: DeviceKind::Phone }).await?;
            let CtlReply::LoggedIn { account, .. } = r else { return Err(anyhow!("服务返回了意料之外的内容：{r:?}")) };
            let hosts = list_hosts(&mut link).await?;
            let mut s = shared.lock().unwrap();
            s.login = Login::LoggedIn { contact: account.contact };
            s.hosts = hosts;
            s.hosts_loaded = true;
            s.code_sent = None;
            Ok(())
        });
    }

    /// 退出登录：本客户端不再属于账号。
    pub fn logout(&self) {
        self.spawn_op("正在退出登录…", |cfg, id, shared| async move {
            let mut link = Self::open(&cfg, &id).await?;
            ctl(&mut link, CtlRequest::Logout).await?;
            let mut s = shared.lock().unwrap();
            s.login = Login::LoggedOut;
            s.hosts.clear();
            Ok(())
        });
    }

    /// 连接一台宿主机。立即返回，连接在后台进行，状态看 [`RemoteHost::status`]。
    pub fn connect(&self, host: &HostEntry) -> RemoteHost {
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel::<ClientMsg>();
        let (ev_tx, ev_rx) = mpsc::channel::<ConnEvent>();
        let (cfg, id, notify, target) = (self.cfg.clone(), self.id.clone(), self.notify.clone(), host.id.clone());
        let task = self.rt.spawn(run_conn(cfg, id, target, cmd_rx, ev_tx, notify.clone()));
        RemoteHost::new(host.clone(), Conn { tx: cmd_tx, rx: ev_rx, task }, notify)
    }
}

// ───────────────────────────── 连接 ─────────────────────────────

enum ConnEvent {
    Ready,
    Msg(Box<HostMsg>),
    Closed(String),
}

struct Conn {
    tx: UnboundedSender<ClientMsg>,
    rx: Receiver<ConnEvent>,
    task: JoinHandle<()>,
}

impl Drop for Conn {
    /// 丢弃连接就结束后台任务，链路随之关闭；宿主机上的会话照常运行。
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run_conn(cfg: Arc<ClientCfg>, id: Arc<Identity>, host: Vec<u8>, mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<ClientMsg>, ev: Sender<ConnEvent>, notify: Notify) {
    let mut m = match connect_host(&cfg.server, &id, &host, cfg.pin.as_deref()).await {
        Ok(m) => m,
        Err(e) => {
            let _ = ev.send(ConnEvent::Closed(format!("{e:#}")));
            notify();
            return;
        }
    };
    let _ = ev.send(ConnEvent::Ready);
    notify();
    let reason = loop {
        tokio::select! {
            cmd = cmd_rx.recv() => match cmd {
                Some(c) => {
                    if let Err(e) = m.send(&c).await {
                        break format!("{e:#}");
                    }
                }
                None => break String::new(),
            },
            msg = m.recv::<HostMsg>() => match msg {
                Ok(msg) => {
                    if ev.send(ConnEvent::Msg(Box::new(msg))).is_err() {
                        break String::new();
                    }
                    notify();
                }
                Err(e) => break format!("{e:#}"),
            },
        }
    };
    m.close().await;
    let _ = ev.send(ConnEvent::Closed(reason));
    notify();
}

// ───────────────────────────── 模型 ─────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Connecting,
    Ready,
    /// 连接已结束；原因为空表示本端主动关闭
    Closed(String),
}

/// 远程读到的文件。二进制只有大小；过大的被截断（截断的不可写回）。
#[derive(Debug, Clone)]
pub struct RemoteFile {
    pub size: u64,
    pub truncated: bool,
    pub binary: bool,
    pub text: String,
    /// 完整内容的 SHA-256；二进制或被截断时为空，此时不可写回
    pub rev: String,
}

/// 远程 git diff 的结果。
#[derive(Debug, Clone)]
pub struct RemoteDiff {
    pub text: String,
    pub truncated: bool,
}

/// 给 `TermCore` 用的输出口：把输入、改尺寸、结束转成协议消息。
struct ConnIo {
    tx: UnboundedSender<ClientMsg>,
    session: u64,
}

impl RemoteIo for ConnIo {
    fn write_input(&self, bytes: &[u8]) {
        let _ = self.tx.send(ClientMsg::Input(bytes.to_vec()));
    }
    fn resize(&self, rows: u16, cols: u16) {
        let _ = self.tx.send(ClientMsg::Resize { rows, cols });
    }
    fn kill(&self) {
        let _ = self.tx.send(ClientMsg::Kill { session: self.session });
    }
}

/// 一台已连接（或正在连接）的远程宿主机：收到的消息汇总在这里，界面每帧调用 [`pump`](Self::pump) 后直接读字段。
pub struct RemoteHost {
    pub entry: HostEntry,
    conn: Conn,
    notify: Notify,
    pub status: Status,
    pub tools: Vec<String>,
    pub sessions: Vec<SessionInfo>,
    pub projects: Vec<ProjectInfo>,
    pub projects_loaded: bool,
    pub externals: Vec<ExternalInfo>,
    pub dirs: HashMap<(String, String), Vec<DirEntry>>,
    pub files: HashMap<(String, String), RemoteFile>,
    pub git_status: HashMap<String, String>,
    pub diffs: HashMap<(String, Option<String>), RemoteDiff>,
    /// 当前挂接的会话与它的终端
    pub term: Option<TermCore>,
    /// 等快照的会话：`Attached` 先到，整屏快照紧随其后
    pending_attach: Option<(u64, u16, u16)>,
    term_tx: Option<Sender<SessionEvent>>,
    /// 待界面显示的提示 `(内容, 是否错误)`，`take_notices` 取走
    notices: Vec<(String, bool)>,
    /// 最近一次成功写入的 `(项目, 路径)`，界面据此刷新编辑状态
    pub last_written: Option<(String, String)>,
    /// 最近一次目录浏览（选项目目录用）的结果
    pub browse: Option<BrowseListing>,
    /// 刚在对端打开的项目 ID，界面取走后选中它
    pub opened: Option<String>,
}

impl RemoteHost {
    fn new(entry: HostEntry, conn: Conn, notify: Notify) -> Self {
        Self {
            entry,
            conn,
            notify,
            status: Status::Connecting,
            tools: vec![],
            sessions: vec![],
            projects: vec![],
            projects_loaded: false,
            externals: vec![],
            dirs: HashMap::new(),
            files: HashMap::new(),
            git_status: HashMap::new(),
            diffs: HashMap::new(),
            term: None,
            pending_attach: None,
            term_tx: None,
            notices: vec![],
            last_written: None,
            browse: None,
            opened: None,
        }
    }

    pub fn send(&self, m: ClientMsg) {
        let _ = self.conn.tx.send(m);
    }

    pub fn take_notices(&mut self) -> Vec<(String, bool)> {
        std::mem::take(&mut self.notices)
    }

    /// 重新拉取工具、会话、项目与可接管进程。
    pub fn refresh_all(&self) {
        for m in [ClientMsg::ListTools, ClientMsg::ListSessions, ClientMsg::ListProjects, ClientMsg::ListExternal] {
            self.send(m);
        }
    }

    pub fn list_dir(&self, project: &str, path: &str) {
        self.send(ClientMsg::ListDir { project: project.into(), path: path.into() });
    }

    pub fn read_file(&self, project: &str, path: &str) {
        self.send(ClientMsg::ReadFile { project: project.into(), path: path.into() });
    }

    pub fn refresh_git(&self, project: &str) {
        self.send(ClientMsg::GitStatus { project: project.into() });
    }

    pub fn read_diff(&self, project: &str, path: Option<&str>) {
        self.send(ClientMsg::GitDiff { project: project.into(), path: path.map(str::to_string) });
    }

    pub fn write_file(&self, project: &str, path: &str, text: &str, base_rev: &str) {
        self.send(ClientMsg::WriteFile { project: project.into(), path: path.into(), data: text.as_bytes().to_vec(), base_rev: base_rev.into() });
    }

    /// 在项目里启动工具并自动挂接；`project` 为空则用宿主机默认目录。
    pub fn new_session(&self, tool: &str, project: Option<&str>, rows: u16, cols: u16) {
        match project {
            Some(p) => self.send(ClientMsg::NewSessionInProject { tool: tool.into(), project: p.into(), rows, cols }),
            None => self.send(ClientMsg::NewSession { tool: tool.into(), cwd: None, rows, cols }),
        }
    }

    /// 列出对端某个目录的子目录；空串是对端的主目录。
    pub fn browse_dir(&self, path: &str, show_hidden: bool) {
        self.send(ClientMsg::BrowseDir { path: path.into(), show_hidden });
    }

    pub fn create_dir(&self, parent: &str, name: &str) {
        self.send(ClientMsg::CreateDir { parent: parent.into(), name: name.into() });
    }

    /// 把对端的一个目录作为项目打开（可选先 `git init`）。
    pub fn open_project(&self, path: &str, init_git: bool) {
        self.send(ClientMsg::OpenProject { path: path.into(), init_git });
    }

    /// 从对端的已打开项目里移除，不删任何文件。
    pub fn close_project(&self, project: &str) {
        self.send(ClientMsg::CloseProject { project: project.into() });
    }

    pub fn attach(&self, session: u64, rows: u16, cols: u16) {
        self.send(ClientMsg::Attach { session, rows, cols });
    }

    pub fn take_over(&self, info: &ExternalInfo, force: bool, rows: u16, cols: u16) {
        self.send(ClientMsg::Takeover { pid: info.pid, started: info.started, force, rows, cols });
    }

    pub fn kill_session(&self, session: u64) {
        self.send(ClientMsg::Kill { session });
    }

    pub fn attached_id(&self) -> Option<u64> {
        self.term.as_ref().map(TermCore::session_id).or(self.pending_attach.map(|p| p.0))
    }

    /// 收取连接上到达的消息，更新模型。每帧绘制前调用。
    pub fn pump(&mut self) {
        while let Ok(ev) = self.conn.rx.try_recv() {
            match ev {
                ConnEvent::Ready => {
                    self.status = Status::Ready;
                    self.refresh_all();
                }
                ConnEvent::Closed(reason) => {
                    self.status = Status::Closed(reason);
                    // 终端的事件通道随之断开：丢掉发送端，界面上显示为已断开
                    self.term_tx = None;
                    self.pending_attach = None;
                }
                ConnEvent::Msg(m) => self.apply(*m),
            }
        }
        if let Some(t) = self.term.as_mut() {
            t.pump();
        }
    }

    fn apply(&mut self, m: HostMsg) {
        match m {
            HostMsg::Hello { .. } => {}
            HostMsg::Tools(t) => self.tools = crate::order_tools(t),
            HostMsg::Sessions(s) => self.sessions = s,
            HostMsg::Projects(p) => {
                self.projects = p;
                self.projects_loaded = true;
            }
            HostMsg::External(e) => self.externals = e,
            HostMsg::Dir { project, path, entries } => {
                self.dirs.insert((project, path), entries);
            }
            HostMsg::File { project, path, size, truncated, binary, data, rev } => {
                let text = if binary { String::new() } else { String::from_utf8_lossy(&data).into_owned() };
                self.files.insert((project, path), RemoteFile { size, truncated, binary, text, rev });
            }
            HostMsg::GitStatus { project, text } => {
                self.git_status.insert(project, text);
            }
            HostMsg::GitDiff { project, path, text, truncated } => {
                self.diffs.insert((project, path), RemoteDiff { text, truncated });
            }
            HostMsg::Written { project, path, size, rev } => {
                if let Some(f) = self.files.get_mut(&(project.clone(), path.clone())) {
                    f.rev = rev;
                    f.size = size;
                }
                self.notices.push((format!("已保存 {path}"), false));
                self.last_written = Some((project, path));
            }
            HostMsg::Attached { session, rows, cols } => {
                // 换了会话：旧终端丢掉（不结束会话），等紧随其后的快照
                self.term = None;
                self.term_tx = None;
                self.pending_attach = Some((session, rows, cols));
            }
            HostMsg::Snapshot(bytes) => {
                if let Some((id, rows, cols)) = self.pending_attach.take() {
                    let (tx, rx) = mpsc::channel();
                    let io = Arc::new(ConnIo { tx: self.conn.tx.clone(), session: id });
                    self.term = Some(TermCore::remote(id, rows, cols, &bytes, io, rx, self.notify.clone()));
                    self.term_tx = Some(tx);
                    self.send(ClientMsg::ListSessions);
                }
            }
            HostMsg::Output(b) => {
                if let Some(tx) = &self.term_tx {
                    let _ = tx.send(SessionEvent::Output(b));
                }
            }
            HostMsg::Exited { session, code } => {
                if self.attached_id() == Some(session) {
                    if let Some(tx) = &self.term_tx {
                        let _ = tx.send(SessionEvent::Exited(code));
                    }
                }
                self.send(ClientMsg::ListSessions);
            }
            HostMsg::Detached => {
                self.term = None;
                self.term_tx = None;
            }
            HostMsg::Browse(l) => self.browse = Some(l),
            HostMsg::Opened { project } => self.opened = Some(project),
            HostMsg::Error(e) => self.notices.push((e, true)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_device_name_is_distinct_and_within_the_limit() {
        assert_eq!(client_device_name("我的 Mac"), "我的 Mac · 桌面端");
        let long = client_device_name(&"x".repeat(200));
        assert!(long.chars().count() <= 64 && long.ends_with("· 桌面端"), "{long}");
        assert_eq!(client_device_name("\n\t"), "· 桌面端");
    }
}
