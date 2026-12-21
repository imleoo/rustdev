//! 账号服务：邮箱 + 验证码登录，把设备登记到账号；server 据此决定哪些设备可以互相路由。
//! 手机登录已关闭（存量手机号账号数据保留但不可登录）。
//! 设计与取舍见 docs/Accounts.md；运营接口见 docs/Operations.md。

pub mod clock;
pub mod contact;
pub mod sender;
pub mod store;

use anyhow::{Context, Result};
use clock::Clock;
use contact::{Contact, Kind, ParseError};
use hmac::{Hmac, KeyInit, Mac};
use rd_core::account::{
    clean_device_name, fingerprint, AccountView, CtlError, CtlReply, CtlRequest, DeviceKind,
    DeviceView,
};
use sender::SharedSender;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    path::Path,
    sync::{Arc, Mutex, RwLock},
};
use store::{AuditEvent, Channel, Device, Hash, LoginErr, Otp, Rates, Reject, Store, User};
use subtle::ConstantTimeEq;

pub type DeviceId = Vec<u8>;

/// 设备码字母表：纯数字，方便在手机数字键盘上输入。8 位只有 10^8 种，所以认领失败要同时按账号和按 IP 限制。
const CODE_ALPHABET: &[u8] = b"0123456789";
const HOST_CODE_LEN: usize = 8;
/// 保留的备份份数（每天一份，约一周）。
pub const BACKUPS_KEPT: usize = 7;

#[derive(Debug, Clone)]
pub enum Registration {
    /// 任何人都能用新邮箱注册
    Open,
    /// 只有名单内的号码或邮箱能创建新账号；已有账号不受影响
    Allowlist(HashSet<String>),
    /// 不允许创建新账号
    Closed,
}

#[derive(Debug, Clone)]
pub struct AccountConfig {
    pub registration: Registration,
    /// 允许的手机号国家码。每个国家的短信单价与资质不同，默认只开通明确需要的。
    pub allowed_country_codes: Vec<String>,
    pub code_ttl_secs: u64,
    pub max_code_attempts: u32,
    pub send_cooldown_secs: u64,
    pub per_target_per_hour: u32,
    pub per_target_per_day: u32,
    pub per_ip_per_hour: u32,
    /// 全站每个通道滚动 24 小时内最多发多少条，防止被刷导致费用失控
    pub sms_daily_cap: u32,
    pub email_daily_cap: u32,
    pub host_code_ttl_secs: u64,
    pub claim_max_failures: u32,
    pub claim_cooldown_secs: u64,
    /// 同一 IP 累计认领失败多少次后进入冷却。多个账号从同一 IP 轮流猜码时，按账号的限制拦不住。
    pub claim_ip_max_failures: u32,
    pub max_devices_per_account: usize,
    pub max_pending_enrolls: usize,
    /// 审计日志保留时长（含 IP，属于个人信息，不应无限期保留）
    pub audit_retention_secs: u64,
}

impl Default for AccountConfig {
    fn default() -> Self {
        Self {
            registration: Registration::Allowlist(HashSet::new()),
            allowed_country_codes: vec!["86".into()],
            code_ttl_secs: 300,
            max_code_attempts: 5,
            send_cooldown_secs: 60,
            per_target_per_hour: 5,
            per_target_per_day: 10,
            per_ip_per_hour: 20,
            sms_daily_cap: 300,
            email_daily_cap: 100,
            host_code_ttl_secs: 600,
            claim_max_failures: 5,
            claim_cooldown_secs: 600,
            claim_ip_max_failures: 20,
            max_devices_per_account: 20,
            max_pending_enrolls: 1000,
            audit_retention_secs: 30 * 86_400,
        }
    }
}

/// 运营方可以在运行中调整并持久化的那部分配置。落盘后优先于命令行参数，命令行只决定首次启动的默认值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tunables {
    /// open / allowlist / closed
    pub registration: String,
    pub allowlist: Vec<String>,
    pub sms_daily_cap: u32,
    pub email_daily_cap: u32,
    pub per_ip_per_hour: u32,
    pub country_codes: Vec<String>,
}

impl Tunables {
    fn of(c: &AccountConfig) -> Self {
        let (registration, mut allowlist) = match &c.registration {
            Registration::Open => ("open", vec![]),
            Registration::Closed => ("closed", vec![]),
            Registration::Allowlist(s) => ("allowlist", s.iter().cloned().collect()),
        };
        allowlist.sort();
        Self {
            registration: registration.into(),
            allowlist,
            sms_daily_cap: c.sms_daily_cap,
            email_daily_cap: c.email_daily_cap,
            per_ip_per_hour: c.per_ip_per_hour,
            country_codes: c.allowed_country_codes.clone(),
        }
    }

    fn apply(&self, c: &mut AccountConfig) {
        c.registration = match self.registration.as_str() {
            "open" => Registration::Open,
            "closed" => Registration::Closed,
            _ => Registration::Allowlist(self.allowlist.iter().cloned().collect()),
        };
        c.sms_daily_cap = self.sms_daily_cap;
        c.email_daily_cap = self.email_daily_cap;
        c.per_ip_per_hour = self.per_ip_per_hour;
        c.allowed_country_codes = self.country_codes.clone();
    }

