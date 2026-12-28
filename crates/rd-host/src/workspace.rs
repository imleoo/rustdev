//! VS Code 的 `.code-workspace`：一个项目、多个根目录。
//!
//! 工作区项目的相对路径第一段是文件夹名（虚拟根），[`ProjectRoots::locate`] 把它换成“真实根 + 根内路径”，
//! 之后照旧走 [`crate::files`] 的防线。单目录项目不加前缀，行为与以前完全相同。

use crate::files::Access;
use crate::{files, search};
use anyhow::{anyhow, bail, Context, Result};
use rd_core::proto::{DirEntry, SearchHit};
use std::path::{Path, PathBuf};

pub const EXTENSION: &str = "code-workspace";
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_FOLDERS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    /// 虚拟路径里的第一段；单目录项目为空串
    pub name: String,
    pub dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRoots {
    /// 至少一项
    list: Vec<Root>,
    workspace: bool,
}

pub fn is_workspace_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == EXTENSION) && path.is_file()
}

impl ProjectRoots {
    pub fn single(dir: PathBuf) -> Self {
        Self {
            list: vec![Root {
                name: String::new(),
                dir,
            }],
            workspace: false,
        }
    }

    /// 读工作区文件。缺失的文件夹保留（访问时报错），一个可用的都没有则失败。
    pub fn load(file: &Path) -> Result<Self> {
        let len = std::fs::metadata(file).context("workspace file")?.len();
        if len > MAX_FILE_BYTES {
            bail!("workspace file is larger than {MAX_FILE_BYTES} bytes");
        }
        let text = std::fs::read_to_string(file).context("workspace file")?;
        let json: serde_json::Value =
            serde_json::from_str(&strip_jsonc(text.trim_start_matches('\u{feff}')))
                .context("workspace file is not valid JSON")?;
        let folders = json
            .get("folders")
            .and_then(|f| f.as_array())
            .ok_or_else(|| anyhow!("workspace file has no \"folders\" list"))?;
        let base = file
            .parent()
            .ok_or_else(|| anyhow!("workspace file has no parent directory"))?;
        let mut list: Vec<Root> = Vec::new();
        for f in folders {
            // `uri` 形式（VS Code Remote）没有本机路径，跳过
            let Some(path) = f
                .get("path")
                .and_then(|p| p.as_str())
                .filter(|p| !p.is_empty())
            else {
                continue;
            };
            let raw = base.join(path);
            let dir = raw.canonicalize().unwrap_or(raw);
            let wanted = f
                .get("name")
                .and_then(|n| n.as_str())
                .map(str::to_string)
                .or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_default();
            let name = unique_name(&list, &wanted);
            list.push(Root { name, dir });
            if list.len() > MAX_FOLDERS {
                bail!("workspace has more than {MAX_FOLDERS} folders");
            }
        }
        if !list.iter().any(|r| r.dir.is_dir()) {
            bail!("workspace has no existing folder");
        }
        Ok(Self {
            list,
            workspace: true,
        })
    }

    pub fn is_workspace(&self) -> bool {
        self.workspace
    }

    pub fn all(&self) -> &[Root] {
        &self.list
    }

    /// 第一个存在的根：终端 / 会话的起始目录，也是目前源代码管理作用的仓库。
    pub fn primary(&self) -> &Root {
        self.list
            .iter()
            .find(|r| r.dir.is_dir())
            .unwrap_or(&self.list[0])
    }

    /// 虚拟路径 -> （真实根，根内路径）。根内路径为空表示这个文件夹本身。
    pub fn locate(&self, rel: &str) -> Result<(&Path, String)> {
        self.locate_as(Access::Remote, rel)
    }

    pub fn locate_as(&self, access: Access, rel: &str) -> Result<(&Path, String)> {
        if !self.workspace {
            return Ok((&self.list[0].dir, rel.to_string()));
        }
        let rel = files::clean_rel_as(access, rel)?;
        let (first, rest) = rel.split_once('/').unwrap_or((&rel, ""));
        if first.is_empty() {
            bail!("the workspace top level only holds its folders");
        }
        let root = self
            .list
            .iter()
            .find(|r| r.name == first)
            .ok_or_else(|| anyhow!("no such workspace folder: {first}"))?;
        if !root.dir.is_dir() {
            bail!("workspace folder is missing: {first}");
        }
        Ok((&root.dir, rest.to_string()))
    }

