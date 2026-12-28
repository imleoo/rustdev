use anyhow::{bail, Context, Result};
use rd_core::link::Link;
use rd_host::{config::ToolRegistry, run_until, HostState};
use std::{path::PathBuf, sync::Arc};

const USAGE: &str = "usage: rd-host --server URL [--key FILE] [--pin HEX] [--tools FILE] [--root DIR]... [--no-root] [--project DIR]... [--device-name NAME] [--auto-confirm]
       rd-host login --server URL [--key FILE] [--pin HEX] [--name NAME]
       rd-host run <tool> [--cwd DIR]    本机经 host 启动会话并挂接（手机可同时挂接；分离键 Ctrl-] 然后 d）
       rd-host attach <id>               挂接已有会话
       rd-host ls                        列出会话\n       rd-host external                  列出本机其他终端里正在运行的 claude / codex / codebuddy / agy
       rd-host update [--check]          下载并安装新版本";

/// 已经移除的参数：给出明确的提示，而不是笼统的“未知参数”。
const REMOVED: &[&str] = &["--pair", "--allow", "--allow-any", "--devices"];

struct Config {
    server: String,
    key: PathBuf,
    pin: Option<Vec<u8>>,
    tools: Option<PathBuf>,
    /// 显式打开的目录（可重复）。
    projects: Vec<PathBuf>,
    /// 手机端可自动发现 Git 项目的根目录（可重复）；没写时默认用户家目录。
    roots: Vec<PathBuf>,
    /// 关闭默认家目录/--root 的自动发现，只暴露 --project 显式打开的项目。
    no_root: bool,
    device_name: String,
    /// 新设备首次连接时不在宿主机上确认，直接放行（无人值守的宿主机用）。
    auto_confirm: bool,
}

impl Config {
    fn parse() -> Result<Self> {
        let mut c = Config {
            server: String::new(),
            key: PathBuf::new(),
            pin: None,
            tools: None,
            projects: vec![],
            roots: vec![],
            no_root: false,
            device_name: default_host_name(),
            auto_confirm: false,
        };
        let mut args = std::env::args().skip(1);
        while let Some(a) = args.next() {
            let mut val = || args.next().with_context(|| format!("{a} needs a value"));
            match a.as_str() {
                "--server" => c.server = val()?,
                "--key" => c.key = val()?.into(),
                "--pin" => c.pin = Some(hex::decode(val()?).context("--pin must be hex")?),
                "--tools" => c.tools = Some(val()?.into()),
                "--project" => c.projects.push(val()?.into()),
                "--root" => c.roots.push(val()?.into()),
                "--no-root" => c.no_root = true,
                "--device-name" => c.device_name = val()?,
                "--auto-confirm" => c.auto_confirm = true,
                // 账号放行现在是唯一的方式，这个参数不再有用；老的启动脚本里可能还带着，所以只提示不报错
                "--trust-accounts" => {
                    eprintln!("note: --trust-accounts is now the default and can be removed")
                }
                r if REMOVED.contains(&r) => bail!(
                    "{r} 已移除：旧的公钥配对方式已被账号模式取代，见文档 Host-Setup。\n{USAGE}"
                ),
                other => bail!("unknown argument {other}\n{USAGE}"),
            }
        }
        if c.server.is_empty() {
            bail!("--server is required\n{USAGE}");
        }
        if c.key.as_os_str().is_empty() {
            c.key = rd_host::resolve_default_key();
        }
        if c.no_root && !c.roots.is_empty() {
            bail!("--no-root 与 --root 不能同时使用");
        }
        // 没指定 --project 的发现范围时默认用家目录（与旧版一致）；只扫描 git 仓库
        if c.roots.is_empty() && !c.no_root {
            if let Some(home) = rd_host::home_dir() {
                c.roots.push(home);
            }
        }
        Ok(c)
    }
}

fn default_host_name() -> String {
    std::process::Command::new("hostname")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "host".into())
}

