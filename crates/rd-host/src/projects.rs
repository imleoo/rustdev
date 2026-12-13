//! 在宿主机配置的根目录下发现 git 项目。
//!
//! 客户端永远看不到绝对路径：它拿到的是 `根序号:相对路径` 形式的不透明 ID，只能原样回传，
//! 宿主机每次都重新解析并校验该 ID 仍指向根目录内的一个 git 仓库。

use crate::git;
use anyhow::{anyhow, bail, Context, Result};
use rd_core::proto::ProjectInfo;
use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use tokio::{sync::Semaphore, task::JoinSet};

const MAX_DEPTH: usize = 3;
const MAX_VISITED: usize = 20_000;
const MAX_PROJECTS: usize = 300;
/// 扫描时跳过的目录：体量大、不会是项目，或者是系统目录。
const SKIP: &[&str] = &[
    "node_modules", "target", "venv", "__pycache__", "build", "dist", "Library", "Applications", "Pictures", "Movies", "Music", ".Trash",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub rel: String,
    pub dir: PathBuf,
}

fn is_repo(dir: &Path) -> bool {
    dir.join(".git").exists() // 普通仓库是目录，worktree 与 submodule 是文件
}

fn rel_string(rel: &Path) -> String {
    if rel.as_os_str().is_empty() {
        ".".into()
    } else {
        rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
    }
}

/// 扫描所有根目录。不跟随符号链接，不进入隐藏目录与 [`SKIP`]，找到仓库后不再向下找嵌套仓库。
pub fn scan(roots: &[PathBuf]) -> Vec<Project> {
    let mut out = Vec::new();
    let mut visited = 0usize;
    for (ri, root) in roots.iter().enumerate() {
        let mut stack = vec![(root.clone(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            visited += 1;
            if visited > MAX_VISITED || out.len() >= MAX_PROJECTS {
                return out;
            }
            if is_repo(&dir) {
                let rel = dir.strip_prefix(root).unwrap_or(Path::new("")).to_path_buf();
                let rel_s = rel_string(&rel);
                let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| rel_s.clone());
                out.push(Project { id: format!("{ri}:{rel_s}"), name, rel: rel_s, dir });
                continue;
            }
            if depth >= MAX_DEPTH {
                continue;
            }
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || SKIP.contains(&name.as_str()) {
                    continue;
                }
                // symlink_metadata 不跟随链接：链接目录不进入
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    stack.push((e.path(), depth + 1));
                }
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// 把客户端回传的 ID 解析成项目目录，并确认它仍在根目录内且是 git 仓库。
pub fn resolve(roots: &[PathBuf], id: &str) -> Result<PathBuf> {
    let (ri, rel) = id.split_once(':').ok_or_else(|| anyhow!("bad project id"))?;
    let root = roots.get(ri.parse::<usize>().map_err(|_| anyhow!("bad project id"))?).ok_or_else(|| anyhow!("unknown project"))?;
    let mut dir = root.canonicalize().context("project root")?;
    let root_real = dir.clone();
    for c in Path::new(rel).components() {
        match c {
            Component::Normal(n) => dir.push(n),
            Component::CurDir => {}
            _ => bail!("bad project id"),
        }
    }
    let real = dir.canonicalize().map_err(|_| anyhow!("unknown project"))?;
    if !real.starts_with(&root_real) || !is_repo(&real) {
        bail!("unknown project");
    }
    Ok(real)
}

/// 扫描并取每个项目的 git 摘要。git 调用并发执行但限制并发数。
pub async fn list(roots: Arc<Vec<PathBuf>>) -> Vec<ProjectInfo> {
    let projects = tokio::task::spawn_blocking(move || scan(&roots)).await.unwrap_or_default();
    let gate = Arc::new(Semaphore::new(6));
    let mut set = JoinSet::new();
    for p in projects {
        let gate = gate.clone();
        set.spawn(async move {
            let _permit = gate.acquire().await;
            let info = git::info(&p.dir).await;
            ProjectInfo {
                id: p.id,
                name: p.name,
                rel_path: p.rel,
                branch: info.branch,
                dirty: info.dirty,
                last_commit: info.last_commit,
                last_commit_time: info.last_commit_time,
            }
        });
    }
    let mut out = Vec::new();
    while let Some(Ok(i)) = set.join_next().await {
        out.push(i);
    }
    // 最近有提交的排前面，没有提交时间的排后面
    out.sort_by(|a, b| b.last_commit_time.cmp(&a.last_commit_time).then_with(|| a.name.cmp(&b.name)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("rd-proj-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn repo(p: &Path) {
        std::fs::create_dir_all(p.join(".git")).unwrap();
    }

    /// 指向 `target` 的目录链接：Unix 上是符号链接；Windows 上用目录连接点（`mklink /J`），
    /// 它和符号链接一样能把项目外的目录接进来，而且创建它不需要管理员权限。
    fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let ok = std::process::Command::new("cmd").args(["/d", "/c", "mklink", "/J"]).arg(link).arg(target).status().unwrap().success();
            assert!(ok, "mklink /J {} -> {}", link.display(), target.display());
        }
    }

    #[test]
    fn finds_repos_up_to_depth_three_and_skips_noise() {
        let root = tmp("scan");
        repo(&root.join("a"));
        repo(&root.join("group/b"));
        repo(&root.join("g1/g2/c")); // 深度 3，可发现
        repo(&root.join("g1/g2/g3/too-deep")); // 深度 4，不扫
        repo(&root.join("node_modules/pkg"));
        repo(&root.join("target/x"));
        repo(&root.join(".hidden/h"));
        repo(&root.join("a/nested-inside-repo")); // 仓库内部的嵌套仓库不单独列出
        std::fs::create_dir_all(root.join("plain/dir")).unwrap();
        let ids: Vec<String> = scan(std::slice::from_ref(&root)).into_iter().map(|p| p.id).collect();
        assert_eq!(ids, vec!["0:a", "0:g1/g2/c", "0:group/b"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn root_itself_can_be_a_project_and_linked_dirs_are_not_followed() {
        let root = tmp("self");
        repo(&root);
        assert_eq!(scan(std::slice::from_ref(&root))[0].id, "0:.");

        let other = tmp("elsewhere");
        repo(&other.join("secret-repo"));
        let root2 = tmp("links");
        link_dir(&other, &root2.join("link"));
        assert!(scan(std::slice::from_ref(&root2)).is_empty(), "不跟随链接目录");
        for d in [root, other, root2] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn resolve_accepts_known_projects_and_rejects_everything_else() {
        let root = tmp("resolve");
        repo(&root.join("app"));
        std::fs::create_dir_all(root.join("not-a-repo")).unwrap();
        let outside = tmp("outside");
        repo(&outside.join("evil"));
        link_dir(&outside.join("evil"), &root.join("evil-link"));
        let roots = vec![root.clone()];

        assert!(resolve(&roots, "0:app").unwrap().ends_with("app"));
        let mut bad_ids = vec!["0:not-a-repo", "0:../outside", "0:/etc", "1:app", "x:app", "app", "0:evil-link", "0:app/../not-a-repo", "-1:app", "0:nope"];
        if cfg!(windows) {
            // 反斜杠是 Windows 的分隔符，`..` 与盘符、UNC 前缀同样要被拒绝
            bad_ids.extend(["0:..\\outside", "0:C:\\Windows", "0:\\\\server\\share"]);
        }
        for bad in bad_ids {
            assert!(resolve(&roots, bad).is_err(), "应拒绝：{bad:?}");
        }
        for d in [root, outside] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }
}
