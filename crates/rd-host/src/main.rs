use anyhow::{bail, Context, Result};
use rd_core::{link::Link, noise::Identity};
use rd_host::{config::ToolRegistry, policy::Policy, run_forever, HostState};
use std::{path::PathBuf, sync::Arc, time::Duration};

const DEFAULT_PAIR_SECS: u64 = 300;

struct Config {
    server: String,
    key: PathBuf,
    devices: Option<PathBuf>,
    pin: Option<Vec<u8>>,
    tools: Option<PathBuf>,
    roots: Vec<PathBuf>,
    /// 不暴露任何项目目录（否则没写 --root 时默认用家目录）。
    no_root: bool,
    allow: Vec<Vec<u8>>,
    allow_any: bool,
    /// 启动时就打开配对窗口，秒数。
    pair: Option<u64>,
    trust_accounts: bool,
    device_name: String,
}

impl Config {
    fn parse() -> Result<Self> {
        let mut c = Config { server: String::new(), key: "host.key".into(), devices: None, pin: None, tools: None, roots: vec![], no_root: false, allow: vec![], allow_any: false, pair: None, trust_accounts: false, device_name: default_host_name() };
        let mut args = std::env::args().skip(1).peekable();
        while let Some(a) = args.next() {
            let mut val = || args.next().with_context(|| format!("{a} needs a value"));
            match a.as_str() {
                "--server" => c.server = val()?,
                "--key" => c.key = val()?.into(),
                "--devices" => c.devices = Some(val()?.into()),
                "--pin" => c.pin = Some(hex::decode(val()?).context("--pin must be hex")?),
                "--allow" => c.allow.push(hex::decode(val()?).context("--allow must be hex")?),
                "--allow-any" => c.allow_any = true,
                "--trust-accounts" => c.trust_accounts = true,
                "--device-name" => c.device_name = val()?,
                "--tools" => c.tools = Some(val()?.into()),
                "--root" => c.roots.push(val()?.into()),
                "--no-root" => c.no_root = true,
                "--pair" => {
                    // 后面可跟一个秒数，否则用默认值
                    let secs = match args.peek().and_then(|n| n.parse::<u64>().ok()) {
                        Some(n) => {
                            args.next();
                            n
                        }
                        None => DEFAULT_PAIR_SECS,
                    };
                    c.pair = Some(secs);
                }
                other => bail!(
                    "unknown argument {other}\nusage: rd-host --server URL [--key FILE] [--devices FILE] [--pin HEX] [--allow HEX]... [--allow-any] [--tools FILE] [--root DIR]... [--no-root] [--pair [SECS]] [--trust-accounts [--device-name NAME]]\n       rd-host login --server URL [--key FILE] [--pin HEX] [--name NAME]"
                ),
            }
        }
        if c.server.is_empty() {
            bail!("--server is required");
        }
        if c.no_root && !c.roots.is_empty() {
            bail!("--no-root 与 --root 不能同时使用");
        }
        // 没指定 --root 时默认用户家目录；扫描只认其中的 git 仓库，隐藏目录、Library 等会被跳过
        if c.roots.is_empty() && !c.no_root {
            if let Some(home) = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.is_absolute()) {
                c.roots.push(home);
            }
        }
        Ok(c)
    }

    /// 已配对设备的存放文件，默认与密钥文件同目录同名、扩展名为 `.devices`。
    fn devices_path(&self) -> PathBuf {
        self.devices.clone().unwrap_or_else(|| self.key.with_extension("devices"))
    }
}

fn pct(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

fn announce_pairing(cfg: &Config, state: &HostState, token: &[u8], secs: u64) {
    let mut link = format!("rustdev://pair?server={}&host={}&token={}", pct(&cfg.server), state.id.public_hex(), hex::encode(token));
    if let Some(pin) = &cfg.pin {
        link.push_str(&format!("&pin={}", hex::encode(pin)));
    }
    println!("pairing window open for {secs}s (single use)");
    println!("  token: {}", hex::encode(token));
    println!("  link:  {link}");
}

/// Unix 秒 -> `YYYY-MM-DD HH:MM`（UTC），不引入日期库。
fn fmt_unix(secs: u64) -> String {
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    // Howard Hinnant 的 civil_from_days
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02} UTC", rem / 3600, rem % 3600 / 60)
}

/// `rd-host devices list|remove <公钥前缀> [--devices FILE | --key FILE]`
fn devices_cmd(args: &[String]) -> Result<()> {
    let mut it = args.iter();
    let sub = it.next().map(String::as_str).unwrap_or_default();
    let (mut file, mut key, mut prefix) = (None, PathBuf::from("host.key"), None);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--devices" => file = Some(PathBuf::from(it.next().context("--devices needs a value")?)),
            "--key" => key = PathBuf::from(it.next().context("--key needs a value")?),
            other if prefix.is_none() && !other.starts_with("--") => prefix = Some(other.to_string()),
            other => bail!("unknown argument {other}"),
        }
    }
    let path = file.unwrap_or_else(|| key.with_extension("devices"));
    let policy = Policy::new().with_file(&path)?;
    match sub {
        "list" => {
            let list = policy.devices();
            println!("{} paired device(s) in {}", list.len(), path.display());
            for d in list {
                println!("  {}…  {}  paired {}", &hex::encode(&d.key)[..16], d.name, fmt_unix(d.added));
            }
        }
        "remove" => {
            let d = policy.remove(&prefix.context("usage: rd-host devices remove <key-prefix>")?)?;
            println!("removed {}…  {}", &hex::encode(&d.key)[..16], d.name);
            println!("a running host picks this up for new connections; existing connections last until they close (restart the host to cut them now)");
        }
        _ => bail!("usage: rd-host devices list|remove <key-prefix> [--devices FILE | --key FILE]"),
    }
    Ok(())
}

