//! 全栈测试：真实 server、真实 host（真实 PTY）、完整 Noise 链路。

use anyhow::Result;
use rd_core::{
    e2e::{self, Conn},
    link::Link,
    noise::Identity,
    proto::{ClientMsg, HostMsg, MsgConn, PROTO_VERSION},
    wire::{Frame, FrameType},
};
use rd_host::{
    config::{Tool, ToolRegistry},
    policy::Policy,
    serve_link, HostState,
};
use rd_server::{serve, Limits, ServerOpts};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::{net::TcpListener, time::timeout};

const T: Duration = Duration::from_secs(15);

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

/// 启动真实 server 与 host。`limits` 决定 server 是否要求配对。
async fn start_with(policy: Policy, limits: Limits) -> (Stack, std::sync::Arc<HostState>) {
    start_full(policy, limits, vec![]).await
}

async fn start_full(policy: Policy, limits: Limits, roots: Vec<std::path::PathBuf>) -> (Stack, std::sync::Arc<HostState>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    tokio::spawn(serve(listener, ServerOpts { identity: Identity::generate().unwrap(), tap: None, limits , accounts: None, admin: None }));

    let host = Arc::new(Identity::generate().unwrap());
    let state = HostState::new(host, policy, Arc::new(registry()), roots);
    attach_host(&url, &state).await;
    let host_pub = state.id.public.clone();
    (Stack { url, host_pub }, state)
}

/// 让 host 连上某个 server，并等到 server 登记该设备。
async fn attach_host(url: &str, state: &std::sync::Arc<HostState>) {
    let mut link = Link::connect(url, &state.id, None).await.unwrap();
    // 等 server 登记该设备：Ping 往返说明认证后的主循环已在运行
    link.tx.send(Frame::new(FrameType::Ping, 0, vec![])).await.unwrap();
    assert_eq!(timeout(T, link.rx.recv()).await.unwrap().unwrap().ftype, FrameType::Ping);
    tokio::spawn(serve_link(link, state.clone()));
}

fn permissive() -> Limits {
    Limits { require_pairing: false, ..Limits::default() }
}

async fn start(policy: Policy) -> Stack {
    start_with(policy, permissive()).await.0
}

fn allow(ids: &[&Identity]) -> Policy {
    Policy::new().with_static_keys(ids.iter().map(|i| i.public.clone()))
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
    let stack = start(allow(&[&client])).await;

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
    let stack = start(allow(&[&allowed])).await;
    assert!(connect(&stack, &stranger).await.is_err(), "未在白名单的设备必须被拒绝");
    assert!(connect(&stack, &allowed).await.is_ok());
}

