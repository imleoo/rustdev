//! 设备准入与配对。
//!
//! - [`Policy`]：哪些设备公钥可以使用本宿主机。默认拒绝一切；已配对设备落盘到文件。
//! - [`Pairing`]：一次性配对令牌。令牌 128 位随机、限时、单次有效，连续失败几次即作废。

use anyhow::{Context, Result};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub key: Vec<u8>,
    pub name: String,
    /// 配对时间，Unix 秒。
    pub added: u64,
}

/// 设备准入策略。默认拒绝一切，只有显式列出（或开发用的 `allow_any`）才放行。
#[derive(Default)]
pub struct Policy {
    allow_any: bool,
    /// 命令行 `--allow` 给出的静态公钥，不落盘。
    static_keys: Vec<Vec<u8>>,
    file: Option<PathBuf>,
    devices: Mutex<Vec<Device>>,
    /// 上次读取设备文件时的 (修改时间, 长度)。文件被外部改动（如撤销设备）后据此重新读取。
    loaded: Mutex<Option<(SystemTime, u64)>>,
}

fn sanitize(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let s = s.trim();
    if s.is_empty() {
        "unnamed".into()
    } else {
        s.chars().take(64).collect()
    }
}

impl Policy {
    pub fn new() -> Self {
        Self::default()
    }

    /// 仅开发用：放行一切设备。
    pub fn allow_any(mut self) -> Self {
        self.allow_any = true;
        self
    }

    pub fn with_static_keys(mut self, keys: impl IntoIterator<Item = Vec<u8>>) -> Self {
        self.static_keys.extend(keys);
        self
    }

    /// 关联设备文件：存在则读取，之后每次新增都会写回，并且文件被外部改动后会自动重新读取。
    pub fn with_file(mut self, path: &Path) -> Result<Self> {
        self.file = Some(path.to_path_buf());
        self.reload(true)?;
        Ok(self)
    }

    /// 读取设备文件。`force` 为假时，只有文件的 (修改时间, 长度) 变了才重读。
    /// 文件不存在视为空清单：删除文件就是撤销全部设备。
    fn reload(&self, force: bool) -> Result<()> {
        let Some(path) = &self.file else { return Ok(()) };
        let stamp = match std::fs::metadata(path) {
            Ok(m) => m.modified().ok().map(|t| (t, m.len())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).with_context(|| format!("stat {}", path.display())),
        };
        let mut loaded = self.loaded.lock().unwrap();
        if !force && *loaded == stamp {
            return Ok(());
        }
        let devices = match stamp {
            None => Vec::new(),
            Some(_) => parse_devices(&std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?, path),
        };
        *self.devices.lock().unwrap() = devices;
        *loaded = stamp;
        Ok(())
    }

    pub fn permits(&self, key: &[u8]) -> bool {
        if let Err(e) = self.reload(false) {
            tracing::warn!("cannot refresh device list, keeping the previous one: {e:#}");
        }
        self.allow_any || self.static_keys.iter().any(|k| k == key) || self.devices.lock().unwrap().iter().any(|d| d.key == key)
    }

    /// 加入白名单并落盘。已存在则只更新名称。
    pub fn add(&self, key: Vec<u8>, name: &str) -> Result<()> {
        let name = sanitize(name);
        let snapshot = {
            let mut d = self.devices.lock().unwrap();
            match d.iter_mut().find(|x| x.key == key) {
                Some(x) => x.name = name,
                None => d.push(Device { key, name, added: SystemTime::now().duration_since(UNIX_EPOCH).map(|t| t.as_secs()).unwrap_or(0) }),
            }
            d.clone()
        };
        self.persist(&snapshot)
    }

    fn persist(&self, devices: &[Device]) -> Result<()> {
        let Some(path) = &self.file else { return Ok(()) };
        let text: String = devices.iter().map(|d| format!("{}\t{}\t{}\n", hex::encode(&d.key), d.added, d.name)).collect();
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        // 先写临时文件再改名，避免写到一半崩溃留下残缺文件
        let tmp = path.with_extension("tmp");
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, path).with_context(|| format!("replace {}", path.display()))?;
        // 记下刚写出的版本，避免下一次 permits 把自己的写入当成外部改动而重读
        if let Ok(m) = std::fs::metadata(path) {
            *self.loaded.lock().unwrap() = m.modified().ok().map(|t| (t, m.len()));
        }
        Ok(())
    }

    /// 按公钥前缀（至少 8 个十六进制字符）撤销设备。前缀必须唯一匹配一台设备。
    pub fn remove(&self, prefix_hex: &str) -> Result<Device> {
        let prefix = prefix_hex.trim().to_ascii_lowercase();
        if prefix.len() < 8 || !prefix.chars().all(|c| c.is_ascii_hexdigit()) {
            anyhow::bail!("need at least 8 hex characters of the device key");
        }
        self.reload(false)?;
        let (removed, snapshot) = {
            let mut d = self.devices.lock().unwrap();
            let hits: Vec<usize> = d.iter().enumerate().filter(|(_, x)| hex::encode(&x.key).starts_with(&prefix)).map(|(i, _)| i).collect();
            match hits.as_slice() {
                [] => anyhow::bail!("no paired device matches {prefix}"),
                [i] => (d.remove(*i), d.clone()),
                _ => anyhow::bail!("{prefix} matches {} devices, give more characters", hits.len()),
            }
        };
        self.persist(&snapshot)?;
        Ok(removed)
    }

    /// 需要向 server 声明的全部设备公钥（落盘的加静态的）。
    pub fn announce_keys(&self) -> Vec<Vec<u8>> {
        let mut v: Vec<Vec<u8>> = self.devices.lock().unwrap().iter().map(|d| d.key.clone()).collect();
        v.extend(self.static_keys.iter().cloned());
        v
    }

    pub fn devices(&self) -> Vec<Device> {
        self.devices.lock().unwrap().clone()
    }
}

