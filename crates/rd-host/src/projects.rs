//! 宿主机显式打开的项目目录。
//!
//! 客户端永远看不到绝对路径：它拿到的是不透明的项目 ID，只能原样回传，
//! 宿主机每次都从注册表里查回目录。注册表可在线增删，宿主机连接立即看到变化。
//!
//! 旧版按根目录递归扫描（[`scan`]）只保留给配置迁移使用，运行时不扫描。

use crate::{
    git,
    workspace::{self, ProjectRoots},
};
use anyhow::{anyhow, bail, Context, Result};
use rd_core::proto::ProjectInfo;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Component, Path, PathBuf},
    sync::{Arc, RwLock},
};
use tokio::{sync::Semaphore, task::JoinSet};

const MAX_DEPTH: usize = 3;
const MAX_VISITED: usize = 20_000;
const MAX_PROJECTS: usize = 300;
/// 扫描时跳过的目录：体量大、不会是项目，或者是系统目录。
const SKIP: &[&str] = &[
    "node_modules",
    "target",
    "venv",
    "__pycache__",
    "build",
    "dist",
    "Library",
    "Applications",
    "Pictures",
    "Movies",
    "Music",
    ".Trash",
];
/// Windows 用户目录下不可能是项目的系统目录（家目录自动发现时避免浪费访问预算）。
const SKIP_WINDOWS: &[&str] = &[
    "appdata",
    "$recycle.bin",
    "system volume information",
    "windows",
    "program files",
    "program files (x86)",
    "programdata",
    "recovery",
    "perflogs",
    "msocache",
    "$windows.~bt",
    "$windows.~ws",
    "documents and settings",
];

/// 扫描时是否跳过这个目录名；纯函数，方便在 macOS 上验证 Windows 规则。
fn is_skipped_dir(name: &str, windows: bool) -> bool {
    if name.starts_with('.') || SKIP.contains(&name) {
        return true;
    }
    if windows {
        let lower = name.to_ascii_lowercase();
        return SKIP_WINDOWS.contains(&lower.as_str());
    }
    false
}

/// 目录条目的规范化去重键：Windows 大小写不敏感，需要按小写比较。
fn dir_key(p: &Path) -> String {
    let c = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let s = c.to_string_lossy().into_owned();
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

/// 扫描时是否应该跳过这个目录项：Windows 上跳过目录联接/符号链接（重解析点），防止越出根目录。
fn is_link_dir(path: &Path) -> bool {
    #[cfg(unix)]
    {
        std::fs::symlink_metadata(path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(true)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let mut w: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: w 以 NUL 结尾。
        let attrs =
            unsafe { windows_sys::Win32::Storage::FileSystem::GetFileAttributesW(w.as_mut_ptr()) };
        attrs == u32::MAX
            || (attrs & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: String,
    pub name: String,
    /// 给远端界面看的显示路径；直接打开的目录固定为 `.`，不泄露绝对路径。
    pub rel: String,
    /// 打开时给的路径：目录，或 `.code-workspace` 文件。去重与持久化都用它。
    pub source: PathBuf,
    pub roots: ProjectRoots,
}

impl Project {
    /// 主目录：终端与会话的起始处。单目录项目就是项目目录本身。
    pub fn dir(&self) -> &Path {
        &self.roots.primary().dir
    }

    /// 目录已经不存在（仅本地界面会展示这种条目，远端列表不返回）。
    pub fn missing(&self) -> bool {
        !self.dir().is_dir()
    }

    fn folder(id: String, name: String, rel: String, dir: PathBuf) -> Self {
        Self {
            id,
            name,
            rel,
            source: dir.clone(),
            roots: ProjectRoots::single(dir),
        }
    }
}

/// 持久化在 host.toml 里的已打开项目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedProject {
    pub id: String,
    pub path: String,
}

fn is_repo(dir: &Path) -> bool {
    dir.join(".git").exists() // 普通仓库是目录，worktree 与 submodule 是文件
}

fn rel_string(rel: &Path) -> String {
    if rel.as_os_str().is_empty() {
        ".".into()
    } else {
        rel.components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/")
    }
}

fn new_id() -> Result<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| anyhow!("random: {e}"))?;
    Ok(hex::encode(b))
}

fn name_of(dir: &Path) -> String {
    dir.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir.to_string_lossy().into_owned())
}

fn project_name(source: &Path) -> String {
    match source.extension() {
        Some(e) if e == workspace::EXTENSION => source
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| name_of(source)),
        _ => name_of(source),
    }
}

