//! 宿主机正常停止（Ctrl-C / SIGTERM）时结束全部会话：独立的 `rd-host` 与界面走同一个 `run_until` / `shutdown`。
#![cfg(unix)]

use rd_core::noise::Identity;
use rd_host::{
    config::{Tool, ToolRegistry},
    projects::ProjectRegistry,
    run_until,
    session::SpawnSpec,
    HostState,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

fn spec(script: &str) -> SpawnSpec {
    SpawnSpec {
        program: "sh".into(),
        args: vec!["-c".into(), script.into()],
        cwd: None,
        env: vec![],
        rows: 24,
        cols: 80,
    }
}

fn state() -> Arc<HostState> {
    let tools = ToolRegistry::from_tools([(
        "sh".to_string(),
        Tool {
            program: "sh".into(),
            args: vec![],
            env: Default::default(),
        },
    )]);
    HostState::new(
        Arc::new(Identity::generate().unwrap()),
        Arc::new(tools),
        ProjectRegistry::new(),
    )
}

fn process_exists(pid: u32) -> bool {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // SAFETY: 信号 0 只探测进程是否存在。
    unsafe { kill(pid as i32, 0) == 0 }
}

#[tokio::test]
async fn a_normal_stop_ends_every_session_including_the_ones_that_ignore_hangup() {
    let st = state();
    // 忽略 SIGHUP 的程序、普通的程序、已经结束的程序
    let stubborn = st
        .mgr
        .create(
            "stubborn",
            spec("trap '' HUP; echo UP; while :; do sleep 1; done"),
        )
        .unwrap();
    let plain = st.mgr.create("plain", spec("exec sleep 60")).unwrap();
    let done = st.mgr.create("done", spec("echo bye")).unwrap();
    let mut att = stubborn.attach(24, 80).unwrap();
    let t0 = Instant::now();
    while !String::from_utf8_lossy(&att.snapshot).contains("UP") {
        match att.events.try_recv() {
            Ok(rd_host::session::SessionEvent::Output(b)) => att.snapshot.extend_from_slice(&b),
            _ => tokio::time::sleep(Duration::from_millis(10)).await,
        }
        assert!(t0.elapsed() < Duration::from_secs(5), "程序没有就绪");
    }
    let pids = [stubborn.pid().unwrap(), plain.pid().unwrap()];

    // “收到终止信号”：服务地址连不上（宿主机一直在重试），300ms 后触发停止
    let started = Instant::now();
    let left = run_until("ws://127.0.0.1:1/ws".into(), None, st.clone(), async {
        tokio::time::sleep(Duration::from_millis(300)).await
    })
    .await;
    assert_eq!(left, 0, "停止时不能留下结束不了的会话");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    for s in [&stubborn, &plain, &done] {
        assert!(s.is_settled(), "会话 {} 没有收尾", s.id);
    }
    let t1 = Instant::now();
    while pids.iter().any(|p| process_exists(*p)) {
        assert!(
            t1.elapsed() < Duration::from_secs(5),
            "宿主机停止后仍有会话进程在运行：{pids:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(st.mgr.list().is_empty(), "停止之后注册表是空的");
    // 之后不再创建会话
    match st.mgr.create("late", spec("exec sleep 60")) {
        Err(e) => assert!(format!("{e}").contains("shutting down"), "{e}"),
        Ok(_) => panic!("停止之后不应再创建会话"),
    }
}
