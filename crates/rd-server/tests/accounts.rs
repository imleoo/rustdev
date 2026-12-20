//! 账号体系：手机号与邮箱登录、验证码规则、限流与熔断、按账号路由、设备管理、宿主机设备码、持久化。
//! 短信与邮件用假的发送器截获验证码；时间用可拨动的时钟，不需要真等。

mod common;

use common::*;
use rd_core::{
    account::{CtlError, CtlReply, CtlRequest, DeviceKind},
    link::Link,
    noise::Identity,
    wire::{Frame, FrameType},
};
use rd_server::accounts::{AccountConfig, Registration};
use rd_server::{serve, ServerOpts};
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::net::TcpListener;

const PHONE: &str = "+86 138 0013 8000";
const PHONE_C: &str = "+8613800138000";

#[tokio::test]
async fn phone_login_registers_the_account_and_the_device() {
    let env = start("phone", open_cfg()).await;
    let (mut l, id) = connect(&env).await;
    assert_eq!(
        code_of(&ctl(&mut l, CtlRequest::Whoami).await),
        CtlError::NotLoggedIn
    );

    let CtlReply::LoggedIn {
        account,
        new_account,
    } = login(&env, &mut l, PHONE, PHONE_C).await
    else {
        panic!()
    };
    assert!(new_account);
    assert_eq!(account.contact, "+86 138****8000");

    assert!(
        matches!(ctl(&mut l, CtlRequest::Whoami).await, CtlReply::Account(a) if a.contact == "+86 138****8000")
    );
    let CtlReply::Devices(d) = ctl(&mut l, CtlRequest::ListDevices).await else {
        panic!()
    };
    assert_eq!(d.len(), 1);
    assert!(d[0].is_self && d[0].online && d[0].id == id.public && d[0].name == "测试设备");
    assert_eq!(d[0].fingerprint, rd_core::account::fingerprint(&id.public));

    // 另一种写法的同一号码：登录到同一个账号，不是新账号
    let (mut l2, _) = connect(&env).await;
    let CtlReply::LoggedIn { new_account, .. } = login(&env, &mut l2, "13800138000", PHONE_C).await
    else {
        panic!()
    };
    assert!(!new_account);
    let CtlReply::Devices(d) = ctl(&mut l, CtlRequest::ListDevices).await else {
        panic!()
    };
    assert_eq!(d.len(), 2, "两台设备在同一账号下");
}

#[tokio::test]
async fn email_login_is_case_insensitive_and_separate_from_phone() {
    let env = start("email", open_cfg()).await;
    let (mut a, _) = connect(&env).await;
    let CtlReply::LoggedIn {
        account,
        new_account,
    } = login(
        &env,
        &mut a,
        "  Leo.Test@Example.COM ",
        "leo.test@example.com",
    )
    .await
    else {
        panic!()
    };
    assert!(new_account);
    assert_eq!(account.contact, "l***@example.com");
    assert_eq!(env.sms.count(), 0, "邮箱登录不能走短信通道");

    let (mut b, _) = connect(&env).await;
    let CtlReply::LoggedIn { new_account, .. } =
        login(&env, &mut b, "LEO.test@example.com", "leo.test@example.com").await
    else {
        panic!()
    };
    assert!(!new_account, "大小写不同的同一邮箱是同一个账号");
}

#[tokio::test]
async fn bad_targets_are_rejected_with_specific_errors() {
    let env = start("badtarget", open_cfg()).await;
    let (mut l, _) = connect(&env).await;
    for (t, e) in [
        ("12345", CtlError::InvalidPhone),
        ("not an email@", CtlError::InvalidEmail),
        ("+44 7911 123456", CtlError::CountryNotAllowed),
        ("", CtlError::InvalidPhone),
    ] {
        assert_eq!(
            code_of(&ctl(&mut l, CtlRequest::SendCode { target: t.into() }).await),
            e,
            "{t:?}"
        );
    }
    assert_eq!(env.sms.count() + env.email.count(), 0);
}

