//! 命令行客户端：配对，以及经 server 连到宿主机的端到端冒烟检查。

mod account;

use anyhow::{bail, Context, Result};
use rd_core::{
    client::{connect_host, pair_host},
    noise::Identity,
    proto::{ClientMsg, HostMsg},
};
use std::{path::PathBuf, time::Duration};

const USAGE: &str = "usage:
  rd-cli pair  --server URL --host HEX --token HEX [--name NAME] [--key FILE] [--pin HEX]
  rd-cli smoke --server URL --host HEX [--tool NAME] [--key FILE] [--pin HEX]
  rd-cli account ...   （账号：见 rd-cli account）";

struct Args {
    server: String,
    host: Vec<u8>,
    key: PathBuf,
    pin: Option<Vec<u8>>,
    token: Option<Vec<u8>>,
    name: String,
    tool: String,
}

fn parse(mut it: impl Iterator<Item = String>) -> Result<Args> {
    let mut a = Args { server: String::new(), host: vec![], key: "cli.key".into(), pin: None, token: None, name: "rd-cli".into(), tool: "shell".into() };
    while let Some(k) = it.next() {
        let mut val = || it.next().with_context(|| format!("{k} needs a value"));
        match k.as_str() {
            "--server" => a.server = val()?,
            "--host" => a.host = hex::decode(val()?).context("--host must be hex")?,
            "--key" => a.key = val()?.into(),
            "--pin" => a.pin = Some(hex::decode(val()?).context("--pin must be hex")?),
            "--token" => a.token = Some(hex::decode(val()?).context("--token must be hex")?),
            "--name" => a.name = val()?,
            "--tool" => a.tool = val()?,
            other => bail!("unknown argument {other}\n{USAGE}"),
        }
    }
    if a.server.is_empty() || a.host.is_empty() {
        bail!("--server and --host are required\n{USAGE}");
    }
    Ok(a)
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_default();
    if cmd == "account" {
        return account::run(args).await;
    }
    let a = parse(args)?;
    let id = Identity::load_or_create(&a.key)?;
    println!("client public key: {}", id.public_hex());

    match cmd.as_str() {
        "pair" => {
            let token = a.token.clone().context("--token is required")?;
            pair_host(&a.server, &id, &a.host, a.pin.as_deref(), &token, &a.name).await?;
            println!("paired");
        }
        "smoke" => smoke(&a, &id).await?,
        _ => bail!("{USAGE}"),
    }
    Ok(())
}

/// 新建会话、执行一条带算术的命令、检查输出里出现计算结果，最后结束会话。
async fn smoke(a: &Args, id: &Identity) -> Result<()> {
    let started = std::time::Instant::now();
    let mut m = connect_host(&a.server, id, &a.host, a.pin.as_deref()).await?;
    println!("connected in {:?}", started.elapsed());

    m.send(&ClientMsg::ListTools).await?;
    if let HostMsg::Tools(t) = m.recv::<HostMsg>().await? {
        println!("tools: {}", t.join(", "));
    }
    m.send(&ClientMsg::NewSession { tool: a.tool.clone(), cwd: None, rows: 24, cols: 80 }).await?;

    let marker = "rd-smoke-42";
    let mut screen = vec![];
    let mut session = None;
    let mut sent = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, m.recv::<HostMsg>()).await.context("timed out waiting for output")?? {
            HostMsg::Attached { session: s, .. } => session = Some(s),
            HostMsg::Snapshot(b) | HostMsg::Output(b) => {
                screen.extend(b);
                // 提示符出现后再发命令；终端里会回显命令本身，所以要等"算出的结果"而非命令文本
                if !sent && !screen.is_empty() {
                    m.send(&ClientMsg::Input(b"echo rd-smoke-$((6*7))\n".to_vec())).await?;
                    sent = true;
                }
                let text = String::from_utf8_lossy(&screen);
                if text.lines().any(|l| l.trim() == marker) {
                    println!("round trip ok: command output \"{marker}\" received after {:?}", started.elapsed());
                    break;
                }
            }
            HostMsg::Error(e) => bail!("host: {e}"),
            HostMsg::Exited { code, .. } => bail!("session exited early ({code:?})"),
            _ => {}
        }
    }
    if let Some(s) = session {
        m.send(&ClientMsg::Kill { session: s }).await?;
    }
    Ok(())
}
