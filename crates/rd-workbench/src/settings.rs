//! 界面的配置：存成 TOML，和宿主机身份密钥放在同一个目录里。

use crate::lang::Language;
use anyhow::{bail, Context, Result};
use rd_core::account::clean_device_name;
use rd_host::projects::SavedProject;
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

/// 桌面端界面主题偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub server: String,
    /// server 的公钥（64 位 hex），为空则不钉扎
    pub pin: String,
    /// 加入账号后显示在手机上的名称
    pub device_name: String,
    /// 已打开的项目目录（显式打开，桌面/TUI 侧栏显示这些）
    #[serde(default)]
    pub projects: Vec<SavedProject>,
    /// 手机端自动发现：把用户家目录作为可发现根目录（扫描其中的 git 仓库）
    pub use_home_scan: bool,
    /// 手机端自动发现的额外根目录
    #[serde(default)]
    pub scan_roots: Vec<String>,
    /// 旧版配置里的项目根目录，仅在首次加载时用于一次性迁移导入，不写回文件
    #[serde(skip)]
    pub legacy_roots: Vec<String>,
    /// 打开界面时自动启动宿主机
    pub auto_start: bool,
    /// 自动保存：开启后界面定期把所有脏文件写回磁盘
    pub auto_save: bool,
    /// Windows 登录时自动运行本程序（写 HKCU 的 Run 键）
    pub auto_launch: bool,
    /// 桌面端外观主题（跟随系统 / 浅色 / 深色）
    pub theme: ThemeMode,
    /// 界面语言
    pub language: Language,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            server: DEFAULT_SERVER.into(),
            pin: DEFAULT_PIN.into(),
            device_name: default_device_name(),
            projects: vec![],
            use_home_scan: true,
            scan_roots: vec![],
            legacy_roots: vec![],
            auto_start: true,
            auto_save: false,
            auto_launch: false,
            theme: ThemeMode::System,
            language: Language::Zh,
        }
    }
}

