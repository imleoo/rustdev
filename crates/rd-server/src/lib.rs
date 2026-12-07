//! rd-server：认证设备、按公钥路由、原样转发密文。
//! 它没有任何端到端会话密钥，看不到 Data 帧的明文。
//!
//! 作为公网入口，它自带这些防护（阈值见 [`Limits`]）：
//! - 配对校验：只转发 host 声明过的 (app, host)，或 host 打开的限时配对窗口内的路由
//! - 按 IP 限制并发连接数与每分钟新连接数；IP 仅在连接来自环回（反向代理）时才取 `X-Real-IP`
//! - 限制同时进行的未认证握手数量
//! - 空闲超时，清理半开连接
//! - 单设备同时打开的连接数上限

pub mod accounts;
mod admin;
pub use admin::AdminOpts;

use anyhow::{anyhow, bail, Result};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        ConnectInfo, State,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use accounts::{Accounts, Effect, Handled};
use rd_core::account::{CtlError, CtlReply, CtlRequest, MAX_CTL_LEN};
use rd_core::noise::{Handshake, Identity, XX};
use rd_core::wire::{Frame, FrameType, DEVICE_ID_LEN, HEADER_LEN, MAX_PAYLOAD};
use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, Notify, OwnedSemaphorePermit, Semaphore},
};

type DeviceId = Vec<u8>;
const OUT_QUEUE: usize = 256;
/// 单个 host 最多声明多少个已配对设备，防止被滥用成内存占用。
const MAX_PAIRINGS_PER_HOST: usize = 256;

/// 防护阈值。`Default` 是面向公网的严格值。
#[derive(Debug, Clone)]
pub struct Limits {
    /// 是否要求配对。关闭仅用于本机开发与测试。
    pub require_pairing: bool,
    /// 同时进行的未认证握手上限（全局）。
    pub max_unauth_handshakes: usize,
    /// 单个 IP 同时保持的连接数上限。
    pub per_ip_max_conns: usize,
    /// 单个 IP 每分钟允许新建的连接数。
    pub per_ip_new_per_min: u32,
    /// 单个设备同时参与的路由连接数上限。
    pub max_routes_per_device: usize,
    /// 连接上超过这么久没有任何帧就关闭。客户端心跳须明显短于它。
    pub idle_timeout: Duration,
    /// 认证握手的超时。
    pub auth_timeout: Duration,
    /// 配对窗口的最长有效期，host 请求更长的会被截断。
    pub max_pair_window: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            require_pairing: true,
            max_unauth_handshakes: 32,
            per_ip_max_conns: 16,
            per_ip_new_per_min: 60,
            max_routes_per_device: 32,
            idle_timeout: Duration::from_secs(75),
            auth_timeout: Duration::from_secs(10),
            max_pair_window: Duration::from_secs(600),
        }
    }
}

pub struct ServerOpts {
    pub identity: Identity,
    /// 测试钩子：收到每个 Data 帧时，把 server 看到的载荷字节送出去，用来断言"server 只见密文"。
    pub tap: Option<mpsc::UnboundedSender<Vec<u8>>>,
    pub limits: Limits,
    /// 账号服务。为 `None` 时账号功能关闭，`Ctl` 请求一律应答 Unavailable，只剩旧的配对模式。
    pub accounts: Option<Arc<Accounts>>,
    /// 运营后台（只允许监听环回地址）。为 `None` 时不启动。
    pub admin: Option<AdminOpts>,
}

impl ServerOpts {
    pub fn new(identity: Identity) -> Self {
        Self { identity, tap: None, limits: Limits::default(), accounts: None, admin: None }
    }
}

/// 运行指标，供运营后台的 `/metrics` 输出。
struct Metrics {
    started: Instant,
    device_connections: AtomicU64,
    routes_ok: AtomicU64,
    routes_denied: AtomicU64,
    ctl_requests: AtomicU64,
    ctl_rate_limited: AtomicU64,
}

/// 单条连接上账号控制请求的限速：每分钟总数与同时在途数。
struct CtlGate {
    window_start: Instant,
    count: u32,
    inflight: Arc<std::sync::atomic::AtomicUsize>,
}

