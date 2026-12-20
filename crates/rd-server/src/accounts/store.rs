//! 账号持久化（redb）。限流计数、验证码尝试次数、登记关系都在事务里原子更新，
//! 进程重启不丢，也不会因为并发请求而被绕过。

use anyhow::{Context, Result};
use rd_core::account::DeviceKind;
use redb::{Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};
use serde::{Deserialize, Serialize};
use std::path::Path;

type Tbl = TableDefinition<'static, &'static [u8], &'static [u8]>;
const USERS: Tbl = TableDefinition::new("users"); // user_id(8) -> User
const INDEX: Tbl = TableDefinition::new("contact_index"); // contact hash(32) -> user_id(8)
const DEVICES: Tbl = TableDefinition::new("devices"); // device key(32) -> Device
const OTP: Tbl = TableDefinition::new("otp"); // contact hash(32) -> Otp
const SENDLOG: Tbl = TableDefinition::new("send_log"); // ts(8)|seq(4) -> LogEntry
const META: Tbl = TableDefinition::new("meta");
const AUDIT: Tbl = TableDefinition::new("audit"); // ts(8)|seq(4) -> AuditEvent
const KV: Tbl = TableDefinition::new("kv");
/// 审计表的行数上限：超过就删最旧的一批，防止被刷请求撑大磁盘。
const AUDIT_MAX_ROWS: u64 = 50_000;
const AUDIT_TRIM: usize = 5_000;

