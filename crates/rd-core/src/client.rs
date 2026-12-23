//! 客户端一站式连接：连 server、认证、路由到宿主机、端到端握手、协议 Hello。
//! 手机 App 的 Rust 桥接层、命令行客户端与测试共用，避免各写一遍。

use crate::{
    e2e::{self, Conn},
    link::Link,
    noise::Identity,
    proto::{ClientMsg, HostMsg, MsgConn, MIN_CLIENT_VERSION, PROTO_VERSION},
    wire::{Frame, FrameType},
};
use anyhow::{anyhow, bail, Result};
use std::time::Duration;

const ROUTE_TIMEOUT: Duration = Duration::from_secs(10);

/// 解析宿主机 Hello 拒绝信息里的协议版本范围，如 `expected Hello with version 4..=6`。
/// 返回 `(最低, 最高)`；无法解析返回 `None`。
fn parse_hello_range(e: &str) -> Option<(u16, u16)> {
    let rest = e.strip_prefix("expected Hello with version ")?;
    let (lo, hi) = rest.split_once("..=")?;
    Some((lo.parse().ok()?, hi.parse().ok()?))
}

/// 按两端版本号判断该升级哪一端。宿主机支持范围 [lo, hi]（编译时写死），客户端版本是 `PROTO_VERSION`。
/// 宿主机只在客户端版本落在范围**之外**时才拒绝（`handler.rs` 的 hello），所以走到这里必然在范围外：
/// - `PROTO_VERSION > hi`：宿主机太旧，升级宿主机（最常见：新 App 连旧宿主机）
/// - `PROTO_VERSION < lo`：App 太旧，升级 App
/// - 无法解析时退回中性提示，不误导用户升级错误的一端
fn version_mismatch_error(e: &str) -> String {
    match parse_hello_range(e) {
        Some((lo, hi)) => {
            if PROTO_VERSION > hi {
                format!("宿主机版本太旧，不支持这个客户端（需要协议版本 {lo}..={hi}）：{e}")
            } else {
                format!("App 版本太旧，不支持这个宿主机（需要协议版本 {lo}..={hi}），请升级 App")
            }
        }
        None => format!("协议版本不匹配：{e}"),
    }
}

/// 连接到指定宿主机并完成协议握手，返回可收发 L3 消息的连接。参数见 [`connect_host_versioned`]。
pub async fn connect_host(
    server_url: &str,
    id: &Identity,
    host_public: &[u8],
    pin: Option<&[u8]>,
) -> Result<MsgConn> {
    Ok(connect_host_versioned(server_url, id, host_public, pin)
        .await?
        .0)
}

/// 同 [`connect_host`]，另外返回握手定下的协议版本：宿主机比客户端旧时按它支持的版本重连一次，
/// 调用方按返回的版本决定能发哪些消息。
///
/// - `server_url`：`ws://` 或（启用 `tls` feature 时）`wss://`
/// - `host_public`：宿主机公钥，32 字节
/// - `pin`：非空时钉扎 server 公钥，不匹配即失败
pub async fn connect_host_versioned(
    server_url: &str,
    id: &Identity,
    host_public: &[u8],
    pin: Option<&[u8]>,
) -> Result<(MsgConn, u16)> {
    let mut version = PROTO_VERSION;
    loop {
        let mut m = open_conn(server_url, id, host_public, pin).await?;
        m.send(&ClientMsg::Hello { version }).await?;
        match tokio::time::timeout(ROUTE_TIMEOUT, m.recv::<HostMsg>())
            .await
            .map_err(|_| anyhow!("host did not answer Hello"))??
        {
            HostMsg::Hello { version: v } if v == version => return Ok((m, version)),
            HostMsg::Error(e) if e.starts_with("expected Hello") => {
                match fallback_version(&e, version) {
                    Some(older) => {
                        m.close().await;
                        version = older;
                    }
                    None => bail!("{}", version_mismatch_error(&e)),
                }
            }
            HostMsg::Error(e) => bail!("host refused: {e}"),
            other => bail!("unexpected reply to Hello: {other:?}"),
        }
    }
}

