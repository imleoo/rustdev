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
    proto::{ClientMsg, HostMsg, MsgConn, PROTO_VERSION},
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
        env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>(),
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
            "flood".to_string(),
            tool("sh", &["-c", "yes abcdefghij | head -c 6000000; echo; echo END-MARK; sleep 60"], &[]),
        ),
    ])
}

/// 启动真实 server 与 host，并把 `clients` 都登记进宿主机所在的账号；没有列出的设备会被拒绝。
async fn start(clients: &[&Identity]) -> Stack {
    start_full(clients, vec![]).await.0
}

async fn start_full(clients: &[&Identity], projects: Vec<std::path::PathBuf>) -> (Stack, Arc<HostState>) {
    let host = Arc::new(Identity::generate().unwrap());
    let state = HostState::new(host, Arc::new(registry()), rd_host::projects::ProjectRegistry::from_dirs(&projects));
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
        Screen(vt100::Parser::new(rows.try_into().unwrap(), cols.try_into().unwrap(), 0))
    }
    fn text(&self) -> String {
        self.0.screen().contents()
    }
}

/// 读消息并应用到屏幕，直到条件满足。返回遇到的最后一条非屏幕消息（如 Exited/Error）以便断言。
async fn read_until(m: &mut MsgConn, s: &mut Screen, secs: u64, done: impl Fn(&Screen) -> bool) -> Result<bool> {
    let end = tokio::time::Instant::now() + Duration::from_secs(secs);
    while !done(s) {
        let left = end.saturating_duration_since(tokio::time::Instant::now());
        match timeout(left, m.recv::<HostMsg>()).await {
            Err(_) => return Ok(false),
            Ok(Err(e)) => return Err(e),
            Ok(Ok(HostMsg::Snapshot(b))) | Ok(Ok(HostMsg::Output(b))) => s.0.process(&b),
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
    a.send(&ClientMsg::NewSession { tool: "sh".into(), cwd: None, rows: 24, cols: 80 }).await.unwrap();
    let session = expect_attached(&mut a).await;
    let mut sa = Screen::new(24, 80);
    a.send(&ClientMsg::Input(b"echo hi-$((6*7))\n".to_vec())).await.unwrap();
    assert!(read_until(&mut a, &mut sa, 10, |s| s.text().contains("hi-42")).await.unwrap(), "{}", sa.text());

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
    b.send(&ClientMsg::Attach { session, rows: 24, cols: 80 }).await.unwrap();
    expect_attached(&mut b).await;
    let mut sb = Screen::new(24, 80);
    assert!(read_until(&mut b, &mut sb, 10, |s| s.text().contains("hi-42")).await.unwrap(), "快照应还原先前输出：{}", sb.text());

    b.send(&ClientMsg::Input(b"echo again-$((1+1))\n".to_vec())).await.unwrap();
    assert!(read_until(&mut b, &mut sb, 10, |s| s.text().contains("again-2")).await.unwrap(), "{}", sb.text());
}

#[tokio::test]
async fn unlisted_device_is_rejected() {
    let allowed = Identity::generate().unwrap();
    let stranger = Identity::generate().unwrap();
    let stack = start(&[&allowed]).await;
    assert!(connect(&stack, &stranger).await.is_err(), "未在白名单的设备必须被拒绝");
    assert!(connect(&stack, &allowed).await.is_ok());
}

#[tokio::test]
async fn bad_requests_get_errors_not_crashes() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = connect(&stack, &client).await.unwrap();

    m.send(&ClientMsg::NewSession { tool: "rm-rf".into(), cwd: None, rows: 24, cols: 80 }).await.unwrap();
    assert_eq!(m.recv::<HostMsg>().await.unwrap(), HostMsg::Error("unknown tool".into()));

    m.send(&ClientMsg::NewSession { tool: "sh".into(), cwd: Some("/definitely/not/here".into()), rows: 24, cols: 80 })
        .await
        .unwrap();
    assert_eq!(m.recv::<HostMsg>().await.unwrap(), HostMsg::Error("cwd is not an existing directory".into()));

    m.send(&ClientMsg::Input(b"x".to_vec())).await.unwrap();
    assert_eq!(m.recv::<HostMsg>().await.unwrap(), HostMsg::Error("not attached".into()));

    m.send(&ClientMsg::Attach { session: 999, rows: 24, cols: 80 }).await.unwrap();
    assert_eq!(m.recv::<HostMsg>().await.unwrap(), HostMsg::Error("no such session".into()));

    m.send(&ClientMsg::Hello { version: PROTO_VERSION }).await.unwrap();
    assert_eq!(m.recv::<HostMsg>().await.unwrap(), HostMsg::Error("duplicate Hello".into()));

    m.send(&ClientMsg::ListTools).await.unwrap();
    match m.recv::<HostMsg>().await.unwrap() {
        HostMsg::Tools(t) => assert!(t.contains(&"sh".to_string()) && !t.contains(&"rm-rf".to_string())),
        other => panic!("{other:?}"),
    }
}

/// 手机端还停在版本 4：宿主机照常接受，并按对方的版本回应（对方只认自己编译进去的版本号）。
#[tokio::test]
async fn a_version_4_client_is_still_accepted_and_gets_its_own_version_back() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut link = Link::connect(&stack.url, &client, None).await.unwrap();
    link.tx.send(Frame::new(FrameType::Route, 0, stack.host_pub.clone())).await.unwrap();
    let opened = loop {
        let f = timeout(T, link.rx.recv()).await.unwrap().unwrap();
        if f.ftype == FrameType::ConnOpen {
            break f;
        }
    };
    let conn = Conn::opened(opened, link.tx.clone(), link.rx).unwrap();
    let mut m = MsgConn::new(e2e::initiate(conn, &client, &stack.host_pub).await.unwrap());
    m.send(&ClientMsg::Hello { version: rd_core::proto::MIN_PROTO_VERSION }).await.unwrap();
    assert_eq!(timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap(), HostMsg::Hello { version: rd_core::proto::MIN_PROTO_VERSION });
    m.send(&ClientMsg::ListTools).await.unwrap();
    assert!(matches!(timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap(), HostMsg::Tools(_)));
}

