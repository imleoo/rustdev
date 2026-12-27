//! 客户端一站式连接：连 server、认证、路由到宿主机、端到端握手、协议 Hello。
//! 手机 App 的 Rust 桥接层、命令行客户端与测试共用，避免各写一遍。

use crate::{
    e2e::{self, Conn},
    link::Link,
    noise::Identity,
    proto::{ClientMsg, HostMsg, MsgConn, ProtoVersion, PROTO_VERSION},
    wire::{Frame, FrameType},
};
use anyhow::{anyhow, bail, Result};
use std::time::Duration;

const ROUTE_TIMEOUT: Duration = Duration::from_secs(10);

/// 连接到指定宿主机并完成协议握手，返回可收发 L3 消息的连接。
/// 两端大版本必须相同；协商出的版本在 [`MsgConn::peer`]。
///
/// - `server_url`：`ws://` 或（启用 `tls` feature 时）`wss://`
/// - `host_public`：宿主机公钥，32 字节
/// - `pin`：非空时钉扎 server 公钥，不匹配即失败
pub async fn connect_host(
    server_url: &str,
    id: &Identity,
    host_public: &[u8],
    pin: Option<&[u8]>,
) -> Result<MsgConn> {
    negotiate(|offer| hello(server_url, id, host_public, pin, offer)).await
}

/// 宿主机对一次握手的回答：连上了，或它给出的拒绝原因。
type Answer<T> = std::result::Result<T, String>;

/// 先报当前版本；旧宿主机（只接受完全相同的版本）拒绝时，按它报出的版本再连一次。
async fn negotiate<T, F>(mut dial: impl FnMut(u16) -> F) -> Result<T>
where
    F: std::future::Future<Output = Result<Answer<T>>>,
{
    let mut refusal = match dial(PROTO_VERSION).await? {
        Ok(conn) => return Ok(conn),
        Err(e) => e,
    };
    if let Some(older) = older_host_version(&refusal) {
        match dial(older).await? {
            Ok(conn) => return Ok(conn),
            Err(e) => refusal = e,
        }
    }
    bail!("host refused: {refusal}")
}

/// 从旧宿主机的拒绝原因 `…（宿主机 11，…` 里取出它的版本号；只认同一大版本里比当前旧的。
fn older_host_version(refusal: &str) -> Option<u16> {
    let rest = refusal.split_once("宿主机 ")?.1;
    let wire: u16 = rest.split_once('，')?.0.parse().ok()?;
    let host = ProtoVersion::from_wire(wire);
    let mine = ProtoVersion::CURRENT;
    (host.major == mine.major && host.minor < mine.minor).then_some(wire)
}

async fn hello(
    server_url: &str,
    id: &Identity,
    host_public: &[u8],
    pin: Option<&[u8]>,
    offer: u16,
) -> Result<Answer<MsgConn>> {
    let mut m = open_conn(server_url, id, host_public, pin).await?;
    m.send(&ClientMsg::Hello { version: offer }).await?;
    match tokio::time::timeout(ROUTE_TIMEOUT, m.recv::<HostMsg>())
        .await
        .map_err(|_| anyhow!("host did not answer Hello"))??
    {
        HostMsg::Hello { version } => {
            let offered = ProtoVersion::from_wire(offer);
            let agreed = ProtoVersion::from_wire(version);
            if offered.negotiate(agreed) != Some(agreed) {
                bail!("host answered with an unexpected version: {agreed}");
            }
            m.peer = agreed;
            Ok(Ok(m))
        }
        HostMsg::Error(e) => Ok(Err(e)),
        other => bail!("unexpected reply to Hello: {other:?}"),
    }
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
mod negotiate_tests {
    use super::*;

    /// 只接受 `only` 这一个版本的旧宿主机。
    async fn dial_old(only: u16) -> (Result<u16>, Vec<u16>) {
        let mut offers = Vec::new();
        let result = negotiate(|offer| {
            offers.push(offer);
            async move {
                Ok(if offer == only {
                    Ok(offer)
                } else {
                    Err(format!(
                        "协议版本不一致（宿主机 {only}，客户端 {offer}），请把两端升级到同一版本"
                    ))
                })
            }
        })
        .await;
        (result, offers)
    }

    #[tokio::test]
    async fn an_exact_match_host_from_the_same_major_is_reached_on_the_second_try() {
        for old in [10, 11] {
            let (result, offers) = dial_old(old).await;
            assert_eq!(result.unwrap(), old);
            assert_eq!(offers, [PROTO_VERSION, old]);
        }
    }

    #[tokio::test]
    async fn a_host_from_another_major_is_not_retried() {
        let (result, offers) = dial_old(9).await;
        assert!(result.unwrap_err().to_string().contains("宿主机 9"));
        assert_eq!(offers, [PROTO_VERSION]);
    }

    #[test]
    fn version_numbers_on_the_wire() {
        for (wire, shown) in [
            (9, "9.0"),
            (10, "10.0"),
            (11, "10.1"),
            (1002, "10.2"),
            (1003, "10.3"),
            (1100, "11.0"),
        ] {
            let v = ProtoVersion::from_wire(wire);
            assert_eq!(v.to_string(), shown);
            if v.major >= 10 {
                assert_eq!(v.wire(), wire);
            }
        }
        // 新版本拒绝信息里的 `11.0` 不会被当成旧宿主机的版本号
        assert_eq!(
            older_host_version("协议版本不一致（宿主机 11.0，客户端 10.2）"),
            None
        );
    }
}
