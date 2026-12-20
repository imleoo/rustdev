//! 工具注册表：只允许远端启动这里登记过的程序，不接受任意命令行。
//!
//! 配置文件示例（`--tools tools.toml`）：
//! ```toml
//! [tools.claude]
//! program = "claude"
//! args = []
//!
//! [tools.codex]
//! program = "codex"
//! env = { FOO = "bar" }
//! ```

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Tool {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
}

#[derive(Debug, Default, Deserialize)]
struct FileConfig {
    #[serde(default)]
    tools: BTreeMap<String, Tool>,
}

#[derive(Debug, Clone, Default)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Tool>,
}

/// Windows 上可执行文件的扩展名（来自 `PATHEXT`，缺省 `.COM;.EXE;.BAT;.CMD`），统一成带点的大写。
pub fn default_pathext() -> Vec<String> {
    let raw = std::env::var("PATHEXT").unwrap_or_default();
    let list: Vec<String> = raw
        .split(';')
        .map(|e| e.trim().to_ascii_uppercase())
        .filter(|e| e.starts_with('.') && e.len() > 1)
        .collect();
    if list.is_empty() {
        vec![".COM".into(), ".EXE".into(), ".BAT".into(), ".CMD".into()]
    } else {
        list
    }
}

/// Windows 规则下，`name` 可能对应的文件名：本身已带 `pathext` 里的扩展名就只有它，否则依次补上各个扩展名。
pub fn windows_candidates(name: &str, pathext: &[String]) -> Vec<String> {
    let upper = name.to_ascii_uppercase();
    if pathext.iter().any(|e| upper.ends_with(e.as_str())) {
        return vec![name.to_string()];
    }
    pathext.iter().map(|e| format!("{name}{e}")).collect()
}

/// 在目录列表里按平台规则查找可执行文件。`is_exec` 判断某个路径是不是可执行文件，
/// 单独传进来是为了在没有 Windows 的机器上也能测试 Windows 的查找规则。
pub fn which_in(
    name: &str,
    dirs: &[PathBuf],
    windows: bool,
    pathext: &[String],
    is_exec: &dyn Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let names = if windows {
        windows_candidates(name, pathext)
    } else {
        vec![name.to_string()]
    };
    dirs.iter()
        .flat_map(|d| names.iter().map(move |n| d.join(n)))
        .find(|p| is_exec(p))
}

/// 在 PATH 中查找可执行文件。
pub fn which(name: &str) -> Option<PathBuf> {
    let has_sep = name.contains('/') || (cfg!(windows) && name.contains('\\'));
    if has_sep {
        let p = PathBuf::from(name);
        return is_executable(&p).then_some(p);
    }
    let dirs: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH")?).collect();
    which_in(
        name,
        &dirs,
        cfg!(windows),
        &default_pathext(),
        &is_executable,
    )
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.is_file()
        && std::fs::metadata(p)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
}

/// Windows 没有可执行权限位，看扩展名是否在 `PATHEXT` 里。
#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    let ext = p
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_ascii_uppercase()));
    p.is_file() && ext.is_some_and(|e| default_pathext().contains(&e))
}

/// 把找到的程序路径变成可以直接启动的 `(program, args)`。
/// Windows 上 `.cmd`、`.bat`（npm 装的命令常是这种垫片）不能当可执行文件直接创建进程，要交给 `cmd.exe /d /c`。
pub fn launch_command(path: &Path, windows: bool) -> (String, Vec<String>) {
    let p = path.to_string_lossy().into_owned();
    let is_script = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if windows && is_script {
        ("cmd.exe".into(), vec!["/d".into(), "/c".into(), p])
    } else {
        (p, vec![])
    }
}

fn tool(program: impl Into<String>, args: Vec<String>) -> Tool {
    Tool {
        program: program.into(),
        args,
        env: HashMap::new(),
    }
}