#[tokio::test]
async fn code_is_single_use_limited_in_attempts_and_expires() {
    let env = start("otp", open_cfg()).await;
    let (mut l, _) = connect(&env).await;

    // 单次有效
    ctl(
        &mut l,
        CtlRequest::SendCode {
            target: PHONE.into(),
        },
    )
    .await;
    let code = env.sms.last(PHONE_C);
    assert!(matches!(
        ctl(&mut l, verify(PHONE, &code)).await,
        CtlReply::LoggedIn { .. }
    ));
    assert_eq!(
        code_of(&ctl(&mut l, verify(PHONE, &code)).await),
        CtlError::BadCode,
        "用过的码不能再用"
    );

    // 错 5 次之后，即使第 6 次给出正确的码也失败
    env.advance(61);
    ctl(
        &mut l,
        CtlRequest::SendCode {
            target: PHONE.into(),
        },
    )
    .await;
    let code = env.sms.last(PHONE_C);
    let wrong = if code == "000000" { "111111" } else { "000000" };
    for _ in 0..5 {
        assert_eq!(
            code_of(&ctl(&mut l, verify(PHONE, wrong)).await),
            CtlError::BadCode
        );
    }
    assert_eq!(
        code_of(&ctl(&mut l, verify(PHONE, &code)).await),
        CtlError::BadCode,
        "尝试次数用尽后码作废"
    );

    // 过期
    env.advance(61);
    ctl(
        &mut l,
        CtlRequest::SendCode {
            target: PHONE.into(),
        },
    )
    .await;
    let code = env.sms.last(PHONE_C);
    env.advance(301);
    assert_eq!(
        code_of(&ctl(&mut l, verify(PHONE, &code)).await),
        CtlError::BadCode,
        "超过 5 分钟"
    );

    // 格式不对、没发过码的号码，应答与"错码"完全相同
    assert_eq!(
        code_of(&ctl(&mut l, verify(PHONE, "12ab56")).await),
        CtlError::BadCode
    );
    assert_eq!(
        code_of(&ctl(&mut l, verify("+86 139 0000 0000", "123456")).await),
        CtlError::BadCode
    );
}

#[tokio::test]
async fn a_code_for_one_target_cannot_log_in_another() {
    let env = start("cross", open_cfg()).await;
    let (mut l, _) = connect(&env).await;
    ctl(
        &mut l,
        CtlRequest::SendCode {
            target: PHONE.into(),
        },
    )
    .await;
    ctl(
        &mut l,
        CtlRequest::SendCode {
            target: "+86 139 0000 0001".into(),
        },
    )
    .await;
    let code_a = env.sms.last(PHONE_C);
    assert_eq!(
        code_of(&ctl(&mut l, verify("13900000001", &code_a)).await),
        CtlError::BadCode
    );
}

#[tokio::test]
async fn allowlist_does_not_leak_who_may_register() {
    let mut cfg = open_cfg();
    cfg.registration = Registration::Allowlist(HashSet::from([PHONE_C.to_string()]));
    let env = start("allow", cfg).await;
    let (mut l, _) = connect(&env).await;

    let stranger = ctl(
        &mut l,
        CtlRequest::SendCode {
            target: "+86 139 0000 0002".into(),
        },
    )
    .await;
    let allowed = ctl(
        &mut l,
        CtlRequest::SendCode {
            target: PHONE.into(),
        },
    )
    .await;
    assert_eq!(stranger, allowed, "两种号码的应答必须完全一致");
    assert_eq!(env.sms.count(), 1, "名单外的号码不发短信");
    assert!(matches!(
        ctl(&mut l, verify(PHONE, &env.sms.last(PHONE_C))).await,
        CtlReply::LoggedIn { .. }
    ));
    // 名单外号码即使猜中也进不去（根本没有验证码）
    assert_eq!(
        code_of(&ctl(&mut l, verify("+86 139 0000 0002", "123456")).await),
        CtlError::BadCode
    );

    // 已有账号即使不在名单内也能继续登录（名单只管"创建新账号"）
    let mut cfg = open_cfg();
    cfg.registration = Registration::Closed;
    drop(l);
    env.task.abort();
    let _ = env.task.await;
    let env2 = start_in(
        env.dir.clone(),
        cfg,
        env.clock.clone(),
        env.sms.clone(),
        env.email.clone(),
    )
    .await;
    let (mut l2, _) = connect(&env2).await;
    env2.advance(61);
    assert!(matches!(
        ctl(
            &mut l2,
            CtlRequest::SendCode {
                target: PHONE.into()
            }
        )
        .await,
        CtlReply::CodeSent { .. }
    ));
    assert!(matches!(
        ctl(&mut l2, verify(PHONE, &env2.sms.last(PHONE_C))).await,
        CtlReply::LoggedIn {
            new_account: false,
            ..
        }
    ));
    // Closed：新号码无法注册，应答与成功一致
    let before = env2.sms.count();
    assert!(matches!(
        ctl(
            &mut l2,
            CtlRequest::SendCode {
                target: "+86 139 0000 0003".into()
            }
        )
        .await,
        CtlReply::CodeSent { .. }
    ));
    assert_eq!(env2.sms.count(), before);
}

