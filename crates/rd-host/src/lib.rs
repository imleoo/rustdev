pub mod config;
pub mod files;
pub mod git;
pub mod handler;
pub mod policy;
pub mod projects;
pub mod session;
pub mod status;

use config::ToolRegistry;
use policy::{Pairing, Policy};
use rd_core::{
    account::{ctl_call, describe_error, fingerprint, format_device_code, AccountView, CtlError, CtlReply, CtlRequest},
    e2e::{self, Conn},
    link::{Link, LinkTx},
    noise::Identity,
    proto::MsgConn,
    wire::{Frame, FrameType},
};
use session::SessionManager;
use std::{collections::HashMap, sync::Arc, time::Duration};
use status::{AccountState, ActiveDevice, CodeInfo, EventKind, HostCmd, HostStatus, LinkState};
use tokio::sync::{mpsc, watch, Notify};

/// 宿主机的全部共享状态。链路重连后依然存在，因此会话与配对关系不会丢。
pub struct HostState {
    pub id: Arc<Identity>,
    pub policy: Policy,
    pub pairing: Pairing,
    pub mgr: Arc<SessionManager>,
    pub tools: Arc<ToolRegistry>,
    /// 项目根目录。只有这些目录下的 git 仓库对客户端可见。
    pub roots: Arc<Vec<std::path::PathBuf>>,
    /// 接受 server 声明"与本机同一账号"的设备（需要本机已用 `rd-host login` 加入账号）。
    /// 这等于信任 server 的账号目录，见 docs/Accounts.md §3。
    pub trust_accounts: bool,
    /// 加入账号时显示在手机上的名称。
    pub device_name: String,
    /// 最近一次申请到的设备码（仍在等待认领时才有值），供日志之外的调用方读取。
    enroll_code: std::sync::Mutex<Option<String>>,
    /// 配对窗口被（重新）打开时通知当前链路，把窗口同步给 server。
    pair_changed: Notify,
    /// 向 server 确认账号归属的间隔。
    account_poll: Duration,
    /// 运行状态，界面订阅它。
    status: watch::Sender<HostStatus>,
    cmd_tx: mpsc::UnboundedSender<HostCmd>,
    /// 命令由当前链路的主循环消费；链路重连后仍是同一个队列，所以放在这里。
    cmd_rx: tokio::sync::Mutex<mpsc::UnboundedReceiver<HostCmd>>,
}

impl HostState {
    pub fn new(id: Arc<Identity>, policy: Policy, tools: Arc<ToolRegistry>, roots: Vec<std::path::PathBuf>) -> Arc<Self> {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        Arc::new(Self {
            id,
            policy,
            pairing: Pairing::new(),
            mgr: Arc::new(SessionManager::new()),
            tools,
            roots: Arc::new(roots),
            trust_accounts: false,
            device_name: "host".into(),
            enroll_code: std::sync::Mutex::new(None),
            pair_changed: Notify::new(),
            account_poll: ACCOUNT_POLL,
            status: watch::channel(HostStatus::default()).0,
            cmd_tx,
            cmd_rx: tokio::sync::Mutex::new(cmd_rx),
        })
    }

    /// 开启账号模式：信任 server 声明的"同账号"设备，并在本机还没加入账号时自动申请设备码。
    /// 只能在构造阶段（尚未被共享时）调用。
    pub fn with_accounts(self: Arc<Self>, trust: bool, device_name: &str) -> Arc<Self> {
        let mut s = Arc::try_unwrap(self).unwrap_or_else(|_| panic!("with_accounts must be called before the state is shared"));
        s.trust_accounts = trust;
        s.device_name = device_name.to_string();
        s.status.send_modify(|st| st.account = if trust { AccountState::Unknown } else { AccountState::Disabled });
        Arc::new(s)
    }

    /// 正在等待认领的设备码。
    pub fn pending_enroll_code(&self) -> Option<String> {
        self.enroll_code.lock().unwrap().clone()
    }