pub type Hash = [u8; 32];
pub type Snapshot = (Vec<(Vec<u8>, Device)>, Vec<(u64, User)>);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub masked: String,
    pub created: u64,
    /// 登录标识的哈希，用于注销账号时清理索引
    pub hash: Hash,
    pub last_login: u64,
    /// 被运营方停用的原因；`None` 表示正常
    pub suspended: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEvent {
    pub ts: u64,
    pub kind: String,
    /// user / admin / system
    pub actor: String,
    /// 0 表示与具体账号无关
    pub user: u64,
    /// 仅掩码形式
    pub contact: String,
    pub ip: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub user: u64,
    pub name: String,
    pub kind: DeviceKind,
    pub added: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Otp {
    pub mac: Hash,
    pub expires: u64,
    pub attempts: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Channel {
    Sms,
    Email,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LogEntry {
    target: Hash,
    ip: String,
    channel: Channel,
}

pub struct Rates {
    pub cooldown: u64,
    pub target_per_hour: u32,
    pub target_per_day: u32,
    pub ip_per_hour: u32,
    pub cap_sms_per_day: u32,
    pub cap_email_per_day: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    /// 触发冷却或频率限制，建议等待的秒数
    Limited(u64),
    /// 全站当日条数熔断
    Cap,
}

pub type SendKey = [u8; 12];

pub struct Store {
    db: Database,
}

fn enc<T: Serialize>(v: &T) -> Result<Vec<u8>> {
    Ok(postcard::to_stdvec(v)?)
}

fn dec<T: for<'a> Deserialize<'a>>(b: &[u8]) -> Result<T> {
    Ok(postcard::from_bytes(b)?)
}

fn log_key(ts: u64, seq: u32) -> SendKey {
    let mut k = [0u8; 12];
    k[..8].copy_from_slice(&ts.to_be_bytes());
    k[8..].copy_from_slice(&seq.to_be_bytes());
    k
}

pub struct LoginOut {
    pub user: u64,
    pub account: User,
    pub new_account: bool,
    /// 该设备之前属于哪个账号（换号登录时用来断开旧账号下的连接）
    pub previous: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum LoginErr {
    /// 注册策略不允许创建这个新账号
    NotAllowed,
    Suspended,
    TooManyDevices,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Database::create(path).with_context(|| format!("open {}", path.display()))?;
        let w = db.begin_write()?;
        for t in [USERS, INDEX, DEVICES, OTP, SENDLOG, META, AUDIT, KV] {
            w.open_table(t)?;
        }
        w.commit()?;
        Ok(Self { db })
    }

    pub fn load(&self) -> Result<Snapshot> {
        let r = self.db.begin_read()?;
        let mut devices = Vec::new();
        for e in r.open_table(DEVICES)?.iter()? {
            let (k, v) = e?;
            devices.push((k.value().to_vec(), dec::<Device>(v.value())?));
        }
        let mut users = Vec::new();
        for e in r.open_table(USERS)?.iter()? {
            let (k, v) = e?;
            users.push((
                u64::from_be_bytes(k.value().try_into().context("user id")?),
                dec::<User>(v.value())?,
            ));
        }
        Ok((devices, users))
    }

    pub fn contact_exists(&self, h: &Hash) -> Result<bool> {
        let r = self.db.begin_read()?;
        let t = r.open_table(INDEX)?;
        let found = t.get(h.as_slice())?.is_some();
        Ok(found)
    }

    /// 原子地检查所有频率限制，通过则登记发送记录并写入验证码。
    pub fn reserve_send(
        &self,
        now: u64,
        target: Hash,
        ip: &str,
        channel: Channel,
        otp: &Otp,
        r: &Rates,
    ) -> Result<Result<SendKey, Reject>> {
        let w = self.db.begin_write()?;
        let key;
        {
            let mut log = w.open_table(SENDLOG)?;
            let day_ago = now.saturating_sub(86_400);
            let hour_ago = now.saturating_sub(3_600);
            let mut recent: Vec<(u64, LogEntry)> = Vec::new();
            let mut stale: Vec<Vec<u8>> = Vec::new();
            for e in log.iter()? {
                let (k, v) = e?;
                let ts = u64::from_be_bytes(k.value()[..8].try_into().context("log key")?);
                if ts < now.saturating_sub(2 * 86_400) {
                    stale.push(k.value().to_vec());
                } else if ts >= day_ago {
                    recent.push((ts, dec(v.value())?));
                }
            }
            let mine: Vec<u64> = recent
                .iter()
                .filter(|(_, e)| e.target == target)
                .map(|(t, _)| *t)
                .collect();
            if let Some(last) = mine.iter().max() {
                if now.saturating_sub(*last) < r.cooldown {
                    return Ok(Err(Reject::Limited(r.cooldown - (now - last))));
                }
            }
            let in_hour: Vec<u64> = mine.iter().copied().filter(|t| *t >= hour_ago).collect();
            if in_hour.len() as u32 >= r.target_per_hour {
                let oldest = in_hour.iter().min().copied().unwrap_or(now);
                return Ok(Err(Reject::Limited(
                    (oldest + 3_600).saturating_sub(now).max(1),
                )));
            }
            if mine.len() as u32 >= r.target_per_day {
                let oldest = mine.iter().min().copied().unwrap_or(now);
                return Ok(Err(Reject::Limited(
                    (oldest + 86_400).saturating_sub(now).max(1),
                )));
            }
            let ip_hour: Vec<u64> = recent
                .iter()
                .filter(|(t, e)| *t >= hour_ago && e.ip == ip)
                .map(|(t, _)| *t)
                .collect();
            if ip_hour.len() as u32 >= r.ip_per_hour {
                let oldest = ip_hour.iter().min().copied().unwrap_or(now);
                return Ok(Err(Reject::Limited(
                    (oldest + 3_600).saturating_sub(now).max(1),
                )));
            }
            let cap = match channel {
                Channel::Sms => r.cap_sms_per_day,
                Channel::Email => r.cap_email_per_day,
            };
            if recent.iter().filter(|(_, e)| e.channel == channel).count() as u32 >= cap {
                return Ok(Err(Reject::Cap));
            }
            for k in stale {
                log.remove(k.as_slice())?;
            }
            let mut meta = w.open_table(META)?;
            let seq = meta
                .get(b"log_seq".as_slice())?
                .map(|g| u32::from_be_bytes(g.value().try_into().unwrap_or([0; 4])))
                .unwrap_or(0)
                .wrapping_add(1);
            meta.insert(b"log_seq".as_slice(), seq.to_be_bytes().as_slice())?;
            key = log_key(now, seq);
            log.insert(
                key.as_slice(),
                enc(&LogEntry {
                    target,
                    ip: ip.to_string(),
                    channel,
                })?
                .as_slice(),
            )?;
            w.open_table(OTP)?
                .insert(target.as_slice(), enc(otp)?.as_slice())?;
        }
        w.commit()?;
        Ok(Ok(key))
    }

    /// 发送失败时撤销：删除发送记录与验证码，用户可以立即重试。
    pub fn rollback_send(&self, key: SendKey, target: Hash) -> Result<()> {
        let w = self.db.begin_write()?;
        w.open_table(SENDLOG)?.remove(key.as_slice())?;
        w.open_table(OTP)?.remove(target.as_slice())?;
        w.commit()?;
        Ok(())
    }

    /// 校验验证码。先累加尝试次数并落盘再比较：并发爆破也无法超过上限；通过即作废（单次有效）。
    pub fn check_code(
        &self,
        now: u64,
        target: Hash,
        max_attempts: u32,
        matches: impl FnOnce(&Hash) -> bool,
    ) -> Result<bool> {
        let w = self.db.begin_write()?;
        let ok;
        {
            let mut t = w.open_table(OTP)?;
            let cur: Option<Otp> = match t.get(target.as_slice())? {
                Some(g) => Some(dec(g.value())?),
                None => None,
            };
            ok = match cur {
                None => false,
                Some(o) if o.expires <= now => {
                    t.remove(target.as_slice())?;
                    false
                }
                Some(mut o) => {
                    o.attempts += 1;
                    if o.attempts > max_attempts {
                        t.remove(target.as_slice())?;
                        false
                    } else if matches(&o.mac) {
                        t.remove(target.as_slice())?;
                        true
                    } else {
                        t.insert(target.as_slice(), enc(&o)?.as_slice())?;
                        false
                    }
                }
            };
        }
        w.commit()?;
        Ok(ok)
    }

    /// 登录：找到或创建账号，并把设备登记到该账号。
    #[allow(clippy::too_many_arguments)]
    pub fn login(
        &self,
        now: u64,
        target: Hash,
        masked: &str,
        may_create: bool,
        dev: &[u8],
        name: &str,
        kind: DeviceKind,
        max_devices: usize,
    ) -> Result<Result<LoginOut, LoginErr>> {
        let w = self.db.begin_write()?;
        let out;
        {
            let mut idx = w.open_table(INDEX)?;
            let mut users = w.open_table(USERS)?;
            let existing: Option<u64> = match idx.get(target.as_slice())? {
                Some(g) => Some(u64::from_be_bytes(g.value().try_into().context("user id")?)),
                None => None,
            };
            let (user, account, new_account) = match existing {
                Some(id) => {
                    let mut u: User = dec(users
                        .get(id.to_be_bytes().as_slice())?
                        .context("index points at a missing user")?
                        .value())?;
                    if u.suspended.is_some() {
                        return Ok(Err(LoginErr::Suspended));
                    }
                    u.last_login = now;
                    users.insert(id.to_be_bytes().as_slice(), enc(&u)?.as_slice())?;
                    (id, u, false)
                }
                None => {
                    if !may_create {
                        return Ok(Err(LoginErr::NotAllowed));
                    }
                    let mut meta = w.open_table(META)?;
                    let id = meta
                        .get(b"next_user".as_slice())?
                        .map(|g| u64::from_be_bytes(g.value().try_into().unwrap_or([0; 8])))
                        .unwrap_or(1);
                    meta.insert(b"next_user".as_slice(), (id + 1).to_be_bytes().as_slice())?;
                    let u = User {
                        masked: masked.to_string(),
                        created: now,
                        hash: target,
                        last_login: now,
                        suspended: None,
                    };
                    users.insert(id.to_be_bytes().as_slice(), enc(&u)?.as_slice())?;
                    idx.insert(target.as_slice(), id.to_be_bytes().as_slice())?;
                    (id, u, true)
                }
            };
            let mut devs = w.open_table(DEVICES)?;
            let mut count = 0usize;
            let mut previous = None;
            for e in devs.iter()? {
                let (k, v) = e?;
                let d: Device = dec(v.value())?;
                if k.value() == dev {
                    previous = Some(d.user);
                } else if d.user == user {
                    count += 1;
                }
            }
            if count >= max_devices {
                return Ok(Err(LoginErr::TooManyDevices));
            }
            devs.insert(
                dev,
                enc(&Device {
                    user,
                    name: name.to_string(),
                    kind,
                    added: now,
                })?
                .as_slice(),
            )?;
            out = LoginOut {
                user,
                account,
                new_account,
                previous: previous.filter(|p| *p != user),
            };
        }
        w.commit()?;
        Ok(Ok(out))
    }

    /// 把设备登记到已有账号（认领宿主机）。
    pub fn add_device(
        &self,
        now: u64,
        user: u64,
        dev: &[u8],
        name: &str,
        kind: DeviceKind,
        max_devices: usize,
    ) -> Result<Result<(), LoginErr>> {
        let w = self.db.begin_write()?;
        {
            let mut devs = w.open_table(DEVICES)?;
            let mut count = 0usize;
            for e in devs.iter()? {
                let (k, v) = e?;
                if k.value() != dev && dec::<Device>(v.value())?.user == user {
                    count += 1;
                }
            }
            if count >= max_devices {
                return Ok(Err(LoginErr::TooManyDevices));
            }
            devs.insert(
                dev,
                enc(&Device {
                    user,
                    name: name.to_string(),
                    kind,
                    added: now,
                })?
                .as_slice(),
            )?;
        }
        w.commit()?;
        Ok(Ok(()))
    }

    pub fn remove_device(&self, dev: &[u8]) -> Result<()> {
        let w = self.db.begin_write()?;
        w.open_table(DEVICES)?.remove(dev)?;
        w.commit()?;
        Ok(())
    }

    pub fn put_device(&self, dev: &[u8], d: &Device) -> Result<()> {
        let w = self.db.begin_write()?;
        w.open_table(DEVICES)?.insert(dev, enc(d)?.as_slice())?;
        w.commit()?;
        Ok(())
    }
}

impl Store {
    pub fn find_user(&self, h: &Hash) -> Result<Option<u64>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(INDEX)?;
        let id = match t.get(h.as_slice())? {
            Some(g) => Some(u64::from_be_bytes(g.value().try_into().context("user id")?)),
            None => None,
        };
        Ok(id)
    }

    /// 设置或清除停用状态。账号不存在返回 `None`，否则返回更新后的用户。
    pub fn set_suspended(&self, id: u64, reason: Option<String>) -> Result<Option<User>> {
        let w = self.db.begin_write()?;
        let out;
        {
            let mut t = w.open_table(USERS)?;
            let cur: Option<User> = match t.get(id.to_be_bytes().as_slice())? {
                Some(g) => Some(dec(g.value())?),
                None => None,
            };
            out = match cur {
                Some(mut u) => {
                    u.suspended = reason;
                    t.insert(id.to_be_bytes().as_slice(), enc(&u)?.as_slice())?;
                    Some(u)
                }
                None => None,
            };
        }
        w.commit()?;
        Ok(out)
    }

    /// 删除账号及其全部设备与登录索引，返回被删除的设备密钥。账号不存在返回 `None`。
    pub fn delete_user(&self, id: u64) -> Result<Option<Vec<Vec<u8>>>> {
        let w = self.db.begin_write()?;
        let mut gone = Vec::new();
        {
            let mut users = w.open_table(USERS)?;
            let cur: Option<User> = match users.get(id.to_be_bytes().as_slice())? {
                Some(g) => Some(dec(g.value())?),
                None => None,
            };
            let Some(u) = cur else { return Ok(None) };
            users.remove(id.to_be_bytes().as_slice())?;
            w.open_table(INDEX)?.remove(u.hash.as_slice())?;
            w.open_table(OTP)?.remove(u.hash.as_slice())?;
            let mut devs = w.open_table(DEVICES)?;
            for e in devs.iter()? {
                let (k, v) = e?;
                if dec::<Device>(v.value())?.user == id {
                    gone.push(k.value().to_vec());
                }
            }
            for k in &gone {
                devs.remove(k.as_slice())?;
            }
        }
        w.commit()?;
        Ok(Some(gone))
    }

    pub fn kv_get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(KV)?;
        let v = t.get(key.as_bytes())?.map(|g| g.value().to_vec());
        Ok(v)
    }

    pub fn kv_put(&self, key: &str, val: &[u8]) -> Result<()> {
        let w = self.db.begin_write()?;
        w.open_table(KV)?.insert(key.as_bytes(), val)?;
        w.commit()?;
        Ok(())
    }

    /// 滚动 24 小时内各通道已发送条数（短信、邮件）。
    pub fn sends_since(&self, since: u64) -> Result<(u32, u32)> {
        let r = self.db.begin_read()?;
        let t = r.open_table(SENDLOG)?;
        let (mut sms, mut email) = (0, 0);
        for e in t.iter()? {
            let (k, v) = e?;
            if u64::from_be_bytes(k.value()[..8].try_into().context("log key")?) >= since {
                match dec::<LogEntry>(v.value())?.channel {
                    Channel::Sms => sms += 1,
                    Channel::Email => email += 1,
                }
            }
        }
        Ok((sms, email))
    }

    pub fn audit_add(&self, ev: &AuditEvent) -> Result<()> {
        let w = self.db.begin_write()?;
        {
            let mut meta = w.open_table(META)?;
            let seq = meta
                .get(b"audit_seq".as_slice())?
                .map(|g| u32::from_be_bytes(g.value().try_into().unwrap_or([0; 4])))
                .unwrap_or(0)
                .wrapping_add(1);
            meta.insert(b"audit_seq".as_slice(), seq.to_be_bytes().as_slice())?;
            let mut t = w.open_table(AUDIT)?;
            t.insert(log_key(ev.ts, seq).as_slice(), enc(ev)?.as_slice())?;
            if t.len()? > AUDIT_MAX_ROWS {
                let old: Vec<Vec<u8>> = t
                    .iter()?
                    .take(AUDIT_TRIM)
                    .filter_map(|e| e.ok().map(|(k, _)| k.value().to_vec()))
                    .collect();
                for k in old {
                    t.remove(k.as_slice())?;
                }
            }
        }
        w.commit()?;
        Ok(())
    }

    /// 最近的审计事件，新的在前。
    pub fn audit_recent(&self, limit: usize) -> Result<Vec<AuditEvent>> {
        let r = self.db.begin_read()?;
        let t = r.open_table(AUDIT)?;
        let mut out = Vec::new();
        for e in t.iter()?.rev().take(limit) {
            out.push(dec(e?.1.value())?);
        }
        Ok(out)
    }

    /// 删除早于 `before` 的审计事件，返回删除条数。审计里含 IP，需要按期清理。
    pub fn audit_prune(&self, before: u64) -> Result<usize> {
        let w = self.db.begin_write()?;
        let n;
        {
            let mut t = w.open_table(AUDIT)?;
            let old: Vec<Vec<u8>> = t
                .iter()?
                .filter_map(|e| e.ok())
                .take_while(|(k, _)| {
                    u64::from_be_bytes(k.value()[..8].try_into().unwrap_or([0; 8])) < before
                })
                .map(|(k, _)| k.value().to_vec())
                .collect();
            n = old.len();
            for k in old {
                t.remove(k.as_slice())?;
            }
        }
        w.commit()?;
        Ok(n)
    }
}

impl Store {
    /// 在线备份：用一个读事务看到一致的快照，逻辑拷贝到新的数据库文件。不阻塞写入，不需要停服务。
    pub fn backup(&self, dest: &Path) -> Result<()> {
        let r = self.db.begin_read()?;
        let out = Database::create(dest).with_context(|| format!("create {}", dest.display()))?;
        let w = out.begin_write()?;
        for def in [USERS, INDEX, DEVICES, OTP, SENDLOG, META, AUDIT, KV] {
            let src = r.open_table(def)?;
            let mut dst = w.open_table(def)?;
            for e in src.iter()? {
                let (k, v) = e?;
                dst.insert(k.value(), v.value())?;
            }
        }
        w.commit()?;
        Ok(())
    }
}