#[tokio::test]
async fn wrong_protocol_version_is_refused() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    // 手工走握手，发送错误版本
    let mut link = Link::connect(&stack.url, &client, None).await.unwrap();
    link.tx.send(Frame::new(FrameType::Route, 0, stack.host_pub.clone())).await.unwrap();
    let opened = loop {
        let f = timeout(T, link.rx.recv()).await.unwrap().unwrap();
        if f.ftype == FrameType::ConnOpen {
            break f;
        }
    };
    let conn = Conn::opened(opened, link.tx.clone(), link.rx).unwrap();
    let mut m = MsgConn::new(e2e::initiate(conn, &client, &stack.host_pub).await.unwrap());
    m.send(&ClientMsg::Hello { version: PROTO_VERSION + 1 }).await.unwrap();
    match timeout(T, m.recv::<HostMsg>()).await.unwrap() {
        Ok(HostMsg::Error(_)) | Err(_) => {}
        other => panic!("版本不符必须被拒绝：{other:?}"),
    }
}

#[tokio::test]
async fn kill_is_reported_as_exit() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = connect(&stack, &client).await.unwrap();
    m.send(&ClientMsg::NewSession { tool: "sh".into(), cwd: None, rows: 24, cols: 80 }).await.unwrap();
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
async fn resize_reaches_the_remote_program() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = connect(&stack, &client).await.unwrap();
    m.send(&ClientMsg::NewSession { tool: "sh".into(), cwd: None, rows: 24, cols: 80 }).await.unwrap();
    expect_attached(&mut m).await;
    let mut s = Screen::new(24, 80);
    m.send(&ClientMsg::Resize { rows: 33, cols: 111 }).await.unwrap();
    m.send(&ClientMsg::Input(b"stty size\n".to_vec())).await.unwrap();
    assert!(read_until(&mut m, &mut s, 10, |s| s.text().contains("33 111")).await.unwrap(), "{}", s.text());
}

