//! 宿主机界面共用的逻辑。桌面界面（rd-host-ui）与 Linux 控制台界面（rd-host-tui）都建在它上面，
//! 两边只负责绘制和按键，项目、文件、Git、终端会话的行为只有这一份。

pub use vt100;

pub mod editing;
pub mod engine;
#[cfg(unix)]
pub mod env_path;
pub mod git_sync;
pub use rd_host::git_write;
pub mod highlight;
pub mod layout;
pub mod live;
pub mod remote;
pub mod settings;
pub mod term;
pub mod terminals;
#[cfg(feature = "testkit")]
pub mod testkit;
pub mod workbench;

/// 状态变化时唤醒界面重绘的回调（桌面界面传 `request_repaint`，控制台界面传事件通道的发送）。
pub type Notify = std::sync::Arc<dyn Fn() + Send + Sync>;

/// 内置 AI 工具的显示顺序；其余已登记的工具（含 shell）排在后面。
pub const AI_TOOLS: [&str; 4] = ["claude", "codex", "agy", "codebuddy"];

/// 把工具名按“AI 工具在前、shell 最后”排序，供界面的工具选择使用。
pub fn order_tools(mut names: Vec<String>) -> Vec<String> {
    let rank = |n: &str| {
        AI_TOOLS
            .iter()
            .position(|a| *a == n)
            .unwrap_or(if n == "shell" { 100 } else { 50 })
    };
    names.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai_tools_come_first_and_shell_last() {
        let v = order_tools(vec![
            "shell".into(),
            "zsh2".into(),
            "codex".into(),
            "agy".into(),
            "claude".into(),
            "codebuddy".into(),
        ]);
        assert_eq!(v, ["claude", "codex", "agy", "codebuddy", "zsh2", "shell"]);
    }
}