    /// 调整账号归属的确认间隔（默认 30 秒）。同样只能在构造阶段调用。
    pub fn with_account_poll(self: Arc<Self>, every: Duration) -> Arc<Self> {
        let mut s = Arc::try_unwrap(self).unwrap_or_else(|_| panic!("with_account_poll must be called before the state is shared"));
        s.account_poll = every;
        Arc::new(s)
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

    /// 打开配对窗口，返回一次性令牌。
    pub fn open_pairing(&self, ttl: Duration) -> anyhow::Result<Vec<u8>> {
        let token = self.pairing.open(ttl)?;
        self.pair_changed.notify_one();
        Ok(token)
    }
}

const WHOAMI_ID: u64 = 1;
const ENROLL_ID: u64 = 2;
const LOGOUT_ID: u64 = 3;
/// 连着期间每隔多久向 server 确认一次本机还在不在账号里（手机上移除宿主机后，界面要能跟上）。
const ACCOUNT_POLL: Duration = Duration::from_secs(30);

async fn request_enroll(tx: &LinkTx, state: &HostState) {
    let req = CtlRequest::HostEnroll { name: state.device_name.clone() };
    let _ = tx.send(Frame::new(FrameType::Ctl, ENROLL_ID, req.encode().unwrap_or_default())).await;
}

async fn send_ctl(tx: &LinkTx, id: u64, req: &CtlRequest) {
    let _ = tx.send(Frame::new(FrameType::Ctl, id, req.encode().unwrap_or_default())).await;
}

async fn announce_window(tx: &LinkTx, state: &HostState) {
    let secs = state.pairing.remaining().map(|d| d.as_secs().clamp(1, u16::MAX as u64) as u16).unwrap_or(0);
    let _ = tx.send(Frame::new(FrameType::PairWindow, 0, secs.to_be_bytes().to_vec())).await;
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
    // server 的配对关系只放内存，所以每次连上都要重新声明
    for key in state.policy.announce_keys() {
        let _ = link.tx.send(Frame::new(FrameType::Allow, 0, key)).await;
    }
    if state.pairing.remaining().is_some() {
        announce_window(&link.tx, &state).await;
    }
    if state.trust_accounts {
        // 让日志里能看到本机当前属于哪个账号；没登录时提示怎么做
        let _ = link.tx.send(Frame::new(FrameType::Ctl, WHOAMI_ID, CtlRequest::Whoami.encode().unwrap_or_default())).await;
    }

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
                            println!("设备码：{}   （{} 分钟内有效）\n请在已登录的手机 App 里选择“添加宿主机”，输入该设备码。", format_device_code(&code), ttl_secs / 60);
                            *state.enroll_code.lock().unwrap() = Some(code.clone());
                            state.set(|s| {
                                s.account = AccountState::NotJoined;
                                s.code = Some(CodeInfo { code, expires_unix: status::now_unix() + ttl_secs as u64 });
                                s.push_event(EventKind::CodeIssued);
                            });
                            reenroll_at = Some(tokio::time::Instant::now() + Duration::from_secs(ttl_secs as u64 + 1));
                        }
                        (ENROLL_ID, Ok(CtlReply::HostEnrolled { account })) => {
                            println!("本机已加入账号 {}", account.contact);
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
            _ = state.pair_changed.notified() => announce_window(&link.tx, &state).await,
            _ = poll.tick() => {
                if state.trust_accounts {
                    send_ctl(&link.tx, WHOAMI_ID, &CtlRequest::Whoami).await;
                }
            }
            cmd = cmds.recv() => match cmd {
                Some(HostCmd::LeaveAccount) if state.trust_accounts => send_ctl(&link.tx, LOGOUT_ID, &CtlRequest::Logout).await,
                Some(HostCmd::NewCode) if state.trust_accounts && reenroll_at.is_some() => request_enroll(&link.tx, &state).await,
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
    let account_ok = state.trust_accounts && via_account;
    if state.policy.permits(&peer) || account_ok {
        if account_ok && !state.policy.permits(&peer) {
            tracing::info!("conn {cid}: device {who} (fingerprint {}) admitted as a member of this host's account", fingerprint(&peer));
        }
        tracing::info!("conn {cid}: device {who} connected");
        let fp = fingerprint(&peer);
        let via = account_ok && !state.policy.permits(&peer);
        state.set(|s| {
            s.devices.push(ActiveDevice { conn: cid, fingerprint: fp.clone(), via_account: via, since_unix: status::now_unix() });
            s.push_event(EventKind::DeviceConnected { fingerprint: fp.clone() });
        });
        if let Err(e) = handler::serve_terminal(MsgConn::new(sc), state.mgr.clone(), state.tools.clone(), state.roots.clone()).await {
            tracing::info!("conn {cid}: device {who} ended: {e:#}");
        }
        tracing::info!("conn {cid}: device {who} disconnected");
        state.set(|s| {
            s.devices.retain(|d| d.conn != cid);
            s.push_event(EventKind::DeviceDisconnected { fingerprint: fp.clone() });
        });
    } else if state.pairing.remaining().is_some() {
        tracing::info!("conn {cid}: unknown device {who} during pairing window");
        match handler::serve_pairing(MsgConn::new(sc), &peer, &state, &tx).await {
            Ok(true) => tracing::info!("conn {cid}: device {who} paired"),
            Ok(false) => tracing::warn!("conn {cid}: device {who} pairing rejected"),
            Err(e) => tracing::info!("conn {cid}: pairing with {who} ended: {e:#}"),
        }
    } else {
        tracing::warn!("conn {cid}: device {who} is not allowed");
        let fp = fingerprint(&peer);
        state.set(|s| s.push_event(EventKind::DeviceRejected { fingerprint: fp }));
        sc.close().await;
        return;
    }
    let _ = tx.send(Frame::new(FrameType::Close, cid, vec![])).await;
}

/// 一直连着 server：断开后指数退避重连，直到任务被取消。状态变化通过 [`HostState::subscribe`] 观察。
pub async fn run_forever(server: String, pin: Option<Vec<u8>>, state: Arc<HostState>) {
    let mut backoff = Duration::from_secs(1);
    loop {
        state.set(|s| s.link = LinkState::Connecting);
        let error = match Link::connect(&server, &state.id, pin.as_deref()).await {
            Ok(link) => {
                backoff = Duration::from_secs(1);
                println!("connected to {server}");
                serve_link(link, state.clone()).await;
                eprintln!("link lost, reconnecting in {backoff:?}");
                "link lost".to_string()
            }
            Err(e) => {
                eprintln!("connect failed: {e:#}, retrying in {backoff:?}");
                format!("{e:#}")
            }
        };
        state.set(|s| {
            s.link = LinkState::Offline { error: error.clone(), retry_secs: backoff.as_secs() };
            s.devices.clear();
            s.code = None;
            s.push_event(EventKind::LinkDown(error));
        });
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(30));
    }
}

/// 宿主机加入账号：申请设备码并等待已登录的手机认领。
/// `on_code` 在拿到设备码时调用（用来显示给用户）。成功返回账号信息；设备码过期返回错误。
pub async fn enroll(link: &mut Link, name: &str, mut on_code: impl FnMut(&str, u32)) -> anyhow::Result<AccountView> {
    use anyhow::{anyhow, Context};
    let timeout = Duration::from_secs(20);
    match ctl_call(link, &CtlRequest::HostEnroll { name: name.to_string() }, timeout).await? {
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
        CtlReply::Error { code, retry_after_secs, .. } => Err(anyhow!("{}", describe_error(code, retry_after_secs))),
        other => Err(anyhow!("unexpected reply: {other:?}")),
    }
}
