//! 账号模式下的宿主机：加入账号、同账号手机无需配对即可连接、别的账号与未开启信任的宿主机被拒绝。

use rd_core::{
    account::{ctl_call, CtlReply, CtlRequest, DeviceKind},
    client::connect_host,
    link::Link,
    noise::Identity,
    proto::{ClientMsg, HostMsg},
};
use rd_host::{config::ToolRegistry, enroll, policy::Policy, serve_link, HostState};
use rd_server::accounts::{
    clock::SystemClock,
    contact::Contact,
    sender::{CodeSender, SendFuture},
    AccountConfig, Accounts, Registration,
};
use rd_server::{serve, Limits, ServerOpts};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::net::TcpListener;

const T: Duration = Duration::from_secs(15);

#[derive(Default)]
struct Capture(Mutex<Vec<(String, String)>>);

impl CodeSender for Capture {
    fn send<'a>(&'a self, to: &'a Contact, code: &'a str, _ttl: u32) -> SendFuture<'a> {
        Box::pin(async move {
            self.0.lock().unwrap().push((to.canonical.clone(), code.to_string()));
            Ok(())
        })
    }
}

impl Capture {
    fn code(&self, who: &str) -> String {
        self.0.lock().unwrap().iter().rev().find(|(t, _)| t == who).map(|(_, c)| c.clone()).expect("没有发过码")
    }
}

async fn start_server(tag: &str) -> (String, Arc<Capture>) {
    let dir = std::env::temp_dir().join(format!("rd-host-acct-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let sms = Arc::new(Capture::default());
    let cfg = AccountConfig { registration: Registration::Open, allowed_country_codes: vec!["86".into()], ..Default::default() };
    let accounts = Accounts::open(&dir, cfg, Some(sms.clone()), None, Arc::new(SystemClock)).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    tokio::spawn(serve(listener, ServerOpts { identity: Identity::generate().unwrap(), tap: None, limits: Limits::default(), accounts: Some(accounts), admin: None }));
    (url, sms)
}

/// 手机用手机号登录，返回保持在线的链路（用来发 ClaimHost）。
async fn phone_login(url: &str, sms: &Capture, id: &Identity, number: &str, canonical: &str) -> Link {
    let mut l = Link::connect(url, id, None).await.unwrap();
    assert!(matches!(ctl_call(&mut l, &CtlRequest::SendCode { target: number.into() }, T).await.unwrap(), CtlReply::CodeSent { .. }));
    let r = ctl_call(&mut l, &CtlRequest::Verify { target: number.into(), code: sms.code(canonical), device_name: "测试手机".into(), kind: DeviceKind::Phone }, T).await.unwrap();
    assert!(matches!(r, CtlReply::LoggedIn { .. }), "{r:?}");
    l
}

/// 宿主机走设备码流程加入账号，返回可以直接 serve 的链路。
async fn host_join(url: &str, phone: &mut Link, host: &Identity) -> Link {
    let mut hl = Link::connect(url, host, None).await.unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let acct = enroll(&mut hl, "测试宿主机", |code, _| {
            let _ = tx.send(code.to_string());
        })
        .await
        .unwrap();
        (hl, acct)
    });
    let code = tokio::time::timeout(T, rx.recv()).await.unwrap().unwrap();
    assert!(matches!(ctl_call(phone, &CtlRequest::ClaimHost { code }, T).await.unwrap(), CtlReply::Claimed(_)));
    let (hl, acct) = tokio::time::timeout(T, task).await.unwrap().unwrap();
    assert!(acct.contact.contains("****"));
    hl
}

fn registry() -> Arc<ToolRegistry> {
    Arc::new(ToolRegistry::builtin())
}

