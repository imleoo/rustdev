//! 从 Finder / 桌面启动的程序只拿到最简 PATH（如 `/usr/bin:/bin`），找不到装在
//! `~/.local/bin`、`/opt/homebrew/bin`、npm 全局目录里的 `claude`、`codex`。
//! 这里向用户的登录 shell 要一份完整 PATH，补到当前进程；之后宿主机登记工具和会话子进程都会继承。

use std::{
    io::Read,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const MARK: &str = "__RD_PATH__";

/// 把 `shell_path` 里的目录排在前面（用户自己的优先级），再补上 `current` 里没出现过的目录；去重。
pub fn merge_paths(current: &str, shell_path: &str) -> String {
    let mut out: Vec<&str> = vec![];
    for p in shell_path.split(':').chain(current.split(':')) {
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
    out.join(":")
}

/// 从 shell 的输出里取两个标记之间的内容。rc 文件可能打印横幅等杂音，所以不能直接用整个输出。
pub fn parse_marked(output: &str) -> Option<String> {
    let start = output.find(MARK)? + MARK.len();
    let end = start + output[start..].find(MARK)?;
    let v = output[start..end].trim();
    (!v.is_empty()).then(|| v.to_string())
}

fn user_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| s.starts_with('/'))
        .unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                "/bin/zsh".into()
            } else {
                "/bin/sh".into()
            }
        })
}

fn login_shell_path(shell: &str, timeout: Duration) -> Option<String> {
    // -l 读登录配置，-i 读交互配置（zsh 的 PATH 常设在 .zshrc 里）
    let mut child = Command::new(shell)
        .args([
            "-l",
            "-i",
            "-c",
            &format!("printf '{MARK}%s{MARK}' \"$PATH\""),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    // 在另一个线程读，主线程负责超时：rc 文件卡住（等输入、网络）时不能拖住启动
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(30)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    parse_marked(&reader.join().ok()?)
}

/// 补全当前进程的 PATH。取不到就保持原样。必须在启动任何线程之前调用（修改环境变量）。
pub fn extend_from_login_shell() {
    let Some(shell_path) = login_shell_path(&user_shell(), Duration::from_secs(5)) else {
        return;
    };
    let merged = merge_paths(&std::env::var("PATH").unwrap_or_default(), &shell_path);
    std::env::set_var("PATH", merged);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_puts_the_shell_order_first_keeps_extras_and_dedups() {
        assert_eq!(
            merge_paths(
                "/usr/bin:/bin",
                "/Users/a/.local/bin:/opt/homebrew/bin:/usr/bin:/bin"
            ),
            "/Users/a/.local/bin:/opt/homebrew/bin:/usr/bin:/bin"
        );
        assert_eq!(
            merge_paths("/usr/bin:/custom", "/opt/x:/usr/bin"),
            "/opt/x:/usr/bin:/custom"
        );
        assert_eq!(merge_paths("", "/a::/b"), "/a:/b");
        assert_eq!(merge_paths("/a:/b", ""), "/a:/b");
    }

    #[test]
    fn parse_ignores_noise_around_the_markers_and_rejects_missing_ones() {
        assert_eq!(
            parse_marked("Welcome!\nmotd\n__RD_PATH__/a:/b__RD_PATH__trailing").as_deref(),
            Some("/a:/b")
        );
        assert_eq!(parse_marked("no markers here"), None);
        assert_eq!(parse_marked("__RD_PATH__only one"), None);
        assert_eq!(
            parse_marked("__RD_PATH____RD_PATH__"),
            None,
            "空 PATH 不采用"
        );
    }

    #[test]
    fn a_real_login_shell_returns_a_usable_path() {
        // 用系统 sh：不依赖开发者机器上的 rc 文件
        let p = login_shell_path("/bin/sh", Duration::from_secs(10)).expect("应取到 PATH");
        assert!(p.split(':').any(|d| d == "/usr/bin" || d == "/bin"), "{p}");
    }

    #[test]
    fn a_hanging_shell_is_given_up_on_after_the_timeout() {
        // 用一个会睡很久的“shell”：脚本里 sleep，超时后应返回 None 而不是卡住
        let dir = std::env::temp_dir().join(format!("rd-env-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("slow-shell");
        std::fs::write(&fake, "#!/bin/sh\nsleep 30\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let t = Instant::now();
        assert_eq!(
            login_shell_path(fake.to_str().unwrap(), Duration::from_millis(400)),
            None
        );
        assert!(t.elapsed() < Duration::from_secs(5), "应在超时后很快返回");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
