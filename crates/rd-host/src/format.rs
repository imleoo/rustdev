//! 代码格式化：把编辑缓冲交给本机装的格式化器（stdin → stdout），只算结果，不写任何文件。
//! 桌面界面格式化本机项目、宿主机应答 [`rd_core::proto::ProjectRequest::Format`] 走同一条路。
//!
//! 格式化器读项目里的配置，有些配置能执行代码（例如 JS 写的 Prettier 配置），所以只在用户明确触发时运行。

use anyhow::{bail, Result};
use rd_core::msg;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncWriteExt, process::Command};

const TIMEOUT: Duration = Duration::from_secs(10);
/// 输入输出的上限，远小于单条协议消息的上限
const MAX_TEXT: usize = 1024 * 1024;

/// 一个可用的格式化器：程序名与参数。
#[derive(Debug, PartialEq, Eq)]
struct Tool {
    program: &'static str,
    args: Vec<String>,
}

fn tool(program: &'static str, args: &[&str]) -> Tool {
    Tool {
        program,
        args: args.iter().map(|a| a.to_string()).collect(),
    }
}

fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// 按扩展名给出候选，排在前面的优先。`file` 是绝对路径（所以不会以 `-` 开头被当成参数）。
fn candidates(file: &Path, root: &Path) -> Vec<Tool> {
    let name = file.to_string_lossy().into_owned();
    let name = name.as_str();
    match extension(file).as_str() {
        "rs" => {
            let edition = rust_edition(file, root);
            vec![tool(
                "rustfmt",
                &["--emit", "stdout", "--edition", &edition],
            )]
        }
        "go" => vec![tool("gofmt", &[])],
        "py" | "pyi" => vec![
            tool("ruff", &["format", "--stdin-filename", name, "-"]),
            tool("black", &["-q", "--stdin-filename", name, "-"]),
        ],
        "c" | "h" | "cc" | "cpp" | "cxx" | "hh" | "hpp" | "m" | "mm" => {
            vec![tool(
                "clang-format",
                &[&format!("--assume-filename={name}")],
            )]
        }
        "dart" => vec![tool(
            "dart",
            &["format", "-o", "show", "--stdin-name", name],
        )],
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx" | "vue" | "css" | "scss"
        | "less" | "html" | "htm" | "json" | "md" | "markdown" | "yaml" | "yml" => {
            vec![tool("prettier", &["--stdin-filepath", name])]
        }
        _ => vec![],
    }
}

/// 这类文件有没有对应的格式化器（不管装没装）。
pub fn supports(path: &str) -> bool {
    !candidates(Path::new(path), Path::new("")).is_empty()
}

/// rustfmt 从 stdin 读时默认按 2015 版解析（`async fn` 会报错）：从文件所在目录向上找
/// 第一个写明 `edition = "…"` 的 `Cargo.toml`（`edition.workspace = true` 的继续往上），找不到用 2021。
fn rust_edition(file: &Path, root: &Path) -> String {
    for dir in file.ancestors().skip(1) {
        if let Ok(manifest) = std::fs::read_to_string(dir.join("Cargo.toml")) {
            let found = manifest.lines().find_map(|l| {
                let value = l.trim().strip_prefix("edition")?.trim_start();
                let value = value.strip_prefix('=')?.trim_start().strip_prefix('"')?;
                let value = value.split('"').next()?;
                (value.len() == 4 && value.bytes().all(|b| b.is_ascii_digit()))
                    .then(|| value.to_string())
            });
            if let Some(edition) = found {
                return edition;
            }
        }
        if dir == root {
            break;
        }
    }
    "2021".into()
}

