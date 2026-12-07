//! L1 路由帧：server 可见的唯一一层。载荷对 server 是不透明字节。
//!
//! 布局（大端）：`ver(1) | type(1) | conn_id(8) | len(4) | payload(len)`

use anyhow::{bail, Result};

pub const VER: u8 = 1;
pub const HEADER_LEN: usize = 14;
/// 单帧载荷上限：一条 Noise 消息最大 65535 字节，再留出余量。
pub const MAX_PAYLOAD: usize = 65535 + 64;
/// 设备 ID 即 X25519 公钥，固定 32 字节。
pub const DEVICE_ID_LEN: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameType {
    /// 设备 <-> server 的认证握手消息
    Auth = 1,
    /// 设备 -> server：请求与目标设备建立连接，载荷为目标公钥
    Route = 2,
    /// server -> 双方：连接已建立，载荷为对端公钥（32 字节）；若末尾多一个 `0x01`，
    /// 表示 server 声明双方属于同一账号（见 `e2e::Conn::opened`）
    ConnOpen = 3,
    /// 双方之间的密文数据，server 原样转发
    Data = 4,
    /// 关闭某条连接
    Close = 5,
    Ping = 6,
    /// server -> 设备：错误说明（UTF-8）
    Error = 7,
    /// host -> server：允许某个 app 公钥（32 字节）路由到我。host 每次连上 server 都会重新声明，
    /// 因此 server 侧的配对关系只需放内存，重启不丢状态。
    Allow = 8,
    /// host -> server：打开配对窗口，载荷为有效秒数（u16 大端），0 表示关闭。
    /// 窗口内允许未配对设备路由到该 host，由 host 验证一次性令牌。
    PairWindow = 9,
    /// 设备 -> server：账号控制请求（postcard 编码的 `account::CtlRequest`），conn_id 为请求 ID。
    Ctl = 10,
    /// server -> 设备：对 Ctl 的应答，或主动推送（`account::CtlReply`）。应答沿用请求的 conn_id。
    CtlReply = 11,
}

impl TryFrom<u8> for FrameType {
    type Error = anyhow::Error;
    fn try_from(v: u8) -> Result<Self> {
        Ok(match v {
            1 => Self::Auth,
            2 => Self::Route,
            3 => Self::ConnOpen,
            4 => Self::Data,
            5 => Self::Close,
            6 => Self::Ping,
            7 => Self::Error,
            8 => Self::Allow,
            9 => Self::PairWindow,
            10 => Self::Ctl,
            11 => Self::CtlReply,
            _ => bail!("unknown frame type {v}"),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub ftype: FrameType,
    pub conn_id: u64,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn new(ftype: FrameType, conn_id: u64, payload: Vec<u8>) -> Self {
        Self { ftype, conn_id, payload }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_LEN + self.payload.len());
        out.push(VER);
        out.push(self.ftype as u8);
        out.extend_from_slice(&self.conn_id.to_be_bytes());
        out.extend_from_slice(&(self.payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&self.payload);
        out
    }

    pub fn decode(buf: &[u8]) -> Result<Self> {
        if buf.len() < HEADER_LEN {
            bail!("frame too short: {}", buf.len());
        }
        if buf[0] != VER {
            bail!("unsupported version {}", buf[0]);
        }
        let ftype = FrameType::try_from(buf[1])?;
        let conn_id = u64::from_be_bytes(buf[2..10].try_into().unwrap());
        let len = u32::from_be_bytes(buf[10..14].try_into().unwrap()) as usize;
        if len > MAX_PAYLOAD {
            bail!("payload too large: {len}");
        }
        if buf.len() != HEADER_LEN + len {
            bail!("length mismatch: header says {len}, got {}", buf.len() - HEADER_LEN);
        }
        Ok(Self { ftype, conn_id, payload: buf[HEADER_LEN..].to_vec() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let f = Frame::new(FrameType::Data, 42, vec![1, 2, 3]);
        assert_eq!(Frame::decode(&f.encode()).unwrap(), f);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(Frame::decode(&[]).is_err());
        let mut b = Frame::new(FrameType::Data, 1, vec![9; 4]).encode();
        b.pop();
        assert!(Frame::decode(&b).is_err(), "length mismatch");
        let mut b = Frame::new(FrameType::Ping, 0, vec![]).encode();
        b[0] = 9;
        assert!(Frame::decode(&b).is_err(), "bad version");
        let mut b = Frame::new(FrameType::Ping, 0, vec![]).encode();
        b[1] = 200;
        assert!(Frame::decode(&b).is_err(), "bad type");
        let mut b = Frame::new(FrameType::Data, 0, vec![]).encode();
        b[10..14].copy_from_slice(&(u32::MAX).to_be_bytes());
        assert!(Frame::decode(&b).is_err(), "oversize");
    }
}
