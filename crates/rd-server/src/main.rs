use anyhow::{bail, Context, Result};
use rd_core::noise::Identity;
use rd_server::accounts::{
    clock::SystemClock,
    sender::{DevSender, ResendEmail, SharedSender, TencentSms, TencentSmsConfig},
    AccountConfig, Accounts, Registration,
};
use rd_server::{serve, AdminOpts, Limits, ServerOpts};
use std::{collections::HashSet, path::PathBuf, sync::Arc};
use tokio::net::TcpListener;

const USAGE: &str = "usage: rd-server [--bind ADDR] [--key FILE] [--dev-open-routing]
  账号功能（必须给 --accounts，否则没有任何设备能路由到另一台设备）：
    --accounts DIR                账号库目录（含 accounts.redb 与 pepper，请备份）
    --registration open|allowlist|closed   默认 allowlist
    --allow-contact VALUE         允许注册的邮箱，可重复
    --country-codes 86,1          允许的手机号国家码，默认 86
    --sms none|dev|tencent        短信通道，默认 none
    --email none|dev|resend       邮件通道，默认 none
    --sms-daily-cap N             短信滚动 24 小时全站上限，默认 300
    --email-daily-cap N           邮件滚动 24 小时全站上限，默认 100
  运营后台（需要 --accounts；只监听环回地址，经 SSH 隧道访问）：
    --admin-bind ADDR             如 127.0.0.1:18444；不给则不启动
    --admin-token-file FILE       访问令牌文件，不存在则生成（权限 0600），默认 DIR/admin.token
    --admin-allow-host HOST       经反向代理公开访问后台时，放行代理转来的 Host（站点域名），可重复；默认只认环回名
  密钥只从环境变量读取（用 systemd EnvironmentFile，权限 0600）：
    RESEND_API_KEY, RESEND_FROM
    TENCENT_SECRET_ID, TENCENT_SECRET_KEY, TENCENT_SMS_APP_ID, TENCENT_SMS_TEMPLATE_ID,
    TENCENT_SMS_REGION(默认 ap-singapore), TENCENT_SMS_SIGN(可空), TENCENT_SMS_PARAMS(1 或 2，默认 2)";

fn env(name: &str) -> Result<String> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .with_context(|| format!("环境变量 {name} 未设置"))
}

