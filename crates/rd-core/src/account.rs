//! 账号控制消息：设备经 `Ctl` / `CtlReply` 帧向 server 发请求。
//!
//! 变体只能在末尾追加，不能改顺序或删除（postcard 按序号编码）。

use crate::{
    link::Link,
    wire::{Frame, FrameType},
};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 单条控制消息的字节上限。server 会拒绝更大的请求。
pub const MAX_CTL_LEN: usize = 4096;
/// 设备名最大字符数。
pub const MAX_DEVICE_NAME: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceKind {
    /// 跑 CLI 工具的宿主机
    Host,
    /// 手机或平板上的控制端
    Phone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CtlRequest {
    /// 向邮箱发验证码。只接受邮箱 `target`（手机号登录已关闭）。
    SendCode {
        target: String,
    },
    /// 校验验证码并把本设备登记到该邮箱的账号（新账号按注册策略自动创建）
    Verify {
        target: String,
        code: String,
        device_name: String,
        kind: DeviceKind,
    },
    Whoami,
    ListDevices,
    RenameDevice {
        id: Vec<u8>,
        name: String,
    },
    RemoveDevice {
        id: Vec<u8>,
    },
    /// 退出登录：删除本设备的登记
    Logout,
    /// 宿主机申请设备码，等待已登录的手机认领
    HostEnroll {
        name: String,
    },
    /// 已登录的手机输入宿主机上显示的设备码，把宿主机加入自己的账号
    ClaimHost {
        code: String,
    },
    /// 注销账号：删除账号、全部设备登记与登录索引。不可恢复
    DeleteAccount,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CtlError {
    BadRequest,
    InvalidPhone,
    InvalidEmail,
    /// 号码所属国家或地区不在允许范围内
    CountryNotAllowed,
    /// 频率限制，`retry_after_secs` 给出建议等待时间
    RateLimited,
    /// 全站短信条数已达上限（成本熔断）
    DailyCapReached,
    /// 验证码错误、过期、已用或尝试次数用尽。故意不区分，避免给攻击者额外信息
    BadCode,
    NotLoggedIn,
    NotAllowed,
    NotFound,
    TooManyDevices,
    /// 账号被运营方停用
    Suspended,
    /// server 未启用账号功能，或短信服务暂时不可用
    Unavailable,
    Internal,
    /// 这种登录方式（短信或邮件）当前没有开通
    MethodUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountView {
    /// 掩码后的登录标识，如 `+86 138****8000` 或 `a***@example.com`
    pub contact: String,
    pub created: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceView {
    pub id: Vec<u8>,
    pub name: String,
    pub kind: DeviceKind,
    /// 公钥指纹，用于人工核对，见 [`fingerprint`]
    pub fingerprint: String,
    pub online: bool,
    pub is_self: bool,
    pub added: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CtlReply {
    Ok,
    CodeSent {
        resend_after_secs: u32,
    },
    LoggedIn {
        account: AccountView,
        new_account: bool,
    },
    Account(AccountView),
    Devices(Vec<DeviceView>),
    HostCode {
        code: String,
        ttl_secs: u32,
    },
    /// 推送给等待中的宿主机：已被某账号认领
    HostEnrolled {
        account: AccountView,
    },
    Claimed(DeviceView),
    Error {
        code: CtlError,
        message: String,
        retry_after_secs: u32,
    },
}

impl CtlRequest {
    pub fn encode(&self) -> Result<Vec<u8>> {
        postcard::to_stdvec(self).context("encode CtlRequest")
    }
    pub fn decode(b: &[u8]) -> Result<Self> {
        anyhow::ensure!(b.len() <= MAX_CTL_LEN, "control message too large");
        postcard::from_bytes(b).context("decode CtlRequest")
    }
}

impl CtlReply {
    pub fn encode(&self) -> Result<Vec<u8>> {
        postcard::to_stdvec(self).context("encode CtlReply")
    }
    pub fn decode(b: &[u8]) -> Result<Self> {
        anyhow::ensure!(b.len() <= MAX_CTL_LEN, "control message too large");
        postcard::from_bytes(b).context("decode CtlReply")
    }
    pub fn error(code: CtlError, message: &str) -> Self {
        Self::Error {
            code,
            message: message.into(),
            retry_after_secs: 0,
        }
    }
}

/// 设备公钥指纹：SHA-256 前 12 字节，十六进制，每 4 位一组，如 `a1b2-c3d4-…`（6 组）。
/// 两端显示同一个公钥时必须得到同样的字符串，供用户人工核对。
pub fn fingerprint(public: &[u8]) -> String {
    let d = Sha256::digest(public);
    d[..12]
        .chunks(2)
        .map(hex::encode)
        .collect::<Vec<_>>()
        .join("-")
}

/// 设备码按 4 位一组显示：`12345678` -> `1234 5678`。长度不是 8 位数字时原样返回。
pub fn format_device_code(code: &str) -> String {
    if code.len() == 8 && code.bytes().all(|b| b.is_ascii_digit()) {
        format!("{} {}", &code[..4], &code[4..])
    } else {
        code.to_string()
    }
}

/// 设备名：去首尾空白，1–64 个字符，不含控制字符。
pub fn clean_device_name(name: &str) -> Option<String> {
    let n = name.trim();
    let len = n.chars().count();
    (1..=MAX_DEVICE_NAME)
        .contains(&len)
        .then_some(())
        .filter(|_| !n.chars().any(char::is_control))?;
    Some(n.to_string())
}

static NEXT_REQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// 在已连接的链路上发一条账号控制请求并等待应答。期间收到的其他帧被丢弃，
/// 所以只适合专门用来做账号操作的链路，或在没有别的流量时使用。
pub async fn ctl_call(
    link: &mut Link,
    req: &CtlRequest,
    timeout: std::time::Duration,
) -> Result<CtlReply> {
    let id = NEXT_REQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    link.tx
        .send(Frame::new(FrameType::Ctl, id, req.encode()?))
        .await?;
    tokio::time::timeout(timeout, async {
        loop {
            let f = link.rx.recv().await.ok_or_else(|| anyhow!("link closed"))?;
            if f.ftype == FrameType::CtlReply && f.conn_id == id {
                return CtlReply::decode(&f.payload);
            }
        }
    })
    .await
    .map_err(|_| anyhow!("server did not answer in time"))?
}

/// 把服务端错误转成给人看的中文提示。
pub fn describe_error(code: CtlError, retry_after_secs: u32) -> String {
    describe_error_in(code, retry_after_secs, true)
}

/// 同 [`describe_error`]，语言由调用方指定。
pub fn describe_error_in(code: CtlError, retry_after_secs: u32, zh: bool) -> String {
    if !zh {
        return describe_error_en(code, retry_after_secs);
    }
    let wait = if retry_after_secs > 0 {
        format!("，请 {retry_after_secs} 秒后再试")
    } else {
        String::new()
    };
    match code {
        CtlError::BadRequest => "请求不合法".into(),
        CtlError::InvalidPhone => "手机号格式不正确".into(),
        CtlError::InvalidEmail => "邮箱格式不正确".into(),
        CtlError::CountryNotAllowed => "暂不支持该国家或地区的手机号".into(),
        CtlError::RateLimited => format!("操作太频繁{wait}"),
        CtlError::DailyCapReached => "今日发送量已达上限，请明天再试".into(),
        CtlError::BadCode => "验证码错误或已过期".into(),
        CtlError::NotLoggedIn => "尚未登录".into(),
        CtlError::NotAllowed => "没有权限执行该操作".into(),
        CtlError::NotFound => "目标不存在，或设备码无效、已过期".into(),
        CtlError::TooManyDevices => "账号下的设备数量已达上限，请先移除不用的设备".into(),
        CtlError::Unavailable => "服务暂时不可用，请稍后再试".into(),
        CtlError::Internal => "服务内部错误".into(),
        CtlError::Suspended => "账号已被停用，请联系管理员".into(),
        CtlError::MethodUnavailable => "手机号登录已关闭，请用邮箱登录".into(),
    }
}

fn describe_error_en(code: CtlError, retry_after_secs: u32) -> String {
    let wait = if retry_after_secs > 0 {
        format!("; try again in {retry_after_secs}s")
    } else {
        String::new()
    };
    match code {
        CtlError::BadRequest => "Invalid request".into(),
        CtlError::InvalidPhone => "Invalid phone number".into(),
        CtlError::InvalidEmail => "Invalid email address".into(),
        CtlError::CountryNotAllowed => {
            "Phone numbers from this country or region are not supported".into()
        }
        CtlError::RateLimited => format!("Too many requests{wait}"),
        CtlError::DailyCapReached => "Daily sending limit reached; try again tomorrow".into(),
        CtlError::BadCode => "The code is wrong or has expired".into(),
        CtlError::NotLoggedIn => "Not signed in".into(),
        CtlError::NotAllowed => "You are not allowed to do this".into(),
        CtlError::NotFound => "Not found, or the device code is invalid or expired".into(),
        CtlError::TooManyDevices => {
            "This account has too many devices; remove unused ones first".into()
        }
        CtlError::Unavailable => "The service is temporarily unavailable; try again later".into(),
        CtlError::Internal => "Internal server error".into(),
        CtlError::Suspended => "This account is suspended; contact the administrator".into(),
        CtlError::MethodUnavailable => "Phone sign-in is off; use email".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_follow_the_requested_language() {
        for code in [
            CtlError::BadCode,
            CtlError::NotLoggedIn,
            CtlError::Suspended,
        ] {
            assert!(describe_error_in(code, 0, false).is_ascii());
            assert_eq!(describe_error_in(code, 0, true), describe_error(code, 0));
        }
        assert_eq!(
            describe_error_in(CtlError::RateLimited, 5, false),
            "Too many requests; try again in 5s"
        );
    }

    #[test]
    fn messages_roundtrip() {
        let r = CtlRequest::Verify {
            target: "+15035550100".into(),
            code: "123456".into(),
            device_name: "平板".into(),
            kind: DeviceKind::Phone,
        };
        assert_eq!(CtlRequest::decode(&r.encode().unwrap()).unwrap(), r);
        let p = CtlReply::Error {
            code: CtlError::RateLimited,
            message: "x".into(),
            retry_after_secs: 30,
        };
        assert_eq!(CtlReply::decode(&p.encode().unwrap()).unwrap(), p);
    }

    #[test]
    fn decode_rejects_garbage_and_oversize() {
        assert!(CtlRequest::decode(&[0xff; 8]).is_err());
        assert!(CtlRequest::decode(&vec![0u8; MAX_CTL_LEN + 1]).is_err());
        assert!(CtlReply::decode(&[]).is_err());
    }

    #[test]
    fn fingerprint_is_stable_and_distinct() {
        let a = fingerprint(&[1u8; 32]);
        assert_eq!(a, fingerprint(&[1u8; 32]));
        assert_ne!(a, fingerprint(&[2u8; 32]));
        assert_eq!(a.len(), 6 * 4 + 5);
        assert_eq!(a.matches('-').count(), 5);
    }

    #[test]
    fn device_name_rules() {
        assert_eq!(
            clean_device_name("  我的平板 ").as_deref(),
            Some("我的平板")
        );
        assert!(clean_device_name("").is_none());
        assert!(clean_device_name("   ").is_none());
        assert!(clean_device_name("a\nb").is_none());
        assert!(clean_device_name(&"x".repeat(65)).is_none());
        assert!(clean_device_name(&"x".repeat(64)).is_some());
    }
}
