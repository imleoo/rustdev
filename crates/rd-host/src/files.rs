//! 项目内文件的只读访问。所有路径都必须相对项目根，并且规范化之后仍落在项目目录内。

use anyhow::{anyhow, bail, Context, Result};
use rd_core::proto::DirEntry;
use std::{
    io::Read,
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};

/// 单次读取文件内容的上限。
pub const MAX_READ: usize = 1024 * 1024;
/// 单个目录最多返回多少项。
pub const MAX_ENTRIES: usize = 2000;
const BINARY_SNIFF: usize = 8192;

/// 名称是否敏感：这些文件在列表里隐藏，读取时拒绝。覆盖常见的密钥、令牌与凭据，以及 `.git` 内部
/// （其中的 config 可能带有仓库令牌）。这是纵深防御，不是穷举，不应当作唯一的保护。
pub fn is_sensitive(name: &str) -> bool {
    is_sensitive_for(name, cfg!(windows))
}

/// Windows 保留的设备名。无论带不带扩展名都是设备（`aux.md` 也是 `AUX`），不是普通文件。
const WINDOWS_RESERVED: &[&str] = &["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9"];

/// 这个名字在 Windows 上是否可能绕过按名字的过滤。平台无关，所以在没有 Windows 的机器上也能测。
///
/// - 末尾的点和空格会被系统去掉：`.env ` 打开的就是 `.env`
/// - `:` 是 NTFS 备用数据流的分隔符：`note.md:secret`、`.env::$DATA` 读的是同一个文件里别的数据
/// - `CON`、`NUL`、`COM1`、`aux.md` 这类是设备名
/// - `<>"|?*` 与控制字符本来就不能出现在文件名里
pub fn is_windows_unsafe_name(name: &str) -> bool {
    if name.ends_with('.') || name.ends_with(' ') {
        return true;
    }
    if name.chars().any(|c| c.is_control() || matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*')) {
        return true;
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end().to_ascii_uppercase();
    WINDOWS_RESERVED.contains(&stem.as_str())
}

/// `windows` 为真时按 Windows 的规则判断（大小写不敏感本来就是小写比较，额外加上 [`is_windows_unsafe_name`]）。
pub fn is_sensitive_for(name: &str, windows: bool) -> bool {
    if windows && is_windows_unsafe_name(name) {
        return true;
    }
    let n = name.to_ascii_lowercase();
    n == ".git"
        || n == ".env"
        || n.starts_with(".env.")
        || n.ends_with(".pem")
        || n.ends_with(".key")
        || n.ends_with(".p12")
        || n.ends_with(".pfx")
        || n.starts_with("id_rsa")
        || n.starts_with("id_ed25519")
        || n.starts_with("id_ecdsa")
        || n.starts_with("id_dsa")
        || n == ".ssh"
        || n == ".aws"
        || n == ".gnupg"
        || n == ".netrc"
        || n == ".npmrc"
        || n == ".pypirc"
        || n == ".git-credentials"
        || n == "credentials"
        || n == "credentials.json"
}

/// 把客户端给的相对路径解析为项目内的真实路径。
///
/// 拒绝：绝对路径、`..`、NUL、敏感名称；并在 canonicalize 之后确认仍在项目目录内，
/// 因此指向项目外的符号链接也会被拒绝。
pub fn safe_join(project_dir: &Path, rel: &str) -> Result<PathBuf> {
    if rel.contains('\0') {
        bail!("invalid path");
    }
    let rel_path = Path::new(rel);
    let mut clean = PathBuf::new();
    for c in rel_path.components() {
        match c {
            Component::Normal(n) => {
                let n = n.to_string_lossy();
                if is_sensitive(&n) {
                    bail!("access to this path is not allowed");
                }
                clean.push(&*n);
            }
            Component::CurDir => {}
            // 绝对路径、盘符、`..` 一律拒绝
            _ => bail!("path must be relative and stay inside the project"),
        }
    }
    let root = project_dir.canonicalize().context("project directory")?;
    let joined = root.join(&clean);
    let real = joined.canonicalize().map_err(|_| anyhow!("no such file or directory"))?;
    if !real.starts_with(&root) {
        bail!("path escapes the project");
    }
    // canonicalize 之后的路径也要再查一遍敏感名称：符号链接可能指向项目内的敏感文件
    if real.strip_prefix(&root).ok().is_some_and(|r| r.components().any(|c| is_sensitive(&c.as_os_str().to_string_lossy()))) {
        bail!("access to this path is not allowed");
    }
    Ok(real)
}

pub fn list_dir(dir: &Path) -> Result<Vec<DirEntry>> {
    if !dir.is_dir() {
        bail!("not a directory");
    }
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).context("read directory")?.flatten().take(MAX_ENTRIES * 2) {
        let name = e.file_name().to_string_lossy().into_owned();
        if is_sensitive(&name) {
            continue;
        }
        // 不跟随符号链接：链接本身按普通条目显示
        let Ok(md) = e.metadata() else { continue };
        out.push(DirEntry {
            name,
            is_dir: md.is_dir(),
            size: if md.is_file() { md.len() } else { 0 },
            modified: md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64),
        });
        if out.len() >= MAX_ENTRIES {
            break;
        }
    }
    out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(out)
}

