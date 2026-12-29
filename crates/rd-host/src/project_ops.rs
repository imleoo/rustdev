//! 协议 8 的项目请求（[`ProjectRequest`]）：项目元数据、文件操作、文本写入、git 读写。
//! 路径一律走 `files` 的防线（项目内、非敏感）；git 写操作走 [`crate::git_write`]。

use crate::{
    files, git, git_write, projects::ProjectRegistry, search, simplified_path,
    workspace::ProjectRoots,
};
use anyhow::{anyhow, bail, Result};
use rd_core::msg;
use rd_core::proto::{
    ProjectMeta, ProjectRequest, ProjectResult, PushPreview, SearchHit, BYTES_CHUNK,
    MAX_PREVIEW_BYTES,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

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
    let roots = match blocking(move || registry.resolve_roots(&id)).await {
        Ok(r) => r,
        Err(e) => return ProjectResult::Failed(format!("{e:#}")),
    };
    run(&roots, plans, req)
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

/// 虚拟路径换成 (根, 根内路径) 的自有副本，好交给阻塞线程。
fn at(roots: &ProjectRoots, rel: &str) -> Result<(PathBuf, String)> {
    let (dir, inner) = roots.locate(rel)?;
    Ok((dir.to_path_buf(), inner))
}

async fn run(
    roots: &ProjectRoots,
    plans: &mut Plans,
    req: ProjectRequest,
) -> Result<ProjectResult> {
    use ProjectRequest as Q;
    use ProjectResult as R;
    let dir = roots.primary().dir.as_path();
    let owned = dir.to_path_buf();
    Ok(match req {
        Q::Meta { .. } => R::Meta(workspace_meta(roots).await),
        Q::CreateFile { parent, name, .. } => {
            let rel = child(&parent, &name);
            let out = rel.clone();
            let (d, rel) = at(roots, &rel)?;
            blocking(move || files::create_file(&d, &rel).map(drop)).await?;
            R::Path(out)
        }
        Q::CreateDir { parent, name, .. } => {
            let rel = child(&parent, &name);
            let out = rel.clone();
            let (d, rel) = at(roots, &rel)?;
            blocking(move || files::create_dir(&d, &rel).map(drop)).await?;
            R::Path(out)
        }
        Q::Rename { path, new_name, .. } => {
            let parent = path.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            let out = child(parent, &new_name);
            let (d, path) = at(roots, &path)?;
            blocking(move || files::rename_entry(&d, &path, &new_name).map(drop)).await?;
            R::Path(out)
        }
        Q::Identify { path, .. } => {
            let (d, path) = at(roots, &path)?;
            let id = blocking(move || files::entry_identity(&d, &path)).await?;
            R::Identity(id.to_token())
        }
        Q::Delete { path, expect, .. } => {
            let id = files::EntryId::from_token(expect);
            let (d, path) = at(roots, &path)?;
            blocking(move || files::delete_entry_expecting(&d, &path, &id)).await?;
            R::Deleted
        }
        Q::WriteText {
            path,
            data,
            base_rev,
            ..
        } => {
            let (d, path) = at(roots, &path)?;
            let (_, rev) = blocking(move || files::save_local(&d, &path, &data, &base_rev)).await?;
            R::Written { rev }
        }
        Q::Diff { path, staged, .. } => {
            let path = files::clean_rel(&roots.in_primary(&path)?)?;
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
        Q::Stage { paths, .. } => op(git_write::stage(dir, &repo_paths(roots, &paths)?).await?),
        Q::Unstage { paths, .. } => op(git_write::unstage(dir, &repo_paths(roots, &paths)?).await?),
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
        Q::Files { .. } => {
            let roots = roots.clone();
            R::Files(blocking(move || Ok(all_files(&roots))).await?)
        }
        Q::Search { query, limit, .. } => {
            let roots = roots.clone();
            let limit = (limit as usize).min(MAX_HITS);
            R::Hits(blocking(move || Ok(search_all(&roots, &query, limit))).await?)
        }
        Q::ReadBytes { path, offset, .. } => {
            let (d, path) = at(roots, &path)?;
            blocking(move || read_bytes(&d, &path, offset)).await?
        }
        Q::Format { path, text, .. } => {
            let (d, path) = at(roots, &path)?;
            // 敏感名称远程看不到，也就不让它决定在哪个目录里跑格式化器
            if hidden(&path) {
                bail!("{}", msg!(FmtUnsupported, path));
            }
            R::Formatted {
                text: crate::format::format(&d, &path, &text).await?,
            }
        }
        Q::Status { .. } => ProjectResult::Status(git::status(&owned).await?),
        Q::DiffHead { path, .. } => {
            let path = path.map(|p| roots.in_primary(&p)).transpose()?;
            let (text, truncated) = diff_head(&owned, path).await?;
            ProjectResult::Diff { text, truncated }
        }
    })
}

/// 相对 HEAD 的 diff；给了路径先校验，再换成相对项目根的规范路径传给 git。
async fn diff_head(dir: &Path, path: Option<String>) -> Result<(String, bool)> {
    let Some(p) = path else {
        return git::diff(dir, None).await;
    };
    let d = dir.to_path_buf();
    let rel = blocking(move || {
        // 文件已被删除时 safe_join 的 canonicalize 会失败；这时退回字面校验，让删除的文件也能看 diff
        let Ok(real) = files::safe_join(&d, &p) else {
            return files::clean_rel(&p);
        };
        let root = d.canonicalize()?;
        Ok(real
            .strip_prefix(&root)
            .map(|r| r.to_string_lossy().into_owned())
            .unwrap_or_default())
    })
    .await?;
    git::diff(dir, Some(&rel)).await
}

const MAX_HITS: usize = 500;

/// 一条应答放得下的文件清单：路径总长超过上限就截断（单条消息上限 4 MB）。
const MAX_LIST_BYTES: usize = 2 * 1024 * 1024;

fn visible_files(root: &Path) -> Vec<String> {
    search::project_files(root, search::FILE_LIMIT)
        .into_iter()
        .filter(|p| !hidden(p))
        .collect()
}

/// 所有根的文件清单（虚拟路径），数量和总字节数按整个项目限制。
fn all_files(roots: &ProjectRoots) -> Vec<String> {
    let mut used = 0;
    roots
        .all()
        .iter()
        .flat_map(|r| {
            visible_files(&r.dir)
                .into_iter()
                .map(move |p| roots.join(r, &p))
        })
        .take(search::FILE_LIMIT)
        .take_while(|p| {
            used += p.len() + 4;
            used <= MAX_LIST_BYTES
        })
        .collect()
}

fn search_all(roots: &ProjectRoots, query: &str, limit: usize) -> Vec<SearchHit> {
    let mut hits: Vec<SearchHit> = Vec::new();
    for r in roots.all() {
        let found = search::search(
            files::Access::Remote,
            &r.dir,
            &visible_files(&r.dir),
            query,
            limit - hits.len(),
        );
        hits.extend(found.into_iter().map(|mut h| {
            h.rel = roots.join(r, &h.rel);
            h
        }));
        if hits.len() >= limit {
            break;
        }
    }
    hits
}

fn read_bytes(root: &Path, path: &str, offset: u64) -> Result<ProjectResult> {
    use std::io::{Read, Seek, SeekFrom};
    let real = files::safe_join(root, path)?;
    let md = std::fs::metadata(&real)?;
    if !md.is_file() {
        bail!("not a regular file");
    }
    if md.len() > MAX_PREVIEW_BYTES {
        bail!("file is too large to preview remotely");
    }
    let mut f = std::fs::File::open(&real)?;
    f.seek(SeekFrom::Start(offset))?;
    let mut data = Vec::new();
    f.take(BYTES_CHUNK as u64).read_to_end(&mut data)?;
    Ok(ProjectResult::Bytes {
        data,
        total: md.len(),
    })
}

fn op(o: git_write::Out) -> ProjectResult {
    ProjectResult::GitOp {
        ok: o.ok,
        output: o.text,
    }
}

fn repo_paths(roots: &ProjectRoots, paths: &[String]) -> Result<Vec<String>> {
    if paths.is_empty() {
        bail!("no paths");
    }
    paths
        .iter()
        .map(|p| files::clean_rel(&roots.in_primary(p)?))
        .collect()
}

async fn visible_changes(dir: &Path) -> Result<Vec<git::Change>> {
    let mut c = git::changes(dir).await?;
    c.retain(|c| !hidden(&c.path) && !c.orig.as_deref().is_some_and(hidden));
    Ok(c)
}

/// 主目录的 git 状态（改动路径换成虚拟路径），忽略清单合并所有根。
async fn workspace_meta(roots: &ProjectRoots) -> ProjectMeta {
    let primary = roots.primary();
    let mut m = meta(&primary.dir).await;
    if !roots.is_workspace() {
        return m;
    }
    for c in &mut m.changes {
        c.path = roots.join(primary, &c.path);
        c.orig = c.orig.take().map(|o| roots.join(primary, &o));
    }
    let mut ignored = Vec::new();
    for r in roots.all() {
        let found = git::ignored(&r.dir).await.unwrap_or_default();
        ignored.extend(
            found
                .into_iter()
                .filter(|p| !hidden(p))
                .map(|p| roots.join(r, &p)),
        );
    }
    m.ignored = ignored;
    m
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

        let ProjectResult::Files(list) =
            ask(&reg, ProjectRequest::Files { project: project() }).await
        else {
            panic!("files")
        };
        assert!(list.contains(&"a.rs".to_string()), "{list:?}");
        assert!(!list.iter().any(|p| p.starts_with(".env")), "{list:?}");
        let ProjectResult::Hits(hits) = ask(
            &reg,
            ProjectRequest::Search {
                project: project(),
                query: "S=1".into(),
                limit: 10,
            },
        )
        .await
        else {
            panic!("search")
        };
        assert!(hits.is_empty(), "搜索不能读敏感文件：{hits:?}");
        let r = ask(
            &reg,
            ProjectRequest::ReadBytes {
                project: project(),
                path: ".env".into(),
                offset: 0,
            },
        )
        .await;
        assert!(matches!(r, ProjectResult::Failed(_)), "{r:?}");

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

    #[tokio::test]
    async fn a_workspace_addresses_files_of_every_folder_by_folder_name() {
        let d = std::env::temp_dir().join(format!("rd-ops-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for p in ["api", "web"] {
            std::fs::create_dir_all(d.join(p)).unwrap();
        }
        sh(&d.join("api"), &["init", "-q", "-b", "main"]);
        std::fs::write(d.join("api/a.rs"), "needle one\n").unwrap();
        std::fs::write(d.join("web/b.ts"), "needle two\n").unwrap();
        std::fs::write(d.join("web/.env"), "needle secret\n").unwrap();
        let file = d.join("shop.code-workspace");
        std::fs::write(&file, r#"{"folders":[{"path":"api"},{"path":"web"}]}"#).unwrap();
        let reg = ProjectRegistry::new();
        let p = reg.open_workspace(&file).unwrap();
        assert_eq!(p.name, "shop");
        let project = || p.id.clone();

        let ProjectResult::Files(mut files) =
            ask(&reg, ProjectRequest::Files { project: project() }).await
        else {
            panic!("files")
        };
        files.sort();
        assert_eq!(files, ["api/a.rs", "web/b.ts"]);

        let ProjectResult::Hits(hits) = ask(
            &reg,
            ProjectRequest::Search {
                project: project(),
                query: "needle".into(),
                limit: 10,
            },
        )
        .await
        else {
            panic!("search")
        };
        let found: Vec<_> = hits.iter().map(|h| h.rel.as_str()).collect();
        assert_eq!(found, ["api/a.rs", "web/b.ts"]);

        let create = |parent: &str, name: &str| ProjectRequest::CreateFile {
            project: project(),
            parent: parent.into(),
            name: name.into(),
        };
        assert!(matches!(
            ask(&reg, create("web", "new.ts")).await,
            ProjectResult::Path(path) if path == "web/new.ts"
        ));
        assert!(d.join("web/new.ts").is_file());
        for (parent, name) in [("", "top.txt"), ("web/../api", "x"), ("nope", "x")] {
            assert!(
                matches!(
                    ask(&reg, create(parent, name)).await,
                    ProjectResult::Failed(_)
                ),
                "{parent}/{name}"
            );
        }

        // 顶层的文件夹本身不能改名、删除
        for req in [
            ProjectRequest::Rename {
                project: project(),
                path: "web".into(),
                new_name: "w2".into(),
            },
            ProjectRequest::Identify {
                project: project(),
                path: "web".into(),
            },
        ] {
            assert!(matches!(ask(&reg, req).await, ProjectResult::Failed(_)));
        }
        assert!(d.join("web").is_dir());

        // git 只作用于第一个文件夹，改动路径带文件夹名
        let ProjectResult::Meta(m) = ask(&reg, ProjectRequest::Meta { project: project() }).await
        else {
            panic!("meta")
        };
        assert_eq!(m.changes.len(), 1);
        assert_eq!(m.changes[0].path, "api/a.rs");
        let stage = |path: &str| ProjectRequest::Stage {
            project: project(),
            paths: vec![path.into()],
        };
        assert!(matches!(
            ask(&reg, stage("api/a.rs")).await,
            ProjectResult::GitOp { ok: true, .. }
        ));
        assert!(matches!(
            ask(&reg, stage("web/b.ts")).await,
            ProjectResult::Failed(_)
        ));
        let _ = std::fs::remove_dir_all(&d);
    }
}