fn default_device_name() -> String {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new("hostname");
    // GUI 子系统没有控制台，起控制台程序会新建可见黑窗口
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    cmd.output()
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
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join("AppData").join("Roaming"))
            .join("RustDev")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support/RustDev")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"))
            .join("rustdev")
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
    /// 旧版配置里的 use_home_root / roots 不自动生效，而是放进 legacy_roots 交给界面确认导入。
    pub fn load(dir: &Path) -> Result<Self> {
        let path = settings_path(dir);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let mut s: Self = toml::from_str(&text).with_context(|| {
                    crate::tf!(
                        "配置文件格式不对：{}",
                        "Invalid config file: {}",
                        path.display()
                    )
                })?;
                let legacy = toml::from_str::<toml::Value>(&text).ok();
                if s.projects.is_empty() {
                    if let Some(t) = legacy.as_ref().and_then(|v| v.as_table()) {
                        if t.contains_key("use_home_root") || t.contains_key("roots") {
                            let use_home = t
                                .get("use_home_root")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            let mut roots: Vec<String> = Vec::new();
                            let mut scan_roots: Vec<String> = Vec::new();
                            if let Some(arr) = t.get("roots").and_then(|v| v.as_array()) {
                                for r in arr {
                                    if let Some(v) = r.as_str() {
                                        let v = v.trim();
                                        if !v.is_empty() && !scan_roots.iter().any(|x| x == v) {
                                            scan_roots.push(v.to_string());
                                        }
                                    }
                                }
                            }
                            if use_home {
                                if let Some(h) = home() {
                                    roots.push(h.display().to_string());
                                }
                            }
                            for r in &scan_roots {
                                if !roots.iter().any(|x| x == r) {
                                    roots.push(r.clone());
                                }
                            }
                            s.legacy_roots = roots;
                            // 旧版的根目录同时就是手机端可自动发现项目的目录，迁移后保留
                            s.use_home_scan = use_home;
                            s.scan_roots = scan_roots;
                        }
                    }
                }
                Ok(s)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e)
                .with_context(|| crate::tf!("读取 {} 失败", "failed to read {}", path.display())),
        }
    }

    /// 先写临时文件再改名，避免写到一半断电留下半个配置。
    pub fn save(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir)
            .with_context(|| crate::tf!("创建 {} 失败", "failed to create {}", dir.display()))?;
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
            bail!(
                "{}",
                crate::lang::t(
                    "服务器地址要以 ws:// 或 wss:// 开头",
                    "The server URL must start with ws:// or wss://"
                )
            );
        }
        self.pin = self.pin.trim().to_ascii_lowercase();
        let pin_ok = self.pin.is_empty()
            || (self.pin.len() == 64 && self.pin.bytes().all(|b| b.is_ascii_hexdigit()));
        if !pin_ok {
            bail!(
                "{}",
                crate::lang::t(
                    "服务器指纹应是 64 位十六进制，或留空",
                    "The server fingerprint must be 64 hex characters, or empty"
                )
            );
        }
        self.device_name = clean_device_name(&self.device_name).context(crate::lang::t(
            "设备名要 1–64 个字符，不能含控制字符",
            "The device name must be 1–64 characters without control characters",
        ))?;
        self.projects
            .retain(|p| !p.id.trim().is_empty() && !p.path.trim().is_empty());
        self.scan_roots = self
            .scan_roots
            .iter()
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty())
            .collect();
        self.scan_roots.dedup();
        Ok(())
    }

    /// 手机端实际生效的自动发现根目录：家目录（若启用）加上额外目录，只保留存在的目录，去重。
    pub fn effective_scan_roots(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = vec![];
        let mut add = |p: PathBuf| {
            if let Ok(c) = p.canonicalize() {
                if c.is_dir() && !out.contains(&c) {
                    out.push(c);
                }
            }
        };
        if self.use_home_scan {
            if let Some(h) = home() {
                add(h);
            }
        }
        for r in &self.scan_roots {
            add(PathBuf::from(r));
        }
        out
    }

    pub fn pin_bytes(&self) -> Option<Vec<u8>> {
        if self.pin.is_empty() {
            None
        } else {
            hex::decode(&self.pin).ok()
        }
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
        let s = Settings {
            server: "ws://127.0.0.1:1/ws".into(),
            pin: "ab".repeat(32),
            device_name: "我的 Mac".into(),
            projects: vec![SavedProject {
                id: "abc".into(),
                path: "/tmp/app".into(),
            }],
            auto_start: false,
            auto_save: true,
            auto_launch: true,
            theme: ThemeMode::Light,
            ..Settings::default()
        };
        s.save(&d).unwrap();
        assert_eq!(
            Settings::load(&d).unwrap(),
            s,
            "auto_launch、theme 与项目列表往返"
        );
        assert!(Settings::load(&d).unwrap().auto_save, "auto_save 往返");
        // 旧配置文件没有 auto_launch / theme 字段：回落默认值
        std::fs::write(
            settings_path(&d),
            format!("server = \"ws://x\"\npin = \"{}\"\n", "ab".repeat(32)),
        )
        .unwrap();
        let legacy = Settings::load(&d).unwrap();
        assert!(!legacy.auto_launch, "缺字段回落 default");
        assert_eq!(legacy.theme, ThemeMode::System, "缺 theme 回落 System");
        assert_eq!(legacy.language, Language::Zh, "缺 language 回落中文");
        let en = Settings {
            language: Language::En,
            ..Settings::default()
        };
        let text = toml::to_string(&en).unwrap();
        assert!(text.contains("language = \"en\""), "{text}");
        assert_eq!(
            toml::from_str::<Settings>(&text).unwrap().language,
            Language::En
        );
        assert!(
            !settings_path(&d).with_extension("toml.tmp").exists(),
            "不留临时文件"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_corrupt_file_is_an_error_not_silently_replaced() {
        let d = tmp("bad");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(settings_path(&d), "server = [not toml").unwrap();
        assert!(Settings::load(&d).is_err());
        assert_eq!(
            std::fs::read_to_string(settings_path(&d)).unwrap(),
            "server = [not toml"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn unknown_or_missing_fields_fall_back_to_defaults() {
        let d = tmp("partial");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            settings_path(&d),
            "device_name = \"x\"\nfuture_option = 1\n",
        )
        .unwrap();
        let s = Settings::load(&d).unwrap();
        assert_eq!((s.device_name.as_str(), s.auto_start), ("x", true));
        assert!(s.projects.is_empty() && s.legacy_roots.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn validation_rejects_bad_values_and_trims_good_ones() {
        let ok = Settings {
            server: "  wss://example.com/ws ".into(),
            pin: format!("  {} ", "AB".repeat(32)),
            device_name: " Mac ".into(),
            projects: vec![
                SavedProject {
                    id: " ".into(),
                    path: "/x".into(),
                },
                SavedProject {
                    id: "ok".into(),
                    path: "/x".into(),
                },
            ],
            ..Settings::default()
        };
        let mut v = ok.clone();
        v.validate().unwrap();
        assert_eq!(
            (v.server.as_str(), v.device_name.as_str()),
            ("wss://example.com/ws", "Mac")
        );
        assert_eq!(
            v.projects,
            vec![SavedProject {
                id: "ok".into(),
                path: "/x".into()
            }]
        );
        assert_eq!(v.pin, "ab".repeat(32));
        for bad in [
            Settings {
                server: "http://x".into(),
                ..ok.clone()
            },
            Settings {
                server: "".into(),
                ..ok.clone()
            },
            Settings {
                pin: "1234".into(),
                ..ok.clone()
            },
            Settings {
                pin: "zz".repeat(32),
                ..ok.clone()
            },
            Settings {
                device_name: "  ".into(),
                ..ok.clone()
            },
        ] {
            assert!(bad.clone().validate().is_err(), "应拒绝：{bad:?}");
        }
        let mut empty_pin = Settings {
            pin: "".into(),
            ..ok
        };
        empty_pin.validate().unwrap();
        assert_eq!(empty_pin.pin_bytes(), None);
    }

    #[test]
    fn legacy_roots_are_offered_for_one_time_import_and_not_saved_back() {
        let d = tmp("legacy");
        let cfg = d.join("host.toml");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(&cfg, "server = \"ws://x\"\npin = \"\"\nuse_home_root = false\nroots = [\"/tmp/a\", \"/tmp/a\", \"/tmp/b\"]\n").unwrap();
        let mut s = Settings::load(&d).unwrap();
        assert!(s.projects.is_empty());
        assert_eq!(
            s.legacy_roots,
            vec!["/tmp/a".to_string(), "/tmp/b".to_string()]
        );
        assert!(!s.use_home_scan, "旧版 use_home_root 映射为手机发现开关");
        assert_eq!(
            s.scan_roots,
            vec!["/tmp/a".to_string(), "/tmp/b".to_string()]
        );
        s.legacy_roots.clear();
        s.save(&d).unwrap();
        let text = std::fs::read_to_string(&cfg).unwrap();
        assert!(
            !text.contains("use_home_root") && !text.lines().any(|l| l.starts_with("roots =")),
            "旧字段不再写回：{text}"
        );
        assert!(Settings::load(&d).unwrap().legacy_roots.is_empty());
        let d2 = tmp("scanroots");
        std::fs::create_dir_all(d2.join("a")).unwrap();
        std::fs::write(d2.join("file"), "x").unwrap();
        let s2 = Settings {
            use_home_scan: false,
            scan_roots: vec![
                d2.join("a").display().to_string(),
                d2.join("a").display().to_string(),
                d2.join("file").display().to_string(),
                d2.join("missing").display().to_string(),
            ],
            ..Settings::default()
        };
        assert_eq!(
            s2.effective_scan_roots(),
            vec![d2.join("a").canonicalize().unwrap()]
        );
        let _ = std::fs::remove_dir_all(&d2);
        let _ = std::fs::remove_dir_all(&d);
    }
}