/// 共享的已打开项目注册表。桌面界面、控制台界面与宿主机进程共用同一份。
#[derive(Debug, Default)]
pub struct ProjectRegistry {
    inner: RwLock<Vec<Project>>,
    /// 手机端可见的自动发现根目录：扫描其中的 git 项目（桌面侧栏只显示显式打开的项目）。
    discovery_roots: RwLock<Vec<PathBuf>>,
    /// 宿主机本机有未保存修改的项目 ID。别的客户端（手机、另一台桌面）不能把它们关掉。
    protected: RwLock<std::collections::HashSet<String>>,
}

impl ProjectRegistry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// 从持久化配置恢复。缺失的目录也保留在本地列表里（带缺失标记），但远端不可见。
    pub fn from_saved(saved: &[SavedProject]) -> Arc<Self> {
        let mut list: Vec<Project> = Vec::new();
        for s in saved {
            if s.id.trim().is_empty() || s.path.trim().is_empty() {
                continue;
            }
            let raw = PathBuf::from(&s.path);
            let source = raw.canonicalize().unwrap_or(raw);
            if list
                .iter()
                .any(|p| p.id == s.id || dir_key(&p.source) == dir_key(&source))
            {
                continue;
            }
            // 读不出来的工作区按单个路径保留：它不是目录，于是显示为缺失
            let roots = ProjectRoots::load(&source)
                .ok()
                .filter(|_| workspace::is_workspace_file(&source))
                .unwrap_or_else(|| ProjectRoots::single(source.clone()));
            list.push(Project {
                id: s.id.clone(),
                name: project_name(&source),
                rel: ".".into(),
                source,
                roots,
            });
        }
        Arc::new(Self {
            inner: RwLock::new(list),
            discovery_roots: RwLock::new(Vec::new()),
            protected: Default::default(),
        })
    }

    /// 每个目录作为一个已打开项目（用于命令行 `--project` 与测试）。
    pub fn from_dirs(dirs: &[PathBuf]) -> Arc<Self> {
        let reg = Self::new();
        for d in dirs {
            let _ = reg.open(d);
        }
        reg
    }

    pub fn list(&self) -> Vec<Project> {
        self.inner.read().map(|v| v.clone()).unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<Project> {
        self.inner.read().ok()?.iter().find(|p| p.id == id).cloned()
    }

    /// 设置远端可自动发现的根目录；只保留存在的目录并去重。
    pub fn set_discovery_roots(&self, roots: Vec<PathBuf>) {
        let mut out: Vec<PathBuf> = Vec::new();
        for r in roots {
            if let Ok(c) = r.canonicalize() {
                if c.is_dir() && !out.iter().any(|x| dir_key(x) == dir_key(&c)) {
                    out.push(c);
                }
            }
        }
        if let Ok(mut guard) = self.discovery_roots.write() {
            *guard = out;
        }
    }

    pub fn discovery_roots(&self) -> Vec<PathBuf> {
        self.discovery_roots
            .read()
            .map(|v| v.clone())
            .unwrap_or_default()
    }

    pub fn saved(&self) -> Vec<SavedProject> {
        self.list()
            .into_iter()
            .map(|p| SavedProject {
                id: p.id,
                path: p.source.to_string_lossy().into_owned(),
            })
            .collect()
    }

    /// 打开一个目录并加入注册表；已经在列表里就返回已有项目（规范化路径去重）。
    pub fn open(&self, path: &Path) -> Result<Project> {
        let dir = path
            .canonicalize()
            .with_context(|| format!("project directory {}", path.display()))?;
        if !dir.is_dir() {
            bail!("not a directory: {}", path.display());
        }
        self.insert(dir.clone(), ProjectRoots::single(dir))
    }

    /// 把一个 `.code-workspace` 文件作为一个多根项目打开；再次打开会重读文件夹列表。
    pub fn open_workspace(&self, path: &Path) -> Result<Project> {
        let file = path
            .canonicalize()
            .with_context(|| format!("workspace file {}", path.display()))?;
        if !workspace::is_workspace_file(&file) {
            bail!("not a .{} file: {}", workspace::EXTENSION, path.display());
        }
        let roots = ProjectRoots::load(&file)?;
        self.insert(file, roots)
    }

    fn insert(&self, source: PathBuf, roots: ProjectRoots) -> Result<Project> {
        let mut guard = self
            .inner
            .write()
            .map_err(|_| anyhow!("project registry poisoned"))?;
        if let Some(existing) = guard
            .iter_mut()
            .find(|p| dir_key(&p.source) == dir_key(&source))
        {
            existing.roots = roots;
            return Ok(existing.clone());
        }
        let mut id = new_id()?;
        while guard.iter().any(|p| p.id == id) {
            id = new_id()?;
        }
        let project = Project {
            id,
            name: project_name(&source),
            rel: ".".into(),
            source,
            roots,
        };
        guard.push(project.clone());
        Ok(project)
    }

    /// 界面每帧登记哪些项目有未保存的修改；见 [`try_remove`](Self::try_remove)。
    pub fn set_protected(&self, ids: std::collections::HashSet<String>) {
        if let Ok(mut g) = self.protected.write() {
            if *g != ids {
                *g = ids;
            }
        }
    }

    /// 给远程客户端用的关闭：项目在宿主机上有未保存的修改时拒绝，避免别处的操作冲掉本机正在编辑的内容。
    pub fn try_remove(&self, id: &str) -> Result<Project> {
        if self.protected.read().is_ok_and(|g| g.contains(id)) {
            bail!("{}", rd_core::msg!(ProjectDirtyOnHost));
        }
        self.remove(id).ok_or_else(|| anyhow!("unknown project"))
    }

    /// 把被关掉的项目放回去（本机还有未保存的修改，不能让别处的关闭把工作区冲掉），并在同一把锁里返回放回后的完整列表：
    /// 放回与读取之间没有空隙，别处的再次关闭不会让调用方拿到一份缺项目的列表。已经在列表里的不重复放。
    pub fn restore_and_list(&self, ps: Vec<Project>) -> Vec<Project> {
        let Ok(mut g) = self.inner.write() else {
            return Vec::new();
        };
        for p in ps {
            if !g.iter().any(|x| x.id == p.id) {
                g.push(p);
            }
        }
        g.clone()
    }

    pub fn remove(&self, id: &str) -> Option<Project> {
        let mut guard = self.inner.write().ok()?;
        let i = guard.iter().position(|p| p.id == id)?;
        Some(guard.remove(i))
    }

    /// 把客户端回传的不透明 ID 解析成当前仍存在的项目目录。
    /// \`d:根序号:相对路径\` 是自动发现的 git 仓库；其余是显式打开的项目 ID。
    pub fn resolve(&self, id: &str) -> Result<PathBuf> {
        Ok(self.resolve_roots(id)?.primary().dir.clone())
    }

    /// 同 [`resolve`](Self::resolve)，但给出项目的全部根目录。
    pub fn resolve_roots(&self, id: &str) -> Result<ProjectRoots> {
        if let Some(rest) = id.strip_prefix("d:") {
            let (ri, rel) = rest
                .split_once(':')
                .ok_or_else(|| anyhow!("bad project id"))?;
            let roots = self.discovery_roots();
            let root = roots
                .get(ri.parse::<usize>().map_err(|_| anyhow!("bad project id"))?)
                .ok_or_else(|| anyhow!("unknown project"))?;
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
            return Ok(ProjectRoots::single(real));
        }
        let p = self.get(id).ok_or_else(|| anyhow!("unknown project"))?;
        if p.missing() {
            bail!("unknown project");
        }
        Ok(p.roots)
    }
}