    /// 校验并规范化：名单里的号码与邮箱统一成规范形式。
    fn validated(mut self) -> Result<Self, String> {
        if !["open", "allowlist", "closed"].contains(&self.registration.as_str()) {
            return Err("registration must be open, allowlist or closed".into());
        }
        if self.country_codes.is_empty()
            || self
                .country_codes
                .iter()
                .any(|c| c.is_empty() || c.len() > 3 || !c.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err("country_codes must be a non-empty list of 1-3 digit codes".into());
        }
        for v in [
            self.sms_daily_cap,
            self.email_daily_cap,
            self.per_ip_per_hour,
        ] {
            if v > 1_000_000 {
                return Err("limits must be at most 1000000".into());
            }
        }
        let mut out = Vec::new();
        for item in &self.allowlist {
            let c = contact::parse(item, &self.country_codes)
                .map_err(|e| format!("allowlist entry {item:?}: {e:?}"))?;
            out.push(c.canonical);
        }
        out.sort();
        out.dedup();
        if out.len() > 10_000 {
            return Err("allowlist too large".into());
        }
        self.allowlist = out;
        Ok(self)
    }
}

/// 处理结果之外需要 Hub 去执行的副作用。
#[derive(Debug)]
pub enum Effect {
    /// 关闭该设备参与的全部路由连接
    CloseConns(DeviceId),
    /// 向某设备推送一条 CtlReply
    Push {
        to: DeviceId,
        conn_id: u64,
        reply: CtlReply,
    },
}

#[derive(Debug)]
pub struct Handled {
    pub reply: CtlReply,
    pub effects: Vec<Effect>,
}

impl Handled {
    pub(crate) fn just(reply: CtlReply) -> Self {
        Self {
            reply,
            effects: vec![],
        }
    }
    pub(crate) fn err(code: CtlError, msg: &str) -> Self {
        Self::just(CtlReply::error(code, msg))
    }
    fn limited(secs: u64) -> Self {
        Self::just(CtlReply::Error {
            code: CtlError::RateLimited,
            message: "too many requests".into(),
            retry_after_secs: secs.min(u32::MAX as u64) as u32,
        })
    }
}

#[derive(Default)]
struct Cache {
    devices: HashMap<DeviceId, Device>,
    users: HashMap<u64, User>,
}

struct Enroll {
    device: DeviceId,
    name: String,
    expires: u64,
    req_id: u64,
}

// ───────────────────────── 运营接口用的数据结构 ─────────────────────────

#[derive(Debug, Serialize)]
pub struct UserRow {
    pub id: u64,
    pub contact: String,
    pub created: u64,
    pub last_login: u64,
    pub suspended: Option<String>,
    pub devices: usize,
    pub online: usize,
}

#[derive(Debug, Serialize)]
pub struct DeviceRow {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub fingerprint: String,
    pub online: bool,
    pub added: u64,
}

#[derive(Debug, Serialize)]
pub struct UserDetail {
    #[serde(flatten)]
    pub user: UserRow,
    pub device_list: Vec<DeviceRow>,
}

#[derive(Debug, Serialize)]
pub struct Overview {
    pub users: usize,
    pub suspended_users: usize,
    pub devices: usize,
    pub hosts: usize,
    pub phones: usize,
    pub online_devices: usize,
    pub sms_sent_24h: u32,
    pub email_sent_24h: u32,
    pub sms_daily_cap: u32,
    pub email_daily_cap: u32,
    pub registration: String,
    pub pending_enrollments: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AdminError {
    NotFound,
    Invalid(String),
    Internal,
}

// ───────────────────────── 工具函数 ─────────────────────────

fn mac(key: &[u8], parts: &[&[u8]]) -> Hash {
    let mut m =
        <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("hmac accepts any key length");
    for p in parts {
        m.update(p);
        m.update(&[0]);
    }
    m.finalize().into_bytes().into()
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("os randomness");
    b
}

/// 均匀随机取 `n` 个字符：拒绝采样避免取模偏差。
fn random_chars(n: usize, alphabet: &[u8]) -> String {
    let limit = 256 - (256 % alphabet.len());
    let mut out = String::with_capacity(n);
    while out.len() < n {
        for b in random::<32>() {
            if (b as usize) < limit && out.len() < n {
                out.push(alphabet[b as usize % alphabet.len()] as char);
            }
        }
    }
    out
}

fn load_pepper(path: &Path) -> Result<[u8; 32]> {
    use std::io::Write;
    if let Ok(b) = std::fs::read(path) {
        return b
            .try_into()
            .map_err(|_| anyhow::anyhow!("{} is corrupt (expected 32 bytes)", path.display()));
    }
    let p = random::<32>();
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(path)
        .with_context(|| format!("create {}", path.display()))?;
    f.write_all(&p)?;
    Ok(p)
}

fn kind_name(k: DeviceKind) -> &'static str {
    match k {
        DeviceKind::Host => "host",
        DeviceKind::Phone => "phone",
    }
}

pub struct Accounts {
    dir: std::path::PathBuf,
    store: Arc<Store>,
    cfg: RwLock<AccountConfig>,
    pepper: [u8; 32],
    sms: Option<SharedSender>,
    email: Option<SharedSender>,
    clock: Arc<dyn Clock>,
    cache: Mutex<Cache>,
    enrolls: Mutex<HashMap<String, Enroll>>,
    /// user -> (连续失败次数, 冷却截止时间)
    claim_fails: Mutex<HashMap<u64, (u32, u64)>>,
    /// IP -> (窗口内失败次数, 窗口开始时间, 冷却截止时间)
    claim_ip_fails: Mutex<HashMap<String, (u32, u64, u64)>>,
    /// 串行化所有会修改登记关系的操作，保证数据库与内存缓存一致
    gate: tokio::sync::Mutex<()>,
}

