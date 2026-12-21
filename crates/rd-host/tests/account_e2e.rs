//! 账号模式下的宿主机：加入账号、同账号手机无需配对即可连接、别的账号被拒绝、宿主机自己也不信任 server 没担保的设备。
//! 用到 server 库，它只在 Unix 上能编译，所以本文件只在 Unix 上编译与运行。
#![cfg(unix)]

mod common;

use common::*;
use rd_core::{
    account::{ctl_call, CtlReply, CtlRequest},
    client::connect_host,
    link::Link,
    noise::Identity,
    proto::{ClientMsg, HostMsg},
};
use rd_host::{config::ToolRegistry, enroll, serve_link, HostState};
use rd_server::Limits;
use std::{sync::Arc, time::Duration};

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
    assert!(matches!(
        ctl_call(phone, &CtlRequest::ClaimHost { code }, T)
            .await
            .unwrap(),
        CtlReply::Claimed(_)
    ));
    let (hl, acct) = tokio::time::timeout(T, task).await.unwrap().unwrap();
    assert!(acct.contact.contains("***@"));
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
async fn same_account_phone_reaches_the_host_without_any_pairing_step() {
    let (url, sms) = start_server("ok").await;
    let (phone, host, stranger) = (
        Identity::generate().unwrap(),
        Arc::new(Identity::generate().unwrap()),
        Identity::generate().unwrap(),
    );
    let mut plink = email_login(&url, &sms, &phone, EMAIL).await;
    let hl = host_join(&url, &mut plink, &host).await;
    let state = HostState::new(
        host.clone(),
        registry(),
        rd_host::projects::ProjectRegistry::new(),
    )
    .with_device_name("测试宿主机")
    .with_auto_confirm(true);
    tokio::spawn(serve_link(hl, state));

    let tools = list_tools(&url, &phone, &host.public)
        .await
        .expect("同账号的手机应能直接连接");
    assert!(tools.iter().any(|t| t == "shell"), "{tools:?}");

    // 另一个账号的手机：server 就拒绝路由
    let _other = email_login(&url, &sms, &stranger, "stranger@example.com").await;
    let err = list_tools(&url, &stranger, &host.public)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("not allowed"), "{err}");
    // 从未登录的设备同样被拒
    let nobody = Identity::generate().unwrap();
    assert!(list_tools(&url, &nobody, &host.public)
        .await
        .unwrap_err()
        .to_string()
        .contains("not allowed"));
}