#[tokio::test]
async fn bad_requests_get_errors_not_crashes() {
    let client = Identity::generate().unwrap();
    let stack = start(allow(&[&client])).await;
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

#[tokio::test]
async fn wrong_protocol_version_is_refused() {
    let client = Identity::generate().unwrap();
    let stack = start(allow(&[&client])).await;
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
    let stack = start(allow(&[&client])).await;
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
    let stack = start(allow(&[&client])).await;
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
    let stack = start(allow(&[&client])).await;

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
    let stack = start(allow(&[&client])).await;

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


// ---------------- 配对 ----------------

fn tmp_devices(tag: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("rd-e2e-{}-{tag}.devices", std::process::id()));
    let _ = std::fs::remove_file(&p);
    p
}

/// host 的配对窗口通过信号异步同步给 server，窗口刚打开时可能还没到：对 "not paired" 重试。
async fn pair_when_open(stack: &Stack, id: &Identity, token: &[u8], name: &str) -> Result<()> {
    for _ in 0..40 {
        match rd_core::client::pair_host(&stack.url, id, &stack.host_pub, None, token, name).await {
            Err(e) if e.to_string().contains("not paired") => tokio::time::sleep(Duration::from_millis(100)).await,
            other => return other,
        }
    }
    anyhow::bail!("pairing window never reached the server")
}

#[tokio::test]
async fn pairing_flow_end_to_end_with_a_strict_server() {
    let devices = tmp_devices("flow");
    let (stack, state) = start_with(Policy::new().with_file(&devices).unwrap(), Limits::default()).await;
    let (tablet, stranger, late) = (Identity::generate().unwrap(), Identity::generate().unwrap(), Identity::generate().unwrap());

    // 未打开配对窗口：任何人都进不来
    assert!(connect(&stack, &tablet).await.is_err(), "未配对设备必须被拒绝");

    let token = state.open_pairing(Duration::from_secs(60)).unwrap();
    pair_when_open(&stack, &tablet, &token, "我的平板").await.expect("正确令牌应配对成功");

    // 配对后正常使用
    let mut m = connect(&stack, &tablet).await.expect("已配对设备应能连接");
    m.send(&ClientMsg::ListTools).await.unwrap();
    assert!(matches!(m.recv::<HostMsg>().await.unwrap(), HostMsg::Tools(_)));
    m.send(&ClientMsg::Pair { token: vec![0; 16], name: "x".into() }).await.unwrap();
    assert_eq!(m.recv::<HostMsg>().await.unwrap(), HostMsg::Error("already paired".into()));

    // 令牌单次有效：窗口已关闭，其他设备既不能复用令牌，也进不来
    assert!(pair_when_open(&stack, &late, &token, "late").await.is_err(), "令牌不可复用");
    assert!(connect(&stack, &stranger).await.is_err());

    // 落盘
    let saved = state.policy.devices();
    assert_eq!(saved.len(), 1);
    assert_eq!((saved[0].key.clone(), saved[0].name.as_str()), (tablet.public.clone(), "我的平板"));
    std::fs::remove_file(devices).unwrap();
}

#[tokio::test]
async fn wrong_token_is_rejected_and_the_device_stays_unauthorized() {
    let (stack, state) = start_with(Policy::new(), Limits::default()).await;
    let tablet = Identity::generate().unwrap();
    state.open_pairing(Duration::from_secs(60)).unwrap();

    let err = pair_when_open(&stack, &tablet, &[9u8; 16], "t").await.unwrap_err().to_string();
    assert!(err.contains("pairing rejected"), "{err}");
    assert!(state.policy.devices().is_empty(), "猜错不得留下任何白名单记录");

    // 窗口仍开着时，陌生设备能握手，但除 Pair 外什么都做不了
    let mut m = connect(&stack, &tablet).await.unwrap();
    m.send(&ClientMsg::ListSessions).await.unwrap();
    assert_eq!(m.recv::<HostMsg>().await.unwrap(), HostMsg::Error("pairing required".into()));
}

#[tokio::test]
async fn repeated_wrong_guesses_shut_the_window_even_for_the_right_token() {
    let (stack, state) = start_with(Policy::new(), Limits::default()).await;
    let attacker = Identity::generate().unwrap();
    let token = state.open_pairing(Duration::from_secs(60)).unwrap();
    for _ in 0..5 {
        let _ = pair_when_open(&stack, &attacker, &[1u8; 16], "bad").await;
    }
    // 窗口已作废：连正确令牌也不再有效，且 server 侧的窗口也已同步关闭
    let legit = Identity::generate().unwrap();
    assert!(pair_when_open(&stack, &legit, &token, "legit").await.is_err());
    assert!(state.policy.devices().is_empty());
}

#[tokio::test]
async fn pairing_survives_host_restart_and_a_fresh_server() {
    let devices = tmp_devices("restart");
    let tablet = Identity::generate().unwrap();
    let host_id = Arc::new(Identity::generate().unwrap());

    // 第一阶段：配对
    let url1 = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        tokio::spawn(serve(listener, ServerOpts { identity: Identity::generate().unwrap(), tap: None, limits: Limits::default() , accounts: None, admin: None }));
        url
    };
    let state1 = HostState::new(host_id.clone(), Policy::new().with_file(&devices).unwrap(), Arc::new(registry()), vec![]);
    attach_host(&url1, &state1).await;
    let stack1 = Stack { url: url1, host_pub: host_id.public.clone() };
    let token = state1.open_pairing(Duration::from_secs(60)).unwrap();
    pair_when_open(&stack1, &tablet, &token, "tablet").await.unwrap();
    assert!(connect(&stack1, &tablet).await.is_ok());

    // 第二阶段：host 进程重启（新的 HostState，从文件读回白名单）+ 一个全新的、没有任何配对记忆的 server
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url2 = format!("ws://{}/ws", listener.local_addr().unwrap());
    tokio::spawn(serve(listener, ServerOpts { identity: Identity::generate().unwrap(), tap: None, limits: Limits::default() , accounts: None, admin: None }));
    let state2 = HostState::new(host_id.clone(), Policy::new().with_file(&devices).unwrap(), Arc::new(registry()), vec![]);
    attach_host(&url2, &state2).await;
    let stack2 = Stack { url: url2, host_pub: host_id.public.clone() };

    // host 连上新 server 时重新声明了已配对设备，所以平板无需重新配对
    let mut ok = false;
    for _ in 0..30 {
        if connect(&stack2, &tablet).await.is_ok() {
            ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ok, "已配对设备在 host 重启与 server 更换后应仍可连接");
    assert!(connect(&stack2, &Identity::generate().unwrap()).await.is_err(), "陌生设备仍被拒绝");
    std::fs::remove_file(devices).unwrap();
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
    let (stack, _state) = start_full(allow(&[&client]), permissive(), vec![canon_root.clone()]).await;
    let mut m = connect(&stack, &client).await.unwrap();

    // 项目列表：只有 git 仓库，且客户端看不到绝对路径
    let HostMsg::Projects(list) = ask(&mut m, ClientMsg::ListProjects).await else { panic!("expected Projects") };
    assert_eq!(list.len(), 1);
    let p = &list[0];
    assert_eq!((p.name.as_str(), p.rel_path.as_str(), p.branch.as_deref(), p.dirty), ("proj", "proj", Some("main"), false));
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
    let want = format!("{}/proj", canon_root.display());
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
async fn without_configured_roots_no_projects_are_visible() {
    let client = Identity::generate().unwrap();
    let stack = start(allow(&[&client])).await;
    let mut m = connect(&stack, &client).await.unwrap();
    assert_eq!(ask(&mut m, ClientMsg::ListProjects).await, HostMsg::Projects(vec![]));
    assert!(matches!(ask(&mut m, ClientMsg::ListDir { project: "0:.".into(), path: "".into() }).await, HostMsg::Error(_)));
}

#[tokio::test]
async fn revoking_a_paired_device_takes_effect_for_new_connections_without_restart() {
    let devices = tmp_devices("revoke");
    // 隔离 host 侧的策略：server 不要求配对，也不开配对窗口（窗口开着时被撤销的设备会被当作陌生设备，仍能握手）
    let (stack, state) = start_with(Policy::new().with_file(&devices).unwrap(), permissive()).await;
    let (keep, revoke) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    state.policy.add(keep.public.clone(), "keep").unwrap();
    state.policy.add(revoke.public.clone(), "revoke").unwrap();
    for d in [&keep, &revoke] {
        let mut m = connect(&stack, d).await.expect("已配对设备应能连接");
        m.send(&ClientMsg::ListTools).await.unwrap();
        assert!(matches!(m.recv::<HostMsg>().await.unwrap(), HostMsg::Tools(_)));
    }

    // 管理员用命令撤销（与 `rd-host devices remove` 走同一段代码；另一个 Policy 实例改同一个文件）
    tokio::time::sleep(Duration::from_millis(30)).await;
    let admin = Policy::new().with_file(&devices).unwrap();
    let gone = admin.remove(&hex::encode(&revoke.public)[..16]).unwrap();
    assert_eq!(gone.name, "revoke");

    assert!(connect(&stack, &revoke).await.is_err(), "被撤销的设备必须立即被拒绝，无需重启 host");
    let mut m = connect(&stack, &keep).await.expect("其他设备不受影响");
    m.send(&ClientMsg::ListTools).await.unwrap();
    assert!(matches!(m.recv::<HostMsg>().await.unwrap(), HostMsg::Tools(_)));
    std::fs::remove_file(devices).unwrap();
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
    let (stack, _state) = start_full(allow(&[&client]), permissive(), vec![canon_root.clone()]).await;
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
