//! 远程选择项目目录：列子目录、新建目录、把目录作为项目打开。
//!
//! 只列目录名，不列文件，也不读文件内容。能连上宿主机的设备本来就能在终端里做同样的事，
//! 所以这里没有新增权限；文件内容的读写仍然只走"项目 ID + 相对路径"的受限通道（见 `files`）。

use crate::projects::{Project, ProjectRegistry};
use anyhow::{anyhow, bail, Context, Result};
use rd_core::proto::{BrowseEntry, BrowseListing};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// 一个目录最多列多少个子目录。
const MAX_ENTRIES: usize = 3000;

fn home() -> PathBuf {
    std::env::home_dir()
        .filter(|h| h.is_dir())
        .unwrap_or_else(|| PathBuf::from(std::path::MAIN_SEPARATOR_STR))
}

fn is_git(dir: &Path) -> bool {
    dir.join(".git").exists() // 普通仓库是目录，worktree 与 submodule 是文件
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// 空串表示主目录，否则必须是已存在目录的绝对路径。
fn resolve(path: &str) -> Result<PathBuf> {
    let raw = if path.trim().is_empty() {
        home()
    } else {
        PathBuf::from(path)
    };
    if !raw.is_absolute() {
        bail!("{}", rd_core::msg!(NeedAbsolutePath, path));
    }
    let dir = raw
        .canonicalize()
        .with_context(|| rd_core::msg!(DirUnavailable, raw.display()))?;
    if !dir.is_dir() {
        bail!("{}", rd_core::msg!(NotADirectory, raw.display()));
    }
    Ok(dir)
}

pub fn browse(path: &str, show_hidden: bool) -> Result<BrowseListing> {
    let dir = resolve(path)?;
    let mut dirs: Vec<BrowseEntry> = vec![];
    let mut truncated = false;
    for entry in std::fs::read_dir(&dir)
        .with_context(|| rd_core::msg!(DirUnreadable, dir.display()))?
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        if dirs.len() >= MAX_ENTRIES {
            truncated = true;
            break;
        }
        dirs.push(BrowseEntry {
            is_git: is_git(&p),
            name,
        });
    }
    dirs.sort_by_key(|d| d.name.to_lowercase());
    Ok(BrowseListing {
        path: s(&dir),
        parent: dir.parent().map(s),
        home: s(&home()),
        is_git: is_git(&dir),
        dirs,
        truncated,
    })
}

/// 目录名必须是单层名字：不含分隔符、不是 `.` `..`、没有控制字符、不超过 255 字节。
fn clean_name(name: &str) -> Result<&str> {
    let n = name.trim();
    if n.is_empty()
        || n == "."
        || n == ".."
        || n.len() > 255
        || n.contains(['/', '\\', '\0'])
        || n.chars().any(char::is_control)
    {
        bail!("{}", rd_core::msg!(BadDirName));
    }
    Ok(n)
}

/// 在 `parent` 下新建一个目录（已存在则失败），返回新目录的路径。
pub fn claim_dir(parent: &str, name: &str) -> Result<PathBuf> {
    let parent = resolve(parent)?;
    let name = clean_name(name)?;
    let target = parent.join(name);
    std::fs::create_dir(&target).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => anyhow!("{}", rd_core::msg!(NameExists, name)),
        _ => anyhow!("{}", rd_core::msg!(CreateDirFailed, name, e)),
    })?;
    Ok(target)
}

/// 在 `parent` 下新建一个目录（已存在则失败），返回 `parent` 的新内容。
pub fn create_dir(parent: &str, name: &str) -> Result<BrowseListing> {
    let target = claim_dir(parent, name)?;
    browse(&s(target.parent().context("no parent")?), true)
}

/// 把目录作为项目打开。`init_git` 且它还不是仓库时先 `git init`（不带任何仓库内配置，失败就不打开）。
pub fn open_project(registry: &ProjectRegistry, path: &str, init_git: bool) -> Result<Project> {
    let dir = resolve(path)?;
    if init_git && !is_git(&dir) {
        let mut cmd = Command::new("git");
        cmd.args(["init", "-q"])
            .current_dir(&dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let out = cmd.output().context(rd_core::msg!(GitNotRunnable))?;
        if !out.status.success() {
            bail!(
                "{}",
                rd_core::msg!(GitInitFailed, String::from_utf8_lossy(&out.stderr).trim())
            );
        }
    }
    registry.open(&dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rd-browse-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap()
    }

    #[test]
    fn lists_only_directories_marks_git_and_hides_dotted_ones_by_default() {
        let d = scratch("list");
        std::fs::create_dir_all(d.join("Beta/.git")).unwrap();
        std::fs::create_dir_all(d.join("alpha")).unwrap();
        std::fs::create_dir_all(d.join(".hidden")).unwrap();
        std::fs::write(d.join("file.txt"), "x").unwrap();
        let l = browse(&s(&d), false).unwrap();
        assert_eq!(
            l.dirs,
            vec![
                BrowseEntry {
                    name: "alpha".into(),
                    is_git: false
                },
                BrowseEntry {
                    name: "Beta".into(),
                    is_git: true
                }
            ]
        );
        assert_eq!(l.parent.as_deref(), d.parent().map(s).as_deref());
        assert!(!l.is_git && !l.truncated);
        let all = browse(&s(&d), true).unwrap();
        assert!(all.dirs.iter().any(|e| e.name == ".hidden"));
        assert!(browse("", false).unwrap().path.len() > 1, "空路径是主目录");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn rejects_relative_missing_and_file_paths() {
        let d = scratch("bad");
        std::fs::write(d.join("f"), "x").unwrap();
        assert!(browse("relative/dir", false).is_err());
        assert!(browse(&s(&d.join("nope")), false).is_err());
        assert!(browse(&s(&d.join("f")), false).is_err());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn create_dir_makes_one_level_and_refuses_tricks() {
        let d = scratch("mk");
        let l = create_dir(&s(&d), " new-project ").unwrap();
        assert!(l.dirs.iter().any(|e| e.name == "new-project") && d.join("new-project").is_dir());
        assert!(rd_core::msg::render(
            &create_dir(&s(&d), "new-project").unwrap_err().to_string(),
            true
        )
        .contains("已存在"));
        for bad in [
            "",
            "  ",
            ".",
            "..",
            "a/b",
            "a\\b",
            "../x",
            "x\0y",
            "tab\there",
        ] {
            assert!(create_dir(&s(&d), bad).is_err(), "{bad:?}");
        }
        assert!(!d.join("a").exists() && !d.parent().unwrap().join("x").exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn open_project_registers_once_and_can_init_git() {
        let d = scratch("open");
        let proj = d.join("fresh");
        std::fs::create_dir(&proj).unwrap();
        let reg = ProjectRegistry::new();
        let p = open_project(&reg, &s(&proj), true).unwrap();
        assert!(proj.join(".git").exists(), "git init 没执行");
        assert_eq!(
            open_project(&reg, &s(&proj), true).unwrap().id,
            p.id,
            "再次打开返回同一个项目"
        );
        assert_eq!(reg.list().len(), 1);
        let plain = d.join("plain");
        std::fs::create_dir(&plain).unwrap();
        open_project(&reg, &s(&plain), false).unwrap();
        assert!(!plain.join(".git").exists(), "没勾选就不该 git init");
        assert!(open_project(&reg, &s(&d.join("missing")), false).is_err());
        let _ = std::fs::remove_dir_all(d);
    }
}
