//! Windows 开机自启：往 `HKCU\...\Run` 写一个指向当前 exe 的值。
//!
//! 用 `reg.exe` 而不是注册表 API：极低频操作（用户拨开关才调用），省掉一段 unsafe FFI 样板；
//! `CREATE_NO_WINDOW` 防 release 版闪黑框，`raw_arg` 精确控制带引号路径的转义。

use anyhow::{Context, Result};
use std::path::Path;

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
pub const VALUE_NAME: &str = "RustDev Host";
/// `reg add` 参数里 `/d` 值的下标：这个参数用 `raw_arg` 原样传递，其余走 std 的常规引号处理。
const DATA_INDEX: usize = 7;

/// Run 键的值：路径必须带引号（Program Files 之类有空格）。
pub fn value_data(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

/// `reg add` 的完整参数序列。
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

/// `reg delete` 的完整参数序列。
pub fn delete_args() -> Vec<String> {
    vec!["delete".into(), RUN_KEY.into(), "/v".into(), VALUE_NAME.into(), "/f".into()]
}

/// `reg query` 的完整参数序列。
pub fn query_args() -> Vec<String> {
    vec!["query".into(), RUN_KEY.into(), "/v".into(), VALUE_NAME.into()]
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
    let out = cmd.creation_flags(CREATE_NO_WINDOW).output().context("运行 reg.exe")?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    Ok((out.status.success(), text))
}

/// 打开或关闭开机自启。关闭时值本来就不存在也算成功。
pub fn set(enabled: bool) -> Result<()> {
    if enabled {
        let exe = std::env::current_exe().context("确定程序路径")?;
        let (ok, text) = run_reg(add_args(&exe), Some(DATA_INDEX))?;
        anyhow::ensure!(ok, "reg add 失败：{text}");
        Ok(())
    } else {
        let _ = run_reg(delete_args(), None);
        Ok(())
    }
}

/// 开机自启是否已开启且指向 `exe` 当前所在的路径（值存在但路径过期时返回 false，让自愈逻辑重写）。
pub fn is_enabled(exe: &Path) -> bool {
    matches!(run_reg(query_args(), None), Ok((true, text)) if text.contains(&value_data(exe)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_data_quotes_paths_with_spaces() {
        assert_eq!(value_data(Path::new(r"C:\u\rd-host-ui.exe")), r#""C:\u\rd-host-ui.exe""#);
        assert_eq!(value_data(Path::new(r"C:\Program Files\RustDev\rd-host-ui.exe")), r#""C:\Program Files\RustDev\rd-host-ui.exe""#);
    }

    #[test]
    fn add_args_layout_matches_the_raw_index() {
        let args = add_args(Path::new(r"C:\u\rd-host-ui.exe"));
        assert_eq!(args.len(), 9);
        assert_eq!(args[DATA_INDEX], r#""C:\u\rd-host-ui.exe""#, "DATA_INDEX 必须指向 /d 的值");
        assert_eq!(args[0], "add");
        assert_eq!(args[8], "/f");
        assert_eq!(delete_args()[0], "delete");
        assert_eq!(query_args()[0], "query");
    }
}
