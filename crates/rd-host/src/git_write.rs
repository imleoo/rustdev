//! 本机界面的 Git 写操作：暂存、取消暂存、提交、推送。
//!
//! **只给本机界面用**，不接到手机协议上（手机侧的 git 只读，见 `crate::git`）。
//! 和只读那套相反：这里的 git 要按用户本来的配置运行，仓库里的钩子（pre-commit 等）会照常执行——
//! 这是用户自己点的提交。不加 `--no-verify`，不支持强制推送，凭据只沿用本机已有的 SSH 密钥和凭据助手，
//! 绝不弹出需要键盘输入的认证提示（会卡住界面）。

use anyhow::{anyhow, bail, Context, Result};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command};

const TIMEOUT: Duration = Duration::from_secs(120);
const OUTPUT_CAP: usize = 64 * 1024;

#[derive(Debug)]
pub struct Out {
    pub ok: bool,
    /// stdout 与 stderr 合在一起，git 的提示和报错都在这里
    pub text: String,
}

async fn config(dir: &Path, key: &str) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.args(["config", "--get", key])
        .current_dir(dir)
        .stdin(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let o = cmd.output().await.ok()?;
    let v = String::from_utf8_lossy(&o.stdout).trim().to_string();
    (o.status.success() && !v.is_empty()).then_some(v)
}

/// 找到可用的 ssh 并返回带 BatchMode 的 GIT_SSH_COMMAND；PATH 没有时（Windows Git for Windows 自带 ssh）尝试从 `git --exec-path` 推导。
fn ssh_command() -> Option<&'static str> {
    static CACHE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let s = CACHE.get_or_init(|| {
        let in_path = |name: &str| {
            let exe = if cfg!(windows) {
                format!("{name}.exe")
            } else {
                name.to_string()
            };
            std::env::var_os("PATH")
                .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(&exe).is_file()))
        };
        if in_path("ssh") {
            return "ssh -o BatchMode=yes".to_string();
        }
        #[cfg(windows)]
        {
            // git --exec-path 类似 C:\Program Files\Git\mingw64\libexec\git-core；自带的 ssh.exe 在 Git\usr\bin 或 Git\bin
            if let Ok(o) = std::process::Command::new("git")
                .args(["--exec-path"])
                .output()
            {
                if o.status.success() {
                    let exec = String::from_utf8_lossy(&o.stdout).trim().to_string();
                    for anc in Path::new(&exec).ancestors() {
                        for sub in ["usr/bin", "bin"] {
                            let candidate = anc.join(sub).join("ssh.exe");
                            if candidate.is_file() {
                                return format!("\"{}\" -o BatchMode=yes", candidate.display());
                            }
                        }
                    }
                }
            }
        }
        String::new()
    });
    (!s.is_empty()).then_some(s.as_str())
}

pub async fn run(dir: &Path, args: &[&str], stdin: Option<&str>) -> Result<Out> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .kill_on_drop(true);
    // ssh 要输入口令或确认主机指纹时直接失败，不去抢终端；用户自己配了 core.sshCommand / GIT_SSH_COMMAND 就不动。
    // 找不到 ssh 时不设 GIT_SSH_COMMAND（HTTPS 仍可用，ssh 推送由 git 报出原始错误）。
    if std::env::var_os("GIT_SSH_COMMAND").is_none()
        && config(dir, "core.sshCommand").await.is_none()
    {
        if let Some(ssh) = ssh_command() {
            cmd.env("GIT_SSH_COMMAND", ssh);
        }
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = cmd.spawn().context("spawn git")?;
    if let (Some(text), Some(mut si)) = (stdin, child.stdin.take()) {
        si.write_all(text.as_bytes()).await.context("write stdin")?;
    }
    let out = tokio::time::timeout(TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| anyhow!("{}", rd_core::msg!(GitTimeout, TIMEOUT.as_secs())))?
        .context("wait git")?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    let err = String::from_utf8_lossy(&out.stderr);
    if !err.trim().is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&err);
    }
    if text.len() > OUTPUT_CAP {
        let mut end = OUTPUT_CAP;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n…");
    }
    Ok(Out {
        ok: out.status.success(),
        text: text.trim_end().to_string(),
    })
}

