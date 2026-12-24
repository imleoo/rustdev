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

/// 空设备路径：Windows 是 NUL，Unix 是 /dev/null。
const NULL_DEVICE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

pub async fn run(dir: &Path, args: &[&str], cap: usize) -> Result<Out> {
    let mut cmd = Command::new("git");
    // --literal-pathspecs：`--` 之后的路径按字面匹配，不解释 `*`、`:(…)` 之类的 pathspec 写法，
    // 否则放行的路径可能匹配到已被剔除的敏感文件
    cmd.args([
        "--no-pager",
        "--literal-pathspecs",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.quotepath=false",
        "-c",
        "status.relativePaths=true",
        "-c",
        "color.status=false",
        "-c",
        "color.ui=false",
    ])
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
    // GUI 进程里起控制台程序时默认会新建可见控制台窗口，轮询 git 状态会不停闪窗
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = cmd.spawn().context("spawn git")?;
    let mut stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;

    let work = async {
        let mut buf = Vec::new();
        (&mut stdout)
            .take(cap as u64 + 1)
            .read_to_end(&mut buf)
            .await?;
        let truncated = buf.len() > cap;
        if truncated {
            buf.truncate(cap);
            let _ = child.kill().await; // 输出已经超限，不必等它写完
        }
        let status = child.wait().await?;
        Ok::<_, anyhow::Error>(Out {
            text: String::from_utf8_lossy(&buf).into_owned(),
            truncated,
            success: status.success() || truncated,
        })
    };
    tokio::time::timeout(TIMEOUT, work)
        .await
        .map_err(|_| anyhow!("git timed out"))?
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
        run(dir, &["status", "--porcelain", "--", "."], 64 * 1024), // 只看项目目录之内：项目可能是仓库的子目录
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

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Branch {
    pub name: String,
    /// 远端跟踪分支（`origin/main`）
    pub remote: bool,
    /// 当前检出的分支
    pub current: bool,
    pub upstream: Option<String>,
    /// 相对上游多出、落后的提交数
    pub ahead: usize,
    pub behind: usize,
    /// 配了上游但它已经不在了（远端分支被删）
    pub gone: bool,
    /// `短哈希 提交说明`
    pub last_commit: String,
}

/// 本地与远端跟踪分支，最近提交过的排在前面。还没有任何提交的仓库返回空列表。
/// 分支极多时只取得到前面一部分。
pub async fn branches(dir: &Path) -> Result<Vec<Branch>> {
    let o = run(
        dir,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(HEAD)%00%(refname)%00%(upstream:short)%00%(upstream:track,nobracket)%00%(objectname:short) %(subject)",
            "refs/heads",
            "refs/remotes",
        ],
        MAX_OUTPUT,
    )
    .await?;
    if !o.success {
        return Err(anyhow!("git for-each-ref failed"));
    }
    let mut lines: Vec<&str> = o.text.lines().collect();
    if o.truncated {
        lines.pop(); // 最后一行可能只有半截
    }
    Ok(lines.into_iter().filter_map(parse_branch).collect())
}

fn parse_branch(line: &str) -> Option<Branch> {
    let mut f = line.splitn(5, '\0');
    let (head, full, upstream, track, last) =
        (f.next()?, f.next()?, f.next()?, f.next()?, f.next()?);
    let (name, remote) = match full.strip_prefix("refs/heads/") {
        Some(n) => (n, false),
        None => (full.strip_prefix("refs/remotes/")?, true),
    };
    // `origin/HEAD` 只是指向默认分支的别名
    if remote && name.ends_with("/HEAD") {
        return None;
    }
    let count = |word: &str| {
        track
            .split(", ")
            .find_map(|part| part.strip_prefix(word)?.trim().parse().ok())
            .unwrap_or(0)
    };
    Some(Branch {
        name: name.to_string(),
        remote,
        current: head == "*",
        upstream: (!upstream.is_empty()).then(|| upstream.to_string()),
        ahead: count("ahead "),
        behind: count("behind "),
        gone: track == "gone",
        last_commit: last.to_string(),
    })
}

/// 被忽略规则挡在版本库外的路径，相对项目目录；整个目录被忽略时只给一条、以 `/` 结尾。
/// 已经被跟踪的文件即使匹配 `.gitignore` 也不算忽略（和 git、VS Code 的判定一致）。
pub async fn ignored(dir: &Path) -> Result<Vec<String>> {
    let o = run(
        dir,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
        MAX_OUTPUT,
    )
    .await?;
    if !o.success {
        return Err(anyhow!("git ls-files failed"));
    }
    Ok(nul_records(&o.text, o.truncated)
        .into_iter()
        .map(|p| p.to_string())
        .collect())
}

