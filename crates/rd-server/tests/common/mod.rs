//! 账号相关集成测试共用的辅助：假发送器、可拨动时钟、启动 server、控制请求收发。
#![allow(dead_code)]

use rd_core::{
    account::{CtlError, CtlReply, CtlRequest, DeviceKind},
    link::Link,
    noise::Identity,
    wire::{Frame, FrameType},
};
use rd_server::accounts::{
    clock::Clock,
    contact::Contact,
    sender::{CodeSender, SendFuture},
    AccountConfig, Accounts, Registration,
};
use rd_server::{serve, AdminOpts, Limits, ServerOpts};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{net::TcpListener, task::JoinHandle, time::timeout};

pub const T: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Fake {
    pub sent: Mutex<Vec<(String, String)>>,
    pub fail: AtomicBool,
}

impl Fake {
    pub fn last(&self, canonical: &str) -> String {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(t, _)| t == canonical)
            .map(|(_, c)| c.clone())
            .unwrap_or_else(|| panic!("没有给 {canonical} 发过验证码"))
    }
    pub fn count(&self) -> usize {
        self.sent.lock().unwrap().len()
    }
}

impl CodeSender for Fake {
    fn send<'a>(&'a self, to: &'a Contact, code: &'a str, _ttl: u32) -> SendFuture<'a> {
        Box::pin(async move {
            if self.fail.load(Ordering::SeqCst) {
                anyhow::bail!("provider down");
            }
            self.sent
                .lock()
                .unwrap()
                .push((to.canonical.clone(), code.to_string()));
            Ok(())
        })
    }
}

pub struct Manual(pub AtomicU64);