#[tokio::test]
async fn send_limits_cooldown_hourly_daily_ip_and_global_cap() {
    // 冷却与按号码的小时、日上限
    let env = start("limits", open_cfg()).await;
    let (mut l, _) = connect(&env).await;
    let send = |t: &str| CtlRequest::SendCode { target: t.into() };
    assert!(matches!(
        ctl(&mut l, send(PHONE)).await,
        CtlReply::CodeSent { .. }
    ));
    let r = ctl(&mut l, send(PHONE)).await;
    assert!(
        matches!(&r, CtlReply::Error { code: CtlError::RateLimited, retry_after_secs, .. } if (1..=60).contains(retry_after_secs)),
        "{r:?}"
    );
    assert_eq!(env.sms.count(), 1, "被限流的请求不能发出短信");
    for i in 1..5 {
        env.advance(61);
        assert!(
            matches!(ctl(&mut l, send(PHONE)).await, CtlReply::CodeSent { .. }),
            "第 {} 次",
            i + 1
        );
    }
    env.advance(61);
    assert_eq!(
        code_of(&ctl(&mut l, send(PHONE)).await),
        CtlError::RateLimited,
        "1 小时内第 6 次"
    );
    env.advance(3600);
    for _ in 0..5 {
        assert!(matches!(
            ctl(&mut l, send(PHONE)).await,
            CtlReply::CodeSent { .. }
        ));
        env.advance(61);
    }
    env.advance(3600);
    assert_eq!(
        code_of(&ctl(&mut l, send(PHONE)).await),
        CtlError::RateLimited,
        "24 小时内第 11 次"
    );
    env.advance(86_400);
    assert!(
        matches!(ctl(&mut l, send(PHONE)).await, CtlReply::CodeSent { .. }),
        "窗口滑过之后恢复"
    );

    // 按 IP：不同号码也共用额度
    let mut cfg = open_cfg();
    cfg.per_ip_per_hour = 2;
    let env = start("limits-ip", cfg).await;
    let (mut l, _) = connect(&env).await;
    assert!(matches!(
        ctl(&mut l, send("+86 139 0000 0001")).await,
        CtlReply::CodeSent { .. }
    ));
    assert!(matches!(
        ctl(&mut l, send("+86 139 0000 0002")).await,
        CtlReply::CodeSent { .. }
    ));
    assert_eq!(
        code_of(&ctl(&mut l, send("+86 139 0000 0003")).await),
        CtlError::RateLimited
    );
    env.advance(3601);
    assert!(matches!(
        ctl(&mut l, send("+86 139 0000 0003")).await,
        CtlReply::CodeSent { .. }
    ));

    // 全站熔断：短信与邮件各自计数
    let mut cfg = open_cfg();
    cfg.sms_daily_cap = 2;
    cfg.email_daily_cap = 1;
    let env = start("limits-cap", cfg).await;
    let (mut l, _) = connect(&env).await;
    assert!(matches!(
        ctl(&mut l, send("+86 139 0000 0001")).await,
        CtlReply::CodeSent { .. }
    ));
    assert!(matches!(
        ctl(&mut l, send("+86 139 0000 0002")).await,
        CtlReply::CodeSent { .. }
    ));
    assert_eq!(
        code_of(&ctl(&mut l, send("+86 139 0000 0003")).await),
        CtlError::DailyCapReached
    );
    assert!(
        matches!(
            ctl(&mut l, send("a@example.com")).await,
            CtlReply::CodeSent { .. }
        ),
        "邮件通道有自己的额度"
    );
    assert_eq!(
        code_of(&ctl(&mut l, send("b@example.com")).await),
        CtlError::DailyCapReached
    );
    assert_eq!(env.sms.count(), 2, "熔断后不再发出");
    env.advance(86_401);
    assert!(matches!(
        ctl(&mut l, send("+86 139 0000 0003")).await,
        CtlReply::CodeSent { .. }
    ));
}

