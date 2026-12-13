//! 本机界面的 Git 写操作：暂存、取消暂存、提交、推送。
//!
//! **只给本机界面用**，不接到手机协议上（手机侧的 git 只读，见 `rd_host::git`）。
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
    let o = Command::new("git").args(["config", "--get", key]).current_dir(dir).stdin(Stdio::null()).output().await.ok()?;
    let v = String::from_utf8_lossy(&o.stdout).trim().to_string();
    (o.status.success() && !v.is_empty()).then_some(v)
}

pub async fn run(dir: &Path, args: &[&str], stdin: Option<&str>) -> Result<Out> {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(dir).env("GIT_TERMINAL_PROMPT", "0").env("GCM_INTERACTIVE", "never").stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).kill_on_drop(true);
    // ssh 要输入口令或确认主机指纹时直接失败，不去抢终端；用户自己配了 core.sshCommand / GIT_SSH_COMMAND 就不动
    if std::env::var_os("GIT_SSH_COMMAND").is_none() && config(dir, "core.sshCommand").await.is_none() {
        cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    let mut child = cmd.spawn().context("spawn git")?;
    if let (Some(text), Some(mut si)) = (stdin, child.stdin.take()) {
        si.write_all(text.as_bytes()).await.context("write stdin")?;
    }
    let out = tokio::time::timeout(TIMEOUT, child.wait_with_output()).await.map_err(|_| anyhow!("git 超过 {} 秒没有结束，已中止", TIMEOUT.as_secs()))?.context("wait git")?;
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
    Ok(Out { ok: out.status.success(), text: text.trim_end().to_string() })
}

async fn run_ok(dir: &Path, args: &[&str]) -> Result<String> {
    let o = run(dir, args, None).await?;
    if !o.ok {
        bail!("{}", if o.text.is_empty() { format!("git {} 失败", args.first().copied().unwrap_or("")) } else { o.text });
    }
    Ok(o.text)
}

/// 暂存：新增、修改、删除都算（重命名要把新旧路径都带上）。
pub async fn stage(dir: &Path, paths: &[String]) -> Result<Out> {
    let mut args = vec!["add", "-A", "--"];
    args.extend(paths.iter().map(String::as_str));
    run(dir, &args, None).await
}

/// 取消暂存。用 `reset` 而不是 `restore --staged`：还没有任何提交的仓库里前者也能用。
pub async fn unstage(dir: &Path, paths: &[String]) -> Result<Out> {
    let mut args = vec!["reset", "-q", "--"];
    args.extend(paths.iter().map(String::as_str));
    run(dir, &args, None).await
}

pub async fn stage_all(dir: &Path) -> Result<Out> {
    run(dir, &["add", "-A"], None).await
}

pub async fn unstage_all(dir: &Path) -> Result<Out> {
    run(dir, &["reset", "-q"], None).await
}