struct CtlSlot(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for CtlSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

const CTL_PER_MIN: u32 = 30;
const CTL_INFLIGHT: usize = 4;

impl CtlGate {
    fn new() -> Self {
        Self { window_start: Instant::now(), count: 0, inflight: Arc::new(std::sync::atomic::AtomicUsize::new(0)) }
    }

    fn admit(&mut self) -> Option<CtlSlot> {
        if self.window_start.elapsed() >= Duration::from_secs(60) {
            self.window_start = Instant::now();
            self.count = 0;
        }
        if self.count >= CTL_PER_MIN || self.inflight.load(Ordering::Relaxed) >= CTL_INFLIGHT {
            return None;
        }
        self.count += 1;
        self.inflight.fetch_add(1, Ordering::Relaxed);
        Some(CtlSlot(self.inflight.clone()))
    }
}

struct Entry {
    gen: u64,
    tx: mpsc::Sender<Frame>,
    /// 被新连接顶掉时通知旧连接的处理任务退出。不能靠关闭通道：处理任务自己也持有 tx。
    kill: Arc<Notify>,
}

/// 按 IP 的连接数与新连接速率限制。
struct IpLimiter {
    max_conns: usize,
    per_min: u32,
    map: Mutex<HashMap<IpAddr, IpState>>,
}

struct IpState {
    conns: usize,
    window_start: Instant,
    count: u32,
}

struct IpGuard {
    limiter: Arc<IpLimiter>,
    ip: IpAddr,
}

impl Drop for IpGuard {
    fn drop(&mut self) {
        let mut m = self.limiter.map.lock().unwrap();
        if let Some(s) = m.get_mut(&self.ip) {
            s.conns = s.conns.saturating_sub(1);
            if s.conns == 0 && s.window_start.elapsed() >= Duration::from_secs(60) {
                m.remove(&self.ip);
            }
        }
    }
}

impl IpLimiter {
    fn admit(self: &Arc<Self>, ip: IpAddr) -> Option<IpGuard> {
        let mut m = self.map.lock().unwrap();
        let now = Instant::now();
        let s = m.entry(ip).or_insert(IpState { conns: 0, window_start: now, count: 0 });
        if now.duration_since(s.window_start) >= Duration::from_secs(60) {
            s.window_start = now;
            s.count = 0;
        }
        if s.conns >= self.max_conns || s.count >= self.per_min {
            return None;
        }
        s.conns += 1;
        s.count += 1;
        Some(IpGuard { limiter: self.clone(), ip })
    }
}

/// 取客户端 IP。只有连接本身来自环回（即本机反向代理）时才信任 `X-Real-IP`，
/// 否则任何人都能靠伪造请求头绕过按 IP 的限流。
pub fn client_ip(peer: SocketAddr, headers: &HeaderMap) -> IpAddr {
    if peer.ip().is_loopback() {
        if let Some(v) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()).and_then(|s| s.trim().parse::<IpAddr>().ok()) {
            return v;
        }
    }
    peer.ip()
}

struct Hub {
    identity: Identity,
    tap: Option<mpsc::UnboundedSender<Vec<u8>>>,
    limits: Limits,
    ips: Arc<IpLimiter>,
    unauth: Arc<Semaphore>,
    /// 公钥 -> 当前连接。同一设备重连会顶掉旧连接。
    devices: Mutex<HashMap<DeviceId, Entry>>,
    /// conn_id -> 两端设备
    conns: Mutex<HashMap<u64, (DeviceId, DeviceId)>>,
    /// (app, host) 配对关系。仅内存：host 每次连上都会重新声明。
    pairings: Mutex<HashSet<(DeviceId, DeviceId)>>,
    /// host -> 配对窗口截止时间
    windows: Mutex<HashMap<DeviceId, Instant>>,
    accounts: Option<Arc<Accounts>>,
    metrics: Metrics,
    next_conn: AtomicU64,
    next_gen: AtomicU64,
}

struct Background(Vec<tokio::task::JoinHandle<()>>);

impl Drop for Background {
    fn drop(&mut self) {
        for t in &self.0 {
            t.abort();
        }
    }
}