pub struct FileData {
    pub size: u64,
    pub truncated: bool,
    pub binary: bool,
    pub data: Vec<u8>,
    /// 完整内容的 SHA-256（hex）；二进制或被截断时为空，表示不可写回。
    pub rev: String,
}

/// 内容的 SHA-256，hex。
pub fn rev_of(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(data))
}

/// 读取普通文件。二进制（前 8KB 内出现 NUL）只返回大小；超过 `max` 则截断。
pub fn read_file(path: &Path, max: usize) -> Result<FileData> {
    let md = std::fs::metadata(path).context("stat")?;
    if !md.is_file() {
        bail!("not a regular file"); // 拒绝设备文件、管道等，避免读取阻塞
    }
    let size = md.len();
    let mut f = std::fs::File::open(path).context("open")?;
    let mut buf = Vec::with_capacity((size as usize).min(max + 1));
    f.by_ref().take(max as u64 + 1).read_to_end(&mut buf).context("read")?;
    let binary = buf[..buf.len().min(BINARY_SNIFF)].contains(&0);
    if binary {
        return Ok(FileData { size, truncated: false, binary: true, data: vec![], rev: String::new() });
    }
    let truncated = buf.len() > max;
    buf.truncate(max);
    let rev = if truncated { String::new() } else { rev_of(&buf) };
    Ok(FileData { size, truncated, binary: false, data: buf, rev })
}

/// 允许从手机写回的文件类型。写入面越窄越好：目前只有 Markdown。
pub fn is_writable_name(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown"))
}

/// 覆盖写入一个已存在的 Markdown 文件，返回（新大小，新 rev）。
///
/// 只改已有文件，不新建、不改名、不删除；内容必须是 UTF-8 且不超过 [`MAX_READ`]；
/// `base_rev` 必须等于文件当前内容的 rev，否则报 `conflict`。先写同目录的临时文件再 rename，
/// 中途失败不会留下写了一半的文件；保留原文件的权限。
/// 从校验 rev 到 rename 之间不加锁，这段窗口内别处的写入会被覆盖，窗口是毫秒级。
pub fn write_text(path: &Path, data: &[u8], base_rev: &str) -> Result<(u64, String)> {
    if !is_writable_name(path) {
        bail!("only .md / .markdown files can be written");
    }
    write_checked(path, data, base_rev)
}

/// 本机界面保存任意文本文件：检查与 [`write_text`] 完全相同（已存在、UTF-8、不超限、rev 一致、原子替换），
/// 只是不限制扩展名。**不能**接到手机协议的处理函数上：手机只允许写 Markdown。调用方要先用 [`safe_join`] 校验路径。
pub fn write_local(path: &Path, data: &[u8], base_rev: &str) -> Result<(u64, String)> {
    write_checked(path, data, base_rev)
}

// ---- 新建 / 重命名 / 删除（桌面端文件树用）----
// 与读取同一套防线：路径必须相对且落在项目目录内，敏感名称一律拒绝。

/// 校验一个新名字：非空、不是 `.`/`..`、不带路径分隔符、不是敏感名（含 Windows 设备名与结尾点/空格）。
fn check_new_name(name: &str, windows: bool) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') || name.contains('\0') {
        bail!("invalid name");
    }
    if is_sensitive_for(name, windows) {
        bail!("this name is not allowed");
    }
    Ok(())
}

