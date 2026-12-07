//! 客户端一站式连接：连 server、认证、路由到宿主机、端到端握手、协议 Hello。
//! 手机 App 的 Rust 桥接层、命令行客户端与测试共用，避免各写一遍。

use crate::{
    e2e::{self, Conn},
    link::Link,
    noise::Identity,
    proto::{ClientMsg, HostMsg, MsgConn, PROTO_VERSION},
    wire::{Frame, FrameType},
};
use anyhow::{anyhow, bail, Result};
use std::time::Duration;

const ROUTE_TIMEOUT: Duration = Duration::from_secs(10);

/// 连接到指定宿主机并完成协议握手，返回可收发 L3 消息的连接。
///
/// - `server_url`：`ws://` 或（启用 `tls` feature 时）`wss://`
/// - `host_public`：宿主机公钥，32 字节
/// - `pin`：非空时钉扎 server 公钥，不匹配即失败
pub async fn connect_host(server_url: &str, id: &Identity, host_public: &[u8], pin: Option<&[u8]>) -> Result<MsgConn> {
    if host_public.len() != crate::wire::DEVICE_ID_LEN {
        bail!("host public key must be {} bytes", crate::wire::DEVICE_ID_LEN);
    }
    let mut link = Link::connect(server_url, id, pin).await?;
    link.tx.send(Frame::new(FrameType::Route, 0, host_public.to_vec())).await?;

    let opened = tokio::time::timeout(ROUTE_TIMEOUT, async {
        loop {
            let f = link.rx.recv().await.ok_or_else(|| anyhow!("link closed before ConnOpen"))?;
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
    let mut m = MsgConn::new(sc);
    m.send(&ClientMsg::Hello { version: PROTO_VERSION }).await?;
    match tokio::time::timeout(ROUTE_TIMEOUT, m.recv::<HostMsg>()).await.map_err(|_| anyhow!("host did not answer Hello"))?? {
        HostMsg::Hello { version } if version == PROTO_VERSION => Ok(m),
        HostMsg::Error(e) => bail!("host refused: {e}"),
        other => bail!("unexpected reply to Hello: {other:?}"),
    }
}

/// 配对：在宿主机打开的配对窗口内，凭一次性令牌把本设备加入宿主机白名单。
/// 成功后宿主机会关闭这条连接，调用方随后用 [`connect_host`] 正常连接。
pub async fn pair_host(
    server_url: &str,
    id: &Identity,
    host_public: &[u8],
    pin: Option<&[u8]>,
    token: &[u8],
    device_name: &str,
) -> Result<()> {
    let mut m = connect_host(server_url, id, host_public, pin).await?;
    m.send(&ClientMsg::Pair { token: token.to_vec(), name: device_name.to_string() }).await?;
    match tokio::time::timeout(ROUTE_TIMEOUT, m.recv::<HostMsg>()).await.map_err(|_| anyhow!("host did not answer Pair"))?? {
        HostMsg::Paired => Ok(()),
        HostMsg::Error(e) => bail!("pairing refused: {e}"),
        other => bail!("unexpected reply to Pair: {other:?}"),
    }
}