async fn run_ok(dir: &Path, args: &[&str]) -> Result<String> {
    let o = run(dir, args, None).await?;
    if !o.ok {
        bail!(
            "{}",
            if o.text.is_empty() {
                rd_core::msg!(GitFailed, args.first().copied().unwrap_or(""))
            } else {
                o.text
            }
        );
    }
    Ok(o.text)
}

/// 暂存：新增、修改、删除都算（重命名要把新旧路径都带上）。
/// 路径按**字面**匹配（`--literal-pathspecs`）：文件名里可以有 `*` `[]` `?`，不加它们会被当成通配符，一次选中别的文件。
pub async fn stage(dir: &Path, paths: &[String]) -> Result<Out> {
    let mut args = vec!["--literal-pathspecs", "add", "-A", "--"];
    args.extend(paths.iter().map(String::as_str));
    run(dir, &args, None).await
}

/// 取消暂存。用 `reset` 而不是 `restore --staged`：还没有任何提交的仓库里前者也能用。
pub async fn unstage(dir: &Path, paths: &[String]) -> Result<Out> {
    let mut args = vec!["--literal-pathspecs", "reset", "-q", "--"];
    args.extend(paths.iter().map(String::as_str));
    run(dir, &args, None).await
}

/// 全部暂存：只限项目所在的子目录（`git reset` 不带路径会重置整个仓库的暂存区，包括项目之外的文件）。
pub async fn stage_all(dir: &Path) -> Result<Out> {
    run(dir, &["--literal-pathspecs", "add", "-A", "--", "."], None).await
}

pub async fn unstage_all(dir: &Path) -> Result<Out> {
    run(
        dir,
        &["--literal-pathspecs", "reset", "-q", "--", "."],
        None,
    )
    .await
}

/// 提交已暂存的内容。说明从标准输入给，避免参数长度与引号问题；钩子照常执行，它们的输出会原样返回。
pub async fn commit(dir: &Path, message: &str) -> Result<Out> {
    let msg = message.trim();
    if msg.is_empty() {
        bail!("{}", rd_core::msg!(EmptyCommitMessage));
    }
    run(dir, &["commit", "-F", "-"], Some(&format!("{msg}\n"))).await
}

pub use rd_core::proto::CommitBase;

pub async fn commit_base(dir: &Path) -> Result<CommitBase> {
    let head = run(dir, &["rev-parse", "--verify", "-q", "HEAD"], None).await?;
    let head = if head.ok {
        head.text.trim().to_string()
    } else {
        String::new()
    };
    let branch = run(dir, &["symbolic-ref", "-q", "--short", "HEAD"], None).await?;
    let branch = if branch.ok {
        branch.text.trim().to_string()
    } else {
        String::new()
    };
    let tree = run_ok(dir, &["write-tree"]).await?.trim().to_string();
    Ok(CommitBase { head, branch, tree })
}

/// 只提交用户确认时看到的那份暂存内容：状态变了就拒绝，什么都不提交。
/// 检查和 `git commit` 之间仍有毫秒级窗口（要求外部工具恰好卡在这一刻改仓库）；窗口内的改动没有办法由我们挡住。
pub async fn commit_expecting(dir: &Path, message: &str, expect: &CommitBase) -> Result<Out> {
    let now = commit_base(dir).await?;
    if now != *expect {
        let what = if now.branch != expect.branch {
            rd_core::msg!(WordBranch)
        } else if now.head != expect.head {
            "HEAD".to_string()
        } else {
            rd_core::msg!(WordIndex)
        };
        bail!("{}", rd_core::msg!(ChangedWhileCommitting, what));
    }
    commit(dir, message).await
}