impl Accounts {
    /// 打开（或创建）`dir` 下的账号库。`dir/pepper` 是手机号与验证码的哈希密钥，丢失会导致所有账号无法登录。
    pub fn open(
        dir: &Path,
        mut cfg: AccountConfig,
        sms: Option<SharedSender>,
        email: Option<SharedSender>,
        clock: Arc<dyn Clock>,
    ) -> Result<Arc<Self>> {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        let store = Store::open(&dir.join("accounts.redb"))?;
        let pepper = load_pepper(&dir.join("pepper"))?;
        let (devices, users) = store.load()?;
        if let Some(raw) = store.kv_get("tunables")? {
            let t: Tunables = postcard::from_bytes(&raw).context("stored settings are corrupt")?;
            tracing::info!("applying settings saved by the operator (they take precedence over command-line defaults)");
            t.apply(&mut cfg);
        }
        let cache = Cache {
            devices: devices.into_iter().collect(),
            users: users.into_iter().collect(),
        };
        Ok(Arc::new(Self {
            dir: dir.to_path_buf(),
            store: Arc::new(store),
            cfg: RwLock::new(cfg),
            pepper,
            sms,
            email,
            clock,
            cache: Mutex::new(cache),
            enrolls: Mutex::new(HashMap::new()),
            claim_fails: Mutex::new(HashMap::new()),
            claim_ip_fails: Mutex::new(HashMap::new()),
            gate: tokio::sync::Mutex::new(()),
        }))
    }

    fn cfg(&self) -> AccountConfig {
        self.cfg.read().unwrap().clone()
    }

    pub fn account_of(&self, dev: &[u8]) -> Option<u64> {
        self.cache.lock().unwrap().devices.get(dev).map(|d| d.user)
    }

    /// 两台设备是否属于同一个未被停用的账号。
    pub fn same_account(&self, a: &[u8], b: &[u8]) -> bool {
        let c = self.cache.lock().unwrap();
        match (c.devices.get(a), c.devices.get(b)) {
            (Some(x), Some(y)) => {
                x.user == y.user && c.users.get(&x.user).is_some_and(|u| u.suspended.is_none())
            }
            _ => false,
        }
    }

    fn is_suspended(&self, user: u64) -> bool {
        self.cache
            .lock()
            .unwrap()
            .users
            .get(&user)
            .is_some_and(|u| u.suspended.is_some())
    }

