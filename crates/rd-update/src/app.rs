//! 桌面与命令行端共用的流程：内置更新源 → 查 → 下载 →（用户确认后）安装。

use crate::{install::InstallKind, Source};
use anyhow::{bail, Context, Result};
use std::path::PathBuf;

/// 本包构建时写入的更新源；没带 `RD_UPDATE_KEY` 构建的版本不自动更新。
pub fn built_in() -> Option<Source> {
    Source::from_relay(option_env!("RD_SERVER")?, option_env!("RD_UPDATE_KEY")?)
}

/// 已经下载并校验过、等用户确认安装的新版本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready {
    pub version: String,
    pub package: PathBuf,
    pub kind: InstallKind,
    update: crate::Update,
}

impl Ready {
    pub fn install(&self, terminal: bool) -> Result<()> {
        self.update.verify(&self.package)?;
        self.kind.install(&self.package, terminal)
    }
}

/// 有新版本就下载好返回；已是最新返回 `None`。
pub fn fetch(source: &Source, current: &str) -> Result<Option<Ready>> {
    let kind = InstallKind::current().context("认不出当前的安装方式，请手动下载安装包")?;
    let Some(update) = source.check(kind.key(), current)? else {
        return Ok(None);
    };
    let package = update.download(&cache_dir()?)?;
    Ok(Some(Ready {
        version: update.version.clone(),
        package,
        kind,
        update,
    }))
}

/// 当前用户私有的缓存目录（不用系统共享的临时目录）。
fn cache_dir() -> Result<PathBuf> {
    let var = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|h| h.join("Library/Caches"))
    } else {
        var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|h| h.join(".cache")))
    };
    Ok(base
        .context("找不到用户缓存目录")?
        .join("RustDev")
        .join("update"))
}

/// `update` 子命令：查、下载、安装。
pub fn command(args: &[String], current: &str) -> Result<()> {
    let check_only = match args {
        [] => false,
        [flag] if flag == "--check" => true,
        _ => bail!("usage: update [--check]"),
    };
    let source = built_in().context("这个版本构建时没有写入更新源，请手动下载新版本")?;
    println!("当前版本 {current}，正在检查…");
    if check_only {
        let kind = InstallKind::current().context("认不出当前的安装方式")?;
        match source.check(kind.key(), current)? {
            Some(u) => println!("有新版本 {}", u.version),
            None => println!("已是最新版本"),
        }
        return Ok(());
    }
    let Some(ready) = fetch(&source, current)? else {
        println!("已是最新版本");
        return Ok(());
    };
    ready.install(true)?;
    if ready.kind == InstallKind::WindowsSetup {
        println!("安装器已启动，正在安装 {}。", ready.version);
    } else {
        println!(
            "已安装 {}。正在运行的 RustDev（含宿主机服务）要重启后才是新版本。",
            ready.version
        );
    }
    Ok(())
}