/// 把 claude、codex 等“有就登记”的命令加进来；`which` 找不到时再看 `fallback` 兜底探测。
fn add_found(
    tools: &mut BTreeMap<String, Tool>,
    which: &dyn Fn(&str) -> Option<PathBuf>,
    windows: bool,
    fallback: &dyn Fn(&str) -> Option<PathBuf>,
) {
    for name in ["claude", "codex", "codebuddy", "agy"] {
        if let Some(path) = which(name).or_else(|| fallback(name)) {
            // Unix 上沿用命令名，由 PTY 按 PATH 解析；Windows 上用找到的完整路径，才能判断要不要包 cmd.exe
            let t = if windows {
                let (program, args) = launch_command(&path, true);
                tool(program, args)
            } else {
                tool(name, vec![])
            };
            tools.insert(name.into(), t);
        }
    }
}

/// `which()` 找不到时的兜底探测：`agy`（Antigravity CLI）装在 `%LOCALAPPDATA%\agy\bin\agy.exe`，
/// 刚装完时老进程的 PATH 里还没有它。其他命令一律不兜底，Unix 上也不兜底。
fn default_fallback(windows: bool) -> impl Fn(&str) -> Option<PathBuf> {
    move |name: &str| {
        if !(windows && name == "agy") {
            return None;
        }
        let p = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())?
            .join("agy")
            .join("bin")
            .join("agy.exe");
        is_executable(&p).then_some(p)
    }
}

/// Unix 的内置工具：`shell` 是用户的登录 shell。
fn builtin_unix(
    shell_env: Option<String>,
    which: &dyn Fn(&str) -> Option<PathBuf>,
    fallback: &dyn Fn(&str) -> Option<PathBuf>,
) -> BTreeMap<String, Tool> {
    let mut tools = BTreeMap::new();
    let shell = shell_env
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".into());
    tools.insert("shell".into(), tool(shell, vec!["-l".into()]));
    add_found(&mut tools, which, false, fallback);
    tools
}

/// Windows 的内置工具：`powershell`（优先 PowerShell 7 的 `pwsh`，没有就用系统自带的 5.1）、`cmd`，
/// `shell` 是它们里首选的那个的别名。不加 `-ExecutionPolicy Bypass`：那是替用户关掉一项安全设置。
fn builtin_windows(
    comspec: Option<String>,
    which: &dyn Fn(&str) -> Option<PathBuf>,
    fallback: &dyn Fn(&str) -> Option<PathBuf>,
) -> BTreeMap<String, Tool> {
    let mut tools = BTreeMap::new();
    let ps = which("pwsh")
        .or_else(|| which("powershell"))
        .map(|p| tool(p.to_string_lossy(), vec!["-NoLogo".into()]));
    let cmd = comspec
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "cmd.exe".into());
    let cmd_tool = tool(cmd, vec![]);
    if let Some(ps) = &ps {
        tools.insert("powershell".into(), ps.clone());
    }
    tools.insert("cmd".into(), cmd_tool.clone());
    tools.insert("shell".into(), ps.unwrap_or(cmd_tool));
    add_found(&mut tools, which, true, fallback);
    tools
}

impl ToolRegistry {
    /// 内置：`shell` 始终存在（Unix 是登录 shell，Windows 是 PowerShell，没有 PowerShell 才退回 cmd）；
    /// `claude`、`codex`、`codebuddy`、`agy` 仅在本机找得到时才登记（agy 另有
    /// `%LOCALAPPDATA%\agy\bin` 的兜底探测，覆盖刚装完 PATH 还没生效的情况）；Windows 上另有 `powershell` 与 `cmd`。
    pub fn builtin() -> Self {
        let fallback = default_fallback(cfg!(windows));
        let tools = if cfg!(windows) {
            builtin_windows(std::env::var("ComSpec").ok(), &which, &fallback)
        } else {
            builtin_unix(std::env::var("SHELL").ok(), &which, &fallback)
        };
        Self { tools }
    }

