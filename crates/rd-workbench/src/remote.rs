//! 桌面界面连接账号下的另一台宿主机：像手机端一样操作它的项目、文件、git 与 AI 会话。
//!
//! 与界面无关，分三层：
//! - [`Remote`]：客户端身份（独立密钥）、账号登录、同账号宿主机列表，以及发起连接；
//! - `Conn`（内部）：一条到宿主机的连接，后台任务收发协议消息，界面线程只碰通道；
//! - [`RemoteHost`]：把收到的消息汇总成可直接绘制的模型，并提供各种请求。
//!
//! 约束（见 docs/Host-UI-Remote-Hosts.md §3）：server 上同一设备密钥只保留一条连接，
//! 所以账号请求与宿主机连接互相顶掉。本模块用与内嵌宿主机**不同**的密钥，并且一次只保持一条宿主机连接。

pub use crate::git_sync::Load;
use crate::git_sync::{GitKey, GitSync};
use crate::{
    term::{RemoteIo, TermCore},
    Notify,
};
use anyhow::{anyhow, Context, Result};
use rd_core::{
    account::{
        clean_device_name, ctl_call, describe_error, CtlError, CtlReply, CtlRequest, DeviceKind,
    },
    client::connect_host_versioned,
    link::Link,
    noise::Identity,
    proto::{BrowseListing, ClientMsg, DirEntry, ExternalInfo, HostMsg, ProjectInfo, SessionInfo},
};
use rd_host::session::SessionEvent;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::{runtime::Runtime, sync::mpsc::UnboundedSender, task::JoinHandle};

mod project;
pub use project::{ProjectState, RemotePush};

const CTL_TIMEOUT: Duration = Duration::from_secs(20);
/// 换会话的请求在途多久后允许再发一个（宿主机一直不应答时不能永远卡住）。
const SWITCH_TIMEOUT: Duration = Duration::from_secs(10);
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
    LoggedIn {
        contact: String,
    },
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
        CtlReply::Error {
            code: CtlError::NotLoggedIn,
            ..
        } => Err(NotLoggedIn.into()),
        CtlReply::Error {
            code,
            retry_after_secs,
            ..
        } => Err(anyhow!("{}", describe_error(code, retry_after_secs))),
        ok => Ok(ok),
    }
}

