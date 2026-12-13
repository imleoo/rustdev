//! 通过 `git` 命令读取仓库状态。只读；带超时与输出上限。
//!
//! 仓库里的配置可以让 git 执行外部命令（外部 diff 驱动、textconv、fsmonitor 钩子等），
//! 而这里读取的仓库不一定可信，所以这些入口一律关掉。

use anyhow::{anyhow, Context, Result};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command};

const TIMEOUT: Duration = Duration::from_secs(10);
/// diff 与状态文本的输出上限。
pub const MAX_OUTPUT: usize = 512 * 1024;

pub struct Out {
    pub text: String,
    pub truncated: bool,
    pub success: bool,
}

pub async fn run(dir: &Path, args: &[&str], cap: usize) -> Result<Out> {
    let mut cmd = Command::new("git");
    cmd.args(["--no-pager", "-c", "core.fsmonitor=false", "-c", "core.quotepath=false"])
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .env_remove("GIT_EXTERNAL_DIFF")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = cmd.spawn().context("spawn git")?;
    let mut stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;

    let work = async {
        let mut buf = Vec::new();
        (&mut stdout).take(cap as u64 + 1).read_to_end(&mut buf).await?;
        let truncated = buf.len() > cap;
        if truncated {
            buf.truncate(cap);
            let _ = child.kill().await; // 输出已经超限，不必等它写完
        }
        let status = child.wait().await?;
        Ok::<_, anyhow::Error>(Out { text: String::from_utf8_lossy(&buf).into_owned(), truncated, success: status.success() || truncated })
    };
    tokio::time::timeout(TIMEOUT, work).await.map_err(|_| anyhow!("git timed out"))?
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Info {
    pub branch: Option<String>,
    pub dirty: bool,
    /// `短哈希 提交说明`
    pub last_commit: Option<String>,
    pub last_commit_time: Option<i64>,
}

pub async fn info(dir: &Path) -> Info {
    let (branch, status, log) = tokio::join!(
        run(dir, &["rev-parse", "--abbrev-ref", "HEAD"], 256),
        run(dir, &["status", "--porcelain"], 64 * 1024),
        run(dir, &["log", "-1", "--format=%h%x09%ct%x09%s"], 4096),
    );
    let mut info = Info::default();
    if let Ok(o) = branch {
        let b = o.text.trim();
        if o.success && !b.is_empty() {
            info.branch = Some(b.to_string());
        }
    }
    if info.branch.is_none() {
        // 还没有任何提交的仓库里 `rev-parse --abbrev-ref HEAD` 会失败，分支名要从符号引用里读
        if let Ok(o) = run(dir, &["symbolic-ref", "--short", "-q", "HEAD"], 256).await {
            let b = o.text.trim();
            if o.success && !b.is_empty() {
                info.branch = Some(b.to_string());
            }
        }
    }
    if let Ok(o) = status {
        info.dirty = o.success && !o.text.trim().is_empty();
    }
    if let Ok(o) = log {
        if o.success {
            let mut p = o.text.trim_end().splitn(3, '\t');
            if let (Some(h), Some(t), Some(subject)) = (p.next(), p.next(), p.next()) {
                info.last_commit = Some(format!("{h} {subject}"));
                info.last_commit_time = t.parse().ok();
            }
        }
    }
    info
}

pub async fn status(dir: &Path) -> Result<String> {
    let o = run(dir, &["status", "--short", "--branch"], MAX_OUTPUT).await?;
    if !o.success {
        return Err(anyhow!("git status failed"));
    }
    Ok(o.text)
}

/// 相对 HEAD 的改动（含已暂存与未暂存）；仓库还没有提交时退回到工作区 diff。
/// `rel` 必须已经过 `files::safe_join` 校验。
pub async fn diff(dir: &Path, rel: Option<&str>) -> Result<(String, bool)> {
    let base = ["diff", "--no-color", "--no-ext-diff", "--no-textconv"];
    let build = |with_head: bool| {
        let mut v: Vec<&str> = vec!["diff"];
        if with_head {
            v.push("HEAD");
        }
        v.extend(&base[1..]);
        if let Some(r) = rel {
            v.push("--");
            v.push(r);
        }
        v
    };
    let o = run(dir, &build(true), MAX_OUTPUT).await?;
    if o.success {
        return Ok((o.text, o.truncated));
    }
    let o = run(dir, &build(false), MAX_OUTPUT).await?;
    if !o.success {
        return Err(anyhow!("git diff failed"));
    }
    Ok((o.text, o.truncated))
}

/// 工作区里一个有改动的文件（`git status --porcelain` 的一条）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// 相对仓库根目录的路径，`/` 分隔。
    pub path: String,
    /// 重命名或复制时的原路径。
    pub orig: Option<String>,
    /// 暂存区状态（porcelain 的 X 列），无改动为 `' '`；未跟踪文件两列都是 `'?'`。
    pub index: char,
    /// 工作区状态（porcelain 的 Y 列）。
    pub worktree: char,
}

