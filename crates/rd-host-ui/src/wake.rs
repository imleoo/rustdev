//! 单实例：程序已在跑时，再次启动就经本地 IPC（Windows 命名管道 / Unix Domain Socket）
//! 请它把窗口亮出来，自己退出。
//!
//! IPC 通道存在 ⇔ 引擎在跑（`ipc::spawn` 随 `run_forever` 启停）。引擎没跑时连不上，
//! 本次启动正常开 UI。任何一步失败宁可多开一个 UI，也不开不了界面。

#[cfg(windows)]
pub fn wake_running_host() -> bool {
    use anyhow::Context;
    use rd_host::ipc::{default_host_dir, pipe_name, HostReply, HostRequest};
    use std::io::ErrorKind;
    use tokio::net::windows::named_pipe::ClientOptions;

    let pipe = pipe_name(&default_host_dir());
    let ask = || -> anyhow::Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(async {
            let mut client = None;
            for _ in 0..3 {
                match ClientOptions::new().open(&pipe) {
                    Ok(c) => {
                        client = Some(c);
                        break;
                    }
                    // ERROR_PIPE_BUSY：所有实例都在忙，短暂重试
                    Err(e) if e.raw_os_error() == Some(231) => tokio::time::sleep(std::time::Duration::from_millis(80)).await,
                    Err(e) => return Err(e).context(format!("connect {pipe}")),
                }
            }
            let mut client = client.ok_or_else(|| anyhow::anyhow!("pipe busy"))?;
            rd_host::ipc::write_frame(&mut client, &serde_json::to_vec(&HostRequest::ShowWindow)?).await?;
            let bytes = rd_host::ipc::read_frame(&mut client).await?;
            match serde_json::from_slice::<HostReply>(&bytes)? {
                HostReply::Ok => Ok(()),
                r => anyhow::bail!("unexpected reply: {r:?}"),
            }
        })
    };

    match ask() {
        Ok(()) => {
            println!("RustDev 宿主机已在后台运行，已请求它显示界面。");
            true
        }
        Err(e) if e.downcast_ref::<std::io::Error>().is_some_and(|io| io.kind() == ErrorKind::NotFound) => false,
        Err(e) => {
            eprintln!("warning: wake existing host failed: {e:#}");
            false
        }
    }
}

#[cfg(unix)]
pub fn wake_running_host() -> bool {
    use rd_host::ipc::{default_host_dir, socket_path, HostReply, HostRequest};
    use std::io::ErrorKind;

    let path = socket_path(&default_host_dir());
    if !path.exists() {
        return false;
    }
    let ask = || -> anyhow::Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(async {
            let mut client = tokio::net::UnixStream::connect(&path).await?;
            rd_host::ipc::write_frame(&mut client, &serde_json::to_vec(&HostRequest::ShowWindow)?).await?;
            let bytes = rd_host::ipc::read_frame(&mut client).await?;
            match serde_json::from_slice::<HostReply>(&bytes)? {
                HostReply::Ok => Ok(()),
                r => anyhow::bail!("unexpected reply: {r:?}"),
            }
        })
    };

    match ask() {
        Ok(()) => {
            println!("RustDev 宿主机已在后台运行，已请求它显示界面。");
            true
        }
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|io| matches!(io.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused)) =>
        {
            false
        }
        Err(e) => {
            eprintln!("warning: wake existing host failed: {e:#}");
            false
        }
    }
}