fn default_host_name() -> String {
    std::process::Command::new("hostname").output().ok().and_then(|o| String::from_utf8(o.stdout).ok()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "host".into())
}

/// `rd-host login --server URL [--key FILE] [--pin HEX] [--name NAME]`：把本机加入账号。
async fn login_cmd(args: &[String]) -> Result<()> {
    let (mut server, mut key, mut pin, mut name) = (String::new(), PathBuf::from("host.key"), None, default_host_name());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().with_context(|| format!("{a} needs a value"));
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
    let id = Identity::load_or_create(&key)?;
    let mut link = Link::connect(&server, &id, pin.as_deref()).await?;
    let account = rd_host::enroll(&mut link, &name, |code, ttl| {
        println!("设备码：{}   （{} 分钟内有效）", rd_core::account::format_device_code(code), ttl / 60);
        println!("请在已登录的手机 App 里选择“添加宿主机”，输入上面的设备码。等待认领……");
    })
    .await?;
    println!("已加入账号 {}。之后用 --trust-accounts 启动 rd-host，同一账号下的手机即可连接本机。", account.contact);
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some("devices") {
        return devices_cmd(&argv[1..]);
    }
    if argv.first().map(String::as_str) == Some("login") {
        return login_cmd(&argv[1..]).await;
    }
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let cfg = Arc::new(Config::parse()?);
    let id = Arc::new(Identity::load_or_create(&cfg.key)?);
    let tools = Arc::new(match &cfg.tools {
        Some(p) => ToolRegistry::load(p)?,
        None => ToolRegistry::builtin(),
    });
    let mut policy = Policy::new().with_static_keys(cfg.allow.clone());
    if cfg.allow_any {
        policy = policy.allow_any();
    }
    let policy = policy.with_file(&cfg.devices_path())?;
    let paired = policy.devices().len();
    // 项目根目录：规范化后保存，不存在的给出提示并忽略
    let mut roots = Vec::new();
    for r in &cfg.roots {
        match r.canonicalize() {
            Ok(p) if p.is_dir() => roots.push(p),
            _ => eprintln!("warning: --root {} is not an existing directory, ignored", r.display()),
        }
    }
    let state = HostState::new(id.clone(), policy, tools, roots.clone()).with_accounts(cfg.trust_accounts, &cfg.device_name);

    println!("host public key: {}", id.public_hex());
    println!("tools: {}", state.tools.names().join(", "));
    println!("paired devices: {paired} ({})", cfg.devices_path().display());
    if roots.is_empty() {
        println!("project roots: none (默认是家目录；当前被 --no-root 关闭或家目录不可用，加 --root DIR 可指定)");
    } else {
        println!("project roots: {}", roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", "));
    }
    if cfg.trust_accounts {
        println!("accounts: devices of this host's account are admitted; if this host has not joined an account yet it will print a device code to enter in the app");
    }
    println!("to pair a new device: start with --pair, or run `kill -USR1 {}`", std::process::id());
    if !cfg.allow_any && paired == 0 && cfg.allow.is_empty() && cfg.pair.is_none() && !cfg.trust_accounts {
        eprintln!("warning: no paired devices yet, every device will be rejected until you open a pairing window");
    }

    if let Some(secs) = cfg.pair {
        let token = state.open_pairing(Duration::from_secs(secs))?;
        announce_pairing(&cfg, &state, &token, secs);
    }
    // 运行中重新打开配对窗口：kill -USR1 <pid>
    {
        let (cfg, state) = (cfg.clone(), state.clone());
        tokio::spawn(async move {
            let Ok(mut sig) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined1()) else { return };
            while sig.recv().await.is_some() {
                match state.open_pairing(Duration::from_secs(DEFAULT_PAIR_SECS)) {
                    Ok(token) => announce_pairing(&cfg, &state, &token, DEFAULT_PAIR_SECS),
                    Err(e) => eprintln!("cannot open pairing window: {e:#}"),
                }
            }
        });
    }

    run_forever(cfg.server.clone(), cfg.pin.clone(), state).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::fmt_unix;

    #[test]
    fn formats_unix_time_as_utc_dates() {
        assert_eq!(fmt_unix(0), "1970-01-01 00:00 UTC");
        assert_eq!(fmt_unix(951_782_400), "2000-02-29 00:00 UTC", "闰日");
        assert_eq!(fmt_unix(1_700_000_000), "2023-11-14 22:13 UTC");
        assert_eq!(fmt_unix(4_102_444_800 - 60), "2099-12-31 23:59 UTC");
    }
}
