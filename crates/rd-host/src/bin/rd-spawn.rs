//! rd-spawn：把一个宿主机已登记的工具放进宿主机会话里启动，手机端立刻可以接管。
//!
//! 用法：`rd-spawn TOOL [--cwd DIR] [--rows N] [--cols N] [--pipe NAME]`
//! 在终端里 `cd` 到项目目录后执行 `rd-spawn claude`，claude 就跑在宿主机进程守护的
//! PTY 会话里——本终端随后关闭不影响它，手机 App 会话列表下拉刷新即可接管。
//!
//! 与宿主机的通信走本地命名管道（`rd-host/src/ipc.rs`），仅限本机当前用户。

#[cfg(windows)]
const USAGE: &str = "usage: rd-spawn TOOL [--cwd DIR] [--rows N] [--cols N] [--pipe NAME]";

fn main() {
    #[cfg(windows)]
    {
        if let Err(e) = real_main() {
            eprintln!("✗ {e:#}");
            std::process::exit(1);
        }
    }
    #[cfg(not(windows))]
    {
        eprintln!("rd-spawn 只支持 Windows 宿主机");
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn real_main() -> anyhow::Result<()> {
    use anyhow::Context;
    use rd_host::ipc::{
        default_host_dir, pipe_name, HostReply, HostRequest, SpawnReply, SpawnRequest,
    };
    use std::io::ErrorKind;
    use tokio::net::windows::named_pipe::ClientOptions;

    let mut args = std::env::args().skip(1);
    let Some(tool) = args.next() else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let (mut cwd, mut rows, mut cols, mut pipe) = (None, 24u16, 100u16, None::<String>);
    while let Some(a) = args.next() {
        let mut val = || {
            args.next()
                .ok_or_else(|| anyhow::anyhow!("{a} needs a value"))
        };
        match a.as_str() {
            "--cwd" => cwd = Some(val()?),
            "--rows" => rows = val()?.parse()?,
            "--cols" => cols = val()?.parse()?,
            "--pipe" => pipe = Some(val()?),
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => anyhow::bail!("unknown argument {other}\n{USAGE}"),
        }
    }
    let pipe = pipe.map_or_else(|| pipe_name(&default_host_dir()), String::from);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let reply = rt.block_on(async {
        // ERROR_PIPE_BUSY：所有管道实例都在忙，短暂重试几次
        let mut client = None;
        for _ in 0..3 {
            match ClientOptions::new().open(&pipe) {
                Ok(c) => {
                    client = Some(c);
                    break;
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    anyhow::bail!("找不到宿主机：管道 {pipe} 不存在。\n请先启动 rd-host-ui（或 rd-host.exe），再执行 rd-spawn。");
                }
                Err(e) if e.raw_os_error() == Some(231) => tokio::time::sleep(std::time::Duration::from_millis(80)).await, // ERROR_PIPE_BUSY
                Err(e) => return Err(e).context(format!("connect {pipe}")),
            }
        }
        let mut client = client.ok_or_else(|| anyhow::anyhow!("管道 {pipe} 繁忙，请稍后重试"))?;
        let cwd = match &cwd {
            Some(p) => Some(p.clone()),
            None => std::env::current_dir().ok().map(|p| p.to_string_lossy().into_owned()),
        };
        let req = HostRequest::Spawn(SpawnRequest { tool, cwd, rows, cols });
        rd_host::ipc::write_frame(&mut client, &serde_json::to_vec(&req)?).await?;
        let bytes = rd_host::ipc::read_frame(&mut client).await?;
        Ok(serde_json::from_slice::<HostReply>(&bytes)?)
    })?;

    match reply {
        HostReply::Spawn(SpawnReply::Ok { session_id, name }) => {
            println!("✓ 会话 #{session_id}（{name}）已在宿主机里启动，终端关闭不影响它。");
            println!("  在手机 App 的会话列表下拉刷新即可看到并接管。");
            Ok(())
        }
        HostReply::Spawn(SpawnReply::Err { message }) => {
            anyhow::bail!("创建失败：{}", rd_core::msg::render(&message, true))
        }
        HostReply::Ok | HostReply::NoUi => anyhow::bail!("宿主机返回了意外的应答"),
    }
}
