//! 设备到设备的端到端会话：Noise_IK 握手 + 加密传输，跑在 server 转发的 Data 帧之上。

use crate::link::LinkTx;
use crate::noise::{Handshake, Identity, Transport, IK};
use crate::wire::{Frame, FrameType};
use anyhow::{anyhow, bail, Result};
use std::time::Duration;
use tokio::sync::mpsc;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// server 为一次路由分配的连接，尚未加密。
pub struct Conn {
    pub id: u64,
    /// server 声称的对端公钥。端到端握手后会与握手得到的公钥比对。
    pub peer: Vec<u8>,
    /// server 声明对端与自己属于同一账号。**这是 server 的断言，不是密码学证明**：
    /// 信任它就等于信任 server 的账号目录（见 docs/Accounts.md §3）。
    pub verified: bool,
    pub tx: LinkTx,
    pub rx: mpsc::Receiver<Frame>,
}

impl Conn {
    /// 由 server 的 `ConnOpen` 帧构造：载荷是 32 字节公钥，可带 1 个字节的同账号标记。
    pub fn opened(open: Frame, tx: LinkTx, rx: mpsc::Receiver<Frame>) -> Result<Self> {
        let (peer, verified) = match open.payload.len() {
            32 => (open.payload, false),
            33 if open.payload[32] == 1 => (open.payload[..32].to_vec(), true),
            n => bail!("bad ConnOpen payload ({n} bytes)"),
        };
        Ok(Self {
            id: open.conn_id,
            peer,
            verified,
            tx,
            rx,
        })
    }

    pub fn verified(&self) -> bool {
        self.verified
    }

    async fn send_raw(&self, bytes: Vec<u8>) -> Result<()> {
        self.tx
            .send(Frame::new(FrameType::Data, self.id, bytes))
            .await
    }

    async fn recv_raw(&mut self) -> Result<Vec<u8>> {
        loop {
            match self.rx.recv().await {
                Some(f) if f.ftype == FrameType::Data => return Ok(f.payload),
                Some(f) if f.ftype == FrameType::Close => bail!("peer closed the connection"),
                Some(_) => continue,
                None => bail!("link closed"),
            }
        }
    }

    pub async fn close(&self) {
        let _ = self
            .tx
            .send(Frame::new(FrameType::Close, self.id, vec![]))
            .await;
    }
}

pub struct SecureConn {
    conn: Conn,
    t: Transport,
}

impl SecureConn {
    pub async fn send(&mut self, data: &[u8]) -> Result<()> {
        for chunk in self.t.seal(data)? {
            self.conn.send_raw(chunk).await?;
        }
        Ok(())
    }

    /// 返回下一个分片解密后的明文（一个分片不超过 65519 字节）。
    pub async fn recv(&mut self) -> Result<Vec<u8>> {
        let ct = self.conn.recv_raw().await?;
        self.t.open(&ct)
    }

    pub async fn close(&self) {
        self.conn.close().await
    }
}

/// 发起方（App）：已知宿主机公钥。
pub async fn initiate(mut conn: Conn, id: &Identity, host_static: &[u8]) -> Result<SecureConn> {
    if conn.peer != host_static {
        bail!("server routed to a different device than requested");
    }
    let mut hs = Handshake::initiator(IK, id, Some(host_static))?;
    tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        while !hs.finished() {
            if hs.my_turn() {
                let m = hs.write(&[])?;
                conn.send_raw(m).await?;
            } else {
                let m = conn.recv_raw().await?;
                hs.read(&m)?;
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .map_err(|_| anyhow!("e2e handshake timed out"))??;
    Ok(SecureConn {
        t: hs.into_transport()?,
        conn,
    })
}

/// 响应方（宿主机）：返回会话以及经握手认证的对端公钥，调用方据此查白名单。
pub async fn accept(mut conn: Conn, id: &Identity) -> Result<(SecureConn, Vec<u8>)> {
    let mut hs = Handshake::responder(IK, id)?;
    tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        while !hs.finished() {
            if hs.my_turn() {
                let m = hs.write(&[])?;
                conn.send_raw(m).await?;
            } else {
                let m = conn.recv_raw().await?;
                hs.read(&m)?;
            }
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .map_err(|_| anyhow!("e2e handshake timed out"))??;
    let peer = hs
        .remote_static()
        .ok_or_else(|| anyhow!("peer static key missing"))?;
    if peer != conn.peer {
        bail!("server-asserted peer differs from the authenticated peer");
    }
    Ok((
        SecureConn {
            t: hs.into_transport()?,
            conn,
        },
        peer,
    ))
}