async fn login_cmd(args: &[String]) -> Result<()> {
    let (mut server, mut key, mut pin, mut name) =
        (String::new(), PathBuf::new(), None, default_host_name());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || {
            it.next()
                .cloned()
                .with_context(|| format!("{a} needs a value"))
        };
        match a.as_str() {
            "--server" => server = val()?,
            "--key" => key = val()?.into(),
            "--pin" => pin = Some(hex::decode(val()?).context("--pin must be hex")?),
            "--name" => name = val()?,
            other => bail!("unknown argument {other}\nusage: rd-host login --server URL [--key FILE] [--pin HEX] [--name NAME]"),
        }
    }
    if server.is_empty() {
        bail!("--server is required");
    }
    if key.as_os_str().is_empty() {
        key = rd_host::resolve_default_key();
    }
    let (id, _key_lock) = rd_host::load_host_identity(&key)?;
    let mut link = Link::connect(&server, &id, pin.as_deref()).await?;
    let account = rd_host::enroll(&mut link, &name, |code, ttl| {
        println!(
            "设备码：{}   （{} 分钟内有效）",
            rd_core::account::format_device_code(code),
            ttl / 60
        );
        println!("请在已登录的手机 App 里选择“添加宿主机”，输入上面的设备码。等待认领……");
    })
    .await?;
    println!(
        "已加入账号 {}。之后用 --trust-accounts 启动 rd-host，同一账号下的手机即可连接本机。",
        account.contact
    );
    Ok(())
}

/// `run` / `attach` / `ls`：连本机常驻 host，不需要账号与服务器（Unix socket / Windows 命名管道）。
async fn local_cmd(argv: &[String]) -> Result<()> {
    use rd_host::local_client;
    match argv[0].as_str() {
        "ls" => local_client::ls(None).await,
        "attach" => {
            let id: u64 = argv
                .get(1)
                .context("usage: rd-host attach <id>")?
                .parse()
                .context("会话 id 必须是数字")?;
            std::process::exit(local_client::attach(None, id).await?);
        }
        _ => {
            let tool = argv
                .get(1)
                .filter(|t| !t.starts_with('-'))
                .context("usage: rd-host run <tool> [--cwd DIR]")?;
            let cwd = match argv.get(2).map(String::as_str) {
                None => None,
                Some("--cwd") => Some(PathBuf::from(argv.get(3).context("--cwd needs a value")?)),
                Some(other) => bail!("unknown argument {other}\n{USAGE}"),
            };
            std::process::exit(local_client::run(None, tool, cwd).await?);
        }
    }
}

