//! 在系统的文件管理器里定位一个本机文件或目录（Finder / 文件资源管理器 / Linux 文件管理器）。

use std::{path::Path, process::Command};

pub fn label(cjk: bool) -> &'static str {
    if cjk {
        "打开所在的文件夹"
    } else {
        "Open Containing Folder"
    }
}

/// 打开文件管理器并选中 `path`。只负责启动，不等它结束。
pub fn reveal(path: &Path) -> std::io::Result<()> {
    // 已经删掉的条目（比如 Git 里的删除）：各家文件管理器的反应不一，有的会默默打开别处
    path.symlink_metadata()?;
    launch(path)
}

#[cfg(target_os = "macos")]
fn launch(path: &Path) -> std::io::Result<()> {
    wait_in_background(Command::new("open").arg("-R").arg(path).spawn()?);
    Ok(())
}

#[cfg(windows)]
fn launch(path: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    wait_in_background(
        Command::new("explorer.exe")
            .raw_arg(explorer_argument(path))
            .spawn()?,
    );
    Ok(())
}

/// explorer 自己解析命令行：引号只能包住路径，整个参数被引起来会打开别的目录。Windows 路径里不会有引号。
#[cfg(any(windows, test))]
fn explorer_argument(path: &Path) -> std::ffi::OsString {
    let mut arg = std::ffi::OsString::from("/select,\"");
    arg.push(path);
    arg.push("\"");
    arg
}

/// 先请文件管理器选中它（freedesktop 的 FileManager1 接口）；没有实现这个接口的桌面，退回打开父目录。
#[cfg(all(unix, not(target_os = "macos")))]
fn launch(path: &Path) -> std::io::Result<()> {
    let folder = path.parent().unwrap_or(path).to_path_buf();
    let uri = format!(
        "array:string:file://{}",
        crate::preview::percent_encode_path(&path.to_string_lossy())
    );
    let show = Command::new("dbus-send")
        .args([
            "--session",
            "--print-reply",
            "--dest=org.freedesktop.FileManager1",
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1.ShowItems",
            &uri,
            "string:",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut show) = show else {
        wait_in_background(Command::new("xdg-open").arg(folder).spawn()?);
        return Ok(());
    };
    std::thread::spawn(move || {
        if !show.wait().is_ok_and(|s| s.success()) {
            let _ = Command::new("xdg-open").arg(folder).status();
        }
    });
    Ok(())
}

/// 回收子进程，免得留下僵尸；退出码不看（explorer 成功时也返回 1）。
fn wait_in_background(mut child: std::process::Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_entry_is_reported_instead_of_opening_somewhere_else() {
        assert!(reveal(Path::new("/definitely/not/here")).is_err());
    }

    #[test]
    fn explorer_gets_quotes_around_the_path_only() {
        assert_eq!(
            explorer_argument(Path::new(r"C:\My Docs\a,b.txt")),
            r#"/select,"C:\My Docs\a,b.txt""#
        );
    }
}
