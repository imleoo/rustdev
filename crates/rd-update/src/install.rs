//! 桌面与命令行端的安装：按当前可执行文件的位置判断装法，再替换。
//! Android 不走这里（交给系统安装器）。

use anyhow::{bail, ensure, Context, Result};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const BINARIES: [&str; 5] = ["rd-host", "rd-host-ui", "rd-host-tui", "rd-cli", "rd-spawn"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallKind {
    /// 整个 `.app` 替换
    MacApp(PathBuf),
    WindowsSetup,
    /// 免安装 zip 解压出的目录
    WindowsZip(PathBuf),
    LinuxDeb,
    /// tar.gz 解压出的目录
    LinuxTar(PathBuf),
}

impl InstallKind {
    /// 认不出的装法（源码构建、包管理器以外的拷贝等）返回 `None`，不去动它。
    pub fn detect(exe: &Path) -> Option<InstallKind> {
        let dir = exe.parent()?;
        // cargo 的输出目录不是安装目录
        if dir
            .ancestors()
            .any(|d| d.file_name().is_some_and(|n| n == "target"))
        {
            return None;
        }
        if cfg!(target_os = "macos") {
            let app = dir.parent()?.parent()?;
            let bundled = dir.ends_with("Contents/MacOS") && app.extension()? == "app";
            (bundled && cfg!(target_arch = "aarch64")).then(|| InstallKind::MacApp(app.into()))
        } else if cfg!(all(windows, target_arch = "x86_64")) {
            Some(if dir.join("unins000.exe").is_file() {
                InstallKind::WindowsSetup
            } else {
                InstallKind::WindowsZip(dir.into())
            })
        } else if cfg!(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )) {
            Some(if dir == Path::new("/usr/bin") {
                InstallKind::LinuxDeb
            } else {
                InstallKind::LinuxTar(dir.into())
            })
        } else {
            None
        }
    }

    pub fn current() -> Option<InstallKind> {
        InstallKind::detect(&std::env::current_exe().ok()?)
    }

    /// 清单里的平台键。
    pub fn key(&self) -> &'static str {
        match self {
            InstallKind::MacApp(_) => "macos-arm64",
            InstallKind::WindowsSetup => "windows-x86_64-setup",
            InstallKind::WindowsZip(_) => "windows-x86_64-zip",
            InstallKind::LinuxDeb if cfg!(target_arch = "aarch64") => "linux-arm64-deb",
            InstallKind::LinuxTar(_) if cfg!(target_arch = "aarch64") => "linux-arm64-tar",
            InstallKind::LinuxDeb => "linux-x86_64-deb",
            InstallKind::LinuxTar(_) => "linux-x86_64-tar",
        }
    }

    /// 安装已经校验过的 `package`。`terminal` 表示有终端可以输 sudo 密码。
    pub fn install(&self, package: &Path, terminal: bool) -> Result<()> {
        match self {
            InstallKind::MacApp(app) => install_mac_app(package, app),
            InstallKind::WindowsSetup => {
                // 安装器要覆盖正在运行的程序：这里只启动它，调用方随后退出
                Command::new(package)
                    .args(["/SILENT", "/NORESTART", "/CLOSEAPPLICATIONS", "/RELAUNCH=1"])
                    .spawn()
                    .context("启动安装器失败")?;
                Ok(())
            }
            InstallKind::WindowsZip(dir) | InstallKind::LinuxTar(dir) => {
                let staging = unpack(package, system_tar(), &["-xf"], &["-C"])?;
                let result = replace_binaries(staging.path(), dir);
                drop(staging);
                result
            }
            InstallKind::LinuxDeb => run(Command::new(if terminal { "sudo" } else { "pkexec" })
                .args(["apt-get", "install", "-y"])
                .arg(package)),
        }
    }

    /// 装完后启动新版本需要运行的命令；安装器自己接手的返回 `None`。
    pub fn relaunch(&self) -> Option<Command> {
        let ui = match self {
            InstallKind::MacApp(app) => {
                let mut c = Command::new("open");
                c.arg("-n").arg(app);
                return Some(c);
            }
            InstallKind::WindowsSetup => return None,
            InstallKind::WindowsZip(dir) => dir.join("rd-host-ui.exe"),
            InstallKind::LinuxTar(dir) => dir.join("rd-host-ui"),
            InstallKind::LinuxDeb => PathBuf::from("/usr/bin/rd-host-ui"),
        };
        Some(Command::new(ui))
    }
}