fn parse_devices(text: &str, path: &Path) -> Vec<Device> {
    let mut devices = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let mut parts = line.splitn(3, '\t');
        let key = hex::decode(parts.next().unwrap_or("")).ok().filter(|k| k.len() == 32);
        let (Some(key), Some(ts)) = (key, parts.next().and_then(|t| t.parse::<u64>().ok())) else {
            tracing::warn!("ignoring malformed line in {}", path.display());
            continue;
        };
        devices.push(Device { key, added: ts, name: parts.next().unwrap_or("unnamed").to_string() });
    }
    devices
}

/// 连续失败这么多次，当前令牌就作废，host 需要重新打开配对窗口。
const MAX_FAILURES: u8 = 5;

struct Offer {
    token: [u8; 16],
    expires: Instant,
    failures: u8,
}

#[derive(Default)]
pub struct Pairing {
    state: Mutex<Option<Offer>>,
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl Pairing {
    pub fn new() -> Self {
        Self::default()
    }

    /// 打开配对窗口并返回新令牌，旧令牌随即作废。
    pub fn open(&self, ttl: Duration) -> Result<Vec<u8>> {
        let mut token = [0u8; 16];
        getrandom::fill(&mut token).map_err(|e| anyhow::anyhow!("random: {e}"))?;
        *self.state.lock().unwrap() = Some(Offer { token, expires: Instant::now() + ttl, failures: 0 });
        Ok(token.to_vec())
    }

    /// 窗口剩余时间；已关闭或已过期返回 None。
    pub fn remaining(&self) -> Option<Duration> {
        let s = self.state.lock().unwrap();
        s.as_ref().and_then(|o| o.expires.checked_duration_since(Instant::now())).filter(|d| !d.is_zero())
    }

    /// 校验并消耗令牌。成功即关闭窗口（单次有效）；失败累计，达到上限整个窗口作废。
    pub fn consume(&self, token: &[u8]) -> bool {
        let mut s = self.state.lock().unwrap();
        let Some(o) = s.as_mut() else { return false };
        if o.expires <= Instant::now() {
            *s = None;
            return false;
        }
        if ct_eq(&o.token, token) {
            *s = None;
            return true;
        }
        o.failures += 1;
        if o.failures >= MAX_FAILURES {
            *s = None;
        }
        false
    }

    pub fn close(&self) {
        *self.state.lock().unwrap() = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("rd-policy-{}-{name}", std::process::id()))
    }

    #[test]
    fn default_policy_rejects_everyone() {
        let p = Policy::new();
        assert!(!p.permits(&[1u8; 32]));
        assert!(Policy::new().allow_any().permits(&[1u8; 32]));
        assert!(Policy::new().with_static_keys([vec![2u8; 32]]).permits(&[2u8; 32]));
    }