/// 旧版扫描：在配置的根目录下发现 git 项目，只用于旧配置一次性导入。不跟随符号链接，不进入隐藏目录与 [`SKIP`]，找到仓库后不再向下找嵌套仓库。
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
                let rel = dir
                    .strip_prefix(root)
                    .unwrap_or(Path::new(""))
                    .to_path_buf();
                let rel_s = rel_string(&rel);
                let name = dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| rel_s.clone());
                out.push(Project::folder(format!("{ri}:{rel_s}"), name, rel_s, dir));
                continue;
            }
            if depth >= MAX_DEPTH {
                continue;
            }
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if is_skipped_dir(&name, cfg!(windows)) {
                    continue;
                }
                // 不跟随链接/联接点：链接目录不进入
                if e.file_type().is_ok_and(|t| t.is_dir()) && !is_link_dir(&e.path()) {
                    stack.push((e.path(), depth + 1));
                }
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// 项目目录的集合：显式打开的项目 + 自动发现根目录下的 git 仓库。
/// 同一目录只出现一次，显式打开的项目优先；缺失目录不返回。
/// `scan` 最多访问 20000 个目录，网络盘或冷缓存下可能慢，调用方负责放进 [`blocking`]。
fn collect(registry: &ProjectRegistry) -> Vec<Project> {
    let opened: Vec<Project> = registry
        .list()
        .into_iter()
        .filter(|p| !p.missing())
        .collect();
    let roots = registry.discovery_roots();
    let mut projects = opened;
    if !roots.is_empty() {
        let mut seen: HashSet<String> = projects.iter().map(|p| dir_key(&p.source)).collect();
        let scanned = scan(&roots);
        for p in scanned {
            if seen.insert(dir_key(&p.source)) {
                projects.push(Project {
                    id: format!("d:{}", p.id),
                    ..p
                });
            }
        }
    }
    projects
}