/// 推送前给用户确认的内容：推哪个分支、到哪、多少个提交。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushPlan {
    pub branch: String,
    pub remote: String,
    /// 远端分支名（不含 `refs/heads/`）
    pub remote_branch: String,
    /// 本地分支还没有上游，推送时会顺带建立
    pub new_upstream: bool,
    pub ahead: usize,
    /// 将要推送的提交（`短哈希 说明`），最多 8 条
    pub commits: Vec<String>,
    /// 远端地址，已去掉内嵌的用户名口令；这是**实际会推送到的**地址（独立的 `pushurl` 优先于 `url`），多个地址用逗号分隔
    pub url: String,
    /// 确认的是哪个提交：完整的提交号。推送时 HEAD 已经不是它（确认之后分支上又多了提交）就拒绝，推的也是它而不是“当时的 HEAD”
    pub head: String,
    /// 实际推送地址的原文（含口令，不用于显示），推送前再取一次对比
    push_urls: Vec<String>,
}

impl PushPlan {
    /// 远程宿主机发来的推送预览：只用于显示。真正的计划（含推送地址）留在宿主机上，这份本身推不出去。
    pub fn preview_only(p: rd_core::proto::PushPreview) -> Self {
        Self {
            branch: p.branch,
            remote: p.remote,
            remote_branch: p.remote_branch,
            new_upstream: p.new_upstream,
            ahead: p.ahead as usize,
            commits: p.commits,
            url: p.url,
            head: String::new(),
            push_urls: Vec::new(),
        }
    }
}

/// `git remote get-url --push --all <remote>`：真正会推送到的地址列表。
async fn push_urls(dir: &Path, remote: &str) -> Result<Vec<String>> {
    let mut cmd = Command::new("git");
    cmd.args(["remote", "get-url", "--push", "--all", remote])
        .current_dir(dir)
        .stdin(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let o = cmd.output().await.context("spawn git")?;
    if !o.status.success() {
        bail!("{}", rd_core::msg!(NoSuchRemote, remote));
    }
    if o.stdout.len() > OUTPUT_CAP {
        bail!(
            "{}",
            rd_core::msg!(TooManyPushUrls, remote, OUTPUT_CAP / 1024)
        );
    }
    let text = String::from_utf8(o.stdout)
        .map_err(|_| anyhow!("{}", rd_core::msg!(PushUrlNotUtf8, remote)))?;
    let urls: Vec<String> = text
        .strip_suffix('\n')
        .unwrap_or(&text)
        .split('\n')
        .map(str::to_string)
        .collect();
    if urls.iter().any(String::is_empty) {
        bail!("{}", rd_core::msg!(EmptyPushUrl, remote));
    }
    Ok(urls)
}

/// 去掉 `https://user:token@host/…` 里的认证信息，只用于显示。
pub fn mask_url(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let (auth_host, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
            let host = auth_host.rsplit_once('@').map_or(auth_host, |(_, h)| h);
            if path.is_empty() {
                format!("{scheme}://{host}")
            } else {
                format!("{scheme}://{host}/{path}")
            }
        }
        None => url.to_string(), // scp 形式 git@host:path 没有口令
    }
}