    #[test]
    fn paired_devices_persist_across_restarts() {
        let f = tmp("devices");
        let _ = std::fs::remove_file(&f);
        let p = Policy::new().with_file(&f).unwrap();
        p.add(vec![7u8; 32], "我的平板\twith tab").unwrap();
        p.add(vec![8u8; 32], "").unwrap();
        p.add(vec![7u8; 32], "renamed").unwrap(); // 重复添加只改名

        let again = Policy::new().with_file(&f).unwrap();
        assert!(again.permits(&[7u8; 32]) && again.permits(&[8u8; 32]) && !again.permits(&[9u8; 32]));
        let d = again.devices();
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].name, "renamed");
        assert_eq!(d[1].name, "unnamed");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_file(f).unwrap();
    }

    #[test]
    fn malformed_device_file_lines_are_skipped() {
        let f = tmp("bad");
        std::fs::write(&f, format!("garbage\n\n{}\t12\tok\nzz\t1\tx\n", hex::encode([5u8; 32]))).unwrap();
        let p = Policy::new().with_file(&f).unwrap();
        assert_eq!(p.devices().len(), 1);
        assert!(p.permits(&[5u8; 32]));
        std::fs::remove_file(f).unwrap();
    }

    #[test]
    fn token_is_single_use_and_wrong_guesses_close_the_window() {
        let p = Pairing::new();
        assert!(!p.consume(&[0u8; 16]), "未打开窗口时一律失败");
        let t = p.open(Duration::from_secs(60)).unwrap();
        assert!(p.remaining().is_some());
        assert!(!p.consume(&[0u8; 16]));
        assert!(p.consume(&t), "正确令牌成功");
        assert!(!p.consume(&t), "令牌只能用一次");
        assert!(p.remaining().is_none(), "成功后窗口关闭");

        let t = p.open(Duration::from_secs(60)).unwrap();
        for _ in 0..MAX_FAILURES {
            assert!(!p.consume(&[1u8; 16]));
        }
        assert!(!p.consume(&t), "连续猜错后窗口作废，连正确令牌也不再有效");
    }

    #[test]
    fn token_expires_and_reopening_invalidates_the_old_one() {
        let p = Pairing::new();
        let t = p.open(Duration::from_millis(50)).unwrap();
        std::thread::sleep(Duration::from_millis(120));
        assert!(p.remaining().is_none());
        assert!(!p.consume(&t));

        let old = p.open(Duration::from_secs(60)).unwrap();
        let new = p.open(Duration::from_secs(60)).unwrap();
        assert_ne!(old, new);
        assert!(!p.consume(&old));
        assert!(p.consume(&new));
    }

    #[test]
    fn external_edits_take_effect_without_restart_and_deleting_the_file_revokes_everyone() {
        let f = tmp("reload");
        let _ = std::fs::remove_file(&f);
        let p = Policy::new().with_file(&f).unwrap();
        p.add(vec![1u8; 32], "a").unwrap();
        p.add(vec![2u8; 32], "b").unwrap();
        assert!(p.permits(&[1u8; 32]) && p.permits(&[2u8; 32]));

        // 外部撤销 a（模拟管理员编辑文件）
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&f, format!("{}\t5\tb\n", hex::encode([2u8; 32]))).unwrap();
        assert!(!p.permits(&[1u8; 32]), "被外部撤销的设备必须立即失效");
        assert!(p.permits(&[2u8; 32]));

        // 外部新增 c
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&f, format!("{}\t5\tb\n{}\t6\tc\n", hex::encode([2u8; 32]), hex::encode([3u8; 32]))).unwrap();
        assert!(p.permits(&[3u8; 32]));

        // 删除文件 = 撤销全部
        std::fs::remove_file(&f).unwrap();
        assert!(!p.permits(&[2u8; 32]) && !p.permits(&[3u8; 32]));
    }

    #[test]
    fn own_writes_do_not_trigger_a_pointless_reload_and_unreadable_files_keep_the_old_list() {
        let f = tmp("own");
        let _ = std::fs::remove_file(&f);
        let p = Policy::new().with_file(&f).unwrap();
        p.add(vec![9u8; 32], "x").unwrap();
        assert!(p.permits(&[9u8; 32]));
        // 把文件换成无法读取的目录：保持旧清单，不放行新设备也不清空
        std::fs::remove_file(&f).unwrap();
        std::fs::create_dir(&f).unwrap();
        assert!(!p.permits(&[8u8; 32]));
        std::fs::remove_dir(&f).unwrap();
    }

    #[test]
    fn remove_by_prefix_requires_a_unique_match() {
        let f = tmp("remove");
        let _ = std::fs::remove_file(&f);
        let p = Policy::new().with_file(&f).unwrap();
        let mut k1 = vec![0xab; 32];
        let mut k2 = vec![0xab; 32];
        k1[4] = 1;
        k2[4] = 2;
        p.add(k1.clone(), "one").unwrap();
        p.add(k2.clone(), "two").unwrap();

        assert!(p.remove("abab").is_err(), "太短");
        assert!(p.remove("zzzzzzzz").is_err(), "非十六进制");
        assert!(p.remove("ffffffff").is_err(), "没有匹配");
        assert!(p.remove("abababab").unwrap_err().to_string().contains("matches 2"), "前缀有歧义必须拒绝");
        let gone = p.remove(&hex::encode(&k1)[..12]).unwrap();
        assert_eq!(gone.name, "one");
        assert!(!p.permits(&k1) && p.permits(&k2));
        assert_eq!(Policy::new().with_file(&f).unwrap().devices().len(), 1, "撤销已落盘");
        std::fs::remove_file(f).unwrap();
    }
}
