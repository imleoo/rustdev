//! 验证码投递：开发用（写日志）、Resend 邮件、腾讯云短信。
//!
//! 网络调用用同步的 `ureq`，放进 `spawn_blocking` 执行，带全局超时。
//! 错误信息只含服务商返回的状态与说明，绝不含密钥或验证码。

use super::contact::{Contact, Kind};
use anyhow::{anyhow, bail, Context, Result};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

pub type SendFuture<'a> = Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;

pub trait CodeSender: Send + Sync {
    /// 把验证码发给 `to`。`ttl_minutes` 用于文案。
    fn send<'a>(&'a self, to: &'a Contact, code: &'a str, ttl_minutes: u32) -> SendFuture<'a>;
}

/// 开发用：把验证码写进日志。**会把验证码泄露到日志里，只能用于本机开发。**
pub struct DevSender;

impl CodeSender for DevSender {
    fn send<'a>(&'a self, to: &'a Contact, code: &'a str, _ttl_minutes: u32) -> SendFuture<'a> {
        Box::pin(async move {
            tracing::warn!(
                "[DEV] verification code for {} ({:?}): {code}",
                to.masked,
                to.kind
            );
            Ok(())
        })
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        .build()
        .into()
}

// ───────────────────────── Resend（邮件） ─────────────────────────

pub struct ResendEmail {
    api_key: String,
    from: String,
    endpoint: String,
}

impl ResendEmail {
    /// `from` 形如 `RustDev <login@example.com>`；未验证域名时只能用 `onboarding@resend.dev`，且只能发给账号本人邮箱。
    pub fn new(api_key: String, from: String) -> Self {
        Self {
            api_key,
            from,
            endpoint: "https://api.resend.com/emails".into(),
        }
    }

    fn body(&self, to: &str, code: &str, ttl: u32) -> serde_json::Value {
        json!({
            "from": self.from,
            "to": [to],
            "subject": format!("RustDev 登录验证码 / sign-in code {code}"),
            "text": format!("你的 RustDev 登录验证码是 {code}，{ttl} 分钟内有效。\n如果不是你本人操作，请忽略这封邮件，不要把验证码告诉任何人。\n\nYour RustDev sign-in code is {code}, valid for {ttl} minutes.\nIf you did not request it, ignore this email and do not share the code with anyone."),
        })
    }
}

impl CodeSender for ResendEmail {
    fn send<'a>(&'a self, to: &'a Contact, code: &'a str, ttl: u32) -> SendFuture<'a> {
        Box::pin(async move {
            if to.kind != Kind::Email {
                bail!("ResendEmail can only send to email addresses");
            }
            let body = self.body(&to.canonical, code, ttl).to_string();
            let (key, url) = (self.api_key.clone(), self.endpoint.clone());
            let (status, text) = tokio::task::spawn_blocking(move || -> Result<(u16, String)> {
                let mut r = agent()
                    .post(&url)
                    .header("Authorization", &format!("Bearer {key}"))
                    .header("Content-Type", "application/json")
                    .send(body.as_bytes())
                    .map_err(|e| anyhow!("request failed: {e}"))?;
                let status = r.status().as_u16();
                Ok((status, r.body_mut().read_to_string().unwrap_or_default()))
            })
            .await??;
            if (200..300).contains(&status) {
                return Ok(());
            }
            let msg = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v["message"].as_str().map(str::to_owned))
                .unwrap_or_default();
            bail!("Resend returned HTTP {status}: {msg}")
        })
    }
}

// ───────────────────────── 腾讯云短信 ─────────────────────────

#[derive(Clone)]
pub struct TencentSmsConfig {
    pub secret_id: String,
    pub secret_key: String,
    pub region: String,
    pub sdk_app_id: String,
    pub template_id: String,
    /// 国内短信必填，国际短信可为空
    pub sign_name: Option<String>,
    /// 模板里的变量个数：1 = 只有验证码；2 = 验证码 + 有效分钟数
    pub template_params: u8,
}

pub struct TencentSms {
    cfg: TencentSmsConfig,
    host: String,
}

fn hmac(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let mut m =
        <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("hmac accepts any key length");
    m.update(msg);
    m.finalize().into_bytes().to_vec()
}