pub async fn push_plan(dir: &Path) -> Result<PushPlan> {
    let branch = run_ok(dir, &["symbolic-ref", "--short", "-q", "HEAD"])
        .await
        .map_err(|_| anyhow!("{}", rd_core::msg!(DetachedHead)))?;
    let upstream = run(
        dir,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
        None,
    )
    .await?;
    let (remote, remote_branch, new_upstream, range): (String, String, bool, Vec<String>) =
        if upstream.ok && !upstream.text.is_empty() {
            let remote = config(dir, &format!("branch.{branch}.remote"))
                .await
                .ok_or_else(|| anyhow!("{}", rd_core::msg!(NoBranchRemote, branch)))?;
            let merge = config(dir, &format!("branch.{branch}.merge"))
                .await
                .unwrap_or_else(|| format!("refs/heads/{branch}"));
            let rb = merge
                .strip_prefix("refs/heads/")
                .unwrap_or(&merge)
                .to_string();
            (remote, rb, false, vec![format!("{}..HEAD", upstream.text)])
        } else {
            let remotes = run_ok(dir, &["remote"]).await.unwrap_or_default();
            let list: Vec<&str> = remotes
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            let remote = config(dir, &format!("branch.{branch}.pushRemote"))
                .await
                .or(config(dir, "remote.pushDefault").await)
                .or_else(|| {
                    list.iter()
                        .find(|r| **r == "origin")
                        .or(list.first())
                        .map(|r| r.to_string())
                })
                .ok_or_else(|| anyhow!("{}", rd_core::msg!(NoRemote)))?;
            (
                remote.clone(),
                branch.clone(),
                true,
                vec!["HEAD".into(), "--not".into(), format!("--remotes={remote}")],
            )
        };
    let urls = push_urls(dir, &remote).await?;
    let url = urls
        .iter()
        .map(|u| mask_url(u))
        .collect::<Vec<_>>()
        .join(", ");
    let head = run_ok(dir, &["rev-parse", "HEAD"])
        .await?
        .trim()
        .to_string();
    let mut count_args: Vec<&str> = vec!["rev-list", "--count"];
    count_args.extend(range.iter().map(String::as_str));
    let ahead: usize = run_ok(dir, &count_args).await?.trim().parse().unwrap_or(0);
    let mut log_args: Vec<&str> = vec!["log", "--format=%h %s", "-n", "8"];
    log_args.extend(range.iter().map(String::as_str));
    let commits = run_ok(dir, &log_args)
        .await
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    Ok(PushPlan {
        branch,
        remote,
        remote_branch,
        new_upstream,
        ahead,
        commits,
        url,
        head,
        push_urls: urls,
    })
}