struct Staging(PathBuf);

impl Staging {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn system_tar() -> PathBuf {
    // Windows 要用系统自带的 bsdtar（能解 zip）；PATH 里可能排在前面的 GNU tar 不能
    match std::env::var_os("SystemRoot") {
        Some(root) if cfg!(windows) => Path::new(&root).join("System32").join("tar.exe"),
        _ => "tar".into(),
    }
}

/// 用系统自带的解压工具展开到安装包旁边的临时目录。
fn unpack(
    package: &Path,
    tool: impl AsRef<std::ffi::OsStr>,
    before: &[&str],
    between: &[&str],
) -> Result<Staging> {
    let staging = Staging(package.with_extension("unpacked"));
    let _ = fs::remove_dir_all(&staging.0);
    fs::create_dir_all(&staging.0)?;
    run(Command::new(tool)
        .args(before)
        .arg(package)
        .args(between)
        .arg(&staging.0))?;
    Ok(staging)
}

fn run(command: &mut Command) -> Result<()> {
    let status = command
        .status()
        .with_context(|| format!("无法运行 {:?}", command.get_program()))?;
    ensure!(
        status.success(),
        "{:?} 失败：{status}",
        command.get_program()
    );
    Ok(())
}

fn install_mac_app(package: &Path, app: &Path) -> Result<()> {
    let staging = unpack(package, "ditto", &["-x", "-k"], &[])?;
    let new = fs::read_dir(staging.path())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "app"))
        .context("压缩包里没有 .app")?;
    run(Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&new))?;
    // 先在目标旁边放好完整的新包，最后只做两次改名：缓存目录可能和应用不在同一个卷
    let beside = |suffix: &str| {
        let mut name = app.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    let (incoming, old) = (beside(".new"), beside(".old"));
    let _ = fs::remove_dir_all(&incoming);
    let _ = fs::remove_dir_all(&old);
    run(Command::new("ditto").arg(&new).arg(&incoming))
        .context("写入应用目录失败（是否有权限？）")?;
    fs::rename(app, &old).context("移开旧版本失败")?;
    if let Err(e) = fs::rename(&incoming, app) {
        fs::rename(&old, app).context("换回旧版本失败")?;
        return Err(e).context("放入新版本失败");
    }
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

/// 把 `dir` 里已有的程序换成 `from`（任意层级）里的同名文件；任何一步失败就全部换回去。
fn replace_binaries(from: &Path, dir: &Path) -> Result<()> {
    let mut found = Vec::new();
    find_binaries(from, &mut found)?;
    let mut swapped: Vec<(PathBuf, PathBuf)> = Vec::new();
    let result = (|| -> Result<()> {
        for new in &found {
            let target = dir.join(new.file_name().context("文件名缺失")?);
            if !target.is_file() {
                continue;
            }
            // 正在运行的程序不能覆盖写，但可以改名（Windows 与 Linux 都是）
            let mut old = target.clone().into_os_string();
            old.push(".old");
            let old = PathBuf::from(old);
            let _ = fs::remove_file(&old);
            fs::rename(&target, &old).with_context(|| format!("无法改名 {}", target.display()))?;
            swapped.push((target.clone(), old));
            fs::copy(new, &target).with_context(|| format!("无法写入 {}", target.display()))?;
        }
        if swapped.is_empty() {
            bail!("安装包里没有可以替换的程序");
        }
        Ok(())
    })();
    for (target, old) in swapped {
        if result.is_ok() {
            // Windows 上运行中的旧文件删不掉，下次更新时再清
            let _ = fs::remove_file(&old);
        } else {
            let _ = fs::remove_file(&target);
            let _ = fs::rename(&old, &target);
        }
    }
    result
}

fn find_binaries(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            find_binaries(&path, out)?;
        } else if kind.is_file()
            && path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| BINARIES.contains(&s))
            && path.extension().is_none_or(|x| x == "exe")
        {
            out.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_only_installed_binaries() {
        let root = std::env::temp_dir().join(format!("rd-swap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (from, to) = (root.join("new/pkg"), root.join("installed"));
        fs::create_dir_all(&from).unwrap();
        fs::create_dir_all(&to).unwrap();
        for name in ["rd-host", "rd-cli", "README.txt"] {
            fs::write(from.join(name), "new").unwrap();
        }
        fs::write(to.join("rd-host"), "old").unwrap();
        replace_binaries(&root.join("new"), &to).unwrap();
        assert_eq!(fs::read_to_string(to.join("rd-host")).unwrap(), "new");
        assert!(!to.join("rd-cli").exists(), "没装过的程序不添加");
        assert!(!to.join("rd-host.old").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn build_output_is_never_replaced() {
        assert_eq!(
            InstallKind::detect(Path::new("/work/target/release/rd-host")),
            None
        );
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    #[test]
    fn arm64_linux_asks_for_arm64_packages() {
        let key = |exe: &str| InstallKind::detect(Path::new(exe)).map(|k| k.key());
        assert_eq!(key("/usr/bin/rd-host"), Some("linux-arm64-deb"));
        assert_eq!(key("/opt/rustdev/rd-host"), Some("linux-arm64-tar"));
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn x86_64_linux_keeps_its_package_keys() {
        let key = |exe: &str| InstallKind::detect(Path::new(exe)).map(|k| k.key());
        assert_eq!(key("/usr/bin/rd-host"), Some("linux-x86_64-deb"));
        assert_eq!(key("/opt/rustdev/rd-host"), Some("linux-x86_64-tar"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_app_is_swapped_only_when_the_new_one_is_validly_signed() {
        let root = std::env::temp_dir().join(format!("rd-app-swap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        // 造一个最小的已签名 .app 并打成 zip
        let package = |name: &str, sign: bool| {
            let app = root.join(name).join("Demo.app");
            fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
            fs::copy("/usr/bin/true", app.join("Contents/MacOS/demo")).unwrap();
            fs::write(app.join("Contents/version"), name).unwrap();
            fs::write(
                app.join("Contents/Info.plist"),
                "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict>\
                 <key>CFBundleExecutable</key><string>demo</string></dict></plist>",
            )
            .unwrap();
            if sign {
                run(Command::new("codesign")
                    .args(["--force", "--deep", "--sign", "-"])
                    .arg(&app))
                .unwrap();
            } else {
                fs::write(app.join("Contents/MacOS/demo"), "broken").unwrap();
            }
            let zip = root.join(format!("{name}.zip"));
            run(Command::new("ditto")
                .args(["-c", "-k", "--keepParent"])
                .arg(&app)
                .arg(&zip))
            .unwrap();
            zip
        };
        let installed = root.join("installed/Demo.app");
        fs::create_dir_all(installed.join("Contents")).unwrap();
        fs::write(installed.join("Contents/version"), "old").unwrap();
        let version = || fs::read_to_string(installed.join("Contents/version")).unwrap();

        assert!(install_mac_app(&package("unsigned", false), &installed).is_err());
        assert_eq!(version(), "old");
        install_mac_app(&package("next", true), &installed).unwrap();
        assert_eq!(version(), "next");
        assert_eq!(fs::read_dir(root.join("installed")).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }
}