/// 解析一个**可能还不存在**的项目内相对路径：规范化、逐段查敏感名、确认仍落在项目目录内。
/// 与 [`safe_join`] 的区别是允许目标尚未创建（新建用的正是它）；已存在的路径照样可用。
fn join_new_path(project_dir: &Path, rel: &str) -> Result<PathBuf> {
    if rel.contains('\0') {
        bail!("invalid path");
    }
    let mut clean = PathBuf::new();
    for c in Path::new(rel).components() {
        match c {
            Component::Normal(n) => {
                let n = n.to_string_lossy();
                if is_sensitive(&n) {
                    bail!("access to this path is not allowed");
                }
                clean.push(&*n);
            }
            Component::CurDir => {}
            // 绝对路径、盘符、`..` 一律拒绝
            _ => bail!("path must be relative and stay inside the project"),
        }
    }
    let root = project_dir.canonicalize().context("project directory")?;
    let joined = root.join(&clean);
    if !joined.starts_with(&root) {
        bail!("path escapes the project");
    }
    Ok(joined)
}

/// 在项目内新建空文件。父目录必须已存在，目标已存在（或是指向任何东西的链接）时拒绝。
pub fn create_file(project_dir: &Path, rel: &str) -> Result<PathBuf> {
    let path = join_new_path(project_dir, rel)?;
    let name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| anyhow!("invalid name"))?;
    check_new_name(name, cfg!(windows))?;
    if path.symlink_metadata().is_ok() {
        bail!("already exists: {rel}");
    }
    std::fs::write(&path, b"").context("create file")?;
    Ok(path)
}

/// 在项目内新建目录（`a/b/c` 会把中间目录一起建出来）。目标已存在时拒绝。
pub fn create_dir(project_dir: &Path, rel: &str) -> Result<PathBuf> {
    let path = join_new_path(project_dir, rel)?;
    let name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| anyhow!("invalid name"))?;
    check_new_name(name, cfg!(windows))?;
    if path.symlink_metadata().is_ok() {
        bail!("already exists: {rel}");
    }
    std::fs::create_dir_all(&path).context("create directory")?;
    Ok(path)
}

/// 同目录内重命名。目标名字过 [`check_new_name`]，已存在时拒绝；不跟随链接（来源经 [`safe_join`] 校验）。
pub fn rename_entry(project_dir: &Path, rel: &str, new_name: &str) -> Result<PathBuf> {
    let old = safe_join(project_dir, rel)?;
    check_new_name(new_name, cfg!(windows))?;
    let parent = old.parent().ok_or_else(|| anyhow!("no parent directory"))?;
    let target = parent.join(new_name);
    if target.symlink_metadata().is_ok() {
        bail!("already exists: {new_name}");
    }
    std::fs::rename(&old, &target).context("rename")?;
    Ok(target)
}

/// 删除文件或整个目录。路径与 [`safe_join`] 同规则：项目内、非敏感、不穿链接；敏感内容（如 `.git`）永远删不到。
pub fn delete_entry(project_dir: &Path, rel: &str) -> Result<()> {
    let path = safe_join(project_dir, rel)?;
    if path.is_dir() {
        std::fs::remove_dir_all(&path).context("delete directory")
    } else {
        std::fs::remove_file(&path).context("delete file")
    }
}