async fn list_tools(url: &str, id: &Identity, host_pub: &[u8]) -> anyhow::Result<Vec<String>> {
    let mut m = connect_host(url, id, host_pub, None).await?;
    m.send(&ClientMsg::ListTools).await?;
    match m.recv::<HostMsg>().await? {
        HostMsg::Tools(t) => Ok(t),
        other => anyhow::bail!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn same_account_phone_reaches_a_trusting_host_without_pairing() {
    let (url, sms) = start_server("ok").await;
    let (phone, host, stranger) = (Identity::generate().unwrap(), Arc::new(Identity::generate().unwrap()), Identity::generate().unwrap());
    let mut plink = phone_login(&url, &sms, &phone, "+86 138 0013 8000", "+8613800138000").await;
    let hl = host_join(&url, &mut plink, &host).await;
    let state = HostState::new(host.clone(), Policy::new(), registry(), vec![]).with_accounts(true, "测试宿主机");
    tokio::spawn(serve_link(hl, state));

    let tools = list_tools(&url, &phone, &host.public).await.expect("同账号的手机应能直接连接");
    assert!(tools.iter().any(|t| t == "shell"), "{tools:?}");

    // 另一个账号的手机：server 就拒绝路由
    let _other = phone_login(&url, &sms, &stranger, "+86 139 0000 0001", "+8613900000001").await;
    let err = list_tools(&url, &stranger, &host.public).await.unwrap_err().to_string();
    assert!(err.contains("not paired"), "{err}");
    // 从未登录的设备同样被拒
    let nobody = Identity::generate().unwrap();
    assert!(list_tools(&url, &nobody, &host.public).await.unwrap_err().to_string().contains("not paired"));
}

#[tokio::test]
async fn a_host_that_does_not_trust_accounts_still_refuses_account_members() {
    let (url, sms) = start_server("notrust").await;
    let (phone, host) = (Identity::generate().unwrap(), Arc::new(Identity::generate().unwrap()));
    let mut plink = phone_login(&url, &sms, &phone, "+86 138 0013 8000", "+8613800138000").await;
    let hl = host_join(&url, &mut plink, &host).await;
    // 没有 --trust-accounts：账号归属只是 server 的声明，宿主机自己的白名单为空，必须拒绝
    let state = HostState::new(host.clone(), Policy::new(), registry(), vec![]);
    tokio::spawn(serve_link(hl, state));
    assert!(list_tools(&url, &phone, &host.public).await.is_err());
}

#[tokio::test]
async fn removing_the_host_from_the_account_cuts_access_at_once() {
    let (url, sms) = start_server("revoke").await;
    let (phone, host) = (Identity::generate().unwrap(), Arc::new(Identity::generate().unwrap()));
    let mut plink = phone_login(&url, &sms, &phone, "+86 138 0013 8000", "+8613800138000").await;
    let hl = host_join(&url, &mut plink, &host).await;
    let state = HostState::new(host.clone(), Policy::new(), registry(), vec![]).with_accounts(true, "测试宿主机");
    tokio::spawn(serve_link(hl, state));
    assert!(list_tools(&url, &phone, &host.public).await.is_ok());

    // 同一设备密钥再连会顶掉旧连接，所以用新链路发管理请求（登录状态跟着密钥走，不需要重新登录）
    drop(plink);
    let mut admin = Link::connect(&url, &phone, None).await.unwrap();
    assert!(matches!(ctl_call(&mut admin, &CtlRequest::RemoveDevice { id: host.public.clone() }, T).await.unwrap(), CtlReply::Ok));
    drop(admin);
    assert!(list_tools(&url, &phone, &host.public).await.unwrap_err().to_string().contains("not paired"));
}

#[tokio::test]
async fn a_service_host_requests_its_own_device_code_and_joins_when_claimed() {
    let (url, sms) = start_server("auto").await;
    let (phone, host) = (Identity::generate().unwrap(), Arc::new(Identity::generate().unwrap()));
    let mut plink = phone_login(&url, &sms, &phone, "+86 138 0013 8000", "+8613800138000").await;

    // 宿主机作为服务启动：没有登录过，自己申请设备码，不需要另开 `rd-host login`（同一密钥的第二条连接会顶掉服务）
    let state = HostState::new(host.clone(), Policy::new(), registry(), vec![]).with_accounts(true, "RK3588");
    let link = Link::connect(&url, &host, None).await.unwrap();
    tokio::spawn(serve_link(link, state.clone()));
    let code = tokio::time::timeout(T, async {
        loop {
            if let Some(c) = state.pending_enroll_code() {
                return c;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("宿主机应自动申请设备码");

    let CtlReply::Claimed(view) = ctl_call(&mut plink, &CtlRequest::ClaimHost { code }, T).await.unwrap() else { panic!() };
    assert_eq!(view.name, "RK3588");
    for _ in 0..40 {
        if state.pending_enroll_code().is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(state.pending_enroll_code().is_none(), "认领后设备码应清除");
    drop(plink);
    assert!(list_tools(&url, &phone, &host.public).await.is_ok(), "无需重启宿主机即可连接");
}

/// 等到状态满足条件，超时就把最后的状态打出来。
async fn wait_status(rx: &mut tokio::sync::watch::Receiver<rd_host::status::HostStatus>, what: &str, ok: impl Fn(&rd_host::status::HostStatus) -> bool) -> rd_host::status::HostStatus {
    let r = tokio::time::timeout(T, async {
        loop {
            {
                let s = rx.borrow_and_update();
                if ok(&s) {
                    return s.clone();
                }
            }
            rx.changed().await.unwrap();
        }
    })
    .await;
    r.unwrap_or_else(|_| panic!("等待状态超时：{what}；当前 {:?}", rx.borrow().clone()))
}

#[tokio::test]
async fn the_status_follows_code_join_clients_leaving_and_removal_by_the_owner() {
    use rd_host::status::{AccountState, EventKind, LinkState};
    let (url, sms) = start_server("status").await;
    let (phone, host) = (Identity::generate().unwrap(), Arc::new(Identity::generate().unwrap()));
    let mut plink = phone_login(&url, &sms, &phone, "+86 138 0013 8000", "+8613800138000").await;

    let state = HostState::new(host.clone(), Policy::new(), registry(), vec![]).with_accounts(true, "RK3588").with_account_poll(Duration::from_millis(300));
    let mut st = state.subscribe();
    assert_eq!(st.borrow().link, LinkState::Connecting, "还没连上");
    let link = Link::connect(&url, &host, None).await.unwrap();
    tokio::spawn(serve_link(link, state.clone()));

    // 连上后：未加入账号，有一个 8 位纯数字设备码和过期时间
    let s = wait_status(&mut st, "设备码", |s| s.code.is_some()).await;
    let code = s.code.clone().unwrap();
    assert_eq!((s.link.clone(), s.account.clone()), (LinkState::Connected, AccountState::NotJoined));
    assert!(code.code.len() == 8 && code.code.bytes().all(|b| b.is_ascii_digit()), "{}", code.code);
    assert!(code.expires_unix > rd_host::status::now_unix(), "应有未来的过期时间");

    // 手机认领：加入账号，设备码清除，事件里有记录
    assert!(matches!(ctl_call(&mut plink, &CtlRequest::ClaimHost { code: code.code.clone() }, T).await.unwrap(), CtlReply::Claimed(_)));
    let s = wait_status(&mut st, "加入账号", |s| matches!(s.account, AccountState::Joined { .. })).await;
    assert!(matches!(&s.account, AccountState::Joined { contact } if contact.contains("****")));
    assert!(s.code.is_none());
    assert!(s.events.iter().any(|e| matches!(e.kind, EventKind::Joined(_))));

    // 同账号手机连上：客户端列表里能看到它的指纹，断开后消失
    drop(plink);
    assert!(list_tools(&url, &phone, &host.public).await.is_ok());
    let s = wait_status(&mut st, "客户端连接事件", |s| s.events.iter().any(|e| matches!(e.kind, EventKind::DeviceDisconnected { .. }))).await;
    assert!(s.devices.is_empty());
    assert!(s.events.iter().any(|e| matches!(&e.kind, EventKind::DeviceConnected { fingerprint } if fingerprint.split('-').count() == 6)));

    // 宿主机主动退出账号：回到未加入，并立刻有新的设备码；原来的手机不能再连
    state.leave_account();
    let s = wait_status(&mut st, "退出账号后的新设备码", |s| s.account == AccountState::NotJoined && s.code.as_ref().is_some_and(|c| c.code != code.code)).await;
    assert!(s.events.iter().any(|e| e.kind == EventKind::Left));
    assert!(list_tools(&url, &phone, &host.public).await.is_err());

    // 重新加入后，由账号所有者在手机上移除这台宿主机：宿主机靠定时确认发现，并换上新设备码
    // （同一号码有发码冷却，所以用另一个账号和另一部手机）
    let phone2 = Identity::generate().unwrap();
    let mut plink = phone_login(&url, &sms, &phone2, "+86 138 0013 8001", "+8613800138001").await;
    let c2 = state.status().code.unwrap().code;
    assert!(matches!(ctl_call(&mut plink, &CtlRequest::ClaimHost { code: c2.clone() }, T).await.unwrap(), CtlReply::Claimed(_)));
    wait_status(&mut st, "再次加入", |s| matches!(s.account, AccountState::Joined { .. })).await;
    assert_eq!(ctl_call(&mut plink, &CtlRequest::RemoveDevice { id: host.public.clone() }, T).await.unwrap(), CtlReply::Ok);
    let s = wait_status(&mut st, "被移除后的新设备码", |s| s.account == AccountState::NotJoined && s.code.as_ref().is_some_and(|c| c.code != c2)).await;
    assert!(s.code.is_some());
}
