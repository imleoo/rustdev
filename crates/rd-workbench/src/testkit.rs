//! 端到端测试用的真实环境（只在 `testkit` 特性下编译，供本 crate 的集成测试与桌面界面的测试共用）：
//! 真实 server（带账号库，邮箱验证码记在内存里）、真实宿主机（带一个 git 项目、一个 `sh` 工具），
//! 宿主机已用设备码加入 `EMAIL` 的账号。
#![allow(clippy::new_without_default)]

use crate::remote::{client_device_name, ClientCfg, HostEntry, Login, Remote, CLIENT_KEY_FILE};
use rd_core::{
    account::{ctl_call, CtlReply, CtlRequest, DeviceKind},
    link::Link,
    noise::Identity,
    wire::{Frame, FrameType},
};
use rd_host::{
    config::{Tool, ToolRegistry},
    projects::ProjectRegistry,
    serve_link,
    status::AccountState,
    HostState,
};
use rd_server::{
    accounts::{
        clock::Clock,
        contact::Contact,
        sender::{CodeSender, SendFuture},
        AccountConfig, Accounts, Registration,
    },
    serve, Limits, ServerOpts,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, runtime::Runtime};

pub const TMO: Duration = Duration::from_secs(15);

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

pub struct Manual(pub AtomicU64);
impl Clock for Manual {
    fn now(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

pub fn scratch(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(1);
    let d = std::env::temp_dir().join(format!(
        "rd-wb-remote-{}-{tag}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

/// 一个带提交的 git 项目：README.md、src/main.rs、一个未提交的改动。
pub fn make_project(root: &Path) -> PathBuf {
    let p = root.join("demo");
    std::fs::create_dir_all(p.join("src")).unwrap();
    std::fs::write(p.join("README.md"), "# demo\n\n第一版\n").unwrap();
    std::fs::write(
        p.join("src/main.rs"),
        "fn main() {\n    println!(\"hi\");\n}\n",
    )
    .unwrap();
    git(&p, &["init", "-q"]);
    git(&p, &["add", "."]);
    git(&p, &["commit", "-q", "-m", "init"]);
    std::fs::write(
        p.join("src/main.rs"),
        "fn main() {\n    println!(\"hello\");\n}\n",
    )
    .unwrap();
    p
}

pub struct World {
    /// 承载 server 与宿主机的运行时，丢弃它们就停了
    pub srv: Runtime,
    pub url: String,
    pub sms: Arc<Capture>,
    pub clock: Arc<Manual>,
    pub host: Arc<HostState>,
    pub dir: PathBuf,
}

pub const EMAIL: &str = "dev@example.com";

fn tools() -> ToolRegistry {
    // `sh` 归底部 Shell 面板，`ai`（同一个程序）充当 AI 工具，归右侧 AI 栏
    ToolRegistry::from_tools(["sh", "ai"].map(|name| {
        let tool = Tool {
            program: "sh".into(),
            args: vec![],
            env: HashMap::from([
                ("PS1".to_string(), "RD> ".to_string()),
                ("ENV".to_string(), String::new()),
            ]),
        };
        (name.to_string(), tool)
    }))
}

/// 起 server 与 host，并让 host 加入 `EMAIL` 的账号（用一台"手机"认领）。
pub fn world(tag: &str) -> World {
    let dir = scratch(tag);
    let project = make_project(&dir);
    let srv = Runtime::new().unwrap();
    let sms = Arc::new(Capture::default());
    let clock = Arc::new(Manual(AtomicU64::new(1_000_000)));
    let cfg = AccountConfig {
        registration: Registration::Open,
        allowed_country_codes: vec!["86".into()],
        ..Default::default()
    };
    let accounts = Accounts::open(
        &dir.join("accounts"),
        cfg,
        Some(sms.clone()),
        Some(sms.clone()),
        clock.clone(),
    )
    .unwrap();
    let host_id = Arc::new(Identity::generate().unwrap());
    let host = HostState::new(
        host_id.clone(),
        Arc::new(tools()),
        ProjectRegistry::from_dirs(&[project]),
    )
    .with_device_name("RK3588")
    .with_auto_confirm(true);
    let (url, host2) = srv.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        tokio::spawn(serve(
            listener,
            ServerOpts {
                identity: Identity::generate().unwrap(),
                tap: None,
                limits: Limits::default(),
                accounts: Some(accounts),
                admin: None,
            },
        ));
        let mut link = Link::connect(&url, &host_id, None).await.unwrap();
        link.tx
            .send(Frame::new(FrameType::Ping, 0, vec![]))
            .await
            .unwrap();
        tokio::time::timeout(TMO, link.rx.recv())
            .await
            .unwrap()
            .unwrap();
        tokio::spawn(serve_link(link, host.clone()));
        // 手机登录并认领宿主机
        let phone = Identity::generate().unwrap();
        let mut pl = Link::connect(&url, &phone, None).await.unwrap();
        ctl_call(
            &mut pl,
            &CtlRequest::SendCode {
                target: EMAIL.into(),
            },
            TMO,
        )
        .await
        .unwrap();
        let r = ctl_call(
            &mut pl,
            &CtlRequest::Verify {
                target: EMAIL.into(),
                code: sms.code(EMAIL),
                device_name: "测试手机".into(),
                kind: DeviceKind::Phone,
            },
            TMO,
        )
        .await
        .unwrap();
        assert!(matches!(r, CtlReply::LoggedIn { .. }), "{r:?}");
        let code = tokio::time::timeout(TMO, async {
            loop {
                if let Some(c) = host.pending_enroll_code() {
                    return c;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("宿主机应申请设备码");
        assert!(matches!(
            ctl_call(&mut pl, &CtlRequest::ClaimHost { code }, TMO)
                .await
                .unwrap(),
            CtlReply::Claimed(_)
        ));
        tokio::time::timeout(TMO, async {
            while !matches!(host.status().account, AccountState::Joined { .. }) {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("宿主机应加入账号");
        (url, host.clone())
    });
    World {
        srv,
        url,
        sms,
        clock,
        host: host2,
        dir,
    }
}

pub fn remote(w: &World, tag: &str) -> Remote {
    let cfg = ClientCfg {
        server: w.url.clone(),
        pin: None,
        key_path: w.dir.join(format!("{tag}-{CLIENT_KEY_FILE}")),
        device_name: client_device_name("测试 Mac"),
    };
    Remote::new(cfg, Arc::new(|| {})).unwrap()
}

pub fn wait<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + TMO;
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "等待超时：{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub fn idle(r: &Remote) {
    wait("账号操作结束", || {
        r.view().busy.is_none().then_some(())
    });
}

/// 登录并拿到账号下的宿主机。
pub fn login(w: &World, r: &Remote) -> HostEntry {
    r.refresh();
    idle(r);
    assert_eq!(
        r.view().login,
        Login::LoggedOut,
        "全新的客户端密钥不属于任何账号"
    );
    w.clock.0.fetch_add(61, Ordering::SeqCst); // 同一邮箱的发码冷却
    r.send_code(EMAIL.into());
    idle(r);
    assert!(r.take_error().is_none());
    assert!(r.view().code_sent.is_some());
    r.verify(EMAIL.into(), w.sms.code(EMAIL));
    idle(r);
    assert!(r.take_error().is_none());
    let v = r.view();
    assert!(matches!(v.login, Login::LoggedIn { .. }), "{:?}", v.login);
    assert_eq!(
        v.hosts.len(),
        1,
        "只列出宿主机，不含自己和手机：{:?}",
        v.hosts
    );
    assert_eq!(v.hosts[0].name, "RK3588");
    v.hosts[0].clone()
}