fn build_sms(kind: &str) -> Result<Option<SharedSender>> {
    Ok(match kind {
        "none" => None,
        "dev" => {
            eprintln!("warning: --sms dev 会把验证码写进日志，只能用于本机开发。");
            Some(Arc::new(DevSender))
        }
        "tencent" => Some(Arc::new(TencentSms::new(TencentSmsConfig {
            secret_id: env("TENCENT_SECRET_ID")?,
            secret_key: env("TENCENT_SECRET_KEY")?,
            region: std::env::var("TENCENT_SMS_REGION").unwrap_or_else(|_| "ap-singapore".into()),
            sdk_app_id: env("TENCENT_SMS_APP_ID")?,
            template_id: env("TENCENT_SMS_TEMPLATE_ID")?,
            sign_name: std::env::var("TENCENT_SMS_SIGN")
                .ok()
                .filter(|s| !s.is_empty()),
            template_params: std::env::var("TENCENT_SMS_PARAMS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(2),
        }))),
        other => bail!("未知的 --sms 值 {other}"),
    })
}

fn build_email(kind: &str) -> Result<Option<SharedSender>> {
    Ok(match kind {
        "none" => None,
        "dev" => {
            eprintln!("warning: --email dev 会把验证码写进日志，只能用于本机开发。");
            Some(Arc::new(DevSender))
        }
        "resend" => Some(Arc::new(ResendEmail::new(
            env("RESEND_API_KEY")?,
            env("RESEND_FROM")?,
        ))),
        other => bail!("未知的 --email 值 {other}"),
    })
}

/// 读取访问令牌；不存在则生成 256 位随机令牌并以 0600 写入。
fn load_or_create_token(path: &std::path::Path) -> Result<String> {
    use std::io::Write;
    if let Ok(t) = std::fs::read_to_string(path) {
        let t = t.trim().to_string();
        anyhow::ensure!(t.len() >= 24, "{} 里的令牌太短", path.display());
        return Ok(t);
    }
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("os randomness: {e}"))?;
    let t = hex::encode(b);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(path)
        .with_context(|| format!("create {}", path.display()))?;
    writeln!(f, "{t}")?;
    Ok(t)
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let mut bind = "127.0.0.1:8443".to_string();
    let mut key = PathBuf::from("server.key");
    let mut limits = Limits::default();
    let mut accounts_dir: Option<PathBuf> = None;
    let mut cfg = AccountConfig::default();
    let (mut registration, mut allow) = ("allowlist".to_string(), HashSet::new());
    let (mut sms, mut email) = ("none".to_string(), "none".to_string());
    let (mut admin_bind, mut admin_token): (Option<String>, Option<PathBuf>) = (None, None);
    let mut admin_hosts: Vec<String> = vec![];
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = |n: &str| args.next().with_context(|| format!("{n} needs a value"));
        match a.as_str() {
            "--bind" => bind = val("--bind")?,
            "--key" => key = val("--key")?.into(),
            // 仅本机开发：不要求同一账号。绝不要在对外暴露的 server 上使用。
            "--dev-open-routing" => limits.require_account = false,
            "--accounts" => accounts_dir = Some(val("--accounts")?.into()),
            "--registration" => registration = val("--registration")?,
            "--allow-contact" => {
                let v = val("--allow-contact")?;
                let c = rd_server::accounts::contact::parse(
                    &v,
                    &["86".into(), "1".into(), "44".into()],
                )
                .map_err(|e| anyhow::anyhow!("--allow-contact {v}: {e:?}"))?;
                allow.insert(c.canonical);
            }
            "--country-codes" => {
                cfg.allowed_country_codes = val("--country-codes")?
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            }
            "--admin-bind" => admin_bind = Some(val("--admin-bind")?),
            "--admin-token-file" => admin_token = Some(val("--admin-token-file")?.into()),
            "--admin-allow-host" => admin_hosts.push(val("--admin-allow-host")?),
            "--sms" => sms = val("--sms")?,
            "--email" => email = val("--email")?,
            "--sms-daily-cap" => {
                cfg.sms_daily_cap = val("--sms-daily-cap")?.parse().context("--sms-daily-cap")?
            }
            "--email-daily-cap" => {
                cfg.email_daily_cap = val("--email-daily-cap")?
                    .parse()
                    .context("--email-daily-cap")?
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => bail!("unknown argument {other}\n{USAGE}"),
        }
    }
    cfg.registration = match registration.as_str() {
        "open" => Registration::Open,
        "allowlist" => Registration::Allowlist(allow),
        "closed" => Registration::Closed,
        other => bail!("未知的 --registration 值 {other}"),
    };

    let identity = Identity::load_or_create(&key)?;
    println!("server public key: {}", identity.public_hex());
    let accounts = match &accounts_dir {
        Some(dir) => {
            let a = Accounts::open(
                dir,
                cfg.clone(),
                build_sms(&sms)?,
                build_email(&email)?,
                Arc::new(SystemClock),
            )?;
            println!(
                "accounts: {} (registration {registration}, sms {sms}, email {email})",
                dir.display()
            );
            if matches!(cfg.registration, Registration::Open) {
                eprintln!("warning: 开放注册会被刷短信与邮件，全站每日上限（短信 {}、邮件 {}）是最后一道防线。", cfg.sms_daily_cap, cfg.email_daily_cap);
            }
            Some(a)
        }
        None => None,
    };
    let listener = TcpListener::bind(&bind)
        .await
        .with_context(|| format!("bind {bind}"))?;
    println!("listening on ws://{bind}/ws");
    if !limits.require_account {
        eprintln!("warning: --dev-open-routing is on, any authenticated device can reach any other device. Development only.");
    }
    if accounts_dir.is_none() && limits.require_account {
        eprintln!("warning: no --accounts given, so no device can reach another device. Pass --accounts DIR.");
    }
    let admin = match (&admin_bind, &accounts_dir) {
        (Some(addr), Some(dir)) => {
            let ip: std::net::SocketAddr = addr
                .parse()
                .with_context(|| format!("--admin-bind {addr}"))?;
            anyhow::ensure!(
                ip.ip().is_loopback(),
                "--admin-bind 只能是环回地址（如 127.0.0.1:18444），请用 SSH 隧道访问"
            );
            let path = admin_token.unwrap_or_else(|| dir.join("admin.token"));
            let token = load_or_create_token(&path)?;
            let l = TcpListener::bind(ip)
                .await
                .with_context(|| format!("bind admin {addr}"))?;
            println!(
                "admin console: http://{addr}/  (token file: {})",
                path.display()
            );
            Some(AdminOpts {
                listener: l,
                token,
                allowed_hosts: admin_hosts.clone(),
            })
        }
        (Some(_), None) => bail!("--admin-bind 需要同时给 --accounts"),
        _ => None,
    };
    serve(
        listener,
        ServerOpts {
            identity,
            tap: None,
            limits,
            accounts,
            admin,
        },
    )
    .await
}