#[tokio::test]
async fn delivery_failure_rolls_back_the_quota() {
    let env = start("rollback", open_cfg()).await;
    let (mut l, _) = connect(&env).await;
    env.sms.fail.store(true, Ordering::SeqCst);
    assert_eq!(
        code_of(
            &ctl(
                &mut l,
                CtlRequest::SendCode {
                    target: PHONE.into()
                }
            )
            .await
        ),
        CtlError::Unavailable
    );
    env.sms.fail.store(false, Ordering::SeqCst);
    // 没发出去就不该吃掉冷却：立刻重试成功
    assert!(matches!(
        ctl(
            &mut l,
            CtlRequest::SendCode {
                target: PHONE.into()
            }
        )
        .await,
        CtlReply::CodeSent { .. }
    ));
    assert!(matches!(
        ctl(&mut l, verify(PHONE, &env.sms.last(PHONE_C))).await,
        CtlReply::LoggedIn { .. }
    ));
}

#[tokio::test]
async fn routing_follows_the_account() {
    let env = start("routing", open_cfg()).await;
    let (mut phone, ph) = connect(&env).await;
    let (mut host, ho) = connect(&env).await;
    let (mut stranger, _) = connect(&env).await;

    // 未登录：不能路由
    assert_eq!(
        route(&mut phone, &ho.public).await.unwrap_err(),
        "not allowed"
    );

    login(&env, &mut phone, PHONE, PHONE_C).await;
    login(&env, &mut host, "+86 139 0000 0001", "+8613900000001").await;
    login(&env, &mut stranger, PHONE, PHONE_C).await; // stranger 与 phone 同账号，host 是另一个账号

    assert_eq!(
        route(&mut phone, &ho.public).await.unwrap_err(),
        "not allowed",
        "不同账号不能互通"
    );
    let ok = route(&mut stranger, &ph.public)
        .await
        .expect("同账号可路由");
    assert_eq!(ok.payload.len(), 33);
    assert_eq!(ok.payload[32], 1, "server 声明同账号");
    assert_eq!(&ok.payload[..32], &ph.public[..]);
    let opened = expect_frame(&mut phone, FrameType::ConnOpen).await;
    assert_eq!(opened.payload.len(), 33);
    assert_eq!(opened.payload[32], 1, "对端也收到同账号声明");
}

#[tokio::test]
async fn removing_a_device_cuts_its_connections_and_access() {
    let env = start("remove", open_cfg()).await;
    let (mut a, _) = connect(&env).await;
    let (mut b, bid) = connect(&env).await;
    login(&env, &mut a, PHONE, PHONE_C).await;
    login(&env, &mut b, PHONE, PHONE_C).await;
    let opened = route(&mut a, &bid.public).await.unwrap();

    assert!(matches!(
        ctl(
            &mut a,
            CtlRequest::RemoveDevice {
                id: bid.public.clone()
            }
        )
        .await,
        CtlReply::Ok
    ));
    let closed = expect_frame(&mut b, FrameType::Close).await;
    assert_eq!(closed.conn_id, opened.conn_id, "撤销立即断开已建立的连接");
    assert_eq!(route(&mut a, &bid.public).await.unwrap_err(), "not allowed");
    assert_eq!(route(&mut b, &bid.public).await.unwrap_err(), "not allowed");
    assert_eq!(
        code_of(&ctl(&mut b, CtlRequest::ListDevices).await),
        CtlError::NotLoggedIn
    );
    let CtlReply::Devices(d) = ctl(&mut a, CtlRequest::ListDevices).await else {
        panic!()
    };
    assert_eq!(d.len(), 1);
}

#[tokio::test]
async fn logout_removes_only_this_device() {
    let env = start("logout", open_cfg()).await;
    let (mut a, _) = connect(&env).await;
    let (mut b, _) = connect(&env).await;
    login(&env, &mut a, PHONE, PHONE_C).await;
    login(&env, &mut b, PHONE, PHONE_C).await;
    assert!(matches!(
        ctl(&mut b, CtlRequest::Logout).await,
        CtlReply::Ok
    ));
    assert_eq!(
        code_of(&ctl(&mut b, CtlRequest::Whoami).await),
        CtlError::NotLoggedIn
    );
    assert!(matches!(
        ctl(&mut a, CtlRequest::Whoami).await,
        CtlReply::Account(_)
    ));
}