    /// 虚拟路径 -> 磁盘上的真实路径，过 [`files::safe_join`] 的防线。
    pub fn resolve(&self, rel: &str) -> Result<PathBuf> {
        self.resolve_as(Access::Remote, rel)
    }

    pub fn resolve_as(&self, access: Access, rel: &str) -> Result<PathBuf> {
        let (dir, inner) = self.locate_as(access, rel)?;
        files::safe_join_as(access, dir, &inner)
    }

    /// 列一层目录。工作区的顶层是它的各个文件夹。
    pub fn list_dir(&self, rel: &str) -> Result<Vec<DirEntry>> {
        self.list_dir_as(Access::Remote, rel)
    }

    pub fn list_dir_as(&self, access: Access, rel: &str) -> Result<Vec<DirEntry>> {
        if self.workspace && rel.is_empty() {
            return Ok(self
                .list
                .iter()
                .map(|r| DirEntry {
                    name: r.name.clone(),
                    is_dir: true,
                    size: 0,
                    modified: None,
                })
                .collect());
        }
        files::list_dir_as(access, &self.resolve_as(access, rel)?)
    }

    /// 磁盘绝对路径 -> 虚拟路径；不在任何根里为 `None`。根互相嵌套时取最深的那个。
    pub fn virtual_of(&self, path: &Path) -> Option<String> {
        let real = path.canonicalize().ok();
        self.list
            .iter()
            .filter_map(|r| {
                let inner = path
                    .strip_prefix(&r.dir)
                    .ok()
                    .map(Path::to_path_buf)
                    .or_else(|| {
                        let root = r.dir.canonicalize().ok()?;
                        real.as_ref()?
                            .strip_prefix(root)
                            .ok()
                            .map(Path::to_path_buf)
                    })?;
                let inner = inner.to_string_lossy().replace('\\', "/");
                Some((r.dir.components().count(), self.join(r, &inner)))
            })
            .max_by_key(|(depth, _)| *depth)
            .map(|(_, rel)| rel)
    }

    /// 虚拟路径对应的绝对路径文本，只用于显示、复制和“在文件管理器里打开”。
    pub fn absolute(&self, rel: &str) -> Option<PathBuf> {
        let (dir, inner) = self.locate_as(Access::Owner, rel).ok()?;
        let mut path = dir.to_path_buf();
        path.extend(inner.split('/').filter(|c| !c.is_empty()));
        Some(path)
    }

    /// 所有根的文件清单（虚拟路径），总数不超过 `limit`。
    pub fn files(&self, limit: usize) -> Vec<String> {
        let mut out = Vec::new();
        for r in &self.list {
            let found = search::project_files(&r.dir, limit - out.len());
            out.extend(found.into_iter().map(|p| self.join(r, &p)));
            if out.len() >= limit {
                break;
            }
        }
        out
    }

    /// 在 `index`（虚拟路径）列出的文件里搜索。只给本机界面用（远程请求走 `project_ops`）。
    pub fn search(&self, index: &[String], query: &str, limit: usize) -> Vec<SearchHit> {
        if !self.workspace {
            return search::search(Access::Owner, &self.list[0].dir, index, query, limit);
        }
        let mut hits: Vec<SearchHit> = Vec::new();
        for r in &self.list {
            let inner: Vec<String> = index
                .iter()
                .filter_map(|p| p.strip_prefix(&r.name)?.strip_prefix('/'))
                .map(str::to_string)
                .collect();
            let found = search::search(Access::Owner, &r.dir, &inner, query, limit - hits.len());
            hits.extend(found.into_iter().map(|mut h| {
                h.rel = self.join(r, &h.rel);
                h
            }));
            if hits.len() >= limit {
                break;
            }
        }
        hits
    }

    /// 源代码管理目前只作用于主目录：虚拟路径换成仓库内路径，别的文件夹里的拒绝。
    pub fn in_primary(&self, rel: &str) -> Result<String> {
        let (dir, inner) = self.locate(rel)?;
        if dir != self.primary().dir {
            bail!("source control covers only the first workspace folder");
        }
        Ok(inner)
    }

    /// 根内路径 -> 虚拟路径。
    pub fn join(&self, root: &Root, inner: &str) -> String {
        match (self.workspace, inner.is_empty()) {
            (false, _) => inner.to_string(),
            (true, true) => root.name.clone(),
            (true, false) => format!("{}/{inner}", root.name),
        }
    }
}

