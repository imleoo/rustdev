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
const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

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
    if name
        .chars()
        .any(|c| c.is_control() || matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return true;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_ascii_uppercase();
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

/// 谁在访问项目文件。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// 手机、远程桌面等经协议来的一端：敏感名称看不到、碰不到
    Remote,
    /// 坐在宿主机前的用户（本机界面与终端版）：本来就能读写自己的文件，只挡 `.git` 内部
    Owner,
}

fn blocked(access: Access, name: &str, windows: bool) -> bool {
    match access {
        Access::Remote => is_sensitive_for(name, windows),
        Access::Owner => {
            (windows && is_windows_unsafe_name(name)) || name.eq_ignore_ascii_case(".git")
        }
    }
}

/// 只做字面校验的相对路径：不查磁盘，所以已删除的文件也能用（看它的 git diff）。
/// 拒绝与 [`safe_join`] 相同的字面问题（绝对路径、`..`、NUL、敏感名称）；返回 `/` 分隔的规范路径。
pub fn clean_rel(rel: &str) -> Result<String> {
    clean_rel_as(Access::Remote, rel)
}

/// 同 [`clean_rel`]，按 `access` 决定哪些名称不可访问。
pub fn clean_rel_as(access: Access, rel: &str) -> Result<String> {
    if rel.contains('\0') {
        bail!("invalid path");
    }
    let mut parts: Vec<String> = Vec::new();
    for c in Path::new(rel).components() {
        match c {
            Component::Normal(n) => {
                let n = n.to_string_lossy();
                if blocked(access, &n, cfg!(windows)) {
                    bail!("access to this path is not allowed");
                }
                parts.push(n.into_owned());
            }
            Component::CurDir => {}
            _ => bail!("path must be relative and stay inside the project"),
        }
    }
    Ok(parts.join("/"))
}

/// 把客户端给的相对路径解析为项目内的真实路径。
///
/// 拒绝：绝对路径、`..`、NUL、敏感名称；并在 canonicalize 之后确认仍在项目目录内，
/// 因此指向项目外的符号链接也会被拒绝。
pub fn safe_join(project_dir: &Path, rel: &str) -> Result<PathBuf> {
    safe_join_as(Access::Remote, project_dir, rel)
}

/// 同 [`safe_join`]，按 `access` 决定哪些名称不可访问。
pub fn safe_join_as(access: Access, project_dir: &Path, rel: &str) -> Result<PathBuf> {
    if rel.contains('\0') {
        bail!("invalid path");
    }
    let rel_path = Path::new(rel);
    let mut clean = PathBuf::new();
    for c in rel_path.components() {
        match c {
            Component::Normal(n) => {
                let n = n.to_string_lossy();
                if blocked(access, &n, cfg!(windows)) {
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
    let real = joined
        .canonicalize()
        .map_err(|_| anyhow!("no such file or directory"))?;
    if !real.starts_with(&root) {
        bail!("path escapes the project");
    }
    // canonicalize 之后的路径也要再查一遍敏感名称：符号链接可能指向项目内的敏感文件
    if real.strip_prefix(&root).ok().is_some_and(|r| {
        r.components()
            .any(|c| blocked(access, &c.as_os_str().to_string_lossy(), cfg!(windows)))
    }) {
        bail!("access to this path is not allowed");
    }
    Ok(real)
}

pub fn list_dir(dir: &Path) -> Result<Vec<DirEntry>> {
    list_dir_as(Access::Remote, dir)
}

/// 同 [`list_dir`]，按 `access` 决定哪些名称不可访问。
pub fn list_dir_as(access: Access, dir: &Path) -> Result<Vec<DirEntry>> {
    if !dir.is_dir() {
        bail!("not a directory");
    }
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir)
        .context("read directory")?
        .flatten()
        .take(MAX_ENTRIES * 2)
    {
        let name = e.file_name().to_string_lossy().into_owned();
        if blocked(access, &name, cfg!(windows)) {
            continue;
        }
        // 不跟随符号链接：链接本身按普通条目显示
        let Ok(md) = e.metadata() else { continue };
        out.push(DirEntry {
            name,
            is_dir: md.is_dir(),
            size: if md.is_file() { md.len() } else { 0 },
            modified: md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64),
        });
        if out.len() >= MAX_ENTRIES {
            break;
        }
    }
    out.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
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
    f.by_ref()
        .take(max as u64 + 1)
        .read_to_end(&mut buf)
        .context("read")?;
    let binary = buf[..buf.len().min(BINARY_SNIFF)].contains(&0);
    if binary {
        return Ok(FileData {
            size,
            truncated: false,
            binary: true,
            data: vec![],
            rev: String::new(),
        });
    }
    let truncated = buf.len() > max;
    buf.truncate(max);
    let rev = if truncated {
        String::new()
    } else {
        rev_of(&buf)
    };
    Ok(FileData {
        size,
        truncated,
        binary: false,
        data: buf,
        rev,
    })
}

/// 覆盖写入一个已存在的文本文件（本机界面与协议的 `WriteText`），返回（新大小，新 rev）。
/// **路径在这里校验**（项目根身份 + 相对路径 + 不跟随链接逃出项目，`.git`、密钥等敏感名称拒绝），调用方不传算好的路径。
///
/// 只改已有文件，不新建、不改名、不删除；内容必须是 UTF-8 且不超过 [`MAX_READ`]；
/// `base_rev` 必须等于文件当前内容的 rev，否则报 `conflict`。
pub fn save_local(
    project_dir: &Path,
    rel: &str,
    data: &[u8],
    base_rev: &str,
) -> Result<(u64, String)> {
    save_local_as(Access::Remote, project_dir, rel, data, base_rev)
}

/// 同 [`save_local`]，按 `access` 决定哪些名称不可访问。
pub fn save_local_as(
    access: Access,
    project_dir: &Path,
    rel: &str,
    data: &[u8],
    base_rev: &str,
) -> Result<(u64, String)> {
    let real = safe_join_as(access, project_dir, rel)?;
    write_checked(&real, data, base_rev)
}

// ---- 新建 / 重命名 / 删除（桌面端文件树用）----
// 与读取同一套防线：路径必须相对且落在项目目录内，敏感名称一律拒绝。

/// 校验一个新名字：非空、不是 `.`/`..`、不带路径分隔符、不是敏感名（含 Windows 设备名与结尾点/空格）。
fn check_new_name(access: Access, name: &str, windows: bool) -> Result<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        bail!("invalid name");
    }
    if blocked(access, name, windows) {
        bail!("this name is not allowed");
    }
    Ok(())
}