#[tokio::test]
async fn a_device_can_only_manage_devices_of_its_own_account() {
    let env = start("isolation", open_cfg()).await;
    let (mut a, aid) = connect(&env).await;
    let (mut x, xid) = connect(&env).await;
    login(&env, &mut a, PHONE, PHONE_C).await;
    login(&env, &mut x, "+86 139 0000 0001", "+8613900000001").await;

    assert_eq!(
        code_of(
            &ctl(
                &mut x,
                CtlRequest::RemoveDevice {
                    id: aid.public.clone()
                }
            )
            .await
        ),
        CtlError::NotFound
    );
    assert_eq!(
        code_of(
            &ctl(
                &mut x,
                CtlRequest::RenameDevice {
                    id: aid.public.clone(),
                    name: "hijack".into()
                }
            )
            .await
        ),
        CtlError::NotFound
    );
    let CtlReply::Devices(d) = ctl(&mut a, CtlRequest::ListDevices).await else {
        panic!()
    };
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].name, "测试设备", "名称没有被改");
    let CtlReply::Devices(d) = ctl(&mut x, CtlRequest::ListDevices).await else {
        panic!()
    };
    assert!(d.iter().all(|v| v.id == xid.public), "看不到别的账号的设备");

    assert!(matches!(
        ctl(
            &mut a,
            CtlRequest::RenameDevice {
                id: aid.public.clone(),
                name: "  新名字 ".into()
            }
        )
        .await,
        CtlReply::Ok
    ));
    let CtlReply::Devices(d) = ctl(&mut a, CtlRequest::ListDevices).await else {
        panic!()
    };
    assert_eq!(d[0].name, "新名字");
    assert_eq!(
        code_of(
            &ctl(
                &mut a,
                CtlRequest::RenameDevice {
                    id: aid.public.clone(),
                    name: "a\nb".into()
                }
            )
            .await
        ),
        CtlError::BadRequest
    );
}

#[tokio::test]
async fn switching_accounts_cuts_connections_of_the_old_account() {
    let env = start("switch", open_cfg()).await;
    let (mut a, aid) = connect(&env).await;
    let (mut b, bid) = connect(&env).await;
    login(&env, &mut a, PHONE, PHONE_C).await;
    login(&env, &mut b, PHONE, PHONE_C).await;
    let opened = route(&mut a, &bid.public).await.unwrap();

    // b 改登另一个账号
    login(&env, &mut b, "+86 139 0000 0001", "+8613900000001").await;
    assert_eq!(
        expect_frame(&mut b, FrameType::Close).await.conn_id,
        opened.conn_id
    );
    assert_eq!(route(&mut a, &bid.public).await.unwrap_err(), "not allowed");
    let CtlReply::Devices(d) = ctl(&mut a, CtlRequest::ListDevices).await else {
        panic!()
    };
    assert!(d.iter().all(|v| v.id != bid.public) && d.iter().any(|v| v.id == aid.public));
}