#[tokio::test]
async fn a_host_refuses_devices_the_server_did_not_vouch_for() {
    use rd_host::status::EventKind;
    // server 处在开发用的开放模式：它会把任何设备路由过来，但不会附带“同一账号”的声明。宿主机自己必须拒绝
    let (url, _sms, _clock) = start_server_with_clock(
        "open",
        Limits {
            require_account: false,
            ..Limits::default()
        },
    )
    .await;
    let (stranger, host) = (
        Identity::generate().unwrap(),
        Arc::new(Identity::generate().unwrap()),
    );
    let state = HostState::new(
        host.clone(),
        registry(),
        rd_host::projects::ProjectRegistry::new(),
    );
    attach_host(&url, &state).await;
    assert!(
        list_tools(&url, &stranger, &host.public).await.is_err(),
        "没有账号担保的设备必须被宿主机拒绝"
    );
    let mut rx = state.subscribe();
    tokio::time::timeout(T, async {
        loop {
            if rx
                .borrow_and_update()
                .events
                .iter()
                .any(|e| matches!(e.kind, EventKind::DeviceRejected { .. }))
            {
                return;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("宿主机应记录一次被拒绝的设备");
}

#[tokio::test]
async fn removing_the_host_from_the_account_cuts_access_at_once() {
    let (url, sms) = start_server("revoke").await;
    let (phone, host) = (
        Identity::generate().unwrap(),
        Arc::new(Identity::generate().unwrap()),
    );
    let mut plink = email_login(&url, &sms, &phone, EMAIL).await;
    let hl = host_join(&url, &mut plink, &host).await;
    let state = HostState::new(
        host.clone(),
        registry(),
        rd_host::projects::ProjectRegistry::new(),
    )
    .with_device_name("测试宿主机")
    .with_auto_confirm(true);
    tokio::spawn(serve_link(hl, state));
    assert!(list_tools(&url, &phone, &host.public).await.is_ok());

    // 同一设备密钥再连会顶掉旧连接，所以用新链路发管理请求（登录状态跟着密钥走，不需要重新登录）
    drop(plink);
    let mut admin = Link::connect(&url, &phone, None).await.unwrap();
    assert!(matches!(
        ctl_call(
            &mut admin,
            &CtlRequest::RemoveDevice {
                id: host.public.clone()
            },
            T
        )
        .await
        .unwrap(),
        CtlReply::Ok
    ));
    drop(admin);
    assert!(list_tools(&url, &phone, &host.public)
        .await
        .unwrap_err()
        .to_string()
        .contains("not allowed"));
}

#[tokio::test]
async fn a_service_host_requests_its_own_device_code_and_joins_when_claimed() {
    let (url, sms) = start_server("auto").await;
    let (phone, host) = (
        Identity::generate().unwrap(),
        Arc::new(Identity::generate().unwrap()),
    );
    let mut plink = email_login(&url, &sms, &phone, EMAIL).await;

    // 宿主机作为服务启动：没有登录过，自己申请设备码，不需要另开 `rd-host login`（同一密钥的第二条连接会顶掉服务）
    let state = HostState::new(
        host.clone(),
        registry(),
        rd_host::projects::ProjectRegistry::new(),
    )
    .with_device_name("RK3588")
    .with_auto_confirm(true);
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

    let CtlReply::Claimed(view) = ctl_call(&mut plink, &CtlRequest::ClaimHost { code }, T)
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(view.name, "RK3588");
    for _ in 0..40 {
        if state.pending_enroll_code().is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(state.pending_enroll_code().is_none(), "认领后设备码应清除");
    drop(plink);
    assert!(
        list_tools(&url, &phone, &host.public).await.is_ok(),
        "无需重启宿主机即可连接"
    );
}

/// 等到状态满足条件，超时就把最后的状态打出来。
async fn wait_status(
    rx: &mut tokio::sync::watch::Receiver<rd_host::status::HostStatus>,
    what: &str,
    ok: impl Fn(&rd_host::status::HostStatus) -> bool,
) -> rd_host::status::HostStatus {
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
    let (phone, host) = (
        Identity::generate().unwrap(),
        Arc::new(Identity::generate().unwrap()),
    );
    let mut plink = email_login(&url, &sms, &phone, EMAIL).await;

    let state = HostState::new(
        host.clone(),
        registry(),
        rd_host::projects::ProjectRegistry::new(),
    )
    .with_device_name("RK3588")
    .with_auto_confirm(true)
    .with_account_poll(Duration::from_millis(300));
    let mut st = state.subscribe();
    assert_eq!(st.borrow().link, LinkState::Connecting, "还没连上");
    let link = Link::connect(&url, &host, None).await.unwrap();
    tokio::spawn(serve_link(link, state.clone()));

    // 连上后：未加入账号，有一个 8 位纯数字设备码和过期时间
    let s = wait_status(&mut st, "设备码", |s| s.code.is_some()).await;
    let code = s.code.clone().unwrap();
    assert_eq!(
        (s.link.clone(), s.account.clone()),
        (LinkState::Connected, AccountState::NotJoined)
    );
    assert!(
        code.code.len() == 8 && code.code.bytes().all(|b| b.is_ascii_digit()),
        "{}",
        code.code
    );
    assert!(
        code.expires_unix > rd_host::status::now_unix(),
        "应有未来的过期时间"
    );

    // 手机认领：加入账号，设备码清除，事件里有记录
    assert!(matches!(
        ctl_call(
            &mut plink,
            &CtlRequest::ClaimHost {
                code: code.code.clone()
            },
            T
        )
        .await
        .unwrap(),
        CtlReply::Claimed(_)
    ));
    let s = wait_status(&mut st, "加入账号", |s| {
        matches!(s.account, AccountState::Joined { .. })
    })
    .await;
    assert!(matches!(&s.account, AccountState::Joined { contact } if contact.contains("***@")));
    assert!(s.code.is_none());
    assert!(s
        .events
        .iter()
        .any(|e| matches!(e.kind, EventKind::Joined(_))));

    // 同账号手机连上：客户端列表里能看到它的指纹，断开后消失
    drop(plink);
    assert!(list_tools(&url, &phone, &host.public).await.is_ok());
    let s = wait_status(&mut st, "客户端连接事件", |s| {
        s.events
            .iter()
            .any(|e| matches!(e.kind, EventKind::DeviceDisconnected { .. }))
    })
    .await;
    assert!(s.devices.is_empty());
    assert!(s.events.iter().any(|e| matches!(&e.kind, EventKind::DeviceConnected { fingerprint } if fingerprint.split('-').count() == 6)));

    // 宿主机主动退出账号：回到未加入，并立刻有新的设备码；原来的手机不能再连
    state.leave_account();
    let s = wait_status(&mut st, "退出账号后的新设备码", |s| {
        s.account == AccountState::NotJoined && s.code.as_ref().is_some_and(|c| c.code != code.code)
    })
    .await;
    assert!(s.events.iter().any(|e| e.kind == EventKind::Left));
    assert!(list_tools(&url, &phone, &host.public).await.is_err());

    // 重新加入后，由账号所有者在手机上移除这台宿主机：宿主机靠定时确认发现，并换上新设备码
    // （同一号码有发码冷却，所以用另一个账号和另一部手机）
    let phone2 = Identity::generate().unwrap();
    let mut plink = email_login(&url, &sms, &phone2, "second@example.com").await;
    let c2 = state.status().code.unwrap().code;
    assert!(matches!(
        ctl_call(&mut plink, &CtlRequest::ClaimHost { code: c2.clone() }, T)
            .await
            .unwrap(),
        CtlReply::Claimed(_)
    ));
    wait_status(&mut st, "再次加入", |s| {
        matches!(s.account, AccountState::Joined { .. })
    })
    .await;
    assert_eq!(
        ctl_call(
            &mut plink,
            &CtlRequest::RemoveDevice {
                id: host.public.clone()
            },
            T
        )
        .await
        .unwrap(),
        CtlReply::Ok
    );
    let s = wait_status(&mut st, "被移除后的新设备码", |s| {
        s.account == AccountState::NotJoined && s.code.as_ref().is_some_and(|c| c.code != c2)
    })
    .await;
    assert!(s.code.is_some());
}

/// 宿主机侧确认再放行（0.2.0 #10）：新设备首次连时，宿主机不立即放行，
/// 等用户在界面上确认；拒绝则关闭连接。变异检查：去掉确认逻辑，本测试失败。
#[tokio::test]
async fn new_device_is_held_until_confirmed_on_the_host() {
    use rd_host::status::{EventKind, PendingConfirm};
    let (url, sms) = start_server("confirm").await;
    let (phone, host) = (
        Identity::generate().unwrap(),
        Arc::new(Identity::generate().unwrap()),
    );
    let mut plink = email_login(&url, &sms, &phone, EMAIL).await;
    let hl = host_join(&url, &mut plink, &host).await;
    // 不开 auto_confirm：新设备首次连要宿主机确认
    let state = HostState::new(
        host.clone(),
        registry(),
        rd_host::projects::ProjectRegistry::new(),
    )
    .with_device_name("测试宿主机");
    let mut st = state.subscribe();
    tokio::spawn(serve_link(hl, state.clone()));

    let phone_fp = rd_core::account::fingerprint(&phone.public);

    // 手机连接：宿主机应产生 pending_confirm（手机指纹）
    let conn = tokio::spawn(async move { list_tools(&url, &phone, &host.public).await });
    let s = wait_status(&mut st, "待确认设备", |s| {
        s.pending_confirm
            .as_ref()
            .is_some_and(|p: &PendingConfirm| p.fingerprint == phone_fp)
    })
    .await;
    assert!(s.pending_confirm.is_some());

    // 用户在宿主机上确认：连接放行
    state.confirm_device(&phone_fp, true);
    let tools = tokio::time::timeout(T, conn)
        .await
        .expect("确认后应能连接")
        .unwrap()
        .expect("同账号的手机确认后应能连接");
    assert!(tools.iter().any(|t| t == "shell"), "{tools:?}");
    assert!(
        st.borrow()
            .events
            .iter()
            .any(|e| matches!(&e.kind, EventKind::DeviceConnected { .. })),
        "确认后应记录设备连接"
    );
}

/// 准备一个不开自动放行的宿主机和一部已登录的手机，返回 (server 地址, 手机, 宿主机公钥, 宿主机状态)。
async fn confirm_fixture(
    tag: &str,
) -> (
    String,
    Arc<Identity>,
    Vec<u8>,
    Arc<HostState>,
    tokio::sync::watch::Receiver<rd_host::status::HostStatus>,
) {
    let (url, sms) = start_server(tag).await;
    let (phone, host) = (
        Identity::generate().unwrap(),
        Arc::new(Identity::generate().unwrap()),
    );
    let mut plink = email_login(&url, &sms, &phone, EMAIL).await;
    let hl = host_join(&url, &mut plink, &host).await;
    let state = HostState::new(
        host.clone(),
        registry(),
        rd_host::projects::ProjectRegistry::new(),
    )
    .with_device_name("测试宿主机");
    let st = state.subscribe();
    tokio::spawn(serve_link(hl, state.clone()));
    (url, Arc::new(phone), host.public.clone(), state, st)
}

/// 手机在等待确认期间断线重连：两条连接共用同一个请求和同一个决定，一次“允许”都放行。
/// 旧实现里第二条连接把第一条的发送端顶掉，先结束的那条还会把第二条的登记删掉，
/// 结果至少有一条永远收不到决定。
#[tokio::test]
async fn reconnecting_while_pending_shares_one_confirmation() {
    let (url, phone, host_pub, state, mut st) = confirm_fixture("confirm-twice").await;
    let phone_fp = rd_core::account::fingerprint(&phone.public);
    let spawn_conn = || {
        let (url, phone, host_pub) = (url.clone(), phone.clone(), host_pub.clone());
        tokio::spawn(async move { list_tools(&url, &phone, &host_pub).await })
    };
    let first = spawn_conn();
    wait_status(&mut st, "第一条连接待确认", |s| {
        s.pending_confirm.is_some()
    })
    .await;
    // 第二条连接进来时，第一条还在等
    let second = spawn_conn();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        st.borrow().pending_confirm.as_ref().map(|p| &p.fingerprint),
        Some(&phone_fp),
        "同一设备只显示一个确认请求"
    );
    state.confirm_device(&phone_fp, true);
    // 同一密钥的新连接会顶掉旧连接（中继只留一条），所以第一条可能已断；要紧的是第二条拿到同一个决定
    let tools = tokio::time::timeout(T, second)
        .await
        .expect("第二条连接没等到决定")
        .unwrap()
        .expect("第二条连接应放行");
    assert!(tools.iter().any(|t| t == "shell"), "{tools:?}");
    let _ = tokio::time::timeout(T, first).await;
    wait_status(&mut st, "确认请求清空", |s| {
        s.pending_confirm.is_none()
    })
    .await;
}

/// 拒绝：连接被关闭，不进入已连接设备；之后同一设备再连还会重新询问，不会被记成“已拒绝”或“已放行”。
#[tokio::test]
async fn rejecting_a_device_closes_it_and_the_next_attempt_asks_again() {
    use rd_host::status::EventKind;
    let (url, phone, host_pub, state, mut st) = confirm_fixture("confirm-reject").await;
    let phone_fp = rd_core::account::fingerprint(&phone.public);
    let (u, p, h) = (url.clone(), phone.clone(), host_pub.clone());
    let first = tokio::spawn(async move { list_tools(&u, &p, &h).await });
    wait_status(&mut st, "待确认", |s| s.pending_confirm.is_some()).await;
    state.confirm_device(&phone_fp, false);
    let r = tokio::time::timeout(T, first).await.unwrap().unwrap();
    assert!(r.is_err(), "被拒绝的设备不应拿到工具列表：{r:?}");
    let s = wait_status(&mut st, "拒绝后清空", |s| s.pending_confirm.is_none()).await;
    assert!(s.devices.is_empty());
    assert!(
        s.events
            .iter()
            .any(|e| matches!(&e.kind, EventKind::DeviceRejected { fingerprint } if *fingerprint == phone_fp)),
        "应记录拒绝事件"
    );
    // 再连一次：重新询问
    let (u, p, h) = (url.clone(), phone.clone(), host_pub.clone());
    let second = tokio::spawn(async move { list_tools(&u, &p, &h).await });
    wait_status(&mut st, "再次待确认", |s| s.pending_confirm.is_some()).await;
    state.confirm_device(&phone_fp, true);
    assert!(tokio::time::timeout(T, second)
        .await
        .unwrap()
        .unwrap()
        .is_ok());
}

/// 确认过的设备写盘：宿主机重启（新的 `HostState`、同一份存档）后同一设备直接放行，不再等人确认。
/// 没有存档的宿主机重启后仍要重新确认，所以同时断言存档文件里确实有这台设备。
#[tokio::test]
async fn a_confirmed_device_is_not_asked_again_after_the_host_restarts() {
    let (url, sms) = start_server("confirm-persist").await;
    let (phone, host) = (
        Identity::generate().unwrap(),
        Arc::new(Identity::generate().unwrap()),
    );
    let mut plink = email_login(&url, &sms, &phone, EMAIL).await;
    let hl = host_join(&url, &mut plink, &host).await;
    let store = std::env::temp_dir().join(format!("rd-confirmed-{}-persist", std::process::id()));
    let _ = std::fs::remove_file(&store);
    let new_state = || {
        HostState::new(
            host.clone(),
            registry(),
            rd_host::projects::ProjectRegistry::new(),
        )
        .with_device_name("测试宿主机")
        .with_confirmed_store(store.clone())
    };

    // 第一次运行：要确认
    let state = new_state();
    let mut st = state.subscribe();
    let first_run = tokio::spawn(serve_link(hl, state.clone()));
    let phone_fp = rd_core::account::fingerprint(&phone.public);
    let (u, h) = (url.clone(), host.public.clone());
    let p = Arc::new(phone);
    let pc = p.clone();
    let conn = tokio::spawn(async move { list_tools(&u, &pc, &h).await });
    wait_status(&mut st, "待确认", |s| s.pending_confirm.is_some()).await;
    state.confirm_device(&phone_fp, true);
    assert!(tokio::time::timeout(T, conn)
        .await
        .unwrap()
        .unwrap()
        .is_ok());
    assert!(
        std::fs::read_to_string(&store)
            .unwrap()
            .lines()
            .any(|l| l == phone_fp),
        "确认过的指纹要写进存档"
    );

    // “重启”：停掉旧链路，用同一份存档起新状态
    first_run.abort();
    let hl2 = Link::connect(&url, &host, None).await.unwrap();
    let state2 = new_state();
    let st2 = state2.subscribe();
    tokio::spawn(serve_link(hl2, state2.clone()));
    let tools = tokio::time::timeout(T, list_tools(&url, &p, &host.public))
        .await
        .expect("重启后不应再等确认")
        .expect("已确认的设备应直接放行");
    assert!(tools.iter().any(|t| t == "shell"), "{tools:?}");
    assert!(st2.borrow().pending_confirm.is_none());
    let _ = std::fs::remove_file(&store);
}