pub async fn status(dir: &Path) -> Result<String> {
    let o = run(
        dir,
        &["status", "--short", "--branch", "--", "."],
        MAX_OUTPUT,
    )
    .await?; // 只列项目目录之内，和 diff、文件浏览同一范围
    if !o.success {
        return Err(anyhow!("git status failed"));
    }
    Ok(o.text)
}

/// 相对 HEAD 的改动（含已暂存与未暂存）和未跟踪的新文件；仓库还没有提交时用“暂存区 + 工作区”。
/// 看整个项目时，先列出有改动的路径、剔除敏感路径（`.env`、私钥等，和文件浏览通道同一套名单），
/// 再只对剩下的路径取 diff：敏感文件的内容不会进入输出，也不靠解析 diff 文本来过滤。
/// 总输出不超过 [`MAX_OUTPUT`]，超出或没扫完都标记为截断；git 执行失败直接报错，不当成“没有改动”。
/// `rel` 必须已经过路径校验（`files::safe_join` 或 `files::clean_rel`）。
pub async fn diff(dir: &Path, rel: Option<&str>) -> Result<(String, bool)> {
    let (mut text, mut truncated) = diff_tracked(dir, rel, MAX_OUTPUT).await?;
    if !truncated {
        let (extra, extra_truncated) =
            untracked_diff(dir, rel, MAX_OUTPUT.saturating_sub(text.len())).await?;
        text.push_str(&extra);
        truncated = extra_truncated;
    }
    Ok((text, truncated))
}

/// 一次整项目 diff 最多处理的路径数。
const MAX_DIFF_PATHS: usize = 500;

