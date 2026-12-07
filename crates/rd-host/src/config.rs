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

/// 在 PATH 中查找可执行文件。
pub fn which(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        let p = PathBuf::from(name);
        return is_executable(&p).then_some(p);
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| is_executable(p))
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.is_file() && std::fs::metadata(p).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

impl ToolRegistry {
    /// 内置：`shell`（用户登录 shell）始终存在；`claude`、`codex` 仅在本机 PATH 里找得到时才登记。
    pub fn builtin() -> Self {
        let mut tools = BTreeMap::new();
        let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into());
        tools.insert("shell".into(), Tool { program: shell, args: vec!["-l".into()], env: HashMap::new() });
        for name in ["claude", "codex"] {
            if which(name).is_some() {
                tools.insert(name.into(), Tool { program: name.into(), args: vec![], env: HashMap::new() });
            }
        }
        Self { tools }
    }

    /// 在内置基础上叠加配置文件；同名条目以配置文件为准。
    pub fn with_toml(mut self, text: &str) -> Result<Self> {
        let cfg: FileConfig = toml::from_str(text).context("parse tools config")?;
        for (name, tool) in cfg.tools {
            if name.is_empty() || name.len() > 64 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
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
        let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        Self::builtin().with_toml(&text)
    }

    pub fn from_tools(tools: impl IntoIterator<Item = (String, Tool)>) -> Self {
        Self { tools: tools.into_iter().collect() }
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
        assert_eq!(r.get("shell").unwrap().args, vec!["-l"]);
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
        assert!(r.get("shell").unwrap().args.is_empty(), "同名条目整体被配置文件替换");
        let t = r.get("my-tool_1").unwrap();
        assert_eq!((t.program.as_str(), t.args.clone()), ("echo", vec!["a".to_string(), "b".to_string()]));
        assert_eq!(t.env.get("X").map(String::as_str), Some("1"));
    }

    #[test]
    fn rejects_bad_names_and_empty_program() {
        assert!(ToolRegistry::builtin().with_toml("[tools.\"a b\"]\nprogram = \"x\"").is_err());
        assert!(ToolRegistry::builtin().with_toml("[tools.\"../x\"]\nprogram = \"x\"").is_err());
        assert!(ToolRegistry::builtin().with_toml("[tools.ok]\nprogram = \"  \"").is_err());
        assert!(ToolRegistry::builtin().with_toml("[tools.ok]").is_err(), "缺少 program");
        assert!(ToolRegistry::builtin().with_toml("not toml").is_err());
    }

    #[test]
    fn which_finds_sh_and_rejects_missing() {
        assert!(which("sh").is_some());
        assert!(which("definitely-not-a-real-binary-xyz").is_none());
        assert!(which("/bin/sh").is_some());
        assert!(which("/nonexistent/sh").is_none());
    }
}
