//! 克隆仓库到宿主机，以及列出 `gh` 登录账号的 GitHub 仓库。
//!
//! 凭据只沿用宿主机本来就有的（`gh` 登录、SSH 密钥、凭据助手），不经手机、不在这里保存；
//! 任何需要键盘输入的认证提示直接失败。

use crate::config::which;
use anyhow::{anyhow, bail, Context, Result};
use rd_core::proto::GithubRepo;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::process::Command;

const CLONE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const API_TIMEOUT: Duration = Duration::from_secs(30);
/// 仓库列表最多取几页（每页 100 个，按最近推送排序）
const PAGES: usize = 3;
/// 同时进行的克隆数（整个宿主机）
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
/// `gh` 需要登录时的退出码
const GH_AUTH_REQUIRED: i32 = 4;

#[derive(Debug, PartialEq, Eq)]
enum Source {
    /// GitHub 的 `owner/name`
    Github(String),
    Url(String),
}

fn name_part(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with(['-', '.'])
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// 只接受 `owner/name`、http(s)/ssh/file 地址和 `user@host:path`。
/// `ext::` 这类远端助手能执行任意命令，以 `-` 开头的会被当成选项。
fn parse(source: &str) -> Result<Source> {
    let s = source.trim();
    let bad = || anyhow!("{}", rd_core::msg!(CloneBadSource));
    if s.is_empty() || s.starts_with('-') || s.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(bad());
    }
    if let Some((scheme, _)) = s.split_once("://") {
        return matches!(scheme, "https" | "http" | "ssh" | "file")
            .then(|| Source::Url(s.to_string()))
            .ok_or_else(bad);
    }
    if let Some((host, path)) = s.split_once(':') {
        let scp = host.contains('@') && !host.contains('/') && !path.starts_with(':');
        return scp.then(|| Source::Url(s.to_string())).ok_or_else(bad);
    }
    match s.split_once('/') {
        Some((owner, repo)) if name_part(owner) && !repo.contains('/') && !repo.is_empty() => {
            Ok(Source::Github(s.to_string()))
        }
        _ => Err(bad()),
    }
}

/// 克隆出来的目录名：地址最后一段去掉 `.git`。
fn dir_name(source: &str) -> &str {
    let s = source.trim().trim_end_matches('/');
    let s = s.strip_suffix(".git").unwrap_or(s).trim_end_matches('/');
    s.rsplit(['/', ':']).next().unwrap_or(s)
}

/// 表单只检查地址格式，不访问网络或文件系统。
pub fn valid_source(source: &str) -> bool {
    let source = source.trim();
    if let Some((scheme, rest)) = source.split_once("://") {
        if !rest
            .trim_end_matches('/')
            .split_once('/')
            .is_some_and(|(host, _)| scheme == "file" || !host.is_empty())
        {
            return false;
        }
    }
    !source.ends_with(':') && parse(source).is_ok()
}

/// 仅预览常规目录名，避免把尚未输入完整的 URL 凭据或查询参数显示在提示里。
pub fn preview_dir(source: &str) -> Option<&str> {
    let source = source.trim();
    if source.contains(['?', '#']) {
        return None;
    }
    if !valid_source(source) {
        return None;
    }
    let name = dir_name(source);
    name_part(name).then_some(name)
}

/// 去掉输出里各个地址带的口令，并只留最后几行。
fn tidy(output: &[u8]) -> String {
    let text = String::from_utf8_lossy(output);
    let lines: Vec<String> = text
        .split(['\n', '\r'])
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            line.split(' ')
                .map(crate::git_write::mask_url)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    let tail = lines[lines.len().saturating_sub(6)..].join("\n");
    tail.chars().take(2000).collect()
}

fn command(program: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_ALLOW_PROTOCOL", "https:http:ssh:file")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    // 超时要连 git 的子进程一起结束
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    cmd
}

async fn run(mut cmd: Command, limit: Duration) -> Result<std::process::Output> {
    let child = cmd.spawn().context(rd_core::msg!(GitNotRunnable))?;
    #[cfg(unix)]
    let group = child.id();
    match tokio::time::timeout(limit, child.wait_with_output()).await {
        Ok(out) => Ok(out?),
        Err(_) => {
            #[cfg(unix)]
            if let Some(g) = group.filter(|g| *g > 1) {
                // SAFETY: killpg(2) 只按组号发信号，不涉及内存。
                unsafe { libc::killpg(g as libc::pid_t, libc::SIGKILL) };
            }
            bail!("{}", rd_core::msg!(GitTimeout, limit.as_secs()))
        }
    }
}

async fn gh_logged_in(gh: &Path) -> bool {
    let mut cmd = command(gh);
    cmd.args(["auth", "status", "--hostname", "github.com"]);
    run(cmd, API_TIMEOUT)
        .await
        .is_ok_and(|o| o.status.success())
}