/// 在阻塞线程池里收集项目目录（`scan` 是同步的目录遍历，不能占住 async worker）。
pub async fn collect_blocking(registry: Arc<ProjectRegistry>) -> Vec<Project> {
    tokio::task::spawn_blocking(move || collect(&registry))
        .await
        .unwrap_or_default()
}

/// 项目列表的“骨架”：只有 ID、名字、相对路径，git 信息（分支、dirty、最近提交）为空。
/// 用于立刻返回给远端，让首屏不等 210 个仓库的 `git status`；git 信息随后由 [`list_full`] 补齐。
pub fn skeleton_of(projects: &[Project]) -> Vec<ProjectInfo> {
    let mut out: Vec<ProjectInfo> = projects
        .iter()
        .map(|p| ProjectInfo {
            id: p.id.clone(),
            name: p.name.clone(),
            rel_path: p.rel.clone(),
            branch: None,
            dirty: false,
            last_commit: None,
            last_commit_time: None,
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// 取每个项目的 git 摘要。慢在 210 个仓库逐个 `git status`（合计约 19 秒），供后台补齐用。
/// `projects` 是 [`collect_blocking`] 的结果，与骨架共用同一次扫描，不重扫。
pub async fn list_full(projects: Vec<Project>) -> Vec<ProjectInfo> {
    let gate = Arc::new(Semaphore::new(6));
    let mut set = JoinSet::new();
    for p in projects {
        let gate = gate.clone();
        set.spawn(async move {
            let _permit = gate.acquire().await;
            let info = git::info(p.dir()).await;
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
    out.sort_by(|a, b| {
        b.last_commit_time
            .cmp(&a.last_commit_time)
            .then_with(|| a.name.cmp(&b.name))
    });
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
            let ok = std::process::Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .status()
                .unwrap()
                .success();
            assert!(ok, "mklink /J {} -> {}", link.display(), target.display());
        }
    }

    #[test]
    fn legacy_scan_finds_repos_up_to_depth_three_and_skips_noise() {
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
        let ids: Vec<String> = scan(std::slice::from_ref(&root))
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(ids, vec!["0:a", "0:g1/g2/c", "0:group/b"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_scan_root_itself_can_be_a_project_and_linked_dirs_are_not_followed() {
        let root = tmp("self");
        repo(&root);
        assert_eq!(scan(std::slice::from_ref(&root))[0].id, "0:.");

        let other = tmp("elsewhere");
        repo(&other.join("secret-repo"));
        let root2 = tmp("links");
        link_dir(&other, &root2.join("link"));
        assert!(
            scan(std::slice::from_ref(&root2)).is_empty(),
            "不跟随链接目录"
        );
        for d in [root, other, root2] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn registry_opens_dedupes_resolves_and_persists_opaque_ids() {
        let root = tmp("registry");
        let app = root.join("app");
        repo(&app);
        let reg = ProjectRegistry::new();

        let p = reg.open(&app).unwrap();
        assert_eq!((p.name.as_str(), p.rel.as_str()), ("app", "."));
        assert!(
            !p.id.contains(root.to_str().unwrap()),
            "项目 ID 不得包含绝对路径"
        );
        assert_eq!(
            reg.open(&app).unwrap().id,
            p.id,
            "同一目录重复打开返回同一项目"
        );
        assert_eq!(reg.resolve(&p.id).unwrap(), app.canonicalize().unwrap());
        assert!(reg.resolve("0:app").is_err());
        assert!(reg.resolve("missing").is_err());
        assert!(reg.open(&root.join("nope")).is_err(), "不存在的目录拒绝");
        std::fs::write(root.join("file"), "x").unwrap();
        assert!(reg.open(&root.join("file")).is_err(), "文件不能当项目");

        let saved = reg.saved();
        assert_eq!(saved.len(), 1);
        let reg2 = ProjectRegistry::from_saved(&saved);
        assert_eq!(reg2.get(&p.id).unwrap().dir(), app.canonicalize().unwrap());
        assert_eq!(reg2.saved(), saved);

        assert!(reg.remove(&p.id).is_some());
        assert!(reg.get(&p.id).is_none());
        assert!(reg.resolve(&p.id).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn missing_saved_directories_stay_local_but_cannot_resolve() {
        let root = tmp("missing");
        let app = root.join("gone");
        repo(&app);
        let reg = ProjectRegistry::from_dirs(std::slice::from_ref(&app));
        let id = reg.list()[0].id.clone();
        std::fs::remove_dir_all(&app).unwrap();
        let p = reg.get(&id).unwrap();
        assert!(p.missing());
        assert!(reg.resolve(&id).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn mobile_list_merges_discovered_git_repos_and_opened_directories() {
        let root = tmp("discover");
        let scan_root = root.join("scan");
        let discovered_dir = scan_root.join("repo");
        repo(&discovered_dir);
        std::fs::create_dir_all(scan_root.join("plain")).unwrap();
        let opened_dir = root.join("opened");
        std::fs::create_dir_all(&opened_dir).unwrap();
        std::fs::write(opened_dir.join("a.txt"), "x").unwrap();

        let reg = ProjectRegistry::new();
        let opened = reg.open(&opened_dir).unwrap();
        let out = list_full(collect_blocking(reg.clone()).await).await;
        assert_eq!(out.len(), 1, "没有任何发现根目录时只有显式打开的项目");
        assert_eq!(out[0].id, opened.id);

        reg.set_discovery_roots(vec![scan_root.clone()]);
        let out = list_full(collect_blocking(reg.clone()).await).await;
        assert_eq!(out.len(), 2, "{out:?}");
        let d = out.iter().find(|p| p.name == "repo").unwrap();
        assert!(d.id.starts_with("d:"), "发现的项目用 d: 前缀 ID：{}", d.id);
        assert_eq!(d.rel_path, "repo");
        assert_eq!(
            reg.resolve(&d.id).unwrap(),
            discovered_dir.canonicalize().unwrap()
        );
        assert!(reg.resolve("d:0:../outside").is_err());
        assert!(reg.resolve("d:1:repo").is_err());
        assert!(out.iter().any(|p| p.id == opened.id && p.rel_path == "."));

        // 同一目录被显式打开后以显式项目为准，不重复出现
        let opened_repo = reg.open(&discovered_dir).unwrap();
        let out = list_full(collect_blocking(reg.clone()).await).await;
        assert_eq!(out.len(), 2, "{out:?}");
        assert!(out.iter().any(|p| p.id == opened_repo.id));
        assert!(!out.iter().any(|p| p.id == d.id));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn windows_scan_skips_system_dirs_case_insensitively_without_affecting_unix() {
        assert!(is_skipped_dir("AppData", true));
        assert!(is_skipped_dir("appdata", true));
        assert!(is_skipped_dir("$Recycle.Bin", true));
        assert!(is_skipped_dir("System Volume Information", true));
        assert!(is_skipped_dir("Program Files (x86)", true));
        assert!(
            !is_skipped_dir("AppData", false),
            "Unix 上同名目录可能是普通项目"
        );
        assert!(!is_skipped_dir("my-project", true));
        assert!(is_skipped_dir(".hidden", true) && is_skipped_dir(".hidden", false));
        assert!(is_skipped_dir("node_modules", true) && is_skipped_dir("node_modules", false));
    }

    #[test]
    fn a_workspace_is_one_project_that_survives_restart_and_reloads_on_reopen() {
        let d = tmp("workspace");
        for p in ["api", "web"] {
            std::fs::create_dir_all(d.join(p)).unwrap();
        }
        let file = d.join("shop.code-workspace");
        std::fs::write(&file, r#"{"folders":[{"path":"api"}]}"#).unwrap();
        let reg = ProjectRegistry::new();
        assert!(
            reg.open(&file).is_err(),
            "界面还没接入工作区：按目录打开不接受文件"
        );
        let p = reg.open_workspace(&file).unwrap();
        assert_eq!(p.dir(), d.join("api").canonicalize().unwrap());

        std::fs::write(&file, r#"{"folders":[{"path":"api"},{"path":"web"}]}"#).unwrap();
        let again = reg.open_workspace(&file).unwrap();
        assert_eq!(again.id, p.id);
        assert_eq!(again.roots.all().len(), 2);

        let restored = ProjectRegistry::from_saved(&reg.saved());
        assert_eq!(restored.resolve_roots(&p.id).unwrap(), again.roots);

        std::fs::write(&file, "{").unwrap();
        let broken = ProjectRegistry::from_saved(&reg.saved());
        assert!(
            broken.get(&p.id).unwrap().missing(),
            "读不出来：保留条目并标为缺失"
        );
        assert!(broken.resolve(&p.id).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