pub async fn serve(listener: TcpListener, opts: ServerOpts) -> Result<()> {
    let l = &opts.limits;
    let hub = Arc::new(Hub {
        identity: opts.identity,
        tap: opts.tap,
        ips: Arc::new(IpLimiter { max_conns: l.per_ip_max_conns, per_min: l.per_ip_new_per_min, map: Mutex::new(HashMap::new()) }),
        unauth: Arc::new(Semaphore::new(l.max_unauth_handshakes)),
        limits: opts.limits,
        devices: Mutex::new(HashMap::new()),
        conns: Mutex::new(HashMap::new()),
        pairings: Mutex::new(HashSet::new()),
        windows: Mutex::new(HashMap::new()),
        accounts: opts.accounts,
        metrics: Metrics { started: Instant::now(), device_connections: AtomicU64::new(0), routes_ok: AtomicU64::new(0), routes_denied: AtomicU64::new(0), ctl_requests: AtomicU64::new(0), ctl_rate_limited: AtomicU64::new(0) },
        next_conn: AtomicU64::new(1),
        next_gen: AtomicU64::new(1),
    });
    // 后台任务与 serve 同生共死：serve 被取消或返回时一并停掉，释放它们持有的账号库
    let mut background = Background(Vec::new());
    if let Some(a) = hub.accounts.clone() {
        background.0.push(tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(3600));
            loop {
                tick.tick().await;
                a.maintenance().await;
            }
        }));
    }
    if let Some(admin) = opts.admin {
        let h = hub.clone();
        background.0.push(tokio::spawn(async move {
            if let Err(e) = admin::serve(h, admin).await {
                tracing::error!("admin interface stopped: {e:#}");
            }
        }));
    }
    let app = Router::new().route("/ws", get(ws_handler)).with_state(hub);
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await?;
    Ok(())
}

async fn ws_handler(
    State(hub): State<Arc<Hub>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let ip = client_ip(peer, &headers);
    let Some(guard) = hub.ips.admit(ip) else {
        return (StatusCode::TOO_MANY_REQUESTS, "rate limited").into_response();
    };
    ws.max_message_size(HEADER_LEN + MAX_PAYLOAD).on_upgrade(move |socket| async move {
        if let Err(e) = handle(hub, socket, ip).await {
            tracing::debug!("connection from {ip} ended: {e:#}");
        }
        drop(guard);
    })
}

