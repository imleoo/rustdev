//! 协议 8 的项目请求（[`ProjectRequest`]）：项目元数据、文件操作、文本写入、git 读写。
//! 路径一律走 `files` 的防线（项目内、非敏感）；git 写操作走 [`crate::git_write`]。

use crate::{files, git, git_write, projects::ProjectRegistry, simplified_path};
use anyhow::{anyhow, bail, Result};
use rd_core::proto::{
    ProjectMeta, ProjectRequest, ProjectResult, PushPreview, FEATURE_FILE_OPS, FEATURE_GIT_WRITE,
    FEATURE_WRITE_TEXT,
};
use std::{path::Path, sync::Arc};

/// 等用户确认中的推送计划：每条连接各一份。计划里有带口令的推送地址，不下发给客户端。
#[derive(Default)]
pub struct Plans {
    next: u64,
    pending: Option<(u64, String, git_write::PushPlan)>,
}

pub async fn handle(
    projects: &Arc<ProjectRegistry>,
    plans: &mut Plans,
    req: ProjectRequest,
) -> ProjectResult {
    // 自动发现的项目要扫根目录才能定位，放到阻塞线程池
    let (registry, id) = (projects.clone(), req.project().to_string());
    let dir = match blocking(move || registry.resolve(&id)).await {
        Ok(d) => d,
        Err(e) => return ProjectResult::Failed(format!("{e:#}")),
    };
    run(&dir, plans, req)
        .await
        .unwrap_or_else(|e| ProjectResult::Failed(format!("{e:#}")))
}

/// 文件系统操作放到阻塞线程池。
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| anyhow!("task failed: {e}"))?
}

