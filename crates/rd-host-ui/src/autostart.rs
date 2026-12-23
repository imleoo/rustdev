//! 三端开机自启（以 Windows 行为为准，统一 `set(enabled)` 与 `is_enabled(exe)` 接口）：
//! - Windows：写 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`（`reg.exe`，`CREATE_NO_WINDOW` 防闪黑框）
//! - macOS：写 `~/Library/LaunchAgents/com.rustdev.host.plist`
//! - Linux：写 `$XDG_CONFIG_HOME/autostart/rustdev-host.desktop`（默认 `~/.config/autostart/rustdev-host.desktop`）

use anyhow::{Context, Result};
use std::path::Path;

pub const VALUE_NAME: &str = "RustDev Host";

// ───────────── Windows ─────────────

#[cfg(windows)]
mod imp {
    use super::*;

    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    /// `reg add` 参数里 `/d` 值的下标：这个参数用 `raw_arg` 原样传递，其余走 std 的常规引号处理。
    const DATA_INDEX: usize = 7;

    /// Run 键的值：路径必须带引号（Program Files 之类有空格）。
    pub fn value_data(exe: &Path) -> String {
        format!("\"{}\"", exe.display())
    }

    pub fn add_args(exe: &Path) -> Vec<String> {
        vec![
            "add".into(),
            RUN_KEY.into(),
            "/v".into(),
            VALUE_NAME.into(),
            "/t".into(),
            "REG_SZ".into(),
            "/d".into(),
            value_data(exe),
            "/f".into(),
        ]
    }

    pub fn delete_args() -> Vec<String> {
        vec![
            "delete".into(),
            RUN_KEY.into(),
            "/v".into(),
            VALUE_NAME.into(),
            "/f".into(),
        ]
    }

    pub fn query_args() -> Vec<String> {
        vec![
            "query".into(),
            RUN_KEY.into(),
            "/v".into(),
            VALUE_NAME.into(),
        ]
    }

    fn run_reg(args: Vec<String>, raw: Option<usize>) -> Result<(bool, String)> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = std::process::Command::new("reg");
        for (i, a) in args.into_iter().enumerate() {
            if Some(i) == raw {
                cmd.raw_arg(a);
            } else {
                cmd.arg(a);
            }
        }
        let out = cmd
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .context(rd_workbench::lang::t("运行 reg.exe", "run reg.exe"))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Ok((out.status.success(), text))
    }

    pub fn set(enabled: bool) -> Result<()> {
        if enabled {
            let exe = std::env::current_exe()
                .context(rd_workbench::lang::t("确定程序路径", "locate the program"))?;
            let (ok, text) = run_reg(add_args(&exe), Some(DATA_INDEX))?;
            anyhow::ensure!(
                ok,
                "{}",
                rd_workbench::tf!("reg add 失败：{text}", "reg add failed: {text}")
            );
            Ok(())
        } else {
            let _ = run_reg(delete_args(), None);
            Ok(())
        }
    }

    pub fn is_enabled(exe: &Path) -> bool {
        matches!(run_reg(query_args(), None), Ok((true, text)) if text.contains(&value_data(exe)))
    }
}

// ───────────── macOS ─────────────

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::path::PathBuf;

    fn plist_path() -> Result<PathBuf> {
        let home = rd_workbench::settings::home().context(rd_workbench::lang::t(
            "找不到用户家目录",
            "home directory not found",
        ))?;
        Ok(home.join("Library/LaunchAgents/com.rustdev.host.plist"))
    }

    pub fn set(enabled: bool) -> Result<()> {
        let path = plist_path()?;
        if enabled {
            let exe = std::env::current_exe()
                .context(rd_workbench::lang::t("确定程序路径", "locate the program"))?;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).with_context(|| {
                    rd_workbench::tf!("创建 {} 失败", "failed to create {}", parent.display())
                })?;
            }
            let tmp = path.with_extension("plist.tmp");
            std::fs::write(&tmp, macos_plist_contents(&exe)).with_context(|| {
                rd_workbench::tf!("写入 {} 失败", "failed to write {}", tmp.display())
            })?;
            std::fs::rename(&tmp, &path).with_context(|| {
                rd_workbench::tf!("替换 {} 失败", "failed to replace {}", path.display())
            })?;
            Ok(())
        } else {
            match std::fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e).with_context(|| {
                    rd_workbench::tf!("删除 {} 失败", "failed to delete {}", path.display())
                }),
            }
        }
    }

    pub fn is_enabled(exe: &Path) -> bool {
        let Ok(path) = plist_path() else { return false };
        let Ok(text) = std::fs::read_to_string(path) else {
            return false;
        };
        let needle = format!(
            "<string>{}</string>",
            xml_escape(&exe.display().to_string())
        );
        text.contains(&needle)
    }
}