/// 宿主机拒绝了 `tried`：它支持的最高版本更旧、且客户端还能说，就用它再试。
fn fallback_version(e: &str, tried: u16) -> Option<u16> {
    let (_, hi) = parse_hello_range(e)?;
    (hi < tried && hi >= MIN_CLIENT_VERSION).then_some(hi)
}

async fn open_conn(
    server_url: &str,
    id: &Identity,
    host_public: &[u8],
    pin: Option<&[u8]>,
) -> Result<MsgConn> {
    if host_public.len() != crate::wire::DEVICE_ID_LEN {
        bail!(
            "host public key must be {} bytes",
            crate::wire::DEVICE_ID_LEN
        );
    }
    let mut link = Link::connect(server_url, id, pin).await?;
    link.tx
        .send(Frame::new(FrameType::Route, 0, host_public.to_vec()))
        .await?;

    let opened = tokio::time::timeout(ROUTE_TIMEOUT, async {
        loop {
            let f = link
                .rx
                .recv()
                .await
                .ok_or_else(|| anyhow!("link closed before ConnOpen"))?;
            match f.ftype {
                FrameType::ConnOpen => return Ok::<_, anyhow::Error>(f),
                FrameType::Error => bail!("server: {}", String::from_utf8_lossy(&f.payload)),
                _ => {}
            }
        }
    })
    .await
    .map_err(|_| anyhow!("timed out waiting for the host"))??;

    let conn = Conn::opened(opened, link.tx.clone(), link.rx)?;
    let sc = e2e::initiate(conn, id, host_public).await?;
    Ok(MsgConn::new(sc))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_back_only_to_an_older_version_the_client_can_still_speak() {
        let e = |hi: u16| format!("expected Hello with version 4..={hi}");
        assert_eq!(fallback_version(&e(7), 8), Some(7));
        assert_eq!(fallback_version(&e(6), 8), Some(6));
        assert_eq!(fallback_version(&e(5), 8), None, "5 以下缺带编号请求");
        assert_eq!(fallback_version(&e(8), 8), None, "不能原地重试");
        assert_eq!(fallback_version("expected Hello", 8), None);
    }

    /// 宿主机只在客户端版本落在 [lo, hi] 之外时才拒绝，所以两个方向分别是：
    /// 客户端版本 > hi（宿主机太旧，最常见）与客户端版本 < lo（App 太旧）。
    /// 范围按 `PROTO_VERSION` 相对构造，升协议版本不会让场景悄悄失效。
    #[test]
    fn hello_rejection_points_at_the_right_end() {
        // 宿主机范围上限低于客户端版本 → 宿主机太旧
        let host_old = version_mismatch_error("expected Hello with version 1..=2");
        assert!(
            host_old.contains("宿主机版本太旧"),
            "客户端版本高于宿主机范围上限时应报宿主机太旧：{host_old}"
        );
        assert!(
            host_old.contains("1..=2"),
            "要带上宿主机支持的范围：{host_old}"
        );

        // 宿主机范围下限高于客户端版本 → App 太旧
        let app_old = version_mismatch_error(&format!(
            "expected Hello with version {}..={}",
            PROTO_VERSION + 1,
            PROTO_VERSION + 3
        ));
        assert!(
            app_old.contains("请升级 App") || app_old.contains("App 版本太旧"),
            "客户端版本低于宿主机范围下限时应提示升级 App：{app_old}"
        );
        assert_ne!(host_old, app_old, "两种情况的文案必须不同");
    }

    #[test]
    fn unparseable_rejection_falls_back_to_neutral_hint() {
        let e = version_mismatch_error("expected Hello with version something");
        assert!(
            e.contains("协议版本不匹配"),
            "解析不了就退回中性提示，不误导用户：{e}"
        );
    }
}