fn sha256_hex(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

/// TC3-HMAC-SHA256 签名，返回 `(Authorization 头, 签名)`。参数与官方文档的 Python 示例一一对应。
pub fn tc3_authorization(
    secret_id: &str,
    secret_key: &str,
    service: &str,
    host: &str,
    action: &str,
    timestamp: u64,
    payload: &str,
) -> String {
    let date = utc_date(timestamp);
    let signed_headers = "content-type;host;x-tc-action";
    let canonical = format!(
        "POST\n/\n\ncontent-type:application/json; charset=utf-8\nhost:{host}\nx-tc-action:{}\n\n{signed_headers}\n{}",
        action.to_lowercase(),
        sha256_hex(payload.as_bytes())
    );
    let scope = format!("{date}/{service}/tc3_request");
    let to_sign = format!(
        "TC3-HMAC-SHA256\n{timestamp}\n{scope}\n{}",
        sha256_hex(canonical.as_bytes())
    );
    let k_date = hmac(format!("TC3{secret_key}").as_bytes(), date.as_bytes());
    let k_service = hmac(&k_date, service.as_bytes());
    let k_signing = hmac(&k_service, b"tc3_request");
    let signature = hex::encode(hmac(&k_signing, to_sign.as_bytes()));
    format!("TC3-HMAC-SHA256 Credential={secret_id}/{scope}, SignedHeaders={signed_headers}, Signature={signature}")
}

/// Unix 秒 → UTC 日期 `YYYY-MM-DD`（民用历算法，不引入时间库）。
fn utc_date(ts: u64) -> String {
    let z = (ts / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

impl TencentSms {
    pub fn new(cfg: TencentSmsConfig) -> Self {
        Self {
            cfg,
            host: "sms.tencentcloudapi.com".into(),
        }
    }

    fn payload(&self, phone: &str, code: &str, ttl: u32) -> String {
        let mut params = vec![code.to_string()];
        if self.cfg.template_params >= 2 {
            params.push(ttl.to_string());
        }
        let mut v = json!({
            "PhoneNumberSet": [phone],
            "SmsSdkAppId": self.cfg.sdk_app_id,
            "TemplateId": self.cfg.template_id,
            "TemplateParamSet": params,
        });
        if let Some(s) = self.cfg.sign_name.as_ref().filter(|s| !s.is_empty()) {
            v["SignName"] = json!(s);
        }
        v.to_string()
    }
}

impl CodeSender for TencentSms {
    fn send<'a>(&'a self, to: &'a Contact, code: &'a str, ttl: u32) -> SendFuture<'a> {
        Box::pin(async move {
            if to.kind != Kind::Phone {
                bail!("TencentSms can only send to phone numbers");
            }
            let payload = self.payload(&to.canonical, code, ttl);
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs();
            let auth = tc3_authorization(
                &self.cfg.secret_id,
                &self.cfg.secret_key,
                "sms",
                &self.host,
                "SendSms",
                ts,
                &payload,
            );
            let (host, region) = (self.host.clone(), self.cfg.region.clone());
            let text = tokio::task::spawn_blocking(move || -> Result<String> {
                let mut r = agent()
                    .post(&format!("https://{host}/"))
                    .header("Authorization", &auth)
                    .header("Content-Type", "application/json; charset=utf-8")
                    .header("Host", &host)
                    .header("X-TC-Action", "SendSms")
                    .header("X-TC-Timestamp", &ts.to_string())
                    .header("X-TC-Version", "2021-01-11")
                    .header("X-TC-Region", &region)
                    .send(payload.as_bytes())
                    .map_err(|e| anyhow!("request failed: {e}"))?;
                r.body_mut().read_to_string().context("read response")
            })
            .await??;
            parse_tencent_response(&text)
        })
    }
}

/// 解析 SendSms 应答：整体错误（`Response.Error`）或逐号码状态（`SendStatusSet[].Code != "Ok"`）都算失败。
fn parse_tencent_response(text: &str) -> Result<()> {
    let v: serde_json::Value = serde_json::from_str(text).context("response is not JSON")?;
    let r = &v["Response"];
    if let Some(e) = r.get("Error") {
        bail!(
            "Tencent SMS error {}: {}",
            e["Code"].as_str().unwrap_or("?"),
            e["Message"].as_str().unwrap_or("")
        );
    }
    let set = r["SendStatusSet"]
        .as_array()
        .context("missing SendStatusSet")?;
    let first = set.first().context("empty SendStatusSet")?;
    if first["Code"].as_str() != Some("Ok") {
        bail!(
            "Tencent SMS send failed {}: {}",
            first["Code"].as_str().unwrap_or("?"),
            first["Message"].as_str().unwrap_or("")
        );
    }
    Ok(())
}

/// 便于装配：按通道取发送器。
pub type SharedSender = Arc<dyn CodeSender>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_date_known_points() {
        assert_eq!(utc_date(0), "1970-01-01");
        assert_eq!(utc_date(1_551_113_065), "2019-02-25"); // 腾讯云文档示例的固定时间戳
        assert_eq!(utc_date(951_782_400), "2000-02-29");
        assert_eq!(utc_date(1_709_164_799), "2024-02-28");
        assert_eq!(utc_date(1_709_164_800), "2024-02-29");
        assert_eq!(utc_date(4_102_444_799), "2099-12-31");
    }

    /// 与官方文档 Python 示例的独立实现比对（固定密钥，数据在 scripts 外用 python3 算出）。
    #[test]
    fn tc3_signature_matches_reference_implementation() {
        let payload = r#"{"Limit": 1, "Filters": [{"Values": ["\u672a\u547d\u540d"], "Name": "instance-name"}]}"#;
        let auth = tc3_authorization(
            "AKIDexample",
            "secretexample",
            "cvm",
            "cvm.tencentcloudapi.com",
            "DescribeInstances",
            1_551_113_065,
            payload,
        );
        assert_eq!(auth, include_str!("tc3_reference.txt").trim());
    }

    #[test]
    fn tencent_response_parsing() {
        let ok = r#"{"Response":{"SendStatusSet":[{"Code":"Ok","Message":"send success"}],"RequestId":"x"}}"#;
        assert!(parse_tencent_response(ok).is_ok());
        let fail = r#"{"Response":{"SendStatusSet":[{"Code":"FailedOperation.ContainSensitiveWord","Message":"bad"}],"RequestId":"x"}}"#;
        assert!(parse_tencent_response(fail)
            .unwrap_err()
            .to_string()
            .contains("ContainSensitiveWord"));
        let err = r#"{"Response":{"Error":{"Code":"AuthFailure.SignatureFailure","Message":"sig"},"RequestId":"x"}}"#;
        assert!(parse_tencent_response(err)
            .unwrap_err()
            .to_string()
            .contains("SignatureFailure"));
        assert!(parse_tencent_response("not json").is_err());
        assert!(parse_tencent_response(r#"{"Response":{"SendStatusSet":[]}}"#).is_err());
    }

    #[test]
    fn tencent_payload_shape() {
        let mk = |params, sign: Option<&str>| {
            TencentSms::new(TencentSmsConfig {
                secret_id: "i".into(),
                secret_key: "k".into(),
                region: "ap-singapore".into(),
                sdk_app_id: "1400000".into(),
                template_id: "123".into(),
                sign_name: sign.map(String::from),
                template_params: params,
            })
        };
        let v: serde_json::Value =
            serde_json::from_str(&mk(2, None).payload("+15035550142", "123456", 5)).unwrap();
        assert_eq!(v["TemplateParamSet"], json!(["123456", "5"]));
        assert_eq!(v["PhoneNumberSet"], json!(["+15035550142"]));
        assert!(v.get("SignName").is_none());
        let v: serde_json::Value =
            serde_json::from_str(&mk(1, Some("签名")).payload("+8613800138000", "123456", 5))
                .unwrap();
        assert_eq!(v["TemplateParamSet"], json!(["123456"]));
        assert_eq!(v["SignName"], "签名");
    }

    #[test]
    fn resend_body_contains_code_and_recipient_only_once() {
        let r = ResendEmail::new("re_x".into(), "RustDev <onboarding@resend.dev>".into());
        let b = r.body("a@example.com", "654321", 5);
        assert_eq!(b["to"], json!(["a@example.com"]));
        assert!(b["text"].as_str().unwrap().contains("654321"));
        assert!(!b.to_string().contains("re_x"), "API key 不能进请求体");
    }
}
