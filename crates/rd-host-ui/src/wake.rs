//! 单实例：程序已在跑时，再次启动就经本地 IPC（Windows 命名管道 / Unix Domain Socket）
//! 请它把窗口亮出来，自己退出。
//!
//! IPC 通道存在 ⇔ 引擎在跑（`ipc::spawn` 随 `run_forever` 启停）。引擎没跑时连不上，
//! 本次启动正常开 UI。只有带图形界面的宿主会返回 Ok；无界面 rd-host/TUI 返回 NoUi，
//! 此时给出明确提示而不是静默退出。任何一步失败宁可多开一个 UI，也不开不了界面。

enum Wake {
    Woke,
    Headless,
}

fn report(result: anyhow::Result<Wake>) -> bool {
    match result {
        Ok(Wake::Woke) => {
            println!("RustDev 宿主机已在后台运行，已请求它显示界面。");
            true
        }
        Ok(Wake::Headless) => {
            eprintln!("已有无界面宿主机（rd-host 服务或 TUI）正在运行；请先停止它，或设置不同的 RD_HOST_DIR 后再启动桌面界面。");
            true
        }
        Err(e) => {
            eprintln!("warning: wake existing host failed: {e:#}");
            false
        }
    }
}

#[cfg(windows)]
pub fn wake_running_host() -> bool {
    use anyhow::Context;
    use rd_host::ipc::{default_host_dir, pipe_name, HostReply, HostRequest};
    use std::io::ErrorKind;
    use tokio::net::windows::named_pipe::ClientOptions;

    let pipe = pipe_name(&default_host_dir());
    let ask = || -> anyhow::Result<Wake> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let mut client = None;
            for _ in 0..3 {
                match ClientOptions::new().open(&pipe) {
                    Ok(c) => {
                        client = Some(c);
                        break;
                    }
                    // ERROR_PIPE_BUSY：所有实例都在忙，短暂重试
                    Err(e) if e.raw_os_error() == Some(231) => {
                        tokio::time::sleep(std::time::Duration::from_millis(80)).await
                    }
                    Err(e) => return Err(e).context(format!("connect {pipe}")),
                }
            }
            let mut client = client.ok_or_else(|| anyhow::anyhow!("pipe busy"))?;
            rd_host::ipc::write_frame(&mut client, &serde_json::to_vec(&HostRequest::ShowWindow)?)
                .await?;
            let bytes = rd_host::ipc::read_frame(&mut client).await?;
            match serde_json::from_slice::<HostReply>(&bytes)? {
                HostReply::Ok => Ok(Wake::Woke),
                HostReply::NoUi => Ok(Wake::Headless),
                r => anyhow::bail!("unexpected reply: {r:?}"),
            }
        })
    };
    match ask() {
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == ErrorKind::NotFound) =>
        {
            false
        }
        other => report(other),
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
    let ask = || -> anyhow::Result<Wake> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let mut client = tokio::net::UnixStream::connect(&path).await?;
            rd_host::ipc::write_frame(&mut client, &serde_json::to_vec(&HostRequest::ShowWindow)?)
                .await?;
            let bytes = rd_host::ipc::read_frame(&mut client).await?;
            match serde_json::from_slice::<HostReply>(&bytes)? {
                HostReply::Ok => Ok(Wake::Woke),
                HostReply::NoUi => Ok(Wake::Headless),
                r => anyhow::bail!("unexpected reply: {r:?}"),
            }
        })
    };
    match ask() {
        Err(e)
            if e.downcast_ref::<std::io::Error>().is_some_and(|io| {
                matches!(
                    io.kind(),
                    ErrorKind::NotFound | ErrorKind::ConnectionRefused
                )
            }) =>
        {
            false
        }
        other => report(other),
    }
}