/// 按确认过的计划推送。核对当前分支、HEAD 与推送地址未变，不加 `--force`。
pub async fn push(dir: &Path, plan: &PushPlan) -> Result<Out> {
    let now = run_ok(dir, &["symbolic-ref", "--short", "-q", "HEAD"])
        .await
        .unwrap_or_default();
    if now != plan.branch {
        bail!("{}", rd_core::msg!(BranchSwitched, plan.branch));
    }
    let head_now = run_ok(dir, &["rev-parse", "HEAD"])
        .await
        .unwrap_or_default();
    if head_now.trim() != plan.head {
        bail!(
            "{}",
            rd_core::msg!(
                BranchMoved,
                plan.branch,
                plan.head.chars().take(8).collect::<String>()
            )
        );
    }
    if push_urls(dir, &plan.remote).await? != plan.push_urls {
        bail!("{}", rd_core::msg!(PushUrlChanged, plan.remote));
    }
    let refspec = format!(
        "refs/heads/{}:refs/heads/{}",
        plan.branch, plan.remote_branch
    );
    let mut args = vec!["push"];
    if plan.new_upstream {
        args.push("-u");
    }
    args.extend(["--", plan.remote.as_str(), refspec.as_str()]);
    run(dir, &args, None).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn sh(dir: &Path, args: &[&str]) -> String {
        let o = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .current_dir(dir)
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env(
                "GIT_CONFIG_SYSTEM",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rd-gw-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap()
    }

    // Git for Windows needs a regular drive path rather than a verbatim path.
    fn local_remote_path(path: &Path) -> String {
        let path = crate::simplified_path(path.to_path_buf());
        let path = path.to_str().unwrap();
        if cfg!(windows) {
            path.replace('\\', "/")
        } else {
            path.to_owned()
        }
    }

    /// 带本地配置的仓库：提交身份写进仓库配置，测试不依赖也不污染用户的全局配置。
    fn repo(tag: &str) -> PathBuf {
        let d = tmp(tag);
        sh(&d, &["init", "-q", "-b", "main"]);
        sh(&d, &["config", "user.name", "t"]);
        sh(&d, &["config", "user.email", "t@t"]);
        sh(&d, &["config", "commit.gpgsign", "false"]);
        d
    }

    #[test]
    fn mask_url_hides_credentials() {
        assert_eq!(
            mask_url("https://user:tok3n@github.com/a/b.git"),
            "https://github.com/a/b.git"
        );
        assert_eq!(
            mask_url("https://tok3n@github.com/a/b"),
            "https://github.com/a/b"
        );
        assert_eq!(mask_url("git@github.com:a/b.git"), "git@github.com:a/b.git");
        assert_eq!(mask_url("ssh://git@host:2222/a/b"), "ssh://host:2222/a/b");
        assert_eq!(mask_url("/srv/git/x.git"), "/srv/git/x.git");
    }

    #[tokio::test]
    async fn stage_unstage_and_commit_work_even_in_a_repo_without_commits() {
        let d = repo("flow");
        std::fs::write(d.join("a.txt"), "1\n").unwrap();
        std::fs::write(d.join("b.txt"), "2\n").unwrap();
        assert!(stage(&d, &["a.txt".into()]).await.unwrap().ok);
        assert_eq!(sh(&d, &["diff", "--cached", "--name-only"]), "a.txt");
        assert!(
            unstage(&d, &["a.txt".into()]).await.unwrap().ok,
            "还没有提交时 unstage 也要能用"
        );
        assert_eq!(sh(&d, &["diff", "--cached", "--name-only"]), "");
        assert!(stage_all(&d).await.unwrap().ok);
        assert_eq!(sh(&d, &["diff", "--cached", "--name-only"]), "a.txt\nb.txt");
        assert!(commit(&d, "").await.is_err(), "空说明被拒绝");
        let c = commit(&d, "第一行\n\n正文 \"带引号\" 和 $变量")
            .await
            .unwrap();
        assert!(c.ok, "{}", c.text);
        assert_eq!(
            sh(&d, &["log", "-1", "--format=%B"]),
            "第一行\n\n正文 \"带引号\" 和 $变量"
        );

        // 删除和重命名也能暂存
        std::fs::remove_file(d.join("a.txt")).unwrap();
        std::fs::rename(d.join("b.txt"), d.join("c.txt")).unwrap();
        assert!(
            stage(&d, &["a.txt".into(), "b.txt".into(), "c.txt".into()])
                .await
                .unwrap()
                .ok
        );
        let st = sh(&d, &["status", "--short"]);
        assert!(
            st.contains("D  a.txt") && st.contains("R  b.txt -> c.txt"),
            "{st}"
        );
        assert!(unstage_all(&d).await.unwrap().ok);
        let st = sh(&d, &["status", "--short"]); // sh 会去掉两端空白：未暂存的删除是 " D a.txt"，已暂存的是 "D  a.txt"
        assert!(st.contains("D a.txt") && !st.contains("D  a.txt"), "{st}");
    }

    /// 提交只作用在用户打开说明时看到的那份暂存内容、分支和 HEAD；说明写到一半时别处改了任何一项，一个提交都不产生。
    #[tokio::test]
    async fn a_commit_only_takes_the_state_the_user_saw_when_the_message_was_opened() {
        let d = repo("commit-bound");
        std::fs::write(d.join("a.txt"), "1\n").unwrap();
        std::fs::write(d.join("b.txt"), "2\n").unwrap();
        sh(&d, &["add", "a.txt"]);
        let head = |d: &Path| {
            std::process::Command::new("git")
                .args(["rev-parse", "-q", "--verify", "HEAD"])
                .current_dir(d)
                .output()
                .unwrap()
                .stdout
        };

        // 对照：什么都没变，照常提交
        let base = commit_base(&d).await.unwrap();
        assert!(commit_expecting(&d, "first", &base).await.unwrap().ok);
        let first = head(&d);

        // 1. 暂存区变了（另一个终端又 add 了 b.txt）
        std::fs::write(d.join("a.txt"), "1b\n").unwrap();
        sh(&d, &["add", "a.txt"]);
        let base = commit_base(&d).await.unwrap();
        sh(&d, &["add", "b.txt"]);
        let e = commit_expecting(&d, "second", &base)
            .await
            .unwrap_err()
            .to_string();
        assert!(rd_core::msg::render(&e, true).contains("暂存区"), "{e}");
        assert_eq!(head(&d), first, "暂存区变了，不能产生提交");
        assert_eq!(sh(&d, &["diff", "--cached", "--name-only"]), "a.txt\nb.txt");

        // 2. 分支变了
        let base = commit_base(&d).await.unwrap();
        sh(&d, &["checkout", "-q", "-b", "other"]);
        let e = commit_expecting(&d, "third", &base)
            .await
            .unwrap_err()
            .to_string();
        assert!(rd_core::msg::render(&e, true).contains("分支"), "{e}");
        assert_eq!(head(&d), first);

        // 3. HEAD 变了（同一分支上别处多了提交）
        sh(&d, &["checkout", "-q", "main"]);
        let base = commit_base(&d).await.unwrap();
        sh(&d, &["commit", "-q", "-m", "elsewhere"]);
        std::fs::write(d.join("c.txt"), "3\n").unwrap();
        sh(&d, &["add", "c.txt"]);
        let e = commit_expecting(&d, "fourth", &base)
            .await
            .unwrap_err()
            .to_string();
        let e = rd_core::msg::render(&e, true);
        assert!(e.contains("HEAD") || e.contains("暂存区"), "{e}");
        assert_eq!(sh(&d, &["log", "--format=%s"]), "elsewhere\nfirst");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failing_pre_commit_hook_blocks_the_commit_and_its_output_is_returned() {
        let d = repo("hook");
        std::fs::write(
            d.join(".git/hooks/pre-commit"),
            "#!/bin/sh\necho 'HOOK-SAYS-NO' >&2\nexit 1\n",
        )
        .unwrap();
        std::process::Command::new("chmod")
            .args(["+x", ".git/hooks/pre-commit"])
            .current_dir(&d)
            .status()
            .unwrap();
        std::fs::write(d.join("a.txt"), "1\n").unwrap();
        stage_all(&d).await.unwrap();
        let c = commit(&d, "x").await.unwrap();
        assert!(
            !c.ok && c.text.contains("HOOK-SAYS-NO"),
            "钩子照常执行、失败时输出可见：{}",
            c.text
        );
        let has_head = std::process::Command::new("git")
            .args(["rev-parse", "--verify", "-q", "HEAD"])
            .current_dir(&d)
            .status()
            .unwrap()
            .success();
        assert!(!has_head, "没有产生提交");
    }

    #[tokio::test]
    async fn push_plan_and_push_to_a_bare_remote_never_force() {
        let root = tmp("push");
        let remote = root.join("remote.git");
        std::fs::create_dir_all(&remote).unwrap();
        sh(&remote, &["init", "-q", "--bare", "-b", "main"]);
        let d = repo("push-work");
        std::fs::write(d.join("a.txt"), "1\n").unwrap();
        sh(&d, &["add", "."]);
        sh(&d, &["commit", "-q", "-m", "one"]);

        assert!(
            rd_core::msg::render(&push_plan(&d).await.unwrap_err().to_string(), true)
                .contains("没有配置远端")
        );
        sh(
            &d,
            &["remote", "add", "origin", &local_remote_path(&remote)],
        );
        let plan = push_plan(&d).await.unwrap();
        assert_eq!(
            (
                plan.branch.as_str(),
                plan.remote.as_str(),
                plan.remote_branch.as_str(),
                plan.new_upstream,
                plan.ahead
            ),
            ("main", "origin", "main", true, 1)
        );
        assert!(plan.commits[0].ends_with("one"));
        let r = push(&d, &plan).await.unwrap();
        assert!(r.ok, "{}", r.text);
        assert_eq!(sh(&remote, &["log", "-1", "--format=%s", "main"]), "one");

        // 推过之后有上游了：下一次的计划是增量
        std::fs::write(d.join("a.txt"), "2\n").unwrap();
        sh(&d, &["commit", "-qam", "two"]);
        let plan = push_plan(&d).await.unwrap();
        assert_eq!(
            (plan.new_upstream, plan.ahead, plan.commits.len()),
            (false, 1, 1),
            "{plan:?}"
        );
        assert!(push(&d, &plan).await.unwrap().ok);
        assert_eq!(push_plan(&d).await.unwrap().ahead, 0, "已经全部推送");

        // 远端有别人推的新提交时，本地改写历史后的推送必须被拒绝，而不是被强制覆盖
        let other = tmp("push-other");
        sh(&other, &["clone", "-q", &local_remote_path(&remote), "."]);
        std::fs::write(other.join("o.txt"), "o\n").unwrap();
        sh(&other, &["add", "."]);
        sh(
            &other,
            &[
                "-c",
                "user.name=o",
                "-c",
                "user.email=o@o",
                "commit",
                "-qm",
                "theirs",
            ],
        );
        sh(&other, &["push", "-q", "origin", "main"]);
        std::fs::write(d.join("a.txt"), "3\n").unwrap();
        sh(&d, &["commit", "-qam", "three"]);
        let plan = push_plan(&d).await.unwrap();
        let r = push(&d, &plan).await.unwrap();
        assert!(!r.ok, "非快进推送被 git 拒绝：{}", r.text);
        assert_eq!(
            sh(&remote, &["log", "-1", "--format=%s", "main"]),
            "theirs",
            "远端没被覆盖"
        );

        // 确认之后又切了分支：拒绝
        sh(&d, &["checkout", "-q", "-b", "other"]);
        assert!(
            rd_core::msg::render(&push(&d, &plan).await.unwrap_err().to_string(), true)
                .contains("已经不是")
        );
    }

    /// 确认的是“把提交 A 推到某个地址”。确认之后同一分支又多了提交 B（正常快进，git 自己不会拦），
    /// 或者推送地址被改成了另一个（独立的 `pushurl`），都不能照着旧计划推出去；推的永远是确认过的那个提交。
    /// 单个文件的暂存 / 取消暂存按字面路径匹配。文件名里的 `[12]` `*` `?` 不能被当成通配符，一次选中别的文件。
    #[tokio::test]
    async fn staging_one_file_with_wildcard_characters_in_its_name_touches_only_that_file() {
        let d = repo("literal-pathspec");
        for n in ["f1.txt", "f2.txt", "f[12].txt"] {
            std::fs::write(d.join(n), n).unwrap();
        }
        let staged = |d: &Path| sh(d, &["diff", "--cached", "--name-only"]);
        let r = stage(&d, &["f[12].txt".to_string()]).await.unwrap();
        assert!(r.ok, "{}", r.text);
        assert_eq!(staged(&d), "f[12].txt", "通配符把别的文件也暂存了");
        stage_all(&d).await.unwrap();
        assert_eq!(staged(&d).lines().count(), 3);
        let r = unstage(&d, &["f[12].txt".to_string()]).await.unwrap();
        assert!(r.ok, "{}", r.text);
        let left = staged(&d);
        assert!(
            left.contains("f1.txt") && left.contains("f2.txt") && !left.contains("f[12].txt"),
            "取消暂存也要字面匹配：{left}"
        );
    }

    /// 项目是仓库的子目录时，状态里的路径已统一成项目相对（见 `git::changes`）；暂存 / 取消暂存在项目目录里按这些路径执行，全部暂存 / 取消暂存只限项目子目录。
    #[tokio::test]
    async fn staging_in_a_subdirectory_project_uses_repo_root_paths_and_stays_inside_it() {
        let top = repo("subdir-project");
        let sub = top.join("crates/x");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("a.txt"), "a").unwrap();
        std::fs::write(top.join("top.txt"), "t").unwrap();
        let staged = |d: &Path| sh(d, &["diff", "--cached", "--name-only"]);
        let r = stage(&sub, &["a.txt".to_string()]).await.unwrap();
        assert!(r.ok, "{}", r.text);
        assert_eq!(staged(&top), "crates/x/a.txt", "项目相对的路径要能直接用");
        sh(&top, &["reset", "-q"]);
        // 全部暂存：只限项目子目录，项目之外的 top.txt 不动
        stage_all(&sub).await.unwrap();
        assert_eq!(staged(&top), "crates/x/a.txt", "全部暂存碰了项目之外的文件");
        // 项目之外已经暂存的文件，在项目里“全部取消暂存”时不能被一起重置
        sh(&top, &["add", "top.txt"]);
        unstage_all(&sub).await.unwrap();
        assert_eq!(staged(&top), "top.txt", "取消暂存重置了整个仓库的暂存区");
    }

    /// 地址列表太长时拒绝，避免截断后只确认其中一部分。
    #[tokio::test]
    async fn an_address_list_too_long_to_confirm_is_refused() {
        let d = repo("push-long-url");
        std::fs::write(d.join("a.txt"), "1\n").unwrap();
        sh(&d, &["add", "."]);
        sh(&d, &["commit", "-q", "-m", "one"]);
        sh(&d, &["remote", "add", "origin", "file:///unused.git"]);
        // Exceed the output limit without exceeding Windows' per-command length limit.
        for i in 0..=OUTPUT_CAP / 4096 {
            let url = format!("file:///unused-{i}/{}", "a".repeat(4096));
            sh(&d, &["config", "--add", "remote.origin.pushurl", &url]);
        }
        let err = push_plan(&d).await.unwrap_err().to_string();
        assert!(rd_core::msg::render(&err, true).contains("太长"), "{err}");
    }

    #[tokio::test]
    async fn a_push_goes_exactly_where_and_what_was_confirmed() {
        let root = tmp("push-bound");
        let remote = root.join("remote.git");
        let other_remote = root.join("other.git");
        for r in [&remote, &other_remote] {
            std::fs::create_dir_all(r).unwrap();
            sh(r, &["init", "-q", "--bare", "-b", "main"]);
        }
        let d = repo("push-bound-work");
        std::fs::write(d.join("a.txt"), "1\n").unwrap();
        sh(&d, &["add", "."]);
        sh(&d, &["commit", "-q", "-m", "one"]);
        sh(
            &d,
            &["remote", "add", "origin", &local_remote_path(&remote)],
        );

        // 路径 A：确认之后同一分支多了一个提交
        let plan = push_plan(&d).await.unwrap();
        assert_eq!(
            plan.head,
            sh(&d, &["rev-parse", "HEAD"]),
            "计划记着完整的提交号"
        );
        std::fs::write(d.join("a.txt"), "2\n").unwrap();
        sh(&d, &["commit", "-qam", "two"]);
        let e = push(&d, &plan).await.unwrap_err().to_string();
        assert!(
            rd_core::msg::render(&e, true).contains("新的提交") || e.contains("重新"),
            "{e}"
        );
        assert!(
            sh(&remote, &["branch", "--list"]).is_empty(),
            "什么都没推出去"
        );

        // 路径 B：确认之后推送地址变了（独立的 pushurl 优先于 url）
        let plan = push_plan(&d).await.unwrap();
        sh(
            &d,
            &[
                "config",
                "remote.origin.pushurl",
                &local_remote_path(&other_remote),
            ],
        );
        let e = push(&d, &plan).await.unwrap_err().to_string();
        assert!(
            rd_core::msg::render(&e, true).contains("地址") || e.contains("重新"),
            "{e}"
        );
        assert!(
            sh(&other_remote, &["branch", "--list"]).is_empty()
                && sh(&remote, &["branch", "--list"]).is_empty()
        );

        // 计划里展示的就是实际会推的地址（pushurl），不是 url
        let plan = push_plan(&d).await.unwrap();
        assert!(
            plan.url.contains("other.git") && !plan.url.contains("remote.git"),
            "{}",
            plan.url
        );
        assert!(push(&d, &plan).await.unwrap().ok);
        assert_eq!(
            sh(&other_remote, &["log", "-1", "--format=%s", "main"]),
            "two"
        );
    }

    #[tokio::test]
    async fn detached_head_cannot_be_pushed() {
        let d = repo("detached");
        std::fs::write(d.join("a"), "1").unwrap();
        sh(&d, &["add", "."]);
        sh(&d, &["commit", "-qm", "x"]);
        sh(&d, &["checkout", "-q", "--detach"]);
        assert!(
            rd_core::msg::render(&push_plan(&d).await.unwrap_err().to_string(), true)
                .contains("detached")
        );
    }
}