// ───────────── Linux ─────────────

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use super::*;
    use std::path::PathBuf;

    fn desktop_path() -> Result<PathBuf> {
        let home = rd_workbench::settings::home().context(rd_workbench::lang::t(
            "找不到用户家目录",
            "home directory not found",
        ))?;
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        Ok(base.join("autostart/rustdev-host.desktop"))
    }

    pub fn set(enabled: bool) -> Result<()> {
        let path = desktop_path()?;
        if enabled {
            let exe = std::env::current_exe()
                .context(rd_workbench::lang::t("确定程序路径", "locate the program"))?;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).with_context(|| {
                    rd_workbench::tf!("创建 {} 失败", "failed to create {}", parent.display())
                })?;
            }
            let tmp = path.with_extension("desktop.tmp");
            std::fs::write(&tmp, linux_desktop_contents(&exe)).with_context(|| {
                rd_workbench::tf!("写入 {} 失败", "failed to write {}", tmp.display())
            })?;
            std::fs::rename(&tmp, &path).with_context(|| {
                rd_workbench::tf!("替换 {} 失败", "failed to replace {}", path.display())
            })?;
            Ok(())
        } else {
            match std::fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e).with_context(|| {
                    rd_workbench::tf!("删除 {} 失败", "failed to delete {}", path.display())
                }),
            }
        }
    }

    pub fn is_enabled(exe: &Path) -> bool {
        let Ok(path) = desktop_path() else {
            return false;
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return false;
        };
        let needle = format!(
            "Exec=\"{}\"",
            desktop_exec_escape(&exe.display().to_string())
        );
        text.lines().any(|l| l.trim() == needle)
    }
}

/// 打开或关闭开机自启。关闭时条目本来就不存在也算成功。
pub fn set(enabled: bool) -> Result<()> {
    imp::set(enabled)
}

/// 开机自启是否已开启且指向 `exe` 当前所在的路径（路径过期时返回 false，让自愈逻辑重写）。
pub fn is_enabled(exe: &Path) -> bool {
    imp::is_enabled(exe)
}

#[allow(dead_code)]
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[allow(dead_code)]
fn macos_plist_contents(exe: &Path) -> String {
    let escaped = xml_escape(&exe.display().to_string());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.rustdev.host</string>
    <key>ProgramArguments</key>
    <array>
        <string>{escaped}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#
    )
}

#[allow(dead_code)]
fn desktop_exec_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('`', "\\`")
        .replace('$', "\\$")
}

#[allow(dead_code)]
fn linux_desktop_contents(exe: &Path) -> String {
    let escaped = desktop_exec_escape(&exe.display().to_string());
    format!(
        "[Desktop Entry]\nType=Application\nName={VALUE_NAME}\nExec=\"{escaped}\"\nX-GNOME-Autostart-enabled=true\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_plist_escapes_xml_special_chars() {
        let plist = macos_plist_contents(Path::new("/Applications/A & B/rd-host-ui"));
        assert!(plist.contains("<string>com.rustdev.host</string>"));
        assert!(plist.contains("<string>/Applications/A &amp; B/rd-host-ui</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>"));
        assert!(plist.contains("<true/>"));
    }

    #[test]
    fn linux_desktop_entry_quotes_and_escapes_exec() {
        let entry = linux_desktop_contents(Path::new("/opt/My Apps/rd-host-ui"));
        assert!(entry.contains("[Desktop Entry]"));
        assert!(entry.contains("Name=RustDev Host"));
        assert!(entry.contains("Exec=\"/opt/My Apps/rd-host-ui\""));
        assert!(entry.contains("X-GNOME-Autostart-enabled=true"));
    }
}
