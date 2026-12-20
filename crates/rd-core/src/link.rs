//! 设备到 server 的链路：WebSocket + Noise_XX 认证 + 帧收发。

use crate::noise::{Handshake, Identity, XX};
use crate::wire::{Frame, FrameType};
use anyhow::{anyhow, bail, Result};
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
const CHANNEL_DEPTH: usize = 256;
/// 心跳间隔，需明显小于 server 的空闲超时（默认 75 秒）。
pub const HEARTBEAT: Duration = Duration::from_secs(25);
/// 超过这么久一帧都没收到（server 每次心跳都会回 Ping）就当链路已死：手机切换网络后常见的半开连接不会自己报错。
const IDLE_TIMEOUT: Duration = Duration::from_secs(70);
/// 单次写入的上限；对端不再读时发送会一直阻塞。
const WRITE_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone)]
pub struct LinkTx(mpsc::Sender<Frame>);

impl LinkTx {
    pub async fn send(&self, f: Frame) -> Result<()> {
        self.0.send(f).await.map_err(|_| anyhow!("link closed"))
    }
}

pub struct Link {
    pub tx: LinkTx,
    pub rx: mpsc::Receiver<Frame>,
    /// 认证过程中得到的 server 静态公钥，调用方可据此做钉扎校验。
    pub server_key: Vec<u8>,
}

impl Link {
    /// 连接并完成认证。`pin` 非空时，server 公钥不匹配即失败。
    pub async fn connect(url: &str, id: &Identity, pin: Option<&[u8]>) -> Result<Link> {
        #[cfg(feature = "tls")]
        install_tls_provider();
        let (ws, _) = tokio_tungstenite::connect_async(url).await?;
        let (mut sink, mut stream) = ws.split();

        let server_key = tokio::time::timeout(AUTH_TIMEOUT, async {
            let mut hs = Handshake::initiator(XX, id, None)?;
            while !hs.finished() {
                if hs.my_turn() {
                    let m = hs.write(&[])?;
                    sink.send(Message::Binary(
                        Frame::new(FrameType::Auth, 0, m).encode().into(),
                    ))
                    .await?;
                } else {
                    let f = next_frame(&mut stream).await?;
                    if f.ftype != FrameType::Auth {
                        bail!("expected Auth frame during handshake, got {:?}", f.ftype);
                    }
                    hs.read(&f.payload)?;
                }
            }
            hs.remote_static()
                .ok_or_else(|| anyhow!("server did not present a static key"))
        })
        .await
        .map_err(|_| anyhow!("auth handshake timed out"))??;

        if let Some(p) = pin {
            if p != server_key.as_slice() {
                bail!("server key does not match pinned key");
            }
        }

        let (out_tx, mut out_rx) = mpsc::channel::<Frame>(CHANNEL_DEPTH);
        let (in_tx, in_rx) = mpsc::channel::<Frame>(CHANNEL_DEPTH);

        tokio::spawn(async move {
            // 定时 Ping：让 server 的空闲超时不会误杀正常连接，同时尽早发现半开连接
            let mut beat = tokio::time::interval(HEARTBEAT);
            beat.tick().await;
            loop {
                tokio::select! {
                    f = out_rx.recv() => match f {
                        Some(f) => {
                            if !matches!(tokio::time::timeout(WRITE_TIMEOUT, sink.send(Message::Binary(f.encode().into()))).await, Ok(Ok(()))) {
                                break;
                            }
                        }
                        None => break,
                    },
                    _ = beat.tick() => {
                        let ping = Frame::new(FrameType::Ping, 0, vec![]);
                        if !matches!(tokio::time::timeout(WRITE_TIMEOUT, sink.send(Message::Binary(ping.encode().into()))).await, Ok(Ok(()))) {
                            break;
                        }
                    }
                }
            }
            let _ = sink.close().await;
        });
        tokio::spawn(pump_frames(stream, IDLE_TIMEOUT, in_tx));

        Ok(Link {
            tx: LinkTx(out_tx),
            rx: in_rx,
            server_key,
        })
    }
}

/// 把收到的帧转给上层；超过 `idle` 没有任何帧、读出错或上层不再接收时结束，上层会看到通道关闭并重连。
async fn pump_frames<S>(mut stream: S, idle: Duration, in_tx: mpsc::Sender<Frame>)
where
    S: futures_util::Stream<
            Item = std::result::Result<Message, tokio_tungstenite::tungstenite::Error>,
        > + Unpin,
{
    while let Ok(Ok(f)) = tokio::time::timeout(idle, next_frame(&mut stream)).await {
        if in_tx.send(f).await.is_err() {
            break;
        }
    }
}

async fn next_frame<S>(stream: &mut S) -> Result<Frame>
where
    S: futures_util::Stream<
            Item = std::result::Result<Message, tokio_tungstenite::tungstenite::Error>,
        > + Unpin,
{
    loop {
        match stream.next().await {
            Some(Ok(Message::Binary(b))) => return Frame::decode(&b),
            Some(Ok(Message::Close(_))) | None => bail!("connection closed"),
            Some(Ok(_)) => continue, // Ping/Pong/Text 忽略
            Some(Err(e)) => return Err(e.into()),
        }
    }
}

/// 显式安装 ring 作为进程级 TLS 后端。重复安装会返回 Err，忽略即可。
///
/// 选 ring 而不是 aws-lc-rs：前者更容易交叉编译到 Android。rustls 对 ring 标了弃用，
/// 原因是它不支持后量子密钥交换；这里 TLS 只保护到 server 的一跳元数据，
/// 内容由 Noise 端到端加密，所以不影响本项目的安全目标。
#[cfg(feature = "tls")]
#[allow(deprecated)]
fn install_tls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn silent_half_open_connection_is_detected_by_the_idle_deadline() {
        let (tx, mut rx) = mpsc::channel::<Frame>(4);
        // 永远没有数据的流：模拟链路单向中断，连错误都不会有
        let silent = futures_util::stream::pending::<
            std::result::Result<Message, tokio_tungstenite::tungstenite::Error>,
        >();
        tokio::time::timeout(
            Duration::from_secs(5),
            pump_frames(silent, Duration::from_millis(50), tx),
        )
        .await
        .expect("应在空闲期限后自行结束");
        assert!(rx.recv().await.is_none(), "上层要看到通道关闭才会重连");
    }
}