fn write_checked(path: &Path, data: &[u8], base_rev: &str) -> Result<(u64, String)> {
    use std::io::Write;
    if data.len() > MAX_READ {
        bail!("content is larger than {} bytes", MAX_READ);
    }
    if data.contains(&0) || std::str::from_utf8(data).is_err() {
        bail!("content must be UTF-8 text");
    }
    if base_rev.is_empty() {
        bail!("conflict: the file was opened without a revision, reload it first");
    }
    let md = std::fs::metadata(path).context("stat")?;
    if !md.is_file() {
        bail!("not a regular file");
    }
    // 现状必须完整读得下并且 rev 一致；比上限大的文件当时是被截断打开的，不允许写回
    let cur = read_file(path, MAX_READ)?;
    if cur.binary || cur.truncated || cur.rev != base_rev {
        bail!("conflict: the file changed on the host since it was opened");
    }
    let dir = path.parent().ok_or_else(|| anyhow!("no parent directory"))?;
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|e| anyhow!("random: {e}"))?;
    let tmp = dir.join(format!(".rd-write-{}.tmp", hex::encode(nonce)));
    let result = (|| -> Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp).context("create temp file")?;
        f.write_all(data).context("write")?;
        f.sync_all().context("sync")?;
        std::fs::set_permissions(&tmp, md.permissions()).context("set permissions")?;
        std::fs::rename(&tmp, path).context("replace file")?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result?;
    Ok((data.len() as u64, rev_of(data)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    /// 指向 `target` 的目录链接：Unix 上是符号链接；Windows 上用目录连接点（`mklink /J`），
    /// 它能把项目外的目录接进来，而且创建它不需要管理员权限。
    fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let ok = std::process::Command::new("cmd").args(["/d", "/c", "mklink", "/J"]).arg(link).arg(target).status().unwrap().success();
            assert!(ok, "mklink /J {} -> {}", link.display(), target.display());
        }
    }

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("rd-files-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Tmp(p)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn project() -> (Tmp, PathBuf) {
        let t = Tmp::new(&format!("{:?}", std::thread::current().id()).replace(['(', ')'], ""));
        let proj = t.0.join("proj");
        std::fs::create_dir_all(proj.join("src")).unwrap();
        std::fs::create_dir_all(proj.join(".git")).unwrap();
        std::fs::write(proj.join("README.md"), "hello\n").unwrap();
        std::fs::write(proj.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(proj.join(".env"), "SECRET=1\n").unwrap();
        std::fs::write(proj.join("server.pem"), "-----BEGIN-----\n").unwrap();
        std::fs::write(t.0.join("outside.txt"), "outside secret\n").unwrap();
        (t, proj)
    }

    #[test]
    fn phone_entry_still_only_writes_markdown_while_the_local_entry_writes_any_text_file() {
        let (_t, p) = project();
        let rs = p.join("src/main.rs");
        let rev = read_file(&rs, MAX_READ).unwrap().rev;
        assert!(write_text(&rs, b"fn x() {}\n", &rev).unwrap_err().to_string().contains("only .md"), "手机入口仍然拒绝 .rs");
        assert_eq!(std::fs::read_to_string(&rs).unwrap(), "fn main() {}\n", "被拒绝时文件没有被动过");
        let (_, new_rev) = write_local(&rs, b"fn x() {}\n", &rev).unwrap();
        assert_eq!(std::fs::read_to_string(&rs).unwrap(), "fn x() {}\n");
        assert_eq!(new_rev, rev_of(b"fn x() {}\n"));
        assert!(write_local(&rs, b"y", &rev).unwrap_err().to_string().contains("conflict"), "旧 rev 仍然报冲突");
        assert!(write_local(&rs, b"a\0b", &new_rev).is_err(), "拒绝二进制内容");
    }

    #[test]
    fn accepts_normal_relative_paths() {
        let (_t, p) = project();
        assert!(safe_join(&p, "").unwrap().ends_with("proj"));
        assert!(safe_join(&p, ".").unwrap().ends_with("proj"));
        assert!(safe_join(&p, "src/main.rs").unwrap().ends_with("src/main.rs"));
        assert!(safe_join(&p, "./src/./main.rs").is_ok());
    }

    #[test]
    fn rejects_traversal_absolute_and_nul() {
        let (_t, p) = project();
        for bad in ["..", "../outside.txt", "src/../../outside.txt", "/etc/passwd", "src/../..", "a\0b", "src/main.rs/../../../outside.txt"] {
            assert!(safe_join(&p, bad).is_err(), "应拒绝：{bad:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_that_escape_the_project() {
        let (t, p) = project();
        symlink(t.0.join("outside.txt"), p.join("link-to-file")).unwrap();
        symlink(&t.0, p.join("link-to-parent")).unwrap();
        symlink("/etc", p.join("link-to-etc")).unwrap();
        assert!(safe_join(&p, "link-to-file").is_err());
        assert!(safe_join(&p, "link-to-parent/outside.txt").is_err());
        assert!(safe_join(&p, "link-to-etc/hosts").is_err());
        // 指向项目内部的链接是允许的
        symlink(p.join("README.md"), p.join("link-inside")).unwrap();
        assert!(safe_join(&p, "link-inside").is_ok());
    }

    #[test]
    fn linked_directories_cannot_escape_the_project() {
        let (t, p) = project();
        link_dir(&t.0, &p.join("link-to-parent"));
        assert!(safe_join(&p, "link-to-parent/outside.txt").is_err(), "经链接读到项目外的文件");
        assert!(safe_join(&p, "link-to-parent").is_err(), "链接本身指向项目外");
        // 指向项目内部的链接是允许的
        link_dir(&p.join("src"), &p.join("link-inside"));
        assert!(safe_join(&p, "link-inside/main.rs").is_ok());
    }

    #[test]
    fn sensitive_names_are_denied() {
        let (_t, p) = project();
        for bad in [".env", "server.pem", ".git", ".git/config", "src/../.env"] {
            assert!(safe_join(&p, bad).is_err(), "应拒绝：{bad:?}");
        }
        for n in [".ENV", ".env.local", "my.KEY", "id_rsa", "id_rsa.pub", "id_ed25519", ".ssh", ".aws", ".npmrc", "credentials.json", ".git"] {
            assert!(is_sensitive(n), "{n}");
        }
        for n in ["environment.rs", "keyboard.rs", "README.md", "monkey", "src", ".github", ".gitignore", "pem.rs"] {
            assert!(!is_sensitive(n), "不应误伤：{n}");
        }
    }

    #[test]
    fn sensitive_names_are_denied_even_through_links() {
        let (_t, p) = project();
        link_dir(&p.join(".git"), &p.join("innocent-name"));
        assert!(safe_join(&p, "innocent-name/config").is_err(), "经链接访问敏感目录也必须拒绝");
    }

    #[cfg(unix)]
    #[test]
    fn sensitive_names_are_denied_even_through_symlinks() {
        let (_t, p) = project();
        symlink(p.join(".env"), p.join("innocent-name")).unwrap();
        assert!(safe_join(&p, "innocent-name").is_err(), "指向敏感文件的链接也必须拒绝");
    }

    #[test]
    fn listing_hides_sensitive_entries_sorts_and_does_not_follow_links() {
        let (t, p) = project();
        link_dir(&t.0, &p.join("zz-link"));
        let names: Vec<_> = list_dir(&p).unwrap().into_iter().map(|e| (e.name, e.is_dir)).collect();
        assert_eq!(names, vec![("src".into(), true), ("README.md".into(), false), ("zz-link".into(), false)]);
        assert!(list_dir(&p.join("README.md")).is_err());
    }

    #[test]
    fn reads_text_truncates_big_files_and_flags_binary() {
        let (_t, p) = project();
        let f = read_file(&p.join("README.md"), MAX_READ).unwrap();
        assert_eq!((f.data.as_slice(), f.truncated, f.binary, f.size), (&b"hello\n"[..], false, false, 6));

        std::fs::write(p.join("big.txt"), vec![b'a'; 5000]).unwrap();
        let f = read_file(&p.join("big.txt"), 1000).unwrap();
        assert_eq!((f.data.len(), f.truncated, f.size), (1000, true, 5000));

        std::fs::write(p.join("blob.bin"), [1u8, 2, 0, 3]).unwrap();
        let f = read_file(&p.join("blob.bin"), MAX_READ).unwrap();
        assert!(f.binary && f.data.is_empty() && f.size == 4);

        assert!(read_file(&p.join("src"), MAX_READ).is_err(), "目录不是普通文件");
        if cfg!(unix) {
            assert!(read_file(Path::new("/dev/null"), MAX_READ).is_err(), "设备文件被拒绝");
        }
    }

    // ---- 写入 ----

    fn rev(p: &Path) -> String {
        read_file(p, MAX_READ).unwrap().rev
    }

    #[cfg(unix)]
    #[test]
    fn write_replaces_a_markdown_file_atomically_and_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt;
        let (_t, proj) = project();
        let f = proj.join("README.md");
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o640)).unwrap();
        let (size, new_rev) = write_text(&f, "# 新标题\n正文\n".as_bytes(), &rev(&f)).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "# 新标题\n正文\n");
        assert_eq!((size, new_rev.clone()), ("# 新标题\n正文\n".len() as u64, rev(&f)));
        assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o640);
        let left: Vec<_> = std::fs::read_dir(&proj).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.contains(".rd-write")).collect();
        assert!(left.is_empty(), "不应留下临时文件：{left:?}");
        // 用新 rev 可以连续保存
        write_text(&f, b"again\n", &new_rev).unwrap();
    }

    #[test]
    fn write_detects_a_changed_file_and_stale_or_missing_revisions() {
        let (_t, proj) = project();
        let f = proj.join("README.md");
        let opened = rev(&f);
        std::fs::write(&f, "someone else edited\n").unwrap();
        let e = write_text(&f, b"mine\n", &opened).unwrap_err().to_string();
        assert!(e.starts_with("conflict"), "{e}");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "someone else edited\n", "冲突时不得改动文件");
        assert!(write_text(&f, b"mine\n", "").unwrap_err().to_string().starts_with("conflict"));
        assert!(write_text(&f, b"mine\n", "deadbeef").unwrap_err().to_string().starts_with("conflict"));
    }

    #[test]
    fn write_refuses_other_types_bad_content_and_oversize() {
        let (_t, proj) = project();
        let md = proj.join("README.md");
        let r = rev(&md);
        // 不是 Markdown：即使 rev 对也不行
        let main = proj.join("src/main.rs");
        assert!(write_text(&main, b"x", &rev(&main)).is_err());
        assert!(write_text(&proj.join("README.md.sh"), b"x", "a").is_err());
        // 非 UTF-8、含 NUL、超过上限
        assert!(write_text(&md, &[0xff, 0xfe, 0xfd], &r).is_err());
        assert!(write_text(&md, b"a\0b", &r).is_err());
        assert!(write_text(&md, &vec![b'a'; MAX_READ + 1], &r).is_err());
        assert_eq!(std::fs::read_to_string(&md).unwrap(), "hello\n");
        // 恰好等于上限可以
        write_text(&md, &vec![b'a'; MAX_READ], &r).unwrap();
        // 不新建文件
        assert!(write_text(&proj.join("new.md"), b"x", "a").is_err());
        assert!(!proj.join("new.md").exists());
    }

    #[test]
    fn write_refuses_a_file_that_was_truncated_when_opened() {
        let (_t, proj) = project();
        let big = proj.join("big.md");
        std::fs::write(&big, vec![b'a'; MAX_READ + 10]).unwrap();
        let opened = read_file(&big, MAX_READ).unwrap();
        assert!(opened.truncated && opened.rev.is_empty());
        assert!(write_text(&big, b"short", &opened.rev).is_err());
        assert!(write_text(&big, b"short", &rev_of(&opened.data)).is_err(), "拿截断内容的 rev 也不行");
        assert_eq!(std::fs::metadata(&big).unwrap().len(), MAX_READ as u64 + 10);
    }

    #[cfg(unix)]
    #[test]
    fn write_paths_still_go_through_safe_join() {
        let (t, proj) = project();
        std::fs::write(t.0.join("outside.md"), "outside\n").unwrap();
        std::fs::write(proj.join(".env.md"), "x").unwrap();
        symlink(t.0.join("outside.md"), proj.join("link.md")).unwrap();
        // 解析阶段就被拒绝，写入函数根本不会被调用
        assert!(safe_join(&proj, "../outside.md").is_err());
        assert!(safe_join(&proj, "link.md").is_err(), "指向项目外的链接");
        assert!(safe_join(&proj, ".git/notes.md").is_err());
        assert!(safe_join(&proj, ".env").is_err());
        assert_eq!(std::fs::read_to_string(t.0.join("outside.md")).unwrap(), "outside\n");
    }

    // ---- Windows 路径规则：纯函数，在没有 Windows 的机器上也能测 ----

    #[test]
    fn windows_swallows_trailing_dots_and_spaces_so_those_names_are_unsafe() {
        for bad in [".env ", ".env.", ".env..", ".git ", "id_rsa.", "README.md ", "x. "] {
            assert!(is_windows_unsafe_name(bad), "{bad:?}");
            assert!(is_sensitive_for(bad, true), "{bad:?} 在 Windows 上必须被拒绝");
        }
        // 同一个名字在 Unix 上是另一个普通文件，不能误伤
        assert!(!is_sensitive_for("README.md ", false));
        assert!(!is_sensitive_for("notes.", false));
        // 只是点或空格在中间，没问题
        assert!(!is_windows_unsafe_name("my notes.md") && !is_windows_unsafe_name("a.b.c"));
    }

    #[test]
    fn ntfs_alternate_data_streams_and_illegal_characters_are_refused_on_windows() {
        for bad in ["note.md:secret", ".env::$DATA", "a:b", "x<y", "x>y", "x\"y", "x|y", "x?y", "x*y", "bell\x07"] {
            assert!(is_windows_unsafe_name(bad), "{bad:?}");
            assert!(is_sensitive_for(bad, true));
        }
        assert!(!is_sensitive_for("a:b.md", false), "Unix 上冒号是合法字符，不能隐藏这样的文件");
    }

    #[test]
    fn windows_device_names_are_refused_with_or_without_extension_and_in_any_case() {
        for bad in ["CON", "con", "Nul", "AUX", "aux.md", "NUL.txt", "com1", "COM9.log", "lpt1", "LPT9.md", "prn.", "con ", "Aux .md"] {
            assert!(is_windows_unsafe_name(bad), "{bad:?}");
        }
        for ok in ["console", "auxiliary.md", "com10", "com0", "lpt", "null.md", "icon.png", "NUL_x"] {
            assert!(!is_windows_unsafe_name(ok), "{ok:?} 不是设备名");
        }
        assert!(is_sensitive_for("aux.md", true) && !is_sensitive_for("aux.md", false));
    }

    // ---- 新建 / 重命名 / 删除 ----

    #[test]
    fn create_rename_delete_follow_the_same_defense_line() {
        let (t, p) = project();
        // 新建文件
        create_file(&p, "src/new.rs").unwrap();
        assert_eq!(std::fs::read(&p.join("src/new.rs")).unwrap(), b"");
        assert!(create_file(&p, "src/new.rs").is_err(), "重复创建被拒绝");
        assert!(create_file(&p, ".env").is_err(), "敏感名拒绝");
        assert!(create_file(&p, "../outside.txt").is_err(), "越界拒绝");
        assert!(create_file(&p, "sub/inner.txt").is_err(), "父目录不存在时报错");
        if cfg!(windows) {
            assert!(create_file(&p, "aux.md").is_err(), "Windows 设备名拒绝");
        }
        // 新建目录
        create_dir(&p, "docs/guide").unwrap();
        assert!(create_dir(&p, "docs/guide").is_err(), "已存在拒绝");
        assert!(create_dir(&p, ".ssh/keys").is_err(), "敏感中间段拒绝");
        // 重命名
        let moved = rename_entry(&p, "src/new.rs", "renamed.rs").unwrap();
        assert!(moved.ends_with("src/renamed.rs"));
        assert!(rename_entry(&p, "src/renamed.rs", ".env").is_err(), "重命名成敏感名被拒绝");
        assert!(rename_entry(&p, "src/renamed.rs", "main.rs").is_err(), "目标已存在拒绝");
        assert!(rename_entry(&p, "nope.rs", "x.rs").is_err(), "来源不存在拒绝");
        // 删除
        delete_entry(&p, "src/renamed.rs").unwrap();
        assert!(!p.join("src/renamed.rs").exists());
        assert!(delete_entry(&p, ".env").is_err(), "敏感文件永远删不到");
        assert!(delete_entry(&p, ".git").is_err());
        delete_entry(&p, "docs").unwrap();
        assert!(!p.join("docs").exists(), "目录整体删除");
        assert!(delete_entry(&p, "gone.txt").is_err(), "不存在的路径报错");
        // 项目外的文件安然无恙
        assert_eq!(std::fs::read_to_string(t.0.join("outside.txt")).unwrap(), "outside secret\n");
    }

    #[test]
    fn existing_sensitive_rules_are_unchanged_on_both_platforms() {
        for windows in [false, true] {
            for n in [".env", ".ENV", ".env.local", "server.pem", "my.KEY", "id_rsa", ".ssh", ".aws", ".git", "credentials.json"] {
                assert!(is_sensitive_for(n, windows), "{n} windows={windows}");
            }
            for n in ["README.md", "src", "environment.md", "keyboard.md", "main.rs"] {
                assert!(!is_sensitive_for(n, windows), "{n} windows={windows}");
            }
        }
    }

    #[test]
    fn safe_join_on_this_platform_still_rejects_hostile_relative_paths() {
        // 与平台无关的部分：绝对路径、`..`、NUL
        let tmp = std::env::temp_dir();
        for bad in ["../x", "a/../../x", "a\0b"] {
            assert!(safe_join(&tmp, bad).is_err(), "{bad:?}");
        }
    }
}