/// 解析一个**可能还不存在**的项目内相对路径：规范化、逐段查敏感名、确认仍落在项目目录内。
/// 与 [`safe_join`] 的区别是允许目标尚未创建（新建用的正是它）；已存在的路径照样可用。
fn join_new_path(access: Access, project_dir: &Path, rel: &str) -> Result<PathBuf> {
    if rel.contains('\0') {
        bail!("invalid path");
    }
    let mut clean = PathBuf::new();
    for c in Path::new(rel).components() {
        match c {
            Component::Normal(n) => {
                let n = n.to_string_lossy();
                if blocked(access, &n, cfg!(windows)) {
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
    // 只看词法路径不够：`link/new.md` 的 `link` 若是指向项目外的链接，文件就建到项目外去了。
    // 目标还不存在，所以找到**已经存在的最深祖先**，解析它的真实路径，必须仍在项目内、且不经过敏感名称。
    let mut ancestor = joined.as_path();
    while ancestor.symlink_metadata().is_err() {
        ancestor = ancestor
            .parent()
            .ok_or_else(|| anyhow!("path escapes the project"))?;
    }
    let real = ancestor
        .canonicalize()
        .map_err(|_| anyhow!("no such file or directory"))?;
    if !real.starts_with(&root) {
        bail!("path escapes the project");
    }
    if real.strip_prefix(&root).ok().is_some_and(|r| {
        r.components()
            .any(|c| blocked(access, &c.as_os_str().to_string_lossy(), cfg!(windows)))
    }) {
        bail!("access to this path is not allowed");
    }
    // 目标自己若已存在，沿真实祖先重建路径（让后面的“已存在”检查看到真实情况）
    let rest = joined.strip_prefix(ancestor).unwrap_or(Path::new(""));
    Ok(if rest.as_os_str().is_empty() {
        real
    } else {
        real.join(rest)
    })
}

/// 在项目内新建空文件。父目录必须已存在，目标已存在（或是指向任何东西的链接）时拒绝。
pub fn create_file(project_dir: &Path, rel: &str) -> Result<PathBuf> {
    create_file_as(Access::Remote, project_dir, rel)
}

/// 同 [`create_file`]，按 `access` 决定哪些名称不可访问。
pub fn create_file_as(access: Access, project_dir: &Path, rel: &str) -> Result<PathBuf> {
    let path = join_new_path(access, project_dir, rel)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow!("invalid name"))?;
    check_new_name(access, name, cfg!(windows))?;
    // `create_new`：检查和创建之间别处冒出同名文件时失败，而不是把它截断
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                anyhow!("already exists: {rel}")
            } else {
                anyhow::Error::new(e).context("create file")
            }
        })?;
    Ok(path)
}

/// 在项目内新建目录（`a/b/c` 会把中间目录一起建出来）。目标已存在时拒绝。
pub fn create_dir(project_dir: &Path, rel: &str) -> Result<PathBuf> {
    create_dir_as(Access::Remote, project_dir, rel)
}

/// 同 [`create_dir`]，按 `access` 决定哪些名称不可访问。
pub fn create_dir_as(access: Access, project_dir: &Path, rel: &str) -> Result<PathBuf> {
    let path = join_new_path(access, project_dir, rel)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow!("invalid name"))?;
    check_new_name(access, name, cfg!(windows))?;
    if path.symlink_metadata().is_ok() {
        bail!("already exists: {rel}");
    }
    std::fs::create_dir_all(&path).context("create directory")?;
    Ok(path)
}

/// 解析要**改动目录项本身**（重命名、删除）的路径：不跟随最后一级链接。
///
/// [`safe_join`] 会把符号链接解析成真实目标，读文件需要这样；但删除、重命名作用在目录项上——
/// 对一个链接，改动的应该是链接本身，不能是它指向的东西（一个指向项目根的链接，删除就会清空整个项目）。
/// 所以：父目录要解析并确认在项目内（路径中间的链接照样不能带出项目），最后一级只看目录项本身，
/// 项目根自己不是一个可以被删除或重命名的条目。
pub fn entry_path(project_dir: &Path, rel: &str) -> Result<PathBuf> {
    entry_path_as(Access::Remote, project_dir, rel)
}

/// 同 [`entry_path`]，按 `access` 决定哪些名称不可访问。
pub fn entry_path_as(access: Access, project_dir: &Path, rel: &str) -> Result<PathBuf> {
    if rel.contains('\0') {
        bail!("invalid path");
    }
    let mut names: Vec<String> = Vec::new();
    for c in Path::new(rel).components() {
        match c {
            Component::Normal(n) => {
                let n = n.to_string_lossy();
                if blocked(access, &n, cfg!(windows)) {
                    bail!("access to this path is not allowed");
                }
                names.push(n.into_owned());
            }
            Component::CurDir => {}
            _ => bail!("path must be relative and stay inside the project"),
        }
    }
    let Some(last) = names.pop() else {
        bail!("the project root cannot be changed")
    };
    let root = project_dir.canonicalize().context("project directory")?;
    let parent = names
        .iter()
        .fold(root.clone(), |p, n| p.join(n))
        .canonicalize()
        .map_err(|_| anyhow!("no such file or directory"))?;
    if !parent.starts_with(&root) {
        bail!("path escapes the project");
    }
    if parent.strip_prefix(&root).ok().is_some_and(|r| {
        r.components()
            .any(|c| blocked(access, &c.as_os_str().to_string_lossy(), cfg!(windows)))
    }) {
        bail!("access to this path is not allowed");
    }
    let entry = parent.join(last);
    entry
        .symlink_metadata()
        .map_err(|_| anyhow!("no such file or directory"))?;
    Ok(entry)
}

