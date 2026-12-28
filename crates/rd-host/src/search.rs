//! 项目内的文件清单与全文搜索：本机界面和远程请求用同一份实现。

use crate::files::{self, Access};
use rd_core::proto::SearchHit;
use std::path::Path;

/// 快速打开最多列出的文件数。
pub const FILE_LIMIT: usize = 20_000;

/// 递归收集可见文件（跳过常见构建 / 依赖大目录和符号链接）。
pub fn project_files(root: &Path, limit: usize) -> Vec<String> {
    const SKIP_DIRS: &[&str] = &[
        ".git",
        "target",
        "node_modules",
        ".dart_tool",
        ".gradle",
        "build",
        "dist",
        ".idea",
        "__pycache__",
        ".venv",
        "venv",
    ];
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if ft.is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) {
                    stack.push((e.path(), rel));
                }
            } else if ft.is_file() {
                out.push(rel);
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    out
}

/// 在 `index` 列出的文本文件里按行搜索（大小写不敏感）；超过 256 KB 和二进制文件跳过。
/// `access` 决定 `.env` 这类敏感文件搜不搜。
pub fn search(
    access: Access,
    root: &Path,
    index: &[String],
    query: &str,
    limit: usize,
) -> Vec<SearchHit> {
    let q = query.trim().to_lowercase();
    let mut hits = Vec::new();
    if q.is_empty() || limit == 0 {
        return hits;
    }
    for rel in index {
        let Ok(path) = files::safe_join_as(access, root, rel) else {
            continue;
        };
        if !std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= 256 * 1024) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        for (i, line) in text.lines().enumerate() {
            if line.to_lowercase().contains(&q) {
                hits.push(SearchHit {
                    rel: rel.clone(),
                    line: i as u32 + 1,
                    text: line.trim().chars().take(120).collect(),
                });
                if hits.len() >= limit {
                    return hits;
                }
            }
        }
    }
    hits
}
