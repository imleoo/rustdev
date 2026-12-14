//! 界面的配置：存成 TOML，和宿主机身份密钥放在同一个目录里。

use anyhow::{bail, Context, Result};
use rd_core::account::clean_device_name;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// 构建时写入的默认服务器地址与钉扎公钥（`RD_SERVER` / `RD_PIN`），与手机 App 同一套做法；没有就留空，由用户填。
const DEFAULT_SERVER: &str = match option_env!("RD_SERVER") {
    Some(s) => s,
    None => "",
};
const DEFAULT_PIN: &str = match option_env!("RD_PIN") {
    Some(s) => s,
    None => "",
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub server: String,
    /// server 的公钥（64 位 hex），为空则不钉扎
    pub pin: String,
    /// 加入账号后显示在手机上的名称
    pub device_name: String,
    /// 把用户家目录作为项目根目录
    pub use_home_root: bool,
    /// 额外的项目根目录
    pub roots: Vec<String>,
    /// 打开界面时自动启动宿主机
    pub auto_start: bool,
    /// 自动保存：开启后界面定期把所有脏文件写回磁盘
    pub auto_save: bool,
    /// Windows 登录时自动运行本程序（写 HKCU 的 Run 键）
    pub auto_launch: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            server: DEFAULT_SERVER.into(),
            pin: DEFAULT_PIN.into(),
            device_name: default_device_name(),
            use_home_root: true,
            roots: vec![],
            auto_start: true,
            auto_save: false,
            auto_launch: false,
        }
    }
}

fn default_device_name() -> String {
    std::process::Command::new("hostname")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().trim_end_matches(".local").to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "host".into())
}

pub fn home() -> Option<PathBuf> {
    rd_host::home_dir()
}

/// 配置目录。`RD_HOST_DIR` 可以覆盖（调试或同一台机器上跑多个宿主机时用）。
pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("RD_HOST_DIR") {
        return PathBuf::from(d);
    }
    let home = home().unwrap_or_else(|| PathBuf::from("."));
    if cfg!(windows) {
        // %APPDATA%\RustDev，默认只有本用户（和管理员）能读
        std::env::var_os("APPDATA").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join("AppData").join("Roaming")).join("RustDev")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support/RustDev")
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(".config")).join("rustdev")
    }
}

pub fn settings_path(dir: &Path) -> PathBuf {
    dir.join("host.toml")
}
pub fn key_path(dir: &Path) -> PathBuf {
    dir.join("host.key")
}

impl Settings {
    /// 读取配置；文件不存在就用默认值。文件坏了返回错误，由界面提示，不会静默覆盖。
    pub fn load(dir: &Path) -> Result<Self> {
        let path = settings_path(dir);
        match std::fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("配置文件格式不对：{}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("读取 {} 失败", path.display())),
        }
    }

    /// 先写临时文件再改名，避免写到一半断电留下半个配置。
    pub fn save(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir).with_context(|| format!("创建 {} 失败", dir.display()))?;
        let path = settings_path(dir);
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, toml::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// 检查并整理用户填的值。
    pub fn validate(&mut self) -> Result<()> {
        self.server = self.server.trim().to_string();
        if !(self.server.starts_with("ws://") || self.server.starts_with("wss://")) {
            bail!("服务器地址要以 ws:// 或 wss:// 开头");
        }
        self.pin = self.pin.trim().to_ascii_lowercase();
        let pin_ok = self.pin.is_empty() || (self.pin.len() == 64 && self.pin.bytes().all(|b| b.is_ascii_hexdigit()));
        if !pin_ok {
            bail!("服务器指纹应是 64 位十六进制，或留空");
        }
        self.device_name = clean_device_name(&self.device_name).context("设备名要 1–64 个字符，不能含控制字符")?;
        self.roots = self.roots.iter().map(|r| r.trim().to_string()).filter(|r| !r.is_empty()).collect();
        self.roots.dedup();
        Ok(())
    }

    pub fn pin_bytes(&self) -> Option<Vec<u8>> {
        if self.pin.is_empty() {
            None
        } else {
            hex::decode(&self.pin).ok()
        }
    }

