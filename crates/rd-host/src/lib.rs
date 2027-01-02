pub mod agent_state;
pub mod browse;
pub mod clone;
pub mod config;
pub mod external;
pub mod files;
pub mod format;
pub mod git;
pub mod git_write;
pub mod handler;
pub mod ipc;
pub mod local;
pub mod local_client;
pub mod notify;
pub mod paste_image;
pub mod project_ops;
pub mod projects;
#[cfg(unix)]
mod ptyio;
pub mod quota;
pub mod search;
pub mod session;
pub mod status;
mod upload;
#[cfg(windows)]
pub mod win_proc;
pub mod workspace;

/// 把 Windows 的 `\\?\` 扩展路径还原成普通路径。
///
/// `std::fs::canonicalize()` 在 Windows 上总是返回 `\\?\C:\...` 这种 verbatim 路径，
/// 而 `cmd.exe`（含 ConPTY 启动的子进程）不接受它当工作目录：会当成 UNC 路径拒绝，
/// 回退到系统目录。所有要交给子进程的 cwd 都先过这里；非 Windows / 普通路径原样返回。
pub fn simplified_path(p: std::path::PathBuf) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        use std::path::{Component, PathBuf, Prefix};
        let mut parts = p.components();
        let rebuilt = match parts.next() {
            Some(Component::Prefix(pre)) => match pre.kind() {
                // \\?\C:\... -> C:\...
                Prefix::VerbatimDisk(drive) => {
                    let mut out = PathBuf::from(format!("{}:", drive as char));
                    for c in parts {
                        out.push(c.as_os_str());
                    }
                    Some(out)
                }
                // \\?\UNC\server\share\... -> \\server\share\...
                Prefix::VerbatimUNC(server, share) => {
                    let mut out = PathBuf::from(r"\\");
                    out.push(server);
                    out.push(share);
                    for c in parts {
                        out.push(c.as_os_str());
                    }
                    Some(out)
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(out) = rebuilt {
            return out;
        }
    }
    p
}

/// 当前用户的主目录：Unix 看 `HOME`，Windows 看 `USERPROFILE`（也认 `HOME`）。必须是绝对路径。
pub fn home_dir() -> Option<std::path::PathBuf> {
    let var = |k: &str| {
        std::env::var_os(k)
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    var("HOME").or_else(|| {
        if cfg!(windows) {
            var("USERPROFILE")
        } else {
            None
        }
    })
}

/// 没指定 `--key` 时的默认密钥位置：与工作目录无关，所以换个目录或由服务启动都还是同一个身份。
/// Windows 为 `%APPDATA%\RustDev\host.key`；其他系统为 `$XDG_CONFIG_HOME/rustdev/host.key`（没设置时 `~/.config/rustdev/host.key`）。
pub fn default_key_path() -> std::path::PathBuf {
    let abs = |k: &str| {
        std::env::var_os(k)
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let home = home_dir().unwrap_or_else(|| std::path::PathBuf::from("."));
    let dir = if cfg!(windows) {
        abs("APPDATA")
            .unwrap_or_else(|| home.join("AppData").join("Roaming"))
            .join("RustDev")
    } else {
        abs("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home.join(".config"))
            .join("rustdev")
    };
    dir.join("host.key")
}

/// 解析没写 `--key` 时用的密钥路径。老版本默认是当前目录的 `./host.key`：
/// 默认位置还没有密钥、而当前目录有时，把它复制过去，已加入账号的宿主机身份不变，不用重新加入。
pub fn resolve_default_key() -> std::path::PathBuf {
    let path = default_key_path();
    let legacy = std::path::Path::new("host.key");
    if !path.exists() && legacy.is_file() {
        let moved = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|_| std::fs::copy(legacy, &path));
        match moved {
            Ok(_) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
                }
                eprintln!(
                    "note: 已把 {} 复制到 {}，之后默认使用该位置的密钥（与工作目录无关）",
                    legacy.display(),
                    path.display()
                );
            }
            Err(e) => {
                eprintln!(
                    "warning: 无法把 ./host.key 复制到 {}（{e}），本次继续使用 ./host.key",
                    path.display()
                );
                return legacy.to_path_buf();
            }
        }
    }
    path
}

use config::ToolRegistry;
use rd_core::{
    account::{
        ctl_call, describe_error, fingerprint, format_device_code, AccountView, CtlError, CtlReply,
        CtlRequest,
    },
    e2e::{self, Conn},
    link::{Link, LinkTx},
    noise::Identity,
    proto::MsgConn,
    wire::{Frame, FrameType},
};
use session::SessionManager;
use status::{AccountState, ActiveDevice, CodeInfo, EventKind, HostCmd, HostStatus, LinkState};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::{mpsc, watch};

pub struct HostKeyLock(std::fs::File);

impl Drop for HostKeyLock {
    fn drop(&mut self) {
        // 并发启动子进程时，fork 到 exec 之间可能仍有文件描述符副本，不能等最后一个副本关闭。
        let _ = self.0.unlock();
    }
}

/// 同一密钥的第二条连接会顶掉第一条。调用方须持有文件锁直到断开，不能只锁住读取过程。
pub fn load_host_identity(path: &std::path::Path) -> anyhow::Result<(Identity, HostKeyLock)> {
    let id = Identity::load_or_create(path)?;
    let file = std::fs::File::open(path)?;
    match file.try_lock() {
        Ok(()) => Ok((id, HostKeyLock(file))),
        Err(std::fs::TryLockError::WouldBlock) => anyhow::bail!(
            "Host already running. Stop the other host first. 同一密钥已有宿主机正在运行，请先停止桌面版、TUI 或 rd-host。"
        ),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// 宿主机的全部共享状态。链路重连后依然存在，因此会话不会因为断线而丢。
pub struct HostState {
    pub id: Arc<Identity>,
    pub mgr: Arc<SessionManager>,
    pub tools: Arc<ToolRegistry>,
    /// 发现并接管本机运行中的 CLI（docs/Session-Takeover.md §4）。
    pub external: Arc<external::External>,
    /// 已打开的项目目录注册表，界面打开/关闭目录后立即对客户端生效。
    pub projects: Arc<projects::ProjectRegistry>,
    /// 加入账号时显示在手机上的名称。
    pub device_name: String,
    /// 仅无界面 CLI 直接向终端输出；TUI 和桌面版从状态订阅中显示信息。
    console_output: bool,
    /// 最近一次申请到的设备码（仍在等待认领时才有值），供日志之外的调用方读取。
    enroll_code: std::sync::Mutex<Option<String>>,
    /// 向 server 确认账号归属的间隔。
    account_poll: Duration,
    /// 运行状态，界面订阅它。
    status: watch::Sender<HostStatus>,
    /// 是否有图形界面（或能消费 ShowWindow 的界面）附着；无界面 CLI/TUI 不消费 show_requests，单实例唤醒据此区分。
    ui_present: std::sync::atomic::AtomicBool,
    cmd_tx: mpsc::UnboundedSender<HostCmd>,
    /// 命令由当前链路的主循环消费；链路重连后仍是同一个队列，所以放在这里。
    cmd_rx: tokio::sync::Mutex<mpsc::UnboundedReceiver<HostCmd>>,
    /// 已在宿主机侧确认放行的设备指纹（新设备首次连时确认一次，之后不再问）。
    confirmed: std::sync::Mutex<std::collections::HashSet<String>>,
    /// 已确认指纹的落盘位置；`None` 时只记在内存里，宿主机重启后重新确认。
    confirmed_path: Option<std::path::PathBuf>,
    /// 无人值守宿主机（如 RK3588）可配置为自动放行新设备；默认关，必须在宿主机上确认。
    auto_confirm: bool,
    /// 等待用户决定的确认请求，按设备指纹合并：同一设备的多条连接（手机在等待期间断线重连）共用一个请求、一个决定。
    confirm_waits: std::sync::Mutex<std::collections::BTreeMap<String, ConfirmWait>>,
}

/// 一个等待用户决定的设备。
struct ConfirmWait {
    /// 决定：`None` 未决，`Some(true)` 放行，`Some(false)` 拒绝。
    decision: watch::Sender<Option<bool>>,
    since_unix: u64,
}

impl HostState {
    /// 宿主机只放行 server 声明“与本机同一账号”的设备，这等于信任 server 的账号目录，见 docs/Accounts.md §3。
    /// 本机还没加入账号时，连上 server 后会自动申请设备码等待手机认领。
    pub fn new(
        id: Arc<Identity>,
        tools: Arc<ToolRegistry>,
        projects: Arc<projects::ProjectRegistry>,
    ) -> Arc<Self> {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        Arc::new(Self {
            id,
            mgr: Arc::new(SessionManager::new()),
            tools,
            external: Arc::new(external::External::real()),
            projects,
            device_name: "host".into(),
            console_output: false,
            enroll_code: std::sync::Mutex::new(None),
            account_poll: ACCOUNT_POLL,
            status: watch::channel(HostStatus::default()).0,
            ui_present: std::sync::atomic::AtomicBool::new(false),
            cmd_tx,
            cmd_rx: tokio::sync::Mutex::new(cmd_rx),
            confirmed: std::sync::Mutex::new(std::collections::HashSet::new()),
            confirmed_path: None,
            auto_confirm: false,
            confirm_waits: std::sync::Mutex::new(std::collections::BTreeMap::new()),
        })
    }

    /// 图形界面启动后置位；单实例唤醒只有在那之后才消费 ShowWindow。
    pub fn set_ui_present(&self, on: bool) {
        self.ui_present
            .store(on, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn has_ui(&self) -> bool {
        self.ui_present.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn with_console_output(mut self: Arc<Self>) -> Arc<Self> {
        Arc::get_mut(&mut self)
            .expect("configure before sharing")
            .console_output = true;
        self
    }

    /// 设置加入账号时显示在手机上的名称。只能在构造阶段（尚未被共享时）调用。
    pub fn with_device_name(self: Arc<Self>, device_name: &str) -> Arc<Self> {
        let mut s = Arc::try_unwrap(self).unwrap_or_else(|_| {
            panic!("with_device_name must be called before the state is shared")
        });
        s.device_name = device_name.to_string();
        Arc::new(s)
    }

    /// 换掉发现与接管的实现（测试里用假的进程表）。只能在构造阶段调用。
    pub fn with_external(self: Arc<Self>, external: external::External) -> Arc<Self> {
        let mut s = Arc::try_unwrap(self)
            .unwrap_or_else(|_| panic!("with_external must be called before the state is shared"));
        s.external = Arc::new(external);
        Arc::new(s)
    }

    /// 正在等待认领的设备码。
    pub fn pending_enroll_code(&self) -> Option<String> {
        self.enroll_code.lock().unwrap().clone()
    }

    /// 调整账号归属的确认间隔（默认 30 秒）。同样只能在构造阶段调用。
    pub fn with_account_poll(self: Arc<Self>, every: Duration) -> Arc<Self> {
        let mut s = Arc::try_unwrap(self).unwrap_or_else(|_| {
            panic!("with_account_poll must be called before the state is shared")
        });
        s.account_poll = every;
        Arc::new(s)
    }

    /// 无人值守宿主机（如 RK3588）自动放行新设备，不在宿主机侧确认。默认关。只能在构造阶段调用。
    pub fn with_auto_confirm(self: Arc<Self>, on: bool) -> Arc<Self> {
        let mut s = Arc::try_unwrap(self).unwrap_or_else(|_| {
            panic!("with_auto_confirm must be called before the state is shared")
        });
        s.auto_confirm = on;
        Arc::new(s)
    }

    /// 把已确认的设备指纹存到 `path`（每行一个）：宿主机重启后不必让每台设备再确认一遍。
    /// 文件不存在视为空；读不了或存不了只告警，退回“只记在内存里”。只能在构造阶段调用。
    pub fn with_confirmed_store(self: Arc<Self>, path: std::path::PathBuf) -> Arc<Self> {
        let mut s = Arc::try_unwrap(self).unwrap_or_else(|_| {
            panic!("with_confirmed_store must be called before the state is shared")
        });
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let set = text
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(str::to_string)
                    .collect();
                s.confirmed = std::sync::Mutex::new(set);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!("cannot read {}: {e}", path.display()),
        }
        s.confirmed_path = Some(path);
        Arc::new(s)
    }

    /// 同账号的新设备是否不经确认直接放行。
    pub fn auto_confirm(&self) -> bool {
        self.auto_confirm
    }

    /// 这个设备是否已经在宿主机上确认过。
    fn is_confirmed(&self, fingerprint: &str) -> bool {
        self.confirmed.lock().unwrap().contains(fingerprint)
    }

    /// 记下一个已确认的设备，并写盘（先写临时文件再改名，不留半截文件）。
    fn remember_confirmed(&self, fingerprint: &str) {
        let text = {
            let mut set = self.confirmed.lock().unwrap();
            if !set.insert(fingerprint.to_string()) {
                return;
            }
            let mut v: Vec<&String> = set.iter().collect();
            v.sort();
            v.iter().map(|f| format!("{f}\n")).collect::<String>()
        };
        let Some(path) = &self.confirmed_path else {
            return;
        };
        let tmp = path.with_extension("tmp");
        if let Err(e) = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, path)) {
            tracing::warn!("cannot save {}: {e}", path.display());
        }
    }

    /// 确认或拒绝一个待加入的设备。`allow` 为真放行，为假拒绝并关闭连接。没有这个设备的待确认请求时什么也不做。
    pub fn confirm_device(&self, fingerprint: &str, allow: bool) {
        if let Some(w) = self.confirm_waits.lock().unwrap().get(fingerprint) {
            let _ = w.decision.send(Some(allow));
        }
    }

    /// 把最早的待确认请求同步到状态里，界面据此显示确认框；没有待确认的就清空。
    fn publish_pending_confirm(&self) {
        let first = self
            .confirm_waits
            .lock()
            .unwrap()
            .iter()
            .min_by_key(|(_, w)| w.since_unix)
            .map(|(fp, w)| status::PendingConfirm {
                fingerprint: fp.clone(),
                since_unix: w.since_unix,
            });
        self.set(|s| s.pending_confirm = first);
    }

    /// 等待用户决定一个待确认的设备（宿主机侧确认再放行，0.2.0 #10）。
    /// 设置 `pending_confirm` 让界面显示确认框，然后等待用户通过 [`confirm_device`](Self::confirm_device)
    /// 决定；60 秒没决定视为拒绝。返回 `true` 表示放行。
    ///
    /// 同一设备已有待确认请求时（手机等待期间断线重连）不再新建，直接等同一个决定；
    /// 请求由第一个连接负责登记与清理。
    pub async fn wait_device_confirm(&self, fingerprint: &str) -> bool {
        let (mut rx, owner) = {
            let mut waits = self.confirm_waits.lock().unwrap();
            match waits.get(fingerprint) {
                Some(w) => (w.decision.subscribe(), false),
                None => {
                    let (tx, rx) = watch::channel(None);
                    waits.insert(
                        fingerprint.to_string(),
                        ConfirmWait {
                            decision: tx,
                            since_unix: status::now_unix(),
                        },
                    );
                    (rx, true)
                }
            }
        };
        if owner {
            self.publish_pending_confirm();
            if self.console_output {
                eprintln!(
                    "device {fingerprint} requests to join: not admitted unless confirmed within {}s \
                     (confirm in rd-host-ui / rd-host-tui, or start rd-host with --auto-confirm)",
                    CONFIRM_TIMEOUT.as_secs()
                );
            }
        }
        let decided = tokio::time::timeout(CONFIRM_TIMEOUT, rx.wait_for(|d| d.is_some())).await;
        let allow = match decided {
            Ok(Ok(d)) => *d == Some(true),
            // 超时，或请求被登记者清掉了（登记者先超时）：都不放行
            _ => false,
        };
        if owner {
            self.confirm_waits.lock().unwrap().remove(fingerprint);
            self.publish_pending_confirm();
        }
        allow
    }

    /// 订阅运行状态。
    pub fn subscribe(&self) -> watch::Receiver<HostStatus> {
        self.status.subscribe()
    }

    /// 当前状态的快照。
    pub fn status(&self) -> HostStatus {
        self.status.borrow().clone()
    }

    fn set(&self, f: impl FnOnce(&mut HostStatus)) {
        self.status.send_modify(f);
    }

    /// 让本机退出当前账号；之后会自动申请新的设备码。链路未连上时命令会等到连上后执行。
    pub fn leave_account(&self) {
        let _ = self.cmd_tx.send(HostCmd::LeaveAccount);
    }

    /// 作废当前设备码并申请新的（仅在未加入账号时有效）。
    pub fn new_code(&self) {
        let _ = self.cmd_tx.send(HostCmd::NewCode);
    }
}

const WHOAMI_ID: u64 = 1;
const ENROLL_ID: u64 = 2;
const LOGOUT_ID: u64 = 3;
/// 连着期间每隔多久向 server 确认一次本机还在不在账号里（手机上移除宿主机后，界面要能跟上）。
const ACCOUNT_POLL: Duration = Duration::from_secs(30);
/// 新设备等宿主机确认的时限，超时视为拒绝。
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(60);

async fn request_enroll(tx: &LinkTx, state: &HostState) {
    let req = CtlRequest::HostEnroll {
        name: state.device_name.clone(),
    };
    let _ = tx
        .send(Frame::new(
            FrameType::Ctl,
            ENROLL_ID,
            req.encode().unwrap_or_default(),
        ))
        .await;
}

async fn send_ctl(tx: &LinkTx, id: u64, req: &CtlRequest) {
    let _ = tx
        .send(Frame::new(
            FrameType::Ctl,
            id,
            req.encode().unwrap_or_default(),
        ))
        .await;
}

/// 宿主机在一条 server 链路上的主循环：把 ConnOpen / Data / Close 分发给各连接的处理任务。
/// 链路断开时返回。
pub async fn serve_link(mut link: Link, state: Arc<HostState>) {
    // 新链路：上一条链路上申请的设备码已经作废，连着的客户端也随链路断开
    *state.enroll_code.lock().unwrap() = None;
    state.set(|s| {
        s.link = LinkState::Connected;
        s.code = None;
        s.devices.clear();
        s.push_event(EventKind::LinkUp);
    });
    let mut cmds = state.cmd_rx.lock().await;
    let mut poll = tokio::time::interval(state.account_poll);
    poll.tick().await; // 第一次立刻返回；下面已经主动发了一次 Whoami
                       // 让日志与界面能看到本机当前属于哪个账号；没登录就自动申请设备码
    send_ctl(&link.tx, WHOAMI_ID, &CtlRequest::Whoami).await;

    let mut conns: HashMap<u64, mpsc::Sender<Frame>> = HashMap::new();
    let mut reenroll_at: Option<tokio::time::Instant> = None;
    loop {
        tokio::select! {
            _ = async {
                match reenroll_at {
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                reenroll_at = None;
                request_enroll(&link.tx, &state).await;
            }
            f = link.rx.recv() => {
                let Some(f) = f else { break };
                match f.ftype {
                    FrameType::ConnOpen => {
                        conns.retain(|_, t| !t.is_closed()); // 处理任务已结束的连接
                        let (tx, rx) = mpsc::channel(256);
                        let cid = f.conn_id;
                        match Conn::opened(f, link.tx.clone(), rx) {
                            Ok(conn) => {
                                conns.insert(cid, tx);
                                tokio::spawn(serve_conn(conn, state.clone()));
                            }
                            Err(e) => tracing::warn!("ignoring malformed ConnOpen: {e:#}"),
                        }
                    }
                    FrameType::Data | FrameType::Close => {
                        let closing = f.ftype == FrameType::Close;
                        let cid = f.conn_id;
                        if let Some(t) = conns.get(&cid) {
                            if t.try_send(f).is_err() {
                                conns.remove(&cid);
                            }
                        }
                        if closing {
                            conns.remove(&cid);
                        }
                    }
                    FrameType::Error => tracing::warn!("server: {}", String::from_utf8_lossy(&f.payload)),
                    FrameType::CtlReply => match (f.conn_id, CtlReply::decode(&f.payload)) {
                        (WHOAMI_ID, Ok(CtlReply::Account(a))) => {
                            let first = !matches!(state.status().account, AccountState::Joined { .. });
                            if first {
                                tracing::info!("this host belongs to account {}", a.contact);
                            }
                            *state.enroll_code.lock().unwrap() = None;
                            reenroll_at = None;
                            state.set(|s| {
                                s.account = AccountState::Joined { contact: a.contact.clone() };
                                s.code = None;
                            });
                        }
                        (WHOAMI_ID, Ok(CtlReply::Error { code: CtlError::NotLoggedIn, .. })) => {
                            state.set(|s| s.account = AccountState::NotJoined);
                            // 已经有一个等待认领的设备码时不要重复申请，否则每次轮询都会让旧码作废
                            if reenroll_at.is_none() {
                                tracing::info!("this host has not joined an account yet; requesting a device code");
                                request_enroll(&link.tx, &state).await;
                            }
                        }
                        (WHOAMI_ID, Ok(CtlReply::Error { code, retry_after_secs, .. })) => tracing::warn!("account status: {}", describe_error(code, retry_after_secs)),
                        (ENROLL_ID, Ok(CtlReply::HostCode { code, ttl_secs })) => {
                            if state.console_output {
                                println!("设备码：{}   （{} 分钟内有效）\n请在已登录的手机 App 里选择“添加宿主机”，输入该设备码。", format_device_code(&code), ttl_secs / 60);
                            }
                            *state.enroll_code.lock().unwrap() = Some(code.clone());
                            state.set(|s| {
                                s.account = AccountState::NotJoined;
                                s.code = Some(CodeInfo { code, expires_unix: status::now_unix() + ttl_secs as u64 });
                                s.push_event(EventKind::CodeIssued);
                            });
                            reenroll_at = Some(tokio::time::Instant::now() + Duration::from_secs(ttl_secs as u64 + 1));
                        }
                        (ENROLL_ID, Ok(CtlReply::HostEnrolled { account })) => {
                            if state.console_output {
                                println!("本机已加入账号 {}", account.contact);
                            }
                            *state.enroll_code.lock().unwrap() = None;
                            reenroll_at = None;
                            state.set(|s| {
                                s.account = AccountState::Joined { contact: account.contact.clone() };
                                s.code = None;
                                s.push_event(EventKind::Joined(account.contact.clone()));
                            });
                        }
                        (LOGOUT_ID, Ok(CtlReply::Ok)) => {
                            tracing::info!("this host left its account");
                            *state.enroll_code.lock().unwrap() = None;
                            reenroll_at = None;
                            state.set(|s| {
                                s.account = AccountState::NotJoined;
                                s.code = None;
                                s.push_event(EventKind::Left);
                            });
                            send_ctl(&link.tx, WHOAMI_ID, &CtlRequest::Whoami).await; // 未登录 -> 自动申请新设备码
                        }
                        (LOGOUT_ID, Ok(CtlReply::Error { code, retry_after_secs, .. })) => {
                            let msg = describe_error(code, retry_after_secs);
                            tracing::warn!("leaving the account failed: {msg}");
                            state.set(|s| s.push_event(EventKind::Error(msg)));
                        }
                        (ENROLL_ID, Ok(CtlReply::Error { code, retry_after_secs, .. })) => {
                            let msg = describe_error(code, retry_after_secs);
                            tracing::warn!("device code request failed: {msg}");
                            state.set(|s| s.push_event(EventKind::Error(msg)));
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
            _ = poll.tick() => send_ctl(&link.tx, WHOAMI_ID, &CtlRequest::Whoami).await,
            cmd = cmds.recv() => match cmd {
                Some(HostCmd::LeaveAccount) => send_ctl(&link.tx, LOGOUT_ID, &CtlRequest::Logout).await,
                Some(HostCmd::NewCode) if reenroll_at.is_some() => request_enroll(&link.tx, &state).await,
                Some(_) => {}
                None => std::future::pending::<()>().await,
            },
        }
    }
}

async fn serve_conn(conn: Conn, state: Arc<HostState>) {
    let (tx, cid, via_account) = (conn.tx.clone(), conn.id, conn.verified());
    let (sc, peer) = match e2e::accept(conn, &state.id).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("conn {cid}: handshake failed: {e:#}");
            let _ = tx.send(Frame::new(FrameType::Close, cid, vec![])).await;
            return;
        }
    };
    let who = hex::encode(&peer)[..16].to_string();
    // 只放行 server 声明“与本机同一账号”的设备
    if via_account {
        let fp = fingerprint(&peer);
        // 宿主机侧确认再放行（0.2.0 #10）：新设备首次连时，除非已确认或配置了自动放行，
        // 否则先等用户在宿主机界面上确认；超时（60 秒）或拒绝则关闭连接。
        let need_confirm = !state.auto_confirm && !state.is_confirmed(&fp);
        if need_confirm {
            let admitted = state.wait_device_confirm(&fp).await;
            if !admitted {
                tracing::info!(
                    "conn {cid}: device {who} (fingerprint {fp}) not confirmed, closing"
                );
                state.set(|s| {
                    s.push_event(EventKind::DeviceRejected {
                        fingerprint: fp.clone(),
                    });
                });
                sc.close().await;
                let _ = tx.send(Frame::new(FrameType::Close, cid, vec![])).await;
                return;
            }
            state.remember_confirmed(&fp);
        }
        tracing::info!("conn {cid}: device {who} (fingerprint {fp}) admitted as a member of this host's account");
        state.set(|s| {
            s.devices.push(ActiveDevice {
                conn: cid,
                fingerprint: fp.clone(),
                since_unix: status::now_unix(),
            });
            s.push_event(EventKind::DeviceConnected {
                fingerprint: fp.clone(),
            });
        });
        if let Err(e) = handler::serve_terminal(
            MsgConn::new(sc),
            state.mgr.clone(),
            state.tools.clone(),
            state.projects.clone(),
            state.external.clone(),
        )
        .await
        {
            tracing::info!("conn {cid}: device {who} ended: {e:#}");
        }
        tracing::info!("conn {cid}: device {who} disconnected");
        state.set(|s| {
            s.devices.retain(|d| d.conn != cid);
            s.push_event(EventKind::DeviceDisconnected {
                fingerprint: fp.clone(),
            });
        });
    } else {
        tracing::warn!("conn {cid}: device {who} is not in this host's account");
        let fp = fingerprint(&peer);
        state.set(|s| s.push_event(EventKind::DeviceRejected { fingerprint: fp }));
        sc.close().await;
        return;
    }
    let _ = tx.send(Frame::new(FrameType::Close, cid, vec![])).await;
}

/// 已确认设备指纹的存放位置：与宿主机密钥同目录、同名加 `.confirmed`。
pub fn confirmed_store_path(key: &std::path::Path) -> std::path::PathBuf {
    let mut name = key.file_name().unwrap_or_default().to_os_string();
    name.push(".confirmed");
    key.with_file_name(name)
}

/// 一直连着 server：断开后指数退避重连，直到任务被取消。状态变化通过 [`HostState::subscribe`] 观察。
pub async fn run_forever(server: String, pin: Option<Vec<u8>>, state: Arc<HostState>) {
    // “会话在等你”检测器（推送第 0 步）：常驻，扫描本机各工具的 pid 文件，检测 busy→idle。
    // 与是否连上 server 无关，放这里覆盖所有宿主机形态（CLI 经 run_until、桌面经 workbench）。
    notify::spawn_watcher(std::time::Duration::from_secs(2));
    agent_state::spawn(state.mgr.clone());
    // 本地 IPC 入口（单实例唤醒、rd-spawn）：CLI 与界面两个宿主机形态都走这里，单点覆盖。
    // 起不来只告警，不影响与 server 的连接。
    match ipc::spawn(state.clone()) {
        Ok(name) if state.console_output => println!("local ipc: {name}"),
        Err(e) if state.console_output => eprintln!("warning: local ipc unavailable: {e:#}"),
        _ => {}
    }
    let mut backoff = Duration::from_secs(1);
    loop {
        state.set(|s| s.link = LinkState::Connecting);
        let error = match Link::connect(&server, &state.id, pin.as_deref()).await {
            Ok(link) => {
                backoff = Duration::from_secs(1);
                if state.console_output {
                    println!("connected to {server}");
                }
                serve_link(link, state.clone()).await;
                if state.console_output {
                    eprintln!("link lost, reconnecting in {backoff:?}");
                }
                "link lost".to_string()
            }
            Err(e) => {
                if state.console_output {
                    eprintln!("connect failed: {e:#}, retrying in {backoff:?}");
                }
                format!("{e:#}")
            }
        };
        state.set(|s| {
            s.link = LinkState::Offline {
                error: error.clone(),
                retry_secs: backoff.as_secs(),
            };
            s.devices.clear();
            s.code = None;
            s.push_event(EventKind::LinkDown(error));
        });
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

/// 运行宿主机直到 `stop` 完成（收到终止信号），然后**结束全部会话再返回**：先拒绝新的创建，
/// 等在途创建完成，再结束所有会话（含忽略 SIGHUP 的程序）。独立的 `rd-host` 与界面（桌面、TUI）的退出流程用同一个 [`SessionManager::shutdown`]，
/// 宿主机正常停止不会留下孤儿进程。返回没能结束的会话数。
pub async fn run_until(
    server: String,
    pin: Option<Vec<u8>>,
    state: Arc<HostState>,
    stop: impl std::future::Future<Output = ()>,
) -> usize {
    tokio::select! {
        _ = run_forever(server, pin, state.clone()) => {}
        _ = stop => {}
    }
    let mgr = state.mgr.clone();
    let left = tokio::task::spawn_blocking(move || mgr.shutdown(Duration::from_secs(1)))
        .await
        .unwrap_or(0);
    if left > 0 && state.console_output {
        eprintln!("warning: {left} session(s) could not be ended on shutdown");
    }
    left
}

/// 宿主机加入账号：申请设备码并等待已登录的手机认领。
/// `on_code` 在拿到设备码时调用（用来显示给用户）。成功返回账号信息；设备码过期返回错误。
pub async fn enroll(
    link: &mut Link,
    name: &str,
    mut on_code: impl FnMut(&str, u32),
) -> anyhow::Result<AccountView> {
    use anyhow::{anyhow, Context};
    let timeout = Duration::from_secs(20);
    match ctl_call(
        link,
        &CtlRequest::HostEnroll {
            name: name.to_string(),
        },
        timeout,
    )
    .await?
    {
        CtlReply::HostCode { code, ttl_secs } => {
            on_code(&code, ttl_secs);
            let wait = Duration::from_secs(ttl_secs as u64 + 5);
            tokio::time::timeout(wait, async {
                loop {
                    let f = link.rx.recv().await.context("link closed")?;
                    if f.ftype != FrameType::CtlReply {
                        continue;
                    }
                    if let CtlReply::HostEnrolled { account } = CtlReply::decode(&f.payload)? {
                        return Ok(account);
                    }
                }
            })
            .await
            .map_err(|_| anyhow!("设备码已过期，没有被认领"))?
        }
        CtlReply::Error {
            code,
            retry_after_secs,
            ..
        } => Err(anyhow!("{}", describe_error(code, retry_after_secs))),
        other => Err(anyhow!("unexpected reply: {other:?}")),
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[test]
    fn same_key_is_exclusive_until_host_stops() {
        let dir = std::env::temp_dir().join(format!(
            "rd-host-lock-{}-{}",
            std::process::id(),
            status::now_unix()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("host.key");
        let (first, lock) = load_host_identity(&path).unwrap();
        assert!(load_host_identity(&path).is_err());
        let (other, other_lock) = load_host_identity(&dir.join("other.key")).unwrap();
        assert_ne!(first.public_hex(), other.public_hex());
        drop(lock);
        let (next, next_lock) = load_host_identity(&path).unwrap();
        assert_eq!(first.public_hex(), next.public_hex());
        drop((next_lock, other_lock));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod path_tests {
    use super::simplified_path;
    use std::path::PathBuf;

    #[test]
    fn strips_windows_verbatim_prefix() {
        let cases: &[(&str, &str)] = if cfg!(windows) {
            &[
                (r"\\?\C:\Users\me\proj", r"C:\Users\me\proj"),
                (r"\\?\D:\work\rustdev", r"D:\work\rustdev"),
                (r"\\?\UNC\server\share\p", r"\\server\share\p"),
                (r"C:\plain\path", r"C:\plain\path"),
            ]
        } else {
            &[(r"/tmp/proj", r"/tmp/proj")]
        };
        for (input, want) in cases {
            assert_eq!(
                simplified_path(PathBuf::from(input)),
                PathBuf::from(want),
                "input={input}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn strips_prefix_from_real_canonicalize() {
        let dir = std::env::temp_dir().join(format!(
            "rd-simplify-{}-{}",
            std::process::id(),
            super::status::now_unix()
        ));
        std::fs::create_dir(&dir).unwrap();
        let canon = std::fs::canonicalize(&dir).unwrap();
        assert!(
            canon.to_string_lossy().starts_with(r"\\?\"),
            "canonicalize should return verbatim path on Windows"
        );
        let simple = simplified_path(canon.clone());
        assert!(!simple.to_string_lossy().starts_with(r"\\?\"));
        // TEMP may use an 8.3 alias while canonicalize returns the long name.
        assert_eq!(std::fs::canonicalize(&simple).unwrap(), canon);
        std::fs::remove_dir(&dir).unwrap();
    }
}
