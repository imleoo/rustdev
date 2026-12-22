//! 账号模式下的测试栈：真实 server（带账号库）、真实 host、用同一个账号放行的客户端设备。
//! 宿主机只放行与它同账号的设备，所以所有端到端测试都走这条真实的账号路径。
#![allow(dead_code)]

use rd_core::{
    account::{ctl_call, CtlReply, CtlRequest, DeviceKind},
    link::Link,
    noise::Identity,
    wire::{Frame, FrameType},
};
use rd_host::{serve_link, status::AccountState, HostState};
use rd_server::accounts::{
    clock::Clock,
    contact::Contact,
    sender::{CodeSender, SendFuture},
    AccountConfig, Accounts, Registration,
};
use rd_server::{serve, Limits, ServerOpts};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{net::TcpListener, time::timeout};

pub const T: Duration = Duration::from_secs(15);
/// 测试账号的邮箱（全小写，即规范形式）。
pub const EMAIL: &str = "owner@example.com";

/// 记下发出的验证码，测试用它完成登录。
#[derive(Default)]
pub struct Capture(Mutex<Vec<(String, String)>>);

impl CodeSender for Capture {
    fn send<'a>(&'a self, to: &'a Contact, code: &'a str, _ttl: u32) -> SendFuture<'a> {
        Box::pin(async move {
            self.0
                .lock()
                .unwrap()
                .push((to.canonical.clone(), code.to_string()));
            Ok(())
        })
    }
}

impl Capture {
    pub fn code(&self, who: &str) -> String {
        self.0
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|(t, _)| t == who)
            .map(|(_, c)| c.clone())
            .expect("没有发过码")
    }
}

/// 可拨动的时钟：同一个邮箱有发码冷却，测试里让多台设备登录同一账号要靠它快进。
pub struct Manual(pub AtomicU64);

impl Clock for Manual {
    fn now(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// 每次调用都给一个独占的目录：测试并行跑，账号库是嵌入式的，同一目录只能一个实例打开。
fn data_dir(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let dir = std::env::temp_dir().join(format!(
        "rd-host-acct-{}-{tag}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// 启动带账号库的 server，返回地址、验证码记录与时钟。
pub async fn start_server_with_clock(
    tag: &str,
    limits: Limits,
) -> (String, Arc<Capture>, Arc<Manual>) {
    start_server_tapped(tag, limits, None).await
}

/// 同上；`tap` 非空时，中继收到的每个 Data 帧载荷都送一份出来（即中继能看到的全部终端流量）。
pub async fn start_server_tapped(
    tag: &str,
    limits: Limits,
    tap: Option<tokio::sync::mpsc::UnboundedSender<Vec<u8>>>,
) -> (String, Arc<Capture>, Arc<Manual>) {
    let sms = Arc::new(Capture::default());
    let clock = Arc::new(Manual(AtomicU64::new(1_000_000)));
    let cfg = AccountConfig {
        registration: Registration::Open,
        ..Default::default()
    };
    let accounts = Accounts::open(
        &data_dir(tag),
        cfg,
        Some(sms.clone()),
        Some(sms.clone()),
        clock.clone(),
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    tokio::spawn(serve(
        listener,
        ServerOpts {
            identity: Identity::generate().unwrap(),
            tap,
            limits,
            accounts: Some(accounts),
            admin: None,
        },
    ));
    (url, sms, clock)
}

pub async fn start_server(tag: &str) -> (String, Arc<Capture>) {
    let (url, sms, _) = start_server_with_clock(tag, Limits::default()).await;
    (url, sms)
}

/// 用邮箱登录，返回保持在线的链路（用来发 ClaimHost 等）。`email` 须为小写（即账号的规范形式）。
pub async fn email_login(url: &str, sms: &Capture, id: &Identity, email: &str) -> Link {
    let mut l = Link::connect(url, id, None).await.unwrap();
    assert!(matches!(
        ctl_call(
            &mut l,
            &CtlRequest::SendCode {
                target: email.into()
            },
            T
        )
        .await
        .unwrap(),
        CtlReply::CodeSent { .. }
    ));
    let r = ctl_call(
        &mut l,
        &CtlRequest::Verify {
            target: email.into(),
            code: sms.code(email),
            device_name: "测试手机".into(),
            kind: DeviceKind::Phone,
        },
        T,
    )
    .await
    .unwrap();
    assert!(matches!(r, CtlReply::LoggedIn { .. }), "{r:?}");
    l
}

/// 让 host 连上某个 server，并等到 server 登记该设备，然后开始服务（会自动申请设备码）。
pub async fn attach_host(url: &str, state: &Arc<HostState>) {
    let mut link = Link::connect(url, &state.id, None).await.unwrap();
    // Ping 往返说明认证后的主循环已在运行
    link.tx
        .send(Frame::new(FrameType::Ping, 0, vec![]))
        .await
        .unwrap();
    assert_eq!(
        timeout(T, link.rx.recv()).await.unwrap().unwrap().ftype,
        FrameType::Ping
    );
    tokio::spawn(serve_link(link, state.clone()));
}

/// 等宿主机申请到设备码，用已登录的手机链路认领，并等到宿主机确认已加入账号。
pub async fn claim_host(phone: &mut Link, state: &Arc<HostState>) {
    let code = timeout(T, async {
        loop {
            if let Some(c) = state.pending_enroll_code() {
                return c;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("宿主机应自动申请设备码");
    assert!(matches!(
        ctl_call(phone, &CtlRequest::ClaimHost { code }, T)
            .await
            .unwrap(),
        CtlReply::Claimed(_)
    ));
    timeout(T, async {
        while !matches!(state.status().account, AccountState::Joined { .. }) {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("宿主机应确认已加入账号");
}

/// 启动 server 与 host，并把 `clients` 里的设备都登记进宿主机所在的账号。没有列出的设备会被 server 拒绝。
pub async fn start_stack(
    tag: &str,
    limits: Limits,
    state: Arc<HostState>,
    clients: &[&Identity],
) -> String {
    start_stack_tapped(tag, limits, state, clients, None).await
}

pub async fn start_stack_tapped(
    tag: &str,
    limits: Limits,
    state: Arc<HostState>,
    clients: &[&Identity],
    tap: Option<tokio::sync::mpsc::UnboundedSender<Vec<u8>>>,
) -> String {
    let (url, sms, clock) = start_server_tapped(tag, limits, tap).await;
    attach_host(&url, &state).await;
    for (i, c) in clients.iter().enumerate() {
        clock.0.fetch_add(61, Ordering::SeqCst); // 同一号码的发码冷却
        let mut phone = email_login(&url, &sms, c, EMAIL).await;
        if i == 0 {
            claim_host(&mut phone, &state).await;
        }
        drop(phone); // 同一密钥在 server 上只保留一条连接，释放它，之后用同一把密钥去连宿主机
    }
    url
}