    /// 在内置基础上叠加配置文件；同名条目以配置文件为准。
    pub fn with_toml(mut self, text: &str) -> Result<Self> {
        let cfg: FileConfig = toml::from_str(text).context("parse tools config")?;
        for (name, tool) in cfg.tools {
            if name.is_empty()
                || name.len() > 64
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                bail!("invalid tool name {name:?}: use 1-64 chars of [A-Za-z0-9_-]");
            }
            if tool.program.trim().is_empty() {
                bail!("tool {name:?} has an empty program");
            }
            self.tools.insert(name, tool);
        }
        Ok(self)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        Self::builtin().with_toml(&text)
    }

    pub fn from_tools(tools: impl IntoIterator<Item = (String, Tool)>) -> Self {
        Self {
            tools: tools.into_iter().collect(),
        }
    }

    pub fn get(&self, name: &str) -> Option<&Tool> {
        self.tools.get(name)
    }

    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_always_has_shell() {
        let r = ToolRegistry::builtin();
        assert!(r.get("shell").is_some());
        if cfg!(unix) {
            assert_eq!(r.get("shell").unwrap().args, vec!["-l"]);
        }
    }

    #[test]
    fn toml_overrides_and_extends_builtin() {
        let r = ToolRegistry::builtin()
            .with_toml(
                r#"
[tools.shell]
program = "/bin/sh"

[tools.my-tool_1]
program = "echo"
args = ["a", "b"]
env = { X = "1" }
"#,
            )
            .unwrap();
        assert_eq!(r.get("shell").unwrap().program, "/bin/sh");
        assert!(
            r.get("shell").unwrap().args.is_empty(),
            "同名条目整体被配置文件替换"
        );
        let t = r.get("my-tool_1").unwrap();
        assert_eq!(
            (t.program.as_str(), t.args.clone()),
            ("echo", vec!["a".to_string(), "b".to_string()])
        );
        assert_eq!(t.env.get("X").map(String::as_str), Some("1"));
    }

    #[test]
    fn rejects_bad_names_and_empty_program() {
        assert!(ToolRegistry::builtin()
            .with_toml("[tools.\"a b\"]\nprogram = \"x\"")
            .is_err());
        assert!(ToolRegistry::builtin()
            .with_toml("[tools.\"../x\"]\nprogram = \"x\"")
            .is_err());
        assert!(ToolRegistry::builtin()
            .with_toml("[tools.ok]\nprogram = \"  \"")
            .is_err());
        assert!(
            ToolRegistry::builtin().with_toml("[tools.ok]").is_err(),
            "缺少 program"
        );
        assert!(ToolRegistry::builtin().with_toml("not toml").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn which_finds_sh_and_rejects_missing() {
        assert!(which("sh").is_some());
        assert!(which("definitely-not-a-real-binary-xyz").is_none());
        assert!(which("/bin/sh").is_some());
        assert!(which("/nonexistent/sh").is_none());
    }

    // ---- Windows 规则：纯函数，在没有 Windows 的机器上也能测 ----

    fn ext() -> Vec<String> {
        vec![".COM".into(), ".EXE".into(), ".BAT".into(), ".CMD".into()]
    }

    fn exists(paths: &'static [&'static str]) -> impl Fn(&Path) -> bool {
        move |p: &Path| paths.iter().any(|x| Path::new(x) == p)
    }

    #[test]
    fn windows_candidates_add_each_pathext_unless_one_is_already_there() {
        assert_eq!(
            windows_candidates("claude", &ext()),
            vec!["claude.COM", "claude.EXE", "claude.BAT", "claude.CMD"]
        );
        assert_eq!(
            windows_candidates("codex.cmd", &ext()),
            vec!["codex.cmd"],
            "已带扩展名（大小写不论）就不再补"
        );
        assert_eq!(windows_candidates("CODEX.EXE", &ext()), vec!["CODEX.EXE"]);
        assert_eq!(
            windows_candidates("node.js", &ext()).len(),
            4,
            ".js 不在 PATHEXT 里，照常补扩展名"
        );
    }

    #[test]
    fn which_in_follows_the_platform_rules_and_path_order() {
        let dirs = vec![PathBuf::from("/a"), PathBuf::from("/b")];
        // Windows：命令名不带扩展名，在后面的目录里按 PATHEXT 找到 .CMD
        let found = which_in("codex", &dirs, true, &ext(), &exists(&["/b/codex.CMD"]));
        assert_eq!(found, Some(PathBuf::from("/b/codex.CMD")));
        // 前面的目录优先；同一目录里 PATHEXT 靠前的扩展名优先
        let found = which_in(
            "x",
            &dirs,
            true,
            &ext(),
            &exists(&["/a/x.CMD", "/a/x.EXE", "/b/x.EXE"]),
        );
        assert_eq!(found, Some(PathBuf::from("/a/x.EXE")));
        // Unix：不补扩展名
        assert_eq!(
            which_in("codex", &dirs, false, &ext(), &exists(&["/b/codex.CMD"])),
            None
        );
        assert_eq!(
            which_in("codex", &dirs, false, &ext(), &exists(&["/b/codex"])),
            Some(PathBuf::from("/b/codex"))
        );
        assert_eq!(which_in("nothing", &dirs, true, &ext(), &exists(&[])), None);
    }

    #[test]
    fn cmd_and_bat_shims_go_through_cmd_exe_on_windows_only() {
        assert_eq!(
            launch_command(
                Path::new("C:\\Users\\a\\AppData\\Roaming\\npm\\codex.cmd"),
                true
            ),
            (
                "cmd.exe".to_string(),
                vec![
                    "/d".to_string(),
                    "/c".to_string(),
                    "C:\\Users\\a\\AppData\\Roaming\\npm\\codex.cmd".to_string()
                ]
            )
        );
        assert_eq!(
            launch_command(Path::new("C:\\tools\\run.BAT"), true).0,
            "cmd.exe",
            "扩展名大小写不论"
        );
        assert_eq!(
            launch_command(Path::new("C:\\Users\\a\\.local\\bin\\claude.exe"), true),
            ("C:\\Users\\a\\.local\\bin\\claude.exe".to_string(), vec![]),
            ".exe 直接启动"
        );
        assert_eq!(
            launch_command(Path::new("/opt/x/codex.cmd"), false),
            ("/opt/x/codex.cmd".to_string(), vec![]),
            "非 Windows 不包装"
        );
    }

    fn fake_which(
        found: &'static [(&'static str, &'static str)],
    ) -> impl Fn(&str) -> Option<PathBuf> {
        move |name: &str| {
            found
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, p)| PathBuf::from(p))
        }
    }

    /// 不做任何兜底探测，保持测试不依赖真机装了什么。
    fn no_fallback() -> impl Fn(&str) -> Option<PathBuf> {
        |_| None
    }

    #[test]
    fn windows_builtin_prefers_pwsh_then_windows_powershell_then_cmd() {
        let t = builtin_windows(
            Some("C:\\Windows\\System32\\cmd.exe".into()),
            &fake_which(&[
                ("pwsh", "C:\\PS7\\pwsh.exe"),
                ("powershell", "C:\\WINDOWS\\powershell.exe"),
            ]),
            &no_fallback(),
        );
        assert_eq!(t["shell"], t["powershell"]);
        assert_eq!(
            (t["shell"].program.as_str(), t["shell"].args.clone()),
            ("C:\\PS7\\pwsh.exe", vec!["-NoLogo".to_string()])
        );
        assert_eq!(t["cmd"].program, "C:\\Windows\\System32\\cmd.exe");

        let t = builtin_windows(
            None,
            &fake_which(&[("powershell", "C:\\WINDOWS\\powershell.exe")]),
            &no_fallback(),
        );
        assert_eq!(t["shell"].program, "C:\\WINDOWS\\powershell.exe");

        // 没有任何 PowerShell：shell 退回 cmd，且不登记 powershell
        let t = builtin_windows(None, &fake_which(&[]), &no_fallback());
        assert!(!t.contains_key("powershell"));
        assert_eq!(t["shell"].program, "cmd.exe");
    }

    #[test]
    fn windows_builtin_never_asks_powershell_to_bypass_the_execution_policy() {
        let t = builtin_windows(
            None,
            &fake_which(&[("pwsh", "C:\\PS7\\pwsh.exe")]),
            &no_fallback(),
        );
        for tool in t.values() {
            let joined = tool.args.join(" ").to_ascii_lowercase();
            assert!(
                !joined.contains("executionpolicy") && !joined.contains("bypass"),
                "{tool:?}"
            );
        }
    }

    #[test]
    fn windows_builtin_starts_claude_exe_directly_and_wraps_codex_cmd() {
        let t = builtin_windows(
            None,
            &fake_which(&[
                ("claude", "C:\\u\\.local\\bin\\claude.exe"),
                ("codex", "C:\\u\\npm\\codex.cmd"),
            ]),
            &no_fallback(),
        );
        assert_eq!(
            (t["claude"].program.as_str(), t["claude"].args.len()),
            ("C:\\u\\.local\\bin\\claude.exe", 0)
        );
        assert_eq!(t["codex"].program, "cmd.exe");
        assert_eq!(t["codex"].args, vec!["/d", "/c", "C:\\u\\npm\\codex.cmd"]);
        let none = builtin_windows(None, &fake_which(&[]), &no_fallback());
        assert!(
            !none.contains_key("claude") && !none.contains_key("codex"),
            "找不到就不登记"
        );
    }

    #[test]
    fn unix_builtin_is_unchanged() {
        let t = builtin_unix(
            Some("/bin/zsh".into()),
            &fake_which(&[("claude", "/home/u/.local/bin/claude")]),
            &no_fallback(),
        );
        assert_eq!(
            (t["shell"].program.as_str(), t["shell"].args.clone()),
            ("/bin/zsh", vec!["-l".to_string()])
        );
        assert_eq!(
            t["claude"].program, "claude",
            "Unix 上沿用命令名，由 PTY 按 PATH 解析"
        );
        assert!(!t.contains_key("powershell") && !t.contains_key("cmd"));
        assert_eq!(
            builtin_unix(None, &fake_which(&[]), &no_fallback())["shell"].program,
            "/bin/sh"
        );
    }

    #[test]
    fn windows_builtin_starts_codebuddy_cmd_shim_via_which() {
        let t = builtin_windows(
            None,
            &fake_which(&[("codebuddy", "C:\\u\\npm\\codebuddy.cmd")]),
            &no_fallback(),
        );
        assert_eq!(
            t["codebuddy"].program, "cmd.exe",
            "npm 的 .cmd 垫片与其他命令一样包 cmd.exe"
        );
        assert_eq!(
            t["codebuddy"].args,
            vec!["/d", "/c", "C:\\u\\npm\\codebuddy.cmd"]
        );
    }

    #[test]
    fn agy_misses_which_but_fallback_finds_the_localappdata_exe() {
        let fb = fake_which(&[("agy", "C:\\u\\AppData\\Local\\agy\\bin\\agy.exe")]);
        let t = builtin_windows(None, &fake_which(&[]), &fb);
        assert_eq!(
            (t["agy"].program.as_str(), t["agy"].args.len()),
            ("C:\\u\\AppData\\Local\\agy\\bin\\agy.exe", 0),
            "兜底找到的 .exe 直接启动，不包 cmd"
        );

        // which 命中时优先于兜底
        let t = builtin_windows(None, &fake_which(&[("agy", "C:\\other\\agy.exe")]), &fb);
        assert_eq!(t["agy"].program, "C:\\other\\agy.exe");

        // 两处都找不到就不登记
        let t = builtin_windows(None, &fake_which(&[]), &no_fallback());
        assert!(
            !t.contains_key("agy") && !t.contains_key("codebuddy"),
            "找不到就不登记"
        );
    }

    #[test]
    fn default_fallback_only_answers_agy_with_an_existing_exe() {
        let fb = default_fallback(true);
        assert_eq!(fb("claude"), None, "只给 agy 兜底");
        assert_eq!(fb("codebuddy"), None);
        let expected = std::env::var_os("LOCALAPPDATA")
            .map(|d| PathBuf::from(d).join("agy").join("bin").join("agy.exe"))
            .filter(|p| is_executable(p));
        assert_eq!(
            fb("agy"),
            expected,
            "agy 兜底指向 LOCALAPPDATA 下的固定位置，装了才有"
        );

        #[cfg(unix)]
        assert_eq!(default_fallback(false)("agy"), None, "Unix 上不兜底");
        let _ = &fb;
    }
}