/// 两个路径是否指向同一个文件系统对象（用于区分仅大小写的改名与真的重名）。
fn same_entry(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (a.symlink_metadata(), b.symlink_metadata()) {
            (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
            _ => false,
        }
    }
    #[cfg(windows)]
    {
        match (win_files::file_identity(a), win_files::file_identity(b)) {
            (Ok(x), Ok(y)) => x == y,
            _ => false,
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (a, b);
        false
    }
}

/// 同目录内重命名。目标名字过 [`check_new_name`]，已存在时拒绝；对链接改的是链接本身（来源经 [`entry_path`] 校验）。
pub fn rename_entry(project_dir: &Path, rel: &str, new_name: &str) -> Result<PathBuf> {
    rename_entry_as(Access::Remote, project_dir, rel, new_name)
}

/// 同 [`rename_entry`]，按 `access` 决定哪些名称不可访问。
pub fn rename_entry_as(
    access: Access,
    project_dir: &Path,
    rel: &str,
    new_name: &str,
) -> Result<PathBuf> {
    let old = entry_path_as(access, project_dir, rel)?;
    check_new_name(access, new_name, cfg!(windows))?;
    let parent = old.parent().ok_or_else(|| anyhow!("no parent directory"))?;
    let target = parent.join(new_name);
    if target.symlink_metadata().is_ok() {
        // 仅大小写改名（foo → FOO）：目标就是同一个对象时允许 rename；不同对象仍拒绝
        let old_name = old.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let case_only = old_name != new_name && old_name.eq_ignore_ascii_case(new_name);
        if !(case_only && same_entry(&old, &target)) {
            bail!("already exists: {new_name}");
        }
    }
    std::fs::rename(&old, &target).context("rename")?;
    Ok(target)
}

/// Windows 上的文件标识（卷序列号 + 文件索引）与替换辅助，只在 Windows 目标编译。
#[cfg(windows)]
mod win_files {
    use super::*;
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::{
        Foundation::{FILETIME, HANDLE},
        Storage::FileSystem::{
            GetFileInformationByHandle, ReplaceFileW, SetFileAttributesW, SetFileTime,
            BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_WRITE_ATTRIBUTES, REPLACEFILE_WRITE_THROUGH,
        },
    };

    fn wide(path: &Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    pub fn file_identity(path: &Path) -> Result<(u64, u64)> {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .context("open for identity")?;
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: f 的句柄有效；info 是栈上合法结构。
        let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle() as HANDLE, &mut info) };
        if ok == 0 {
            return Err(std::io::Error::last_os_error()).context("GetFileInformationByHandle");
        }
        let idx = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
        Ok((info.dwVolumeSerialNumber as u64, idx))
    }

    pub struct Meta {
        attrs: u32,
        creation: FILETIME,
    }

    pub fn read_meta(path: &Path) -> Option<Meta> {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .ok()?;
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: 句柄有效，info 在栈上。
        if unsafe { GetFileInformationByHandle(f.as_raw_handle() as HANDLE, &mut info) } == 0 {
            return None;
        }
        Some(Meta {
            attrs: info.dwFileAttributes,
            creation: info.ftCreationTime,
        })
    }

    pub fn apply_meta(path: &Path, meta: &Meta) {
        // 用 FILE_WRITE_ATTRIBUTES 打开：即使目标是只读文件也能改创建时间
        if let Ok(f) = std::fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .open(path)
        {
            // SAFETY: 句柄有效，created 是合法 FILETIME；其余时间传空表示不改。
            unsafe {
                SetFileTime(
                    f.as_raw_handle() as HANDLE,
                    &meta.creation,
                    std::ptr::null(),
                    std::ptr::null(),
                )
            };
        }
        let w = wide(path);
        // SAFETY: w 以 NUL 结尾。
        unsafe { SetFileAttributesW(w.as_ptr(), meta.attrs) };
    }

    /// 原子替换并保留原文件的 ACL/属性；共享冲突有限重试，绝不先删除目标。
    pub fn replace_file(tmp: &Path, path: &Path) -> Result<()> {
        let (wpath, wtmp) = (wide(path), wide(tmp));
        let mut last = None;
        for attempt in 0..8u64 {
            // SAFETY: 两个路径字符串都以 NUL 结尾且指向有效内存；无备份、无排除/保留列表。
            let ok = unsafe {
                ReplaceFileW(
                    wpath.as_ptr(),
                    wtmp.as_ptr(),
                    std::ptr::null(),
                    REPLACEFILE_WRITE_THROUGH,
                    std::ptr::null(),
                    std::ptr::null(),
                )
            };
            if ok != 0 {
                return Ok(());
            }
            let e = std::io::Error::last_os_error();
            let code = e.raw_os_error();
            last = Some(e);
            match code {
                // ERROR_SHARING_VIOLATION / ERROR_LOCK_VIOLATION / ERROR_ACCESS_DENIED：文件可能正被其他程序占用
                Some(32) | Some(33) | Some(5) if attempt < 7 => {
                    std::thread::sleep(std::time::Duration::from_millis(30 * (attempt + 1)))
                }
                _ => break,
            }
        }
        Err(last.unwrap_or_else(|| std::io::Error::other("ReplaceFileW failed")))
            .context("replace file (ReplaceFileW)")
    }
}

/// 一个目录项的身份：种类 + 文件系统标识（Unix 上是 设备号 / inode）。
/// 确认框打开时记下，执行前核对：项目根和路径字符串都没变，但同一路径上的东西可能已经被换成另一个
/// （改名走旧的、原位置再建一个同名的），不核对就会递归删除用户从来没确认过的那一个。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryId {
    kind: u8,
    id: (u64, u64),
}

