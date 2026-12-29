//! 本机通道：经 Unix socket 挂接 host 的会话，与其他挂接者（如手机）共用同一个 PTY。
//! 对应 docs/Session-Takeover.md §3.4 的 B1–B6。
#![cfg(unix)]

use rd_core::proto::{ClientMsg, HostMsg, ProjectRequest, PROTO_VERSION};
use rd_host::{
    config::{Tool, ToolRegistry},
    local::{self, LocalConn},
    session::{SessionEvent, SessionManager},
};
use std::{
    collections::HashMap,
    os::{
        fd::AsFd,
        unix::fs::{symlink, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{net::UnixStream, time::timeout};

type Conn = LocalConn<UnixStream>;

/// 每个测试一个独立目录。路径要短：Unix socket 路径在 macOS 上不能超过 104 字节。
fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rdl-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn tool(program: &str, args: &[&str]) -> Tool {
    Tool {
        program: program.into(),
        args: args.iter().map(|s| s.to_string()).collect(),
        env: HashMap::new(),
    }
}

fn registry() -> Arc<ToolRegistry> {
    Arc::new(ToolRegistry::from_tools([
        ("cat".to_string(), tool("cat", &[])),
        ("exit3".to_string(), tool("sh", &["-c", "exit 3"])),
    ]))
}

/// 启动本机通道，返回 socket 路径与会话管理器（和远端通道共用的那一个）。
async fn start(tag: &str) -> (PathBuf, Arc<SessionManager>) {
    let sock = scratch(tag).join("d").join("host.sock");
    let mgr = Arc::new(SessionManager::new());
    let listener = local::bind(&sock).unwrap();
    tokio::spawn(local::serve(listener, mgr.clone(), registry()));
    (sock, mgr)
}

async fn connect(sock: &Path) -> Conn {
    let mut c = LocalConn::new(UnixStream::connect(sock).await.unwrap());
    c.send(&ClientMsg::Hello {
        version: PROTO_VERSION,
    })
    .await
    .unwrap();
    assert!(matches!(
        c.recv::<HostMsg>().await.unwrap(),
        HostMsg::Hello { .. }
    ));
    c
}

async fn recv(c: &mut Conn) -> HostMsg {
    timeout(Duration::from_secs(5), c.recv::<HostMsg>())
        .await
        .expect("timed out")
        .unwrap()
}

/// 一直读到收到的输出里包含 `needle`；Snapshot 与 Output 都计入。
async fn read_until(c: &mut Conn, needle: &str) -> String {
    let mut text = String::new();
    while !text.contains(needle) {
        match recv(c).await {
            HostMsg::Snapshot { data: b, .. } | HostMsg::Output { data: b, .. } => {
                text.push_str(&String::from_utf8_lossy(&b))
            }
            HostMsg::Exited { .. } => panic!("session exited early, got {text:?}"),
            _ => {}
        }
    }
    text
}

async fn new_cat(c: &mut Conn) -> u64 {
    c.send(&ClientMsg::NewSession {
        tool: "cat".into(),
        cwd: None,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    match recv(c).await {
        HostMsg::Attached { session, .. } => {
            assert!(matches!(recv(c).await, HostMsg::Snapshot { .. }));
            session
        }
        other => panic!("expected Attached, got {other:?}"),
    }
}

#[tokio::test]
async fn b1_local_and_other_attachers_see_the_same_session() {
    let (sock, mgr) = start("b1").await;
    let mut a = connect(&sock).await;
    let id = new_cat(&mut a).await;

    // 另一个本机终端挂接：列表里能看到，且挂接数为 1（a）
    let mut b = connect(&sock).await;
    b.send(&ClientMsg::ListSessions).await.unwrap();
    match recv(&mut b).await {
        HostMsg::Sessions(list) => assert!(
            list.iter()
                .any(|s| s.id == id && s.running && s.attached == 1),
            "{list:?}"
        ),
        other => panic!("{other:?}"),
    }
    b.send(&ClientMsg::Attach {
        session: id,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    assert!(matches!(recv(&mut b).await, HostMsg::Attached { session, .. } if session == id));
    assert!(matches!(recv(&mut b).await, HostMsg::Snapshot { .. }));

    // 模拟手机：直接走 host 内部的 SessionManager（远端通道用的就是它），同样挂在这个会话上
    let mut phone = mgr
        .get(id)
        .expect("session visible to the remote side")
        .attach(24, 80)
        .unwrap();

    // 本机 a 打字，三边都能看到
    a.send(&ClientMsg::Input {
        session: id,
        data: b"ping\n".to_vec(),
    })
    .await
    .unwrap();
    read_until(&mut a, "ping").await;
    read_until(&mut b, "ping").await;
    let mut seen = String::new();
    while !seen.contains("ping") {
        match timeout(Duration::from_secs(5), phone.events.recv())
            .await
            .unwrap()
        {
            Some(SessionEvent::Output(o)) => seen.push_str(&String::from_utf8_lossy(&o)),
            other => panic!("{other:?}"),
        }
    }

    // 手机一侧输入，本机也能看到
    mgr.get(id).unwrap().write_input(b"from-phone\n").unwrap();
    read_until(&mut a, "from-phone").await;
}

#[tokio::test]
async fn b2_closing_the_local_terminal_keeps_the_session_running() {
    let (sock, mgr) = start("b2").await;
    let mut a = connect(&sock).await;
    let id = new_cat(&mut a).await;
    drop(a); // 模拟关闭终端窗口
    tokio::time::sleep(Duration::from_millis(300)).await;

    let s = mgr.get(id).unwrap();
    assert!(s.is_running());
    assert_eq!(s.info().attached, 0, "断开后订阅应被摘除");

    let mut b = connect(&sock).await;
    b.send(&ClientMsg::Attach {
        session: id,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    assert!(matches!(recv(&mut b).await, HostMsg::Attached { .. }));
    b.send(&ClientMsg::Input {
        session: id,
        data: b"again\n".to_vec(),
    })
    .await
    .unwrap();
    read_until(&mut b, "again").await;
}

#[tokio::test]
async fn b3_detach_then_attach_restores_the_screen() {
    let (sock, _mgr) = start("b3").await;
    let mut a = connect(&sock).await;
    let id = new_cat(&mut a).await;
    a.send(&ClientMsg::Input {
        session: id,
        data: b"remember-me\n".to_vec(),
    })
    .await
    .unwrap();
    read_until(&mut a, "remember-me").await;
    a.send(&ClientMsg::Detach { session: None }).await.unwrap();
    loop {
        if matches!(recv(&mut a).await, HostMsg::Detached) {
            break;
        }
    }

    let mut b = connect(&sock).await;
    b.send(&ClientMsg::Attach {
        session: id,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    assert!(matches!(recv(&mut b).await, HostMsg::Attached { .. }));
    match recv(&mut b).await {
        HostMsg::Snapshot { data: s, .. } => {
            assert!(String::from_utf8_lossy(&s).contains("remember-me"))
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn exit_code_is_reported() {
    let (sock, _mgr) = start("exit").await;
    let mut a = connect(&sock).await;
    a.send(&ClientMsg::NewSession {
        tool: "exit3".into(),
        cwd: None,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    loop {
        match recv(&mut a).await {
            HostMsg::Exited { code, .. } => {
                assert_eq!(code, Some(3));
                break;
            }
            HostMsg::Error(e) => panic!("{e}"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn b6_unknown_tool_and_remote_only_messages_are_rejected() {
    let (sock, mgr) = start("b6").await;
    let mut a = connect(&sock).await;

    a.send(&ClientMsg::NewSession {
        tool: "rm".into(),
        cwd: None,
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    assert!(matches!(recv(&mut a).await, HostMsg::Error(e) if e == "unknown tool"));

    a.send(&ClientMsg::NewSession {
        tool: "cat".into(),
        cwd: Some("/definitely/not/here".into()),
        rows: 24,
        cols: 80,
    })
    .await
    .unwrap();
    assert!(matches!(recv(&mut a).await, HostMsg::Error(e) if e.contains("cwd")));

    for m in [
        ClientMsg::ListProjects,
        ClientMsg::ReadFile {
            project: "0:x".into(),
            path: "a".into(),
        },
        ClientMsg::ProjectReq {
            id: 1,
            req: ProjectRequest::Status {
                project: "0:x".into(),
            },
        },
        ClientMsg::NewSessionInProject {
            tool: "cat".into(),
            project: "0:x".into(),
            rows: 24,
            cols: 80,
        },
    ] {
        a.send(&m).await.unwrap();
        assert!(
            matches!(recv(&mut a).await, HostMsg::Error(e) if e.contains("not available")),
            "{m:?}"
        );
    }
    assert!(mgr.list().is_empty(), "被拒绝的请求不能创建会话");
}

#[tokio::test]
async fn bad_hello_is_rejected() {
    let (sock, _mgr) = start("hello").await;
    let mut c = LocalConn::new(UnixStream::connect(&sock).await.unwrap());
    c.send(&ClientMsg::Hello {
        version: PROTO_VERSION + 1,
    })
    .await
    .unwrap();
    assert!(matches!(recv(&mut c).await, HostMsg::Error(_)));
}

#[tokio::test]
async fn b4_bind_creates_private_dir_and_socket() {
    let base = scratch("b4a");
    let sock = base.join("d").join("host.sock");
    let _l = local::bind(&sock).unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(sock.parent().unwrap()), 0o700);
    assert_eq!(mode(&sock), 0o600);
}

#[tokio::test]
async fn b4_bind_refuses_unsafe_locations() {
    // 目录对组或其他人开放
    let base = scratch("b4b");
    let open = base.join("open");
    std::fs::create_dir(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
    let e = local::bind(&open.join("host.sock")).unwrap_err();
    assert!(format!("{e:#}").contains("700"), "{e:#}");

    // 目录是符号链接
    let real = base.join("real");
    std::fs::create_dir(&real).unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o700)).unwrap();
    let link = base.join("link");
    symlink(&real, &link).unwrap();
    assert!(local::bind(&link.join("host.sock")).is_err());

    // 目标位置已有普通文件：不覆盖
    let dir = base.join("ok");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(dir.join("host.sock"), b"precious").unwrap();
    assert!(local::bind(&dir.join("host.sock")).is_err());
    assert_eq!(std::fs::read(dir.join("host.sock")).unwrap(), b"precious");
}

#[tokio::test]
async fn bind_does_not_steal_from_a_live_host_but_cleans_a_stale_socket() {
    let base = scratch("stale");
    let sock = base.join("d").join("host.sock");
    let live = local::bind(&sock).unwrap();
    let e = local::bind(&sock).unwrap_err();
    assert!(format!("{e:#}").contains("已有 host"), "{e:#}");

    // 并行测试启动子进程时，子进程在 exec 之前持有监听描述符的副本：原监听器关了也还连得上。
    // 这里直接造一个副本，让这种情况每次都出现
    let copy = live.as_fd().try_clone_to_owned().unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        drop(copy);
    });

    drop(live); // 监听器关闭后 socket 文件仍在，等最后一个副本也关掉就没有人在监听了
    timeout(Duration::from_secs(10), async {
        while UnixStream::connect(&sock).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("old listener never went away");
    release.join().unwrap();
    assert!(sock.exists());
    let _again = local::bind(&sock).expect("stale socket should be replaced");
}