impl Clock for Manual {
    fn now(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

pub struct Env {
    pub url: String,
    pub sms: Arc<Fake>,
    pub email: Arc<Fake>,
    pub clock: Arc<Manual>,
    pub dir: PathBuf,
    pub task: JoinHandle<anyhow::Result<()>>,
    /// 运营后台根地址，如 http://127.0.0.1:12345
    pub admin: String,
}

pub const ADMIN_TOKEN: &str = "test-admin-token-0123456789abcdef";

impl Env {
    pub fn advance(&self, secs: u64) {
        self.clock.0.fetch_add(secs, Ordering::SeqCst);
    }
}

pub fn open_cfg() -> AccountConfig {
    AccountConfig {
        registration: Registration::Open,
        allowed_country_codes: vec!["86".into(), "1".into()],
        ..Default::default()
    }
}

pub fn tmp(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("rd-acct-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    p
}

pub async fn start(tag: &str, cfg: AccountConfig) -> Env {
    start_in(
        tmp(tag),
        cfg,
        Arc::new(Manual(AtomicU64::new(1_000_000))),
        Default::default(),
        Default::default(),
    )
    .await
}

pub async fn start_in(
    dir: PathBuf,
    cfg: AccountConfig,
    clock: Arc<Manual>,
    sms: Arc<Fake>,
    email: Arc<Fake>,
) -> Env {
    start_in_with(dir, cfg, clock, sms, email, vec![]).await
}

/// 同 [`start_in`]，并让运营后台额外放行这些 Host（模拟经反向代理用域名访问）。
pub async fn start_in_with(
    dir: PathBuf,
    cfg: AccountConfig,
    clock: Arc<Manual>,
    sms: Arc<Fake>,
    email: Arc<Fake>,
    admin_hosts: Vec<String>,
) -> Env {
    // 上一个实例的连接任务可能还没完全退出，redb 的文件锁要等它们释放
    let mut tries = 0;
    let accounts = loop {
        match Accounts::open(
            &dir,
            cfg.clone(),
            Some(sms.clone()),
            Some(email.clone()),
            clock.clone(),
        ) {
            Ok(a) => break a,
            Err(e) if tries < 40 => {
                tries += 1;
                let _ = e;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(e) => panic!("打开账号库失败：{e:#}"),
        }
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let admin_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let admin = format!("http://{}", admin_listener.local_addr().unwrap());
    let opts = ServerOpts {
        identity: Identity::generate().unwrap(),
        tap: None,
        limits: Limits::default(),
        accounts: Some(accounts),
        admin: Some(AdminOpts {
            allowed_hosts: admin_hosts,
            ..AdminOpts::new(admin_listener, ADMIN_TOKEN.into())
        }),
    };
    let task = tokio::spawn(serve(listener, opts));
    Env {
        url,
        sms,
        email,
        clock,
        dir,
        task,
        admin,
    }
}

pub static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub async fn ctl(l: &mut Link, req: CtlRequest) -> CtlReply {
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    l.tx.send(Frame::new(FrameType::Ctl, id, req.encode().unwrap()))
        .await
        .unwrap();
    loop {
        let f = timeout(T, l.rx.recv())
            .await
            .expect("等待 CtlReply 超时")
            .expect("链路关闭");
        if f.ftype == FrameType::CtlReply && f.conn_id == id {
            return CtlReply::decode(&f.payload).unwrap();
        }
    }
}

pub fn code_of(r: &CtlReply) -> CtlError {
    match r {
        CtlReply::Error { code, .. } => *code,
        other => panic!("期望错误，得到 {other:?}"),
    }
}

pub async fn connect(env: &Env) -> (Link, Identity) {
    let id = Identity::generate().unwrap();
    let mut l = Link::connect(&env.url, &id, None).await.unwrap();
    l.tx.send(Frame::new(FrameType::Ping, 0, vec![]))
        .await
        .unwrap();
    loop {
        if timeout(T, l.rx.recv()).await.unwrap().unwrap().ftype == FrameType::Ping {
            break;
        }
    }
    (l, id)
}

pub fn verify(target: &str, code: &str) -> CtlRequest {
    CtlRequest::Verify {
        target: target.into(),
        code: code.into(),
        device_name: "测试设备".into(),
        kind: DeviceKind::Phone,
    }
}

/// 发码并登录，返回 Verify 的应答。先拨过冷却时间，让同一号码在一个测试里可以多次登录。
pub async fn login(env: &Env, l: &mut Link, target: &str, canonical: &str) -> CtlReply {
    env.advance(61);
    let r = ctl(
        l,
        CtlRequest::SendCode {
            target: target.into(),
        },
    )
    .await;
    assert!(matches!(r, CtlReply::CodeSent { .. }), "{r:?}");
    let fake = if target.contains('@') {
        &env.email
    } else {
        &env.sms
    };
    ctl(l, verify(target, &fake.last(canonical))).await
}

pub async fn route(l: &mut Link, dst: &[u8]) -> Result<Frame, String> {
    l.tx.send(Frame::new(FrameType::Route, 0, dst.to_vec()))
        .await
        .unwrap();
    loop {
        let f = timeout(T, l.rx.recv())
            .await
            .map_err(|_| "timeout")?
            .ok_or("link closed")?;
        match f.ftype {
            FrameType::ConnOpen => return Ok(f),
            FrameType::Error => return Err(String::from_utf8_lossy(&f.payload).into()),
            _ => {}
        }
    }
}

pub async fn expect_frame(l: &mut Link, ft: FrameType) -> Frame {
    loop {
        let f = timeout(T, l.rx.recv())
            .await
            .unwrap_or_else(|_| panic!("等待 {ft:?} 超时"))
            .expect("链路关闭");
        if f.ftype == ft {
            return f;
        }
    }
}

/// 带令牌的 HTTP 请求，返回（状态码，正文）。
pub async fn http(
    method: &str,
    url: String,
    token: Option<&str>,
    body: Option<String>,
) -> (u16, String) {
    http_h(method, url, token, body, &[]).await
}

/// 同 [`http`]，可附加请求头（如模拟反向代理写入的 `X-Real-IP`）。
pub async fn http_h(
    method: &str,
    url: String,
    token: Option<&str>,
    body: Option<String>,
    headers: &[(&str, &str)],
) -> (u16, String) {
    let (method, token) = (method.to_string(), token.map(String::from));
    let headers: Vec<(String, String)> = headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(10)))
            .build()
            .into();
        let mut req = ureq::http::Request::builder()
            .method(method.as_str())
            .uri(&url);
        if let Some(t) = &token {
            req = req.header("Authorization", format!("Bearer {t}"));
        }
        for (k, v) in &headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if body.is_some() {
            req = req.header("Content-Type", "application/json");
        }
        let req = req.body(body.unwrap_or_default()).unwrap();
        let mut r = agent.run(req).unwrap();
        (
            r.status().as_u16(),
            r.body_mut().read_to_string().unwrap_or_default(),
        )
    })
    .await
    .unwrap()
}

pub async fn admin_get(env: &Env, path: &str) -> serde_json::Value {
    let (st, body) = http(
        "GET",
        format!("{}{path}", env.admin),
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, 200, "GET {path}: {body}");
    serde_json::from_str(&body).unwrap()
}