    async fn db<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Store) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let s = self.store.clone();
        tokio::task::spawn_blocking(move || f(&s))
            .await
            .context("storage task")?
    }

    fn hash_contact(&self, c: &Contact) -> Hash {
        let kind: &[u8] = if c.kind == Kind::Phone {
            b"phone"
        } else {
            b"email"
        };
        mac(&self.pepper, &[b"contact", kind, c.canonical.as_bytes()])
    }

    fn code_mac(&self, c: &Contact, code: &str) -> Hash {
        mac(
            &self.pepper,
            &[b"otp", c.canonical.as_bytes(), code.as_bytes()],
        )
    }

    fn may_register(cfg: &AccountConfig, c: &Contact) -> bool {
        match &cfg.registration {
            Registration::Open => true,
            Registration::Allowlist(set) => set.contains(&c.canonical),
            Registration::Closed => false,
        }
    }

    fn parse(&self, cfg: &AccountConfig, target: &str) -> Result<Contact, Handled> {
        // 只保留邮件登录：不含 @ 的 target（手机号等）一律拒绝，封死发码与登录入口。
        // 手机号账号数据仍留在数据库，只是没有入口，符合"数据保留但不可登录"。
        if !target.contains('@') {
            return Err(Handled::err(
                CtlError::MethodUnavailable,
                "phone login disabled; use email",
            ));
        }
        contact::parse(target, &cfg.allowed_country_codes).map_err(|e| match e {
            ParseError::InvalidPhone => {
                Handled::err(CtlError::InvalidPhone, "invalid phone number")
            }
            ParseError::InvalidEmail => {
                Handled::err(CtlError::InvalidEmail, "invalid email address")
            }
            ParseError::CountryNotAllowed => Handled::err(
                CtlError::CountryNotAllowed,
                "this country or region is not supported",
            ),
        })
    }

    fn internal(&self, what: &str, e: anyhow::Error) -> Handled {
        tracing::error!("accounts: {what}: {e:#}");
        Handled::err(CtlError::Internal, "internal error")
    }

    /// 写一条审计事件。放到后台执行，不拖慢请求；写失败只记日志。
    fn audit(
        &self,
        kind: &str,
        actor: &str,
        user: Option<u64>,
        contact: &str,
        ip: &str,
        detail: &str,
    ) {
        let ev = AuditEvent {
            ts: self.clock.now(),
            kind: kind.into(),
            actor: actor.into(),
            user: user.unwrap_or(0),
            contact: contact.into(),
            ip: ip.into(),
            detail: detail.into(),
        };
        let s = self.store.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = s.audit_add(&ev) {
                tracing::warn!("audit write failed: {e:#}");
            }
        });
    }

    fn masked_of(&self, user: u64) -> String {
        self.cache
            .lock()
            .unwrap()
            .users
            .get(&user)
            .map(|u| u.masked.clone())
            .unwrap_or_default()
    }

    fn view(
        &self,
        dev: &[u8],
        d: &Device,
        me: &[u8],
        online: &(dyn Fn(&[u8]) -> bool + Sync),
    ) -> DeviceView {
        DeviceView {
            id: dev.to_vec(),
            name: d.name.clone(),
            kind: d.kind,
            fingerprint: fingerprint(dev),
            online: online(dev),
            is_self: dev == me,
            added: d.added,
        }
    }

    /// 处理一条控制请求。`online` 用来查设备当前是否在线。
    pub async fn handle(
        &self,
        dev: &[u8],
        ip: IpAddr,
        req_id: u64,
        req: CtlRequest,
        online: &(dyn Fn(&[u8]) -> bool + Sync),
    ) -> Handled {
        let user = self.account_of(dev);
        let ipstr = ip.to_string();
        match req {
            CtlRequest::SendCode { target } => self.send_code(&ipstr, &target).await,
            CtlRequest::Verify {
                target,
                code,
                device_name,
                kind,
            } => {
                self.verify(dev, &ipstr, &target, &code, &device_name, kind)
                    .await
            }
            CtlRequest::HostEnroll { name } => self.host_enroll(dev, user, &name, req_id),
            _ if user.is_none() => Handled::err(CtlError::NotLoggedIn, "not logged in"),
            _ if self.is_suspended(user.unwrap()) => {
                Handled::err(CtlError::Suspended, "account suspended")
            }
            CtlRequest::Whoami => self.whoami(user.unwrap()),
            CtlRequest::ListDevices => self.list(user.unwrap(), dev, online),
            CtlRequest::RenameDevice { id, name } => self.rename(user.unwrap(), &id, &name).await,
            CtlRequest::RemoveDevice { id } => {
                self.remove(user.unwrap(), &id, "user", &ipstr).await
            }
            CtlRequest::Logout => self.remove(user.unwrap(), dev, "user", &ipstr).await,
            CtlRequest::ClaimHost { code } => {
                self.claim_host(user.unwrap(), &ipstr, &code, online).await
            }
            CtlRequest::DeleteAccount => {
                match self.delete_account(user.unwrap(), "user", &ipstr).await {
                    Ok(gone) => Handled {
                        reply: CtlReply::Ok,
                        effects: gone.into_iter().map(Effect::CloseConns).collect(),
                    },
                    Err(_) => Handled::err(CtlError::Internal, "internal error"),
                }
            }
        }
    }

    async fn send_code(&self, ip: &str, target: &str) -> Handled {
        let cfg = self.cfg();
        let c = match self.parse(&cfg, target) {
            Ok(c) => c,
            Err(h) => {
                self.audit(
                    "send_code",
                    "user",
                    None,
                    "",
                    ip,
                    "rejected: invalid target",
                );
                return h;
            }
        };
        let (sender, channel) = match c.kind {
            Kind::Phone => (self.sms.clone(), Channel::Sms),
            Kind::Email => (self.email.clone(), Channel::Email),
        };
        let Some(sender) = sender else {
            return Handled::err(
                CtlError::MethodUnavailable,
                "this login method is not available",
            );
        };
        let h = self.hash_contact(&c);
        let exists = match self.db(move |s| s.contact_exists(&h)).await {
            Ok(v) => v,
            Err(e) => return self.internal("contact_exists", e),
        };
        let sent = Handled::just(CtlReply::CodeSent {
            resend_after_secs: cfg.send_cooldown_secs as u32,
        });
        if !exists && !Self::may_register(&cfg, &c) {
            // 不能注册的新号码：应答与成功完全一致，且不发送，避免泄露名单与账号是否存在
            self.audit(
                "send_code",
                "system",
                None,
                &c.masked,
                ip,
                "skipped: registration not allowed",
            );
            return sent;
        }
        let code = random_chars(6, b"0123456789");
        let now = self.clock.now();
        let otp = Otp {
            mac: self.code_mac(&c, &code),
            expires: now + cfg.code_ttl_secs,
            attempts: 0,
        };
        let rates = Rates {
            cooldown: cfg.send_cooldown_secs,
            target_per_hour: cfg.per_target_per_hour,
            target_per_day: cfg.per_target_per_day,
            ip_per_hour: cfg.per_ip_per_hour,
            cap_sms_per_day: cfg.sms_daily_cap,
            cap_email_per_day: cfg.email_daily_cap,
        };
        let ipo = ip.to_string();
        let key = match self
            .db(move |s| s.reserve_send(now, h, &ipo, channel, &otp, &rates))
            .await
        {
            Ok(Ok(k)) => k,
            Ok(Err(Reject::Limited(secs))) => {
                self.audit(
                    "send_code",
                    "system",
                    None,
                    &c.masked,
                    ip,
                    &format!("rate limited ({secs}s)"),
                );
                return Handled::limited(secs);
            }
            Ok(Err(Reject::Cap)) => {
                self.audit(
                    "send_code",
                    "system",
                    None,
                    &c.masked,
                    ip,
                    "daily cap reached",
                );
                return Handled::err(
                    CtlError::DailyCapReached,
                    "daily sending limit reached, try again later",
                );
            }
            Err(e) => return self.internal("reserve_send", e),
        };
        let ttl_min = (cfg.code_ttl_secs / 60).max(1) as u32;
        if let Err(e) = sender.send(&c, &code, ttl_min).await {
            tracing::warn!("accounts: delivering code to {} failed: {e:#}", c.masked);
            self.audit(
                "send_code",
                "system",
                None,
                &c.masked,
                ip,
                "delivery failed",
            );
            let _ = self.db(move |s| s.rollback_send(key, h)).await;
            return Handled::err(
                CtlError::Unavailable,
                "could not deliver the code, try again later",
            );
        }
        self.audit("send_code", "user", None, &c.masked, ip, "sent");
        sent
    }

    async fn verify(
        &self,
        dev: &[u8],
        ip: &str,
        target: &str,
        code: &str,
        device_name: &str,
        kind: DeviceKind,
    ) -> Handled {
        let cfg = self.cfg();
        let c = match self.parse(&cfg, target) {
            Ok(c) => c,
            Err(h) => return h,
        };
        let Some(name) = clean_device_name(device_name) else {
            return Handled::err(CtlError::BadRequest, "invalid device name");
        };
        if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
            return Handled::err(CtlError::BadCode, "wrong or expired code");
        }
        let h = self.hash_contact(&c);
        let expect = self.code_mac(&c, code);
        let (now, max) = (self.clock.now(), cfg.max_code_attempts);
        match self
            .db(move |s| s.check_code(now, h, max, |stored| bool::from(stored.ct_eq(&expect))))
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                self.audit(
                    "login_failed",
                    "user",
                    None,
                    &c.masked,
                    ip,
                    "wrong or expired code",
                );
                return Handled::err(CtlError::BadCode, "wrong or expired code");
            }
            Err(e) => return self.internal("check_code", e),
        }
        let (may_create, masked, d, maxd) = (
            Self::may_register(&cfg, &c),
            c.masked.clone(),
            dev.to_vec(),
            cfg.max_devices_per_account,
        );
        let _g = self.gate.lock().await;
        let n = name.clone();
        let out = match self
            .db(move |s| s.login(now, h, &masked, may_create, &d, &n, kind, maxd))
            .await
        {
            Ok(Ok(o)) => o,
            Ok(Err(LoginErr::NotAllowed)) => {
                self.audit(
                    "login_failed",
                    "system",
                    None,
                    &c.masked,
                    ip,
                    "registration not allowed",
                );
                return Handled::err(
                    CtlError::NotAllowed,
                    "registration is not open for this account",
                );
            }
            Ok(Err(LoginErr::Suspended)) => {
                self.audit(
                    "login_failed",
                    "system",
                    None,
                    &c.masked,
                    ip,
                    "account suspended",
                );
                return Handled::err(CtlError::Suspended, "account suspended");
            }
            Ok(Err(LoginErr::TooManyDevices)) => {
                self.audit(
                    "login_failed",
                    "system",
                    None,
                    &c.masked,
                    ip,
                    "too many devices",
                );
                return Handled::err(CtlError::TooManyDevices, "too many devices on this account");
            }
            Err(e) => return self.internal("login", e),
        };
        {
            let mut cache = self.cache.lock().unwrap();
            cache.devices.insert(
                dev.to_vec(),
                Device {
                    user: out.user,
                    name,
                    kind,
                    added: now,
                },
            );
            cache.users.insert(out.user, out.account.clone());
        }
        self.audit(
            if out.new_account {
                "account_created"
            } else {
                "login"
            },
            "user",
            Some(out.user),
            &out.account.masked,
            ip,
            &format!("{} {}", kind_name(kind), &fingerprint(dev)[..9]),
        );
        let effects = if out.previous.is_some() {
            vec![Effect::CloseConns(dev.to_vec())]
        } else {
            vec![]
        };
        Handled {
            reply: CtlReply::LoggedIn {
                account: AccountView {
                    contact: out.account.masked,
                    created: out.account.created,
                },
                new_account: out.new_account,
            },
            effects,
        }
    }

    fn whoami(&self, user: u64) -> Handled {
        match self.cache.lock().unwrap().users.get(&user) {
            Some(u) => Handled::just(CtlReply::Account(AccountView {
                contact: u.masked.clone(),
                created: u.created,
            })),
            None => Handled::err(CtlError::NotLoggedIn, "not logged in"),
        }
    }

    fn list(&self, user: u64, me: &[u8], online: &(dyn Fn(&[u8]) -> bool + Sync)) -> Handled {
        let mut v: Vec<DeviceView> = {
            let c = self.cache.lock().unwrap();
            c.devices
                .iter()
                .filter(|(_, d)| d.user == user)
                .map(|(k, d)| self.view(k, d, me, online))
                .collect()
        };
        v.sort_by(|a, b| {
            a.added
                .cmp(&b.added)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
        Handled::just(CtlReply::Devices(v))
    }

    fn owned(&self, user: u64, id: &[u8]) -> Option<Device> {
        self.cache
            .lock()
            .unwrap()
            .devices
            .get(id)
            .filter(|d| d.user == user)
            .cloned()
    }

    async fn rename(&self, user: u64, id: &[u8], name: &str) -> Handled {
        let Some(name) = clean_device_name(name) else {
            return Handled::err(CtlError::BadRequest, "invalid device name");
        };
        let _g = self.gate.lock().await;
        let Some(mut d) = self.owned(user, id) else {
            return Handled::err(CtlError::NotFound, "no such device");
        };
        d.name = name;
        let (k, dd) = (id.to_vec(), d.clone());
        if let Err(e) = self.db(move |s| s.put_device(&k, &dd)).await {
            return self.internal("rename", e);
        }
        self.cache.lock().unwrap().devices.insert(id.to_vec(), d);
        Handled::just(CtlReply::Ok)
    }

    async fn remove(&self, user: u64, id: &[u8], actor: &str, ip: &str) -> Handled {
        let _g = self.gate.lock().await;
        let Some(d) = self.owned(user, id) else {
            return Handled::err(CtlError::NotFound, "no such device");
        };
        let k = id.to_vec();
        if let Err(e) = self.db(move |s| s.remove_device(&k)).await {
            return self.internal("remove", e);
        }
        self.cache.lock().unwrap().devices.remove(id);
        self.audit(
            "device_removed",
            actor,
            Some(user),
            &self.masked_of(user),
            ip,
            &format!("{} {}", kind_name(d.kind), &fingerprint(id)[..9]),
        );
        Handled {
            reply: CtlReply::Ok,
            effects: vec![Effect::CloseConns(id.to_vec())],
        }
    }

    fn host_enroll(&self, dev: &[u8], user: Option<u64>, name: &str, req_id: u64) -> Handled {
        if user.is_some() {
            return Handled::err(
                CtlError::NotAllowed,
                "this device already belongs to an account",
            );
        }
        let cfg = self.cfg();
        let Some(name) = clean_device_name(name) else {
            return Handled::err(CtlError::BadRequest, "invalid device name");
        };
        let now = self.clock.now();
        let mut e = self.enrolls.lock().unwrap();
        e.retain(|_, v| v.expires > now);
        e.retain(|_, v| v.device != dev); // 同一设备重新申请，旧码作废
        if e.len() >= cfg.max_pending_enrolls {
            return Handled::err(
                CtlError::Unavailable,
                "too many pending enrollments, try again later",
            );
        }
        let code = loop {
            let c = random_chars(HOST_CODE_LEN, CODE_ALPHABET);
            if !e.contains_key(&c) {
                break c;
            }
        };
        e.insert(
            code.clone(),
            Enroll {
                device: dev.to_vec(),
                name,
                expires: now + cfg.host_code_ttl_secs,
                req_id,
            },
        );
        Handled::just(CtlReply::HostCode {
            code,
            ttl_secs: cfg.host_code_ttl_secs as u32,
        })
    }

    async fn claim_host(
        &self,
        user: u64,
        ip: &str,
        code: &str,
        online: &(dyn Fn(&[u8]) -> bool + Sync),
    ) -> Handled {
        let cfg = self.cfg();
        let now = self.clock.now();
        if let Some((_, until)) = self.claim_fails.lock().unwrap().get(&user).copied() {
            if until > now {
                return Handled::limited(until - now);
            }
        }
        if let Some((_, _, until)) = self.claim_ip_fails.lock().unwrap().get(ip).copied() {
            if until > now {
                return Handled::limited(until - now);
            }
        }
        // 只留数字：允许输入时带空格或连字符（1234 5678、1234-5678）
        let code: String = code.chars().filter(char::is_ascii_digit).collect();
        let found = {
            let mut e = self.enrolls.lock().unwrap();
            e.retain(|_, v| v.expires > now);
            e.remove(&code)
        };
        let Some(en) = found.filter(|en| online(&en.device)) else {
            let mut f = self.claim_fails.lock().unwrap();
            let s = f.entry(user).or_insert((0, 0));
            s.0 += 1;
            if s.0 >= cfg.claim_max_failures {
                *s = (0, now + cfg.claim_cooldown_secs);
            }
            drop(f);
            {
                let mut f = self.claim_ip_fails.lock().unwrap();
                // 窗口和冷却都过了的记录不再保留，表不会无限增长
                f.retain(|_, (_, start, until)| {
                    *until > now || *start + cfg.claim_cooldown_secs > now
                });
                let s = f.entry(ip.to_string()).or_insert((0, now, 0));
                if s.1 + cfg.claim_cooldown_secs <= now {
                    *s = (0, now, 0); // 上一个窗口已过，重新计数
                }
                s.0 += 1;
                if s.0 >= cfg.claim_ip_max_failures {
                    *s = (0, now, now + cfg.claim_cooldown_secs);
                }
            }
            self.audit(
                "claim_failed",
                "user",
                Some(user),
                &self.masked_of(user),
                ip,
                "invalid or expired device code",
            );
            return Handled::err(CtlError::NotFound, "invalid or expired code");
        };
        let _g = self.gate.lock().await;
        let (host, name, maxd) = (
            en.device.clone(),
            en.name.clone(),
            cfg.max_devices_per_account,
        );
        match self
            .db(move |s| s.add_device(now, user, &host, &name, DeviceKind::Host, maxd))
            .await
        {
            Ok(Ok(())) => {}
            Ok(Err(_)) => {
                self.enrolls.lock().unwrap().insert(code, en);
                return Handled::err(CtlError::TooManyDevices, "too many devices on this account");
            }
            Err(e) => return self.internal("claim_host", e),
        }
        let d = Device {
            user,
            name: en.name.clone(),
            kind: DeviceKind::Host,
            added: now,
        };
        let account = {
            let mut c = self.cache.lock().unwrap();
            c.devices.insert(en.device.clone(), d.clone());
            c.users.get(&user).map(|u| AccountView {
                contact: u.masked.clone(),
                created: u.created,
            })
        };
        self.claim_fails.lock().unwrap().remove(&user);
        self.audit(
            "host_enrolled",
            "user",
            Some(user),
            &self.masked_of(user),
            ip,
            &format!("host {}", &fingerprint(&en.device)[..9]),
        );
        let view = self.view(&en.device, &d, &[], online);
        let mut effects = vec![];
        if let Some(account) = account {
            effects.push(Effect::Push {
                to: en.device,
                conn_id: en.req_id,
                reply: CtlReply::HostEnrolled { account },
            });
        }
        Handled {
            reply: CtlReply::Claimed(view),
            effects,
        }
    }

    /// 删除账号及其全部设备。用户自己注销与运营方删除共用。返回被删除的设备，调用方负责断开它们的连接。
    async fn delete_account(
        &self,
        user: u64,
        actor: &str,
        ip: &str,
    ) -> Result<Vec<DeviceId>, AdminError> {
        let _g = self.gate.lock().await;
        let masked = self.masked_of(user);
        let gone = match self.db(move |s| s.delete_user(user)).await {
            Ok(Some(g)) => g,
            Ok(None) => return Err(AdminError::NotFound),
            Err(e) => {
                tracing::error!("accounts: delete_user: {e:#}");
                return Err(AdminError::Internal);
            }
        };
        {
            let mut c = self.cache.lock().unwrap();
            c.users.remove(&user);
            for k in &gone {
                c.devices.remove(k);
            }
        }
        self.claim_fails.lock().unwrap().remove(&user);
        self.audit(
            "account_deleted",
            actor,
            Some(user),
            &masked,
            ip,
            &format!("{} devices removed", gone.len()),
        );
        Ok(gone)
    }

    // ───────────────────────── 运营接口 ─────────────────────────

    fn row(
        &self,
        c: &Cache,
        id: u64,
        u: &User,
        online: &(dyn Fn(&[u8]) -> bool + Sync),
    ) -> UserRow {
        let mine: Vec<&DeviceId> = c
            .devices
            .iter()
            .filter(|(_, d)| d.user == id)
            .map(|(k, _)| k)
            .collect();
        UserRow {
            id,
            contact: u.masked.clone(),
            created: u.created,
            last_login: u.last_login,
            suspended: u.suspended.clone(),
            devices: mine.len(),
            online: mine.iter().filter(|k| online(k)).count(),
        }
    }

    pub async fn overview(&self, online: &(dyn Fn(&[u8]) -> bool + Sync)) -> Overview {
        let cfg = self.cfg();
        let since = self.clock.now().saturating_sub(86_400);
        let (sms, email) = self
            .db(move |s| s.sends_since(since))
            .await
            .unwrap_or((0, 0));
        let pending = self.enrolls.lock().unwrap().len();
        let c = self.cache.lock().unwrap();
        Overview {
            users: c.users.len(),
            suspended_users: c.users.values().filter(|u| u.suspended.is_some()).count(),
            devices: c.devices.len(),
            hosts: c
                .devices
                .values()
                .filter(|d| d.kind == DeviceKind::Host)
                .count(),
            phones: c
                .devices
                .values()
                .filter(|d| d.kind == DeviceKind::Phone)
                .count(),
            online_devices: c.devices.keys().filter(|k| online(k)).count(),
            sms_sent_24h: sms,
            email_sent_24h: email,
            sms_daily_cap: cfg.sms_daily_cap,
            email_daily_cap: cfg.email_daily_cap,
            registration: Tunables::of(&cfg).registration,
            pending_enrollments: pending,
        }
    }

    /// 查询账号。`query` 可以是完整手机号或邮箱（精确匹配）、账号编号，或掩码形式里的片段。
    pub async fn list_users(
        &self,
        query: Option<&str>,
        offset: usize,
        limit: usize,
        online: &(dyn Fn(&[u8]) -> bool + Sync),
    ) -> (usize, Vec<UserRow>) {
        let q = query.map(str::trim).filter(|q| !q.is_empty());
        let exact: Option<u64> = match q {
            Some(q) => match contact::parse(q, &self.cfg().allowed_country_codes) {
                Ok(c) => {
                    let h = self.hash_contact(&c);
                    self.db(move |s| s.find_user(&h)).await.ok().flatten()
                }
                Err(_) => None,
            },
            None => None,
        };
        let c = self.cache.lock().unwrap();
        let mut ids: Vec<u64> = c
            .users
            .iter()
            .filter(|(id, u)| match q {
                None => true,
                Some(q) => {
                    Some(**id) == exact
                        || id.to_string() == q
                        || u.masked.to_lowercase().contains(&q.to_lowercase())
                }
            })
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        let total = ids.len();
        let rows = ids
            .into_iter()
            .skip(offset)
            .take(limit.min(200))
            .filter_map(|id| c.users.get(&id).map(|u| self.row(&c, id, u, online)))
            .collect();
        (total, rows)
    }

    pub fn user_detail(
        &self,
        id: u64,
        online: &(dyn Fn(&[u8]) -> bool + Sync),
    ) -> Result<UserDetail, AdminError> {
        let c = self.cache.lock().unwrap();
        let u = c.users.get(&id).ok_or(AdminError::NotFound)?;
        let mut device_list: Vec<DeviceRow> = c
            .devices
            .iter()
            .filter(|(_, d)| d.user == id)
            .map(|(k, d)| DeviceRow {
                id: hex::encode(k),
                name: d.name.clone(),
                kind: kind_name(d.kind),
                fingerprint: fingerprint(k),
                online: online(k),
                added: d.added,
            })
            .collect();
        device_list.sort_by(|a, b| a.added.cmp(&b.added).then_with(|| a.id.cmp(&b.id)));
        Ok(UserDetail {
            user: self.row(&c, id, u, online),
            device_list,
        })
    }

    fn devices_of(&self, user: u64) -> Vec<DeviceId> {
        self.cache
            .lock()
            .unwrap()
            .devices
            .iter()
            .filter(|(_, d)| d.user == user)
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// 停用账号：该账号下所有设备立即断开，之后无法登录、无法互相路由，数据保留。
    pub async fn admin_suspend(&self, id: u64, reason: &str) -> Result<Vec<Effect>, AdminError> {
        let reason: String = reason
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect();
        let reason = if reason.is_empty() {
            "suspended by operator".to_string()
        } else {
            reason
        };
        self.set_suspended(id, Some(reason.clone()), "admin_suspend", &reason)
            .await
    }

    pub async fn admin_unsuspend(&self, id: u64) -> Result<Vec<Effect>, AdminError> {
        self.set_suspended(id, None, "admin_unsuspend", "").await
    }

    async fn set_suspended(
        &self,
        id: u64,
        reason: Option<String>,
        kind: &str,
        detail: &str,
    ) -> Result<Vec<Effect>, AdminError> {
        let _g = self.gate.lock().await;
        let r = reason.clone();
        let u = match self.db(move |s| s.set_suspended(id, r)).await {
            Ok(Some(u)) => u,
            Ok(None) => return Err(AdminError::NotFound),
            Err(e) => {
                tracing::error!("accounts: set_suspended: {e:#}");
                return Err(AdminError::Internal);
            }
        };
        self.cache.lock().unwrap().users.insert(id, u.clone());
        self.audit(kind, "admin", Some(id), &u.masked, "", detail);
        Ok(if reason.is_some() {
            self.devices_of(id)
                .into_iter()
                .map(Effect::CloseConns)
                .collect()
        } else {
            vec![]
        })
    }

    pub async fn admin_delete_user(&self, id: u64) -> Result<Vec<Effect>, AdminError> {
        Ok(self
            .delete_account(id, "admin", "")
            .await?
            .into_iter()
            .map(Effect::CloseConns)
            .collect())
    }

    pub async fn admin_remove_device(&self, dev: &[u8]) -> Result<Vec<Effect>, AdminError> {
        let user = self.account_of(dev).ok_or(AdminError::NotFound)?;
        match self.remove(user, dev, "admin", "").await {
            Handled {
                reply: CtlReply::Ok,
                effects,
            } => Ok(effects),
            Handled {
                reply:
                    CtlReply::Error {
                        code: CtlError::NotFound,
                        ..
                    },
                ..
            } => Err(AdminError::NotFound),
            _ => Err(AdminError::Internal),
        }
    }

    pub async fn audit_recent(&self, limit: usize) -> Vec<AuditEvent> {
        self.db(move |s| s.audit_recent(limit.min(500)))
            .await
            .unwrap_or_default()
    }

    pub fn tunables(&self) -> Tunables {
        Tunables::of(&self.cfg.read().unwrap())
    }

    pub async fn set_tunables(&self, t: Tunables) -> Result<Tunables, AdminError> {
        let t = t.validated().map_err(AdminError::Invalid)?;
        let raw = postcard::to_stdvec(&t).map_err(|_| AdminError::Internal)?;
        self.db(move |s| s.kv_put("tunables", &raw))
            .await
            .map_err(|e| {
                tracing::error!("accounts: save settings: {e:#}");
                AdminError::Internal
            })?;
        t.apply(&mut self.cfg.write().unwrap());
        self.audit(
            "settings_changed",
            "admin",
            None,
            "",
            "",
            &format!(
                "registration={} sms_cap={} email_cap={} ip_hour={} allowlist={}",
                t.registration,
                t.sms_daily_cap,
                t.email_daily_cap,
                t.per_ip_per_hour,
                t.allowlist.len()
            ),
        );
        Ok(t)
    }

    /// 备份到 `DIR/backups/<时间戳>/`：一致的数据库快照加 `pepper`（没有它备份无法登录）。
    /// 只保留最新的 [`BACKUPS_KEPT`] 份。返回备份目录。
    pub async fn backup(&self) -> Result<std::path::PathBuf> {
        let dir = self
            .dir
            .join("backups")
            .join(format!("{:020}", self.clock.now()));
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                self.dir.join("backups"),
                std::fs::Permissions::from_mode(0o700),
            )?;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let db_path = dir.join("accounts.redb");
        let target = db_path.clone();
        self.db(move |s| s.backup(&target)).await?;
        std::fs::copy(self.dir.join("pepper"), dir.join("pepper"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in ["accounts.redb", "pepper"] {
                std::fs::set_permissions(dir.join(f), std::fs::Permissions::from_mode(0o600))?;
            }
        }
        let mut all: Vec<_> = std::fs::read_dir(self.dir.join("backups"))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        all.sort();
        while all.len() > BACKUPS_KEPT {
            let _ = std::fs::remove_dir_all(all.remove(0));
        }
        Ok(dir)
    }

    fn newest_backup_age(&self) -> Option<u64> {
        let newest = std::fs::read_dir(self.dir.join("backups"))
            .ok()?
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse::<u64>().ok())
            .max()?;
        Some(self.clock.now().saturating_sub(newest))
    }

    /// 定期维护：清理过期的审计日志；距上次备份超过一天就自动备份。
    pub async fn maintenance(&self) {
        if self.newest_backup_age().is_none_or(|age| age >= 86_400) {
            match self.backup().await {
                Ok(p) => tracing::info!("backup written to {}", p.display()),
                Err(e) => tracing::error!("automatic backup failed: {e:#}"),
            }
        }
        let before = self
            .clock
            .now()
            .saturating_sub(self.cfg().audit_retention_secs);
        match self.db(move |s| s.audit_prune(before)).await {
            Ok(n) if n > 0 => tracing::info!("pruned {n} audit events"),
            Ok(_) => {}
            Err(e) => tracing::warn!("audit prune failed: {e:#}"),
        }
    }
}