/// 文件夹名要能当一段路径用，且不能撞上敏感名称的过滤，重名加序号。
fn unique_name(taken: &[Root], wanted: &str) -> String {
    let mut base = wanted.replace(['/', '\\', '\0'], "-");
    if files::is_sensitive(&base) {
        base = format!("_{base}");
    }
    if matches!(base.as_str(), "" | "." | "..") || files::is_sensitive(&base) {
        base = "folder".into();
    }
    let mut name = base.clone();
    let mut n = 2;
    while taken.iter().any(|r| r.name == name) {
        name = format!("{base} ({n})");
        n += 1;
    }
    name
}

/// 去掉注释和尾随逗号（VS Code 写的是 JSONC）。字符串内容原样保留。
fn strip_jsonc(src: &str) -> String {
    let mut out: Vec<char> = Vec::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    let (mut in_string, mut escaped) = (false, false);
    // 最近一个尚未确定去留的逗号在 `out` 里的位置
    let mut comma: Option<usize> = None;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match (c, chars.peek()) {
            ('/', Some('/')) => {
                while chars.peek().is_some_and(|&c| c != '\n') {
                    chars.next();
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut prev = ' ';
                for c in chars.by_ref() {
                    if prev == '*' && c == '/' {
                        break;
                    }
                    prev = c;
                }
                out.push(' ');
            }
            _ => {
                if matches!(c, ']' | '}') {
                    if let Some(i) = comma {
                        out[i] = ' ';
                    }
                }
                if !c.is_whitespace() {
                    comma = (c == ',').then_some(out.len());
                }
                in_string = c == '"';
                out.push(c);
            }
        }
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rd-ws-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap()
    }

    #[test]
    fn jsonc_comments_and_trailing_commas_are_removed_outside_strings() {
        let src = r#"{ // c
          "a": "// not, ] a comment /* */", /* b */
          "b": [1, 2, /* x */ ],
          "c": "q\"}", }"#;
        let v: serde_json::Value = serde_json::from_str(&strip_jsonc(src)).unwrap();
        assert_eq!(v["a"], "// not, ] a comment /* */");
        assert_eq!(v["b"], serde_json::json!([1, 2]));
        assert_eq!(v["c"], "q\"}");
    }

    #[test]
    fn loads_folders_with_names_duplicates_missing_and_uri_entries() {
        let d = tmp("load");
        for p in ["api", "x/api", "web", ".git"] {
            std::fs::create_dir_all(d.join(p)).unwrap();
        }
        let file = d.join("shop.code-workspace");
        std::fs::write(
            &file,
            r#"{"folders": [
                {"path": "api"}, {"path": "x/api"}, {"path": "web", "name": "a/b"},
                {"uri": "vscode-remote://x"}, {"path": "gone"}, {"path": ".git"},
            ]}"#,
        )
        .unwrap();
        let r = ProjectRoots::load(&file).unwrap();
        let names: Vec<_> = r.all().iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["api", "api (2)", "a-b", "gone", "_.git"]);
        assert_eq!(r.primary().name, "api");
        let (dir, inner) = r.locate("api (2)/src/main.rs").unwrap();
        assert_eq!((dir, inner.as_str()), (&*d.join("x/api"), "src/main.rs"));
        assert!(r.locate("gone/a").is_err(), "缺失的文件夹");
        assert!(r.locate("nope/a").is_err(), "不存在的文件夹名");
        assert!(r.locate("").is_err(), "顶层");
        assert!(r.locate("api/../web").is_err(), "不能用 .. 跨根");
    }

    #[test]
    fn unusable_workspace_files_are_rejected() {
        let d = tmp("bad");
        let file = d.join("a.code-workspace");
        for text in [
            "{",
            "{}",
            r#"{"folders": []}"#,
            r#"{"folders": [{"path": "gone"}]}"#,
        ] {
            std::fs::write(&file, text).unwrap();
            assert!(ProjectRoots::load(&file).is_err(), "{text}");
        }
    }

    #[test]
    fn a_single_directory_keeps_paths_unchanged() {
        let r = ProjectRoots::single("/p".into());
        let (dir, inner) = r.locate("a/b").unwrap();
        assert_eq!((dir, inner.as_str()), (Path::new("/p"), "a/b"));
        assert_eq!(r.join(r.primary(), "a/b"), "a/b");
    }
}
