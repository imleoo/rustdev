//! 宿主机发给客户端的提示：宿主机只给出消息码和参数，由显示它的一端按自己的语言生成文字。
//!
//! 编码成普通字符串（`\u{2}码\u{1f}参数…\u{3}`），所以能照常经过 `anyhow` 的上下文链和协议里的 `String` 字段，
//! 参数里也可以再嵌一条消息。

macro_rules! catalog {
    ($($code:ident => $zh:literal, $en:literal;)+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Code {
            $($code,)+
        }

        const CATALOG: &[(Code, &str, &str, &str)] = &[
            $((Code::$code, stringify!($code), $zh, $en),)+
        ];
    };
}

catalog! {
    NotADirectory => "不是目录：{0}", "Not a folder: {0}";
    NeedAbsolutePath => "需要绝对路径：{0}", "An absolute path is required: {0}";
    DirUnavailable => "目录不存在或无法访问：{0}", "Folder does not exist or cannot be accessed: {0}";
    DirUnreadable => "无法读取目录：{0}", "Cannot read the folder: {0}";
    BadDirName => "目录名不合法：不能为空，不能含 / \\ 或控制字符，也不能是 . 和 ..", "Invalid folder name: it cannot be empty, contain / \\ or control characters, or be . or ..";
    NameExists => "已存在同名的文件或目录：{0}", "A file or folder with that name already exists: {0}";
    CreateDirFailed => "无法创建目录 {0}：{1}", "Cannot create folder {0}: {1}";
    GitNotRunnable => "无法运行 git", "Cannot run git";
    GitInitFailed => "git init 失败：{0}", "git init failed: {0}";
    CloneBadSource => "不认识的仓库地址：请填 owner/name 或 https / ssh 地址", "Unrecognized repository address: use owner/name or an https / ssh URL";
    CloneFailed => "克隆失败：{0}", "Clone failed: {0}";
    CloneBusy => "宿主机上正在进行的克隆太多，请稍后再试", "Too many clones are running on the host; try again later";
    GhMissing => "宿主机没有安装 GitHub CLI（gh），无法列出仓库；仍可直接填写仓库地址", "GitHub CLI (gh) is not installed on the host, so repositories cannot be listed; you can still enter an address";
    GhNotLoggedIn => "宿主机还没有登录 GitHub：在宿主机的 shell 会话里运行 gh auth login，然后重试", "The host is not signed in to GitHub: run gh auth login in a shell session on the host, then retry";
    GhFailed => "读取 GitHub 仓库失败：{0}", "Cannot read GitHub repositories: {0}";
    TakeGone => "进程已退出、已被替换，或不是可接管的工具", "the process has exited, was replaced, or is not a tool that can be taken over";
    TakeInProgress => "这个进程正在被另一个客户端接管", "another client is taking over this process";
    TakeChanged => "这个进程现在对应的是 {0} 在 {1} 的会话 {2}，和你确认的不一样；没有动原进程，请刷新列表后重新确认", "this process now holds session {2} of {0} in {1}, not the one you confirmed; it was left untouched, refresh the list and confirm again";
    TakeNone => "（无）", "(none)";
    TakeNoSession => "无法确定要恢复的会话", "cannot determine which session to resume";
    TakeUnsupported => "这个工具暂不支持接管", "this tool cannot be taken over yet";
    TakeUnconfirmed => "会话是推测出来的，需要确认后再接管", "the session was guessed; confirm it before taking over";
    TakeWorking => "正在工作", " is working";
    TakeStateUnknown => "状态未知", "'s state is unknown";
    TakeBusy => "原进程{0}，现在结束会丢失进行中的内容；确认要接管请带上 force", "the original process{0}; ending it now loses work in progress. Pass force to take over anyway";
    TakeCwdMissing => "原工作目录 {0} 已不存在", "the original folder {0} no longer exists";
    TakeShutdownUntouched => "宿主机正在关闭，没有动原进程", "the host is shutting down; the original process was left untouched";
    TakeShutdownKilled => "原进程已结束，宿主机正在关闭所以没有启动新会话。可手动执行 `{0} {1}` 继续该对话", "the original process ended but the host is shutting down, so no new session was started. Run `{0} {1}` to continue the conversation";
    TakeRestartFailed => "原进程已结束，但重新启动失败：{0}。可在宿主机上手动执行 `{1} {2}` 继续该对话", "The original process ended but restarting failed: {0}. Run `{1} {2}` on the host to continue the conversation";
    TakeKillFailed => "无法结束原进程：{0}", "Cannot end the original process: {0}";
    TakeExitUnconfirmed => "没能确认原进程是否已经退出", "Could not confirm that the original process exited";
    TakeStillRunning => "原进程没有退出", "The original process did not exit";
    TakeTimeout => "{0}（{1} 秒内），未恢复会话，也没有强制结束它", "{0} (within {1}s); the session was not resumed and the process was not force-killed";
    ProcessReplaced => "进程已不存在或已被替换", "The process no longer exists or was replaced";
    EntryReplaced => "{0} 在你确认之后被换成了另一个对象，没有删除；请重新确认", "{0} was replaced by something else after you confirmed; nothing was deleted, confirm again";
    FmtUnsupported => "没有适用于这类文件的格式化器：{0}", "No formatter for this file type: {0}";
    FmtMissing => "文件所在的机器上没有找到格式化器 {0}，请先安装", "{0} was not found on the machine that holds the file; install it first";
    FmtFailed => "{0} 格式化失败：{1}", "{0} failed: {1}";
    FmtTimeout => "{0} 超过 {1} 秒没有结束，已中止", "{0} did not finish within {1}s and was stopped";
    FmtTooBig => "内容超过 1 MB，不能格式化", "Over 1 MB; not formatted";
    FmtEmpty => "{0} 没有输出任何内容，未改动", "{0} produced no output; nothing was changed";
    GitTimeout => "git 超过 {0} 秒没有结束，已中止", "git did not finish within {0}s and was stopped";
    GitFailed => "git {0} 失败", "git {0} failed";
    EmptyCommitMessage => "提交说明不能为空", "The commit message cannot be empty";
    WordBranch => "分支", "the branch";
    WordIndex => "暂存区", "the staging area";
    ChangedWhileCommitting => "写提交说明期间{0}被别处改了，没有提交；请重新检查已暂存的内容后再提交", "{0} changed elsewhere while you wrote the message; nothing was committed. Review the staged changes and commit again";
    NoSuchRemote => "远端 {0} 不存在", "Remote {0} does not exist";
    TooManyPushUrls => "远端 {0} 的推送地址列表太长（超过 {1} KiB），不能逐个确认", "Remote {0} has a push URL list longer than {1} KiB and cannot be confirmed one by one";
    PushUrlNotUtf8 => "远端 {0} 的推送地址不是有效的 UTF-8", "The push URL of remote {0} is not valid UTF-8";
    EmptyPushUrl => "远端 {0} 的推送地址是空的，不知道该推到哪里", "The push URL of remote {0} is empty";
    DetachedHead => "当前不在任何分支上（detached HEAD），不能推送", "Not on any branch (detached HEAD); cannot push";
    NoBranchRemote => "找不到分支 {0} 的远端", "No remote found for branch {0}";
    NoRemote => "没有配置远端：先 `git remote add origin <地址>`", "No remote configured: run `git remote add origin <url>` first";
    BranchSwitched => "当前分支已经不是 {0}，请重新推送", "The current branch is no longer {0}; push again";
    BranchMoved => "分支 {0} 上有了新的提交（确认的是 {1}），请重新推送", "Branch {0} has new commits (you confirmed {1}); push again";
    PushUrlChanged => "远端 {0} 的推送地址已经变了，请重新推送确认地址", "The push URL of remote {0} changed; push again to confirm it";
    SessionKillFailedHint => "会话 #{0} 没能结束：{1}。它仍显示为运行中，可以再次结束；若提示无法再按进程组结束，要在系统里手动处理", "Session #{0} could not be ended: {1}. It still shows as running and can be ended again; if it can no longer be ended by process group, handle it manually on the host";
    ProjectDirtyOnHost => "这个项目在宿主机上有未保存的修改，请先在宿主机上保存或放弃", "This project has unsaved edits on the host; save or discard them there first";
    SessionKillFailed => "会话 #{0} 没能结束：{1}", "Session #{0} could not be ended: {1}";
    SessionKillSlow => "会话 #{0} 等了 {1} 秒还没有结束", "Session #{0} is still running after {1}s";
}