#[tokio::test]
async fn snapshot_larger_than_one_noise_chunk_is_reassembled() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;

    let mut a = connect(&stack, &client).await.unwrap();
    a.send(&ClientMsg::NewSession { tool: "big".into(), cwd: None, rows: 500, cols: 300 }).await.unwrap();
    let session = expect_attached(&mut a).await;
    let mut sa = Screen::new(500, 300);
    let last = format!("{:0290}", 479);
    assert!(read_until(&mut a, &mut sa, 15, |s| s.text().contains(&last)).await.unwrap());
    drop(a);
    tokio::time::sleep(Duration::from_millis(300)).await;

    // 重新挂接：快照本身就超过 64KB，必须跨多个 Noise 分片重组
    let mut b = connect(&stack, &client).await.unwrap();
    b.send(&ClientMsg::Attach { session, rows: 500, cols: 300 }).await.unwrap();
    expect_attached(&mut b).await;
    let snap = match timeout(T, b.recv::<HostMsg>()).await.unwrap().unwrap() {
        HostMsg::Snapshot(s) => s,
        other => panic!("{other:?}"),
    };
    assert!(snap.len() > 100_000, "快照应超过一个分片，实际 {} 字节", snap.len());
    let mut sb = Screen::new(500, 300);
    sb.0.process(&snap);
    assert!(sb.text().contains(&last));
}

#[tokio::test]
async fn slow_client_under_flood_recovers_by_reconnecting() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;

    let mut a = connect(&stack, &client).await.unwrap();
    a.send(&ClientMsg::NewSession { tool: "flood".into(), cwd: None, rows: 24, cols: 80 }).await.unwrap();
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
    b.send(&ClientMsg::Attach { session, rows: 24, cols: 80 }).await.unwrap();
    expect_attached(&mut b).await;
    let mut sb = Screen::new(24, 80);
    assert!(read_until(&mut b, &mut sb, 30, |s| s.text().contains("END-MARK")).await.unwrap(), "{}", sb.text());
}


// ---------------- 项目、文件与 git ----------------