/// 列出别的终端里正在运行的 AI CLI 以及能不能接管，用来核对发现结果。
async fn external_cmd() -> Result<()> {
    use rd_core::proto::ExternalStatus;
    let tools = ToolRegistry::builtin();
    let list = rd_host::external::External::real().list(&tools).await;
    if list.is_empty() {
        println!(
            "没有发现正在运行的 {}（只列出当前用户、有终端、且已登记的工具）",
            tools.names().join(" / ")
        );
        return Ok(());
    }
    println!(
        "{:<7} {:<8} {:<10} {:<8} {:<7} {:<38} 目录",
        "PID", "终端", "工具", "状态", "会话", "会话 ID"
    );
    for i in list {
        let status = match i.status {
            ExternalStatus::Idle => "空闲",
            ExternalStatus::Busy => "忙",
            ExternalStatus::Unknown => "未知",
        };
        let how = match (i.session_id.is_some(), i.confirmed) {
            (true, true) => "确认",
            (true, false) => "推测",
            (false, _) => "无法接管",
        };
        println!(
            "{:<7} {:<8} {:<10} {:<8} {:<7} {:<38} {}",
            i.pid,
            i.tty,
            i.tool,
            status,
            how,
            i.session_id.as_deref().unwrap_or("-"),
            i.cwd
        );
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some("login") {
        return login_cmd(&argv[1..]).await;
    }
    if matches!(
        argv.first().map(String::as_str),
        Some("run" | "attach" | "ls")
    ) {
        return local_cmd(&argv).await;
    }
    if argv.first().map(String::as_str) == Some("update") {
        return rd_update::app::command(&argv[1..], env!("CARGO_PKG_VERSION"));
    }
    if argv.first().map(String::as_str) == Some("external") {
        return external_cmd().await;
    }
    if argv.first().map(String::as_str) == Some("devices") {
        bail!("rd-host devices 已移除：设备由账号管理（在手机 App 的“账号与设备”里移除），见文档 Host-Setup");
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let cfg = Arc::new(Config::parse()?);
    let (id, _key_lock) = rd_host::load_host_identity(&cfg.key)?;
    let id = Arc::new(id);
    let tools = Arc::new(match &cfg.tools {
        Some(p) => ToolRegistry::load(p)?,
        None => ToolRegistry::builtin(),
    });
    // 显式打开的项目（桌面/TUI 侧栏）与手机端自动发现的根目录是两套：--project 打开目录，--root 设发现范围
    let registry = rd_host::projects::ProjectRegistry::new();
    for d in &cfg.projects {
        if let Err(e) = registry.open(d) {
            eprintln!("warning: --project {} ignored: {e:#}", d.display());
        }
    }
    let mut scan_roots = Vec::new();
    for r in &cfg.roots {
        match r.canonicalize() {
            Ok(p) if p.is_dir() => scan_roots.push(p),
            _ => eprintln!(
                "warning: --root {} is not an existing directory, ignored",
                r.display()
            ),
        }
    }
    registry.set_discovery_roots(scan_roots.clone());
    let projects = registry.list();
    let state = HostState::new(id.clone(), tools, registry)
        .with_device_name(&cfg.device_name)
        .with_auto_confirm(cfg.auto_confirm)
        .with_confirmed_store(rd_host::confirmed_store_path(&cfg.key))
        .with_console_output();

    println!(
        "host key: {}（身份指纹 {}）",
        cfg.key.display(),
        rd_core::account::fingerprint(&hex::decode(id.public_hex())?)
    );
    println!("host public key: {}", id.public_hex());
    println!("tools: {}", state.tools.names().join(", "));
    if projects.is_empty() {
        println!(
            "opened projects: none (add with --project DIR or open folders in the desktop app)"
        );
    } else {
        println!(
            "opened projects: {}",
            projects
                .iter()
                .map(|p| p.source.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if scan_roots.is_empty() {
        println!("phone discovery roots: none");
    } else {
        println!(
            "phone discovery roots: {}",
            scan_roots
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    println!("accounts: only devices of this host's account are admitted; if this host has not joined an account yet it will print a device code to enter in the app");

    rd_host::local::spawn_default(state.mgr.clone(), state.tools.clone());

    run_until(
        cfg.server.clone(),
        cfg.pin.clone(),
        state,
        termination_signal(),
    )
    .await;
    #[cfg(windows)]
    WIN_SHUTDOWN_DONE.store(true, std::sync::atomic::Ordering::SeqCst);
    Ok(())
}

#[cfg(windows)]
static WIN_SHUTDOWN_TX: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedSender<()>>> =
    std::sync::Mutex::new(None);
#[cfg(windows)]
static WIN_SHUTDOWN_DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(windows)]
unsafe extern "system" fn win_ctrl_handler(ctrl_type: u32) -> i32 {
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
    };
    let stop = matches!(
        ctrl_type,
        0 | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT
    );
    if !stop {
        return 0;
    }
    if let Ok(g) = WIN_SHUTDOWN_TX.lock() {
        if let Some(tx) = g.as_ref() {
            let _ = tx.send(());
        }
    }
    // 关闭窗口/注销/关机时系统只给几秒：在这里等主线程完成会话收尾再返回。
    if matches!(
        ctrl_type,
        CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT
    ) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(4);
        while !WIN_SHUTDOWN_DONE.load(std::sync::atomic::Ordering::SeqCst)
            && std::time::Instant::now() < end
        {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    1
}

/// 等 Ctrl-C、SIGTERM（服务管理器停服务）或 Windows 控制台关闭/注销/关机事件。
async fn termination_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let Ok(mut term) = signal(SignalKind::terminate()) else {
            let _ = tokio::signal::ctrl_c().await;
            return;
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        *WIN_SHUTDOWN_TX.lock().unwrap() = Some(tx);
        // SAFETY: 回调生命周期为进程整个运行期，只访问静态变量。
        unsafe { SetConsoleCtrlHandler(Some(win_ctrl_handler), 1) };
        tokio::select! {
            _ = rx.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
}