impl EntryId {
    pub fn to_token(&self) -> rd_core::proto::EntryToken {
        rd_core::proto::EntryToken {
            kind: self.kind,
            a: self.id.0,
            b: self.id.1,
        }
    }

    pub fn from_token(t: rd_core::proto::EntryToken) -> Self {
        Self {
            kind: t.kind,
            id: (t.a, t.b),
        }
    }
}

/// 读一个目录项的身份（不跟随最后一级链接）。
pub fn entry_identity(project_dir: &Path, rel: &str) -> Result<EntryId> {
    entry_identity_as(Access::Remote, project_dir, rel)
}

/// 同 [`entry_identity`]，按 `access` 决定哪些名称不可访问。
pub fn entry_identity_as(access: Access, project_dir: &Path, rel: &str) -> Result<EntryId> {
    let path = entry_path_as(access, project_dir, rel)?;
    let meta = path.symlink_metadata().context("stat")?;
    let kind = if meta.file_type().is_symlink() {
        2
    } else if meta.is_dir() {
        1
    } else {
        0
    };
    #[cfg(unix)]
    let id = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    };
    #[cfg(windows)]
    let id = win_files::file_identity(&path).context("file identity")?;
    #[cfg(not(any(unix, windows)))]
    let id = (0, 0);
    Ok(EntryId { kind, id })
}

/// 同 [`delete_entry`]，但先核对这个条目还是确认时看到的那一个，不是就拒绝，什么都不动。
pub fn delete_entry_expecting(project_dir: &Path, rel: &str, expect: &EntryId) -> Result<()> {
    delete_entry_expecting_as(Access::Remote, project_dir, rel, expect)
}

/// 同 [`delete_entry_expecting`]，按 `access` 决定哪些名称不可访问。
pub fn delete_entry_expecting_as(
    access: Access,
    project_dir: &Path,
    rel: &str,
    expect: &EntryId,
) -> Result<()> {
    if &entry_identity_as(access, project_dir, rel)? != expect {
        bail!("{}", rd_core::msg!(EntryReplaced, rel));
    }
    delete_entry_as(access, project_dir, rel)
}

/// 删除文件或整个目录。路径经 [`entry_path`] 校验：项目内、非敏感、不是项目根；**条目本身**不能是敏感名称。
/// 删除一个普通目录是递归的，里面的敏感子项（`.git`、`.env`）会一起被删——这是“删除文件夹”的本来含义，确认框里写的是文件夹名。
/// 对链接删的是链接本身，它指向的东西原样保留。
pub fn delete_entry(project_dir: &Path, rel: &str) -> Result<()> {
    delete_entry_as(Access::Remote, project_dir, rel)
}

/// 同 [`delete_entry`]，按 `access` 决定哪些名称不可访问。
pub fn delete_entry_as(access: Access, project_dir: &Path, rel: &str) -> Result<()> {
    let path = entry_path_as(access, project_dir, rel)?;
    let meta = path.symlink_metadata().context("stat")?;
    if meta.file_type().is_symlink() {
        // Unix 的符号链接用 remove_file；Windows 的目录链接 / 连接点要用 remove_dir（都只删链接本身）
        return std::fs::remove_file(&path)
            .or_else(|_| std::fs::remove_dir(&path))
            .context("delete link");
    }
    if meta.is_dir() {
        std::fs::remove_dir_all(&path).context("delete directory")
    } else {
        std::fs::remove_file(&path).context("delete file")
    }
}

static WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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
    // 同一进程内所有写入（手机的多个连接、本机界面）串行：校验 rev 与 rename 在同一把锁里完成，
    // 否则两端拿同一个基础版本并发保存时都能通过校验，后一次会静默覆盖前一次
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let md = std::fs::metadata(path).context("stat")?;
    if !md.is_file() {
        bail!("not a regular file");
    }
    // 现状必须完整读得下并且 rev 一致；比上限大的文件当时是被截断打开的，不允许写回
    let cur = read_file(path, MAX_READ)?;
    if cur.binary || cur.truncated || cur.rev != base_rev {
        bail!("conflict: the file changed on the host since it was opened");
    }
    let dir = path
        .parent()
        .ok_or_else(|| anyhow!("no parent directory"))?;
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|e| anyhow!("random: {e}"))?;
    let tmp = dir.join(format!(".rd-write-{}.tmp", hex::encode(nonce)));
    #[cfg(windows)]
    let win_meta = win_files::read_meta(path);
    let result = (|| -> Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .context("create temp file")?;
        f.write_all(data).context("write")?;
        f.sync_all().context("sync")?;
        drop(f); // ReplaceFileW 需要目标临时文件已关闭
        #[cfg(not(windows))]
        {
            std::fs::set_permissions(&tmp, md.permissions()).context("set permissions")?;
            std::fs::rename(&tmp, path).context("replace file")?;
        }
        #[cfg(windows)]
        {
            win_files::replace_file(&tmp, path)?;
            if let Some(meta) = &win_meta {
                win_files::apply_meta(path, meta);
            }
        }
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
    fn concurrent_saves_from_the_same_base_revision_let_only_one_win() {
        let (_t, p) = project();
        let md = p.join("README.md");
        for round in 0..20 {
            std::fs::write(&md, format!("round {round}\n")).unwrap();
            let base = read_file(&md, MAX_READ).unwrap().rev;
            let gate = std::sync::Arc::new(std::sync::Barrier::new(4));
            let hs: Vec<_> = (0..4)
                .map(|i| {
                    let (md, base, gate) = (md.clone(), base.clone(), gate.clone());
                    std::thread::spawn(move || {
                        gate.wait();
                        write_checked(&md, format!("writer {i}\n").as_bytes(), &base).is_ok()
                    })
                })
                .collect();
            let wins = hs
                .into_iter()
                .map(|h| h.join().unwrap())
                .filter(|ok| *ok)
                .count();
            assert_eq!(
                wins, 1,
                "同一基础版本并发写入，只能有一个成功（第 {round} 轮）"
            );
        }
    }

    #[test]
    fn accepts_normal_relative_paths() {
        let (_t, p) = project();
        assert!(safe_join(&p, "").unwrap().ends_with("proj"));
        assert!(safe_join(&p, ".").unwrap().ends_with("proj"));
        assert!(safe_join(&p, "src/main.rs")
            .unwrap()
            .ends_with("src/main.rs"));
        assert!(safe_join(&p, "./src/./main.rs").is_ok());
    }

    #[test]
    fn rejects_traversal_absolute_and_nul() {
        let (_t, p) = project();
        for bad in [
            "..",
            "../outside.txt",
            "src/../../outside.txt",
            "/etc/passwd",
            "src/../..",
            "a\0b",
            "src/main.rs/../../../outside.txt",
        ] {
            assert!(safe_join(&p, bad).is_err(), "应拒绝：{bad:?}");
        }
    }

    /// R29-01（P0）：删除、重命名作用在目录项上。一个指向项目内目录（甚至项目根）的链接，
    /// 以前会被解析成真实目标——删链接等于 `remove_dir_all` 目标，指向 `.` 的链接能清空整个项目。
    #[cfg(unix)]
    #[test]
    fn deleting_or_renaming_a_link_touches_the_link_and_never_its_target() {
        let (_t, p) = project();
        std::fs::create_dir_all(p.join("keep/inner")).unwrap();
        std::fs::write(p.join("keep/inner/data.txt"), "precious").unwrap();
        symlink(p.join("keep"), p.join("link-to-dir")).unwrap();
        symlink(&p, p.join("link-to-root")).unwrap();
        symlink(p.join("README.md"), p.join("link-to-file")).unwrap();

        // 重命名：改的是链接的名字，目标原来的名字还在
        let moved = rename_entry(&p, "link-to-dir", "renamed-link").unwrap();
        assert!(
            moved.symlink_metadata().unwrap().file_type().is_symlink(),
            "改名之后它还是链接"
        );
        assert!(
            p.join("keep/inner/data.txt").exists() && !p.join("link-to-dir").exists(),
            "目标被改名了，或链接还在原处"
        );

        // 删除：只删链接
        delete_entry(&p, "renamed-link").unwrap();
        assert!(
            p.join("keep/inner/data.txt").exists(),
            "链接指向的目录被删了"
        );
        delete_entry(&p, "link-to-file").unwrap();
        assert!(p.join("README.md").exists(), "链接指向的文件被删了");
        delete_entry(&p, "link-to-root").unwrap();
        assert!(
            p.join("README.md").exists() && p.join("keep").exists(),
            "指向项目根的链接清空了整个项目"
        );

        // 项目根自己、路径中间的外部链接都不是可以改动的条目
        for bad in ["", ".", "./"] {
            assert!(
                delete_entry(&p, bad).is_err() && rename_entry(&p, bad, "x").is_err(),
                "项目根不能被改动：{bad:?}"
            );
        }
        assert!(p.join("README.md").exists());
    }

    /// R30-01（P0）：项目根在登记之后被外部工具改名、原位置换成指向别处的链接。确认框里留着的相对路径
    /// 全矩阵：每一个会改磁盘的入口 × 每一种“让路径指向项目之外”的办法，项目外面的东西一个字节都不能变。
    /// 新增会改磁盘的公开函数必须加进 `mutate`（否则测试里看不到它）。
    #[cfg(unix)]
    #[test]
    fn no_mutation_entry_point_reaches_outside_the_project() {
        fn snapshot(dir: &Path) -> Vec<String> {
            fn walk(d: &Path, prefix: &str, out: &mut Vec<String>) {
                let mut names: Vec<_> = std::fs::read_dir(d)
                    .unwrap()
                    .map(|e| e.unwrap().file_name())
                    .collect();
                names.sort();
                for n in names {
                    let p = d.join(&n);
                    let label = format!("{prefix}/{}", n.to_string_lossy());
                    let md = std::fs::symlink_metadata(&p).unwrap();
                    if md.file_type().is_symlink() {
                        out.push(format!(
                            "{label} -> {}",
                            std::fs::read_link(&p).unwrap().display()
                        ));
                    } else if md.is_dir() {
                        out.push(format!("{label}/"));
                        walk(&p, &label, out);
                    } else {
                        out.push(format!(
                            "{label} = {:?}",
                            std::fs::read_to_string(&p).unwrap_or_default()
                        ));
                    }
                }
            }
            let mut out = vec![];
            walk(dir, "", &mut out);
            out
        }
        // 每个会改磁盘的入口都在这里：对同一个 rel 全部试一遍
        let mutate = |p: &Path, rel: &str| {
            // 最坏情况：调用方带着**正确的** rev（直接读真实文件算出，不经任何校验），拦不拦得住只看入口自己的路径校验
            let rev = |r: &str| {
                std::fs::read(p.join(r))
                    .map(|d| rev_of(&d))
                    .unwrap_or_default()
            };
            let _ = save_local(p, rel, b"PWNED\n", &rev(rel));
            let _ = create_file(p, rel);
            let _ = create_dir(p, rel);
            let _ = rename_entry(p, rel, "renamed.md");
            if let Ok(id) = entry_identity(p, rel) {
                let _ = delete_entry_expecting(p, rel, &id);
            }
            let _ = delete_entry(p, rel);
        };

        // 场景 1–5：项目内的东西指向外面（目录链接、文件链接）、`..`、绝对路径
        let (t, proj) = project();
        let outside = t.0.join("outside-dir");
        std::fs::create_dir_all(outside.join("deep")).unwrap();
        std::fs::write(outside.join("f.md"), "outside f\n").unwrap();
        std::fs::write(outside.join("deep/g.md"), "outside g\n").unwrap();
        symlink(&outside, proj.join("dirlink")).unwrap();
        symlink(outside.join("f.md"), proj.join("filelink.md")).unwrap();
        symlink(outside.join("deep"), proj.join("src/deeplink")).unwrap();
        let abs = outside.join("f.md").display().to_string();
        let before = snapshot(&outside);
        let outside_file = std::fs::read_to_string(t.0.join("outside.txt")).unwrap();
        for rel in [
            "dirlink/f.md",
            "dirlink/deep/g.md",
            "dirlink/new.md",
            "dirlink/newdir/x.md",
            "filelink.md/x",
            "src/deeplink/g.md",
            "src/deeplink/new.md",
            "../outside-dir/f.md",
            "../outside.txt",
            "src/../../outside-dir/f.md",
            abs.as_str(),
        ] {
            mutate(&proj, rel);
            assert_eq!(
                snapshot(&outside),
                before,
                "rel={rel:?}：项目外的目录被改了"
            );
            assert_eq!(
                std::fs::read_to_string(t.0.join("outside.txt")).unwrap(),
                outside_file,
                "rel={rel:?}：项目外的文件被改了"
            );
        }
        // 链接本身是项目里的东西：改名 / 删除只动链接，不动目标
        for rel in ["dirlink", "filelink.md", "src/deeplink"] {
            mutate(&proj, rel);
            assert!(
                !outside.join("f.md").is_symlink()
                    && std::fs::read_to_string(outside.join("f.md")).unwrap() == "outside f\n",
                "rel={rel:?}：目标被动了"
            );
            assert!(std::fs::read_to_string(outside.join("deep/g.md")).unwrap() == "outside g\n");
        }
    }

    /// R31-01（P0）：删除确认只存了路径。项目根、路径字符串都没变，同一路径上的东西却可以被换成另一个
    /// （原来的改名走、原位置新建一个同名的）：旧确认不能删到用户从没确认过的那个。四类替换，两边内容都要完整。
    #[cfg(unix)]
    #[test]
    fn a_delete_confirmed_for_one_object_never_removes_a_different_one_at_the_same_path() {
        let (t, p) = project();
        let put = |rel: &str, body: &str| {
            let f = p.join(rel);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, body).unwrap();
        };
        // 对照：确认之后什么都没变，照常删除
        put("same/inner.txt", "x");
        let id = entry_identity(&p, "same").unwrap();
        assert!(delete_entry_expecting(&p, "same", &id).is_ok() && !p.join("same").exists());

        // 1. 文件 → 另一个文件
        put("f.txt", "old file");
        let id = entry_identity(&p, "f.txt").unwrap();
        std::fs::rename(p.join("f.txt"), p.join("f-old.txt")).unwrap();
        put("f.txt", "new file");
        assert!(delete_entry_expecting(&p, "f.txt", &id).is_err());
        assert_eq!(
            std::fs::read_to_string(p.join("f.txt")).unwrap(),
            "new file"
        );
        assert_eq!(
            std::fs::read_to_string(p.join("f-old.txt")).unwrap(),
            "old file"
        );

        // 2. 文件 → 非空目录
        put("g.txt", "old");
        let id = entry_identity(&p, "g.txt").unwrap();
        std::fs::rename(p.join("g.txt"), p.join("g-old.txt")).unwrap();
        put("g.txt/child.txt", "child");
        assert!(delete_entry_expecting(&p, "g.txt", &id).is_err());
        assert!(p.join("g.txt/child.txt").exists() && p.join("g-old.txt").exists());

        // 3. 目录 → 另一棵非空目录
        put("build/a/x.txt", "old tree");
        let id = entry_identity(&p, "build").unwrap();
        std::fs::rename(p.join("build"), p.join("build-old")).unwrap();
        put("build/b/y.txt", "new tree");
        assert!(delete_entry_expecting(&p, "build", &id).is_err());
        assert!(p.join("build/b/y.txt").exists() && p.join("build-old/a/x.txt").exists());

        // 4. 父目录 → 指向项目内另一个目录的链接
        put("d/build/z.txt", "under d");
        put("other/build/w.txt", "under other");
        let id = entry_identity(&p, "d/build").unwrap();
        std::fs::rename(p.join("d"), p.join("d-old")).unwrap();
        symlink(p.join("other"), p.join("d")).unwrap();
        assert!(delete_entry_expecting(&p, "d/build", &id).is_err());
        assert!(p.join("other/build/w.txt").exists() && p.join("d-old/build/z.txt").exists());
        let _ = t;
    }

    /// 新建文件 / 目录经父目录里的链接建到项目外；另外“检查不存在再写”之间冒出同名文件会被截断。
    #[cfg(unix)]
    #[test]
    fn creating_through_a_linked_parent_never_leaves_the_project() {
        let (t, p) = project();
        let outside = t.0.join("outside-dir");
        std::fs::create_dir_all(&outside).unwrap();
        symlink(&outside, p.join("link")).unwrap();
        assert!(create_file(&p, "link/new.md").is_err(), "文件建到了项目外");
        assert!(create_dir(&p, "link/sub").is_err(), "目录建到了项目外");
        assert!(create_dir(&p, "link/sub/deeper").is_err());
        assert!(
            std::fs::read_dir(&outside).unwrap().next().is_none(),
            "项目外的目录里多了东西"
        );
        // 指向项目内部的链接：落点仍在项目里，允许
        std::fs::create_dir_all(p.join("real")).unwrap();
        symlink(p.join("real"), p.join("alias")).unwrap();
        assert!(create_file(&p, "alias/ok.md").is_ok() && p.join("real/ok.md").exists());
        // 正常的多级新建照常
        assert!(create_dir(&p, "a/b/c").is_ok() && p.join("a/b/c").is_dir());
        // 已存在的文件不被截断
        std::fs::write(p.join("keep.txt"), "precious").unwrap();
        let e = create_file(&p, "keep.txt").unwrap_err().to_string();
        assert!(e.contains("already exists"), "{e}");
        assert_eq!(
            std::fs::read_to_string(p.join("keep.txt")).unwrap(),
            "precious"
        );
    }

    #[test]
    fn owner_sees_secrets_remote_does_not_and_nobody_touches_git() {
        let (_t, p) = project();
        std::fs::write(p.join(".env"), "K=1").unwrap();
        std::fs::create_dir_all(p.join(".git")).unwrap();
        let names = |a| -> Vec<String> {
            let list = list_dir_as(a, &p).unwrap();
            list.into_iter().map(|e| e.name).collect()
        };
        assert!(names(Access::Owner).contains(&".env".to_string()));
        assert!(!names(Access::Remote).contains(&".env".to_string()));
        assert!(!names(Access::Owner).contains(&".git".to_string()));
        assert!(safe_join_as(Access::Owner, &p, ".env").is_ok());
        assert!(safe_join(&p, ".env").is_err());
        for bad in [".git", ".GIT/config", "../outside.txt"] {
            assert!(safe_join_as(Access::Owner, &p, bad).is_err(), "{bad}");
        }
        assert!(delete_entry(&p, ".env").is_err());
        assert!(rename_entry_as(Access::Owner, &p, ".env", ".git").is_err());
        delete_entry_as(Access::Owner, &p, ".env").unwrap();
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
        assert!(
            safe_join(&p, "link-to-parent/outside.txt").is_err(),
            "经链接读到项目外的文件"
        );
        assert!(
            safe_join(&p, "link-to-parent").is_err(),
            "链接本身指向项目外"
        );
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
        for n in [
            ".ENV",
            ".env.local",
            "my.KEY",
            "id_rsa",
            "id_rsa.pub",
            "id_ed25519",
            ".ssh",
            ".aws",
            ".npmrc",
            "credentials.json",
            ".git",
        ] {
            assert!(is_sensitive(n), "{n}");
        }
        for n in [
            "environment.rs",
            "keyboard.rs",
            "README.md",
            "monkey",
            "src",
            ".github",
            ".gitignore",
            "pem.rs",
        ] {
            assert!(!is_sensitive(n), "不应误伤：{n}");
        }
    }

    #[test]
    fn sensitive_names_are_denied_even_through_links() {
        let (_t, p) = project();
        link_dir(&p.join(".git"), &p.join("innocent-name"));
        assert!(
            safe_join(&p, "innocent-name/config").is_err(),
            "经链接访问敏感目录也必须拒绝"
        );
    }

    #[cfg(unix)]
    #[test]
    fn sensitive_names_are_denied_even_through_symlinks() {
        let (_t, p) = project();
        symlink(p.join(".env"), p.join("innocent-name")).unwrap();
        assert!(
            safe_join(&p, "innocent-name").is_err(),
            "指向敏感文件的链接也必须拒绝"
        );
    }

    #[test]
    fn listing_hides_sensitive_entries_sorts_and_does_not_follow_links() {
        let (t, p) = project();
        link_dir(&t.0, &p.join("zz-link"));
        let names: Vec<_> = list_dir(&p)
            .unwrap()
            .into_iter()
            .map(|e| (e.name, e.is_dir))
            .collect();
        assert_eq!(
            names,
            vec![
                ("src".into(), true),
                ("README.md".into(), false),
                ("zz-link".into(), false)
            ]
        );
        assert!(list_dir(&p.join("README.md")).is_err());
    }

    #[test]
    fn reads_text_truncates_big_files_and_flags_binary() {
        let (_t, p) = project();
        let f = read_file(&p.join("README.md"), MAX_READ).unwrap();
        assert_eq!(
            (f.data.as_slice(), f.truncated, f.binary, f.size),
            (&b"hello\n"[..], false, false, 6)
        );

        std::fs::write(p.join("big.txt"), vec![b'a'; 5000]).unwrap();
        let f = read_file(&p.join("big.txt"), 1000).unwrap();
        assert_eq!((f.data.len(), f.truncated, f.size), (1000, true, 5000));

        std::fs::write(p.join("blob.bin"), [1u8, 2, 0, 3]).unwrap();
        let f = read_file(&p.join("blob.bin"), MAX_READ).unwrap();
        assert!(f.binary && f.data.is_empty() && f.size == 4);

        assert!(
            read_file(&p.join("src"), MAX_READ).is_err(),
            "目录不是普通文件"
        );
        if cfg!(unix) {
            assert!(
                read_file(Path::new("/dev/null"), MAX_READ).is_err(),
                "设备文件被拒绝"
            );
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
        let (size, new_rev) = write_checked(&f, "# 新标题\n正文\n".as_bytes(), &rev(&f)).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "# 新标题\n正文\n");
        assert_eq!(
            (size, new_rev.clone()),
            ("# 新标题\n正文\n".len() as u64, rev(&f))
        );
        assert_eq!(
            std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o640
        );
        let left: Vec<_> = std::fs::read_dir(&proj)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".rd-write"))
            .collect();
        assert!(left.is_empty(), "不应留下临时文件：{left:?}");
        // 用新 rev 可以连续保存
        write_checked(&f, b"again\n", &new_rev).unwrap();
    }

    #[test]
    fn write_detects_a_changed_file_and_stale_or_missing_revisions() {
        let (_t, proj) = project();
        let f = proj.join("README.md");
        let opened = rev(&f);
        std::fs::write(&f, "someone else edited\n").unwrap();
        let e = write_checked(&f, b"mine\n", &opened)
            .unwrap_err()
            .to_string();
        assert!(e.starts_with("conflict"), "{e}");
        assert_eq!(
            std::fs::read_to_string(&f).unwrap(),
            "someone else edited\n",
            "冲突时不得改动文件"
        );
        assert!(write_checked(&f, b"mine\n", "")
            .unwrap_err()
            .to_string()
            .starts_with("conflict"));
        assert!(write_checked(&f, b"mine\n", "deadbeef")
            .unwrap_err()
            .to_string()
            .starts_with("conflict"));
    }

    #[test]
    fn write_refuses_bad_content_oversize_and_new_files() {
        let (_t, proj) = project();
        let md = proj.join("README.md");
        let r = rev(&md);
        // 非 UTF-8、含 NUL、超过上限
        assert!(write_checked(&md, &[0xff, 0xfe, 0xfd], &r).is_err());
        assert!(write_checked(&md, b"a\0b", &r).is_err());
        assert!(write_checked(&md, &vec![b'a'; MAX_READ + 1], &r).is_err());
        assert_eq!(std::fs::read_to_string(&md).unwrap(), "hello\n");
        // 恰好等于上限可以
        write_checked(&md, &vec![b'a'; MAX_READ], &r).unwrap();
        // 不新建文件
        assert!(write_checked(&proj.join("new.md"), b"x", "a").is_err());
        assert!(!proj.join("new.md").exists());
    }

    #[test]
    fn write_refuses_a_file_that_was_truncated_when_opened() {
        let (_t, proj) = project();
        let big = proj.join("big.md");
        std::fs::write(&big, vec![b'a'; MAX_READ + 10]).unwrap();
        let opened = read_file(&big, MAX_READ).unwrap();
        assert!(opened.truncated && opened.rev.is_empty());
        assert!(write_checked(&big, b"short", &opened.rev).is_err());
        assert!(
            write_checked(&big, b"short", &rev_of(&opened.data)).is_err(),
            "拿截断内容的 rev 也不行"
        );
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
        assert_eq!(
            std::fs::read_to_string(t.0.join("outside.md")).unwrap(),
            "outside\n"
        );
    }

    // ---- Windows 路径规则：纯函数，在没有 Windows 的机器上也能测 ----

    #[test]
    fn windows_swallows_trailing_dots_and_spaces_so_those_names_are_unsafe() {
        for bad in [
            ".env ",
            ".env.",
            ".env..",
            ".git ",
            "id_rsa.",
            "README.md ",
            "x. ",
        ] {
            assert!(is_windows_unsafe_name(bad), "{bad:?}");
            assert!(
                is_sensitive_for(bad, true),
                "{bad:?} 在 Windows 上必须被拒绝"
            );
        }
        // 同一个名字在 Unix 上是另一个普通文件，不能误伤
        assert!(!is_sensitive_for("README.md ", false));
        assert!(!is_sensitive_for("notes.", false));
        // 只是点或空格在中间，没问题
        assert!(!is_windows_unsafe_name("my notes.md") && !is_windows_unsafe_name("a.b.c"));
    }

    #[test]
    fn ntfs_alternate_data_streams_and_illegal_characters_are_refused_on_windows() {
        for bad in [
            "note.md:secret",
            ".env::$DATA",
            "a:b",
            "x<y",
            "x>y",
            "x\"y",
            "x|y",
            "x?y",
            "x*y",
            "bell\x07",
        ] {
            assert!(is_windows_unsafe_name(bad), "{bad:?}");
            assert!(is_sensitive_for(bad, true));
        }
        assert!(
            !is_sensitive_for("a:b.md", false),
            "Unix 上冒号是合法字符，不能隐藏这样的文件"
        );
    }

    #[test]
    fn windows_device_names_are_refused_with_or_without_extension_and_in_any_case() {
        for bad in [
            "CON", "con", "Nul", "AUX", "aux.md", "NUL.txt", "com1", "COM9.log", "lpt1", "LPT9.md",
            "prn.", "con ", "Aux .md",
        ] {
            assert!(is_windows_unsafe_name(bad), "{bad:?}");
        }
        for ok in [
            "console",
            "auxiliary.md",
            "com10",
            "com0",
            "lpt",
            "null.md",
            "icon.png",
            "NUL_x",
        ] {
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
        assert_eq!(std::fs::read(p.join("src/new.rs")).unwrap(), b"");
        assert!(create_file(&p, "src/new.rs").is_err(), "重复创建被拒绝");
        assert!(create_file(&p, ".env").is_err(), "敏感名拒绝");
        assert!(create_file(&p, "../outside.txt").is_err(), "越界拒绝");
        assert!(
            create_file(&p, "sub/inner.txt").is_err(),
            "父目录不存在时报错"
        );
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
        assert!(
            rename_entry(&p, "src/renamed.rs", ".env").is_err(),
            "重命名成敏感名被拒绝"
        );
        assert!(
            rename_entry(&p, "src/renamed.rs", "main.rs").is_err(),
            "目标已存在拒绝"
        );
        assert!(
            rename_entry(&p, "nope.rs", "x.rs").is_err(),
            "来源不存在拒绝"
        );
        // 删除
        delete_entry(&p, "src/renamed.rs").unwrap();
        assert!(!p.join("src/renamed.rs").exists());
        assert!(delete_entry(&p, ".env").is_err(), "敏感文件永远删不到");
        assert!(delete_entry(&p, ".git").is_err());
        delete_entry(&p, "docs").unwrap();
        assert!(!p.join("docs").exists(), "目录整体删除");
        assert!(delete_entry(&p, "gone.txt").is_err(), "不存在的路径报错");
        // 项目外的文件安然无恙
        assert_eq!(
            std::fs::read_to_string(t.0.join("outside.txt")).unwrap(),
            "outside secret\n"
        );
    }

    #[test]
    fn existing_sensitive_rules_are_unchanged_on_both_platforms() {
        for windows in [false, true] {
            for n in [
                ".env",
                ".ENV",
                ".env.local",
                "server.pem",
                "my.KEY",
                "id_rsa",
                ".ssh",
                ".aws",
                ".git",
                "credentials.json",
            ] {
                assert!(is_sensitive_for(n, windows), "{n} windows={windows}");
            }
            for n in [
                "README.md",
                "src",
                "environment.md",
                "keyboard.md",
                "main.rs",
            ] {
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