const START: char = '\u{2}';
const SEP: char = '\u{1f}';
const END: char = '\u{3}';

pub fn encode(code: Code, args: &[&dyn std::fmt::Display]) -> String {
    let name = CATALOG[code as usize].1;
    let mut out = format!("{START}{name}");
    for a in args {
        out.push(SEP);
        out.push_str(&a.to_string());
    }
    out.push(END);
    out
}

/// 生成一条待渲染的消息：`msg!(NotADirectory, path)`。
#[macro_export]
macro_rules! msg {
    ($code:ident $(, $arg:expr)* $(,)?) => {
        $crate::msg::encode($crate::msg::Code::$code, &[$(&$arg),*])
    };
}

/// 把文字里的所有消息换成指定语言；其余内容原样保留，认不出或不完整的消息也原样保留。
pub fn render(text: &str, zh: bool) -> String {
    let Some(start) = text.find(START) else {
        return text.to_string();
    };
    // 找到和它配对的结束符（参数里可能嵌着消息）
    let mut depth = 0usize;
    let mut args_at = vec![];
    let mut end = None;
    for (i, c) in text[start..].char_indices() {
        match c {
            START => depth += 1,
            SEP if depth == 1 => args_at.push(start + i),
            END => {
                depth -= 1;
                if depth == 0 {
                    end = Some(start + i);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(end) = end else {
        return text.to_string();
    };
    let name = &text[start + 1..*args_at.first().unwrap_or(&end)];
    let body = match CATALOG.iter().find(|c| c.1 == name) {
        Some(&(_, _, zh_text, en_text)) => {
            let mut out = if zh { zh_text } else { en_text }.to_string();
            let mut bounds = args_at.clone();
            bounds.push(end);
            // 倒着替换，`{1}` 的内容里即使含 `{0}` 也不会被二次替换
            let args: Vec<String> = bounds
                .windows(2)
                .map(|w| render(&text[w[0] + 1..w[1]], zh))
                .collect();
            let mut filled = String::new();
            while let Some(open) = out.find('{') {
                let tail = &out[open + 1..];
                let index = tail
                    .find('}')
                    .and_then(|close| Some((tail[..close].parse::<usize>().ok()?, close)));
                match index.and_then(|(i, close)| Some((args.get(i)?, close))) {
                    Some((arg, close)) => {
                        filled.push_str(&out[..open]);
                        filled.push_str(arg);
                        out.drain(..open + close + 2);
                    }
                    None => {
                        filled.push_str(&out[..open + 1]);
                        out.drain(..open + 1);
                    }
                }
            }
            filled + &out
        }
        None => text[start..=end].to_string(),
    };
    format!("{}{body}{}", &text[..start], render(&text[end + 1..], zh))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_in_the_language_of_the_reader() {
        let m = crate::msg!(CreateDirFailed, "a{1}", "denied");
        assert_eq!(render(&m, false), "Cannot create folder a{1}: denied");
        assert!(render(&m, true).contains("a{1}"));
    }

    #[test]
    fn renders_nested_messages_inside_surrounding_text() {
        let m = format!(
            "busy: {}: os error",
            crate::msg!(TakeBusy, crate::msg!(TakeWorking))
        );
        let en = render(&m, false);
        assert!(
            en.starts_with("busy: the original process is working;"),
            "{en}"
        );
        assert!(en.ends_with(": os error"), "{en}");
        assert!(!render(&m, true).contains(START));
    }

    #[test]
    fn a_client_localizes_what_the_host_sent() {
        use crate::proto::{HostMsg, ProjectResult};
        let sent = crate::msg!(EmptyCommitMessage);
        let got = HostMsg::ProjectReply {
            id: 1,
            result: ProjectResult::Failed(sent.clone()),
        };
        assert_eq!(
            got.localize(false),
            HostMsg::ProjectReply {
                id: 1,
                result: ProjectResult::Failed("The commit message cannot be empty".into()),
            }
        );
        assert_eq!(
            HostMsg::Error(sent).localize(true),
            HostMsg::Error("提交说明不能为空".into())
        );
    }

    #[test]
    fn plain_and_broken_text_is_left_alone() {
        for s in ["", "plain {0}", "\u{2}NotACode\u{3}", "\u{2}NotADirectory"] {
            assert_eq!(render(s, false), s);
        }
    }

    #[test]
    fn every_entry_has_the_same_placeholders_in_both_languages() {
        for (i, (code, name, zh, en)) in CATALOG.iter().enumerate() {
            assert_eq!(*code as usize, i);
            for n in 0..4 {
                let p = format!("{{{n}}}");
                assert_eq!(zh.contains(&p), en.contains(&p), "{name} {p}");
            }
        }
    }
}