/// 提交已暂存的内容。说明从标准输入给，避免参数长度与引号问题；钩子照常执行，它们的输出会原样返回。
pub async fn commit(dir: &Path, message: &str) -> Result<Out> {
    let msg = message.trim();
    if msg.is_empty() {
        bail!("提交说明不能为空");
    }
    run(dir, &["commit", "-F", "-"], Some(&format!("{msg}\n"))).await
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
    /// 远端地址，已去掉内嵌的用户名口令
    pub url: String,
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
    let branch = run_ok(dir, &["symbolic-ref", "--short", "-q", "HEAD"]).await.map_err(|_| anyhow!("当前不在任何分支上（detached HEAD），不能推送"))?;
    let upstream = run(dir, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"], None).await?;
    let (remote, remote_branch, new_upstream, range): (String, String, bool, Vec<String>) = if upstream.ok && !upstream.text.is_empty() {
        let remote = config(dir, &format!("branch.{branch}.remote")).await.ok_or_else(|| anyhow!("找不到分支 {branch} 的远端"))?;
        let merge = config(dir, &format!("branch.{branch}.merge")).await.unwrap_or_else(|| format!("refs/heads/{branch}"));
        let rb = merge.strip_prefix("refs/heads/").unwrap_or(&merge).to_string();
        (remote, rb, false, vec![format!("{}..HEAD", upstream.text)])
    } else {
        let remotes = run_ok(dir, &["remote"]).await.unwrap_or_default();
        let list: Vec<&str> = remotes.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let remote = config(dir, &format!("branch.{branch}.pushRemote"))
            .await
            .or(config(dir, "remote.pushDefault").await)
            .or_else(|| list.iter().find(|r| **r == "origin").or(list.first()).map(|r| r.to_string()))
            .ok_or_else(|| anyhow!("没有配置远端：先 `git remote add origin <地址>`"))?;
        (remote.clone(), branch.clone(), true, vec!["HEAD".into(), "--not".into(), format!("--remotes={remote}")])
    };
    let url = mask_url(&run_ok(dir, &["remote", "get-url", &remote]).await.map_err(|_| anyhow!("远端 {remote} 不存在"))?);
    let mut count_args: Vec<&str> = vec!["rev-list", "--count"];
    count_args.extend(range.iter().map(String::as_str));
    let ahead: usize = run_ok(dir, &count_args).await?.trim().parse().unwrap_or(0);
    let mut log_args: Vec<&str> = vec!["log", "--format=%h %s", "-n", "8"];
    log_args.extend(range.iter().map(String::as_str));
    let commits = run_ok(dir, &log_args).await.unwrap_or_default().lines().map(str::to_string).collect();
    Ok(PushPlan { branch, remote, remote_branch, new_upstream, ahead, commits, url })
}

/// 按确认过的计划推送。显式写出 `HEAD:refs/heads/<远端分支>`，不依赖 `push.default`；从不加 `--force`。
/// 当前分支和确认时不一样（确认后又切了分支）就拒绝。
pub async fn push(dir: &Path, plan: &PushPlan) -> Result<Out> {
    let now = run_ok(dir, &["symbolic-ref", "--short", "-q", "HEAD"]).await.unwrap_or_default();
    if now != plan.branch {
        bail!("当前分支已经不是 {}，请重新推送", plan.branch);
    }
    let refspec = format!("HEAD:refs/heads/{}", plan.remote_branch);
    let mut args = vec!["push"];
    if plan.new_upstream {
        args.push("-u");
    }
    args.extend([plan.remote.as_str(), refspec.as_str()]);
    run(dir, &args, None).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn sh(dir: &Path, args: &[&str]) -> String {
        let o = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rd-gw-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap()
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
        assert_eq!(mask_url("https://user:tok3n@github.com/a/b.git"), "https://github.com/a/b.git");
        assert_eq!(mask_url("https://tok3n@github.com/a/b"), "https://github.com/a/b");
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
        assert!(unstage(&d, &["a.txt".into()]).await.unwrap().ok, "还没有提交时 unstage 也要能用");
        assert_eq!(sh(&d, &["diff", "--cached", "--name-only"]), "");
        assert!(stage_all(&d).await.unwrap().ok);
        assert_eq!(sh(&d, &["diff", "--cached", "--name-only"]), "a.txt\nb.txt");
        assert!(commit(&d, "").await.is_err(), "空说明被拒绝");
        let c = commit(&d, "第一行\n\n正文 \"带引号\" 和 $变量").await.unwrap();
        assert!(c.ok, "{}", c.text);
        assert_eq!(sh(&d, &["log", "-1", "--format=%B"]), "第一行\n\n正文 \"带引号\" 和 $变量");

        // 删除和重命名也能暂存
        std::fs::remove_file(d.join("a.txt")).unwrap();
        std::fs::rename(d.join("b.txt"), d.join("c.txt")).unwrap();
        assert!(stage(&d, &["a.txt".into(), "b.txt".into(), "c.txt".into()]).await.unwrap().ok);
        let st = sh(&d, &["status", "--short"]);
        assert!(st.contains("D  a.txt") && st.contains("R  b.txt -> c.txt"), "{st}");
        assert!(unstage_all(&d).await.unwrap().ok);
        let st = sh(&d, &["status", "--short"]); // sh 会去掉两端空白：未暂存的删除是 " D a.txt"，已暂存的是 "D  a.txt"
        assert!(st.contains("D a.txt") && !st.contains("D  a.txt"), "{st}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failing_pre_commit_hook_blocks_the_commit_and_its_output_is_returned() {
        let d = repo("hook");
        std::fs::write(d.join(".git/hooks/pre-commit"), "#!/bin/sh\necho 'HOOK-SAYS-NO' >&2\nexit 1\n").unwrap();
        std::process::Command::new("chmod").args(["+x", ".git/hooks/pre-commit"]).current_dir(&d).status().unwrap();
        std::fs::write(d.join("a.txt"), "1\n").unwrap();
        stage_all(&d).await.unwrap();
        let c = commit(&d, "x").await.unwrap();
        assert!(!c.ok && c.text.contains("HOOK-SAYS-NO"), "钩子照常执行、失败时输出可见：{}", c.text);
        let has_head = std::process::Command::new("git").args(["rev-parse", "--verify", "-q", "HEAD"]).current_dir(&d).status().unwrap().success();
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

        assert!(push_plan(&d).await.unwrap_err().to_string().contains("没有配置远端"));
        sh(&d, &["remote", "add", "origin", remote.to_str().unwrap()]);
        let plan = push_plan(&d).await.unwrap();
        assert_eq!((plan.branch.as_str(), plan.remote.as_str(), plan.remote_branch.as_str(), plan.new_upstream, plan.ahead), ("main", "origin", "main", true, 1));
        assert!(plan.commits[0].ends_with("one"));
        let r = push(&d, &plan).await.unwrap();
        assert!(r.ok, "{}", r.text);
        assert_eq!(sh(&remote, &["log", "-1", "--format=%s", "main"]), "one");

        // 推过之后有上游了：下一次的计划是增量
        std::fs::write(d.join("a.txt"), "2\n").unwrap();
        sh(&d, &["commit", "-qam", "two"]);
        let plan = push_plan(&d).await.unwrap();
        assert_eq!((plan.new_upstream, plan.ahead, plan.commits.len()), (false, 1, 1), "{plan:?}");
        assert!(push(&d, &plan).await.unwrap().ok);
        assert_eq!(push_plan(&d).await.unwrap().ahead, 0, "已经全部推送");

        // 远端有别人推的新提交时，本地改写历史后的推送必须被拒绝，而不是被强制覆盖
        let other = tmp("push-other");
        sh(&other, &["clone", "-q", remote.to_str().unwrap(), "."]);
        std::fs::write(other.join("o.txt"), "o\n").unwrap();
        sh(&other, &["add", "."]);
        sh(&other, &["-c", "user.name=o", "-c", "user.email=o@o", "commit", "-qm", "theirs"]);
        sh(&other, &["push", "-q", "origin", "main"]);
        std::fs::write(d.join("a.txt"), "3\n").unwrap();
        sh(&d, &["commit", "-qam", "three"]);
        let plan = push_plan(&d).await.unwrap();
        let r = push(&d, &plan).await.unwrap();
        assert!(!r.ok, "非快进推送被 git 拒绝：{}", r.text);
        assert_eq!(sh(&remote, &["log", "-1", "--format=%s", "main"]), "theirs", "远端没被覆盖");

        // 确认之后又切了分支：拒绝
        sh(&d, &["checkout", "-q", "-b", "other"]);
        assert!(push(&d, &plan).await.unwrap_err().to_string().contains("已经不是"));
    }

    #[tokio::test]
    async fn detached_head_cannot_be_pushed() {
        let d = repo("detached");
        std::fs::write(d.join("a"), "1").unwrap();
        sh(&d, &["add", "."]);
        sh(&d, &["commit", "-qm", "x"]);
        sh(&d, &["checkout", "-q", "--detach"]);
        assert!(push_plan(&d).await.unwrap_err().to_string().contains("detached"));
    }
}
