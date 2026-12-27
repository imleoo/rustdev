//! 全栈测试：真实 server（带账号库）、真实 host（真实 PTY）、完整 Noise 链路。
//! 宿主机只放行同一账号的设备：每个测试把要用的客户端设备登记进宿主机所在的账号。
//! 这些测试用 `sh` 作为被远程启动的程序，所以只在 Unix 上编译与运行；Windows 版（用 PowerShell）要在真机上另写。
#![cfg(unix)]

mod common;

use anyhow::Result;
use common::*;
use rd_core::{
    e2e::{self, Conn},
    link::Link,
    noise::Identity,
    proto::{ClientMsg, ClonedRepo, HostMsg, MsgConn, HISTORY_WINDOW_BYTES, PROTO_VERSION},
    proto::{ProjectRequest, ProjectResult},
    wire::{Frame, FrameType},
};
use rd_host::{
    config::{Tool, ToolRegistry},
    HostState,
};
use rd_server::Limits;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::time::timeout;

struct Stack {
    url: String,
    host_pub: Vec<u8>,
}

fn tool(program: &str, args: &[&str], env: &[(&str, &str)]) -> Tool {
    Tool {
        program: program.into(),
        args: args.iter().map(|s| s.to_string()).collect(),
        env: env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<HashMap<_, _>>(),
    }
}

fn registry() -> ToolRegistry {
    ToolRegistry::from_tools([
        ("sh".to_string(), tool("sh", &[], &[("PS1", "RD> "), ("ENV", "")])),
        (
            "big".to_string(),
            tool("sh", &["-c", "i=0; while [ $i -lt 480 ]; do printf '%0290d\\n' $i; i=$((i+1)); done; sleep 60"], &[]),
        ),
        (
            // 忽略 SIGHUP、进入 raw 模式后永远不读输入：最坏的对手
            "deaf".to_string(),
            tool("sh", &["-c", "trap '' HUP; stty raw -echo; echo RAW-READY; sleep 2; echo LATE-OUTPUT; while :; do sleep 1; done"], &[]),
        ),
        (
            "flood".to_string(),
            tool("sh", &["-c", "yes abcdefghij | head -c 6000000; echo; echo END-MARK; sleep 60"], &[]),
        ),
    ])
}

/// 启动真实 server 与 host，并把 `clients` 都登记进宿主机所在的账号；没有列出的设备会被拒绝。
async fn start(clients: &[&Identity]) -> Stack {
    start_full(clients, vec![]).await.0
}

async fn start_full(
    clients: &[&Identity],
    projects: Vec<std::path::PathBuf>,
) -> (Stack, Arc<HostState>) {
    let host = Arc::new(Identity::generate().unwrap());
    let state = HostState::new(
        host,
        Arc::new(registry()),
        rd_host::projects::ProjectRegistry::from_dirs(&projects),
    )
    .with_auto_confirm(true);
    let url = start_stack("e2e", Limits::default(), state.clone(), clients).await;
    let host_pub = state.id.public.clone();
    (Stack { url, host_pub }, state)
}

async fn connect(stack: &Stack, id: &Identity) -> Result<MsgConn> {
    rd_core::client::connect_host(&stack.url, id, &stack.host_pub, None).await
}

/// 客户端终端：把收到的快照与输出喂给 vt100。
struct Screen(vt100::Parser);

impl Screen {
    fn new(rows: u16, cols: u16) -> Self {
        Screen(vt100::Parser::new(
            rows.try_into().unwrap(),
            cols.try_into().unwrap(),
            0,
        ))
    }
    fn text(&self) -> String {
        self.0.screen().contents()
    }
}

/// 读消息并应用到屏幕，直到条件满足。返回遇到的最后一条非屏幕消息（如 Exited/Error）以便断言。
async fn read_until(
    m: &mut MsgConn,
    s: &mut Screen,
    secs: u64,
    done: impl Fn(&Screen) -> bool,
) -> Result<bool> {
    let end = tokio::time::Instant::now() + Duration::from_secs(secs);
    while !done(s) {
        let left = end.saturating_duration_since(tokio::time::Instant::now());
        match timeout(left, m.recv::<HostMsg>()).await {
            Err(_) => return Ok(false),
            Ok(Err(e)) => return Err(e),
            Ok(Ok(HostMsg::Snapshot { data: b, .. })) | Ok(Ok(HostMsg::Output { data: b, .. })) => {
                s.0.process(&b)
            }
            Ok(Ok(HostMsg::HistoryPage {
                data: b,
                snapshot: None,
                ..
            })) => s.0.process(&b),
            Ok(Ok(_)) => {}
        }
    }
    Ok(true)
}

async fn expect_attached(m: &mut MsgConn) -> u64 {
    match timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap() {
        HostMsg::Attached { session, .. } => session,
        other => panic!("expected Attached, got {other:?}"),
    }
}