fn child(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

/// 路径里任何一段是敏感名称（`.env`、私钥…）。远程通道看不到这些，也就不能让它操作。
fn hidden(path: &str) -> bool {
    path.trim_end_matches('/')
        .split('/')
        .any(files::is_sensitive)
}

async fn run(dir: &Path, plans: &mut Plans, req: ProjectRequest) -> Result<ProjectResult> {
    use ProjectRequest as Q;
    use ProjectResult as R;
    let owned = dir.to_path_buf();
    Ok(match req {
        Q::Meta { .. } => R::Meta(meta(dir).await),
        Q::CreateFile { parent, name, .. } => {
            let rel = child(&parent, &name);
            let out = rel.clone();
            blocking(move || files::create_file(&owned, &rel).map(drop)).await?;
            R::Path(out)
        }
        Q::CreateDir { parent, name, .. } => {
            let rel = child(&parent, &name);
            let out = rel.clone();
            blocking(move || files::create_dir(&owned, &rel).map(drop)).await?;
            R::Path(out)
        }
        Q::Rename { path, new_name, .. } => {
            let parent = path.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            let out = child(parent, &new_name);
            blocking(move || files::rename_entry(&owned, &path, &new_name).map(drop)).await?;
            R::Path(out)
        }
        Q::Identify { path, .. } => {
            let id = blocking(move || files::entry_identity(&owned, &path)).await?;
            R::Identity(id.to_token())
        }
        Q::Delete { path, expect, .. } => {
            let id = files::EntryId::from_token(expect);
            blocking(move || files::delete_entry_expecting(&owned, &path, &id)).await?;
            R::Deleted
        }
        Q::WriteText {
            path,
            data,
            base_rev,
            ..
        } => {
            let (_, rev) =
                blocking(move || files::save_local(&owned, &path, &data, &base_rev)).await?;
            R::Written { rev }
        }
        Q::Diff { path, staged, .. } => {
            let path = files::clean_rel(&path)?;
            let untracked = !staged
                && git::changes(dir)
                    .await?
                    .iter()
                    .any(|c| c.path == path && c.untracked());
            // 未跟踪的文件 `git diff` 什么也不给：走整体 diff 的那条路，按“全部新增”显示
            let (text, truncated) = if untracked {
                git::diff(dir, Some(&path)).await?
            } else {
                git::diff_file(dir, &path, staged).await?
            };
            R::Diff { text, truncated }
        }
        Q::Stage { paths, .. } => op(git_write::stage(dir, &clean_all(&paths)?).await?),
        Q::Unstage { paths, .. } => op(git_write::unstage(dir, &clean_all(&paths)?).await?),
        // 只暂存界面上看得到的改动：`add -A .` 会把没被忽略的 `.env` 一起暂存进去
        Q::StageAll { .. } => {
            let paths: Vec<String> = visible_changes(dir)
                .await?
                .into_iter()
                .filter(|c| c.unstaged() || c.untracked())
                .flat_map(|c| [Some(c.path), c.orig])
                .flatten()
                .collect();
            if paths.is_empty() {
                R::GitOp {
                    ok: true,
                    output: String::new(),
                }
            } else {
                op(git_write::stage(dir, &paths).await?)
            }
        }
        Q::UnstageAll { .. } => op(git_write::unstage_all(dir).await?),
        Q::CommitBase { .. } => R::CommitBase(git_write::commit_base(dir).await?),
        Q::Commit { message, base, .. } => {
            // 暂存区里有远程看不到的敏感文件（在宿主机本地暂存的）：不能让用户提交一份没看全的内容
            if git::changes(dir)
                .await?
                .iter()
                .any(|c| c.staged() && hidden(&c.path))
            {
                bail!("the index contains sensitive files that cannot be reviewed remotely; commit on the host");
            }
            op(git_write::commit_expecting(dir, &message, &base).await?)
        }
        Q::PushPlan { project } => {
            let plan = git_write::push_plan(dir).await?;
            plans.next += 1;
            let preview = PushPreview {
                plan: plans.next,
                branch: plan.branch.clone(),
                remote: plan.remote.clone(),
                remote_branch: plan.remote_branch.clone(),
                new_upstream: plan.new_upstream,
                ahead: plan.ahead as u64,
                commits: plan.commits.clone(),
                url: plan.url.clone(),
            };
            plans.pending = Some((plans.next, project, plan));
            R::PushPlan(preview)
        }
        Q::Push { project, plan } => match plans.pending.take() {
            Some((id, p, stored)) if id == plan && p == project => {
                op(git_write::push(dir, &stored).await?)
            }
            _ => bail!("the push confirmation expired; check the plan again"),
        },
    })
}

fn op(o: git_write::Out) -> ProjectResult {
    ProjectResult::GitOp {
        ok: o.ok,
        output: o.text,
    }
}

fn clean_all(paths: &[String]) -> Result<Vec<String>> {
    if paths.is_empty() {
        bail!("no paths");
    }
    paths.iter().map(|p| files::clean_rel(p)).collect()
}

async fn visible_changes(dir: &Path) -> Result<Vec<git::Change>> {
    let mut c = git::changes(dir).await?;
    c.retain(|c| !hidden(&c.path) && !c.orig.as_deref().is_some_and(hidden));
    Ok(c)
}

async fn meta(dir: &Path) -> ProjectMeta {
    let (changes, info, ignored) =
        tokio::join!(visible_changes(dir), git::info(dir), git::ignored(dir));
    let (changes, git_error) = match changes {
        Ok(c) => (c, None),
        Err(e) => (vec![], Some(format!("{e:#}"))),
    };
    let mut ignored = ignored.unwrap_or_default();
    ignored.retain(|p| !hidden(p));
    ProjectMeta {
        root: simplified_path(dir.to_path_buf()).display().to_string(),
        ignored,
        branch: info.branch,
        changes,
        git_error,
        features: FEATURE_FILE_OPS | FEATURE_WRITE_TEXT | FEATURE_GIT_WRITE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?}");
    }

    async fn ask(reg: &Arc<ProjectRegistry>, req: ProjectRequest) -> ProjectResult {
        handle(reg, &mut Plans::default(), req).await
    }

    #[tokio::test]
    async fn sensitive_files_are_never_listed_written_staged_or_committed() {
        let d = std::env::temp_dir().join(format!("rd-ops-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        sh(&d, &["init", "-q", "-b", "main"]);
        sh(&d, &["config", "user.name", "t"]);
        sh(&d, &["config", "user.email", "t@t"]);
        sh(&d, &["config", "commit.gpgsign", "false"]);
        for (f, t) in [(".gitignore", "*.log\n.env.local\n"), (".env", "S=1")] {
            std::fs::write(d.join(f), t).unwrap();
        }
        std::fs::write(d.join(".env.local"), "x").unwrap();
        std::fs::write(d.join("a.log"), "x").unwrap();
        std::fs::write(d.join("a.rs"), "x").unwrap();
        let reg = ProjectRegistry::from_dirs(std::slice::from_ref(&d));
        let p = reg.list()[0].id.clone();
        let project = || p.clone();

        let ProjectResult::Meta(m) = ask(&reg, ProjectRequest::Meta { project: project() }).await
        else {
            panic!("meta")
        };
        assert_eq!(m.ignored, ["a.log"], "忽略列表里不能带敏感名称");
        assert!(!m.changes.iter().any(|c| c.path == ".env"), "{m:?}");

        for req in [
            ProjectRequest::CreateFile {
                project: project(),
                parent: ".git/hooks".into(),
                name: "pre-commit".into(),
            },
            ProjectRequest::CreateFile {
                project: project(),
                parent: "".into(),
                name: "../x".into(),
            },
            ProjectRequest::WriteText {
                project: project(),
                path: ".env".into(),
                data: b"S=2".to_vec(),
                base_rev: files::rev_of(b"S=1"),
            },
            ProjectRequest::Stage {
                project: project(),
                paths: vec![".env".into()],
            },
        ] {
            let r = ask(&reg, req.clone()).await;
            assert!(matches!(r, ProjectResult::Failed(_)), "{req:?} → {r:?}");
        }

        ask(&reg, ProjectRequest::StageAll { project: project() }).await;
        let staged: Vec<String> = git::changes(&d)
            .await
            .unwrap()
            .into_iter()
            .filter(|c| c.staged())
            .map(|c| c.path)
            .collect();
        assert!(staged.contains(&"a.rs".to_string()), "{staged:?}");
        assert!(!staged.contains(&".env".to_string()), "{staged:?}");

        // 在宿主机本地暂存了 .env：远程看不到它，不能提交
        sh(&d, &["add", ".env"]);
        let ProjectResult::CommitBase(base) =
            ask(&reg, ProjectRequest::CommitBase { project: project() }).await
        else {
            panic!("base")
        };
        let r = ask(
            &reg,
            ProjectRequest::Commit {
                project: project(),
                message: "m".into(),
                base,
            },
        )
        .await;
        assert!(matches!(r, ProjectResult::Failed(_)), "{r:?}");
        let r = ask(
            &reg,
            ProjectRequest::Push {
                project: project(),
                plan: 1,
            },
        )
        .await;
        assert!(
            matches!(r, ProjectResult::Failed(_)),
            "没确认过的推送：{r:?}"
        );
        std::fs::remove_dir_all(d).unwrap();
    }
}