async fn handle(hub: Arc<Hub>, mut socket: WebSocket, ip: IpAddr) -> Result<()> {
    // 未认证阶段占用全局名额，防止海量慢握手拖垮进程
    let permit: OwnedSemaphorePermit = hub.unauth.clone().try_acquire_owned().map_err(|_| anyhow!("too many pending handshakes"))?;
    let dev = tokio::time::timeout(hub.limits.auth_timeout, authenticate(&hub.identity, &mut socket))
        .await
        .map_err(|_| anyhow!("auth timed out"))??;
    drop(permit);
    if dev.len() != DEVICE_ID_LEN {
        bail!("unexpected device key length {}", dev.len());
    }

    let (tx, mut rx) = mpsc::channel::<Frame>(OUT_QUEUE);
    let gen = hub.next_gen.fetch_add(1, Ordering::Relaxed);
    let kill = Arc::new(Notify::new());
    let old = hub.devices.lock().unwrap().insert(dev.clone(), Entry { gen, tx: tx.clone(), kill: kill.clone() });
    if let Some(old) = old {
        old.kill.notify_one();
        hub.close_conns_of(&dev).await; // 旧连接上的会话随之作废
    }
    hub.metrics.device_connections.fetch_add(1, Ordering::Relaxed);
    tracing::info!("device online: {}", &hex::encode(&dev)[..16]);

    let idle = tokio::time::sleep(hub.limits.idle_timeout);
    tokio::pin!(idle);
    let mut ctl_gate = CtlGate::new();
    let result = async {
        loop {
            tokio::select! {
                msg = socket.recv() => match msg {
                    Some(Ok(Message::Binary(b))) => {
                        idle.as_mut().reset(tokio::time::Instant::now() + hub.limits.idle_timeout);
                        let f = Frame::decode(&b)?;
                        if f.ftype == FrameType::Ctl {
                            start_ctl(&hub, &dev, ip, f, &tx, &mut ctl_gate).await;
                        } else {
                            hub.on_frame(&dev, f, &tx).await;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => return Ok(()),
                    Some(Ok(_)) => {}
                    Some(Err(e)) => return Err(anyhow!(e)),
                },
                out = rx.recv() => match out {
                    Some(f) => socket.send(Message::Binary(f.encode().into())).await?,
                    None => return Ok(()),
                },
                _ = kill.notified() => return Ok(()), // 被同一设备的新连接顶掉
                _ = &mut idle => bail!("idle timeout"),
            }
        }
    }
    .await;

    hub.unregister(&dev, gen).await;
    tracing::info!("device offline: {}", &hex::encode(&dev)[..16]);
    result
}

/// 受理一条账号控制请求：先限速，再放进独立任务执行（发短信或邮件可能要几秒，不能堵住这条连接的收发）。
async fn start_ctl(hub: &Arc<Hub>, dev: &DeviceId, ip: IpAddr, f: Frame, tx: &mpsc::Sender<Frame>, gate: &mut CtlGate) {
    let id = f.conn_id;
    hub.metrics.ctl_requests.fetch_add(1, Ordering::Relaxed);
    let reply = move |r: CtlReply| Frame::new(FrameType::CtlReply, id, r.encode().unwrap_or_default());
    let Some(slot) = gate.admit() else {
        hub.metrics.ctl_rate_limited.fetch_add(1, Ordering::Relaxed);
        let _ = tx.send(reply(CtlReply::Error { code: CtlError::RateLimited, message: "too many requests".into(), retry_after_secs: 10 })).await;
        return;
    };
    let Some(accounts) = hub.accounts.clone() else {
        let _ = tx.send(reply(CtlReply::error(CtlError::Unavailable, "accounts are not enabled on this server"))).await;
        return;
    };
    if f.payload.len() > MAX_CTL_LEN {
        let _ = tx.send(reply(CtlReply::error(CtlError::BadRequest, "request too large"))).await;
        return;
    }
    let (hub, dev, tx) = (hub.clone(), dev.clone(), tx.clone());
    tokio::spawn(async move {
        let _slot = slot;
        let handled = match CtlRequest::decode(&f.payload) {
            Ok(req) => {
                let online = |d: &[u8]| hub.devices.lock().unwrap().contains_key(d);
                accounts.handle(&dev, ip, id, req, &online).await
            }
            Err(_) => Handled::err(CtlError::BadRequest, "malformed request"),
        };
        let _ = tx.send(reply(handled.reply)).await;
        hub.apply_effects(handled.effects).await;
    });
}

/// Noise_XX：证明设备持有其私钥，并得到设备公钥作为身份。
async fn authenticate(id: &Identity, socket: &mut WebSocket) -> Result<DeviceId> {
    let mut hs = Handshake::responder(XX, id)?;
    while !hs.finished() {
        if hs.my_turn() {
            let m = hs.write(&[])?;
            socket.send(Message::Binary(Frame::new(FrameType::Auth, 0, m).encode().into())).await?;
        } else {
            let f = loop {
                match socket.recv().await {
                    Some(Ok(Message::Binary(b))) => break Frame::decode(&b)?,
                    Some(Ok(Message::Close(_))) | None => bail!("closed during auth"),
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return Err(anyhow!(e)),
                }
            };
            if f.ftype != FrameType::Auth {
                bail!("expected Auth frame, got {:?}", f.ftype);
            }
            hs.read(&f.payload)?;
        }
    }
    hs.remote_static().ok_or_else(|| anyhow!("no static key"))
}

impl Hub {
    fn is_online(&self, dev: &[u8]) -> bool {
        self.devices.lock().unwrap().contains_key(dev)
    }

    async fn apply_effects(&self, effects: Vec<Effect>) {
        for e in effects {
            match e {
                Effect::CloseConns(d) => self.revoke_conns_of(&d).await,
                Effect::Push { to, conn_id, reply } => {
                    self.send_to(&to, Frame::new(FrameType::CtlReply, conn_id, reply.encode().unwrap_or_default())).await;
                }
            }
        }
    }

    async fn on_frame(&self, from: &DeviceId, f: Frame, reply: &mpsc::Sender<Frame>) {
        match f.ftype {
            FrameType::Route => self.route(from, f.payload, reply).await,
            FrameType::Data => {
                if let Some(tap) = &self.tap {
                    let _ = tap.send(f.payload.clone());
                }
                self.forward(from, f).await;
            }
            FrameType::Close => {
                if let Some(other) = self.take_conn(from, f.conn_id) {
                    self.send_to(&other, Frame::new(FrameType::Close, f.conn_id, vec![])).await;
                }
            }
            FrameType::Ping => {
                let _ = reply.send(Frame::new(FrameType::Ping, 0, vec![])).await;
            }
            FrameType::Allow => self.allow(from, f.payload, reply).await,
            FrameType::PairWindow => self.pair_window(from, &f.payload),
            // 设备不应发送这些类型
            FrameType::Auth | FrameType::ConnOpen | FrameType::Error | FrameType::Ctl | FrameType::CtlReply => {
                let _ = reply.send(Frame::new(FrameType::Error, f.conn_id, b"unexpected frame type".to_vec())).await;
            }
        }
    }

    /// host 声明：允许某个 app 路由到我。授权只能授给发送者自己，所以无法替别人授权。
    async fn allow(&self, host: &DeviceId, app: Vec<u8>, reply: &mpsc::Sender<Frame>) {
        if app.len() != DEVICE_ID_LEN {
            let _ = reply.send(Frame::new(FrameType::Error, 0, b"bad app key".to_vec())).await;
            return;
        }
        let ok = {
            let mut p = self.pairings.lock().unwrap();
            let held = p.iter().filter(|(_, h)| h == host).count();
            if held >= MAX_PAIRINGS_PER_HOST && !p.contains(&(app.clone(), host.clone())) {
                false
            } else {
                p.insert((app, host.clone()));
                true
            }
        };
        if !ok {
            let _ = reply.send(Frame::new(FrameType::Error, 0, b"too many pairings".to_vec())).await;
        }
    }

    fn pair_window(&self, host: &DeviceId, payload: &[u8]) {
        let Ok(b) = <[u8; 2]>::try_from(payload) else { return };
        let secs = u16::from_be_bytes(b) as u64;
        let mut w = self.windows.lock().unwrap();
        if secs == 0 {
            w.remove(host);
        } else {
            let d = Duration::from_secs(secs).min(self.limits.max_pair_window);
            w.insert(host.clone(), Instant::now() + d);
        }
    }

    /// 路由是否放行；放行时返回 `verified`：是否因为"同一账号"而放行（旧的配对规则放行则为 false）。
    fn route_decision(&self, app: &DeviceId, host: &DeviceId) -> Option<bool> {
        if self.accounts.as_ref().is_some_and(|a| a.same_account(app, host)) {
            return Some(true);
        }
        if !self.limits.require_pairing {
            return Some(false);
        }
        if self.pairings.lock().unwrap().contains(&(app.clone(), host.clone())) {
            return Some(false);
        }
        self.windows.lock().unwrap().get(host).is_some_and(|t| *t > Instant::now()).then_some(false)
    }

    async fn route(&self, src: &DeviceId, dst: Vec<u8>, reply: &mpsc::Sender<Frame>) {
        let err = |m: &str| Frame::new(FrameType::Error, 0, m.as_bytes().to_vec());
        if dst.len() != DEVICE_ID_LEN {
            let _ = reply.send(err("bad destination")).await;
            return;
        }
        let Some(verified) = self.route_decision(src, &dst) else {
            self.metrics.routes_denied.fetch_add(1, Ordering::Relaxed);
            let _ = reply.send(err("not paired")).await;
            return;
        };
        self.metrics.routes_ok.fetch_add(1, Ordering::Relaxed);
        if !self.devices.lock().unwrap().contains_key(&dst) {
            let _ = reply.send(err("peer offline")).await;
            return;
        }
        let too_many = {
            let conns = self.conns.lock().unwrap();
            let max = self.limits.max_routes_per_device;
            let count = |d: &DeviceId| conns.values().filter(|(a, b)| a == d || b == d).count();
            count(src) >= max || count(&dst) >= max
        };
        if too_many {
            let _ = reply.send(err("too many connections")).await;
            return;
        }
        let id = self.next_conn.fetch_add(1, Ordering::Relaxed);
        self.conns.lock().unwrap().insert(id, (src.clone(), dst.clone()));
        let with_flag = |mut k: Vec<u8>| {
            if verified {
                k.push(1); // 声明双方属于同一账号
            }
            k
        };
        self.send_to(&dst, Frame::new(FrameType::ConnOpen, id, with_flag(src.clone()))).await;
        let _ = reply.send(Frame::new(FrameType::ConnOpen, id, with_flag(dst))).await;
    }

    async fn forward(&self, from: &DeviceId, f: Frame) {
        let other = {
            let conns = self.conns.lock().unwrap();
            match conns.get(&f.conn_id) {
                Some((a, b)) if a == from => Some(b.clone()),
                Some((a, b)) if b == from => Some(a.clone()),
                _ => None, // 不是这条连接的参与者：丢弃
            }
        };
        let Some(other) = other else { return };
        let conn_id = f.conn_id;
        // 慢消费者：队列满就关闭整条连接，绝不静默丢帧（丢一帧会让 Noise 流永久失步）。
        if !self.try_send_to(&other, f) {
            if let Some(o) = self.take_conn(from, conn_id) {
                self.send_to(&o, Frame::new(FrameType::Close, conn_id, vec![])).await;
            }
            self.send_to(from, Frame::new(FrameType::Close, conn_id, vec![])).await;
        }
    }

    fn take_conn(&self, from: &DeviceId, conn_id: u64) -> Option<DeviceId> {
        let mut conns = self.conns.lock().unwrap();
        let other = match conns.get(&conn_id) {
            Some((a, b)) if a == from => b.clone(),
            Some((a, b)) if b == from => a.clone(),
            _ => return None,
        };
        conns.remove(&conn_id);
        Some(other)
    }

    fn try_send_to(&self, dev: &DeviceId, f: Frame) -> bool {
        let tx = self.devices.lock().unwrap().get(dev).map(|e| e.tx.clone());
        tx.is_some_and(|t| t.try_send(f).is_ok())
    }

    async fn send_to(&self, dev: &DeviceId, f: Frame) {
        let tx = self.devices.lock().unwrap().get(dev).map(|e| e.tx.clone());
        if let Some(t) = tx {
            let _ = t.send(f).await;
        }
    }

    async fn close_conns_of(&self, dev: &DeviceId) {
        self.drop_conns_of(dev, false).await
    }

    /// 设备被撤销或换了账号：它仍在线，所以它自己也要收到 Close，不能只通知对端。
    async fn revoke_conns_of(&self, dev: &DeviceId) {
        self.drop_conns_of(dev, true).await
    }

    async fn drop_conns_of(&self, dev: &DeviceId, notify_self: bool) {
        let gone: Vec<(u64, DeviceId)> = {
            let mut conns = self.conns.lock().unwrap();
            let ids: Vec<u64> = conns.iter().filter(|(_, (a, b))| a == dev || b == dev).map(|(i, _)| *i).collect();
            ids.into_iter()
                .filter_map(|i| conns.remove(&i).map(|(a, b)| (i, if &a == dev { b } else { a })))
                .collect()
        };
        for (id, peer) in gone {
            self.send_to(&peer, Frame::new(FrameType::Close, id, vec![])).await;
            if notify_self {
                self.send_to(dev, Frame::new(FrameType::Close, id, vec![])).await;
            }
        }
    }

    async fn unregister(&self, dev: &DeviceId, gen: u64) {
        let removed = {
            let mut d = self.devices.lock().unwrap();
            match d.get(dev) {
                Some(e) if e.gen == gen => d.remove(dev).is_some(),
                _ => false, // 已被新连接顶掉，不要误删
            }
        };
        if removed {
            self.windows.lock().unwrap().remove(dev); // host 掉线，配对窗口随之关闭
            self.close_conns_of(dev).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(real_ip: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("x-real-ip", HeaderValue::from_str(real_ip).unwrap());
        h
    }

    #[test]
    fn real_ip_is_trusted_only_from_loopback() {
        let from_proxy: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let from_internet: SocketAddr = "203.0.113.9:5000".parse().unwrap();
        assert_eq!(client_ip(from_proxy, &headers("198.51.100.7")), "198.51.100.7".parse::<IpAddr>().unwrap());
        // 直连的外部客户端伪造请求头必须无效
        assert_eq!(client_ip(from_internet, &headers("198.51.100.7")), "203.0.113.9".parse::<IpAddr>().unwrap());
        // 请求头格式错误时回退到对端地址
        assert_eq!(client_ip(from_proxy, &headers("not-an-ip")), "127.0.0.1".parse::<IpAddr>().unwrap());
        assert_eq!(client_ip(from_proxy, &HeaderMap::new()), "127.0.0.1".parse::<IpAddr>().unwrap());
    }

    #[test]
    fn ip_limiter_caps_concurrency_and_rate() {
        let l = Arc::new(IpLimiter { max_conns: 2, per_min: 4, map: Mutex::new(HashMap::new()) });
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        let other: IpAddr = "192.0.2.2".parse().unwrap();
        let a = l.admit(ip).unwrap();
        let _b = l.admit(ip).unwrap();
        assert!(l.admit(ip).is_none(), "并发上限 2");
        assert!(l.admit(other).is_some(), "不同 IP 互不影响");
        drop(a);
        let _c = l.admit(ip).unwrap(); // 释放一个后可再进，这是该 IP 本分钟第 3 次
        drop(_c);
        let _d = l.admit(ip).unwrap(); // 第 4 次
        assert!(l.admit(ip).is_none(), "每分钟新连接上限 4（第 5 次被拒）");
    }
}