    /// 实际生效的项目根目录：家目录（若勾选）加上额外目录，只保留存在的目录，去重。
    pub fn effective_roots(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = vec![];
        let mut add = |p: PathBuf| {
            if let Ok(c) = p.canonicalize() {
                if c.is_dir() && !out.contains(&c) {
                    out.push(c);
                }
            }
        };
        if self.use_home_root {
            if let Some(h) = home() {
                add(h);
            }
        }
        for r in &self.roots {
            add(PathBuf::from(r));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("rd-host-ui-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn missing_file_gives_defaults_and_save_load_roundtrips() {
        let d = tmp("rt");
        assert_eq!(Settings::load(&d).unwrap(), Settings::default());
        let s = Settings { server: "ws://127.0.0.1:1/ws".into(), pin: "ab".repeat(32), device_name: "我的 Mac".into(), use_home_root: false, roots: vec!["/tmp".into()], auto_start: false, auto_save: true, auto_launch: true };
        s.save(&d).unwrap();
        assert_eq!(Settings::load(&d).unwrap(), s, "auto_launch 往返");
        assert!(Settings::load(&d).unwrap().auto_save, "auto_save 往返");
        // 旧配置文件没有 auto_launch 字段：回落默认值
        std::fs::write(settings_path(&d), format!("server = \"ws://x\"\npin = \"{}\"\n", "ab".repeat(32))).unwrap();
        assert!(!Settings::load(&d).unwrap().auto_launch, "缺字段回落 default");
        assert!(!settings_path(&d).with_extension("toml.tmp").exists(), "不留临时文件");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_corrupt_file_is_an_error_not_silently_replaced() {
        let d = tmp("bad");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(settings_path(&d), "server = [not toml").unwrap();
        assert!(Settings::load(&d).is_err());
        assert_eq!(std::fs::read_to_string(settings_path(&d)).unwrap(), "server = [not toml");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn unknown_or_missing_fields_fall_back_to_defaults() {
        let d = tmp("partial");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(settings_path(&d), "device_name = \"x\"\nfuture_option = 1\n").unwrap();
        let s = Settings::load(&d).unwrap();
        assert_eq!((s.device_name.as_str(), s.use_home_root, s.auto_start), ("x", true, true));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn validation_rejects_bad_values_and_trims_good_ones() {
        let ok = Settings { server: "  wss://example.com/ws ".into(), pin: format!("  {} ", "AB".repeat(32)), device_name: " Mac ".into(), roots: vec!["  /tmp ".into(), "".into()], ..Settings::default() };
        let mut v = ok.clone();
        v.validate().unwrap();
        assert_eq!((v.server.as_str(), v.device_name.as_str(), v.roots.clone()), ("wss://example.com/ws", "Mac", vec!["/tmp".to_string()]));
        assert_eq!(v.pin, "ab".repeat(32));
        for bad in [
            Settings { server: "http://x".into(), ..ok.clone() },
            Settings { server: "".into(), ..ok.clone() },
            Settings { pin: "1234".into(), ..ok.clone() },
            Settings { pin: "zz".repeat(32), ..ok.clone() },
            Settings { device_name: "  ".into(), ..ok.clone() },
        ] {
            assert!(bad.clone().validate().is_err(), "应拒绝：{bad:?}");
        }
        let mut empty_pin = Settings { pin: "".into(), ..ok };
        empty_pin.validate().unwrap();
        assert_eq!(empty_pin.pin_bytes(), None);
    }

    #[test]
    fn effective_roots_keep_only_existing_directories_without_duplicates() {
        let d = tmp("roots");
        std::fs::create_dir_all(d.join("a")).unwrap();
        std::fs::write(d.join("file"), "x").unwrap();
        let s = Settings { use_home_root: false, roots: vec![d.join("a").display().to_string(), d.join("a").display().to_string(), d.join("file").display().to_string(), d.join("missing").display().to_string()], ..Settings::default() };
        assert_eq!(s.effective_roots(), vec![d.join("a").canonicalize().unwrap()]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