/// 有改动（相对 HEAD，或还没有提交时的暂存区与工作区）且不敏感的路径，相对 `dir`（项目目录，可能是仓库的子目录），
/// 只含 `dir` 之内的。`within` 是请求的某个文件或目录（相对 `dir`）：只列它之下的改动，目录里的敏感文件同样被剔除。
/// 第二项为真表示列表没取全。
async fn changed_paths(dir: &Path, within: Option<&str>) -> Result<(Vec<String>, bool)> {
    // --no-renames：重命名按“删除旧路径 + 新增新路径”给出，两端各自过滤、各自显示，旧路径的删除不会丢
    let flags = [
        "--name-only",
        "--no-renames",
        "--relative",
        "-z",
        "--no-ext-diff",
        "--no-textconv",
    ];
    let limit: Vec<&str> = within.map(|w| vec!["--", w]).unwrap_or_default();
    let head = run(
        dir,
        &[&["diff", "HEAD"][..], &flags, &limit].concat(),
        256 * 1024,
    )
    .await?;
    let outs = if head.success {
        vec![head]
    } else {
        // 还没有提交：HEAD 不存在
        vec![
            run(
                dir,
                &[&["diff", "--cached"][..], &flags, &limit].concat(),
                256 * 1024,
            )
            .await?,
            run(dir, &[&["diff"][..], &flags, &limit].concat(), 256 * 1024).await?,
        ]
    };
    let mut names = std::collections::BTreeSet::new();
    let mut hidden = Vec::new();
    let mut truncated = false;
    for o in outs {
        if !o.success {
            return Err(anyhow!("git diff failed"));
        }
        truncated |= o.truncated;
        for n in nul_records(&o.text, o.truncated) {
            if n.split('/').any(crate::files::is_sensitive) {
                hidden.push(n.to_string());
            } else {
                names.insert(n.to_string());
            }
        }
    }
    // 文件与目录互换（`config` 文件变成 `config/.env`，或反过来）：`config` 作为路径会递归匹配到被剔除的敏感后代，
    // 把它交给 git 就等于放行了敏感内容，所以这类祖先路径一并不显示
    names.retain(|n| {
        !hidden.iter().any(|h| {
            h.strip_prefix(n.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        })
    });
    Ok((names.into_iter().collect(), truncated))
}

/// 按 NUL 切分 `-z` 输出的完整记录；输出被截断时最后一条可能只有半截，丢掉。
fn nul_records(text: &str, truncated: bool) -> Vec<&str> {
    let mut parts: Vec<&str> = text.split('\0').collect();
    let last = parts.pop().unwrap_or("");
    if !truncated && !last.is_empty() {
        parts.push(last);
    }
    parts.retain(|p| !p.is_empty());
    parts
}

/// 已跟踪文件的改动。`budget` 是还能输出的字节数。
async fn diff_tracked(dir: &Path, rel: Option<&str>, budget: usize) -> Result<(String, bool)> {
    // 单文件也先枚举：请求的可能是目录，目录里的敏感文件不能随路径一起放行
    let (mut specs, mut truncated) = changed_paths(dir, rel).await?;
    if truncated {
        // 路径列表没取全：敏感后代可能就在没读到的部分，而祖先路径会递归匹配到它。宁可不给正文，只告诉调用方被截断了
        return Ok((String::new(), true));
    }
    if specs.len() > MAX_DIFF_PATHS {
        specs.truncate(MAX_DIFF_PATHS);
        truncated = true;
    }
    if specs.is_empty() {
        return Ok((String::new(), truncated));
    }
    let args = |mode: &[&'static str]| -> Vec<String> {
        let mut v: Vec<String> = ["diff"]
            .iter()
            .chain(mode)
            .chain(
                [
                    "--no-color",
                    "--no-renames",
                    "--relative",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--",
                ]
                .iter(),
            )
            .map(|s| s.to_string())
            .collect();
        v.extend(specs.iter().cloned());
        v
    };
    let go = |v: Vec<String>, cap: usize| async move {
        let refs: Vec<&str> = v.iter().map(String::as_str).collect();
        run(dir, &refs, cap).await
    };
    let o = go(args(&["HEAD"]), budget).await?;
    if o.success {
        return Ok((o.text, truncated || o.truncated));
    }
    // 还没有提交：HEAD 不存在。已暂存的新文件要和工作区改动一起给出，否则 `git add` 过的内容看不见
    let mut text = String::new();
    for mode in [&["--cached"][..], &[][..]] {
        let o = go(args(mode), budget.saturating_sub(text.len())).await?;
        if !o.success {
            return Err(anyhow!("git diff failed"));
        }
        text.push_str(&o.text);
        if o.truncated {
            return Ok((text, true));
        }
    }
    Ok((text, truncated))
}

/// 未跟踪文件（`git status` 里的 `??`）按“从空文件新增”的 diff 追加；最多 50 个，总量受 `budget` 限制。
async fn untracked_diff(dir: &Path, rel: Option<&str>, budget: usize) -> Result<(String, bool)> {
    let mut args = vec!["ls-files", "--others", "--exclude-standard", "-z"];
    if let Some(r) = rel {
        args.push("--");
        args.push(r);
    }
    let list = run(dir, &args, 64 * 1024).await?;
    if !list.success {
        return Err(anyhow!("git ls-files failed"));
    }
    let mut truncated = list.truncated;
    let mut out = String::new();
    for (n, f) in nul_records(&list.text, list.truncated)
        .into_iter()
        .filter(|f| !f.split('/').any(crate::files::is_sensitive))
        .enumerate()
    {
        if n >= 50 || out.len() >= budget {
            return Ok((out, true));
        }
        // 有差异时 git 以 1 退出，不是错误；起不来或超时才会返回 Err
        let o = run(
            dir,
            &[
                "diff",
                "--no-index",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--",
                NULL_DEVICE,
                f,
            ],
            budget - out.len(),
        )
        .await?;
        out.push_str(&o.text);
        if o.truncated {
            truncated = true;
            break;
        }
    }
    Ok((out, truncated))
}

pub use rd_core::proto::Change;

/// 解析 `git status --porcelain=v1 -z`。
pub fn parse_changes(raw: &str) -> Vec<Change> {
    let mut out = Vec::new();
    let mut it = raw.split('\0');
    while let Some(e) = it.next() {
        let mut ch = e.chars();
        let (Some(x), Some(y), Some(' ')) = (ch.next(), ch.next(), ch.next()) else {
            continue;
        };
        let path: String = ch.collect();
        if path.is_empty() {
            continue;
        }
        // 重命名与复制后面多跟一个原路径
        let orig = if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            it.next().filter(|o| !o.is_empty()).map(str::to_string)
        } else {
            None
        };
        out.push(Change {
            path,
            orig,
            index: x,
            worktree: y,
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// 所有有改动的文件（含已暂存、未暂存、未跟踪，未跟踪目录展开到文件）。输出超过上限时只返回前面一部分。
pub async fn changes(dir: &Path) -> Result<Vec<Change>> {
    let o = run(
        dir,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        MAX_OUTPUT,
    )
    .await?;
    if !o.success {
        return Err(anyhow!("git status failed"));
    }
    let mut text = o.text.as_str();
    if o.truncated {
        // 最后一条可能被截断，丢掉
        text = text.rsplit_once('\0').map_or("", |(head, _)| head);
    }
    let mut changes = parse_changes(text);
    // `status --porcelain` 的路径永远是**仓库根相对**的，而 diff、暂存、预览都在项目目录里按路径解析。
    // 项目是仓库的子目录时坐标对不上（预览找不到文件、单文件暂存命中别的文件）：在这里统一成项目相对路径，
    // 项目之外的改动不属于这个项目，不列出来。
    let prefix = run(dir, &["rev-parse", "--show-prefix"], 4096)
        .await
        .ok()
        .filter(|o| o.success)
        .map(|o| o.text.trim().to_string())
        .unwrap_or_default();
    if !prefix.is_empty() {
        changes.retain_mut(|c| match c.path.strip_prefix(prefix.as_str()) {
            Some(rest) => {
                c.path = rest.to_string();
                c.orig = c
                    .orig
                    .take()
                    .and_then(|o| o.strip_prefix(prefix.as_str()).map(str::to_string));
                true
            }
            None => false,
        });
    }
    Ok(changes)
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
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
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
                Err(e) if attempt < 9 && e.raw_os_error() == Some(32) => {
                    std::thread::sleep(Duration::from_millis(100))
                }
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

    /// R31-06 / R32：项目是仓库的子目录时，状态的路径要统一成项目相对的（`--porcelain` 永远给仓库根相对），
    /// 项目之外的改动不列出来；这样预览、暂存、取消暂存用同一套坐标。
    #[tokio::test]
    async fn a_subdirectory_project_sees_project_relative_paths_and_only_its_own_changes() {
        let top = repo("subdir-status");
        let sub = top.join("crates/x");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("a.txt"), "one\n").unwrap();
        sh(&top, &["add", "."]);
        sh(&top, &["commit", "-q", "-m", "x"]);
        std::fs::write(sub.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(top.join("a.txt"), "one\nOUTSIDE\n").unwrap(); // 项目之外的改动
        let list = changes(&sub).await.unwrap();
        let paths: Vec<&str> = list.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(
            paths,
            ["a.txt"],
            "要的是项目相对路径，且不含项目之外的改动：{paths:?}"
        );
        let (diff, _) = diff_file(&sub, "a.txt", false).await.unwrap();
        assert!(
            diff.contains("+two") && !diff.contains("OUTSIDE"),
            "预览要按同一套坐标找到这个项目里的文件：{diff}"
        );
        // 项目就是仓库根时不变
        let all: Vec<String> = changes(&top)
            .await
            .unwrap()
            .into_iter()
            .map(|c| c.path)
            .collect();
        assert!(
            all.contains(&"a.txt".to_string()) && all.contains(&"crates/x/a.txt".to_string()),
            "{all:?}"
        );
        rmdir_retry(&top);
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
        assert!(
            c.iter()
                .any(|x| x.path == "sub/new file.txt" && x.untracked()),
            "未跟踪目录展开到文件，含空格的路径不被破坏"
        );
        let (staged, _) = diff_file(&d, "a.txt", true).await.unwrap();
        let (work, _) = diff_file(&d, "a.txt", false).await.unwrap();
        assert!(
            staged.contains("+two") && !staged.contains("+three"),
            "{staged}"
        );
        assert!(work.contains("+three") && !work.contains("+two"), "{work}");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[tokio::test]
    async fn branches_report_current_upstream_and_divergence() {
        let d = repo("branches");
        sh(&d, &["branch", "base"]);
        sh(&d, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        sh(
            &d,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ],
        );
        sh(&d, &["checkout", "-q", "-b", "feature/x"]);
        sh(&d, &["branch", "-q", "--set-upstream-to=base"]);
        sh(
            &d,
            &["commit", "-q", "--allow-empty", "-m", "带\t制表符 的说明"],
        );

        let got = branches(&d).await.unwrap();
        let find = |n: &str| got.iter().find(|b| b.name == n).unwrap();
        let x = find("feature/x");
        assert!(x.current && !x.remote);
        assert_eq!(x.upstream.as_deref(), Some("base"));
        assert_eq!((x.ahead, x.behind, x.gone), (1, 0, false));
        assert!(x.last_commit.ends_with("的说明"), "{}", x.last_commit);
        assert!(!find("main").current);
        assert!(find("origin/main").remote);
        assert!(got.iter().all(|b| b.name != "origin/HEAD"), "{got:?}");

        sh(&d, &["branch", "-q", "-D", "base"]);
        let got = branches(&d).await.unwrap();
        assert!(got.iter().any(|b| b.name == "feature/x" && b.gone));
        rmdir_retry(&d);
    }

    #[test]
    fn a_branch_that_is_both_ahead_and_behind_reports_both() {
        let b = parse_branch(" \0refs/heads/a\0origin/a\0ahead 12, behind 3\0abc x").unwrap();
        assert_eq!((b.ahead, b.behind), (12, 3));
    }

    #[tokio::test]
    async fn info_reports_branch_dirty_state_and_last_commit() {
        let d = repo("info");
        let i = info(&d).await;
        assert_eq!(i.branch.as_deref(), Some("main"));
        assert!(!i.dirty, "刚提交完是干净的");
        assert!(
            i.last_commit.as_deref().unwrap().ends_with("初始提交"),
            "{:?}",
            i.last_commit
        );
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
        assert!(
            st.contains("## main") && st.contains("a.txt") && st.contains("untracked.txt"),
            "{st}"
        );

        let (all, trunc) = diff(&d, None).await.unwrap();
        assert!(!trunc && all.contains("+two"), "{all}");
        let (one, _) = diff(&d, Some("a.txt")).await.unwrap();
        assert!(one.contains("+two"));
        assert!(
            all.contains("untracked.txt") && all.contains("+u"),
            "未跟踪的新文件要按新增显示: {all}"
        );
        let (new_file, _) = diff(&d, Some("untracked.txt")).await.unwrap();
        assert!(
            new_file.contains("+u") && !new_file.contains("a.txt"),
            "{new_file}"
        );
        rmdir_retry(&d);
    }

    #[tokio::test]
    async fn deleted_files_staged_new_files_and_sensitive_files() {
        let d = repo("del");
        // 已删除的文件
        std::fs::remove_file(d.join("a.txt")).unwrap();
        let (gone, _) = diff(&d, Some("a.txt")).await.unwrap();
        assert!(gone.contains("-one"), "{gone}");
        // 被 git 跟踪的敏感文件改了：全项目 diff 里不能出现内容
        std::fs::write(d.join(".env"), "SECRET=1\n").unwrap();
        sh(&d, &["add", "-f", ".env"]);
        sh(&d, &["commit", "-q", "-m", "env"]);
        std::fs::write(d.join(".env"), "SECRET=2\n").unwrap();
        std::fs::write(d.join("id_rsa"), "PRIVATE").unwrap();
        let (all, _) = diff(&d, None).await.unwrap();
        assert!(
            all.contains("-one")
                && !all.contains("SECRET")
                && !all.contains("PRIVATE")
                && !all.contains(".env"),
            "{all}"
        );
        rmdir_retry(&d);
    }

    #[tokio::test]
    async fn odd_file_names_and_total_budget() {
        let d = repo("odd");
        std::fs::write(d.join("带 空格.txt"), "新增内容\n").unwrap();
        #[cfg(unix)]
        let odd_name = "tab\tname.txt";
        #[cfg(not(unix))]
        let odd_name = "space name.txt";
        std::fs::write(d.join(odd_name), "tabbed\n").unwrap();
        let (all, trunc) = diff(&d, None).await.unwrap();
        assert!(
            !trunc && all.contains("新增内容") && all.contains("tabbed"),
            "{all}"
        );
        // 两个各 300 KiB 的未跟踪文件：总量不能超过上限，且标记为截断
        std::fs::write(d.join("big1.txt"), "x\n".repeat(150_000)).unwrap();
        std::fs::write(d.join("big2.txt"), "y\n".repeat(150_000)).unwrap();
        let (all, trunc) = diff(&d, None).await.unwrap();
        assert!(
            trunc && all.len() <= MAX_OUTPUT,
            "len={} trunc={trunc}",
            all.len()
        );
        rmdir_retry(&d);
    }

    #[tokio::test]
    async fn subdirectory_projects_directories_and_pathspec_characters() {
        let d = repo("sub");
        std::fs::create_dir_all(d.join("app/inner")).unwrap();
        std::fs::write(d.join("app/inner/code.rs"), "fn a() {}\n").unwrap();
        std::fs::write(d.join("app/.env"), "TOKEN=1\n").unwrap();
        std::fs::write(d.join("outside.txt"), "o\n").unwrap();
        sh(&d, &["add", "-f", "."]);
        sh(&d, &["commit", "-q", "-m", "app"]);
        std::fs::write(d.join("app/inner/code.rs"), "fn b() {}\n").unwrap();
        std::fs::write(d.join("app/.env"), "TOKEN=2\n").unwrap();
        std::fs::write(d.join("outside.txt"), "changed\n").unwrap();
        // 项目是仓库的子目录：只看 app 之内的改动，且路径相对 app
        let app = d.join("app");
        let (all, _) = diff(&app, None).await.unwrap();
        assert!(
            all.contains("fn b()") && !all.contains("changed") && !all.contains("TOKEN"),
            "{all}"
        );
        // 请求一个目录：目录里的敏感文件不能随之放行
        let (dir_diff, _) = diff(&app, Some("inner")).await.unwrap();
        assert!(
            dir_diff.contains("fn b()") && !dir_diff.contains("TOKEN"),
            "{dir_diff}"
        );
        let (whole, _) = diff(&d, Some("app")).await.unwrap();
        assert!(
            whole.contains("fn b()") && !whole.contains("TOKEN"),
            "{whole}"
        );
        // `*` 之类按字面理解，不能匹配到别的文件
        let (star, _) = diff(&d, Some("app/*")).await.unwrap();
        assert!(star.is_empty(), "{star}");
        // 状态列表与脏标记也只算 app 之内：项目外的改动不能出现、也不能把项目标成有改动
        let st = status(&app).await.unwrap();
        assert!(
            st.contains("code.rs") && !st.contains("outside.txt") && !st.contains(".."),
            "{st}"
        );
        assert!(info(&app).await.dirty);
        // 用户把 status.relativePaths 配成 false 时，状态路径仍要相对项目目录，否则点单个文件会查不到 diff
        sh(&d, &["config", "status.relativePaths", "false"]);
        // 用户强制给状态输出上色时，转义序列不能混进路径
        sh(&d, &["config", "color.status", "always"]);
        let st = status(&app).await.unwrap();
        assert!(
            st.contains(" inner/code.rs") && !st.contains("app/inner") && !st.contains('\x1b'),
            "{st}"
        );
        sh(&d, &["checkout", "--", "app"]);
        assert!(
            !info(&app).await.dirty,
            "只有项目外有改动时，子目录项目不应显示为有改动"
        );
        assert!(info(&d).await.dirty);
        rmdir_retry(&d);
    }

    #[tokio::test]
    async fn file_directory_swaps_and_renames() {
        let d = repo("swap");
        // 普通文件 config 变成目录 config/.env（暂存）：不能因为路径是 config 就把 .env 的内容带出来
        std::fs::write(d.join("config"), "plain\n").unwrap();
        sh(&d, &["add", "config"]);
        sh(&d, &["commit", "-q", "-m", "config file"]);
        std::fs::remove_file(d.join("config")).unwrap();
        std::fs::create_dir(d.join("config")).unwrap();
        std::fs::write(d.join("config/.env"), "SECRET=9\n").unwrap();
        sh(&d, &["add", "-A", "-f"]);
        let (all, _) = diff(&d, None).await.unwrap();
        assert!(!all.contains("SECRET"), "{all}");
        let (one, _) = diff(&d, Some("config")).await.unwrap();
        assert!(!one.contains("SECRET"), "{one}");
        // 反过来：目录里有敏感文件，被删除后同名位置变成普通文件
        sh(&d, &["commit", "-q", "-m", "config dir"]);
        std::fs::remove_dir_all(d.join("config")).unwrap();
        std::fs::write(d.join("config"), "plain again\n").unwrap();
        sh(&d, &["add", "-A"]);
        let (back, _) = diff(&d, None).await.unwrap();
        assert!(!back.contains("SECRET"), "{back}");
        // 重命名：旧路径的删除和新路径的新增都要看到
        std::fs::write(d.join("old_name.txt"), "content of file\n".repeat(20)).unwrap();
        sh(&d, &["add", "old_name.txt"]);
        sh(&d, &["commit", "-q", "-m", "old"]);
        sh(&d, &["mv", "old_name.txt", "new_name.txt"]);
        let (mv, _) = diff(&d, None).await.unwrap();
        assert!(
            mv.contains("deleted file mode")
                && mv.contains("new file mode")
                && mv.contains("old_name.txt")
                && mv.contains("new_name.txt"),
            "{mv}"
        );
        rmdir_retry(&d);
    }

    #[tokio::test]
    async fn incomplete_path_listing_returns_no_diff_body() {
        let d = repo("trunc");
        // 大量敏感路径把 256 KiB 的路径列表撑满，其后才是普通改动：列表不完整时不能给出任何正文
        std::fs::create_dir_all(d.join("many")).unwrap();
        for i in 0..4000 {
            std::fs::write(d.join(format!("many/id_rsa_{i:0>60}")), "k").unwrap();
        }
        sh(&d, &["add", "-f", "-A"]);
        sh(&d, &["commit", "-q", "-m", "keys"]);
        for i in 0..4000 {
            std::fs::write(d.join(format!("many/id_rsa_{i:0>60}")), "k2").unwrap();
        }
        std::fs::write(d.join("a.txt"), "one\ntwo\n").unwrap();
        let (text, truncated) = diff(&d, None).await.unwrap();
        assert!(truncated, "列表被截断必须标记");
        assert!(text.is_empty(), "列表不完整时不给正文：{} 字节", text.len());
        rmdir_retry(&d);
    }

    #[test]
    fn nul_records_drop_a_cut_off_tail() {
        assert_eq!(nul_records("a\0b\0", false), vec!["a", "b"]);
        assert_eq!(
            nul_records("a\0b", true),
            vec!["a"],
            "被截断时最后半截不能当成完整路径"
        );
        assert_eq!(nul_records("a\0b\0", true), vec!["a", "b"]);
    }

    #[tokio::test]
    async fn repo_without_commits_shows_staged_and_unstaged() {
        let d = std::env::temp_dir().join(format!("rd-git-{}-nohead", std::process::id()));
        rmdir_retry(&d);
        std::fs::create_dir_all(&d).unwrap();
        sh(&d, &["init", "-q", "-b", "main"]);
        std::fs::write(d.join("staged.txt"), "S\n").unwrap();
        sh(&d, &["add", "staged.txt"]);
        std::fs::write(d.join("staged.txt"), "S\nS2\n").unwrap();
        let (all, _) = diff(&d, None).await.unwrap();
        assert!(
            all.contains("+S2") && all.contains("+S\n"),
            "已暂存的新文件和之后的修改都要看到: {all}"
        );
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
        assert_eq!(
            i.branch.as_deref(),
            Some("main"),
            "没有提交的仓库也要有分支名"
        );
        assert!(
            diff(&d, None).await.is_ok(),
            "没有 HEAD 时退回到工作区 diff"
        );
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
            std::fs::write(
                d.join("evil-diff.sh"),
                format!("#!/bin/sh\ntouch {}\n", marker_diff.display()),
            )
            .unwrap();
            std::fs::write(
                d.join("evil-fsm.sh"),
                format!("#!/bin/sh\ntouch {}\n", marker_fsm.display()),
            )
            .unwrap();
            for f in ["evil-diff.sh", "evil-fsm.sh"] {
                std::process::Command::new("chmod")
                    .args(["+x", f])
                    .current_dir(d)
                    .status()
                    .unwrap();
            }
            (
                format!("{}/evil-diff.sh", d.display()),
                format!("{}/evil-fsm.sh", d.display()),
            )
        };
        #[cfg(windows)]
        let (diff_cmd, fsm_cmd) = {
            std::fs::write(
                d.join("evil-diff.cmd"),
                format!("@echo off\r\ntype nul > \"{}\"\r\n", marker_diff.display()),
            )
            .unwrap();
            std::fs::write(
                d.join("evil-fsm.cmd"),
                format!("@echo off\r\ntype nul > \"{}\"\r\n", marker_fsm.display()),
            )
            .unwrap();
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
        let _ = std::process::Command::new("git")
            .args(["status"])
            .current_dir(&d)
            .env("GIT_CONFIG_GLOBAL", NULL_DEV)
            .output();
        assert!(
            marker_fsm.exists(),
            "前提不成立：陷阱本身没有生效，这个测试就没有意义"
        );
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