#[tokio::test]
async fn session_survives_client_disconnect_and_can_be_reattached() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;

    // 第一次连接：新建会话并执行命令
    let mut a = connect(&stack, &client).await.unwrap();
    a.send(&ClientMsg::NewSession {
        tool: "sh".into(),
        cwd: None,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    let session = expect_attached(&mut a).await;
    let mut sa = Screen::new(24, 80);
    a.send(&ClientMsg::Input {
        session,
        data: b"echo hi-$((6*7))\n".to_vec(),
    })
    .await
    .unwrap();
    assert!(
        read_until(&mut a, &mut sa, 10, |s| s.text().contains("hi-42"))
            .await
            .unwrap(),
        "{}",
        sa.text()
    );

    // 不发 Detach，直接断开（模拟手机锁屏或掉线）
    drop(a);
    tokio::time::sleep(Duration::from_millis(500)).await;

    // 第二次连接：会话仍在，重新挂接得到整屏
    let mut b = connect(&stack, &client).await.unwrap();
    b.send(&ClientMsg::ListSessions).await.unwrap();
    match timeout(T, b.recv::<HostMsg>()).await.unwrap().unwrap() {
        HostMsg::Sessions(list) => {
            assert_eq!(list.len(), 1);
            assert!(list[0].running && list[0].id == session, "{list:?}");
        }
        other => panic!("{other:?}"),
    }
    b.send(&ClientMsg::Attach {
        session,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    expect_attached(&mut b).await;
    let mut sb = Screen::new(24, 80);
    assert!(
        read_until(&mut b, &mut sb, 10, |s| s.text().contains("hi-42"))
            .await
            .unwrap(),
        "快照应还原先前输出：{}",
        sb.text()
    );

    b.send(&ClientMsg::Input {
        session,
        data: b"echo again-$((1+1))\n".to_vec(),
    })
    .await
    .unwrap();
    assert!(
        read_until(&mut b, &mut sb, 10, |s| s.text().contains("again-2"))
            .await
            .unwrap(),
        "{}",
        sb.text()
    );
}

/// 滚动历史补取（0.2.0 #8）：断开期间的输出在重挂时作为历史补发，手机能向上翻到。
#[tokio::test]
async fn scrollback_history_is_replayed_on_reattach() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;

    // 新建会话，输出一个标记
    let mut a = connect(&stack, &client).await.unwrap();
    a.send(&ClientMsg::NewSession {
        tool: "sh".into(),
        cwd: None,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    let session = expect_attached(&mut a).await;
    let mut sa = Screen::new(24, 80);
    a.send(&ClientMsg::Input {
        session,
        data: b"echo history-marker-$((6*7))\n".to_vec(),
    })
    .await
    .unwrap();
    assert!(
        read_until(&mut a, &mut sa, 10, |s| s
            .text()
            .contains("history-marker-42"))
        .await
        .unwrap(),
        "{}",
        sa.text()
    );

    // 断开（模拟手机锁屏），期间的输出累积进滚动历史
    drop(a);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // 重挂：协议 10.3 起先收到最近历史窗口（HistoryPage，snapshot 为 None），然后 Attached + Snapshot
    let mut b = connect(&stack, &client).await.unwrap();
    b.send(&ClientMsg::Attach {
        session,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    expect_attached(&mut b).await;
    // 收集重挂后收到的消息，验证最近历史窗口含标记
    let mut saw_history_with_marker = false;
    let mut got_snapshot = false;
    let end = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < end && !(saw_history_with_marker && got_snapshot) {
        let left = end.saturating_duration_since(tokio::time::Instant::now());
        match timeout(left, b.recv::<HostMsg>()).await {
            Ok(Ok(HostMsg::HistoryPage {
                data,
                snapshot: None,
                ..
            })) => {
                let text = String::from_utf8_lossy(&data);
                if text.contains("history-marker-42") {
                    saw_history_with_marker = true;
                }
            }
            Ok(Ok(HostMsg::Snapshot { .. })) => got_snapshot = true,
            Ok(Ok(HostMsg::Output { data, .. })) => {
                let text = String::from_utf8_lossy(&data);
                if text.contains("history-marker-42") {
                    saw_history_with_marker = true;
                }
            }
            Ok(Ok(_)) => {}
            Ok(Err(e)) => panic!("{e:#}"),
            Err(_) => break,
        }
    }
    assert!(saw_history_with_marker, "重挂时应补发含标记的滚动历史");
    assert!(got_snapshot, "重挂时应收到快照");
}

/// 协议 10.3：挂接只发最近窗口，更早的滚动历史用 LoadHistory 翻页拉取，且每页与上一页首尾相接。
#[tokio::test]
async fn scrollback_history_is_paged_on_demand() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut a = connect(&stack, &client).await.unwrap();
    a.send(&ClientMsg::NewSession {
        tool: "big".into(),
        cwd: None,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    let session = expect_attached(&mut a).await;
    // 等 big 输出完（480 行 × 290 列 ≈ 140 KB，明显超过 64 KiB 窗口）
    let mut seen = 0usize;
    let end = tokio::time::Instant::now() + Duration::from_secs(20);
    while seen < 139_000 && tokio::time::Instant::now() < end {
        let left = end.saturating_duration_since(tokio::time::Instant::now());
        match timeout(left, a.recv::<HostMsg>()).await {
            Ok(Ok(HostMsg::HistoryPage { data, .. } | HostMsg::Output { data, .. })) => {
                seen += data.len();
            }
            Ok(Ok(_)) => {}
            Ok(Err(e)) => panic!("{e:#}"),
            Err(_) => break,
        }
    }
    assert!(seen >= 139_000, "等待 big 输出超时（已收到 {seen} 字节）");
    drop(a); // 断开连接，会话继续运行

    // 重新挂接：只补发最近窗口，并标记还有更早的历史
    let mut b = connect(&stack, &client).await.unwrap();
    b.send(&ClientMsg::Attach {
        session,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    assert_eq!(expect_attached(&mut b).await, session);
    let (mut start, mut has_more, first_len) =
        match timeout(T, b.recv::<HostMsg>()).await.unwrap().unwrap() {
            HostMsg::HistoryPage {
                start,
                data,
                has_more,
                snapshot: None,
                ..
            } => (start, has_more, data.len()),
            other => panic!("挂接后应先收到最近历史窗口，实际 {other:?}"),
        };
    assert!(
        first_len > 0 && first_len <= HISTORY_WINDOW_BYTES,
        "首个窗口只应带最近 {HISTORY_WINDOW_BYTES} 字节，实际 {first_len}"
    );
    assert!(has_more, "约 140 KB 输出应还有更早的历史可拉");
    assert!(start > 0);
    match timeout(T, b.recv::<HostMsg>()).await.unwrap().unwrap() {
        HostMsg::Snapshot { .. } => {}
        other => panic!("历史窗口后应是快照，实际 {other:?}"),
    }

    // 一路向前翻页：每页都附带一份当时快照，数据与上一页首尾相接，直到最早的字节
    let mut total = first_len;
    let mut pages = 1;
    while has_more {
        b.send(&ClientMsg::LoadHistory {
            session,
            before: start,
            max_bytes: 32 * 1024,
        })
        .await
        .unwrap();
        let (page_start, page_len, page_more) = loop {
            match timeout(T, b.recv::<HostMsg>()).await.unwrap().unwrap() {
                HostMsg::HistoryPage {
                    start,
                    data,
                    has_more,
                    snapshot: Some(snap),
                    ..
                } => {
                    assert!(!snap.is_empty(), "翻页应答应附带当时的整屏快照");
                    break (start, data.len(), has_more);
                }
                HostMsg::Output { .. } => {}
                other => panic!("翻页时收到意外消息 {other:?}"),
            }
        };
        assert_eq!(
            page_start + page_len as u64,
            start,
            "翻页数据必须与上一页首尾相接"
        );
        assert!(page_len > 0 && page_len <= 32 * 1024);
        start = page_start;
        has_more = page_more;
        total += page_len;
        pages += 1;
        assert!(pages < 20, "分页没有收敛");
    }
    assert_eq!(start, 0, "应能一路翻到最早的字节");
    assert!(
        total > 139_000,
        "拼起来应覆盖 big 的全部输出，实际 {total} 字节"
    );
}

#[tokio::test]
async fn input_addressed_to_a_session_we_left_never_reaches_the_new_one() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = connect(&stack, &client).await.unwrap();
    m.send(&ClientMsg::NewSession {
        tool: "sh".into(),
        cwd: None,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    let a = expect_attached(&mut m).await;
    let mut screen = Screen::new(24, 80);
    // 切到第二个会话 B：先摘掉 A
    m.send(&ClientMsg::Detach { session: Some(a) })
        .await
        .unwrap();
    m.send(&ClientMsg::NewSession {
        tool: "sh".into(),
        cwd: None,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    let b = loop {
        // 第一个会话的快照、输出还在路上，跳过它们直到第二个会话的 Attached
        if let HostMsg::Attached { session, .. } =
            timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap()
        {
            break session;
        }
    };
    assert_ne!(a, b);
    // 还对着 A 敲的字（切换前发出、迟到到达）：A 已经摘除，必须丢弃
    m.send(&ClientMsg::Input {
        session: a,
        data: b"echo STALE-$((6*7))\n".to_vec(),
    })
    .await
    .unwrap();
    m.send(&ClientMsg::Input {
        session: b,
        data: b"echo FRESH-$((6*7))\n".to_vec(),
    })
    .await
    .unwrap();
    assert!(
        read_until(&mut m, &mut screen, 10, |s| s.text().contains("FRESH-42"))
            .await
            .unwrap(),
        "{}",
        screen.text()
    );
    assert!(
        !screen.text().contains("STALE-42"),
        "给旧会话的输入不能写进新会话：{}",
        screen.text()
    );
}

/// 一条连接同时挂两个会话（AI 栏和底部 Shell）：各自的输出带各自的会话号，输入互不串。
#[tokio::test]
async fn two_sessions_attached_on_one_connection_stay_apart() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = connect(&stack, &client).await.unwrap();
    let mut ids = Vec::new();
    for _ in 0..2 {
        m.send(&ClientMsg::NewSession {
            tool: "sh".into(),
            cwd: None,
            rows: 24,
            cols: 80,
        })
        .await
        .unwrap();
        ids.push(loop {
            if let HostMsg::Attached { session, .. } =
                timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap()
            {
                break session;
            }
        });
    }
    for (id, word) in [(ids[0], "one"), (ids[1], "two")] {
        m.send(&ClientMsg::Input {
            session: id,
            data: format!("echo {word}-$((40+2))\n").into_bytes(),
        })
        .await
        .unwrap();
    }
    let mut screens = [Screen::new(24, 80), Screen::new(24, 80)];
    let done = |s: &[Screen; 2]| s[0].text().contains("one-42") && s[1].text().contains("two-42");
    while !done(&screens) {
        match timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap() {
            HostMsg::Snapshot { session, data } | HostMsg::Output { session, data } => {
                let i = ids.iter().position(|x| *x == session).unwrap();
                screens[i].0.process(&data);
            }
            _ => {}
        }
    }
    assert!(
        !screens[0].text().contains("two-42"),
        "{}",
        screens[0].text()
    );
    assert!(
        !screens[1].text().contains("one-42"),
        "{}",
        screens[1].text()
    );
}

/// 行列为 0 的挂接只取画面：会话尺寸不变，应答带回当前尺寸。远程端同步整屏靠它，
/// 否则一份过时的尺寸会把别的端刚改的尺寸改回去。
#[tokio::test]
async fn attaching_with_a_zero_size_keeps_the_session_size() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = connect(&stack, &client).await.unwrap();
    m.send(&ClientMsg::NewSession {
        tool: "sh".into(),
        cwd: None,
        rows: 16,
        cols: 42,
    })
    .await
    .unwrap();
    let session = expect_attached(&mut m).await;
    m.send(&ClientMsg::Attach {
        session,
        rows: 0,
        cols: 0,
    })
    .await
    .unwrap();
    let size = loop {
        if let HostMsg::Attached { rows, cols, .. } =
            timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap()
        {
            break (rows, cols);
        }
    };
    assert_eq!(size, (16, 42));
}

#[tokio::test]
async fn unlisted_device_is_rejected() {
    let allowed = Identity::generate().unwrap();
    let stranger = Identity::generate().unwrap();
    let stack = start(&[&allowed]).await;
    assert!(
        connect(&stack, &stranger).await.is_err(),
        "未在白名单的设备必须被拒绝"
    );
    assert!(connect(&stack, &allowed).await.is_ok());
}

#[tokio::test]
async fn bad_requests_get_errors_not_crashes() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = connect(&stack, &client).await.unwrap();

    m.send(&ClientMsg::NewSession {
        tool: "rm-rf".into(),
        cwd: None,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    assert_eq!(
        m.recv::<HostMsg>().await.unwrap(),
        HostMsg::SwitchFailed("unknown tool".into())
    );

    m.send(&ClientMsg::NewSession {
        tool: "sh".into(),
        cwd: Some("/definitely/not/here".into()),
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    assert_eq!(
        m.recv::<HostMsg>().await.unwrap(),
        HostMsg::SwitchFailed("cwd is not an existing directory".into())
    );

    // 没挂接的会话的输入静默丢弃：不回错误，免得迟到的输入把别的请求的状态清掉
    m.send(&ClientMsg::Input {
        session: 1,
        data: b"x".to_vec(),
    })
    .await
    .unwrap();

    m.send(&ClientMsg::Attach {
        session: 999,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    assert_eq!(
        m.recv::<HostMsg>().await.unwrap(),
        HostMsg::SwitchFailed("no such session".into())
    );

    m.send(&ClientMsg::Hello {
        version: PROTO_VERSION,
    })
    .await
    .unwrap();
    assert_eq!(
        m.recv::<HostMsg>().await.unwrap(),
        HostMsg::Error("duplicate Hello".into())
    );

    m.send(&ClientMsg::ListTools).await.unwrap();
    match m.recv::<HostMsg>().await.unwrap() {
        HostMsg::Tools(t) => {
            assert!(t.contains(&"sh".to_string()) && !t.contains(&"rm-rf".to_string()))
        }
        other => panic!("{other:?}"),
    }
}

/// 大版本不同才拒绝。
#[tokio::test]
async fn another_major_protocol_version_is_refused() {
    refused(9).await;
    refused(1100).await;
}

/// 同一大版本：旧客户端拿回自己的版本号（它要求完全一致），更新的客户端拿到宿主机的版本。
#[tokio::test]
async fn the_same_major_version_is_served_at_the_lower_minor() {
    for (offer, agreed) in [(10, 10), (11, 11), (PROTO_VERSION + 1, PROTO_VERSION)] {
        let client = Identity::generate().unwrap();
        let stack = start(&[&client]).await;
        let mut m = handshake(&stack, &client, offer).await;
        assert_eq!(
            timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap(),
            HostMsg::Hello { version: agreed }
        );
        m.send(&ClientMsg::ListTools).await.unwrap();
        assert!(matches!(
            timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap(),
            HostMsg::Tools(_)
        ));
    }
}

async fn refused(version: u16) {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = handshake(&stack, &client, version).await;
    match timeout(T, m.recv::<HostMsg>()).await.unwrap() {
        Ok(HostMsg::Error(_)) | Err(_) => {}
        other => panic!("版本不符必须被拒绝：{other:?}"),
    }
}

/// 手工走握手，发送指定版本号。
async fn handshake(stack: &Stack, client: &Identity, version: u16) -> MsgConn {
    let mut link = Link::connect(&stack.url, client, None).await.unwrap();
    link.tx
        .send(Frame::new(FrameType::Route, 0, stack.host_pub.clone()))
        .await
        .unwrap();
    let opened = loop {
        let f = timeout(T, link.rx.recv()).await.unwrap().unwrap();
        if f.ftype == FrameType::ConnOpen {
            break f;
        }
    };
    let conn = Conn::opened(opened, link.tx.clone(), link.rx).unwrap();
    let mut m = MsgConn::new(e2e::initiate(conn, client, &stack.host_pub).await.unwrap());
    m.send(&ClientMsg::Hello { version }).await.unwrap();
    m
}

#[tokio::test(flavor = "multi_thread")]
async fn an_uploaded_image_lands_in_a_host_file_and_bad_data_is_refused_by_id() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = connect(&stack, &client).await.unwrap();
    // 1×1 的合法 PNG
    let png = hex::decode(concat!(
        "89504e470d0a1a0a0000000d4948445200000001000000010806000000",
        "1f15c4890000000d4944415478da63fcffff3f030008fc02fe712f12ca",
        "0000000049454e44ae426082"
    ))
    .unwrap();
    async fn reply(m: &mut MsgConn) -> (u64, Result<String, String>) {
        timeout(Duration::from_secs(20), async {
            loop {
                if let HostMsg::ImageUploaded { id, result } = m.recv().await.unwrap() {
                    return (id, result);
                }
            }
        })
        .await
        .expect("no upload reply")
    }
    m.send(&ClientMsg::UploadImage {
        id: 1,
        data: png.clone(),
    })
    .await
    .unwrap();
    let (id, path) = reply(&mut m).await;
    let path = std::path::PathBuf::from(path.expect("upload failed"));
    assert_eq!(id, 1);
    assert_eq!(std::fs::read(&path).unwrap(), png);
    std::fs::remove_file(path).unwrap();

    m.send(&ClientMsg::UploadImage {
        id: 2,
        data: b"not an image".to_vec(),
    })
    .await
    .unwrap();
    let (id, result) = reply(&mut m).await;
    assert_eq!(id, 2);
    assert!(result.is_err());
}

#[tokio::test]
async fn kill_is_reported_as_exit() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = connect(&stack, &client).await.unwrap();
    m.send(&ClientMsg::NewSession {
        tool: "sh".into(),
        cwd: None,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    let session = expect_attached(&mut m).await;
    m.send(&ClientMsg::Kill { session }).await.unwrap();
    let got = timeout(T, async {
        loop {
            if let HostMsg::Exited { session: s, .. } = m.recv::<HostMsg>().await.unwrap() {
                return s;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(got, session);
}

#[tokio::test]
async fn killing_a_detached_session_pushes_a_finished_session_list() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = connect(&stack, &client).await.unwrap();
    m.send(&ClientMsg::NewSession {
        tool: "sh".into(),
        cwd: None,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    let session = expect_attached(&mut m).await;
    m.send(&ClientMsg::Detach { session: None }).await.unwrap();
    timeout(T, async {
        while m.recv::<HostMsg>().await.unwrap() != HostMsg::Detached {}
    })
    .await
    .expect("应收到 Detached");
    m.send(&ClientMsg::Kill { session }).await.unwrap();
    timeout(T, async {
        loop {
            match m.recv::<HostMsg>().await.unwrap() {
                HostMsg::Sessions(list) if list.iter().any(|s| s.id == session && !s.running) => {
                    break;
                }
                HostMsg::Error(e) => panic!("结束会话失败：{e}"),
                _ => {}
            }
        }
    })
    .await
    .expect("未手动刷新时也应收到结束后的会话列表");
}

/// 最坏的对手：程序忽略 SIGHUP 且不读输入（内核缓冲写满，写线程卡在 write_all 上）。
/// 这时同一条连接上仍要能：收到输出、回答别的请求、让 Kill 生效并收到退出事件；退出后再输入有明确的错误。
#[tokio::test]
async fn a_program_that_ignores_hangup_and_never_reads_cannot_wedge_the_connection() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = connect(&stack, &client).await.unwrap();
    m.send(&ClientMsg::NewSession {
        tool: "deaf".into(),
        cwd: None,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    let session = expect_attached(&mut m).await;
    let mut screen = Screen::new(24, 80);
    assert!(
        read_until(&mut m, &mut screen, 10, |s| s.text().contains("RAW-READY"))
            .await
            .unwrap(),
        "{}",
        screen.text()
    );

    // 往不读输入的程序里灌：缓冲写满后，宿主机要回“不接受输入”而不是卡住
    let chunk = vec![b'x'; 8192];
    for _ in 0..600 {
        m.send(&ClientMsg::Input {
            session,
            data: chunk.clone(),
        })
        .await
        .unwrap();
    }
    // 压力之下连接仍然在响应：别的请求照常得到回答
    m.send(&ClientMsg::ListSessions).await.unwrap();
    let mut refused = 0;
    let answered = timeout(Duration::from_secs(10), async {
        loop {
            match m.recv::<HostMsg>().await.unwrap() {
                HostMsg::Sessions(list) => return list,
                HostMsg::Error(e) if e.contains("not accepting input") => refused += 1,
                // 这段时间里到达的输出也要收进屏幕（后面断言“输入堵塞期间输出照常送到”要看得到它）
                HostMsg::Output { data: b, .. } | HostMsg::Snapshot { data: b, .. } => {
                    screen.0.process(&b)
                }
                _ => {}
            }
        }
    })
    .await
    .expect("输入积压时连接没有响应别的请求");
    assert!(
        answered.iter().any(|i| i.id == session && i.running),
        "{answered:?}"
    );
    // 输入还堵着的时候，程序之后才产生的输出照样送到（输出通道不受输入堵塞影响）
    assert!(
        read_until(&mut m, &mut screen, 15, |s| s
            .text()
            .contains("LATE-OUTPUT"))
        .await
        .unwrap(),
        "输入堵塞期间收不到新的输出：{}",
        screen.text()
    );

    // Kill：SIGHUP 被忽略，宿主机要在宽限期后强制结束，并把退出事件送到
    m.send(&ClientMsg::Kill { session }).await.unwrap();
    let exited = timeout(Duration::from_secs(15), async {
        loop {
            match m.recv::<HostMsg>().await.unwrap() {
                HostMsg::Exited { session: s, .. } => return s,
                HostMsg::Error(e) if e.contains("not accepting input") => refused += 1,
                HostMsg::Output { data: b, .. } | HostMsg::Snapshot { data: b, .. } => {
                    screen.0.process(&b)
                }
                _ => {}
            }
        }
    })
    .await
    .expect("忽略 SIGHUP 的程序没有被结束");
    assert_eq!(exited, session);
    assert!(
        refused > 0,
        "缓冲写满后，宿主机应当明确拒绝输入，而不是无限排队"
    );

    // 退出之后：列表里是已结束；再给它的输入被丢弃（宿主机已不再挂着它），连接照常可用
    m.send(&ClientMsg::Input {
        session,
        data: b"x".to_vec(),
    })
    .await
    .unwrap();
    m.send(&ClientMsg::ListSessions).await.unwrap();
    let listed = timeout(Duration::from_secs(10), async {
        loop {
            if let HostMsg::Sessions(list) = m.recv::<HostMsg>().await.unwrap() {
                return list;
            }
        }
    })
    .await
    .expect("退出后连接没有响应");
    assert!(
        listed.iter().any(|i| i.id == session && !i.running),
        "{listed:?}"
    );
}

/// 带编号的 git 请求：每个编号恰好一条应答（成功或失败，队列满被拒收时也是），应答带回同一个编号，
/// 内容种类与请求一致。客户端靠编号把应答对上请求，不再假设“按序到达”。
#[tokio::test]
async fn every_numbered_git_request_gets_exactly_one_answer_even_when_the_queue_is_full() {
    let root = std::env::temp_dir().join(format!("rd-e2e-gitq-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q"]);
    std::fs::write(root.join("a.txt"), "a\n").unwrap();
    let client = Identity::generate().unwrap();
    let (stack, _state) = start_full(&[&client], vec![root.clone()]).await;
    let mut m = connect(&stack, &client).await.unwrap();
    let list = ask_projects_full(&mut m).await;
    let id = list[0].id.clone();

    // 一口气发 200 个（编号 1..=200，状态与 diff 交替）：队列只有 32 格，多出来的会被拒收，
    // 但每个编号都要有且只有一条应答
    let total: u64 = 200;
    let mut sent: HashMap<u64, bool> = HashMap::new(); // 编号 → 是不是 diff
    for i in 1..=total {
        let diff = i % 2 == 0;
        sent.insert(i, diff);
        let req = if diff {
            ProjectRequest::DiffHead {
                project: id.clone(),
                path: Some("a.txt".into()),
            }
        } else {
            ProjectRequest::Status {
                project: id.clone(),
            }
        };
        m.send(&ClientMsg::ProjectReq { id: i, req }).await.unwrap();
    }
    let mut answered: HashMap<u64, ProjectResult> = HashMap::new();
    let all = timeout(Duration::from_secs(60), async {
        while (answered.len() as u64) < total {
            match m.recv::<HostMsg>().await.unwrap() {
                HostMsg::ProjectReply { id, result } => {
                    assert!(
                        answered.insert(id, result).is_none(),
                        "编号 {id} 被应答了两次"
                    );
                }
                HostMsg::Error(e) => {
                    panic!("git 请求被拒收也必须用带编号的应答，不能是无法对号的 Error：{e}")
                }
                _ => {}
            }
        }
    })
    .await;
    assert!(all.is_ok(), "应答数不够：{} / {total}", answered.len());
    let (mut ok, mut refused) = (0, 0);
    for (i, diff) in &sent {
        match &answered[i] {
            ProjectResult::Status(t) => {
                assert!(!diff, "编号 {i} 请求的是 diff，却收到状态");
                assert!(t.contains("a.txt"), "{t}");
                ok += 1;
            }
            ProjectResult::Diff { text, .. } => {
                assert!(*diff, "编号 {i} 请求的是状态，却收到 diff");
                assert!(text.contains("a.txt"), "{text}");
                ok += 1;
            }
            ProjectResult::Failed(e) => {
                assert!(e.contains("too many pending"), "{e}");
                refused += 1;
            }
            other => panic!("编号 {i}：{other:?}"),
        }
    }
    assert!(refused > 0, "队列应当满过，否则没有测到拒收路径");
    assert!(ok > 0, "至少要有一部分被正常处理");
    // 不会多出应答
    assert!(
        timeout(Duration::from_millis(500), async {
            loop {
                if matches!(
                    m.recv::<HostMsg>().await.unwrap(),
                    HostMsg::ProjectReply { .. }
                ) {
                    return;
                }
            }
        })
        .await
        .is_err(),
        "出现了多余的 git 应答"
    );
    std::fs::remove_dir_all(root).unwrap();
}

/// 带编号的请求失败（项目不存在、路径越界）：应答是同一个编号的 `Failed`，原因里不泄露宿主机的绝对路径。
#[tokio::test]
async fn numbered_git_requests_that_fail_say_so_under_their_own_id() {
    let root = std::env::temp_dir().join(format!("rd-e2e-gitf-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q"]);
    let client = Identity::generate().unwrap();
    let (stack, _state) = start_full(&[&client], vec![root.clone()]).await;
    let mut m = connect(&stack, &client).await.unwrap();
    let list = ask_projects_full(&mut m).await;
    let id = list[0].id.clone();
    let root_s = root.display().to_string();
    let bad = [
        (
            11,
            ProjectRequest::Status {
                project: "0:not-a-repo".into(),
            },
        ),
        (
            12,
            ProjectRequest::DiffHead {
                project: "no-such".into(),
                path: None,
            },
        ),
        (
            13,
            ProjectRequest::DiffHead {
                project: id.clone(),
                path: Some("../outside.txt".into()),
            },
        ),
        (
            14,
            ProjectRequest::DiffHead {
                project: id.clone(),
                path: Some(".env".into()),
            },
        ),
    ];
    for (n, req) in bad {
        m.send(&ClientMsg::ProjectReq { id: n, req }).await.unwrap();
        loop {
            match timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap() {
                HostMsg::ProjectReply { id: got, result } => {
                    assert_eq!(got, n);
                    match result {
                        ProjectResult::Failed(e) => {
                            assert!(!e.contains(&root_s), "错误信息泄露了绝对路径：{e}")
                        }
                        other => panic!("请求 {n} 应当失败：{other:?}"),
                    }
                    break;
                }
                HostMsg::Error(e) => panic!("{n} 号请求失败必须是带编号的 ProjectReply：{e}"),
                _ => {}
            }
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn resize_reaches_the_remote_program() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = connect(&stack, &client).await.unwrap();
    m.send(&ClientMsg::NewSession {
        tool: "sh".into(),
        cwd: None,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    let session = expect_attached(&mut m).await;
    let mut s = Screen::new(24, 80);
    m.send(&ClientMsg::Resize {
        session,
        rows: 33,
        cols: 111,
    })
    .await
    .unwrap();
    m.send(&ClientMsg::Input {
        session,
        data: b"stty size\n".to_vec(),
    })
    .await
    .unwrap();
    assert!(
        read_until(&mut m, &mut s, 10, |s| s.text().contains("33 111"))
            .await
            .unwrap(),
        "{}",
        s.text()
    );
}

#[tokio::test]
async fn snapshot_larger_than_one_noise_chunk_is_reassembled() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;

    let mut a = connect(&stack, &client).await.unwrap();
    a.send(&ClientMsg::NewSession {
        tool: "big".into(),
        cwd: None,
        rows: 500,
        cols: 300,
    })
    .await
    .unwrap();
    let session = expect_attached(&mut a).await;
    let mut sa = Screen::new(500, 300);
    let last = format!("{:0290}", 479);
    assert!(
        read_until(&mut a, &mut sa, 15, |s| s.text().contains(&last))
            .await
            .unwrap()
    );
    drop(a);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // 重新挂接：快照本身就超过 64KB，必须跨多个 Noise 分片重组
    let mut b = connect(&stack, &client).await.unwrap();
    b.send(&ClientMsg::Attach {
        session,
        rows: 500,
        cols: 300,
    })
    .await
    .unwrap();
    expect_attached(&mut b).await;
    // 重挂时会先补发滚动历史：协议 10.3 走 HistoryPage 窗口，旧行为走 Output；跳过它们等到 Snapshot
    let snap = loop {
        match timeout(T, b.recv::<HostMsg>()).await.unwrap().unwrap() {
            HostMsg::Snapshot { data: s, .. } => break s,
            HostMsg::Output { data: _, .. } => continue,
            HostMsg::HistoryPage { snapshot: None, .. } => continue,
            other => panic!("{other:?}"),
        }
    };
    assert!(
        snap.len() > 100_000,
        "快照应超过一个分片，实际 {} 字节",
        snap.len()
    );
    let mut sb = Screen::new(500, 300);
    sb.0.process(&snap);
    assert!(sb.text().contains(&last));
}

#[tokio::test]
async fn slow_client_under_flood_recovers_by_reconnecting() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;

    let mut a = connect(&stack, &client).await.unwrap();
    a.send(&ClientMsg::NewSession {
        tool: "flood".into(),
        cwd: None,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    let session = expect_attached(&mut a).await;

    // 故意不读，让洪流把队列塞满；server 会关闭这条慢连接，而不是丢帧导致 Noise 失步
    tokio::time::sleep(Duration::from_secs(3)).await;
    let mut sa = Screen::new(24, 80);
    let r = read_until(&mut a, &mut sa, 20, |s| s.text().contains("END-MARK")).await;
    // 两种合法结局：全部读完，或连接已被关闭（读到错误）
    match &r {
        Ok(true) => {
            eprintln!("PATH=read-all");
            return;
        }
        Ok(false) => eprintln!("PATH=timeout-without-error"),
        Err(e) => eprintln!("PATH=connection-closed ({e:#})"),
    }
    drop(a);

    // 重连并重新挂接：会话与最新画面都在
    let mut b = connect(&stack, &client).await.unwrap();
    b.send(&ClientMsg::Attach {
        session,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    expect_attached(&mut b).await;
    let mut sb = Screen::new(24, 80);
    assert!(
        read_until(&mut b, &mut sb, 30, |s| s.text().contains("END-MARK"))
            .await
            .unwrap(),
        "{}",
        sb.text()
    );
}

// ---------------- 项目、文件与 git ----------------

fn git(dir: &std::path::Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

async fn ask(m: &mut MsgConn, q: ClientMsg) -> HostMsg {
    m.send(&q).await.unwrap();
    timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap()
}

/// 项目列表现在是两段式：先立刻返回骨架（git 信息为空），后台补齐后再推一条完整的。
/// 这个辅助发 `ListProjects` 并等待**第二条**（后台补全的完整列表），返回它。
/// 用于验证 git 项目功能的测试；只关心项目能否被发现、能否跑的测试用 [`ask`] 收骨架即可。
async fn ask_projects_full(m: &mut MsgConn) -> Vec<rd_core::proto::ProjectInfo> {
    m.send(&ClientMsg::ListProjects).await.unwrap();
    let end = tokio::time::Instant::now() + Duration::from_secs(30);
    let mut count = 0;
    loop {
        let left = end.saturating_duration_since(tokio::time::Instant::now());
        let msg = timeout(left, m.recv::<HostMsg>()).await.unwrap().unwrap();
        if let HostMsg::Projects(list) = msg {
            count += 1;
            if count >= 2 {
                return list;
            }
        }
    }
}

#[tokio::test]
async fn projects_files_and_git_end_to_end_and_hostile_inputs_are_refused() {
    let root = std::env::temp_dir().join(format!("rd-e2e-root-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let proj = root.join("proj");
    std::fs::create_dir_all(proj.join("src")).unwrap();
    std::fs::create_dir_all(root.join("not-a-repo")).unwrap();
    std::fs::write(proj.join("README.md"), "hello\n").unwrap();
    std::fs::write(proj.join("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(proj.join(".env"), "TOKEN=abc\n").unwrap();
    std::fs::write(root.join("outside.txt"), "outside\n").unwrap();
    std::fs::write(proj.join(".gitignore"), ".env\n").unwrap(); // 真实项目里 .env 通常被忽略
    git(&proj, &["init", "-q", "-b", "main"]);
    git(&proj, &["add", ".gitignore", "README.md", "src"]);
    git(&proj, &["commit", "-q", "-m", "first commit"]);

    let client = Identity::generate().unwrap();
    let canon_root = root.canonicalize().unwrap();
    let (stack, _state) = start_full(&[&client], vec![proj.canonicalize().unwrap()]).await;
    let mut m = connect(&stack, &client).await.unwrap();

    // 项目列表：只有 git 仓库，且客户端看不到绝对路径。等后台补齐 git 信息后的完整列表。
    let list = ask_projects_full(&mut m).await;
    assert_eq!(list.len(), 1);
    let p = &list[0];
    assert_eq!(
        (
            p.name.as_str(),
            p.rel_path.as_str(),
            p.branch.as_deref(),
            p.dirty
        ),
        ("proj", ".", Some("main"), false)
    );
    assert!(p.last_commit.as_deref().unwrap().ends_with("first commit"));
    assert!(
        !p.id.contains(canon_root.to_str().unwrap()),
        "项目 ID 不得包含绝对路径"
    );
    let id = p.id.clone();

    // 目录与文件
    let HostMsg::Dir { entries, .. } = ask(
        &mut m,
        ClientMsg::ListDir {
            project: id.clone(),
            path: "".into(),
        },
    )
    .await
    else {
        panic!()
    };
    let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["src", ".gitignore", "README.md"],
        "目录在前；.env 与 .git 被隐藏"
    );
    let HostMsg::File {
        data,
        binary,
        truncated,
        ..
    } = ask(
        &mut m,
        ClientMsg::ReadFile {
            project: id.clone(),
            path: "src/main.rs".into(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(
        (data.as_slice(), binary, truncated),
        (&b"fn main() {}\n"[..], false, false)
    );

    // 改动后的状态与 diff
    std::fs::write(proj.join("README.md"), "hello\nworld\n").unwrap();
    let HostMsg::ProjectReply {
        result: ProjectResult::Status(text),
        ..
    } = ask(&mut m, status(&id)).await
    else {
        panic!()
    };
    assert!(text.contains("README.md"), "{text}");
    let HostMsg::ProjectReply {
        result: ProjectResult::Diff { text, .. },
        ..
    } = ask(&mut m, diff(&id, "README.md")).await
    else {
        panic!()
    };
    assert!(text.contains("+world"), "{text}");

    // 在项目目录里启动会话
    m.send(&ClientMsg::NewSessionInProject {
        tool: "sh".into(),
        project: id.clone(),
        rows: 24,
        cols: 120,
    })
    .await
    .unwrap();
    let session = expect_attached(&mut m).await;
    let mut screen = Screen::new(24, 120);
    m.send(&ClientMsg::Input {
        session,
        data: b"pwd\n".to_vec(),
    })
    .await
    .unwrap();
    let want = proj.canonicalize().unwrap().display().to_string();
    assert!(
        read_until(&mut m, &mut screen, 10, |s| s.text().contains(&want))
            .await
            .unwrap(),
        "{}",
        screen.text()
    );
    m.send(&ClientMsg::Detach { session: None }).await.unwrap();
    // 发出 Detach 时仍有终端输出在途，所以读到 Detached 为止
    timeout(T, async {
        while m.recv::<HostMsg>().await.unwrap() != HostMsg::Detached {}
    })
    .await
    .expect("应收到 Detached");

    // 恶意输入：都必须返回错误，且错误文字里不泄露宿主机的绝对路径
    let root_s = canon_root.to_str().unwrap().to_string();
    let hostile = vec![
        ClientMsg::ReadFile {
            project: id.clone(),
            path: ".env".into(),
        },
        ClientMsg::ReadFile {
            project: id.clone(),
            path: "../outside.txt".into(),
        },
        ClientMsg::ReadFile {
            project: id.clone(),
            path: format!("{root_s}/outside.txt"),
        },
        ClientMsg::ReadFile {
            project: id.clone(),
            path: "/etc/passwd".into(),
        },
        ClientMsg::ReadFile {
            project: id.clone(),
            path: ".git/config".into(),
        },
        ClientMsg::ListDir {
            project: id.clone(),
            path: "..".into(),
        },
        ClientMsg::ListDir {
            project: id.clone(),
            path: "src/../..".into(),
        },
        diff(&id, "../outside.txt"),
        diff(&id, ".env"),
        ClientMsg::ListDir {
            project: "0:../".into(),
            path: "".into(),
        },
        ClientMsg::ListDir {
            project: "0:not-a-repo".into(),
            path: "".into(),
        },
        ClientMsg::ListDir {
            project: "5:proj".into(),
            path: "".into(),
        },
        ClientMsg::ListDir {
            project: format!("0:{root_s}"),
            path: "".into(),
        },
        status("0:not-a-repo"),
        ClientMsg::NewSessionInProject {
            tool: "sh".into(),
            project: "0:not-a-repo".into(),
            rows: 24,
            cols: 80,
        },
        ClientMsg::NewSessionInProject {
            tool: "sh".into(),
            project: "0:..".into(),
            rows: 24,
            cols: 80,
        },
    ];
    for q in hostile {
        match (ask(&mut m, q.clone()).await, &q) {
            // 项目请求的失败带着请求的编号回来，客户端据此对上号
            (
                HostMsg::ProjectReply {
                    id,
                    result: ProjectResult::Failed(message),
                },
                ClientMsg::ProjectReq { id: want, .. },
            ) => {
                assert_eq!(id, *want, "{q:?}");
                assert!(
                    !message.contains(&root_s),
                    "错误信息泄露了绝对路径：{message}（请求 {q:?}）"
                );
            }
            (HostMsg::Error(e) | HostMsg::SwitchFailed(e), ClientMsg::ProjectReq { .. }) => {
                panic!("项目请求失败必须用带编号的应答：{q:?} -> {e}")
            }
            (HostMsg::Error(e) | HostMsg::SwitchFailed(e), _) => assert!(
                !e.contains(&root_s),
                "错误信息泄露了绝对路径：{e}（请求 {q:?}）"
            ),
            (other, _) => panic!("恶意请求必须被拒绝：{q:?} -> {other:?}"),
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn opened_and_closed_projects_take_effect_without_restarting_the_host() {
    let root = std::env::temp_dir().join(format!("rd-e2e-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let a = root.join("a");
    let b = root.join("b");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::write(a.join("a.txt"), "a\n").unwrap();
    std::fs::write(b.join("b.txt"), "b\n").unwrap();
    let client = Identity::generate().unwrap();
    let (stack, state) = start_full(&[&client], vec![a.canonicalize().unwrap()]).await;
    let mut m = connect(&stack, &client).await.unwrap();

    let list = ask_projects_full(&mut m).await;
    assert_eq!(list.len(), 1);
    let id_a = list[0].id.clone();

    // 运行中的宿主机直接打开新目录：无需重启，手机立刻能看到
    let p_b = state.projects.open(&b).unwrap();
    let list = ask_projects_full(&mut m).await;
    assert_eq!(list.len(), 2);
    assert!(list.iter().any(|p| p.id == p_b.id && p.name == "b"));
    let HostMsg::File { data, .. } = ask(
        &mut m,
        ClientMsg::ReadFile {
            project: p_b.id.clone(),
            path: "b.txt".into(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(data, b"b\n");

    // 关闭项目后远端不再可见，旧 ID 的文件与目录请求被拒绝
    assert!(state.projects.remove(&id_a).is_some());
    let list = ask_projects_full(&mut m).await;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, p_b.id);
    assert!(matches!(
        ask(
            &mut m,
            ClientMsg::ReadFile {
                project: id_a,
                path: "a.txt".into()
            }
        )
        .await,
        HostMsg::Error(_)
    ));
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn mobile_can_list_and_run_discovered_git_projects_without_host_opening_them() {
    let root = std::env::temp_dir().join(format!("rd-e2e-discover-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let scan_root = root.join("scan");
    let repo_dir = scan_root.join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::write(repo_dir.join("README.md"), "discovered\n").unwrap();
    git(&repo_dir, &["init", "-q", "-b", "main"]);
    git(&repo_dir, &["add", "README.md"]);
    git(&repo_dir, &["commit", "-q", "-m", "init"]);

    let client = Identity::generate().unwrap();
    let (stack, state) = start_full(&[&client], vec![]).await;
    state
        .projects
        .set_discovery_roots(vec![scan_root.canonicalize().unwrap()]);
    let mut m = connect(&stack, &client).await.unwrap();

    let list = ask_projects_full(&mut m).await;
    assert_eq!(
        list.len(),
        1,
        "宿主机没有显式打开任何项目，但手机仍能看到发现根目录下的 git 项目"
    );
    let p = &list[0];
    assert_eq!(
        (p.name.as_str(), p.rel_path.as_str(), p.branch.as_deref()),
        ("repo", "repo", Some("main"))
    );
    assert!(
        p.id.starts_with("d:"),
        "发现项目使用 d: 前缀的不透明 ID：{}",
        p.id
    );
    let id = p.id.clone();

    let HostMsg::File { data, .. } = ask(
        &mut m,
        ClientMsg::ReadFile {
            project: id.clone(),
            path: "README.md".into(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(data, b"discovered\n");

    m.send(&ClientMsg::NewSessionInProject {
        tool: "sh".into(),
        project: id,
        rows: 24,
        cols: 120,
    })
    .await
    .unwrap();
    let session = expect_attached(&mut m).await;
    let mut screen = Screen::new(24, 120);
    m.send(&ClientMsg::Input {
        session,
        data: b"pwd\n".to_vec(),
    })
    .await
    .unwrap();
    let want = repo_dir.canonicalize().unwrap().display().to_string();
    assert!(
        read_until(&mut m, &mut screen, 10, |s| s.text().contains(&want))
            .await
            .unwrap(),
        "{}",
        screen.text()
    );
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn without_configured_roots_no_projects_are_visible() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = connect(&stack, &client).await.unwrap();
    // 没有配置任何项目：骨架与后台补全的完整列表都是空
    assert!(ask_projects_full(&mut m).await.is_empty());
    assert!(matches!(
        ask(
            &mut m,
            ClientMsg::ListDir {
                project: "0:.".into(),
                path: "".into()
            }
        )
        .await,
        HostMsg::Error(_)
    ));
}

/// 项目列表是两段式：第一条是骨架（git 字段为空），第二条才是后台补齐的完整列表。
/// 这个测试在旧实现（一次返回完整列表）上会失败：旧实现只有一条消息，且 git 字段有值。
#[tokio::test]
async fn project_list_arrives_as_skeleton_then_filled() {
    let root = std::env::temp_dir().join(format!("rd-e2e-twostage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let proj = root.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("a.txt"), "a\n").unwrap();
    git(&proj, &["init", "-q", "-b", "main"]);
    git(&proj, &["add", "."]);
    git(&proj, &["commit", "-q", "-m", "init"]);

    let client = Identity::generate().unwrap();
    let (stack, _state) = start_full(&[&client], vec![proj.canonicalize().unwrap()]).await;
    let mut m = connect(&stack, &client).await.unwrap();

    // 第一条：骨架，git 字段为空
    m.send(&ClientMsg::ListProjects).await.unwrap();
    let first = timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap();
    let HostMsg::Projects(list) = &first else {
        panic!("expected Projects, got {first:?}")
    };
    assert_eq!(list.len(), 1);
    assert!(
        list[0].branch.is_none() && !list[0].dirty && list[0].last_commit.is_none(),
        "骨架的 git 字段应为空：{:?}",
        list[0]
    );

    // 第二条：后台补齐的完整列表，git 字段有值
    let second = timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap();
    let HostMsg::Projects(list) = &second else {
        panic!("expected second Projects, got {second:?}")
    };
    assert_eq!(list[0].branch.as_deref(), Some("main"));
    let _ = std::fs::remove_dir_all(&root);
}

/// 收干连接上的 `Projects`：连续 `quiet` 没有新消息就返回，按到达顺序给出每一份列表。
async fn drain_projects(m: &mut MsgConn, quiet: Duration) -> Vec<Vec<rd_core::proto::ProjectInfo>> {
    let mut out = Vec::new();
    while let Ok(Ok(msg)) = timeout(quiet, m.recv::<HostMsg>()).await {
        if let HostMsg::Projects(list) = msg {
            out.push(list);
        }
    }
    out
}

/// 连发多次 `ListProjects`：每连接只保留一个补全任务，新请求取消旧任务，
/// 所以完整列表（git 字段有值）的份数远少于请求数，且最后一条是完整列表。
/// 旧实现每个请求各起一个补全任务，会收到与请求数相同的完整列表。
#[tokio::test]
async fn repeated_list_projects_keeps_only_one_fill_running() {
    let root = std::env::temp_dir().join(format!("rd-e2e-fillonce-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let proj = root.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("f.txt"), "x\n").unwrap();
    git(&proj, &["init", "-q", "-b", "main"]);
    git(&proj, &["add", "."]);
    git(&proj, &["commit", "-q", "-m", "init"]);

    let client = Identity::generate().unwrap();
    let (stack, _state) = start_full(&[&client], vec![proj.canonicalize().unwrap()]).await;
    let mut m = connect(&stack, &client).await.unwrap();

    const N: usize = 40;
    for _ in 0..N {
        m.send(&ClientMsg::ListProjects).await.unwrap();
    }
    let lists = drain_projects(&mut m, Duration::from_millis(1500)).await;
    let fulls = lists
        .iter()
        .filter(|l| l.iter().any(|p| p.branch.is_some()))
        .count();
    assert!(
        fulls >= 1,
        "最后一次请求的补全必须完成：共收到 {} 份",
        lists.len()
    );
    assert!(
        fulls < N / 2,
        "{N} 次请求只应留下少量完整列表（旧任务被取消），实际 {fulls} 份"
    );
    assert!(
        lists
            .last()
            .is_some_and(|l| l.iter().any(|p| p.branch.is_some())),
        "最后一条必须是完整列表，不能被旧任务的骨架盖掉"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// 补全进行中关闭项目：关闭会取消还在跑的补全并推一份不含该项目的列表，
/// 最后一条 `Projects` 不能把已关闭的项目又推回来。
#[tokio::test]
async fn closing_a_project_during_fill_does_not_resurrect_it() {
    let root = std::env::temp_dir().join(format!("rd-e2e-closefill-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let a = root.join("a");
    let b = root.join("b");
    for d in [&a, &b] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("f.txt"), "x\n").unwrap();
        git(d, &["init", "-q", "-b", "main"]);
        git(d, &["add", "."]);
        git(d, &["commit", "-q", "-m", "init"]);
    }

    let client = Identity::generate().unwrap();
    let (stack, state) = start_full(
        &[&client],
        vec![a.canonicalize().unwrap(), b.canonicalize().unwrap()],
    )
    .await;
    let mut m = connect(&stack, &client).await.unwrap();
    let id_b = state
        .projects
        .list()
        .iter()
        .find(|p| p.name == "b")
        .unwrap()
        .id
        .clone();

    // 触发补全，随后经协议立刻关闭 b：CloseProject 会取消还在跑的补全，再推一份不含 b 的列表
    m.send(&ClientMsg::ListProjects).await.unwrap();
    m.send(&ClientMsg::CloseProject {
        project: id_b.clone(),
    })
    .await
    .unwrap();

    // 收干这条连接上的所有 Projects（安静 1.5 秒视为收完），最后一条不能含 b
    let lists = drain_projects(&mut m, Duration::from_millis(1500)).await;
    let last = lists.last().expect("关闭后至少要收到一份项目列表");
    assert!(
        last.iter().all(|p| p.id != id_b),
        "关闭后的最后一条列表不能含已关闭的项目：{:?}",
        last.iter().map(|p| &p.id).collect::<Vec<_>>()
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn markdown_can_be_read_edited_and_saved_over_the_wire_with_conflict_and_hostile_checks() {
    let root = std::env::temp_dir().join(format!("rd-e2e-md-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let proj = root.join("proj");
    std::fs::create_dir_all(proj.join("docs")).unwrap();
    std::fs::write(proj.join("docs/note.md"), "# 标题\n").unwrap();
    std::fs::write(proj.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(proj.join(".env"), "TOKEN=abc\n").unwrap();
    std::fs::write(root.join("outside.md"), "outside\n").unwrap();
    git(&proj, &["init", "-q", "-b", "main"]);
    git(&proj, &["add", "docs", "main.rs"]);
    git(&proj, &["commit", "-q", "-m", "init"]);

    let client = Identity::generate().unwrap();
    let canon_root = root.canonicalize().unwrap();
    let (stack, _state) = start_full(&[&client], vec![proj.canonicalize().unwrap()]).await;
    let mut m = connect(&stack, &client).await.unwrap();
    let list = ask_projects_full(&mut m).await;
    let id = list[0].id.clone();
    let write = |path: &str, text: &str, rev: &str| ClientMsg::ProjectReq {
        id: 9,
        req: ProjectRequest::WriteText {
            project: id.clone(),
            path: path.into(),
            data: text.as_bytes().to_vec(),
            base_rev: rev.into(),
        },
    };

    // 读：带 rev
    let HostMsg::File { rev, data, .. } = ask(
        &mut m,
        ClientMsg::ReadFile {
            project: id.clone(),
            path: "docs/note.md".into(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(data, "# 标题\n".as_bytes());
    assert_eq!(rev.len(), 64);

    // 写：成功后磁盘内容变了，并拿到新 rev；用新 rev 可以继续写
    let HostMsg::ProjectReply {
        result: ProjectResult::Written { rev: rev2 },
        ..
    } = ask(&mut m, write("docs/note.md", "# 标题\n\n新增一段\n", &rev)).await
    else {
        panic!("应写入成功")
    };
    assert_eq!(
        std::fs::read_to_string(proj.join("docs/note.md")).unwrap(),
        "# 标题\n\n新增一段\n"
    );
    assert_ne!(rev, rev2);
    let HostMsg::ProjectReply {
        result: ProjectResult::Written { rev: rev3 },
        ..
    } = ask(&mut m, write("docs/note.md", "第三版\n", &rev2)).await
    else {
        panic!()
    };

    // 冲突：电脑上有人改了，用旧 rev 保存被拒，文件保持别人的版本
    std::fs::write(proj.join("docs/note.md"), "在电脑上改的\n").unwrap();
    match ask(&mut m, write("docs/note.md", "手机上改的\n", &rev3)).await {
        HostMsg::ProjectReply {
            result: ProjectResult::Failed(e),
            ..
        } => assert!(e.starts_with("conflict"), "{e}"),
        other => panic!("应冲突：{other:?}"),
    }
    assert_eq!(
        std::fs::read_to_string(proj.join("docs/note.md")).unwrap(),
        "在电脑上改的\n"
    );

    // 恶意或不允许的写入：都必须报错，且不改动任何文件、不泄露绝对路径
    let root_s = canon_root.to_str().unwrap().to_string();
    let hostile = vec![
        write(".env", "pwned", "x"),
        write("../outside.md", "pwned", "x"),
        write(&format!("{root_s}/outside.md"), "pwned", "x"),
        write("/etc/hosts", "pwned", "x"),
        write(".git/notes.md", "pwned", "x"),
        write("docs/new.md", "pwned", "x"),
        write("docs", "pwned", "x"),
    ];
    for q in hostile {
        match ask(&mut m, q.clone()).await {
            HostMsg::ProjectReply {
                result: ProjectResult::Failed(e),
                ..
            } => assert!(
                !e.contains(&root_s),
                "错误信息泄露了绝对路径：{e}（请求 {q:?}）"
            ),
            other => panic!("必须被拒绝：{q:?} -> {other:?}"),
        }
    }
    assert_eq!(
        std::fs::read_to_string(proj.join(".env")).unwrap(),
        "TOKEN=abc\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("outside.md")).unwrap(),
        "outside\n"
    );
    assert!(!proj.join("docs/new.md").exists());
    let _ = std::fs::remove_dir_all(&root);
}

// ───────── 接管本机进程（docs/Session-Takeover.md §4）─────────

/// 在真实伪终端里启动一个“假 claude”：进程名是 `claude`，实际只是 sleep。
/// 不动用户真实的 claude：发现只认 pid 文件目录里登记过的进程。
fn spawn_fake_claude() -> (
    Box<dyn portable_pty::Child + Send + Sync>,
    Box<dyn portable_pty::MasterPty + Send>,
    u32,
) {
    use portable_pty::{native_pty_system, CommandBuilder, PtySize};
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    let mut cmd = CommandBuilder::new("/bin/bash");
    cmd.args(["-c", "exec -a claude sleep 120"]);
    let child = pair.slave.spawn_command(cmd).unwrap();
    drop(pair.slave);
    let pid = child.process_id().unwrap();
    (child, pair.master, pid)
}

#[tokio::test]
async fn takeover_a_real_process_over_the_full_stack() {
    use rd_core::proto::ExternalStatus;
    use rd_host::external::{External, RealSystem};

    let dir = std::env::temp_dir().join(format!("rdtk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();

    let wall_before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let (mut child, _master, pid) = spawn_fake_claude();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let wall_after = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;

    // claude 自己会写的 pid 文件；启动时间用墙上时钟，和 `ps` 的解析结果互相独立
    let sid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    std::fs::write(
        dir.join(format!("{pid}.json")),
        serde_json::json!({
            "pid": pid, "sessionId": sid, "cwd": work.to_string_lossy(), "kind": "interactive", "status": "idle",
            "startedAt": (wall_before + wall_after) / 2 * 1000
        })
        .to_string(),
    )
    .unwrap();

    // “claude” 的 resume 由 sh 假装：打印收到的参数，然后像交互程序一样等着
    let reg = ToolRegistry::from_tools([(
        "claude".to_string(),
        tool("sh", &["-c", "echo RESUMED \"$@\"; exec cat", "sh"], &[]),
    )]);
    let client = Identity::generate().unwrap();
    let host = Arc::new(Identity::generate().unwrap());
    let state = HostState::new(
        host,
        Arc::new(reg),
        rd_host::projects::ProjectRegistry::new(),
    )
    .with_auto_confirm(true)
    .with_external(External::new(
        Arc::new(RealSystem),
        Some(dir.clone()),
        Duration::from_secs(5),
    ));
    let url = start_stack("takeover", Limits::default(), state.clone(), &[&client]).await;
    let stack = Stack {
        url,
        host_pub: state.id.public.clone(),
    };
    let mut m = connect(&stack, &client).await.unwrap();

    // 发现
    m.send(&ClientMsg::ListExternal).await.unwrap();
    let info = match timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap() {
        HostMsg::External(v) => {
            let mine: Vec<_> = v.into_iter().filter(|i| i.pid == pid).collect();
            assert_eq!(mine.len(), 1, "{mine:?}");
            mine.into_iter().next().unwrap()
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(info.tool, "claude");
    assert_eq!(info.session_id.as_deref(), Some(sid));
    assert_eq!(info.status, ExternalStatus::Idle);
    assert!(info.confirmed && info.cwd == work.to_string_lossy());
    assert!(!info.tty.is_empty() && info.tty != "??");
    assert!(
        (wall_before - 2..=wall_after + 2).contains(&info.started),
        "ps 的启动时间应落在墙上时钟范围内：{} 不在 {wall_before}..{wall_after}",
        info.started
    );

    // 带着错误的启动时间（模拟 pid 被复用）：拒绝，且原进程不受影响
    m.send(&ClientMsg::Takeover {
        pid,
        started: info.started - 3600,
        force: false,
        rows: 24,
        cols: 80,
        tool: info.tool.clone(),
        cwd: info.cwd.clone(),
        session_id: sid.into(),
    })
    .await
    .unwrap();
    assert!(
        matches!(timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap(), HostMsg::SwitchFailed(e) if e.starts_with("not found"))
    );
    assert!(
        child.try_wait().unwrap().is_none(),
        "被拒绝的接管不能动原进程"
    );

    // 确认的是另一个会话（宿主机重新发现得到的和用户确认时看到的不一样）：在结束原进程之前拒绝
    m.send(&ClientMsg::Takeover {
        pid,
        started: info.started,
        force: true,
        rows: 24,
        cols: 80,
        tool: info.tool.clone(),
        cwd: info.cwd.clone(),
        session_id: "ffffffff-0000-0000-0000-000000000000".into(),
    })
    .await
    .unwrap();
    assert!(
        matches!(timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap(), HostMsg::SwitchFailed(e) if e.starts_with("changed"))
    );
    assert!(
        child.try_wait().unwrap().is_none(),
        "对象对不上的接管不能动原进程"
    );

    // 接管：带上用户确认时看到的对象
    m.send(&ClientMsg::Takeover {
        pid,
        started: info.started,
        force: false,
        rows: 24,
        cols: 80,
        tool: info.tool.clone(),
        cwd: info.cwd.clone(),
        session_id: sid.into(),
    })
    .await
    .unwrap();
    expect_attached(&mut m).await;
    let mut screen = Screen::new(24, 80);
    let want = format!("RESUMED --resume {sid}");
    assert!(
        read_until(&mut m, &mut screen, 10, |s| s.text().contains(&want))
            .await
            .unwrap(),
        "{}",
        screen.text()
    );

    // 原进程真的结束了，host 的会话列表里多了一个
    let end = tokio::time::Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        assert!(tokio::time::Instant::now() < end, "原进程应已被结束");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // 已被接管的进程不再出现；重复接管被拒绝
    m.send(&ClientMsg::ListExternal).await.unwrap();
    loop {
        // 其余是会话输出，跳过
        if let HostMsg::External(v) = timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap() {
            assert!(v.iter().all(|i| i.pid != pid), "{v:?}");
            break;
        }
    }
    m.send(&ClientMsg::Takeover {
        pid,
        started: info.started,
        force: false,
        rows: 24,
        cols: 80,
        tool: info.tool.clone(),
        cwd: info.cwd.clone(),
        session_id: sid.into(),
    })
    .await
    .unwrap();
    loop {
        if let HostMsg::SwitchFailed(e) = timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap() {
            assert!(e.starts_with("not found"), "{e}");
            break;
        }
    }
    let _ = child.kill();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 路线图 #16②：抓中继收到的全部终端流量，证明里面没有明文。真实中继、宿主机、PTY 与客户端。
/// `scripts/verify-relay-ciphertext.sh` 跑的就是它。
#[tokio::test]
async fn relay_sees_no_plaintext_of_a_real_terminal_session() {
    let client = Identity::generate().unwrap();
    let host = Arc::new(Identity::generate().unwrap());
    let state = HostState::new(
        host,
        Arc::new(registry()),
        rd_host::projects::ProjectRegistry::new(),
    )
    .with_auto_confirm(true);
    let (tx, mut tap) = tokio::sync::mpsc::unbounded_channel();
    let url = start_stack_tapped(
        "tap",
        Limits::default(),
        state.clone(),
        &[&client],
        Some(tx),
    )
    .await;
    let host_pub = state.id.public.clone();
    let stack = Stack { url, host_pub };

    let mut m = connect(&stack, &client).await.unwrap();
    m.send(&ClientMsg::NewSession {
        tool: "sh".into(),
        cwd: None,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    let session = expect_attached(&mut m).await;
    let mut screen = Screen::new(24, 80);
    // 两个方向都要查：输入（手机 → 宿主机）与只出现在输出里的计算结果（宿主机 → 手机）
    m.send(&ClientMsg::Input {
        session,
        data: b"echo TYPED-SECRET; echo OUT-$((111111*7))\n".to_vec(),
    })
    .await
    .unwrap();
    // 对照：客户端确实拿到了这些内容，否则“中继里找不到”什么也说明不了
    assert!(
        read_until(&mut m, &mut screen, 10, |s| s.text().contains("OUT-777777"))
            .await
            .unwrap()
    );

    let mut frames = Vec::new();
    while let Ok(p) = tap.try_recv() {
        frames.push(p);
    }
    let bytes: usize = frames.iter().map(Vec::len).sum();
    assert!(frames.len() >= 4 && bytes > 100, "没抓到流量");
    for secret in ["TYPED-SECRET", "OUT-777777"] {
        assert!(screen.text().contains(secret));
        assert!(
            !frames
                .iter()
                .any(|f| f.windows(secret.len()).any(|w| w == secret.as_bytes())),
            "中继看到了明文 {secret}"
        );
    }
    println!(
        "中继收到 {} 个数据帧、共 {bytes} 字节；客户端屏幕里的两段内容在其中均未出现明文。",
        frames.len()
    );
}

fn status(project: &str) -> ClientMsg {
    ClientMsg::ProjectReq {
        id: 1,
        req: ProjectRequest::Status {
            project: project.into(),
        },
    }
}

fn diff(project: &str, path: &str) -> ClientMsg {
    ClientMsg::ProjectReq {
        id: 2,
        req: ProjectRequest::DiffHead {
            project: project.into(),
            path: Some(path.into()),
        },
    }
}

/// 本地仓库当远端，不需要网络。
fn source_repo(tag: &str) -> (std::path::PathBuf, String) {
    let root = std::env::temp_dir().join(format!("rd-clone-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let origin = root.join("origin");
    std::fs::create_dir_all(&origin).unwrap();
    std::fs::create_dir_all(root.join("into")).unwrap();
    std::fs::write(origin.join("a.txt"), "hello").unwrap();
    for args in [
        &["init", "-q"][..],
        &["add", "a.txt"],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "x",
        ],
    ] {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(&origin)
            .status()
            .unwrap();
        assert!(ok.success(), "git {args:?}");
    }
    let url = format!("file://{}", origin.display());
    (root, url)
}

async fn clone_reply(
    m: &mut MsgConn,
    id: u64,
    source: &str,
    parent: &std::path::Path,
) -> Result<ClonedRepo, String> {
    m.send(&ClientMsg::CloneRepo {
        id,
        source: source.into(),
        parent: parent.to_string_lossy().into_owned(),
    })
    .await
    .unwrap();
    match timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap() {
        HostMsg::Cloned { id: got, result } => {
            assert_eq!(got, id);
            result
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clone_opens_a_project_and_a_failed_one_leaves_nothing_behind() {
    let (root, url) = source_repo("ok");
    let into = root.join("into");
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = connect(&stack, &client).await.unwrap();

    let cloned = clone_reply(&mut m, 1, &url, &into).await.unwrap();
    assert!(cloned.path.ends_with("origin") && !cloned.project.is_empty());
    assert_eq!(
        std::fs::read_to_string(into.join("origin/a.txt")).unwrap(),
        "hello"
    );

    // 目标已存在：拒绝，原目录不动
    assert!(clone_reply(&mut m, 2, &url, &into).await.is_err());
    assert!(into.join("origin/a.txt").exists());

    // 远端不存在：报错，不留下半个目录
    let missing = format!("file://{}/nothing", root.display());
    assert!(clone_reply(&mut m, 3, &missing, &into).await.is_err());
    assert!(!into.join("nothing").exists());

    assert!(clone_reply(&mut m, 4, "ext::sh -c id", &into)
        .await
        .is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clone_goes_on_after_the_client_disconnects() {
    let (root, url) = source_repo("gone");
    let target = root.join("into/origin/a.txt");
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = connect(&stack, &client).await.unwrap();
    m.send(&ClientMsg::CloneRepo {
        id: 1,
        source: url,
        parent: root.join("into").to_string_lossy().into_owned(),
    })
    .await
    .unwrap();
    // 一个后续请求的应答到了，说明宿主机已经收下克隆请求
    m.send(&ClientMsg::ListTools).await.unwrap();
    loop {
        if let HostMsg::Tools(_) = timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap() {
            break;
        }
    }
    m.close().await;
    timeout(T, async {
        while !target.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("断线后克隆没有完成");
    let _ = std::fs::remove_dir_all(root);
}