fn git(dir: &std::path::Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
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

    // 项目列表：只有 git 仓库，且客户端看不到绝对路径
    let HostMsg::Projects(list) = ask(&mut m, ClientMsg::ListProjects).await else { panic!("expected Projects") };
    assert_eq!(list.len(), 1);
    let p = &list[0];
    assert_eq!((p.name.as_str(), p.rel_path.as_str(), p.branch.as_deref(), p.dirty), ("proj", ".", Some("main"), false));
    assert!(p.last_commit.as_deref().unwrap().ends_with("first commit"));
    assert!(!p.id.contains(canon_root.to_str().unwrap()), "项目 ID 不得包含绝对路径");
    let id = p.id.clone();

    // 目录与文件
    let HostMsg::Dir { entries, .. } = ask(&mut m, ClientMsg::ListDir { project: id.clone(), path: "".into() }).await else { panic!() };
    let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["src", ".gitignore", "README.md"], "目录在前；.env 与 .git 被隐藏");
    let HostMsg::File { data, binary, truncated, .. } = ask(&mut m, ClientMsg::ReadFile { project: id.clone(), path: "src/main.rs".into() }).await else { panic!() };
    assert_eq!((data.as_slice(), binary, truncated), (&b"fn main() {}\n"[..], false, false));

    // 改动后的状态与 diff
    std::fs::write(proj.join("README.md"), "hello\nworld\n").unwrap();
    let HostMsg::GitStatus { text, .. } = ask(&mut m, ClientMsg::GitStatus { project: id.clone() }).await else { panic!() };
    assert!(text.contains("README.md"), "{text}");
    let HostMsg::GitDiff { text, .. } = ask(&mut m, ClientMsg::GitDiff { project: id.clone(), path: Some("README.md".into()) }).await else { panic!() };
    assert!(text.contains("+world"), "{text}");

    // 在项目目录里启动会话
    m.send(&ClientMsg::NewSessionInProject { tool: "sh".into(), project: id.clone(), rows: 24, cols: 120 }).await.unwrap();
    expect_attached(&mut m).await;
    let mut screen = Screen::new(24, 120);
    m.send(&ClientMsg::Input(b"pwd\n".to_vec())).await.unwrap();
    let want = proj.canonicalize().unwrap().display().to_string();
    assert!(read_until(&mut m, &mut screen, 10, |s| s.text().contains(&want)).await.unwrap(), "{}", screen.text());
    m.send(&ClientMsg::Detach).await.unwrap();
    // 发出 Detach 时仍有终端输出在途，所以读到 Detached 为止
    timeout(T, async {
        while m.recv::<HostMsg>().await.unwrap() != HostMsg::Detached {}
    })
    .await
    .expect("应收到 Detached");

    // 恶意输入：都必须返回错误，且错误文字里不泄露宿主机的绝对路径
    let root_s = canon_root.to_str().unwrap().to_string();
    let hostile = vec![
        ClientMsg::ReadFile { project: id.clone(), path: ".env".into() },
        ClientMsg::ReadFile { project: id.clone(), path: "../outside.txt".into() },
        ClientMsg::ReadFile { project: id.clone(), path: format!("{root_s}/outside.txt") },
        ClientMsg::ReadFile { project: id.clone(), path: "/etc/passwd".into() },
        ClientMsg::ReadFile { project: id.clone(), path: ".git/config".into() },
        ClientMsg::ListDir { project: id.clone(), path: "..".into() },
        ClientMsg::ListDir { project: id.clone(), path: "src/../..".into() },
        ClientMsg::GitDiff { project: id.clone(), path: Some("../outside.txt".into()) },
        ClientMsg::GitDiff { project: id.clone(), path: Some(".env".into()) },
        ClientMsg::ListDir { project: "0:../".into(), path: "".into() },
        ClientMsg::ListDir { project: "0:not-a-repo".into(), path: "".into() },
        ClientMsg::ListDir { project: "5:proj".into(), path: "".into() },
        ClientMsg::ListDir { project: format!("0:{root_s}"), path: "".into() },
        ClientMsg::GitStatus { project: "0:not-a-repo".into() },
        ClientMsg::NewSessionInProject { tool: "sh".into(), project: "0:not-a-repo".into(), rows: 24, cols: 80 },
        ClientMsg::NewSessionInProject { tool: "sh".into(), project: "0:..".into(), rows: 24, cols: 80 },
    ];
    for q in hostile {
        match ask(&mut m, q.clone()).await {
            HostMsg::Error(e) => assert!(!e.contains(&root_s), "错误信息泄露了绝对路径：{e}（请求 {q:?}）"),
            other => panic!("恶意请求必须被拒绝：{q:?} -> {other:?}"),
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

    let HostMsg::Projects(list) = ask(&mut m, ClientMsg::ListProjects).await else { panic!("expected Projects") };
    assert_eq!(list.len(), 1);
    let id_a = list[0].id.clone();

    // 运行中的宿主机直接打开新目录：无需重启，手机立刻能看到
    let p_b = state.projects.open(&b).unwrap();
    let HostMsg::Projects(list) = ask(&mut m, ClientMsg::ListProjects).await else { panic!("expected Projects") };
    assert_eq!(list.len(), 2);
    assert!(list.iter().any(|p| p.id == p_b.id && p.name == "b"));
    let HostMsg::File { data, .. } = ask(&mut m, ClientMsg::ReadFile { project: p_b.id.clone(), path: "b.txt".into() }).await else { panic!() };
    assert_eq!(data, b"b\n");

    // 关闭项目后远端不再可见，旧 ID 的文件与目录请求被拒绝
    assert!(state.projects.remove(&id_a).is_some());
    let HostMsg::Projects(list) = ask(&mut m, ClientMsg::ListProjects).await else { panic!("expected Projects") };
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, p_b.id);
    assert!(matches!(ask(&mut m, ClientMsg::ReadFile { project: id_a, path: "a.txt".into() }).await, HostMsg::Error(_)));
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
    state.projects.set_discovery_roots(vec![scan_root.canonicalize().unwrap()]);
    let mut m = connect(&stack, &client).await.unwrap();

    let HostMsg::Projects(list) = ask(&mut m, ClientMsg::ListProjects).await else { panic!("expected Projects") };
    assert_eq!(list.len(), 1, "宿主机没有显式打开任何项目，但手机仍能看到发现根目录下的 git 项目");
    let p = &list[0];
    assert_eq!((p.name.as_str(), p.rel_path.as_str(), p.branch.as_deref()), ("repo", "repo", Some("main")));
    assert!(p.id.starts_with("d:"), "发现项目使用 d: 前缀的不透明 ID：{}", p.id);
    let id = p.id.clone();

    let HostMsg::File { data, .. } = ask(&mut m, ClientMsg::ReadFile { project: id.clone(), path: "README.md".into() }).await else { panic!() };
    assert_eq!(data, b"discovered\n");

    m.send(&ClientMsg::NewSessionInProject { tool: "sh".into(), project: id, rows: 24, cols: 120 }).await.unwrap();
    expect_attached(&mut m).await;
    let mut screen = Screen::new(24, 120);
    m.send(&ClientMsg::Input(b"pwd\n".to_vec())).await.unwrap();
    let want = repo_dir.canonicalize().unwrap().display().to_string();
    assert!(read_until(&mut m, &mut screen, 10, |s| s.text().contains(&want)).await.unwrap(), "{}", screen.text());
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn without_configured_roots_no_projects_are_visible() {
    let client = Identity::generate().unwrap();
    let stack = start(&[&client]).await;
    let mut m = connect(&stack, &client).await.unwrap();
    assert_eq!(ask(&mut m, ClientMsg::ListProjects).await, HostMsg::Projects(vec![]));
    assert!(matches!(ask(&mut m, ClientMsg::ListDir { project: "0:.".into(), path: "".into() }).await, HostMsg::Error(_)));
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
    let HostMsg::Projects(list) = ask(&mut m, ClientMsg::ListProjects).await else { panic!() };
    let id = list[0].id.clone();
    let write = |path: &str, text: &str, rev: &str| ClientMsg::WriteFile { project: id.clone(), path: path.into(), data: text.as_bytes().to_vec(), base_rev: rev.into() };

    // 读：带 rev
    let HostMsg::File { rev, data, .. } = ask(&mut m, ClientMsg::ReadFile { project: id.clone(), path: "docs/note.md".into() }).await else { panic!() };
    assert_eq!(data, "# 标题\n".as_bytes());
    assert_eq!(rev.len(), 64);

    // 写：成功后磁盘内容变了，并拿到新 rev；用新 rev 可以继续写
    let HostMsg::Written { size, rev: rev2, .. } = ask(&mut m, write("docs/note.md", "# 标题\n\n新增一段\n", &rev)).await else { panic!("应写入成功") };
    assert_eq!(std::fs::read_to_string(proj.join("docs/note.md")).unwrap(), "# 标题\n\n新增一段\n");
    assert_eq!(size, "# 标题\n\n新增一段\n".len() as u64);
    assert_ne!(rev, rev2);
    let HostMsg::Written { rev: rev3, .. } = ask(&mut m, write("docs/note.md", "第三版\n", &rev2)).await else { panic!() };

    // 冲突：电脑上有人改了，用旧 rev 保存被拒，文件保持别人的版本
    std::fs::write(proj.join("docs/note.md"), "在电脑上改的\n").unwrap();
    match ask(&mut m, write("docs/note.md", "手机上改的\n", &rev3)).await {
        HostMsg::Error(e) => assert!(e.starts_with("conflict"), "{e}"),
        other => panic!("应冲突：{other:?}"),
    }
    assert_eq!(std::fs::read_to_string(proj.join("docs/note.md")).unwrap(), "在电脑上改的\n");

    // 恶意或不允许的写入：都必须报错，且不改动任何文件、不泄露绝对路径
    let root_s = canon_root.to_str().unwrap().to_string();
    let HostMsg::File { rev: main_rev, .. } = ask(&mut m, ClientMsg::ReadFile { project: id.clone(), path: "main.rs".into() }).await else { panic!() };
    let hostile = vec![
        write("main.rs", "pwned", &main_rev),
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
            HostMsg::Error(e) => assert!(!e.contains(&root_s), "错误信息泄露了绝对路径：{e}（请求 {q:?}）"),
            other => panic!("必须被拒绝：{q:?} -> {other:?}"),
        }
    }
    assert_eq!(std::fs::read_to_string(proj.join("main.rs")).unwrap(), "fn main() {}\n");
    assert_eq!(std::fs::read_to_string(proj.join(".env")).unwrap(), "TOKEN=abc\n");
    assert_eq!(std::fs::read_to_string(root.join("outside.md")).unwrap(), "outside\n");
    assert!(!proj.join("docs/new.md").exists());
    let _ = std::fs::remove_dir_all(&root);
}