async fn list_hosts(link: &mut Link) -> Result<Vec<HostEntry>> {
    match ctl(link, CtlRequest::ListDevices).await? {
        CtlReply::Devices(d) => Ok(d
            .into_iter()
            .filter(|d| d.kind == DeviceKind::Host && !d.is_self)
            .map(|d| HostEntry {
                id: d.id,
                name: d.name,
                online: d.online,
                fingerprint: d.fingerprint,
            })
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
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("remote-rt")
            .build()?;
        Ok(Self {
            cfg: Arc::new(cfg),
            id,
            rt: Arc::new(rt),
            notify,
            shared: Arc::new(Mutex::new(Shared {
                login: Login::Unknown,
                hosts: vec![],
                busy: None,
                error: None,
                code_sent: None,
                hosts_loaded: false,
            })),
        })
    }

    pub fn key_path(&self) -> &Path {
        &self.cfg.key_path
    }

    pub fn view(&self) -> AccountView {
        let s = self.shared.lock().unwrap();
        AccountView {
            login: s.login.clone(),
            hosts: s.hosts.clone(),
            busy: s.busy,
            code_sent: s.code_sent.clone(),
            hosts_loaded: s.hosts_loaded,
        }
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
        let (cfg, id, shared, notify) = (
            self.cfg.clone(),
            self.id.clone(),
            self.shared.clone(),
            self.notify.clone(),
        );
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
        Link::connect(&cfg.server, id, cfg.pin.as_deref())
            .await
            .context("连接 server 失败")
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
            match ctl(
                &mut link,
                CtlRequest::SendCode {
                    target: target.clone(),
                },
            )
            .await?
            {
                CtlReply::CodeSent { resend_after_secs } => {
                    shared.lock().unwrap().code_sent = Some((
                        target,
                        Instant::now() + Duration::from_secs(resend_after_secs as u64),
                    ));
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
            let r = ctl(
                &mut link,
                CtlRequest::Verify {
                    target,
                    code,
                    device_name: cfg.device_name.clone(),
                    kind: DeviceKind::Phone,
                },
            )
            .await?;
            let CtlReply::LoggedIn { account, .. } = r else {
                return Err(anyhow!("服务返回了意料之外的内容：{r:?}"));
            };
            let hosts = list_hosts(&mut link).await?;
            let mut s = shared.lock().unwrap();
            s.login = Login::LoggedIn {
                contact: account.contact,
            };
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
        let (cfg, id, notify, target) = (
            self.cfg.clone(),
            self.id.clone(),
            self.notify.clone(),
            host.id.clone(),
        );
        let task = self
            .rt
            .spawn(run_conn(cfg, id, target, cmd_rx, ev_tx, notify.clone()));
        RemoteHost::new(
            host.clone(),
            Conn {
                tx: cmd_tx,
                rx: ev_rx,
                task,
            },
            notify,
        )
    }
}

// ───────────────────────────── 连接 ─────────────────────────────

enum ConnEvent {
    Ready(u16),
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

async fn run_conn(
    cfg: Arc<ClientCfg>,
    id: Arc<Identity>,
    host: Vec<u8>,
    mut cmd_rx: tokio::sync::mpsc::UnboundedReceiver<ClientMsg>,
    ev: Sender<ConnEvent>,
    notify: Notify,
) {
    let (mut m, version) =
        match connect_host_versioned(&cfg.server, &id, &host, cfg.pin.as_deref()).await {
            Ok(v) => v,
            Err(e) => {
                let _ = ev.send(ConnEvent::Closed(format!("{e:#}")));
                notify();
                return;
            }
        };
    let _ = ev.send(ConnEvent::Ready(version));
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
    fn write_input(&self, bytes: &[u8]) -> bool {
        self.tx
            .send(ClientMsg::InputTo {
                session: self.session,
                data: bytes.to_vec(),
            })
            .is_ok()
    }
    fn resize(&self, rows: u16, cols: u16) {
        let _ = self.tx.send(ClientMsg::ResizeTo {
            session: self.session,
            rows,
            cols,
        });
    }
    fn kill(&self) {
        let _ = self.tx.send(ClientMsg::Kill {
            session: self.session,
        });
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
    pub sessions_loaded: bool,
    pub projects: Vec<ProjectInfo>,
    pub projects_loaded: bool,
    pub externals: Vec<ExternalInfo>,
    pub dirs: HashMap<(String, String), Vec<DirEntry>>,
    pub files: HashMap<(String, String), RemoteFile>,
    pub git_status: HashMap<String, String>,
    pub diffs: HashMap<(String, Option<String>), RemoteDiff>,
    /// git 状态与 diff 的请求记账（请求编号、在途、失败、补发），见 [`GitSync`]。
    git: GitSync,
    /// 当前挂接的会话与它的终端
    pub term: Option<TermCore>,
    /// 等快照的会话：`Attached` 先到，整屏快照紧随其后
    pending_attach: Option<(u64, u16, u16)>,
    /// 最近一次会话列表报告的挂接数。即使最终尺寸没变，中途的重排也需要整屏校正。
    viewers: Option<u32>,
    /// 上一次看到的本端终端尺寸；变化说明本端刚 fit 过并发出 ResizeTo。
    seen_grid: Option<(u16, u16)>,
    /// 本端刚调整尺寸时，宿主机在 ResizeTo 生效前发出的列表仍会报这个旧尺寸。
    /// 报告旧尺寸的列表不能覆盖刚调好的窗口；但只有 `stale_until` 之前发出请求的列表才可能是旧的。
    stale_size: Option<(u16, u16)>,
    /// 已发出的 `ListSessions` 数。宿主机逐条应答且同一连接上有序，第 n 份列表回答第 n 次请求。
    lists_sent: AtomicU64,
    /// 已收到的会话列表数。
    lists_seen: u64,
    /// 看到本端尺寸变化时已发出的列表请求数：序号不超过它的列表可能早于 ResizeTo 生成；
    /// 之后发出的请求排在 ResizeTo 后面，应答一定带着它的结果，旧尺寸再出现就是别的端真的改成了这个值。
    stale_until: u64,
    /// 列表可能在本端拖动窗口之前就已发出。尺寸不符时再查一次，以免用旧尺寸覆盖刚发出的 ResizeTo。
    checking_grid: Option<(u16, u16)>,
    /// 同会话重新取快照，不中断输入；先收到 Attached，再收到 Snapshot。
    refresh_session: Option<u64>,
    /// 在途的换会话请求：发出时刻与期望挂接的会话（新建、接管时未知）。
    switching: Option<(Instant, Option<u64>)>,
    /// 忽略下一份快照（对应一个被忽略的迟到 Attached）。
    skip_snapshot: bool,
    /// 连接已作废（换会话超时）：之后到达的消息一律忽略，等用户重新连接。
    dead: bool,
    term_tx: Option<Sender<SessionEvent>>,
    /// 待界面显示的提示 `(内容, 是否错误)`，`take_notices` 取走
    notices: Vec<(String, bool)>,
    /// 最近一次成功写入的 `(项目, 路径)`，界面据此刷新编辑状态
    pub last_written: Option<(String, String)>,
    /// 收到的保存回执（项目，路径，宿主机写入后文件内容的 SHA-256）；界面每帧取走，逐条核对是哪一次保存。
    pub written: Vec<(String, String, String)>,
    /// 最近一次目录浏览（选项目目录用）的结果
    pub browse: Option<BrowseListing>,
    /// 刚在对端打开的项目 ID，界面取走后选中它
    pub opened: Option<String>,
    /// 握手定下的协议版本；连上之前是 0
    pub version: u16,
    project_states: HashMap<String, project::ProjectState>,
    /// 单个文件暂存区 / 工作区的差异，键是（项目，路径，是否暂存区）
    pub file_diffs: HashMap<(String, String, bool), RemoteDiff>,
    next_request: u64,
    pending_requests: HashMap<u64, rd_core::proto::ProjectRequest>,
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
            sessions_loaded: false,
            projects: vec![],
            projects_loaded: false,
            externals: vec![],
            dirs: HashMap::new(),
            files: HashMap::new(),
            git_status: HashMap::new(),
            git: GitSync::default(),
            diffs: HashMap::new(),
            term: None,
            pending_attach: None,
            viewers: None,
            seen_grid: None,
            stale_size: None,
            lists_sent: AtomicU64::new(0),
            lists_seen: 0,
            stale_until: 0,
            checking_grid: None,
            refresh_session: None,
            switching: None,
            skip_snapshot: false,
            dead: false,
            term_tx: None,
            notices: vec![],
            last_written: None,
            written: Vec::new(),
            browse: None,
            opened: None,
            version: 0,
            project_states: HashMap::new(),
            file_diffs: HashMap::new(),
            next_request: 0,
            pending_requests: HashMap::new(),
        }
    }

    pub fn send(&self, m: ClientMsg) {
        if matches!(m, ClientMsg::ListSessions) {
            self.lists_sent.fetch_add(1, Ordering::SeqCst);
        }
        let _ = self.conn.tx.send(m);
    }

    pub fn take_notices(&mut self) -> Vec<(String, bool)> {
        std::mem::take(&mut self.notices)
    }

    /// 重新拉取工具、会话、项目与可接管进程。
    pub fn refresh_all(&self) {
        for m in [
            ClientMsg::ListTools,
            ClientMsg::ListSessions,
            ClientMsg::ListProjects,
            ClientMsg::ListExternal,
        ] {
            self.send(m);
        }
    }

    pub fn list_dir(&self, project: &str, path: &str) {
        self.send(ClientMsg::ListDir {
            project: project.into(),
            path: path.into(),
        });
    }

    pub fn read_file(&self, project: &str, path: &str) {
        self.send(ClientMsg::ReadFile {
            project: project.into(),
            path: path.into(),
        });
    }

    fn send_git(&self, out: Option<(u64, rd_core::proto::GitRequest)>) {
        if let Some((id, req)) = out {
            self.send(ClientMsg::GitReq { id, req });
        }
    }

    /// 用户要求刷新 git 状态。已有请求在途：不叠发，记一次“回来后再补发”；没有在途请求才发；
    /// 在途的请求卡死（超过 [`crate::git_sync::STUCK`]）才直接发新的取代它，旧请求的应答作废。
    pub fn refresh_git(&mut self, project: &str) {
        let out = self.git.request(&GitKey::Status(project.to_string()));
        self.send_git(out);
    }

    /// 每帧都可以调用：没有缓存时查看状态；第一次才发请求，之后等应答；失败后不自动重发（等用户手动刷新）。
    pub fn ensure_git(&mut self, project: &str) -> Load {
        let (load, out) = self.git.ensure(
            &GitKey::Status(project.to_string()),
            self.git_status.contains_key(project),
        );
        self.send_git(out);
        load
    }

    /// 后台轮询：只有在没有请求在途、上次也没有失败时才发；失败的状态保持到用户手动刷新。
    pub fn poll_git(&mut self, project: &str) {
        let out = self.git.poll(&GitKey::Status(project.to_string()));
        self.send_git(out);
    }

    /// 已有缓存时对它的说明：刷新失败、或刷新很久没有应答，缓存可能已经过期；`None` 表示可以放心当作最新。
    pub fn git_note(&self, project: &str) -> Option<String> {
        self.git.note(&GitKey::Status(project.to_string()))
    }

    fn diff_key(project: &str, path: Option<&str>) -> GitKey {
        GitKey::Diff(project.to_string(), path.map(str::to_string))
    }

    /// 读某个 diff（用户点击或手动刷新）：没有请求在途时丢掉旧缓存重读，读不到时就不会把旧正文当最新结果；
    /// 有请求在途时保留缓存、排队补发一次。
    pub fn request_diff(&mut self, project: &str, path: Option<&str>) {
        if self.git.is_idle(&Self::diff_key(project, path)) {
            self.diffs
                .remove(&(project.to_string(), path.map(str::to_string)));
        }
        self.read_diff(project, path);
    }

    /// 发 diff 请求（规则同 [`Self::refresh_git`]），不动缓存。
    pub fn read_diff(&mut self, project: &str, path: Option<&str>) {
        let out = self.git.request(&Self::diff_key(project, path));
        self.send_git(out);
    }

    /// 后台轮询正在看的 diff：没有请求在途、上次也没失败才发（保留旧缓存，新结果到了再替换）。
    pub fn poll_diff(&mut self, project: &str, path: Option<&str>) {
        let out = self.git.poll(&Self::diff_key(project, path));
        self.send_git(out);
    }

    /// 某个 diff 当前的加载状态（没有缓存时用来决定显示转圈还是失败提示）。
    pub fn diff_load(&self, project: &str, path: Option<&str>) -> Load {
        if self
            .diffs
            .contains_key(&(project.to_string(), path.map(str::to_string)))
        {
            return Load::Ready;
        }
        self.git.load(&Self::diff_key(project, path))
    }

    /// 已有缓存的 diff 的说明，同 [`Self::git_note`]。
    pub fn diff_note(&self, project: &str, path: Option<&str>) -> Option<String> {
        self.git.note(&Self::diff_key(project, path))
    }

    pub fn write_file(&self, project: &str, path: &str, text: &str, base_rev: &str) {
        self.send(ClientMsg::WriteFile {
            project: project.into(),
            path: path.into(),
            data: text.as_bytes().to_vec(),
            base_rev: base_rev.into(),
        });
    }

    /// 在项目里启动工具并自动挂接；`project` 为空则用宿主机默认目录。
    pub fn new_session(&mut self, tool: &str, project: Option<&str>, rows: u16, cols: u16) {
        if !self.begin_switch(None) {
            return;
        }
        match project {
            Some(p) => self.send(ClientMsg::NewSessionInProject {
                tool: tool.into(),
                project: p.into(),
                rows,
                cols,
            }),
            None => self.send(ClientMsg::NewSession {
                tool: tool.into(),
                cwd: None,
                rows,
                cols,
            }),
        }
    }

    /// 列出对端某个目录的子目录；空串是对端的主目录。
    pub fn browse_dir(&self, path: &str, show_hidden: bool) {
        self.send(ClientMsg::BrowseDir {
            path: path.into(),
            show_hidden,
        });
    }

    pub fn create_dir(&self, parent: &str, name: &str) {
        self.send(ClientMsg::CreateDir {
            parent: parent.into(),
            name: name.into(),
        });
    }

    /// 把对端的一个目录作为项目打开（可选先 `git init`）。
    pub fn open_project(&self, path: &str, init_git: bool) {
        self.send(ClientMsg::OpenProject {
            path: path.into(),
            init_git,
        });
    }

    /// 从对端的已打开项目里移除，不删任何文件。
    pub fn close_project(&self, project: &str) {
        self.send(ClientMsg::CloseProject {
            project: project.into(),
        });
    }

    pub fn attach(&mut self, session: u64, rows: u16, cols: u16) {
        if !self.begin_switch(Some(session)) {
            return;
        }
        self.send(ClientMsg::Attach {
            session,
            rows,
            cols,
        });
    }

    /// 发出换会话的请求后立刻丢掉旧终端：`Input` 不带会话号，宿主机一旦切到新会话，
    /// 用户对着旧画面敲的字就会写进新会话。丢掉旧终端后没有可输入的画面，直到新会话的快照到达。
    fn freeze_terminal(&mut self) {
        self.term = None;
        self.term_tx = None;
    }

    /// 开始换会话。上一次换会话还在途时拒绝（返回 `false`）：同时有两个请求在途，
    /// 先到的快照会让终端重新可输入，而宿主机此时可能已经挂在后一个会话上。
    fn begin_switch(&mut self, expect: Option<u64>) -> bool {
        if self.dead {
            return false;
        }
        if let Some((at, _)) = self.switching {
            if at.elapsed() < SWITCH_TIMEOUT {
                self.notices.push(("正在切换会话，请稍候再试".into(), true));
                return false;
            }
            // 上一次切换超时没有回执：这条连接上之后的回执（Attached、Snapshot、SwitchFailed）没法再归给哪个请求。
            // 不在同一条连接上叠第二个请求，而是整条连接作废，让用户重新连接
            self.dead = true;
            self.conn.task.abort(); // 旧连接立刻断掉，不等用户点“重新连接”
            self.freeze_terminal();
            self.pending_attach = None;
            self.switching = None;
            self.skip_snapshot = false;
            self.status = Status::Closed("换会话没有应答，请重新连接".into());
            self.notices
                .push(("换会话没有应答，这条连接已作废，请重新连接".into(), true));
            return false;
        }
        self.freeze_terminal();
        self.pending_attach = None; // 上一次的 Attached 已到、快照还没到：它迟到的快照不能再恢复旧终端
        self.switching = Some((Instant::now(), expect));
        self.skip_snapshot = false;
        true
    }

    pub fn take_over(&mut self, info: &ExternalInfo, force: bool, rows: u16, cols: u16) {
        // 没有可恢复的会话就没有“用户确认的对象”：根本不发（协议 6 的宿主机也不再接受不带对象的旧消息）
        let Some(expect) = rd_host::external::Expected::of(info) else {
            self.notices
                .push(("这个进程没有可恢复的会话，不能接管".into(), true));
            return;
        };
        if !self.begin_switch(None) {
            return;
        }
        // 带上用户确认时看到的恢复对象：宿主机重新发现后对不上就拒绝，不会结束原进程去恢复另一个会话
        self.send(ClientMsg::TakeoverChecked {
            pid: info.pid,
            started: info.started,
            force,
            rows,
            cols,
            tool: expect.tool,
            cwd: expect.cwd,
            session_id: expect.session_id,
        });
    }

    pub fn kill_session(&self, session: u64) {
        self.send(ClientMsg::Kill { session });
    }

    /// 仅摘除本机界面上当前展示的终端（不向对端发结束命令；关闭已结束会话标签时用）。
    pub fn clear_term(&mut self) {
        if self.term.is_some() && self.pending_attach.take().is_some() {
            self.skip_snapshot = true;
        }
        self.term = None;
        self.term_tx = None;
    }

    pub fn attached_id(&self) -> Option<u64> {
        self.term
            .as_ref()
            .map(TermCore::session_id)
            .or(self.pending_attach.map(|p| p.0))
    }

    pub fn is_switching(&self) -> bool {
        self.switching.is_some()
    }

    /// 收取连接上到达的消息，更新模型。每帧绘制前调用。
    pub fn pump(&mut self) {
        while let Ok(ev) = self.conn.rx.try_recv() {
            match ev {
                _ if self.dead => {} // 连接已作废：Ready、Closed 也不能再改状态（比如把“换会话没有应答”的原因覆盖掉）
                ConnEvent::Ready(version) => {
                    self.version = version;
                    self.status = Status::Ready;
                    self.refresh_all();
                }
                ConnEvent::Closed(reason) => {
                    self.status = Status::Closed(reason);
                    // 终端的事件通道随之断开：丢掉发送端，界面上显示为已断开
                    self.term_tx = None;
                    self.pending_attach = None;
                    self.switching = None;
                    self.skip_snapshot = false;
                }
                ConnEvent::Msg(m) => self.apply(*m),
            }
        }
        if let Some(t) = self.term.as_mut() {
            t.pump();
        }
    }

    // 对端不会广播其他客户端的尺寸变化。按宿主机报告的尺寸取整屏，
    // 不能只改解析器大小：之前的光标移动可能已经按错误的行列数落在了别处。
    fn sync_shared_screen(&mut self, sessions: &[SessionInfo]) {
        let Some(t) = self.term.as_ref() else { return };
        if self.refresh_session.is_some() || self.pending_attach.is_some() || t.exited.is_some() {
            return;
        }
        let Some(s) = sessions
            .iter()
            .find(|s| s.id == t.session_id() && s.running)
        else {
            return;
        };
        let reported = (s.rows, s.cols);
        let grid = t.size();

        // 本端面板刚 fit 过：宿主机在 ResizeTo 生效前发出的列表仍会报旧尺寸。
        // 同一条连接上应答有序，看到本端尺寸就说明在途的旧列表都排完了。
        if self.seen_grid != Some(grid) {
            self.stale_size = self.seen_grid;
            self.seen_grid = Some(grid);
            self.checking_grid = None;
            self.stale_until = self.lists_sent.load(Ordering::SeqCst);
        }
        if self.stale_size == Some(reported) {
            if self.lists_seen <= self.stale_until {
                // 可能是 ResizeTo 生效前生成的旧列表：再查一次，不能用它覆盖刚调好的窗口。
                self.send(ClientMsg::ListSessions);
                return;
            }
            // 这份列表的请求排在 ResizeTo 之后，报的就是现在的尺寸：别的端把它改回了旧值，
            // 不是延迟。继续当旧列表只会一直重查，本端终端永远停在与宿主机不一致的尺寸上。
            self.stale_size = None;
        }
        if reported == grid {
            self.stale_size = None;
        }

        let changed = self.viewers.is_some_and(|n| n != s.attached);
        let confirmed = self.checking_grid.take() == Some(grid);
        if changed || (s.attached > 1 && reported != grid) {
            if !confirmed {
                self.checking_grid = Some(grid);
                self.send(ClientMsg::ListSessions);
                return;
            }
            self.refresh_session = Some(s.id);
            self.send(ClientMsg::Attach {
                session: s.id,
                rows: s.rows,
                cols: s.cols,
            });
        }
        self.viewers = Some(s.attached);
    }

    /// 合并两段式的项目列表：新列表里某项目的 git 字段（分支、dirty、最近提交）全空，
    /// 而已有列表里同 ID 的项目这些字段非空时，沿用已有值——骨架的“空”不代表“干净”，
    /// 不能拿它把已经显示出来的分支与改动标记抹掉。完整列表到达时 git 字段有值，正常覆盖。
    fn merge_projects(old: Vec<ProjectInfo>, fresh: Vec<ProjectInfo>) -> Vec<ProjectInfo> {
        if old.is_empty() {
            return fresh;
        }
        let by_id: std::collections::HashMap<&str, &ProjectInfo> =
            old.iter().map(|p| (p.id.as_str(), p)).collect();
        fresh
            .into_iter()
            .map(|p| {
                let git_empty = p.branch.is_none()
                    && !p.dirty
                    && p.last_commit.is_none()
                    && p.last_commit_time.is_none();
                if git_empty {
                    if let Some(old) = by_id.get(p.id.as_str()) {
                        let old_git_empty = old.branch.is_none()
                            && !old.dirty
                            && old.last_commit.is_none()
                            && old.last_commit_time.is_none();
                        if !old_git_empty {
                            return ProjectInfo {
                                branch: old.branch.clone(),
                                dirty: old.dirty,
                                last_commit: old.last_commit.clone(),
                                last_commit_time: old.last_commit_time,
                                ..p
                            };
                        }
                    }
                }
                p
            })
            .collect()
    }

    fn apply(&mut self, m: HostMsg) {
        match m {
            HostMsg::Hello { .. } => {}
            HostMsg::Tools(t) => self.tools = crate::order_tools(t),
            HostMsg::Sessions(s) => {
                // 宿主机偶尔会不请自来地推一份列表（结束会话失败时），不能让序号跑到请求数前面。
                self.lists_seen = (self.lists_seen + 1).min(self.lists_sent.load(Ordering::SeqCst));
                self.sync_shared_screen(&s);
                self.sessions = s;
                self.sessions_loaded = true;
            }
            HostMsg::Projects(p) => {
                // 先算“已经不在列表里的项目”（被关闭）：它名下的 git 状态、diff 缓存和请求
                // 记账一并清掉，迟到的应答找不到对应的请求编号，被忽略，也不会触发补发。
                // 注意要在合并之前用旧列表算，否则旧列表被 take 走后就什么都看不到了。
                let gone: Vec<String> = self
                    .projects
                    .iter()
                    .filter(|old| self.projects_loaded && !p.iter().any(|n| n.id == old.id))
                    .map(|old| old.id.clone())
                    .collect();
                for id in gone {
                    self.git.forget_project(&id);
                    self.git_status.remove(&id);
                    self.diffs.retain(|(project, _), _| project != &id);
                    self.dirs.retain(|(project, _), _| project != &id);
                    self.files.retain(|(project, _), _| project != &id);
                    self.forget_project_state(&id);
                }
                // 项目列表是两段式：先骨架（git 字段为空），后台补齐后再推完整的。
                // 骨架的“空”不代表“干净”，不能拿它覆盖已经显示出来的分支与改动标记。
                self.projects = Self::merge_projects(std::mem::take(&mut self.projects), p);
                self.projects_loaded = true;
            }
            HostMsg::External(e) => self.externals = e,
            HostMsg::Dir {
                project,
                path,
                entries,
            } => {
                self.dirs.insert((project, path), entries);
            }
            HostMsg::File {
                project,
                path,
                size,
                truncated,
                binary,
                data,
                rev,
            } => {
                let (text, valid_utf8) = decode_file_text(binary, &data);
                // 不是合法 UTF-8 的文件只能看：有损解码后再写回会把原始字节永久换成 U+FFFD，所以不给版本号，界面据此禁用编辑。
                let rev = if valid_utf8 { rev } else { String::new() };
                self.files.insert(
                    (project, path),
                    RemoteFile {
                        size,
                        truncated,
                        binary,
                        text,
                        rev,
                    },
                );
            }
            HostMsg::GitReply { id, result } => {
                use rd_core::proto::GitResult;
                // 应答的种类要和请求对得上（状态请求回 Status，diff 请求回 Diff）：对不上说明对端出了问题，
                // 按失败处理（用户可以重试），不能白白消耗掉这个编号、让真正的应答之后被当成重复
                let mismatch = match (self.git.key_of(id), &result) {
                    (Some(GitKey::Status(_)), GitResult::Diff { .. })
                    | (Some(GitKey::Diff(..)), GitResult::Status(_)) => {
                        Some("protocol error: reply does not match the request".to_string())
                    }
                    _ => None,
                };
                let failed = mismatch.or(match &result {
                    GitResult::Failed(e) => Some(e.clone()),
                    _ => None,
                });
                // 只有当前在途的那个请求的应答有效；被取代的、重复的、项目已关闭的一律忽略
                let Some(settled) = self.git.on_reply(id, failed) else {
                    return;
                };
                match (result, &settled.key) {
                    _ if settled.failed => {} // 失败（含种类对不上）：状态已经记在 GitSync 里，不写缓存
                    (GitResult::Status(text), GitKey::Status(project)) => {
                        self.git_status.insert(project.clone(), text);
                    }
                    (GitResult::Diff { text, truncated }, GitKey::Diff(project, path)) => {
                        self.diffs.insert(
                            (project.clone(), path.clone()),
                            RemoteDiff { text, truncated },
                        );
                    }
                    _ => {} // 失败：状态已经记在 GitSync 里；种类对不上的应答不当作结果
                }
                self.send_git(settled.follow_up);
            }
            // 无编号的 git 应答只发给没有用编号请求的客户端（手机端、协议 4、5）；桌面端不会收到，收到也不当作结果
            HostMsg::GitStatus { .. } | HostMsg::GitDiff { .. } => {}
            HostMsg::GitFailed { message, .. } => self.notices.push((message, true)),
            HostMsg::Written {
                project,
                path,
                size,
                rev,
            } => {
                // 缓存里的文本和版本号必须成对：这里只登记回执，不单独改版本号。
                // 界面核对出是自己哪一次保存后会一起更新文本与版本；对不上（比如保存后立刻放弃了编辑）就重新读一遍。
                let _ = size;
                self.written.push((project.clone(), path.clone(), rev));
                self.read_file(&project, &path);
                self.notices.push((format!("已保存 {path}"), false));
                self.last_written = Some((project, path));
            }
            HostMsg::Attached {
                session,
                rows,
                cols,
            } => {
                // 宿主机串行应答挂接。刷新途中用户可能已切走，不能让旧回执消耗新的切换请求。
                if let Some(id) = self.refresh_session.take() {
                    if id == session && self.term.as_ref().is_some_and(|t| t.session_id() == id) {
                        self.pending_attach = Some((session, rows, cols));
                    } else {
                        self.skip_snapshot = true;
                    }
                    return;
                }
                self.viewers = None;
                self.checking_grid = None;
                // 换了会话：旧终端丢掉（不结束会话），等紧随其后的快照
                self.term = None;
                self.term_tx = None;
                if self
                    .switching
                    .is_some_and(|(_, expect)| expect.is_some_and(|e| e != session))
                {
                    // 不是现在要的那个会话（上一次超时的请求迟到了）：连同它的快照一起忽略
                    self.skip_snapshot = true;
                } else {
                    self.pending_attach = Some((session, rows, cols));
                }
            }
            HostMsg::Snapshot(bytes) => {
                if std::mem::take(&mut self.skip_snapshot) {
                    return;
                }
                if let Some((id, rows, cols)) = self.pending_attach.take() {
                    if let Some(t) = self.term.as_mut().filter(|t| t.session_id() == id) {
                        t.restore_remote(rows, cols, &bytes);
                        self.seen_grid = Some((rows, cols));
                        self.stale_size = None;
                        return;
                    }
                    self.switching = None;
                    let (tx, rx) = mpsc::channel();
                    let io = Arc::new(ConnIo {
                        tx: self.conn.tx.clone(),
                        session: id,
                    });
                    self.term = Some(TermCore::remote(
                        id,
                        rows,
                        cols,
                        &bytes,
                        io,
                        rx,
                        self.notify.clone(),
                    ));
                    self.term_tx = Some(tx);
                    self.seen_grid = Some((rows, cols));
                    self.stale_size = None;
                    self.viewers = None;
                    self.send(ClientMsg::ListSessions);
                } else if self.switching.is_none() {
                    // 没有在途的挂接却来了快照：宿主机因为本连接消费太慢丢弃了订阅，重新挂接后单独下发的整屏快照
                    // （协议上它不带 Attached）。不应用的话，之后的增量输出叠在一个已经缺了内容的画面上，用户对着错误的画面操作。
                    // 用新快照重建终端：尺寸沿用当前的，之后的输出走新的通道。
                    if let Some(old) = &self.term {
                        let (id, (rows, cols)) = (old.session_id(), old.size());
                        let (tx, rx) = mpsc::channel();
                        let io = Arc::new(ConnIo {
                            tx: self.conn.tx.clone(),
                            session: id,
                        });
                        self.term = Some(TermCore::remote(
                            id,
                            rows,
                            cols,
                            &bytes,
                            io,
                            rx,
                            self.notify.clone(),
                        ));
                        self.term_tx = Some(tx);
                    }
                }
            }
            HostMsg::Output(b) => {
                // 挂接应答（Attached）与快照（Snapshot）之间的 Output 是宿主机补发的滚动历史（协议 7 起，给手机翻看用）。
                // 桌面终端靠快照还原整屏、自己保留滚动，不用这份历史；刷新同一会话时终端还在，
                // 放行的话每次刷新都会把整段历史追加进现有的滚动缓冲里。
                if self.pending_attach.is_some() || self.skip_snapshot {
                    return;
                }
                if let Some(tx) = &self.term_tx {
                    let _ = tx.send(SessionEvent::Output(b));
                }
            }
            HostMsg::Exited { session, code } => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.id == session) {
                    s.running = false;
                }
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
            // “会话在等你”（推送第 0 步）：桌面端先记一条提示，系统通知后续接
            HostMsg::SessionWaiting { tool, .. } => {
                self.notices.push((format!("{tool} 会话在等你"), false));
            }
            HostMsg::Error(e) => self.notices.push((e, true)),
            HostMsg::ProjectReply { id, result } => self.on_project_reply(id, result),
            HostMsg::SwitchFailed(e) => {
                if self.refresh_session.take().is_some() {
                    self.notices.push((e, true));
                    return;
                }
                // 只有换会话自己的失败才解除“在途”：别的请求（读文件、git…）的错误不会让门控提前放开
                self.switching = None;
                self.notices.push((e, true));
            }
        }
    }
}

/// 把对端发来的文件字节转成显示用文本；第二个值表示字节是不是合法 UTF-8（二进制文件按合法处理，本来就不可编辑）。
fn decode_file_text(binary: bool, data: &[u8]) -> (String, bool) {
    if binary {
        return (String::new(), true);
    }
    match std::str::from_utf8(data) {
        Ok(s) => (s.to_string(), true),
        Err(_) => (String::from_utf8_lossy(data).into_owned(), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_utf8_file_is_shown_but_flagged_so_it_cannot_be_written_back() {
        assert_eq!(
            decode_file_text(false, "你好\n".as_bytes()),
            ("你好\n".into(), true)
        );
        let (text, ok) = decode_file_text(false, b"ok \xff\xfe bytes");
        assert!(!ok);
        assert!(text.contains('\u{FFFD}'));
    }

    fn project(id: &str, branch: Option<&str>, dirty: bool) -> rd_core::proto::ProjectInfo {
        rd_core::proto::ProjectInfo {
            id: id.into(),
            name: id.into(),
            rel_path: id.into(),
            branch: branch.map(Into::into),
            dirty,
            last_commit: branch.map(|_| "abc 提交".into()),
            last_commit_time: branch.map(|_| 100),
        }
    }

    /// 项目列表两段式：git 字段全空的骨架不能抹掉已经显示的分支与改动标记。
    /// 去掉合并逻辑后，第一条断言失败（骨架直接覆盖）。
    #[test]
    fn skeleton_project_list_keeps_git_info_already_shown() {
        let mut f = Fake::new();
        f.h.apply(HostMsg::Projects(vec![project("p", Some("main"), true)]));
        f.h.apply(HostMsg::Projects(vec![project("p", None, false)]));
        let p = &f.h.projects[0];
        assert_eq!(p.branch.as_deref(), Some("main"), "骨架的“空”不代表干净");
        assert!(p.dirty);
        assert_eq!(p.last_commit.as_deref(), Some("abc 提交"));

        // 完整列表到达：正常覆盖，改动标记可以由真变假
        f.h.apply(HostMsg::Projects(vec![project("p", Some("dev"), false)]));
        let p = &f.h.projects[0];
        assert_eq!(p.branch.as_deref(), Some("dev"));
        assert!(!p.dirty);
    }

    /// 骨架里新出现的项目没有旧值可沿用，保持为空；已不在列表里的项目不残留。
    #[test]
    fn skeleton_project_list_drops_closed_projects_and_adds_new_ones_empty() {
        let mut f = Fake::new();
        f.h.apply(HostMsg::Projects(vec![
            project("p", Some("main"), true),
            project("q", Some("main"), false),
        ]));
        f.h.apply(HostMsg::Projects(vec![
            project("q", None, false),
            project("r", None, false),
        ]));
        let ids: Vec<&str> = f.h.projects.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["q", "r"], "p 已关闭，不能残留");
        assert_eq!(
            f.h.projects[0].branch.as_deref(),
            Some("main"),
            "q 沿用旧值"
        );
        assert!(f.h.projects[1].branch.is_none(), "新项目没有旧值，保持为空");
    }

    /// 一台没有网络的 RemoteHost：发出的请求进 `sent`，应答由测试用 `apply` 灌进去（可以任意乱序、重复）。
    struct Fake {
        h: RemoteHost,
        sent: tokio::sync::mpsc::UnboundedReceiver<ClientMsg>,
        _rt: Runtime,
    }

    impl Fake {
        fn new() -> Self {
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let (tx, sent) = tokio::sync::mpsc::unbounded_channel();
            let (_ev_tx, ev_rx) = mpsc::channel();
            let task = rt.spawn(async {});
            let entry = HostEntry {
                id: vec![1],
                name: "fake".into(),
                online: true,
                fingerprint: String::new(),
            };
            let h = RemoteHost::new(
                entry,
                Conn {
                    tx,
                    rx: ev_rx,
                    task,
                },
                Arc::new(|| {}),
            );
            Fake { h, sent, _rt: rt }
        }
        /// 到目前为止发出的 git 请求：`(编号, 内容)`。
        fn requests(&mut self) -> Vec<(u64, rd_core::proto::GitRequest)> {
            let mut out = vec![];
            while let Ok(m) = self.sent.try_recv() {
                match m {
                    ClientMsg::GitReq { id, req } => out.push((id, req)),
                    ClientMsg::GitStatus { .. } | ClientMsg::GitDiff { .. } => {
                        panic!("桌面端必须用带编号的请求")
                    }
                    _ => {}
                }
            }
            out
        }
        /// 恰好发出一个请求，返回它的编号。
        fn one(&mut self) -> u64 {
            let r = self.requests();
            assert_eq!(r.len(), 1, "{r:?}");
            r[0].0
        }
        fn status_ok(&mut self, id: u64, text: &str) {
            self.h.apply(HostMsg::GitReply {
                id,
                result: rd_core::proto::GitResult::Status(text.into()),
            });
        }
        fn diff_ok(&mut self, id: u64, text: &str) {
            self.h.apply(HostMsg::GitReply {
                id,
                result: rd_core::proto::GitResult::Diff {
                    text: text.into(),
                    truncated: false,
                },
            });
        }
        fn failed(&mut self, id: u64, why: &str) {
            self.h.apply(HostMsg::GitReply {
                id,
                result: rd_core::proto::GitResult::Failed(why.into()),
            });
        }
        /// 到目前为止发出的全部请求（按发出顺序），顺便清空队列。
        fn drain_sent(&mut self) -> Vec<ClientMsg> {
            let mut out = vec![];
            while let Ok(m) = self.sent.try_recv() {
                out.push(m);
            }
            out
        }
    }

    fn wire_session(id: u64, rows: u16, cols: u16, attached: u32) -> rd_core::proto::SessionInfo {
        rd_core::proto::SessionInfo {
            id,
            name: "sh".into(),
            rows,
            cols,
            running: true,
            exit_code: None,
            attached,
        }
    }

    /// 重新挂接同一个会话（刷新）时，宿主机在快照之前补发滚动历史。桌面终端还在，
    /// 历史不能被当成新输出追加进它的滚动缓冲。
    #[test]
    fn history_replayed_before_the_snapshot_is_not_appended_to_the_live_terminal() {
        let mut f = Fake::new();
        f.h.apply(HostMsg::Attached {
            session: 7,
            rows: 5,
            cols: 20,
        });
        f.h.apply(HostMsg::Snapshot(b"first".to_vec()));
        // 刷新：同一会话重新挂接，终端保留
        f.h.refresh_session = Some(7);
        f.h.apply(HostMsg::Attached {
            session: 7,
            rows: 5,
            cols: 20,
        });
        f.h.apply(HostMsg::Output(b"\r\nOLD-HISTORY".to_vec()));
        f.h.term.as_mut().unwrap().pump();
        let before_snapshot = f.h.term.as_ref().unwrap().screen().contents();
        assert!(
            !before_snapshot.contains("OLD-HISTORY"),
            "补发的历史不能写进现有终端：{before_snapshot:?}"
        );
        f.h.apply(HostMsg::Snapshot(b"\x1b[2J\x1b[Hnow".to_vec()));
        // 快照之后的才是实时输出
        f.h.apply(HostMsg::Output(b"!".to_vec()));
        let t = f.h.term.as_mut().unwrap();
        t.pump();
        assert!(
            t.screen().contents().contains("now!"),
            "{:?}",
            t.screen().contents()
        );
    }

    /// 宿主机因为本连接消费太慢丢弃订阅、重新挂接后，会单独下发一份整屏快照（不带 Attached）。
    /// 以前只在“有在途挂接”时才应用快照，这份被忽略，之后的增量输出叠在缺了内容的画面上。
    #[test]
    fn a_resync_snapshot_without_an_attach_replaces_the_stale_screen() {
        let mut f = Fake::new();
        f.h.apply(HostMsg::Attached {
            session: 7,
            rows: 5,
            cols: 20,
        });
        f.h.apply(HostMsg::Snapshot(b"first".to_vec()));
        f.h.apply(HostMsg::Output(b" more".to_vec()));
        f.h.term.as_mut().unwrap().pump();
        assert!(f
            .h
            .term
            .as_ref()
            .unwrap()
            .screen()
            .contents()
            .contains("first more"));

        // 本连接来不及消费、被宿主机丢弃订阅：错过了一些输出，随后收到重同步的整屏快照
        f.h.apply(HostMsg::Snapshot(b"\x1b[2J\x1b[Hresynced screen".to_vec()));
        let t = f.h.term.as_mut().unwrap();
        t.pump();
        let text = t.screen().contents();
        assert!(
            text.contains("resynced screen") && !text.contains("first"),
            "旧画面要被快照替换：{text:?}"
        );
        assert_eq!((t.session_id(), t.size()), (7, (5, 20)), "会话与尺寸沿用");
        // 之后的增量输出接在新画面后面
        f.h.apply(HostMsg::Output(b"!".to_vec()));
        let t = f.h.term.as_mut().unwrap();
        t.pump();
        assert!(
            t.screen().contents().contains("resynced screen!"),
            "{:?}",
            t.screen().contents()
        );
    }

    /// 远程接管必须带上用户确认时看到的恢复对象（工具、目录、会话 ID），宿主机据此在发信号之前核对；
    /// 没有会话可恢复的才退回旧消息（宿主机会以“没有会话 ID”拒绝）。
    #[test]
    fn a_remote_takeover_carries_the_session_the_user_confirmed() {
        use rd_core::proto::{ExternalInfo, ExternalStatus};
        let mut f = Fake::new();
        let info = ExternalInfo {
            pid: 7,
            started: 8,
            tool: "codex".into(),
            cwd: "/work/p".into(),
            session_id: Some("sess-A".into()),
            confirmed: false,
            status: ExternalStatus::Idle,
            tty: "t".into(),
        };
        f.h.take_over(&info, true, 30, 100);
        match f.sent.try_recv().expect("应当发出接管请求") {
            ClientMsg::TakeoverChecked {
                pid,
                started,
                force,
                rows,
                cols,
                tool,
                cwd,
                session_id,
            } => {
                assert_eq!((pid, started, force, rows, cols), (7, 8, true, 30, 100));
                assert_eq!(
                    (tool.as_str(), cwd.as_str(), session_id.as_str()),
                    ("codex", "/work/p", "sess-A")
                );
            }
            other => panic!("必须带上确认时的恢复对象：{other:?}"),
        }
        // 没有会话可恢复：不发任何接管消息（不退回旧消息），也不进入“切换中”
        let mut none = info.clone();
        none.session_id = None;
        let mut g = Fake::new();
        g.h.take_over(&none, true, 30, 100);
        assert!(g.sent.try_recv().is_err(), "不带恢复对象的接管不能发出");
        assert!(g.h.switching.is_none(), "没发请求就不能进入切换中");
    }

    /// 换会话期间（`switching`）来的快照仍然不能乱套：不属于任何挂接的快照在这时被忽略（新会话自己的快照稍后到）。
    #[test]
    fn a_snapshot_during_a_switch_is_still_ignored() {
        let mut f = Fake::new();
        f.h.apply(HostMsg::Attached {
            session: 7,
            rows: 5,
            cols: 20,
        });
        f.h.apply(HostMsg::Snapshot(b"first".to_vec()));
        f.h.switching = Some((Instant::now(), Some(9)));
        f.h.apply(HostMsg::Snapshot(b"stray".to_vec()));
        f.h.term.as_mut().unwrap().pump();
        assert!(f
            .h
            .term
            .as_ref()
            .unwrap()
            .screen()
            .contents()
            .contains("first"));
    }

    /// 刚连上时宿主机发来的列表可能在本端 fit 之前就生成了，尺寸是旧的。
    /// 旧尺寸不能触发 Attach 覆盖刚调好的窗口：先复查一次，复查回来一致就不动。
    #[test]
    fn a_stale_size_in_the_first_list_does_not_overwrite_the_fresh_window() {
        let mut f = Fake::new();
        f.h.apply(HostMsg::Attached {
            session: 7,
            rows: 16,
            cols: 42,
        });
        f.h.apply(HostMsg::Snapshot(b"screen".to_vec()));
        assert_eq!(f.h.term.as_ref().unwrap().size(), (16, 42));
        f.drain_sent(); // 挂接后自动发的 ListSessions

        // 基线：两个订阅者，尺寸与本地一致，记下 viewers。
        f.h.apply(HostMsg::Sessions(vec![wire_session(7, 16, 42, 2)]));
        assert!(f.drain_sent().is_empty(), "尺寸一致不该重新挂接");

        // 旧列表：38×58 是本端 fit 成 16×42 之前的尺寸，订阅者没变。
        f.h.apply(HostMsg::Sessions(vec![wire_session(7, 38, 58, 2)]));
        let sent = f.drain_sent();
        assert!(
            sent.contains(&ClientMsg::ListSessions),
            "尺寸不符要先复查：{sent:?}"
        );
        assert!(
            !sent.iter().any(|m| matches!(m, ClientMsg::Attach { .. })),
            "不能用旧尺寸 Attach 覆盖刚调好的窗口：{sent:?}"
        );
        assert_eq!(f.h.term.as_ref().unwrap().size(), (16, 42));

        // 复查回来：宿主机已按 ResizeTo 更新，尺寸与本地一致，不再挂接。
        f.h.apply(HostMsg::Sessions(vec![wire_session(7, 16, 42, 2)]));
        let sent = f.drain_sent();
        assert!(
            !sent.iter().any(|m| matches!(m, ClientMsg::Attach { .. })),
            "复查一致后不该挂接：{sent:?}"
        );
        assert_eq!(f.h.term.as_ref().unwrap().size(), (16, 42));
    }

    /// 连上后本端 fit 到 16×42，宿主机在 ResizeTo 生效前连发两份 38×58 的旧列表。
    /// 两份旧列表都不能把刚调好的窗口覆盖回旧尺寸。
    #[test]
    fn repeated_stale_size_lists_do_not_overwrite_the_fresh_window() {
        let mut f = Fake::new();
        // 挂接时宿主机报 38×58，本端面板 fit 成 16×42，已发出 ResizeTo。
        f.h.apply(HostMsg::Attached {
            session: 7,
            rows: 38,
            cols: 58,
        });
        f.h.apply(HostMsg::Snapshot(b"screen".to_vec()));
        f.h.term.as_mut().unwrap().fit(16, 42);
        assert_eq!(f.h.term.as_ref().unwrap().size(), (16, 42));
        f.drain_sent();

        // 两份在 ResizeTo 生效前生成的旧列表，尺寸都是 38×58。
        for _ in 0..2 {
            f.h.apply(HostMsg::Sessions(vec![wire_session(7, 38, 58, 2)]));
            let sent = f.drain_sent();
            assert!(
                !sent.iter().any(|m| matches!(m, ClientMsg::Attach { .. })),
                "旧尺寸不能重新挂接覆盖刚调好的窗口：{sent:?}"
            );
            assert_eq!(f.h.term.as_ref().unwrap().size(), (16, 42));
        }
    }

    /// 本端 fit 之前会话是 38×58；fit 成 46×58 发出 ResizeTo 后，别的端（宿主机窗口）又把共享尺寸改回 38×58。
    /// 宿主机报的 38×58 与“旧尺寸”相同，但它是排在 ResizeTo 之后的请求的应答，是真实变化，
    /// 不能一直当作迟到的旧列表重查：否则本端终端永远停在 46 行，与宿主机不一致。
    #[test]
    fn a_size_equal_to_the_old_one_is_real_once_the_probe_sent_after_resize_comes_back() {
        let mut f = Fake::new();
        f.h.apply(HostMsg::Attached {
            session: 7,
            rows: 38,
            cols: 58,
        });
        f.h.apply(HostMsg::Snapshot(b"screen".to_vec())); // 自动发出第 1 次 ListSessions
        f.h.apply(HostMsg::Sessions(vec![wire_session(7, 38, 58, 2)])); // 第 1 份：基线
        f.drain_sent();

        // 本端面板更高：fit 成 46×58 并发出 ResizeTo。此时已有第 2 次请求在途（可能早于 ResizeTo 生成）。
        f.h.term.as_mut().unwrap().fit(46, 58);
        assert_eq!(f.h.term.as_ref().unwrap().size(), (46, 58));
        f.h.send(ClientMsg::ListSessions);
        f.drain_sent();

        // 第 2 份：38×58、三个订阅者。请求早于本端发现尺寸变化，可能是旧列表：只复查，不挂接。
        f.h.apply(HostMsg::Sessions(vec![wire_session(7, 38, 58, 3)]));
        let sent = f.drain_sent();
        assert!(sent.contains(&ClientMsg::ListSessions), "要复查：{sent:?}");
        assert!(
            !sent.iter().any(|m| matches!(m, ClientMsg::Attach { .. })),
            "在途的可能是旧列表，不能直接挂接：{sent:?}"
        );

        // 第 3 份：复查的应答，排在 ResizeTo 之后，仍是 38×58 = 真的被改回去了。
        // 订阅者数变了（2→3），先再确认一次尺寸，不能因为“与旧尺寸相同”而永远只复查。
        f.h.apply(HostMsg::Sessions(vec![wire_session(7, 38, 58, 3)]));
        let sent = f.drain_sent();
        assert!(
            sent.contains(&ClientMsg::ListSessions),
            "要再确认：{sent:?}"
        );

        // 第 4 份：确认一致，按宿主机的尺寸整屏重取。
        f.h.apply(HostMsg::Sessions(vec![wire_session(7, 38, 58, 3)]));
        let sent = f.drain_sent();
        assert!(
            sent.iter().any(|m| matches!(
                m,
                ClientMsg::Attach {
                    session: 7,
                    rows: 38,
                    cols: 58
                }
            )),
            "宿主机尺寸确认变了，必须按它重新挂接：{sent:?}"
        );
    }

    /// 复查后仍不一致说明是另一端真的改了尺寸：按新尺寸整屏重取，
    /// 且不把本端面板尺寸(last_fit)改掉，避免跟着同步把窗口拉来拉去。
    #[test]
    fn a_confirmed_shared_size_change_refreshes_the_whole_screen() {
        let mut f = Fake::new();
        f.h.apply(HostMsg::Attached {
            session: 7,
            rows: 38,
            cols: 58,
        });
        f.h.apply(HostMsg::Snapshot(b"screen".to_vec()));
        f.drain_sent();
        f.h.term.as_mut().unwrap().fit(38, 58);
        assert_eq!(f.h.term.as_ref().unwrap().last_fit(), Some((38, 58)));
        f.drain_sent();

        // 手机弹键盘：列表报 16×42、挂接数 3。第一次不符先复查。
        f.h.apply(HostMsg::Sessions(vec![wire_session(7, 16, 42, 3)]));
        assert!(
            f.drain_sent().contains(&ClientMsg::ListSessions),
            "第一次不符先复查"
        );
        // 复查仍报 16×42：确认是真变化，按新尺寸重新挂接。
        f.h.apply(HostMsg::Sessions(vec![wire_session(7, 16, 42, 3)]));
        let sent = f.drain_sent();
        assert!(
            sent.contains(&ClientMsg::Attach {
                session: 7,
                rows: 16,
                cols: 42
            }),
            "确认后按新尺寸重取快照：{sent:?}"
        );
        assert_eq!(f.h.refresh_session, Some(7));

        // 宿主机回 Attached + 快照：原地覆盖，尺寸跟着变，本端面板尺寸不动。
        f.h.apply(HostMsg::Attached {
            session: 7,
            rows: 16,
            cols: 42,
        });
        f.h.apply(HostMsg::Snapshot(b"\x1b[2J\x1b[Hresized".to_vec()));
        let t = f.h.term.as_ref().unwrap();
        assert_eq!(t.size(), (16, 42));
        assert_eq!(t.last_fit(), Some((38, 58)), "本端面板尺寸不随同步改变");
        assert!(t.screen().contents().contains("resized"));
        assert!(f.h.refresh_session.is_none());
    }

    /// 同步重取快照途中切到别的会话：宿主机串行先回的旧 Attached/快照
    /// 不能把旧会话的终端装回来，也不能消耗切到新会话的在途请求。
    #[test]
    fn a_session_switch_during_a_sync_refresh_ignores_the_stale_snapshot() {
        let mut f = Fake::new();
        f.h.apply(HostMsg::Attached {
            session: 7,
            rows: 16,
            cols: 42,
        });
        f.h.apply(HostMsg::Snapshot(b"seven".to_vec()));
        f.drain_sent();

        // 订阅者变化触发一次同步，两次列表后进入 refresh_session 在途。
        f.h.apply(HostMsg::Sessions(vec![wire_session(7, 16, 42, 2)]));
        f.drain_sent();
        f.h.apply(HostMsg::Sessions(vec![wire_session(7, 16, 42, 3)]));
        assert!(f.drain_sent().contains(&ClientMsg::ListSessions));
        f.h.apply(HostMsg::Sessions(vec![wire_session(7, 16, 42, 3)]));
        assert!(f
            .drain_sent()
            .iter()
            .any(|m| matches!(m, ClientMsg::Attach { session: 7, .. })));
        assert_eq!(f.h.refresh_session, Some(7));

        // 用户切到会话 8：旧终端冻结，切换请求发出。
        f.h.attach(8, 24, 80);
        assert!(f.h.term.is_none());
        assert!(f
            .drain_sent()
            .iter()
            .any(|m| matches!(m, ClientMsg::Attach { session: 8, .. })));

        // 宿主机串行先回同步的迟到回执：不能建出会话 7 的终端。
        f.h.apply(HostMsg::Attached {
            session: 7,
            rows: 16,
            cols: 42,
        });
        f.h.apply(HostMsg::Snapshot(b"stale seven".to_vec()));
        assert_eq!(f.h.attached_id(), None, "迟到的同步快照不能把会话 7 装回来");
        assert!(f.h.is_switching(), "同步回执不能消耗切到会话 8 的在途请求");

        // 再回切换的回执：正常挂上会话 8。
        f.h.apply(HostMsg::Attached {
            session: 8,
            rows: 24,
            cols: 80,
        });
        f.h.apply(HostMsg::Snapshot(b"eight".to_vec()));
        assert_eq!(f.h.attached_id(), Some(8));
        assert!(!f.h.is_switching());
        let t = f.h.term.as_mut().unwrap();
        t.pump();
        let text = t.screen().contents();
        assert!(
            text.contains("eight") && !text.contains("seven"),
            "{text:?}"
        );
    }

    /// 同步刷新的 Attach 失败，不能解除用户正在进行的切换在途标记。
    #[test]
    fn a_failed_sync_refresh_does_not_release_the_pending_switch() {
        let mut f = Fake::new();
        f.h.apply(HostMsg::Attached {
            session: 7,
            rows: 16,
            cols: 42,
        });
        f.h.apply(HostMsg::Snapshot(b"seven".to_vec()));
        f.drain_sent();

        f.h.apply(HostMsg::Sessions(vec![wire_session(7, 16, 42, 2)]));
        f.drain_sent();
        f.h.apply(HostMsg::Sessions(vec![wire_session(7, 16, 42, 3)]));
        f.drain_sent();
        f.h.apply(HostMsg::Sessions(vec![wire_session(7, 16, 42, 3)]));
        f.drain_sent();
        assert_eq!(f.h.refresh_session, Some(7));

        f.h.attach(8, 24, 80);
        f.drain_sent();
        assert!(f.h.is_switching());

        // 刷新那条 Attach 失败：只记提示，不能清掉切到会话 8 的在途标记。
        f.h.apply(HostMsg::SwitchFailed("attach failed".into()));
        assert!(f.h.is_switching(), "刷新失败不能解除切会话的在途标记");
        assert!(f.h.refresh_session.is_none());
        assert!(f
            .h
            .take_notices()
            .iter()
            .any(|(m, err)| *err && m.contains("attach failed")));
    }

    #[test]
    fn the_desktop_asks_with_numbered_requests_once_per_frame_loop() {
        let mut f = Fake::new();
        for _ in 0..500 {
            assert_eq!(f.h.ensure_git("p"), Load::Loading);
        }
        let id = f.one();
        f.failed(id, "not a git repository");
        for _ in 0..500 {
            assert_eq!(
                f.h.ensure_git("p"),
                Load::Failed("not a git repository".into())
            );
            f.h.poll_git("p");
        }
        assert!(f.requests().is_empty(), "失败后不自动重发");
        f.h.refresh_git("p");
        let id = f.one();
        f.status_ok(id, " M a.rs\n");
        assert_eq!(f.h.ensure_git("p"), Load::Ready);
        assert_eq!(f.h.git_note("p"), None);
        assert_eq!(
            f.h.git_status.get("p").map(String::as_str),
            Some(" M a.rs\n")
        );
    }

    /// R15-01 的完整时序，经过真正的 `apply`：A 卡住 30 秒以上，用户手动刷新发出 B，B 因队满立刻失败，A 随后才成功。
    /// 缓存里不能出现 A 的内容、状态要保持 B 的失败、后台轮询不能恢复。
    #[test]
    fn a_stuck_request_answering_after_its_replacement_failed_changes_nothing() {
        let mut f = Fake::new();
        f.h.poll_git("p");
        let a = f.one();
        f.h.git.age(
            &GitKey::Status("p".into()),
            crate::git_sync::STUCK + Duration::from_secs(1),
        );
        f.h.refresh_git("p");
        let b = f.one();
        assert_ne!(a, b);
        f.failed(b, "too many pending requests");
        f.status_ok(a, "A-STALE-BODY");
        assert!(
            !f.h.git_status.contains_key("p"),
            "被取代的请求的内容不能进缓存"
        );
        assert!(matches!(f.h.ensure_git("p"), Load::Failed(e) if e.contains("too many pending")));
        for _ in 0..50 {
            f.h.poll_git("p");
        }
        assert!(f.requests().is_empty(), "失败状态下轮询不能恢复");
    }

    #[test]
    fn a_follow_up_refresh_replaces_the_cache_and_a_failed_one_flags_it_stale() {
        let mut f = Fake::new();
        f.h.poll_git("p");
        let a = f.one();
        f.h.refresh_git("p"); // 在途：记补发
        assert!(f.requests().is_empty());
        f.status_ok(a, "first");
        let b = f.one(); // A 回来后补发 B
        assert_eq!(f.h.git_status.get("p").map(String::as_str), Some("first"));
        f.failed(b, "boom");
        assert_eq!(f.h.ensure_git("p"), Load::Ready, "有旧内容仍显示它");
        assert!(
            f.h.git_note("p")
                .is_some_and(|n| n.contains("刷新失败") && n.contains("boom")),
            "旧内容必须标明可能已过期"
        );
        f.h.poll_git("p");
        assert!(f.requests().is_empty());
    }

    /// 种类对不上的应答：按失败处理（可重试），不能写进缓存，也不能白白消耗编号让之后真正的应答被当成重复。
    #[test]
    fn a_reply_of_the_wrong_kind_fails_the_request_instead_of_hanging_it() {
        let mut f = Fake::new();
        f.h.poll_git("p");
        let a = f.one();
        f.diff_ok(a, "a diff answering a status request");
        assert!(
            !f.h.git_status.contains_key("p"),
            "种类对不上的应答不能当作状态"
        );
        // 明确的失败状态，用户可以重试；不是永远转圈
        assert!(matches!(f.h.ensure_git("p"), Load::Failed(e) if e.contains("does not match")));
        f.h.refresh_git("p");
        let b = f.one();
        f.status_ok(b, "real");
        assert_eq!(f.h.git_status.get("p").map(String::as_str), Some("real"));
        // 不认识的编号：忽略
        f.status_ok(9999, "from nowhere");
        assert_eq!(f.h.git_status.get("p").map(String::as_str), Some("real"));
    }

    #[test]
    fn clicking_a_diff_drops_the_old_body_unless_a_request_is_in_flight() {
        let mut f = Fake::new();
        f.h.request_diff("p", Some("a.rs"));
        let a = f.one();
        f.diff_ok(a, "OLD BODY");
        assert_eq!(f.h.diff_load("p", Some("a.rs")), Load::Ready);
        // 没有请求在途：点击丢掉旧正文，失败后显示失败原因，不是旧正文
        f.h.request_diff("p", Some("a.rs"));
        let b = f.one();
        assert_eq!(f.h.diff_load("p", Some("a.rs")), Load::Loading);
        f.failed(b, "diff failed");
        assert_eq!(
            f.h.diff_load("p", Some("a.rs")),
            Load::Failed("diff failed".into())
        );
        for _ in 0..50 {
            f.h.poll_diff("p", Some("a.rs"));
        }
        assert!(f.requests().is_empty());
        // 有请求在途（后台轮询）时点击：保留旧正文不闪空白，回来后补发
        f.h.request_diff("p", Some("a.rs"));
        let c = f.one();
        f.diff_ok(c, "BODY");
        f.h.poll_diff("p", Some("a.rs"));
        let d = f.one();
        f.h.request_diff("p", Some("a.rs"));
        assert_eq!(
            f.h.diff_load("p", Some("a.rs")),
            Load::Ready,
            "在途时保留旧正文"
        );
        f.diff_ok(d, "BODY2");
        let e = f.one();
        f.failed(e, "boom");
        assert!(f
            .h
            .diff_note("p", Some("a.rs"))
            .is_some_and(|n| n.contains("boom")));
    }

    /// 项目被关闭：它的缓存和请求记账一并清掉，迟到的应答被忽略，也不会触发补发。
    #[test]
    fn closing_a_project_forgets_its_git_state_and_ignores_late_answers() {
        let mut f = Fake::new();
        let info = |id: &str| rd_core::proto::ProjectInfo {
            id: id.into(),
            name: id.into(),
            rel_path: id.into(),
            branch: None,
            dirty: false,
            last_commit: None,
            last_commit_time: None,
        };
        f.h.apply(HostMsg::Projects(vec![info("p"), info("q")]));
        f.h.poll_git("p");
        f.h.poll_git("q");
        let reqs = f.requests();
        let (p_id, q_id) = (reqs[0].0, reqs[1].0);
        f.status_ok(q_id, "q-status");
        f.h.refresh_git("p"); // p 在途时又要求刷新：记了补发
        f.h.apply(HostMsg::Projects(vec![info("q")])); // p 被关闭
        f.status_ok(p_id, "late p");
        assert!(
            !f.h.git_status.contains_key("p"),
            "已关闭项目的迟到应答不能再写进缓存"
        );
        assert!(f.requests().is_empty(), "已关闭项目不能再触发补发");
        assert_eq!(
            f.h.git_status.get("q").map(String::as_str),
            Some("q-status"),
            "别的项目不受影响"
        );
    }

    #[test]
    fn client_device_name_is_distinct_and_within_the_limit() {
        assert_eq!(client_device_name("我的 Mac"), "我的 Mac · 桌面端");
        let long = client_device_name(&"x".repeat(200));
        assert!(
            long.chars().count() <= 64 && long.ends_with("· 桌面端"),
            "{long}"
        );
        assert_eq!(client_device_name("\n\t"), "· 桌面端");
    }
}
