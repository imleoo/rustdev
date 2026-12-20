//! 运营后台：认证与加固、统计、查询、停用与删除、设置的持久化、审计、指标、用户自助注销。

mod common;

use common::*;
use rd_core::{
    account::{CtlError, CtlReply, CtlRequest},
    wire::FrameType,
};
use serde_json::json;
use std::time::Duration;

const EMAIL: &str = "a@example.com";
const EMAIL_C: &str = "a@example.com";

async fn call(
    env: &Env,
    method: &str,
    path: &str,
    body: Option<serde_json::Value>,
) -> (u16, serde_json::Value) {
    let (st, b) = http(
        method,
        format!("{}{path}", env.admin),
        Some(ADMIN_TOKEN),
        body.map(|v| v.to_string()),
    )
    .await;
    (
        st,
        serde_json::from_str(&b).unwrap_or(serde_json::Value::Null),
    )
}

#[tokio::test]
async fn the_admin_interface_requires_the_token_and_a_loopback_host() {
    let env = start("adm-auth", open_cfg()).await;
    // 每个请求用不同的来源 IP（经代理时由 X-Real-IP 给出），避免触发下面专门测试的失败限流
    let mut n = 0;
    for path in [
        "/api/overview",
        "/api/users",
        "/api/audit",
        "/api/settings",
        "/metrics",
    ] {
        n += 1;
        let ip = format!("198.51.100.{n}");
        let (st, _) = http_h(
            "GET",
            format!("{}{path}", env.admin),
            None,
            None,
            &[("X-Real-IP", &ip)],
        )
        .await;
        assert_eq!(st, 401, "{path} 无令牌");
        n += 1;
        let ip = format!("198.51.100.{n}");
        let (st, _) = http_h(
            "GET",
            format!("{}{path}", env.admin),
            Some("wrong-token-wrong-token-wrong"),
            None,
            &[("X-Real-IP", &ip)],
        )
        .await;
        assert_eq!(st, 401, "{path} 错误令牌");
    }
    let (st, _) = http(
        "GET",
        format!("{}/api/overview", env.admin),
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, 200);

    // 页面本身不含数据，可以无令牌访问；但必须带严格的 CSP，防止被嵌入或注入脚本
    let (st, html) = http("GET", format!("{}/", env.admin), None, None).await;
    assert_eq!(st, 200);
    assert!(html.contains("RustDev"));
    assert!(!html.contains("innerHTML"));
    let (_, js) = http("GET", format!("{}/app.js", env.admin), None, None).await;
    assert!(
        !js.contains("innerHTML") && !js.contains("eval("),
        "前端不得用 innerHTML 或 eval，用户输入的设备名会进入页面"
    );

    // 非环回 Host（DNS 重绑定）：即使令牌正确也拒绝
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let addr = env.admin.trim_start_matches("http://").to_string();
    let mut sock = tokio::net::TcpStream::connect(&addr).await.unwrap();
    sock.write_all(format!("GET /api/overview HTTP/1.1\r\nHost: evil.example.com\r\nAuthorization: Bearer {ADMIN_TOKEN}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut resp = String::new();
    sock.read_to_string(&mut resp).await.unwrap();
    assert!(resp.starts_with("HTTP/1.1 403"), "{resp}");
}

#[tokio::test]
async fn the_admin_interface_refuses_to_listen_on_a_public_address() {
    use rd_core::noise::Identity;
    use rd_server::{serve, AdminOpts, ServerOpts};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bad = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
    let port = bad.local_addr().unwrap().port();
    let mut opts = ServerOpts::new(Identity::generate().unwrap());
    opts.admin = Some(AdminOpts::new(bad, ADMIN_TOKEN.into()));
    tokio::spawn(serve(listener, opts));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err(),
        "监听 0.0.0.0 必须被拒绝"
    );
}

#[tokio::test]
async fn overview_users_search_and_detail_reflect_reality() {
    let env = start("adm-view", open_cfg()).await;
    let (mut a, aid) = connect(&env).await;
    let (mut b, _) = connect(&env).await;
    let CtlReply::LoggedIn { .. } = login(&env, &mut a, EMAIL, EMAIL_C).await else {
        panic!()
    };
    login(&env, &mut b, "Leo@Example.com", "leo@example.com").await;
    // 一台宿主机
    let (mut host, _) = connect(&env).await;
    let CtlReply::HostCode { code, .. } = ctl(
        &mut host,
        CtlRequest::HostEnroll {
            name: "RK3588".into(),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(matches!(
        ctl(&mut a, CtlRequest::ClaimHost { code }).await,
        CtlReply::Claimed(_)
    ));

    let o = admin_get(&env, "/api/overview").await;
    assert_eq!(
        (
            o["users"].as_u64(),
            o["devices"].as_u64(),
            o["hosts"].as_u64(),
            o["phones"].as_u64()
        ),
        (Some(2), Some(3), Some(1), Some(2))
    );
    assert_eq!(o["online_devices"], 3);
    assert_eq!(
        (o["sms_sent_24h"].as_u64(), o["email_sent_24h"].as_u64()),
        (Some(0), Some(2))
    );
    assert_eq!(o["registration"], "open");

    // 精确查完整邮箱（任意写法/大小写）、编号、掩码片段
    for q in [
        "a@example.com",
        "a%40example.com",
        "LEO%40example.com",
        "a***@example.com",
        "l***",
    ] {
        let u = admin_get(&env, &format!("/api/users?q={q}")).await;
        assert_eq!(u["total"], 1, "{q}: {u}");
    }
    let all = admin_get(&env, "/api/users").await;
    assert_eq!(all["total"], 2);
    assert!(
        !all.to_string().contains("a@example.com") && !all.to_string().contains("leo@example.com"),
        "接口不返回明文邮箱"
    );
    let id = all["users"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["contact"] == "a***@example.com")
        .unwrap()["id"]
        .as_u64()
        .unwrap();
    assert_eq!(
        admin_get(&env, &format!("/api/users?q={id}")).await["total"],
        1
    );

    let d = admin_get(&env, &format!("/api/users/{id}")).await;
    assert_eq!(d["devices"], 2);
    let list = d["device_list"].as_array().unwrap();
    assert!(list
        .iter()
        .any(|v| v["kind"] == "host" && v["name"] == "RK3588" && v["online"] == true));
    assert!(list.iter().any(|v| v["id"] == hex::encode(&aid.public)
        && v["fingerprint"] == rd_core::account::fingerprint(&aid.public)));
    assert_eq!(call(&env, "GET", "/api/users/99999", None).await.0, 404);
}

#[tokio::test]
async fn suspending_an_account_cuts_it_off_and_unsuspending_restores_it() {
    let env = start("adm-suspend", open_cfg()).await;
    let (mut a, _) = connect(&env).await;
    let (mut b, bid) = connect(&env).await;
    login(&env, &mut a, EMAIL, EMAIL_C).await;
    login(&env, &mut b, EMAIL, EMAIL_C).await;
    let opened = route(&mut a, &bid.public).await.unwrap();
    let id = admin_get(&env, "/api/users").await["users"][0]["id"]
        .as_u64()
        .unwrap();

    let (st, _) = call(
        &env,
        "POST",
        &format!("/api/users/{id}/suspend"),
        Some(json!({"reason": "abuse report #12"})),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(
        expect_frame(&mut b, FrameType::Close).await.conn_id,
        opened.conn_id,
        "已建立的连接被立即切断"
    );
    assert_eq!(route(&mut a, &bid.public).await.unwrap_err(), "not allowed");
    assert_eq!(
        code_of(&ctl(&mut a, CtlRequest::ListDevices).await),
        CtlError::Suspended
    );
    assert_eq!(
        code_of(&ctl(&mut a, CtlRequest::Whoami).await),
        CtlError::Suspended
    );
    // 换设备重新登录也不行
    let (mut c, _) = connect(&env).await;
    assert_eq!(
        code_of(&login(&env, &mut c, EMAIL, EMAIL_C).await),
        CtlError::Suspended
    );
    let u = admin_get(&env, &format!("/api/users/{id}")).await;
    assert_eq!(u["suspended"], "abuse report #12");
    assert_eq!(admin_get(&env, "/api/overview").await["suspended_users"], 1);

    assert_eq!(
        call(&env, "POST", &format!("/api/users/{id}/unsuspend"), None)
            .await
            .0,
        200
    );
    assert!(
        route(&mut a, &bid.public).await.is_ok(),
        "恢复后立即可用，无需重新登录"
    );
    assert!(matches!(
        login(&env, &mut c, EMAIL, EMAIL_C).await,
        CtlReply::LoggedIn { .. }
    ));
    assert_eq!(
        call(&env, "POST", "/api/users/99999/suspend", None).await.0,
        404
    );
}

#[tokio::test]
async fn deleting_an_account_requires_confirmation_and_erases_everything() {
    let env = start("adm-delete", open_cfg()).await;
    let (mut a, _) = connect(&env).await;
    let (mut b, bid) = connect(&env).await;
    login(&env, &mut a, EMAIL, EMAIL_C).await;
    login(&env, &mut b, EMAIL, EMAIL_C).await;
    let opened = route(&mut a, &bid.public).await.unwrap();
    let id = admin_get(&env, "/api/users").await["users"][0]["id"]
        .as_u64()
        .unwrap();

    assert_eq!(
        call(&env, "DELETE", &format!("/api/users/{id}"), None)
            .await
            .0,
        400,
        "缺少确认"
    );
    assert_eq!(
        call(
            &env,
            "DELETE",
            &format!("/api/users/{id}?confirm={}", id + 1),
            None
        )
        .await
        .0,
        400,
        "确认值不符"
    );
    assert_eq!(
        admin_get(&env, "/api/users").await["total"],
        1,
        "未确认时什么都没发生"
    );

    assert_eq!(
        call(
            &env,
            "DELETE",
            &format!("/api/users/{id}?confirm={id}"),
            None
        )
        .await
        .0,
        200
    );
    assert_eq!(
        expect_frame(&mut b, FrameType::Close).await.conn_id,
        opened.conn_id
    );
    assert_eq!(admin_get(&env, "/api/users").await["total"], 0);
    let o = admin_get(&env, "/api/overview").await;
    assert_eq!(
        (o["users"].as_u64(), o["devices"].as_u64()),
        (Some(0), Some(0))
    );
    assert_eq!(
        code_of(&ctl(&mut a, CtlRequest::Whoami).await),
        CtlError::NotLoggedIn
    );
    // 同一个手机号之后是全新的账号
    let CtlReply::LoggedIn { new_account, .. } = login(&env, &mut a, EMAIL, EMAIL_C).await else {
        panic!()
    };
    assert!(new_account);
    assert_eq!(
        call(
            &env,
            "DELETE",
            &format!("/api/users/{id}?confirm={id}"),
            None
        )
        .await
        .0,
        404,
        "重复删除"
    );
}

#[tokio::test]
async fn an_operator_can_remove_a_single_device() {
    let env = start("adm-device", open_cfg()).await;
    let (mut a, _) = connect(&env).await;
    let (mut b, bid) = connect(&env).await;
    login(&env, &mut a, EMAIL, EMAIL_C).await;
    login(&env, &mut b, EMAIL, EMAIL_C).await;
    assert_eq!(
        call(
            &env,
            "DELETE",
            &format!("/api/devices/{}", hex::encode(&bid.public)),
            None
        )
        .await
        .0,
        200
    );
    assert_eq!(
        code_of(&ctl(&mut b, CtlRequest::Whoami).await),
        CtlError::NotLoggedIn
    );
    assert!(matches!(
        ctl(&mut a, CtlRequest::Whoami).await,
        CtlReply::Account(_)
    ));
    assert_eq!(call(&env, "DELETE", "/api/devices/zz", None).await.0, 400);
    assert_eq!(
        call(
            &env,
            "DELETE",
            &format!("/api/devices/{}", hex::encode(&bid.public)),
            None
        )
        .await
        .0,
        404
    );
}

#[tokio::test]
async fn a_user_can_delete_their_own_account() {
    let env = start("adm-selfdelete", open_cfg()).await;
    let (mut a, _) = connect(&env).await;
    let (mut b, _) = connect(&env).await;
    login(&env, &mut a, EMAIL, EMAIL_C).await;
    login(&env, &mut b, EMAIL, EMAIL_C).await;
    let (mut other, _) = connect(&env).await;
    login(&env, &mut other, "b@example.com", "b@example.com").await;

    assert!(matches!(
        ctl(&mut a, CtlRequest::DeleteAccount).await,
        CtlReply::Ok
    ));
    assert_eq!(
        code_of(&ctl(&mut a, CtlRequest::Whoami).await),
        CtlError::NotLoggedIn
    );
    assert_eq!(
        code_of(&ctl(&mut b, CtlRequest::Whoami).await),
        CtlError::NotLoggedIn,
        "同账号的其他设备也一并登出"
    );
    assert!(
        matches!(
            ctl(&mut other, CtlRequest::Whoami).await,
            CtlReply::Account(_)
        ),
        "别的账号不受影响"
    );
    assert_eq!(admin_get(&env, "/api/users").await["total"], 1);
    assert_eq!(
        code_of(&ctl(&mut a, CtlRequest::DeleteAccount).await),
        CtlError::NotLoggedIn
    );
}

#[tokio::test]
async fn settings_are_validated_applied_immediately_and_survive_restart() {
    let env = start("adm-settings", open_cfg()).await;
    let (mut l, _) = connect(&env).await;

    let s = admin_get(&env, "/api/settings").await;
    assert_eq!(s["registration"], "open");
    for bad in [
        json!({"registration":"wide-open","allowlist":[],"sms_daily_cap":1,"email_daily_cap":1,"per_ip_per_hour":1,"country_codes":["86"]}),
        json!({"registration":"open","allowlist":[],"sms_daily_cap":1,"email_daily_cap":1,"per_ip_per_hour":1,"country_codes":[]}),
        json!({"registration":"open","allowlist":[],"sms_daily_cap":1,"email_daily_cap":1,"per_ip_per_hour":1,"country_codes":["abc"]}),
        json!({"registration":"allowlist","allowlist":["not-a-number"],"sms_daily_cap":1,"email_daily_cap":1,"per_ip_per_hour":1,"country_codes":["86"]}),
        json!({"registration":"open","allowlist":[],"sms_daily_cap":99999999,"email_daily_cap":1,"per_ip_per_hour":1,"country_codes":["86"]}),
    ] {
        assert_eq!(
            call(&env, "PUT", "/api/settings", Some(bad.clone()))
                .await
                .0,
            400,
            "{bad}"
        );
    }
    assert_eq!(
        admin_get(&env, "/api/settings").await["registration"],
        "open",
        "非法设置不生效"
    );

    // 改成仅名单：名单里的号码照常发送（写法会被规范化），名单外的静默不发
    let good = json!({"registration":"allowlist","allowlist":["a@example.com","Boss@Example.com"],"sms_daily_cap":5,"email_daily_cap":7,"per_ip_per_hour":9,"country_codes":["86"]});
    let (st, saved) = call(&env, "PUT", "/api/settings", Some(good)).await;
    assert_eq!(st, 200);
    assert_eq!(
        saved["allowlist"],
        json!(["a@example.com", "boss@example.com"])
    );
    assert!(matches!(
        ctl(
            &mut l,
            CtlRequest::SendCode {
                target: EMAIL.into()
            }
        )
        .await,
        CtlReply::CodeSent { .. }
    ));
    assert!(matches!(
        ctl(
            &mut l,
            CtlRequest::SendCode {
                target: "i@example.com".into()
            }
        )
        .await,
        CtlReply::CodeSent { .. }
    ));
    // 名单内邮箱发一条；名单外的邮箱静默应答（不泄露名单）；手机号 target 一律被拒
    assert_eq!(env.email.count(), 1, "名单外的邮箱没有发出邮件");
    assert_eq!(env.sms.count(), 0, "手机登录已关闭，不发短信");
    assert!(
        matches!(
            ctl(
                &mut l,
                CtlRequest::SendCode {
                    target: "out@example.com".into()
                }
            )
            .await,
            CtlReply::CodeSent { .. }
        ),
        "名单策略下静默应答，不泄露名单"
    );
    assert_eq!(
        code_of(
            &ctl(
                &mut l,
                CtlRequest::SendCode {
                    target: "+1 503 555 0142".into()
                }
            )
            .await
        ),
        CtlError::MethodUnavailable,
        "手机号登录已关闭"
    );

    // 重启后保留，并且优先于启动时给的默认值（这里启动默认是 open）
    drop(l);
    env.task.abort();
    let _ = env.task.await;
    let env2 = start_in(
        env.dir.clone(),
        open_cfg(),
        env.clock.clone(),
        env.sms.clone(),
        env.email.clone(),
    )
    .await;
    let s = admin_get(&env2, "/api/settings").await;
    assert_eq!(
        (
            s["registration"].clone(),
            s["sms_daily_cap"].clone(),
            s["allowlist"].as_array().unwrap().len()
        ),
        (json!("allowlist"), json!(5), 2)
    );
    let o = admin_get(&env2, "/api/overview").await;
    assert_eq!(
        (o["sms_daily_cap"].clone(), o["email_daily_cap"].clone()),
        (json!(5), json!(7))
    );
}

#[tokio::test]
async fn the_audit_log_records_events_without_leaking_contacts() {
    let env = start("adm-audit", open_cfg()).await;
    let (mut a, _) = connect(&env).await;
    ctl(
        &mut a,
        CtlRequest::SendCode {
            target: EMAIL.into(),
        },
    )
    .await;
    // 错一次，再对一次
    let code = env.email.last(EMAIL_C);
    let wrong = if code == "000000" { "111111" } else { "000000" };
    ctl(&mut a, verify(EMAIL, wrong)).await;
    ctl(&mut a, verify(EMAIL, &code)).await;
    let id = admin_get(&env, "/api/users").await["users"][0]["id"]
        .as_u64()
        .unwrap();
    call(
        &env,
        "POST",
        &format!("/api/users/{id}/suspend"),
        Some(json!({"reason":"test"})),
    )
    .await;

    // 审计在后台写入，轮询等待
    let mut kinds = vec![];
    for _ in 0..50 {
        let a = admin_get(&env, "/api/audit?limit=100").await;
        kinds = a["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["kind"].as_str().unwrap().to_string())
            .collect();
        if kinds.contains(&"admin_suspend".to_string())
            && kinds.contains(&"account_created".to_string())
            && kinds.contains(&"login_failed".to_string())
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    for k in [
        "send_code",
        "login_failed",
        "account_created",
        "admin_suspend",
    ] {
        assert!(kinds.contains(&k.to_string()), "缺少事件 {k}：{kinds:?}");
    }
    let a = admin_get(&env, "/api/audit?limit=100").await;
    let text = a.to_string();
    assert!(
        !text.contains("a@example.com") && !text.contains(&code),
        "审计里不能有明文号码或验证码"
    );
    assert!(text.contains("a***@example.com"));
    let ts: Vec<u64> = a["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["ts"].as_u64().unwrap())
        .collect();
    assert!(ts.windows(2).all(|w| w[0] >= w[1]), "新的在前");
}

#[tokio::test]
async fn old_audit_events_are_pruned_by_maintenance() {
    use rd_server::accounts::Accounts;
    use std::sync::{atomic::AtomicU64, Arc};
    let mut cfg = open_cfg();
    cfg.audit_retention_secs = 3600;
    let clock = Arc::new(Manual(AtomicU64::new(1_000_000)));
    let email = Arc::new(Fake::default());
    let acc = Accounts::open(&tmp("adm-prune"), cfg, None, Some(email), clock.clone()).unwrap();
    let online = |_: &[u8]| false;
    let ip = "127.0.0.1".parse().unwrap();
    acc.handle(
        &[1; 32],
        ip,
        1,
        CtlRequest::SendCode {
            target: EMAIL.into(),
        },
        &online,
    )
    .await;
    for _ in 0..30 {
        if !acc.audit_recent(10).await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(acc.audit_recent(10).await.len(), 1);
    acc.maintenance().await;
    assert_eq!(acc.audit_recent(10).await.len(), 1, "保留期内不删");
    clock.0.fetch_add(3601, std::sync::atomic::Ordering::SeqCst);
    acc.maintenance().await;
    assert!(
        acc.audit_recent(10).await.is_empty(),
        "超过保留期的事件被清理"
    );
}

#[tokio::test]
async fn metrics_are_exposed_in_prometheus_format() {
    let env = start("adm-metrics", open_cfg()).await;
    let (mut a, _) = connect(&env).await;
    let (mut b, bid) = connect(&env).await;
    login(&env, &mut a, EMAIL, EMAIL_C).await;
    login(&env, &mut b, EMAIL, EMAIL_C).await;
    route(&mut a, &bid.public).await.unwrap();
    let (st, m) = http(
        "GET",
        format!("{}/metrics", env.admin),
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, 200);
    for needle in [
        "# TYPE rustdev_users gauge",
        "rustdev_users 1",
        "rustdev_registered_devices{kind=\"phone\"} 2",
        "rustdev_routes_total{result=\"ok\"} 1",
        "rustdev_codes_sent_24h{channel=\"email\"} 2",
        "rustdev_online_devices_now 2",
        "rustdev_active_routes 1",
    ] {
        assert!(m.contains(needle), "缺少 {needle}\n{m}");
    }
    assert!(
        !m.contains("a@example.com") && !m.contains("EMAIL"),
        "指标里没有任何个人信息"
    );
}

#[tokio::test]
async fn registration_can_be_closed_at_runtime_without_affecting_existing_users() {
    let env = start("adm-closed", open_cfg()).await;
    let (mut a, _) = connect(&env).await;
    login(&env, &mut a, EMAIL, EMAIL_C).await;
    let s = admin_get(&env, "/api/settings").await;
    let mut closed = s.clone();
    closed["registration"] = json!("closed");
    assert_eq!(
        call(&env, "PUT", "/api/settings", Some(closed)).await.0,
        200
    );
    let before = env.sms.count();
    assert!(matches!(
        ctl(
            &mut a,
            CtlRequest::SendCode {
                target: "g@example.com".into()
            }
        )
        .await,
        CtlReply::CodeSent { .. }
    ));
    assert_eq!(env.sms.count(), before, "关闭注册后新号码收不到码");
    let (mut again, _) = connect(&env).await;
    assert!(
        matches!(
            login(&env, &mut again, EMAIL, EMAIL_C).await,
            CtlReply::LoggedIn {
                new_account: false,
                ..
            }
        ),
        "老用户照常登录"
    );
}

#[tokio::test]
async fn a_channel_that_is_not_configured_says_so_instead_of_pretending() {
    use rd_server::accounts::Accounts;
    use std::sync::{atomic::AtomicU64, Arc};
    let clock = Arc::new(Manual(AtomicU64::new(1_000_000)));
    // 手机号登录已关闭：明确提示该方式未开放，邮箱照常
    let acc = Accounts::open(
        &tmp("adm-nosms"),
        open_cfg(),
        None,
        Some(Arc::new(Fake::default())),
        clock,
    )
    .unwrap();
    let online = |_: &[u8]| false;
    let ip = "127.0.0.1".parse().unwrap();
    let r = acc
        .handle(
            &[1; 32],
            ip,
            1,
            CtlRequest::SendCode {
                target: "+86 138 0013 8000".into(),
            },
            &online,
        )
        .await;
    assert_eq!(code_of(&r.reply), CtlError::MethodUnavailable);
    let r = acc
        .handle(
            &[1; 32],
            ip,
            2,
            CtlRequest::SendCode {
                target: "a@example.com".into(),
            },
            &online,
        )
        .await;
    assert!(matches!(r.reply, CtlReply::CodeSent { .. }));
}

#[tokio::test]
async fn a_backup_restores_into_a_working_service() {
    let env = start("adm-backup", open_cfg()).await;
    let (mut a, aid) = connect(&env).await;
    login(&env, &mut a, EMAIL, EMAIL_C).await;
    login(
        &env,
        &mut connect(&env).await.0,
        "leo@example.com",
        "leo@example.com",
    )
    .await;

    let (st, body) = http(
        "POST",
        format!("{}/api/backup", env.admin),
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(st, 200, "{body}");
    let path = std::path::PathBuf::from(
        serde_json::from_str::<serde_json::Value>(&body).unwrap()["path"]
            .as_str()
            .unwrap(),
    );
    #[cfg(unix)]
    for f in ["accounts.redb", "pepper"] {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(path.join(f))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600,
            "{f}"
        );
    }
    // 备份之后新增的账号不在备份里
    login(
        &env,
        &mut connect(&env).await.0,
        "late@example.com",
        "late@example.com",
    )
    .await;

    // 在全新的目录里用备份启动一个新实例：账号、设备、同一号码映射都在
    let restored = tmp("adm-restored");
    std::fs::create_dir_all(&restored).unwrap();
    for f in ["accounts.redb", "pepper"] {
        std::fs::copy(path.join(f), restored.join(f)).unwrap();
    }
    let env2 = start_in(
        restored,
        open_cfg(),
        env.clock.clone(),
        env.sms.clone(),
        env.email.clone(),
    )
    .await;
    let o = admin_get(&env2, "/api/overview").await;
    assert_eq!(
        (o["users"].as_u64(), o["devices"].as_u64()),
        (Some(2), Some(2)),
        "备份时刻的状态（备份后新增的账号不在内）"
    );
    let mut again = tokio::time::timeout(T, rd_core::link::Link::connect(&env2.url, &aid, None))
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(ctl(&mut again, CtlRequest::Whoami).await, CtlReply::Account(a) if a.contact == "a***@example.com"),
        "设备密钥在恢复后的服务里仍是登录状态"
    );
    // 同一个手机号仍映射到同一个账号（pepper 随备份带上了）
    let (mut b, _) = connect(&env2).await;
    env2.advance(61);
    assert!(matches!(
        login(&env2, &mut b, EMAIL, EMAIL_C).await,
        CtlReply::LoggedIn {
            new_account: false,
            ..
        }
    ));
}

#[tokio::test]
async fn maintenance_backs_up_daily_and_keeps_a_week() {
    use rd_server::accounts::{Accounts, BACKUPS_KEPT};
    use std::sync::{atomic::AtomicU64, Arc};
    let dir = tmp("adm-autobackup");
    let clock = Arc::new(Manual(AtomicU64::new(10_000_000)));
    let acc = Accounts::open(&dir, open_cfg(), None, None, clock.clone()).unwrap();
    let count = || {
        std::fs::read_dir(dir.join("backups"))
            .map(|d| d.count())
            .unwrap_or(0)
    };
    acc.maintenance().await;
    assert_eq!(count(), 1, "首次维护就备份");
    acc.maintenance().await;
    assert_eq!(count(), 1, "一天内不重复备份");
    for _ in 0..(BACKUPS_KEPT + 3) {
        clock
            .0
            .fetch_add(86_400, std::sync::atomic::Ordering::SeqCst);
        acc.maintenance().await;
    }
    assert_eq!(count(), BACKUPS_KEPT, "只保留最新的几份");
}

/// 发一个只带 Host 与令牌的原始请求，返回响应的状态行。
async fn raw_status(env: &Env, host: &str, token: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let addr = env.admin.trim_start_matches("http://").to_string();
    let mut sock = tokio::net::TcpStream::connect(&addr).await.unwrap();
    sock.write_all(format!("GET /api/overview HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut resp = String::new();
    sock.read_to_string(&mut resp).await.unwrap();
    resp.lines().next().unwrap_or("").to_string()
}

#[tokio::test]
async fn the_proxy_domain_is_accepted_only_when_it_is_configured() {
    use std::sync::{atomic::AtomicU64, Arc};
    let dir = tmp("adm-host");
    let env = start_in_with(
        dir,
        open_cfg(),
        Arc::new(Manual(AtomicU64::new(1_000_000))),
        Default::default(),
        Default::default(),
        vec!["Ops.Example.com".into()],
    )
    .await;
    assert!(
        raw_status(&env, "ops.example.com", ADMIN_TOKEN)
            .await
            .contains(" 200"),
        "配置过的域名应放行"
    );
    assert!(
        raw_status(&env, "OPS.EXAMPLE.COM:443", ADMIN_TOKEN)
            .await
            .contains(" 200"),
        "大小写与端口不影响"
    );
    assert!(
        raw_status(&env, "127.0.0.1", ADMIN_TOKEN)
            .await
            .contains(" 200"),
        "环回名（SSH 隧道）仍然可用"
    );
    for bad in [
        "evil.example.com",
        "ops.example.com.evil.net",
        "xops.example.com",
        "",
    ] {
        assert!(
            raw_status(&env, bad, ADMIN_TOKEN).await.contains(" 403"),
            "{bad:?} 必须被拒绝"
        );
    }
    // 放行域名不等于免认证
    assert!(
        raw_status(&env, "ops.example.com", "wrong-token-wrong-token-wrong")
            .await
            .contains(" 401")
    );
    // 没配置时，同一个域名要被拒绝
    let plain = start("adm-host2", open_cfg()).await;
    assert!(raw_status(&plain, "ops.example.com", ADMIN_TOKEN)
        .await
        .contains(" 403"));
}

#[tokio::test]
async fn repeated_bad_tokens_lock_out_that_source_only() {
    let env = start("adm-lock", open_cfg()).await;
    let url = format!("{}/api/overview", env.admin);
    let bad = "wrong-token-wrong-token-wrong";
    let attacker = [("X-Real-IP", "203.0.113.50")];
    for i in 1..=8 {
        let (st, _) = http_h("GET", url.clone(), Some(bad), None, &attacker).await;
        assert_eq!(st, 401, "第 {i} 次失败");
    }
    // 锁定后连正确的令牌也不受理，而且不是 401：不给攻击者“令牌是否正确”的信息
    let (st, _) = http_h("GET", url.clone(), Some(ADMIN_TOKEN), None, &attacker).await;
    assert_eq!(st, 429, "被锁定的来源");
    let (st, _) = http_h("GET", url.clone(), Some(bad), None, &attacker).await;
    assert_eq!(st, 429);
    // 别的来源不受影响，包括经 SSH 隧道直连（没有 X-Real-IP）的运营者
    let (st, _) = http_h(
        "GET",
        url.clone(),
        Some(ADMIN_TOKEN),
        None,
        &[("X-Real-IP", "203.0.113.51")],
    )
    .await;
    assert_eq!(st, 200, "另一个来源");
    let (st, _) = http("GET", url.clone(), Some(ADMIN_TOKEN), None).await;
    assert_eq!(st, 200, "隧道直连");
    // 来源写在请求头里，伪造别人的地址只会让那个地址被锁，攻击者自己的真实连接仍然是同一个环回地址的代理：
    // 这里代理（nginx）负责覆盖该头，所以后台只信任来自环回的 X-Real-IP
    let (st, _) = http_h(
        "GET",
        url.clone(),
        Some(ADMIN_TOKEN),
        None,
        &[("X-Real-IP", "not-an-ip")],
    )
    .await;
    assert_eq!(
        st, 200,
        "无法解析的头回落到连接地址（环回），不会 panic 也不会误锁"
    );
}

#[tokio::test]
async fn the_page_uses_relative_urls_so_it_works_under_a_proxy_path_prefix() {
    let env = start("adm-rel", open_cfg()).await;
    let (_, html) = http("GET", format!("{}/", env.admin), None, None).await;
    assert!(
        html.contains(r#"src="app.js""#) && !html.contains(r#"src="/"#),
        "脚本地址必须是相对的"
    );
    let (_, js) = http("GET", format!("{}/app.js", env.admin), None, None).await;
    assert!(js.contains("fetch('api' + path"), "接口地址必须是相对的");
    assert!(!js.contains("fetch('/"), "不得再有绝对路径的 fetch");
}