/// 在 PATH 和常见安装目录里找程序。只认绝对路径的目录：相对项（如 `.`、`node_modules/.bin`）
/// 会让打开的项目自带的同名程序被执行。
fn find_program(name: &str, path_var: &std::ffi::OsStr, home: Option<&Path>) -> Option<PathBuf> {
    // 由 systemd、launchd 拉起的宿主机 PATH 很短
    let extra = home
        .into_iter()
        .flat_map(|h| [".cargo/bin", "go/bin", ".local/bin"].map(|d| h.join(d)))
        .chain(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    let suffixes: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    std::env::split_paths(path_var)
        .chain(extra)
        .filter(|d| d.is_absolute())
        .flat_map(|d| suffixes.iter().map(move |s| d.join(format!("{name}{s}"))))
        .find(|p| is_executable(p))
}

fn is_executable(p: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

/// 格式化 `text`，它是项目根 `root` 下 `rel` 文件的编辑缓冲。
pub async fn format(root: &Path, rel: &str, text: &str) -> Result<String> {
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    format_with(
        root,
        rel,
        text,
        &path_var,
        home.as_deref().map(Path::new),
        TIMEOUT,
    )
    .await
}

async fn format_with(
    root: &Path,
    rel: &str,
    text: &str,
    path_var: &std::ffi::OsStr,
    home: Option<&Path>,
    timeout: Duration,
) -> Result<String> {
    if text.len() > MAX_TEXT {
        bail!("{}", msg!(FmtTooBig));
    }
    let root = root.canonicalize()?;
    let rel = crate::files::clean_rel_as(crate::files::Access::Owner, rel)?;
    // 目录经符号链接指到项目外面时不在那里运行
    let file = root.join(&rel);
    let parent = file.parent().unwrap_or(&root).canonicalize()?;
    if !parent.starts_with(&root) {
        bail!("path escapes the project root");
    }
    let Some(name) = file.file_name() else {
        bail!("{}", msg!(FmtUnsupported, rel));
    };
    let root = crate::simplified_path(root);
    let parent = crate::simplified_path(parent);
    let tools = candidates(&parent.join(name), &root);
    if tools.is_empty() {
        bail!("{}", msg!(FmtUnsupported, rel));
    }
    let names: Vec<&str> = tools.iter().map(|t| t.program).collect();
    let Some((program, tool)) = tools
        .iter()
        .find_map(|t| Some((find_program(t.program, path_var, home)?, t)))
    else {
        bail!("{}", msg!(FmtMissing, names.join(" / ")));
    };
    run(&program, tool, &parent, text, timeout).await
}

async fn run(
    program: &Path,
    tool: &Tool,
    dir: &Path,
    text: &str,
    timeout: Duration,
) -> Result<String> {
    let name = tool.program;
    let mut cmd = Command::new(program);
    cmd.args(&tool.args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = cmd
        .spawn()
        .map_err(|e| anyhow::anyhow!("{}", msg!(FmtFailed, name, e)))?;
    let stdin = child.stdin.take();
    let work = async {
        // 边写边读：内容大于管道缓冲时先写完再读会两边互相等
        let write = async {
            if let Some(mut stdin) = stdin {
                // 格式化器提前退出时写会失败，原因以它的退出码和 stderr 为准
                let _ = stdin.write_all(text.as_bytes()).await;
            }
        };
        tokio::join!(write, child.wait_with_output()).1
    };
    let out = match tokio::time::timeout(timeout, work).await {
        Ok(out) => out?,
        Err(_) => bail!("{}", msg!(FmtTimeout, name, timeout.as_secs())),
    };
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let brief: String = err.trim().chars().take(400).collect();
        let brief = if brief.is_empty() {
            out.status.to_string()
        } else {
            brief
        };
        bail!("{}", msg!(FmtFailed, name, brief));
    }
    if out.stdout.len() > MAX_TEXT {
        bail!("{}", msg!(FmtTooBig));
    }
    let Ok(formatted) = String::from_utf8(out.stdout) else {
        bail!("{}", msg!(FmtFailed, name, "output is not UTF-8"));
    };
    // 成功却什么都没吐：宁可不动，也不能把缓冲清空
    if formatted.trim().is_empty() && !text.trim().is_empty() {
        bail!("{}", msg!(FmtEmpty, name));
    }
    // 编辑缓冲统一用 `\n`
    Ok(formatted.replace("\r\n", "\n"))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("rd-fmt-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(p.join("bin")).unwrap();
            std::fs::create_dir_all(p.join("proj/sub")).unwrap();
            Self(p)
        }

        fn script(&self, name: &str, body: &str) {
            let p = self.0.join("bin").join(name);
            std::fs::write(&p, format!("#!/bin/sh\nPATH=/usr/bin:/bin\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        async fn run(&self, rel: &str, text: &str, timeout: Duration) -> Result<String> {
            let path = self.0.join("bin").into_os_string();
            format_with(&self.0.join("proj"), rel, text, &path, None, timeout).await
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn rendered(r: Result<String>) -> String {
        rd_core::msg::render(&format!("{:#}", r.unwrap_err()), false)
    }

    /// `gofmt` 之类的系统目录里可能真装着，测试用的名字要挑 PATH 外找不到的行为来断言。
    const LONG: Duration = Duration::from_secs(10);

    #[tokio::test]
    async fn output_replaces_the_buffer_and_runs_in_the_files_directory() {
        let d = Dir::new("ok");
        d.script("gofmt", "pwd; tr a-z A-Z");
        let out = d.run("sub/a.go", "abc\r\n", LONG).await.unwrap();
        let cwd = d.0.join("proj/sub").canonicalize().unwrap();
        assert_eq!(out, format!("{}\nABC\n", cwd.display()));
    }

    #[tokio::test]
    async fn a_large_buffer_does_not_deadlock() {
        let d = Dir::new("big");
        d.script("gofmt", "cat");
        let text = "x\n".repeat(400_000);
        assert_eq!(d.run("a.go", &text, LONG).await.unwrap(), text);
    }

    #[tokio::test]
    async fn failures_never_return_text() {
        let d = Dir::new("fail");
        d.script("gofmt", "cat >/dev/null; echo 'line 1: bad' >&2; exit 2");
        assert_eq!(
            rendered(d.run("a.go", "x", LONG).await),
            "gofmt failed: line 1: bad"
        );
        d.script("gofmt", "cat >/dev/null");
        assert!(rendered(d.run("a.go", "x", LONG).await).contains("no output"));
        d.script("gofmt", "exec sleep 30");
        let slow = d.run("a.go", "x", Duration::from_millis(300)).await;
        assert!(rendered(slow).contains("did not finish"));
    }

    #[tokio::test]
    async fn unknown_types_missing_tools_and_escapes_are_refused() {
        let d = Dir::new("refuse");
        assert!(rendered(d.run("a.unknown", "x", LONG).await).contains("No formatter"));
        assert!(
            rendered(d.run("a.vue", "x", LONG).await).contains("prettier was not found")
                || find_program("prettier", std::ffi::OsStr::new(""), None).is_some()
        );
        assert!(d.run("../a.go", "x", LONG).await.is_err());
        let outside = d.0.join("bin");
        std::os::unix::fs::symlink(&outside, d.0.join("proj/link")).unwrap();
        assert!(rendered(d.run("link/a.go", "x", LONG).await).contains("escapes"));
    }

    #[test]
    fn relative_path_entries_are_ignored() {
        let d = Dir::new("rel");
        d.script("only-here", "true");
        let abs = d.0.join("bin").into_os_string();
        assert!(find_program("only-here", &abs, None).is_some());
        let rel = std::ffi::OsString::from(".:bin");
        assert_eq!(find_program("only-here", &rel, None), None);
    }

    #[test]
    fn rust_edition_comes_from_the_nearest_manifest_that_states_one() {
        let d = Dir::new("edition");
        let root = d.0.join("proj");
        let file = root.join("sub/a.rs");
        assert_eq!(rust_edition(&file, &root), "2021");
        std::fs::write(root.join("Cargo.toml"), "edition = \"2024\"\n").unwrap();
        std::fs::write(root.join("sub/Cargo.toml"), "edition.workspace = true\n").unwrap();
        assert_eq!(rust_edition(&file, &root), "2024");
    }
}
