//! 账号操作：邮箱登录、宿主机列表、添加宿主机、设备管理、退出与注销。
//!
//! 每次调用都开一条短连接、发一条请求、立即关闭。注意：同一个设备密钥在 server 上同一时刻只保留一条连接，
//! 新连接会顶掉旧连接——所以**正在使用终端会话时不要调用本模块**，否则会话连接会被断开（重连后会话仍在）。

use super::client::{load_identity_from_params, rt};
use crate::api::simple::zh;
use anyhow::{anyhow, bail, Context, Result};
use rd_core::{
    account::{
        ctl_call, describe_error_in, CtlError, CtlReply, CtlRequest, DeviceKind, DeviceView,
    },
    link::Link,
};
use std::time::Duration;

const T: Duration = Duration::from_secs(20);

pub struct AccountParams {
    pub server_url: String,
    /// 钉扎 server 公钥（64 位 hex），为空则不钉扎
    pub server_pin_hex: Option<String>,
    pub key_path: String,
    /// 安全存储里的设备密钥内容；由 Dart 侧从 Android Keystore 取出后传入。
    pub device_key_hex: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AccountInfo {
    /// 掩码后的登录标识
    pub contact: String,
    pub created: i64,
}

#[derive(Debug, Clone)]
pub struct AccountDevice {
    pub id_hex: String,
    pub name: String,
    pub is_host: bool,
    /// 公钥指纹，如 `a1b2-c3d4-…`，可与宿主机日志里的指纹核对
    pub fingerprint: String,
    pub online: bool,
    pub is_self: bool,
    pub added: i64,
}

#[derive(Debug, Clone)]
pub struct AccountStatus {
    pub logged_in: bool,
    pub account: Option<AccountInfo>,
}

impl From<rd_core::account::AccountView> for AccountInfo {
    fn from(a: rd_core::account::AccountView) -> Self {
        Self {
            contact: a.contact,
            created: a.created as i64,
        }
    }
}

impl From<DeviceView> for AccountDevice {
    fn from(d: DeviceView) -> Self {
        Self {
            id_hex: hex::encode(&d.id),
            name: d.name,
            is_host: d.kind == DeviceKind::Host,
            fingerprint: d.fingerprint,
            online: d.online,
            is_self: d.is_self,
            added: d.added as i64,
        }
    }
}

/// 发一条请求。服务端错误转成面向用户的中文提示；`NotLoggedIn` 保留为特殊错误文本供调用方识别。
async fn call(p: AccountParams, req: CtlRequest) -> Result<CtlReply> {
    let pin = decode_pin(p.server_pin_hex.as_deref())?;
    let (id, _) = load_identity_from_params(&p.key_path, p.device_key_hex.as_ref())?;
    let url = p.server_url;
    let reply = rt()
        .spawn(async move {
            let mut link = Link::connect(&url, &id, pin.as_deref()).await?;
            ctl_call(&mut link, &req, T).await
        })
        .await
        .map_err(|e| anyhow!("account task failed: {e}"))??;

    match reply {
        CtlReply::Error {
            code,
            retry_after_secs,
            ..
        } => Err(anyhow!(
            "{}",
            describe_error_in(code, retry_after_secs, zh())
        )),
        ok => Ok(ok),
    }
}

fn unexpected(r: CtlReply) -> anyhow::Error {
    if zh() {
        anyhow!("服务返回了意料之外的内容：{r:?}")
    } else {
        anyhow!("Unexpected reply from the service: {r:?}")
    }
}

/// 中继服务器本次出示的公钥（hex）。填了 pin 而两者不一致时连接直接失败，走不到返回。
pub async fn relay_server_key(params: AccountParams) -> Result<String> {
    let pin = decode_pin(params.server_pin_hex.as_deref())?;
    let (id, _) = load_identity_from_params(&params.key_path, params.device_key_hex.as_ref())?;
    let url = params.server_url;
    let key = rt()
        .spawn(async move {
            Link::connect(&url, &id, pin.as_deref())
                .await
                .map(|l| l.server_key)
        })
        .await
        .map_err(|e| anyhow!("account task failed: {e}"))??;
    Ok(hex::encode(key))
}

fn decode_pin(pin: Option<&str>) -> Result<Option<Vec<u8>>> {
    let Some(s) = pin.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let v = hex::decode(s).context("server pin is not valid hex")?;
    if v.len() != 32 {
        bail!("server pin must be 32 bytes (64 hex chars)");
    }
    Ok(Some(v))
}

/// 当前设备是否已登录。没登录是正常状态，不当作错误；网络等问题才会抛出。
pub async fn account_status(params: AccountParams) -> Result<AccountStatus> {
    match call_raw_status(params).await? {
        Some(a) => Ok(AccountStatus {
            logged_in: true,
            account: Some(a),
        }),
        None => Ok(AccountStatus {
            logged_in: false,
            account: None,
        }),
    }
}

async fn call_raw_status(p: AccountParams) -> Result<Option<AccountInfo>> {
    let not_logged_in = describe_error_in(CtlError::NotLoggedIn, 0, zh());
    match call(p, CtlRequest::Whoami).await {
        Ok(CtlReply::Account(a)) => Ok(Some(a.into())),
        Ok(other) => Err(unexpected(other)),
        Err(e) if e.to_string() == not_logged_in => Ok(None),
        Err(e) => Err(e),
    }
}

/// 向邮箱发送验证码，返回多少秒后可以重发。
pub async fn account_send_code(params: AccountParams, target: String) -> Result<u32> {
    match call(params, CtlRequest::SendCode { target }).await? {
        CtlReply::CodeSent { resend_after_secs } => Ok(resend_after_secs),
        other => Err(unexpected(other)),
    }
}

/// 校验验证码并登录；新邮箱会自动注册。
pub async fn account_verify(
    params: AccountParams,
    target: String,
    code: String,
    device_name: String,
) -> Result<AccountInfo> {
    match call(
        params,
        CtlRequest::Verify {
            target,
            code,
            device_name,
            kind: DeviceKind::Phone,
        },
    )
    .await?
    {
        CtlReply::LoggedIn { account, .. } => Ok(account.into()),
        other => Err(unexpected(other)),
    }
}

pub async fn account_devices(params: AccountParams) -> Result<Vec<AccountDevice>> {
    match call(params, CtlRequest::ListDevices).await? {
        CtlReply::Devices(d) => Ok(d.into_iter().map(Into::into).collect()),
        other => Err(unexpected(other)),
    }
}

/// 输入宿主机上显示的设备码，把它加入当前账号。
pub async fn account_claim_host(params: AccountParams, code: String) -> Result<AccountDevice> {
    match call(params, CtlRequest::ClaimHost { code }).await? {
        CtlReply::Claimed(d) => Ok(d.into()),
        other => Err(unexpected(other)),
    }
}

fn dev_id(id_hex: &str) -> Result<Vec<u8>> {
    let v = hex::decode(id_hex.trim()).context("device id is not valid hex")?;
    if v.len() != 32 {
        bail!("device id must be 32 bytes");
    }
    Ok(v)
}

pub async fn account_rename_device(
    params: AccountParams,
    id_hex: String,
    name: String,
) -> Result<()> {
    match call(
        params,
        CtlRequest::RenameDevice {
            id: dev_id(&id_hex)?,
            name,
        },
    )
    .await?
    {
        CtlReply::Ok => Ok(()),
        other => Err(unexpected(other)),
    }
}

pub async fn account_remove_device(params: AccountParams, id_hex: String) -> Result<()> {
    match call(
        params,
        CtlRequest::RemoveDevice {
            id: dev_id(&id_hex)?,
        },
    )
    .await?
    {
        CtlReply::Ok => Ok(()),
        other => Err(unexpected(other)),
    }
}

/// 退出登录：本设备不再属于任何账号。
pub async fn account_logout(params: AccountParams) -> Result<()> {
    match call(params, CtlRequest::Logout).await? {
        CtlReply::Ok => Ok(()),
        other => Err(unexpected(other)),
    }
}

/// 注销账号：删除账号与全部设备登记，不可恢复。
pub async fn account_delete(params: AccountParams) -> Result<()> {
    match call(params, CtlRequest::DeleteAccount).await? {
        CtlReply::Ok => Ok(()),
        other => Err(unexpected(other)),
    }
}