#[tokio::test]
async fn host_enrolls_with_a_device_code_claimed_by_a_logged_in_phone() {
    let env = start("enroll", open_cfg()).await;
    let (mut phone, _) = connect(&env).await;
    let (mut host, hid) = connect(&env).await;
    login(&env, &mut phone, PHONE, PHONE_C).await;

    let CtlReply::HostCode { code, ttl_secs } = ctl(
        &mut host,
        CtlRequest::HostEnroll {
            name: "我的 Mac".into(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(code.len(), 8);
    assert_eq!(ttl_secs, 600);
    assert!(code.bytes().all(|b| b.is_ascii_digit()), "纯数字：{code}");

    // 未登录的设备不能认领
    let (mut nobody, _) = connect(&env).await;
    assert_eq!(
        code_of(&ctl(&mut nobody, CtlRequest::ClaimHost { code: code.clone() }).await),
        CtlError::NotLoggedIn
    );

    // 带空格与连字符也能认领（界面上显示成 1234 5678）
    let loose = format!(" {}-{} ", &code[..4], &code[4..]);
    let CtlReply::Claimed(view) = ctl(&mut phone, CtlRequest::ClaimHost { code: loose }).await
    else {
        panic!()
    };
    assert_eq!(
        (view.id.clone(), view.kind, view.name.as_str()),
        (hid.public.clone(), DeviceKind::Host, "我的 Mac")
    );
    let pushed = expect_frame(&mut host, FrameType::CtlReply).await;
    assert!(
        matches!(CtlReply::decode(&pushed.payload).unwrap(), CtlReply::HostEnrolled { account } if account.contact == "+86 138****8000")
    );

    // 单次有效
    assert_eq!(
        code_of(&ctl(&mut phone, CtlRequest::ClaimHost { code }).await),
        CtlError::NotFound
    );
    // 已属于账号的设备不能再申请设备码
    assert_eq!(
        code_of(&ctl(&mut host, CtlRequest::HostEnroll { name: "x".into() }).await),
        CtlError::NotAllowed
    );
    // 现在可以互相路由
    assert!(route(&mut phone, &hid.public).await.is_ok());
}

#[tokio::test]
async fn wrong_device_codes_trigger_a_cooldown_and_codes_expire() {
    let env = start("claim-fail", open_cfg()).await;
    let (mut phone, _) = connect(&env).await;
    let (mut host, _) = connect(&env).await;
    login(&env, &mut phone, PHONE, PHONE_C).await;
    let CtlReply::HostCode { code, .. } =
        ctl(&mut host, CtlRequest::HostEnroll { name: "h".into() }).await
    else {
        panic!()
    };

    for _ in 0..5 {
        assert_eq!(
            code_of(
                &ctl(
                    &mut phone,
                    CtlRequest::ClaimHost {
                        code: "00000000".into()
                    }
                )
                .await
            ),
            CtlError::NotFound
        );
    }
    let r = ctl(&mut phone, CtlRequest::ClaimHost { code: code.clone() }).await;
    assert_eq!(
        code_of(&r),
        CtlError::RateLimited,
        "冷却期内连正确的码也不受理"
    );
    env.advance(601);
    // 冷却结束，但码已过期（10 分钟）
    assert_eq!(
        code_of(&ctl(&mut phone, CtlRequest::ClaimHost { code }).await),
        CtlError::NotFound
    );
    // 重新申请后可以
    let CtlReply::HostCode { code, .. } =
        ctl(&mut host, CtlRequest::HostEnroll { name: "h".into() }).await
    else {
        panic!()
    };
    assert!(matches!(
        ctl(&mut phone, CtlRequest::ClaimHost { code }).await,
        CtlReply::Claimed(_)
    ));
}

#[tokio::test]
async fn a_new_device_code_invalidates_the_old_one() {
    let env = start("enroll-replace", open_cfg()).await;
    let (mut phone, _) = connect(&env).await;
    let (mut host, _) = connect(&env).await;
    login(&env, &mut phone, PHONE, PHONE_C).await;
    let CtlReply::HostCode { code: old, .. } =
        ctl(&mut host, CtlRequest::HostEnroll { name: "h".into() }).await
    else {
        panic!()
    };
    let CtlReply::HostCode { code: new, .. } =
        ctl(&mut host, CtlRequest::HostEnroll { name: "h".into() }).await
    else {
        panic!()
    };
    assert_ne!(old, new);
    assert_eq!(
        code_of(&ctl(&mut phone, CtlRequest::ClaimHost { code: old }).await),
        CtlError::NotFound
    );
    assert!(matches!(
        ctl(&mut phone, CtlRequest::ClaimHost { code: new }).await,
        CtlReply::Claimed(_)
    ));
}

#[tokio::test]
async fn an_offline_host_cannot_be_claimed() {
    let env = start("enroll-offline", open_cfg()).await;
    let (mut phone, _) = connect(&env).await;
    let (mut host, _) = connect(&env).await;
    login(&env, &mut phone, PHONE, PHONE_C).await;
    let CtlReply::HostCode { code, .. } =
        ctl(&mut host, CtlRequest::HostEnroll { name: "h".into() }).await
    else {
        panic!()
    };
    drop(host);
    tokio::time::sleep(Duration::from_millis(300)).await; // 等 server 感知到断线
    assert_eq!(
        code_of(&ctl(&mut phone, CtlRequest::ClaimHost { code }).await),
        CtlError::NotFound
    );
}

#[tokio::test]
async fn device_count_per_account_is_capped() {
    let mut cfg = open_cfg();
    cfg.max_devices_per_account = 2;
    let env = start("cap-devices", cfg).await;
    let mut links = vec![];
    for i in 0..2 {
        let (mut l, _) = connect(&env).await;
        env.advance(61);
        assert!(
            matches!(
                login(&env, &mut l, PHONE, PHONE_C).await,
                CtlReply::LoggedIn { .. }
            ),
            "第 {i} 台"
        );
        links.push(l);
    }
    let (mut third, _) = connect(&env).await;
    env.advance(61);
    assert_eq!(
        code_of(&login(&env, &mut third, PHONE, PHONE_C).await),
        CtlError::TooManyDevices
    );
    // 登记满之后，宿主机认领也受同一上限约束，且设备码不被浪费
    let (mut host, _) = connect(&env).await;
    let CtlReply::HostCode { code, .. } =
        ctl(&mut host, CtlRequest::HostEnroll { name: "h".into() }).await
    else {
        panic!()
    };
    assert_eq!(
        code_of(&ctl(&mut links[0], CtlRequest::ClaimHost { code: code.clone() }).await),
        CtlError::TooManyDevices
    );
    let CtlReply::Devices(d) = ctl(&mut links[0], CtlRequest::ListDevices).await else {
        panic!()
    };
    let first = d[0].id.clone();
    assert!(matches!(
        ctl(
            &mut links[0],
            CtlRequest::RemoveDevice {
                id: d.iter().find(|v| !v.is_self).unwrap().id.clone()
            }
        )
        .await,
        CtlReply::Ok
    ));
    assert!(
        matches!(
            ctl(&mut links[0], CtlRequest::ClaimHost { code }).await,
            CtlReply::Claimed(_)
        ),
        "腾出名额后同一个码仍可用"
    );
    let _ = first;
}

#[tokio::test]
async fn accounts_and_logins_survive_a_server_restart() {
    let dir = tmp("restart");
    let clock = Arc::new(Manual(AtomicU64::new(1_000_000)));
    let (sms, email) = (Arc::new(Fake::default()), Arc::new(Fake::default()));
    let env = start_in(
        dir.clone(),
        open_cfg(),
        clock.clone(),
        sms.clone(),
        email.clone(),
    )
    .await;
    let id = Identity::generate().unwrap();
    {
        let mut l = Link::connect(&env.url, &id, None).await.unwrap();
        assert!(matches!(
            login(&env, &mut l, PHONE, PHONE_C).await,
            CtlReply::LoggedIn { .. }
        ));
    }
    env.task.abort();
    let _ = env.task.await;

    let env2 = start_in(dir, open_cfg(), clock, sms, email).await;
    let mut l = Link::connect(&env2.url, &id, None).await.unwrap();
    assert!(
        matches!(ctl(&mut l, CtlRequest::Whoami).await, CtlReply::Account(a) if a.contact == "+86 138****8000"),
        "登录状态跟着设备密钥走，重启后仍有效"
    );
    // 限流窗口也持久化：重启不能刷新冷却
    assert_eq!(
        code_of(
            &ctl(
                &mut l,
                CtlRequest::SendCode {
                    target: PHONE.into()
                }
            )
            .await
        ),
        CtlError::RateLimited
    );
    // 同一号码仍映射到同一个账号
    let (mut l2, _) = connect(&env2).await;
    env2.advance(61);
    assert!(matches!(
        login(&env2, &mut l2, PHONE, PHONE_C).await,
        CtlReply::LoggedIn {
            new_account: false,
            ..
        }
    ));
}

#[tokio::test]
async fn the_database_does_not_contain_plain_phone_numbers_or_codes() {
    let env = start("privacy", open_cfg()).await;
    let (mut l, _) = connect(&env).await;
    ctl(
        &mut l,
        CtlRequest::SendCode {
            target: PHONE.into(),
        },
    )
    .await;
    let code = env.sms.last(PHONE_C);
    ctl(&mut l, verify(PHONE, &code)).await;
    let mut email_l = connect(&env).await.0;
    login(
        &env,
        &mut email_l,
        "secret.person@example.com",
        "secret.person@example.com",
    )
    .await;

    let db = std::fs::read(env.dir.join("accounts.redb")).unwrap();
    let has = |needle: &str| db.windows(needle.len()).any(|w| w == needle.as_bytes());
    assert!(!has("13800138000"), "库里不能有明文手机号");
    assert!(!has("secret.person"), "库里不能有明文邮箱");
    assert!(has("138****8000"), "但保留掩码用于显示");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(env.dir.join("pepper"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[tokio::test]
async fn control_requests_are_rate_limited_per_connection_and_garbage_is_rejected() {
    let env = start("ctl-limit", open_cfg()).await;
    let (mut l, _) = connect(&env).await;
    // 乱码请求
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    l.tx.send(Frame::new(FrameType::Ctl, id, vec![0xff; 16]))
        .await
        .unwrap();
    let f = expect_frame(&mut l, FrameType::CtlReply).await;
    assert_eq!(
        code_of(&CtlReply::decode(&f.payload).unwrap()),
        CtlError::BadRequest
    );
    // 超长请求
    l.tx.send(Frame::new(FrameType::Ctl, id + 1000, vec![0; 5000]))
        .await
        .unwrap();
    let f = expect_frame(&mut l, FrameType::CtlReply).await;
    assert_eq!(
        code_of(&CtlReply::decode(&f.payload).unwrap()),
        CtlError::BadRequest
    );

    // 一分钟内超过 30 条
    let mut limited = 0;
    for _ in 0..40 {
        if matches!(
            ctl(&mut l, CtlRequest::Whoami).await,
            CtlReply::Error {
                code: CtlError::RateLimited,
                ..
            }
        ) {
            limited += 1;
        }
    }
    assert!(limited >= 8, "应有请求被限流，实际 {limited}");
}

#[tokio::test]
async fn without_accounts_the_server_says_so() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    tokio::spawn(serve(
        listener,
        ServerOpts::new(Identity::generate().unwrap()),
    ));
    let id = Identity::generate().unwrap();
    let mut l = Link::connect(&url, &id, None).await.unwrap();
    assert_eq!(
        code_of(
            &ctl(
                &mut l,
                CtlRequest::SendCode {
                    target: PHONE.into()
                }
            )
            .await
        ),
        CtlError::Unavailable
    );
}

#[tokio::test]
async fn guessing_device_codes_from_one_ip_is_throttled_across_accounts_and_resets_later() {
    let env = start(
        "claim-ip",
        AccountConfig {
            claim_ip_max_failures: 6,
            ..open_cfg()
        },
    )
    .await;
    // 三个账号从同一 IP（测试里都是 127.0.0.1）轮流猜：每个账号都远没到 5 次，合计到 6 次时整个 IP 被限
    let mut phones = vec![];
    for (t, c) in [
        ("+8613800138000", "+8613800138000"),
        ("+8613800138001", "+8613800138001"),
        ("+8613800138002", "+8613800138002"),
    ] {
        let (mut p, _) = connect(&env).await;
        login(&env, &mut p, t, c).await;
        phones.push(p);
    }
    let (mut host, _) = connect(&env).await;
    let CtlReply::HostCode { code, .. } =
        ctl(&mut host, CtlRequest::HostEnroll { name: "h".into() }).await
    else {
        panic!()
    };
    let mut n = 0;
    'outer: for _round in 0..4 {
        for p in phones.iter_mut() {
            n += 1;
            let r = ctl(
                p,
                CtlRequest::ClaimHost {
                    code: "00000000".into(),
                },
            )
            .await;
            if code_of(&r) == CtlError::RateLimited {
                break 'outer;
            }
            assert_eq!(code_of(&r), CtlError::NotFound);
        }
    }
    assert_eq!(n, 7, "前 6 次失败，第 7 次起被 IP 限制拦住");
    // 被限期间连正确的码也不受理
    assert_eq!(
        code_of(&ctl(&mut phones[0], CtlRequest::ClaimHost { code: code.clone() }).await),
        CtlError::RateLimited
    );
    env.advance(601);
    let CtlReply::HostCode { code, .. } =
        ctl(&mut host, CtlRequest::HostEnroll { name: "h".into() }).await
    else {
        panic!()
    };
    assert!(
        matches!(
            ctl(&mut phones[1], CtlRequest::ClaimHost { code }).await,
            CtlReply::Claimed(_)
        ),
        "冷却结束后恢复正常"
    );
}