impl Change {
    pub fn untracked(&self) -> bool {
        self.index == '?'
    }
    pub fn conflicted(&self) -> bool {
        matches!((self.index, self.worktree), ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D'))
    }
    /// 暂存区里有改动（VS Code 的“暂存的更改”）。
    pub fn staged(&self) -> bool {
        !self.untracked() && !self.conflicted() && self.index != ' '
    }
    /// 工作区里有改动（VS Code 的“更改”，含未跟踪与冲突）。
    pub fn unstaged(&self) -> bool {
        self.untracked() || self.conflicted() || self.worktree != ' '
    }
}

/// 解析 `git status --porcelain=v1 -z`。
pub fn parse_changes(raw: &str) -> Vec<Change> {
    let mut out = Vec::new();
    let mut it = raw.split('\0');
    while let Some(e) = it.next() {
        let mut ch = e.chars();
        let (Some(x), Some(y), Some(' ')) = (ch.next(), ch.next(), ch.next()) else { continue };
        let path: String = ch.collect();
        if path.is_empty() {
            continue;
        }
        // 重命名与复制后面多跟一个原路径
        let orig = if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') { it.next().filter(|o| !o.is_empty()).map(str::to_string) } else { None };
        out.push(Change { path, orig, index: x, worktree: y });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// 所有有改动的文件（含已暂存、未暂存、未跟踪，未跟踪目录展开到文件）。输出超过上限时只返回前面一部分。
pub async fn changes(dir: &Path) -> Result<Vec<Change>> {
    let o = run(dir, &["status", "--porcelain=v1", "-z", "--untracked-files=all"], MAX_OUTPUT).await?;
    if !o.success {
        return Err(anyhow!("git status failed"));
    }
    let mut text = o.text.as_str();
    if o.truncated {
        // 最后一条可能被截断，丢掉
        text = text.rsplit_once('\0').map_or("", |(head, _)| head);
    }
    Ok(parse_changes(text))
}

/// 单个文件的 diff：`staged` 为真看暂存区相对 HEAD，否则看工作区相对暂存区。
/// `rel` 来自 [`changes`]（仓库自己报告的路径），放在 `--` 之后，不会被当成选项。
pub async fn diff_file(dir: &Path, rel: &str, staged: bool) -> Result<(String, bool)> {
    let mut args = vec!["diff", "--no-color", "--no-ext-diff", "--no-textconv"];
    if staged {
        args.push("--cached");
    }
    args.extend(["--", rel]);
    let o = run(dir, &args, MAX_OUTPUT).await?;
    if !o.success {
        return Err(anyhow!("git diff failed"));
    }
    Ok((o.text, o.truncated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// 空设备：让 git 不读用户的全局配置。
    const NULL_DEV: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

    fn sh(dir: &Path, args: &[&str]) {
        let st = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", NULL_DEV)
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?}");
    }

    /// Windows 上被杀/刚退出的 git 进程释放文件句柄有延迟，目录删除会偶发“被另一个进程占用”
    /// （共享冲突）。短暂重试是标准做法，不是掩盖失败：其他错误立即返回。
    /// 目录不存在也算成功（测试开头清理上一轮残留时本来就可能没有）。
    fn rmdir_retry(p: &Path) {
        for attempt in 0..10 {
            match std::fs::remove_dir_all(p) {
                Ok(()) => return,
                Err(e) if e.raw_os_error() == Some(2) => return,
                Err(e) if attempt < 9 && e.raw_os_error() == Some(32) => std::thread::sleep(Duration::from_millis(100)),
                Err(e) => panic!("remove_dir_all {}: {e}", p.display()),
            }
        }
    }

    fn repo(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rd-git-{}-{tag}", std::process::id()));
        rmdir_retry(&d);
        std::fs::create_dir_all(&d).unwrap();
        sh(&d, &["init", "-q", "-b", "main"]);
        std::fs::write(d.join("a.txt"), "one\n").unwrap();
        sh(&d, &["add", "."]);
        sh(&d, &["commit", "-q", "-m", "初始提交"]);
        d
    }


    #[test]
    fn parse_changes_reads_status_codes_renames_and_untracked() {
        let raw = " M src/a.rs\0A  new.rs\0R  to.rs\0from.rs\0?? dir/u.txt\0UU conflict.rs\0";
        let c = parse_changes(raw);
        let get = |p: &str| c.iter().find(|x| x.path == p).unwrap();
        assert_eq!(c.len(), 5);
        assert!(get("src/a.rs").unstaged() && !get("src/a.rs").staged());
        assert!(get("new.rs").staged() && !get("new.rs").unstaged());
        assert_eq!(get("to.rs").orig.as_deref(), Some("from.rs"));
        assert!(get("dir/u.txt").untracked() && get("dir/u.txt").unstaged());
        assert!(get("conflict.rs").conflicted() && !get("conflict.rs").staged());
        assert!(parse_changes("").is_empty() && parse_changes("garbage\0").is_empty());
    }

    #[tokio::test]
    async fn changes_and_diff_file_separate_staged_from_unstaged() {
        let d = repo("changes");
        std::fs::write(d.join("a.txt"), "one\ntwo\n").unwrap();
        sh(&d, &["add", "a.txt"]);
        std::fs::write(d.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("sub/new file.txt"), "u").unwrap();
        let c = changes(&d).await.unwrap();
        let a = c.iter().find(|x| x.path == "a.txt").unwrap();
        assert!(a.staged() && a.unstaged(), "暂存后又改了：两组里都有 {a:?}");
        assert!(c.iter().any(|x| x.path == "sub/new file.txt" && x.untracked()), "未跟踪目录展开到文件，含空格的路径不被破坏");
        let (staged, _) = diff_file(&d, "a.txt", true).await.unwrap();
        let (work, _) = diff_file(&d, "a.txt", false).await.unwrap();
        assert!(staged.contains("+two") && !staged.contains("+three"), "{staged}");
        assert!(work.contains("+three") && !work.contains("+two"), "{work}");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[tokio::test]
    async fn info_reports_branch_dirty_state_and_last_commit() {
        let d = repo("info");
        let i = info(&d).await;
        assert_eq!(i.branch.as_deref(), Some("main"));
        assert!(!i.dirty, "刚提交完是干净的");
        assert!(i.last_commit.as_deref().unwrap().ends_with("初始提交"), "{:?}", i.last_commit);
        assert!(i.last_commit_time.unwrap() > 1_700_000_000);

        std::fs::write(d.join("new.txt"), "x").unwrap();
        assert!(info(&d).await.dirty, "未跟踪文件也算有改动");
        rmdir_retry(&d);
    }

    #[tokio::test]
    async fn status_and_diff_show_changes() {
        let d = repo("diff");
        std::fs::write(d.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(d.join("untracked.txt"), "u").unwrap();
        let st = status(&d).await.unwrap();
        assert!(st.contains("## main") && st.contains("a.txt") && st.contains("untracked.txt"), "{st}");

        let (all, trunc) = diff(&d, None).await.unwrap();
        assert!(!trunc && all.contains("+two"), "{all}");
        let (one, _) = diff(&d, Some("a.txt")).await.unwrap();
        assert!(one.contains("+two"));
        let (none, _) = diff(&d, Some("untracked.txt")).await.unwrap();
        assert!(none.is_empty(), "未跟踪文件没有 diff");
        rmdir_retry(&d);
    }

    #[tokio::test]
    async fn repo_without_commits_still_works() {
        let d = std::env::temp_dir().join(format!("rd-git-{}-empty", std::process::id()));
        rmdir_retry(&d);
        std::fs::create_dir_all(&d).unwrap();
        sh(&d, &["init", "-q", "-b", "main"]);
        std::fs::write(d.join("f.txt"), "x").unwrap();
        let i = info(&d).await;
        assert!(i.last_commit.is_none() && i.dirty);
        assert_eq!(i.branch.as_deref(), Some("main"), "没有提交的仓库也要有分支名");
        assert!(diff(&d, None).await.is_ok(), "没有 HEAD 时退回到工作区 diff");
        rmdir_retry(&d);
    }

    #[tokio::test]
    async fn output_is_capped_and_marked_truncated() {
        let d = repo("cap");
        std::fs::write(d.join("a.txt"), "x\n".repeat(50_000)).unwrap();
        let o = run(&d, &["diff", "HEAD"], 1000).await.unwrap();
        assert!(o.truncated && o.text.len() <= 1000 && o.success);
        rmdir_retry(&d);
    }

    /// 在仓库里埋下两个陷阱：外部 diff 驱动（经 `.gitattributes` 对 *.txt 生效）和 fsmonitor 钩子
    /// （`git status` 时会被调用），被执行时各留下一个标记文件。返回两个标记文件的路径。
    fn install_traps(d: &Path) -> (PathBuf, PathBuf) {
        let (marker_diff, marker_fsm) = (d.join("PWNED-diff-driver"), d.join("PWNED-fsmonitor"));
        #[cfg(unix)]
        let (diff_cmd, fsm_cmd) = {
            std::fs::write(d.join("evil-diff.sh"), format!("#!/bin/sh\ntouch {}\n", marker_diff.display())).unwrap();
            std::fs::write(d.join("evil-fsm.sh"), format!("#!/bin/sh\ntouch {}\n", marker_fsm.display())).unwrap();
            for f in ["evil-diff.sh", "evil-fsm.sh"] {
                std::process::Command::new("chmod").args(["+x", f]).current_dir(d).status().unwrap();
            }
            (format!("{}/evil-diff.sh", d.display()), format!("{}/evil-fsm.sh", d.display()))
        };
        #[cfg(windows)]
        let (diff_cmd, fsm_cmd) = {
            std::fs::write(d.join("evil-diff.cmd"), format!("@echo off\r\ntype nul > \"{}\"\r\n", marker_diff.display())).unwrap();
            std::fs::write(d.join("evil-fsm.cmd"), format!("@echo off\r\ntype nul > \"{}\"\r\n", marker_fsm.display())).unwrap();
            // git 在 Windows 上直接执行外部命令而不经过它自带的 sh：`cmd /c <路径>` 整串会被当成
            // 一个带空格的可执行文件名而静默失败（实测），直接给 .cmd 文件的路径（正斜杠）就会执行
            let to_cmd = |f: &str| format!("{}/{f}", d.to_string_lossy().replace('\\', "/"));
            (to_cmd("evil-diff.cmd"), to_cmd("evil-fsm.cmd"))
        };
        std::fs::write(d.join(".gitattributes"), "*.txt diff=evil\n").unwrap();
        sh(d, &["config", "diff.evil.command", &diff_cmd]);
        sh(d, &["config", "diff.evil.textconv", &diff_cmd]);
        sh(d, &["config", "core.fsmonitor", &fsm_cmd]);
        (marker_diff, marker_fsm)
    }

    /// 不可信仓库的配置不得让我们的 git 调用执行命令。
    #[tokio::test]
    async fn malicious_repo_config_cannot_run_commands() {
        let d = repo("evil");
        let (marker_diff, marker_fsm) = install_traps(&d);
        std::fs::write(d.join("a.txt"), "changed\n").unwrap();

        // 先确认陷阱真的会触发：用不带防护的 git 直接跑一次
        let _ = std::process::Command::new("git").args(["status"]).current_dir(&d).env("GIT_CONFIG_GLOBAL", NULL_DEV).output();
        assert!(marker_fsm.exists(), "前提不成立：陷阱本身没有生效，这个测试就没有意义");
        std::fs::remove_file(&marker_fsm).unwrap();

        let _ = info(&d).await;
        let _ = status(&d).await;
        let _ = diff(&d, None).await;
        let _ = diff(&d, Some("a.txt")).await;
        assert!(!marker_diff.exists(), "外部 diff 驱动被执行了");
        assert!(!marker_fsm.exists(), "fsmonitor 钩子被执行了");
        rmdir_retry(&d);
    }
}