pub async fn github_repos() -> Result<Vec<GithubRepo>> {
    let gh = which("gh").ok_or_else(|| anyhow!("{}", rd_core::msg!(GhMissing)))?;
    let mut repos = Vec::new();
    for page in 1..=PAGES {
        let mut cmd = command(&gh);
        cmd.args([
            "api",
            "--hostname",
            "github.com",
            &format!("user/repos?per_page=100&sort=pushed&page={page}"),
        ]);
        let out = run(cmd, API_TIMEOUT).await?;
        if out.status.code() == Some(GH_AUTH_REQUIRED) {
            bail!("{}", rd_core::msg!(GhNotLoggedIn));
        }
        if !out.status.success() {
            bail!("{}", rd_core::msg!(GhFailed, tidy(&out.stderr)));
        }
        let batch = parse_repos(&out.stdout)?;
        let full = batch.len() == 100;
        repos.extend(batch);
        if !full {
            break;
        }
    }
    Ok(repos)
}

fn parse_repos(json: &[u8]) -> Result<Vec<GithubRepo>> {
    #[derive(serde::Deserialize)]
    struct Raw {
        full_name: String,
        description: Option<String>,
        private: bool,
    }
    let raw: Vec<Raw> =
        serde_json::from_slice(json).map_err(|e| anyhow!("{}", rd_core::msg!(GhFailed, e)))?;
    Ok(raw
        .into_iter()
        .map(|r| GithubRepo {
            full_name: r.full_name,
            description: r
                .description
                .unwrap_or_default()
                .chars()
                .take(200)
                .collect(),
            private: r.private,
        })
        .collect())
}

/// 把 `source` 克隆到 `parent` 下的同名新目录，返回它的路径。失败时删掉本次建的目录。
pub async fn clone(source: &str, parent: &str) -> Result<PathBuf> {
    let source = source.trim();
    let parsed = parse(source)?;
    let _slot = SLOTS
        .try_acquire()
        .map_err(|_| anyhow!("{}", rd_core::msg!(CloneBusy)))?;
    // 先用建目录占住名字：已存在就失败，之后清理时删的一定是自己建的
    let target = crate::browse::claim_dir(parent, dir_name(source))?;
    // git 不接受 Windows 的 `\\?\` 路径
    let result = clone_into(&parsed, &crate::simplified_path(target.clone())).await;
    if result.is_err() {
        if let Err(e) = tokio::fs::remove_dir_all(&target).await {
            tracing::warn!("cannot remove partial clone {}: {e}", target.display());
        }
    }
    result.map(|()| crate::simplified_path(target))
}

async fn clone_into(source: &Source, target: &Path) -> Result<()> {
    let git = which("git").ok_or_else(|| anyhow!("{}", rd_core::msg!(GitNotRunnable)))?;
    let gh = match source {
        Source::Github(_) => match which("gh") {
            Some(gh) if gh_logged_in(&gh).await => Some(gh),
            _ => None,
        },
        Source::Url(_) => None,
    };
    let cmd = match (source, gh) {
        (Source::Github(name), Some(gh)) => {
            let mut c = command(&gh);
            c.args(["repo", "clone", name]).arg(target);
            c
        }
        (source, _) => {
            let url = match source {
                Source::Github(name) => format!("https://github.com/{name}.git"),
                Source::Url(url) => url.clone(),
            };
            let mut c = command(&git);
            c.args(["clone", "--"]).arg(url).arg(target);
            c
        }
    };
    let out = run(cmd, CLONE_TIMEOUT).await?;
    if !out.status.success() {
        bail!("{}", rd_core::msg!(CloneFailed, tidy(&out.stderr)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_repository_addresses_are_accepted() {
        assert_eq!(
            parse(" owner/repo.name ").unwrap(),
            Source::Github("owner/repo.name".into())
        );
        for url in [
            "https://github.com/a/b.git",
            "ssh://git@host:22/a/b",
            "git@github.com:a/b.git",
            "file:///tmp/x",
        ] {
            assert!(valid_source(url));
            assert_eq!(parse(url).unwrap(), Source::Url(url.into()), "{url}");
        }
        for bad in [
            "",
            "-oProxyCommand=x",
            "--upload-pack=x",
            "ext::sh -c id",
            "ext::id",
            "git://host/a",
            "a b/c",
            "/etc/passwd",
            "../x",
            "a/b/c",
            "repo",
            "host:path",
        ] {
            assert!(!valid_source(bad));
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_directory_is_named_after_the_repository() {
        for (source, name) in [
            ("a/b", "b"),
            ("https://h/x/proj.git/", "proj"),
            ("git@h:proj.git", "proj"),
            ("file:///tmp/one", "one"),
        ] {
            assert_eq!(dir_name(source), name, "{source}");
            assert_eq!(preview_dir(source), Some(name));
        }
        for partial in ["https://", "https://host/", "git@host:", "https:///repo"] {
            assert!(!valid_source(partial));
        }
        for partial in [
            "owner",
            "https://user:secret",
            "https://host/",
            "a/b?token=/x",
        ] {
            assert_eq!(preview_dir(partial), None);
        }
    }

    #[test]
    fn credentials_never_reach_the_client() {
        let shown = tidy(b"fatal: unable to access https://me:s3cret@host/a.git/ : 403\n");
        assert!(
            shown.contains("https://host/a.git/") && !shown.contains("s3cret"),
            "{shown}"
        );
    }

    #[test]
    fn repository_json_is_read_and_a_missing_description_is_empty() {
        let repos =
            parse_repos(br#"[{"full_name":"a/b","description":null,"private":true,"id":1}]"#)
                .unwrap();
        assert_eq!(repos.len(), 1);
        assert!(repos[0].private && repos[0].description.is_empty());
        assert!(parse_repos(b"{}").is_err());
    }
}