// ───────── 接管本机进程（docs/Session-Takeover.md §4）─────────

/// 在真实伪终端里启动一个“假 claude”：进程名是 `claude`，实际只是 sleep。
/// 不动用户真实的 claude：发现只认 pid 文件目录里登记过的进程。
fn spawn_fake_claude() -> (Box<dyn portable_pty::Child + Send + Sync>, Box<dyn portable_pty::MasterPty + Send>, u32) {
    use portable_pty::{native_pty_system, CommandBuilder, PtySize};
    let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 }).unwrap();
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

    let wall_before = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let (mut child, _master, pid) = spawn_fake_claude();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let wall_after = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;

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
    let reg = ToolRegistry::from_tools([("claude".to_string(), tool("sh", &["-c", "echo RESUMED \"$@\"; exec cat", "sh"], &[]))]);
    let client = Identity::generate().unwrap();
    let host = Arc::new(Identity::generate().unwrap());
    let state = HostState::new(host, Arc::new(reg), rd_host::projects::ProjectRegistry::new()).with_external(External::new(Arc::new(RealSystem), Some(dir.clone()), Duration::from_secs(5)));
    let url = start_stack("takeover", Limits::default(), state.clone(), &[&client]).await;
    let stack = Stack { url, host_pub: state.id.public.clone() };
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
    assert!((wall_before - 2..=wall_after + 2).contains(&info.started), "ps 的启动时间应落在墙上时钟范围内：{} 不在 {wall_before}..{wall_after}", info.started);

    // 带着错误的启动时间（模拟 pid 被复用）：拒绝，且原进程不受影响
    m.send(&ClientMsg::Takeover { pid, started: info.started - 3600, force: false, rows: 24, cols: 80 }).await.unwrap();
    assert!(matches!(timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap(), HostMsg::Error(e) if e.starts_with("not found")));
    assert!(child.try_wait().unwrap().is_none(), "被拒绝的接管不能动原进程");

    // 接管
    m.send(&ClientMsg::Takeover { pid, started: info.started, force: false, rows: 24, cols: 80 }).await.unwrap();
    expect_attached(&mut m).await;
    let mut screen = Screen::new(24, 80);
    let want = format!("RESUMED --resume {sid}");
    assert!(read_until(&mut m, &mut screen, 10, |s| s.text().contains(&want)).await.unwrap(), "{}", screen.text());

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
    m.send(&ClientMsg::Takeover { pid, started: info.started, force: false, rows: 24, cols: 80 }).await.unwrap();
    loop {
        if let HostMsg::Error(e) = timeout(T, m.recv::<HostMsg>()).await.unwrap().unwrap() {
            assert!(e.starts_with("not found"), "{e}");
            break;
        }
    }
    let _ = child.kill();
    let _ = std::fs::remove_dir_all(&dir);
}
