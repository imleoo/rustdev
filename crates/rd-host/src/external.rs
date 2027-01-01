//! 发现并接管本机正在运行的 CLI 进程。设计见 docs/Session-Takeover.md §4。
//!
//! 已经在别的终端里跑着的进程，它的 PTY 主端属于终端模拟器，host 拿不到，所以不能“夺取”。
//! 接管的做法是：结束原进程，再在 host 自己的 PTY 里用工具的 resume 命令继续同一个对话。
//! 只延续对话，不延续屏幕和未完成的工具调用。
//!
//! 进程对应哪个会话，各工具的办法不同（2026-12-13 在真实进程上核对过）：
//!
//! | 工具 | 办法 | 可信度 |
//! |---|---|---|
//! | claude | `~/.claude/sessions/<pid>.json`，含会话 ID、目录、状态 | 确认 |
//! | codebuddy | `~/.codebuddy/sessions/<pid>.json`，字段同 claude，没有状态 | 确认，状态未知 |
//! | codex | 没有 pid 文件。按进程的工作目录和启动时间，在 `~/.codex/sessions/**/rollout-*.jsonl` 里找首行 `session_meta` 对得上的 | 推测，需要确认 |
//! | agy | 运行中的进程不持有任何会话文件，没有可靠映射 | 只列出，不能接管 |

use crate::{
    config::ToolRegistry,
    handler::{create_session_reserved, reserve_session},
    session::{Session, SessionManager},
};
use rd_core::proto::{ExternalInfo, ExternalStatus};
use serde::{Deserialize, Serialize};
use std::{
    io::{Error, ErrorKind},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

/// 结束原进程后等待它退出的时间。超时不会升级成强杀：宁可接管失败，也不留下两个进程写同一个会话。
pub const DEFAULT_GRACE: Duration = Duration::from_secs(10);
/// pid 文件里的启动时间与进程实际启动时间允许的误差（秒）。超出就认为 pid 文件是陈旧的。
const START_SLACK_SECS: i64 = 10;
/// pid 文件大小上限，防止被塞进巨大的文件。
const MAX_PID_FILE: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    /// 父进程 PID（Windows 用于包装链与宿主会话排除；Unix 可留空）。
    pub ppid: Option<u32>,
    /// 启动时间，Unix 秒。
    pub started: i64,
    /// 控制终端，如 `ttys002`；Windows 用会话标记代替。
    pub tty: String,
    /// 命令行的第一个词。
    pub argv0: String,
    /// 命令行里其余的词（按空白切开，路径里有空格时不准确，只用来认工具和排除非交互用法）。
    pub args: Vec<String>,
}

/// 对进程表的访问。抽成接口是为了在测试里用假进程表。
pub trait System: Send + Sync {
    /// 当前用户名下、有控制终端的进程。
    fn processes(&self) -> Vec<ProcInfo>;
    /// 按 pid 查一个进程（同样只含当前用户、有终端的）。
    fn process(&self, pid: u32) -> Option<ProcInfo>;
    /// 请求进程退出（SIGTERM）。发信号前会再确认 `pid` 对应的仍是启动时间为 `started` 的那个进程。
    fn terminate(&self, pid: u32, started: i64) -> std::io::Result<()>;
    /// 原进程现在是不是还活着。**三态**：查不到（`ps` 起不来、输出解析不了）是 `Unknown`，不能当成“已退出”——
    /// 接管在它之后会启动一个操作同一对话、同一工作目录的替代进程，错判“已退出”就会出现两个进程同时在写。
    /// 默认实现按 `process` 判断（进程表里没有了就是已退出），真实系统另有更严格的实现。
    fn liveness(&self, pid: u32, started: i64) -> Liveness {
        match self.process(pid) {
            Some(p) if p.started == started => Liveness::Alive,
            _ => Liveness::Gone,
        }
    }
    /// 进程当前的工作目录；取不到就是 `None`。
    fn cwd(&self, _pid: u32) -> Option<PathBuf> {
        None
    }
}

/// 原进程的存活状态，见 [`System::liveness`]。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Liveness {
    Alive,
    /// 确认已经退出（或这个号码已经被别的进程占用）。
    Gone,
    /// 没能确认：继续等，等到期限仍是这个状态就放弃接管。
    Unknown,
}

/// 不支持的平台：没有任何可接管的进程。
pub struct NoSystem;

impl System for NoSystem {
    fn processes(&self) -> Vec<ProcInfo> {
        vec![]
    }
    fn process(&self, _pid: u32) -> Option<ProcInfo> {
        None
    }
    fn terminate(&self, _pid: u32, _started: i64) -> std::io::Result<()> {
        Err(Error::new(
            ErrorKind::Unsupported,
            "not supported on this platform",
        ))
    }
}

/// 会话 ID 要拼进命令行，所以只接受一个很窄的字符集，且不能以 `-` 开头（否则会被当成选项）。
pub fn valid_session_id(id: &str) -> bool {
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    id.len() <= 128
        && first.is_ascii_alphanumeric()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '-'))
}

/// 每个工具的 resume 参数。固定模板，不接受客户端传入。
fn resume_args(tool: &str, session_id: &str) -> Option<Vec<String>> {
    match tool {
        "claude" | "codebuddy" => Some(vec!["--resume".into(), session_id.into()]),
        "codex" => Some(vec!["resume".into(), session_id.into()]),
        _ => None, // agy 虽然有 --resume，但没有可靠的进程到会话映射，所以这里不给，接管会被拒绝
    }
}

#[derive(Debug, Deserialize)]
struct PidFile {
    pid: u32,
    #[serde(rename = "sessionId")]
    session_id: String,
    cwd: String,
    #[serde(rename = "startedAt")]
    started_at_ms: i64,
    kind: Option<String>,
    status: Option<String>,
}

/// codex 的这些子命令不是用户在终端里交互使用的那种（后台服务、一次性执行等）。
const CODEX_NON_INTERACTIVE: &[&str] = &[
    "app-server",
    "exec",
    "mcp-server",
    "mcp",
    "proto",
    "login",
    "logout",
    "completion",
    "apply",
    "cloud",
];

/// 跨平台取程序名：同时按 `/` 与 `\\` 切，去掉首尾引号，并转小写。
fn program_base(s: &str) -> &str {
    s.trim_matches('"').rsplit(['/', '\\']).next().unwrap_or(s)
}

/// 程序名归一化：去掉 Windows 可执行文件/脚本扩展名并转小写（`Claude.EXE` → `claude`）。
fn normalized_program(s: &str) -> String {
    let base = program_base(s).to_ascii_lowercase();
    for ext in [".exe", ".cmd", ".bat", ".com", ".ps1"] {
        if let Some(stripped) = base.strip_suffix(ext) {
            return stripped.to_string();
        }
    }
    base
}

/// 解释器启动脚本时的名字归一化（`codex.js` → `codex`）。
fn script_tool_name(s: &str) -> String {
    let base = normalized_program(s);
    for ext in [".js", ".mjs", ".cjs", ".py", ".rb", ".ts"] {
        if let Some(stripped) = base.strip_suffix(ext) {
            return stripped.to_string();
        }
    }
    base
}

fn is_launcher(name: &str) -> bool {
    matches!(
        name,
        "node" | "nodejs" | "bun" | "deno" | "python" | "python3" | "ruby"
    ) || name.starts_with("python3.")
}

fn is_shell_wrapper(p: &ProcInfo) -> bool {
    matches!(
        normalized_program(&p.argv0).as_str(),
        "cmd" | "powershell" | "pwsh"
    )
}

/// 按 Windows `CommandLineToArgvW` 的引号规则拆命令行（纯函数，可在 macOS 上单测）。
pub fn split_windows_command_line(line: &str) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let (n, mut i) = (chars.len(), 0usize);
    let mut out = Vec::new();
    while i < n {
        while i < n && (chars[i] == ' ' || chars[i] == '\t') {
            i += 1;
        }
        if i >= n {
            break;
        }
        let mut arg = String::new();
        let mut quoted = false;
        while i < n {
            let c = chars[i];
            if c == '\\' {
                let mut bs = 0usize;
                while i < n && chars[i] == '\\' {
                    bs += 1;
                    i += 1;
                }
                if i < n && chars[i] == '"' {
                    for _ in 0..bs / 2 {
                        arg.push('\\');
                    }
                    if bs % 2 == 1 {
                        arg.push('"');
                    } else {
                        quoted = !quoted;
                    }
                    i += 1;
                } else {
                    for _ in 0..bs {
                        arg.push('\\');
                    }
                }
            } else if c == '"' {
                if quoted && i + 1 < n && chars[i + 1] == '"' {
                    arg.push('"');
                    i += 2;
                } else {
                    quoted = !quoted;
                    i += 1;
                }
            } else if !quoted && (c == ' ' || c == '\t') {
                break;
            } else {
                arg.push(c);
                i += 1;
            }
        }
        out.push(arg);
    }
    out
}

/// 从解释器启动的脚本路径里找工具名：先看文件名，再看路径段（`.../claude-code/cli.js`）。
fn tool_from_launcher_arg(script: &str, names: &[String]) -> Option<String> {
    let base = script_tool_name(script);
    if names.iter().any(|n| n == &base) {
        return Some(base);
    }
    for seg in script.trim_matches('"').split(['/', '\\']) {
        let seg = seg.to_ascii_lowercase();
        for n in names {
            if seg == *n || seg.starts_with(&format!("{n}-")) || seg.starts_with(&format!("{n}_")) {
                return Some(n.clone());
            }
        }
    }
    None
}

/// Windows 的 `cmd /c "..."` 包装：取出交给 cmd 执行的那组 argv。
fn unwrap_cmd_args(args: &[String]) -> Option<Vec<String>> {
    let pos = args.iter().position(|a| {
        let l = a.to_ascii_lowercase();
        l == "/c" || l == "/k"
    })?;
    let tail = &args[pos + 1..];
    if tail.is_empty() {
        return None;
    }
    // cmd 的 /c 之后本质是一条命令串；Windows 命令行解析器已经拆过一遍，若只剩一个参数可能带引号/空格，重新按规则拆一次。
    let joined = tail.join(" ");
    let reparsed = split_windows_command_line(&joined);
    Some(if reparsed.is_empty() {
        tail.to_vec()
    } else {
        reparsed
    })
}

/// 进程对应哪个登记过的工具；不是交互式用法的返回 `None`。
fn detect_tool(p: &ProcInfo, names: &[String]) -> Option<String> {
    let first0 = normalized_program(&p.argv0);
    let mut first = first0;
    let mut rest: Vec<String> = p.args.clone();
    if first == "cmd" {
        let inner = unwrap_cmd_args(&p.args)?;
        let (head, tail) = inner.split_first()?;
        first = normalized_program(head);
        rest = tail.to_vec();
    } else if first == "powershell" || first == "pwsh" {
        // PowerShell 只是终端外壳；真正运行的工具进程会被单独发现，避免重复列出外壳进程。
        return None;
    }
    let tool: String;
    if names.iter().any(|n| n == &first) {
        tool = first;
    } else if is_launcher(&first) {
        let i = rest.iter().position(|a| !a.starts_with('-'))?;
        tool = tool_from_launcher_arg(&rest[i], names)?;
        rest = rest[i + 1..].to_vec();
    } else {
        return None;
    }
    if !names.iter().any(|n| n == &tool) {
        return None;
    }
    if tool == "codex"
        && rest
            .iter()
            .take(3)
            .any(|a| CODEX_NON_INTERACTIVE.contains(&a.as_str()))
    {
        return None;
    }
    Some(tool)
}

fn is_descendant(
    mut pid: u32,
    ancestor: u32,
    ppid: &std::collections::HashMap<u32, Option<u32>>,
) -> bool {
    for _ in 0..64 {
        let Some(Some(parent)) = ppid.get(&pid) else {
            return false;
        };
        if *parent == ancestor {
            return true;
        }
        if *parent == 0 || *parent == pid {
            return false;
        }
        pid = *parent;
    }
    false
}

/// `2026-12-12T14:29:07.721Z` → Unix 秒（只认 UTC 的 `Z` 结尾）。
fn parse_iso8601_utc(s: &str) -> Option<i64> {
    let (date, time) = s.strip_suffix('Z')?.split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.split(':');
    let (h, mi) = (
        t.next()?.parse::<i64>().ok()?,
        t.next()?.parse::<i64>().ok()?,
    );
    let sec = t.next()?.split('.').next()?.parse::<i64>().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    // days from civil（Howard Hinnant 的算法）
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146_097 + doe - 719_468) * 86_400 + h * 3600 + mi * 60 + sec)
}

/// 会话文件首行（`session_meta`）里要用的三个字段。
struct CodexMeta {
    id: String,
    cwd: String,
    /// 会话创建时间，Unix 秒
    ts: Option<i64>,
}

/// 首行最多读这么多字节：它带着很长的系统提示词，但我们只要前面几个字段。
const MAX_META_LINE: u64 = 1024 * 1024;

fn read_codex_meta(path: &Path) -> Option<CodexMeta> {
    use std::io::{BufRead, Read};
    let mut line = String::new();
    std::io::BufReader::new(std::fs::File::open(path).ok()?.take(MAX_META_LINE))
        .read_line(&mut line)
        .ok()?;
    let v: serde_json::Value = serde_json::from_str(&line).ok()?;
    if v.get("type")
        .and_then(|t| t.as_str())
        .is_some_and(|t| t != "session_meta")
    {
        return None;
    }
    let payload = v.get("payload").unwrap_or(&v);
    let ts = payload
        .get("timestamp")
        .or_else(|| v.get("timestamp"))
        .and_then(|t| t.as_str())
        .and_then(parse_iso8601_utc);
    Some(CodexMeta {
        id: payload.get("id")?.as_str()?.to_string(),
        cwd: payload.get("cwd")?.as_str()?.to_string(),
        ts,
    })
}

/// 在 `root`（`~/.codex/sessions`）里找这个进程对应的会话：工作目录相同，文件在进程启动之后还有写入；
/// 优先选创建时间紧挨着进程启动时间的（新开的会话），否则选最近写入的（接着旧会话聊）。
fn find_codex_session(root: &Path, cwd: &Path, started: i64) -> Option<String> {
    const MAX_VISITED: usize = 5000;
    const MAX_READ_FILES: usize = 100;
    let mut files: Vec<(i64, PathBuf)> = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut visited = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            visited += 1;
            if visited > MAX_VISITED {
                break;
            }
            let Ok(ft) = e.file_type() else { continue };
            let path = e.path();
            if ft.is_dir() && depth < 4 {
                stack.push((path, depth + 1));
            } else if ft.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("rollout-") && n.ends_with(".jsonl"))
            {
                let mtime = e
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs() as i64);
                if mtime >= started - START_SLACK_SECS {
                    files.push((mtime, path));
                }
            }
        }
    }
    files.sort_by_key(|(mtime, _)| std::cmp::Reverse(*mtime));
    let want = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut best_new: Option<(i64, String)> = None; // (与进程启动时间的差, id)
    let mut newest: Option<String> = None;
    for (_, path) in files.into_iter().take(MAX_READ_FILES) {
        let Some(m) = read_codex_meta(&path) else {
            continue;
        };
        if !valid_session_id(&m.id)
            || std::fs::canonicalize(&m.cwd).unwrap_or_else(|_| PathBuf::from(&m.cwd)) != want
        {
            continue;
        }
        newest.get_or_insert_with(|| m.id.clone()); // files 已按写入时间从新到旧排好
        if let Some(ts) = m.ts {
            let d = ts - started;
            if (-START_SLACK_SECS..=300).contains(&d)
                && best_new.as_ref().is_none_or(|(bd, _)| d.abs() < *bd)
            {
                best_new = Some((d.abs(), m.id.clone()));
            }
        }
    }
    best_new.map(|(_, id)| id).or(newest)
}

/// 一段可以用 `resume` 接回来的对话。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resumable {
    pub tool: String,
    pub session_id: String,
    pub cwd: String,
}

/// 现在读到的 `cur` 还是接管要结束并恢复的那个对象 `want`（工具、目录、会话都没变），并且没有比确认时风险更高
/// （未带 `force` 时必须仍是已确认的会话且空闲）。
/// 用户确认接管时看到的恢复对象。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expected {
    pub tool: String,
    pub cwd: String,
    pub session_id: String,
}

impl Expected {
    pub fn of(info: &ExternalInfo) -> Option<Self> {
        Some(Self {
            tool: info.tool.clone(),
            cwd: info.cwd.clone(),
            session_id: info.session_id.clone()?,
        })
    }
}

#[derive(Clone)]
pub struct External {
    sys: Arc<dyn System>,
    claude_sessions: Option<PathBuf>,
    codebuddy_sessions: Option<PathBuf>,
    /// `~/.codex/sessions`（里面按 年/月/日 分目录）
    codex_sessions: Option<PathBuf>,
    grace: Duration,
    /// 正在被接管的原进程 `(pid, 启动时间)`：同一个进程同一时刻只允许一个接管（见 [`External::take_over`]）。
    taking: Arc<std::sync::Mutex<std::collections::HashSet<(u32, i64)>>>,
}

/// 接管的独占记录：构造时登记，析构（任何退出路径）时释放。
struct TakeClaim {
    set: Arc<std::sync::Mutex<std::collections::HashSet<(u32, i64)>>>,
    key: (u32, i64),
}

impl Drop for TakeClaim {
    fn drop(&mut self) {
        self.set
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

impl External {
    /// 用本机的真实进程表与各工具的默认目录（`CLAUDE_CONFIG_DIR` / `CODEBUDDY_CONFIG_DIR` / `CODEX_HOME` 或 `~` 下的默认位置）。
    pub fn real() -> Self {
        let dir = |var: &str, default: &str| {
            std::env::var_os(var)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| crate::home_dir().map(|h| h.join(default)))
        };
        let base = dir("CLAUDE_CONFIG_DIR", ".claude");
        #[cfg(unix)]
        let sys: Arc<dyn System> = Arc::new(RealSystem);
        #[cfg(windows)]
        let sys: Arc<dyn System> = Arc::new(RealSystem);
        #[cfg(not(any(unix, windows)))]
        let sys: Arc<dyn System> = Arc::new(NoSystem);
        Self {
            sys,
            claude_sessions: base.map(|b| b.join("sessions")),
            codebuddy_sessions: dir("CODEBUDDY_CONFIG_DIR", ".codebuddy")
                .map(|b| b.join("sessions")),
            codex_sessions: dir("CODEX_HOME", ".codex").map(|b| b.join("sessions")),
            grace: DEFAULT_GRACE,
            taking: Arc::default(),
        }
    }

    pub fn new(sys: Arc<dyn System>, claude_sessions: Option<PathBuf>, grace: Duration) -> Self {
        Self {
            sys,
            claude_sessions,
            codebuddy_sessions: None,
            codex_sessions: None,
            grace,
            taking: Arc::default(),
        }
    }

    pub fn with_codebuddy(mut self, sessions: PathBuf) -> Self {
        self.codebuddy_sessions = Some(sessions);
        self
    }

    pub fn with_codex(mut self, sessions: PathBuf) -> Self {
        self.codex_sessions = Some(sessions);
        self
    }

    /// 宿主机自己的会话 `s` 里正在跑、结束后能用 `resume` 接回来的对话。要在结束会话**之前**调用。会读进程表，阻塞调用线程。
    pub fn resumable(&self, tools: &ToolRegistry, s: &Session) -> Vec<Resumable> {
        self.resumable_in(&tools.names(), s.tty.as_deref(), &s.job_pids())
    }

    /// 会话里的进程：Unix 按终端名认，Windows 按 Job 里的 PID 认。
    fn resumable_in(&self, names: &[String], tty: Option<&str>, pids: &[u32]) -> Vec<Resumable> {
        let mut out: Vec<Resumable> = Vec::new();
        for p in self.sys.processes() {
            if !(tty == Some(p.tty.as_str()) || pids.contains(&p.pid)) {
                continue;
            }
            let Some(info) = detect_tool(&p, names).and_then(|t| self.describe_tool(&p, &t)) else {
                continue;
            };
            let Some(id) = info.session_id.filter(|id| valid_session_id(id)) else {
                continue;
            };
            if resume_args(&info.tool, &id).is_some() && !out.iter().any(|r| r.session_id == id) {
                out.push(Resumable {
                    tool: info.tool,
                    session_id: id,
                    cwd: info.cwd,
                });
            }
        }
        out
    }

    /// 在宿主机的新会话里接回之前结束的对话。
    pub fn resume(
        &self,
        mgr: &SessionManager,
        tools: &ToolRegistry,
        r: &Resumable,
        rows: u16,
        cols: u16,
    ) -> Result<Arc<Session>, String> {
        // 记录来自磁盘文件：和接管一样按固定模板拼参数，ID 不合规就拒绝
        let args = resume_args(&r.tool, &r.session_id)
            .filter(|_| valid_session_id(&r.session_id))
            .ok_or_else(|| rd_core::msg!(TakeUnsupported).to_string())?;
        let cwd = PathBuf::from(&r.cwd);
        if !cwd.is_dir() {
            return Err(rd_core::msg!(TakeCwdMissing, r.cwd).to_string());
        }
        let reservation = reserve_session(mgr, tools, &r.tool)?;
        create_session_reserved(
            mgr,
            reservation,
            tools,
            &r.tool,
            &args,
            Some(cwd),
            rows,
            cols,
        )
    }

    /// 列出可接管的进程。只含工具注册表里登记过的工具；拿不到可靠会话信息的进程不会出现。
    pub async fn list(&self, tools: &ToolRegistry) -> Vec<ExternalInfo> {
        self.list_excluding(tools, &[]).await
    }

    /// 同 [`list`]，另外排除占用 `own_ttys` 这些终端的进程：宿主机自己会话里跑的工具不是“别的终端里的”，接管它们等于杀掉自己的会话。
    pub async fn list_excluding(
        &self,
        tools: &ToolRegistry,
        own_ttys: &[String],
    ) -> Vec<ExternalInfo> {
        self.list_excluding_all(tools, own_ttys, &[]).await
    }

    /// 同 [`list_excluding`]，再按 PID 排除宿主机自己会话里的进程（Windows 用 Job 的活动进程列表代替 tty）。
    pub async fn list_excluding_all(
        &self,
        tools: &ToolRegistry,
        own_ttys: &[String],
        own_pids: &[u32],
    ) -> Vec<ExternalInfo> {
        let (me, names, own, pids) = (
            self.clone(),
            tools.names(),
            own_ttys.to_vec(),
            own_pids.to_vec(),
        );
        tokio::task::spawn_blocking(move || me.discover(&names, &own, &pids))
            .await
            .unwrap_or_default()
    }

    fn discover(
        &self,
        tool_names: &[String],
        own_ttys: &[String],
        own_pids: &[u32],
    ) -> Vec<ExternalInfo> {
        let all = self.sys.processes();
        let ppid: std::collections::HashMap<u32, Option<u32>> =
            all.iter().map(|p| (p.pid, p.ppid)).collect();
        let detected: Vec<(ProcInfo, String)> = all
            .into_iter()
            .filter(|p| !own_ttys.contains(&p.tty) && !own_pids.contains(&p.pid))
            .filter_map(|p| detect_tool(&p, tool_names).map(|t| (p, t)))
            .collect();
        // Windows 的 .cmd / .bat 垫片会产生 cmd.exe → node.exe 两层都被识别成同一个工具：
        // 只保留真正的子进程，避免同一次会话出现两个可接管条目。
        let wrappers: std::collections::HashSet<u32> = detected
            .iter()
            .filter(|(p, t)| {
                is_shell_wrapper(p)
                    && detected.iter().any(|(q, qt)| {
                        qt == t && q.pid != p.pid && is_descendant(q.pid, p.pid, &ppid)
                    })
            })
            .map(|(p, _)| p.pid)
            .collect();
        let mut out: Vec<ExternalInfo> = detected
            .into_iter()
            .filter(|(p, _)| !wrappers.contains(&p.pid))
            .filter_map(|(p, tool)| self.describe_tool(&p, &tool))
            .collect();
        out.sort_by_key(|i| i.pid);
        out
    }

    fn describe_tool(&self, p: &ProcInfo, tool: &str) -> Option<ExternalInfo> {
        match tool {
            "claude" => self.describe_pid_file("claude", self.claude_sessions.as_ref()?, p),
            "codebuddy" => {
                self.describe_pid_file("codebuddy", self.codebuddy_sessions.as_ref()?, p)
            }
            "codex" => Some(self.describe_codex(p)),
            "agy" => Some(self.unmapped("agy", p)),
            _ => None,
        }
    }

    /// 读 `<dir>/<pid>.json`（claude 与 codebuddy 的格式相同）。
    fn describe_pid_file(&self, tool: &str, dir: &Path, p: &ProcInfo) -> Option<ExternalInfo> {
        let path = dir.join(format!("{}.json", p.pid));
        let meta = std::fs::metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > MAX_PID_FILE {
            return None;
        }
        let f: PidFile = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
        // 文件必须属于这个进程：pid 一致，且启动时间对得上（排除上一个同 pid 进程崩溃后留下的陈旧文件）
        if f.pid != p.pid || (f.started_at_ms / 1000 - p.started).abs() > START_SLACK_SECS {
            return None;
        }
        // 只接管交互式会话；后台任务、SDK 调用不是用户在终端里用的那种
        if f.kind.as_deref() != Some("interactive") || !valid_session_id(&f.session_id) {
            return None;
        }
        let status = match f.status.as_deref() {
            Some("idle") => ExternalStatus::Idle,
            Some("busy") => ExternalStatus::Busy,
            _ => ExternalStatus::Unknown, // codebuddy 的文件里没有状态
        };
        Some(ExternalInfo {
            pid: p.pid,
            started: p.started,
            tool: tool.into(),
            cwd: f.cwd,
            session_id: Some(f.session_id),
            confirmed: true, // 会话 ID 是工具自己写的，不是推测
            status,
            tty: p.tty.clone(),
        })
    }

    /// 没有可靠会话映射的进程：只列出来让用户看到，不能接管。
    fn unmapped(&self, tool: &str, p: &ProcInfo) -> ExternalInfo {
        ExternalInfo {
            pid: p.pid,
            started: p.started,
            tool: tool.into(),
            cwd: self
                .sys
                .cwd(p.pid)
                .map(|c| c.to_string_lossy().into_owned())
                .unwrap_or_default(),
            session_id: None,
            confirmed: false,
            status: ExternalStatus::Unknown,
            tty: p.tty.clone(),
        }
    }

    /// codex 没有 pid 文件：按进程的工作目录和启动时间推测会话，结果标为未确认。找不到会话时仍然列出（可能刚打开、还没说过话）。
    fn describe_codex(&self, p: &ProcInfo) -> ExternalInfo {
        let mut info = self.unmapped("codex", p);
        if let (Some(root), false) = (&self.codex_sessions, info.cwd.is_empty()) {
            info.session_id = find_codex_session(root, Path::new(&info.cwd), p.started);
        }
        info
    }

    /// 重新发现并取出 `pid` 对应的那一项；进程不在了或已不是当时那个（pid 被复用）时报错。
    async fn find(
        &self,
        tools: &ToolRegistry,
        own_ttys: &[String],
        own_pids: &[u32],
        pid: u32,
        started: i64,
    ) -> Result<ExternalInfo, String> {
        // 不经过 `list_excluding`：它会把“用户确认时的恢复目录身份”覆盖成此刻的目录
        let (me, names, own, pids) = (
            self.clone(),
            tools.names(),
            own_ttys.to_vec(),
            own_pids.to_vec(),
        );
        let list = tokio::task::spawn_blocking(move || me.discover(&names, &own, &pids))
            .await
            .unwrap_or_default();
        list.into_iter()
            .find(|i| i.pid == pid && i.started == started)
            .ok_or_else(|| format!("not found: {}", rd_core::msg!(TakeGone)).to_string())
    }

    /// 接管：校验 → 预检能否建会话 → 结束原进程并确认已退出 → 在 host 的 PTY 里 resume。
    /// 不核对用户确认的对象（旧客户端的 `Takeover` 走这里）；新客户端用 [`External::take_over_checked`]。
    #[allow(clippy::too_many_arguments)]
    pub async fn take_over(
        &self,
        mgr: &SessionManager,
        tools: &ToolRegistry,
        pid: u32,
        started: i64,
        force: bool,
        rows: u16,
        cols: u16,
    ) -> Result<Arc<Session>, String> {
        self.take_over_checked(mgr, tools, pid, started, None, force, rows, cols)
            .await
    }

    /// 同 [`External::take_over`]，另带用户**确认时看到的**恢复对象：宿主机重新发现之后，工具、工作目录、会话 ID
    /// 任何一项和确认时不一样（同目录另一个会话刚写过、被推测成了别的会话），就在发信号之前拒绝（错误以 `changed:` 开头），
    /// 让用户重新确认——`force` 只授权已经看到的风险，不授权换一个恢复对象。
    #[allow(clippy::too_many_arguments)]
    pub async fn take_over_checked(
        &self,
        mgr: &SessionManager,
        tools: &ToolRegistry,
        pid: u32,
        started: i64,
        expect: Option<&Expected>,
        force: bool,
        rows: u16,
        cols: u16,
    ) -> Result<Arc<Session>, String> {
        // 同一个原进程同一时刻只允许一个接管：两个客户端同时接管，两边都能通过检查、都发 SIGTERM，
        // 原进程一退出就各自起一个恢复会话——同一段对话、同一个工作目录上有了两个进程。
        // 在重新核对和结束之前登记，所有退出路径（成功、失败、放弃）都由 `TakeClaim` 释放。
        let _claim = {
            let mut set = self.taking.lock().unwrap_or_else(|e| e.into_inner());
            if !set.insert((pid, started)) {
                return Err(format!("busy: {}", rd_core::msg!(TakeInProgress)));
            }
            TakeClaim {
                set: self.taking.clone(),
                key: (pid, started),
            }
        };
        let info = self
            .find(tools, &mgr.ttys(), &mgr.own_pids(), pid, started)
            .await?;
        if let Some(e) = expect {
            if e.tool != info.tool
                || e.cwd != info.cwd
                || info.session_id.as_deref() != Some(e.session_id.as_str())
            {
                let session = match info.session_id.as_deref() {
                    Some(id) => id.to_string(),
                    None => rd_core::msg!(TakeNone),
                };
                return Err(format!(
                    "changed: {}",
                    rd_core::msg!(TakeChanged, info.tool, info.cwd, session)
                ));
            }
        }
        let id = info
            .session_id
            .clone()
            .ok_or(format!("no session id: {}", rd_core::msg!(TakeNoSession)))?;
        let args = resume_args(&info.tool, &id)
            .filter(|_| valid_session_id(&id))
            .ok_or(format!("unsupported: {}", rd_core::msg!(TakeUnsupported)))?;
        if !info.confirmed && !force {
            return Err(format!("unconfirmed: {}", rd_core::msg!(TakeUnconfirmed)));
        }
        if !force && info.status != ExternalStatus::Idle {
            let what = if info.status == ExternalStatus::Busy {
                rd_core::msg!(TakeWorking)
            } else {
                rd_core::msg!(TakeStateUnknown)
            };
            return Err(format!("busy: {}", rd_core::msg!(TakeBusy, what)));
        }
        let cwd = PathBuf::from(&info.cwd);
        if !cwd.is_dir() {
            return Err(format!(
                "cwd missing: {}",
                rd_core::msg!(TakeCwdMissing, info.cwd)
            ));
        }
        // 先拿到创建许可（工具已登记、宿主机没在关闭、没到上限），再去结束原进程；
        // 拿不到就不动原进程，否则建不出会话，用户就白丢了一个进程
        let reservation = reserve_session(mgr, tools, &info.tool)?;
        // 结束原进程是不可恢复的：拿到许可之后宿主机才开始关闭的话，在这里再看一眼，赶得上就放弃
        if mgr.is_closed() {
            return Err(format!(
                "host is shutting down: {}",
                rd_core::msg!(TakeShutdownUntouched)
            ));
        }

        self.stop(info.pid, info.started).await?;
        // 等原进程退出期间宿主机开始关闭：不再启动新会话
        if mgr.is_closed() {
            return Err(format!(
                "host is shutting down: {}",
                rd_core::msg!(TakeShutdownKilled, info.tool, args.join(" "))
            ));
        }

        create_session_reserved(
            mgr,
            reservation,
            tools,
            &info.tool,
            &args,
            Some(cwd),
            rows,
            cols,
        )
        .map_err(|e| rd_core::msg!(TakeRestartFailed, e, info.tool, args.join(" ")))
    }

    /// 结束进程并等它真的退出。超时返回错误，不会强杀。
    async fn stop(&self, pid: u32, started: i64) -> Result<(), String> {
        let sys = self.sys.clone();
        let sent = tokio::task::spawn_blocking(move || sys.terminate(pid, started))
            .await
            .map_err(|e| e.to_string())?;
        if let Err(e) = sent {
            return Err(rd_core::msg!(TakeKillFailed, e));
        }
        let deadline = tokio::time::Instant::now() + self.grace;
        loop {
            let sys = self.sys.clone();
            let state = tokio::task::spawn_blocking(move || sys.liveness(pid, started))
                .await
                .map_err(|e| e.to_string())?;
            // 只有确认退出才算退出；查不到（Unknown）和还活着一样继续等，到期限仍确认不了就放弃，不启动替代进程
            if state == Liveness::Gone {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                let why = if state == Liveness::Unknown {
                    rd_core::msg!(TakeExitUnconfirmed)
                } else {
                    rd_core::msg!(TakeStillRunning)
                };
                return Err(format!(
                    "timeout: {}",
                    rd_core::msg!(TakeTimeout, why, self.grace.as_secs())
                ));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

#[cfg(windows)]
pub use win::RealSystem;

/// Windows 进程表：Toolhelp 枚举 + 令牌用户过滤 + 读 PEB 命令行/工作目录 + 创建时间身份。
#[cfg(windows)]
mod win {
    use super::*;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::{
                Debug::ReadProcessMemory,
                ToolHelp::{
                    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                    TH32CS_SNAPPROCESS,
                },
            },
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            RemoteDesktop::ProcessIdToSessionId,
            Threading::{PROCESS_QUERY_INFORMATION, PROCESS_VM_READ},
        },
    };

    pub struct RealSystem;

    type NtQueryInformationProcess =
        unsafe extern "system" fn(HANDLE, u32, *mut core::ffi::c_void, u32, *mut u32) -> i32;

    static NT_QUERY: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();

    fn nt_query() -> Option<NtQueryInformationProcess> {
        let raw = *NT_QUERY.get_or_init(|| {
            let module: Vec<u16> = "ntdll.dll"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            // SAFETY: GetModuleHandleW 只查已加载模块；名字以 NUL 结尾。
            let h = unsafe { GetModuleHandleW(module.as_ptr()) };
            if h.is_null() {
                return None;
            }
            let name = b"NtQueryInformationProcess\0";
            // SAFETY: h 有效，name 以 NUL 结尾。
            let p = unsafe { GetProcAddress(h, name.as_ptr()) };
            p.map(|f| f as usize)
        });
        raw.map(|addr| {
            // SAFETY: 地址来自 ntdll 导出的 NtQueryInformationProcess，签名与 Win32 一致。
            unsafe { std::mem::transmute::<usize, NtQueryInformationProcess>(addr) }
        })
    }

    #[repr(C)]
    struct Pbi {
        exit_status: i32,
        peb: *mut u8,
        affinity: usize,
        base_priority: i32,
        unique_pid: usize,
        inherited_pid: usize,
    }

    unsafe fn read_mem(h: HANDLE, addr: usize, buf: &mut [u8]) -> bool {
        let mut got = 0usize;
        // SAFETY: 目标地址由调用方从系统结构读出；buf 合法；失败时 got 不保证完整。
        ReadProcessMemory(
            h,
            addr as *const core::ffi::c_void,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            buf.len(),
            &mut got,
        ) != 0
            && got == buf.len()
    }

    unsafe fn read_ptr(h: HANDLE, addr: usize, wide: bool) -> Option<usize> {
        let mut b = [0u8; 8];
        let n = if wide { 8 } else { 4 };
        if !read_mem(h, addr, &mut b[..n]) {
            return None;
        }
        Some(if wide {
            usize::from_ne_bytes(b)
        } else {
            u32::from_ne_bytes([b[0], b[1], b[2], b[3]]) as usize
        })
    }

    unsafe fn read_unicode(h: HANDLE, addr: usize, wide: bool, max_units: usize) -> Option<String> {
        let hdr_len = if wide { 16 } else { 8 };
        let mut hdr = [0u8; 16];
        if !read_mem(h, addr, &mut hdr[..hdr_len]) {
            return None;
        }
        let len = u16::from_ne_bytes([hdr[0], hdr[1]]) as usize;
        if len == 0 || len % 2 != 0 || len > max_units * 2 {
            return None;
        }
        let ptr = if wide {
            usize::from_ne_bytes(hdr[8..16].try_into().ok()?)
        } else {
            u32::from_ne_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize
        };
        if ptr == 0 {
            return None;
        }
        let mut buf = vec![0u8; len];
        if !read_mem(h, ptr, &mut buf) {
            return None;
        }
        let units: Vec<u16> = buf
            .chunks_exact(2)
            .map(|c| u16::from_ne_bytes([c[0], c[1]]))
            .collect();
        Some(String::from_utf16_lossy(&units))
    }

    fn params_of(pid: u32) -> Option<(String, Option<String>)> {
        let h = crate::win_proc::open_process(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ)?;
        let result = (|| {
            let query = nt_query()?;
            let mut pbi = Pbi {
                exit_status: 0,
                peb: std::ptr::null_mut(),
                affinity: 0,
                base_priority: 0,
                unique_pid: 0,
                inherited_pid: 0,
            };
            let mut ret = 0u32;
            // SAFETY: query 是 ntdll 导出函数；pbi 是本函数栈结构，大小匹配。
            let status = unsafe {
                query(
                    h,
                    0,
                    &mut pbi as *mut _ as *mut core::ffi::c_void,
                    std::mem::size_of::<Pbi>() as u32,
                    &mut ret,
                )
            };
            if status < 0 || pbi.peb.is_null() {
                return None;
            }
            // 32 位目标进程在 64 位宿主机上：ProcessWow64Information(26) 返回 32 位 PEB 地址
            let mut wow: usize = 0;
            let mut ret2 = 0u32;
            // SAFETY: 同上；wow 在栈上。
            let s32 = unsafe {
                query(
                    h,
                    26,
                    &mut wow as *mut _ as *mut core::ffi::c_void,
                    std::mem::size_of::<usize>() as u32,
                    &mut ret2,
                )
            };
            let (peb, wide) = if s32 >= 0 && wow != 0 {
                (wow, false)
            } else {
                (pbi.peb as usize, true)
            };
            // SAFETY: peb 指向目标进程 PEB；所有地址都来自目标进程结构。
            unsafe {
                let params_off = if wide { 0x20 } else { 0x10 };
                let params = read_ptr(h, peb + params_off, wide)?;
                if params == 0 {
                    return None;
                }
                // x64 RTL_USER_PROCESS_PARAMETERS：CurrentDirectory 0x38、CommandLine 0x70；x86：0x24 / 0x40
                let (cmd_off, cwd_off) = if wide { (0x70, 0x38) } else { (0x40, 0x24) };
                let cmd = read_unicode(h, params + cmd_off, wide, 32_768);
                let cwd = read_unicode(h, params + cwd_off, wide, 4096);
                if cmd.is_none() && cwd.is_none() {
                    None
                } else {
                    Some((cmd.unwrap_or_default(), cwd))
                }
            }
        })();
        crate::win_proc::close_handle(h);
        result
    }

    fn read_command_line(pid: u32) -> Option<String> {
        params_of(pid).map(|(cmd, _)| cmd)
    }

    fn session_of(pid: u32) -> Option<u32> {
        let mut sid = 0u32;
        // SAFETY: 只写栈变量；失败返回 0。
        let ok = unsafe { ProcessIdToSessionId(pid, &mut sid) };
        (ok != 0).then_some(sid)
    }

    fn wide_to_string(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        std::ffi::OsString::from_wide(&buf[..end])
            .to_string_lossy()
            .into_owned()
    }

    fn snapshot() -> Vec<(u32, Option<u32>, String)> {
        // SAFETY: 创建进程快照句柄，用完关闭。
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        // SAFETY: snap 有效，entry 大小已设置。
        let mut ok = unsafe { Process32FirstW(snap, &mut entry) } != 0;
        while ok {
            let pid = entry.th32ProcessID;
            let exe = wide_to_string(&entry.szExeFile);
            if pid != 0 {
                out.push((pid, Some(entry.th32ParentProcessID), exe));
            }
            // SAFETY: 同 Process32FirstW。
            ok = unsafe { Process32NextW(snap, &mut entry) } != 0;
        }
        // SAFETY: snap 由 CreateToolhelp32Snapshot 获得。
        unsafe { CloseHandle(snap) };
        out
    }

    fn proc_info(pid: u32, ppid: Option<u32>, exe: String, sid: u32) -> Option<ProcInfo> {
        let started = crate::win_proc::process_started(pid)?;
        let (argv0, args) = match read_command_line(pid) {
            Some(cmd) if !cmd.trim().is_empty() => {
                let mut parts = split_windows_command_line(&cmd);
                if parts.is_empty() {
                    (exe, Vec::new())
                } else {
                    let a0 = parts.remove(0);
                    (a0, parts)
                }
            }
            _ => (exe, Vec::new()),
        };
        Some(ProcInfo {
            pid,
            ppid,
            started,
            tty: format!("win-session-{sid}"),
            argv0,
            args,
        })
    }

    impl System for RealSystem {
        fn processes(&self) -> Vec<ProcInfo> {
            let mut out = Vec::new();
            for (pid, ppid, exe) in snapshot() {
                let Some(sid) = session_of(pid) else { continue };
                if sid == 0 {
                    continue; // 服务会话没有可交互终端
                }
                if !crate::win_proc::same_user(pid) {
                    continue;
                }
                if let Some(p) = proc_info(pid, ppid, exe, sid) {
                    out.push(p);
                }
            }
            out
        }

        fn process(&self, pid: u32) -> Option<ProcInfo> {
            self.processes().into_iter().find(|p| p.pid == pid)
        }

        fn terminate(&self, pid: u32, started: i64) -> std::io::Result<()> {
            crate::win_proc::terminate_checked(pid, started)
        }

        fn liveness(&self, pid: u32, started: i64) -> Liveness {
            if pid <= 4 {
                return Liveness::Gone;
            }
            match crate::win_proc::process_started_io(pid) {
                Ok(Some(actual)) if actual != started => Liveness::Gone, // PID 已被复用
                Ok(Some(_)) => match crate::win_proc::process_running(pid) {
                    Some(true) => Liveness::Alive,
                    Some(false) => Liveness::Gone,
                    None => Liveness::Unknown,
                },
                Ok(None) => Liveness::Gone,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Liveness::Gone,
                Err(_) => Liveness::Unknown, // 无权查询不能当退出
            }
        }

        fn cwd(&self, pid: u32) -> Option<PathBuf> {
            params_of(pid).and_then(|(_, cwd)| cwd).map(PathBuf::from)
        }
    }
}

#[cfg(unix)]
pub use unix::RealSystem;

#[cfg(unix)]
mod unix {
    use super::*;
    use std::process::Command;

    /// 用 `ps` 读进程表，用 `kill` 发信号。
    pub struct RealSystem;

    fn euid() -> u32 {
        // SAFETY: geteuid 没有前置条件，不会失败。
        unsafe { libc::geteuid() }
    }

    impl System for RealSystem {
        fn processes(&self) -> Vec<ProcInfo> {
            run_ps(&["-axo", COLUMNS])
        }

        fn process(&self, pid: u32) -> Option<ProcInfo> {
            run_ps(&["-p", &pid.to_string(), "-o", COLUMNS])
                .into_iter()
                .find(|p| p.pid == pid)
        }

        fn liveness(&self, pid: u32, started: i64) -> Liveness {
            if pid <= 1 || pid > i32::MAX as u32 {
                return Liveness::Gone;
            }
            // SAFETY: 信号 0 只探测进程是否存在；pid 已限定在 2..=i32::MAX。
            let probe = unsafe { libc::kill(pid as i32, 0) };
            if probe != 0 && Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                return Liveness::Gone;
            }
            // 还有这个号码的进程（含僵尸、含不属于我们的）：读它的启动时间与状态，不按“有控制终端”过滤——
            // 原进程可能已经失去了控制终端，进程表的过滤视图里查不到它，但它仍在运行
            match query_start_and_state(pid) {
                Some(Some((s, zombie))) => {
                    if s != started || zombie {
                        Liveness::Gone // 号码被别的进程占用，或已经是没回收的僵尸（对话已经不在写了）
                    } else {
                        Liveness::Alive
                    }
                }
                Some(None) => Liveness::Unknown, // kill 说还在，ps 却没有这一行
                None => Liveness::Unknown,
            }
        }

        fn cwd(&self, pid: u32) -> Option<PathBuf> {
            if let Ok(p) = std::fs::read_link(format!("/proc/{pid}/cwd")) {
                return Some(p); // Linux
            }
            // macOS：lsof 的 -Fn 输出里以 n 开头的行是路径
            let o = Command::new("lsof")
                .args(["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])
                .output()
                .ok()?;
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .find_map(|l| l.strip_prefix('n'))
                .map(PathBuf::from)
        }

        fn terminate(&self, pid: u32, started: i64) -> std::io::Result<()> {
            // pid 0 与负数在 kill 里表示进程组，1 是 init：一律拒绝
            if pid <= 1 || pid > i32::MAX as u32 {
                return Err(Error::new(ErrorKind::InvalidInput, "invalid pid"));
            }
            if self.process(pid).is_none_or(|p| p.started != started) {
                return Err(Error::new(
                    ErrorKind::NotFound,
                    rd_core::msg!(ProcessReplaced),
                ));
            }
            // SAFETY: pid 已限定在 2..=i32::MAX，不会触及进程组；发送 SIGTERM 无内存安全问题。
            if unsafe { libc::kill(pid as i32, libc::SIGTERM) } == 0 {
                Ok(())
            } else {
                Err(Error::last_os_error())
            }
        }
    }

    const COLUMNS: &str = "pid=,uid=,tty=,lstart=,command=";

    /// `ps` 读一个进程的启动时间与是否僵尸：`None` = `ps` 起不来或输出看不懂；`Some(None)` = 没有这一行；
    /// `Some(Some((启动时间, 是否僵尸)))`。
    fn query_start_and_state(pid: u32) -> Option<Option<(i64, bool)>> {
        let o = Command::new("ps")
            .env("LC_ALL", "C")
            .args(["-p", &pid.to_string(), "-o", "lstart=,stat="])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&o.stdout);
        let line = text.lines().find(|l| !l.trim().is_empty());
        let Some(line) = line else {
            // 没有输出：进程不存在时 ps 退出码是 1；其他情况（起不来、被拒绝）看不出来
            return if o.status.code() == Some(1) {
                Some(None)
            } else {
                None
            };
        };
        parse_lstart_and_stat(line).map(Some)
    }

    /// `Fri Dec 11 22:29:21 2026 Ss+` → (启动时间, 是否僵尸)。
    pub fn parse_lstart_and_stat(line: &str) -> Option<(i64, bool)> {
        let t: Vec<&str> = line.split_whitespace().collect();
        if t.len() < 6 {
            return None;
        }
        Some((parse_lstart(&t[0..5].join(" "))?, t[5].starts_with('Z')))
    }

    fn run_ps(args: &[&str]) -> Vec<ProcInfo> {
        // LC_ALL=C 让 lstart 的星期与月份固定为英文，才能稳定解析
        match Command::new("ps").env("LC_ALL", "C").args(args).output() {
            Ok(o) => parse_ps_output(&String::from_utf8_lossy(&o.stdout), euid()),
            Err(_) => vec![],
        }
    }

    /// 解析 `ps -o pid=,uid=,tty=,lstart=,command=` 的输出，只保留 `uid` 名下、有控制终端的进程。
    pub fn parse_ps_output(text: &str, uid: u32) -> Vec<ProcInfo> {
        text.lines().filter_map(|l| parse_ps_line(l, uid)).collect()
    }

    fn parse_ps_line(line: &str, uid: u32) -> Option<ProcInfo> {
        let t: Vec<&str> = line.split_whitespace().collect();
        // pid uid tty + lstart(星期 月 日 时间 年，共 5 词) + 至少一个词的命令
        if t.len() < 9 || t[1].parse::<u32>().ok()? != uid || matches!(t[2], "??" | "?" | "-") {
            return None;
        }
        Some(ProcInfo {
            pid: t[0].parse().ok()?,
            ppid: None,
            started: parse_lstart(&t[3..8].join(" "))?,
            tty: t[2].to_string(),
            argv0: t[8].to_string(),
            args: t[9..].iter().map(|s| s.to_string()).collect(),
        })
    }

    /// `Fri Dec 11 22:29:21 2026`（本地时区）→ Unix 秒。
    pub fn parse_lstart(s: &str) -> Option<i64> {
        let input = std::ffi::CString::new(s).ok()?;
        let fmt = std::ffi::CString::new("%a %b %d %H:%M:%S %Y").ok()?;
        // SAFETY: tm 是纯数据结构；input 与 fmt 都是以 NUL 结尾的有效 C 字符串；strptime 失败返回空指针时不使用 tm。
        unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            if libc::strptime(input.as_ptr(), fmt.as_ptr(), &mut tm).is_null() {
                return None;
            }
            tm.tm_isdst = -1; // 让 mktime 按本地时区自己判断夏令时
            let t = libc::mktime(&mut tm);
            (t != -1).then_some(t as i64)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// 真实系统的存活判断是三态，且不依赖“有控制终端”的过滤视图：活着是 Alive，没回收的僵尸与已退出的是 Gone，
        /// 号码被别的进程占用（启动时间对不上）也是 Gone。
        #[test]
        fn real_liveness_distinguishes_alive_zombie_gone_and_reused() {
            let mut child = Command::new("sleep").arg("30").spawn().unwrap();
            let pid = child.id();
            let (started, zombie) = query_start_and_state(pid)
                .expect("ps 要能用")
                .expect("子进程在表里");
            assert!(!zombie);
            let sys = RealSystem;
            assert_eq!(
                sys.liveness(pid, started),
                Liveness::Alive,
                "没有控制终端的进程也要认出它还活着"
            );
            assert_eq!(
                sys.liveness(pid, started + 100),
                Liveness::Gone,
                "启动时间对不上：号码已被别的进程占用"
            );
            child.kill().unwrap();
            // 刚被杀、还没回收：僵尸，对话已经不在写了
            let mut state = Liveness::Alive;
            for _ in 0..100 {
                state = sys.liveness(pid, started);
                if state == Liveness::Gone {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(state, Liveness::Gone, "僵尸不算活着");
            child.wait().unwrap();
            assert_eq!(sys.liveness(pid, started), Liveness::Gone);
            assert_eq!(sys.liveness(0, 0), Liveness::Gone);
            assert_eq!(
                sys.liveness(1, 0),
                Liveness::Gone,
                "1 号进程永远不是接管对象"
            );
        }

        #[test]
        fn parses_a_ps_line_and_keeps_only_own_processes_with_a_tty() {
            let out = "\
27414   501 ttys002  Fri Dec 11 22:29:21 2026     claude
  908   501 ??       Fri Dec 11 08:00:00 2026     /usr/bin/node /opt/x/lark-channel-bridge run
    1     0 ??       Fri Dec 11 08:00:00 2026     /sbin/launchd
 3001   502 ttys005  Fri Dec 11 09:10:11 2026     claude
 4002   501 ttys009  Fri Dec  4 09:10:11 2026     /Users/me/.local/bin/claude --resume abc
 not a ps line
";
            let v = parse_ps_output(out, 501);
            let pids: Vec<u32> = v.iter().map(|p| p.pid).collect();
            assert_eq!(
                pids,
                vec![27414, 4002],
                "无终端的、别的用户的、乱行都要排除：{v:?}"
            );
            assert_eq!(v[0].tty, "ttys002");
            assert_eq!(v[0].argv0, "claude");
            assert_eq!(v[1].argv0, "/Users/me/.local/bin/claude");
            assert_eq!(
                v[1].args,
                vec!["--resume", "abc"],
                "其余的词保留下来，用来认由解释器启动的工具"
            );
            assert!(v[0].args.is_empty());
        }

        #[test]
        fn lstart_roundtrips_through_local_time() {
            // 用 localtime_r + strftime 把一个已知时间格式化成 ps 的样子，再解析回来，必须相等
            for epoch in [1_796_999_361_i64, 1_700_000_000, 1_720_000_000] {
                let mut buf = [0u8; 64];
                let s = unsafe {
                    let t = epoch as libc::time_t;
                    let mut tm: libc::tm = std::mem::zeroed();
                    libc::localtime_r(&t, &mut tm);
                    let fmt = std::ffi::CString::new("%a %b %e %H:%M:%S %Y").unwrap();
                    let n = libc::strftime(
                        buf.as_mut_ptr() as *mut libc::c_char,
                        buf.len(),
                        fmt.as_ptr(),
                        &tm,
                    );
                    String::from_utf8_lossy(&buf[..n])
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                assert_eq!(parse_lstart(&s), Some(epoch), "{s}");
            }
            assert_eq!(parse_lstart("garbage"), None);
        }

        #[test]
        fn terminate_refuses_dangerous_pids() {
            for pid in [0u32, 1, i32::MAX as u32 + 1, u32::MAX] {
                let e = RealSystem.terminate(pid, 0).unwrap_err();
                assert_eq!(e.kind(), ErrorKind::InvalidInput, "pid {pid}");
            }
        }
    }
}

// 与平台无关的外部识别规则：在 macOS / Linux / Windows 都能跑
#[cfg(test)]
mod pure_tests {
    use super::*;
    use crate::config::Tool;
    use std::collections::BTreeMap;

    fn reg(names: &[&str]) -> ToolRegistry {
        let mut tools = BTreeMap::new();
        for n in names {
            tools.insert(
                n.to_string(),
                Tool {
                    program: n.to_string(),
                    args: vec![],
                    env: Default::default(),
                },
            );
        }
        ToolRegistry::from_tools(tools)
    }

    fn p(argv0: &str, args: &[&str]) -> ProcInfo {
        ProcInfo {
            pid: 10,
            ppid: Some(1),
            started: 1_700_000_000,
            tty: "win-session-1".into(),
            argv0: argv0.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn windows_command_line_quoting_rules() {
        assert_eq!(
            split_windows_command_line(
                r#""C:\Program Files\Claude\claude.exe" --resume "abc def""#
            ),
            vec![r"C:\Program Files\Claude\claude.exe", "--resume", "abc def"]
        );
        assert_eq!(
            split_windows_command_line(r#""a\"b" c"#),
            vec![r#"a"b"#, "c"]
        );
        assert_eq!(split_windows_command_line(r#""a\\" b"#), vec![r"a\", "b"]);
        assert_eq!(split_windows_command_line("\"\" empty"), vec!["", "empty"]);
        assert_eq!(split_windows_command_line("   "), Vec::<String>::new());
    }

    #[test]
    fn windows_tool_names_recognize_exe_cmd_shims_and_launchers() {
        let names = vec![
            "claude".to_string(),
            "codex".to_string(),
            "codebuddy".to_string(),
            "agy".to_string(),
        ];
        assert_eq!(
            detect_tool(
                &p(
                    r"C:\Users\me\AppData\Roaming\npm\claude.CMD",
                    &["--resume", "x"]
                ),
                &names
            )
            .as_deref(),
            Some("claude")
        );
        assert_eq!(
            detect_tool(
                &p(
                    "node.exe",
                    &[
                        r"C:\npm\node_modules\@anthropic-ai\claude-code\cli.js",
                        "--x"
                    ]
                ),
                &names
            )
            .as_deref(),
            Some("claude")
        );
        assert_eq!(
            detect_tool(
                &p(
                    r"C:\Windows\System32\cmd.exe",
                    &["/d", "/c", r"C:\Users\me\bin\codebuddy.cmd", "--y"]
                ),
                &names
            )
            .as_deref(),
            Some("codebuddy")
        );
        assert_eq!(
            detect_tool(
                &p(
                    "cmd.exe",
                    &["/d", "/c", r"C:\tools\codex.exe", "exec", "hello"]
                ),
                &names
            ),
            None,
            "非交互 codex 子命令"
        );
        assert_eq!(
            detect_tool(&p("powershell.exe", &["-NoLogo"]), &names),
            None,
            "PowerShell 外壳不重复列出"
        );
        assert_eq!(
            detect_tool(&p(r"C:\tools\agy.exe", &[]), &names).as_deref(),
            Some("agy")
        );
    }

    struct Fake(Vec<ProcInfo>);
    impl System for Fake {
        fn processes(&self) -> Vec<ProcInfo> {
            self.0.clone()
        }
        fn process(&self, pid: u32) -> Option<ProcInfo> {
            self.0.iter().find(|p| p.pid == pid).cloned()
        }
        fn terminate(&self, _pid: u32, _started: i64) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn windows_cmd_shim_and_child_are_deduplicated_to_the_real_process() {
        let mut wrapper = p("cmd.exe", &["/d", "/c", r"C:\tools\agy.cmd"]);
        (wrapper.pid, wrapper.ppid) = (10, Some(1));
        let mut child = p(r"C:\tools\agy.exe", &[]);
        (child.pid, child.ppid) = (11, Some(10));
        let ext = External::new(
            Arc::new(Fake(vec![wrapper, child])),
            None,
            Duration::from_secs(1),
        );
        let v = ext.list(&reg(&["agy"])).await;
        assert_eq!(v.len(), 1, "只保留真正的 agy 进程: {v:?}");
        assert_eq!(v[0].pid, 11);
    }
}

// 外部会话发现只支持 Unix（其他平台是 NoSystem），这些测试靠 `sh` 与 PTY，也只在 Unix 上运行
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::config::Tool;
    use std::{
        collections::HashMap,
        sync::Mutex,
        time::{SystemTime, UNIX_EPOCH},
    };

    const SID: &str = "11111111-2222-3333-4444-555555555555";

    struct Fake {
        procs: Mutex<Vec<ProcInfo>>,
        terminated: Mutex<Vec<u32>>,
        /// 收到 SIGTERM 后进程是否真的退出。
        exits: bool,
        cwds: Mutex<HashMap<u32, PathBuf>>,
        /// 结束进程时顺带执行（模拟“等原进程退出的这段时间里发生了别的事”）。
        on_terminate: Mutex<Option<Box<dyn Fn() + Send>>>,
    }

    impl Fake {
        fn new(procs: Vec<ProcInfo>, exits: bool) -> Arc<Self> {
            Arc::new(Self {
                procs: Mutex::new(procs),
                terminated: Mutex::new(vec![]),
                exits,
                cwds: Mutex::new(HashMap::new()),
                on_terminate: Mutex::new(None),
            })
        }
        fn terminated(&self) -> Vec<u32> {
            self.terminated.lock().unwrap().clone()
        }
        fn set_cwd(&self, pid: u32, cwd: &Path) {
            self.cwds.lock().unwrap().insert(pid, cwd.to_path_buf());
        }
    }

    impl System for Fake {
        fn processes(&self) -> Vec<ProcInfo> {
            self.procs.lock().unwrap().clone()
        }
        fn process(&self, pid: u32) -> Option<ProcInfo> {
            self.procs
                .lock()
                .unwrap()
                .iter()
                .find(|p| p.pid == pid)
                .cloned()
        }
        fn cwd(&self, pid: u32) -> Option<PathBuf> {
            self.cwds.lock().unwrap().get(&pid).cloned()
        }
        fn terminate(&self, pid: u32, started: i64) -> std::io::Result<()> {
            if !self
                .procs
                .lock()
                .unwrap()
                .iter()
                .any(|p| p.pid == pid && p.started == started)
            {
                return Err(Error::new(ErrorKind::NotFound, "gone"));
            }
            self.terminated.lock().unwrap().push(pid);
            if self.exits {
                self.procs.lock().unwrap().retain(|p| p.pid != pid);
            }
            if let Some(f) = &*self.on_terminate.lock().unwrap() {
                f();
            }
            Ok(())
        }
    }

    fn proc(pid: u32, started: i64, argv0: &str) -> ProcInfo {
        ProcInfo {
            pid,
            ppid: None,
            started,
            tty: "ttys001".into(),
            argv0: argv0.into(),
            args: vec![],
        }
    }

    fn scratch(tag: &str) -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!("rdx-{}-{tag}-{n}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// claude 的“resume”由 `sh` 假装：把收到的参数和工作目录打出来，然后像交互程序一样等着。
    fn registry() -> ToolRegistry {
        let t = |program: &str, args: &[&str]| Tool {
            program: program.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            env: HashMap::new(),
        };
        ToolRegistry::from_tools([
            (
                "claude".to_string(),
                t(
                    "sh",
                    &["-c", "echo RESUMED \"$@\" PWD=$PWD; exec cat", "sh"],
                ),
            ),
            ("sleeper".to_string(), t("sh", &["-c", "sleep 30"])),
        ])
    }

    fn pid_file(dir: &Path, pid: u32, f: impl FnOnce(&mut serde_json::Value)) {
        let mut v = serde_json::json!({
            "pid": pid, "sessionId": SID, "cwd": dir.to_string_lossy(), "startedAt": 1_000_000_000_000_i64,
            "kind": "interactive", "status": "idle"
        });
        f(&mut v);
        std::fs::write(dir.join(format!("{pid}.json")), v.to_string()).unwrap();
    }

    /// 一个能被发现的 claude：进程启动于 1_000_000_000 秒，pid 文件齐全。
    fn setup(tag: &str, exits: bool, grace_ms: u64) -> (External, Arc<Fake>, PathBuf) {
        let dir = scratch(tag);
        pid_file(&dir, 100, |_| {});
        let fake = Fake::new(vec![proc(100, 1_000_000_000, "claude")], exits);
        (
            External::new(
                fake.clone(),
                Some(dir.clone()),
                Duration::from_millis(grace_ms),
            ),
            fake,
            dir,
        )
    }

    #[tokio::test]
    async fn only_conversations_inside_the_given_session_can_be_resumed_later() {
        // setup 预置了一个 PID 100、终端 ttys001 的 claude
        let (ext, _, dir) = setup("resumable", true, 100);
        let names = registry().names();
        let got = ext.resumable_in(&names, Some("ttys001"), &[]);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(
            (got[0].tool.as_str(), got[0].session_id.as_str()),
            ("claude", SID)
        );
        assert!(ext.resumable_in(&names, Some("ttys999"), &[]).is_empty());
        assert!(ext.resumable_in(&names, None, &[]).is_empty());
        assert_eq!(ext.resumable_in(&names, None, &[100]), got);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_recorded_conversation_is_resumed_with_fixed_arguments_in_its_folder() {
        let (ext, _, dir) = setup("resume-later", true, 100);
        let mgr = SessionManager::new();
        let tools = registry();
        let mut r = Resumable {
            tool: "claude".into(),
            session_id: SID.into(),
            cwd: dir.to_string_lossy().into_owned(),
        };
        let s = ext.resume(&mgr, &tools, &r, 24, 80).expect("resume");
        assert_eq!(s.info().name, "claude");
        let _ = s.kill();
        r.session_id = "--dangerous".into();
        assert!(ext.resume(&mgr, &tools, &r, 24, 80).is_err());
        r.session_id = SID.into();
        r.cwd = "/no/such/dir".into();
        assert!(ext.resume(&mgr, &tools, &r, 24, 80).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn session_id_validation() {
        for ok in [SID, "abc", "A1_b:c-d", "0"] {
            assert!(valid_session_id(ok), "{ok}");
        }
        for bad in [
            "",
            "-x",
            "--resume",
            "a b",
            "a;b",
            "a\nb",
            "a/b",
            "../x",
            "a$b",
            "a'b",
            "é",
            &"a".repeat(129),
        ] {
            assert!(!valid_session_id(bad), "{bad:?}");
        }
        assert!(valid_session_id(&"a".repeat(128)));
    }

    #[tokio::test]
    async fn a1_lists_a_claude_with_its_session() {
        let (ext, _f, dir) = setup("list", true, 500);
        let v = ext.list(&registry()).await;
        assert_eq!(v.len(), 1, "{v:?}");
        let i = &v[0];
        assert_eq!(
            (i.pid, i.started, i.tool.as_str()),
            (100, 1_000_000_000, "claude")
        );
        assert_eq!(i.session_id.as_deref(), Some(SID));
        assert_eq!(i.cwd, dir.to_string_lossy());
        assert!(i.confirmed);
        assert_eq!(i.status, ExternalStatus::Idle);
        assert_eq!(i.tty, "ttys001");
    }

    #[tokio::test]
    async fn status_mapping() {
        for (raw, want) in [
            ("idle", ExternalStatus::Idle),
            ("busy", ExternalStatus::Busy),
            ("waiting", ExternalStatus::Unknown),
            ("", ExternalStatus::Unknown),
        ] {
            let (ext, _f, dir) = setup("status", true, 100);
            pid_file(&dir, 100, |v| v["status"] = raw.into());
            assert_eq!(ext.list(&registry()).await[0].status, want, "{raw}");
        }
    }

    #[tokio::test]
    async fn a6_things_that_must_not_be_listed() {
        let reg = registry();
        // 陈旧的 pid 文件：进程启动时间与文件里的对不上
        let (ext, _f, dir) = setup("stale", true, 100);
        pid_file(&dir, 100, |v| {
            v["startedAt"] = 1_000_000_000_000_i64.saturating_add(3_600_000).into()
        });
        assert!(ext.list(&reg).await.is_empty(), "陈旧文件");
        // 误差之内仍可用
        pid_file(&dir, 100, |v| v["startedAt"] = 1_000_000_005_000_i64.into());
        assert_eq!(ext.list(&reg).await.len(), 1);
        // 文件里的 pid 与文件名不一致
        pid_file(&dir, 100, |v| v["pid"] = 999.into());
        assert!(ext.list(&reg).await.is_empty(), "pid 不一致");
        // 非交互式
        pid_file(&dir, 100, |v| v["kind"] = "sdk".into());
        assert!(ext.list(&reg).await.is_empty(), "非交互式");
        pid_file(&dir, 100, |v| {
            v.as_object_mut()
                .unwrap()
                .remove("kind")
                .map(|_| ())
                .unwrap()
        });
        assert!(ext.list(&reg).await.is_empty(), "缺 kind");
        // 会话 ID 非法
        for bad in ["--dangerous", "a b", "x;y", ""] {
            pid_file(&dir, 100, |v| v["sessionId"] = bad.into());
            assert!(ext.list(&reg).await.is_empty(), "会话 ID {bad:?}");
        }
        // 文件损坏、缺字段
        std::fs::write(dir.join("100.json"), b"{not json").unwrap();
        assert!(ext.list(&reg).await.is_empty());
        std::fs::write(dir.join("100.json"), br#"{"pid":100}"#).unwrap();
        assert!(ext.list(&reg).await.is_empty());
        // 没有 pid 文件的 claude、不是登记工具的进程、命令名不同的进程
        let (ext, _f, _d) = setup("others", true, 100);
        let fake = Fake::new(
            vec![
                proc(101, 1_000_000_000, "claude"),
                proc(100, 1_000_000_000, "codex"),
                proc(102, 1_000_000_000, "vim"),
            ],
            true,
        );
        let ext = External::new(
            fake,
            ext.claude_sessions.clone(),
            Duration::from_millis(100),
        );
        assert!(ext.list(&reg).await.is_empty());
        // claude 没有登记在工具注册表里：即使文件齐全也不列出
        let (ext, _f, _d) = setup("unreg", true, 100);
        let only_sleeper = ToolRegistry::from_tools([(
            "sleeper".to_string(),
            reg.get("sleeper").unwrap().clone(),
        )]);
        assert!(ext.list(&only_sleeper).await.is_empty());
        // 路径形式的命令名（/path/to/claude）也认
        let (ext, _f, dir) = setup("path", true, 100);
        let fake = Fake::new(
            vec![proc(100, 1_000_000_000, "/Users/x/.local/bin/claude")],
            true,
        );
        let ext = External::new(
            fake,
            ext.claude_sessions.clone(),
            Duration::from_millis(100),
        );
        let _ = dir;
        assert_eq!(ext.list(&reg).await.len(), 1);
    }

    #[tokio::test]
    async fn a3_busy_or_unknown_needs_force_and_nothing_is_touched_without_it() {
        let reg = registry();
        let mgr = SessionManager::new();
        for status in ["busy", "waiting"] {
            let (ext, fake, dir) = setup("busy", true, 500);
            pid_file(&dir, 100, |v| v["status"] = status.into());
            let e = ext
                .take_over(&mgr, &reg, 100, 1_000_000_000, false, 24, 80)
                .await
                .err()
                .expect("must refuse");
            assert!(e.starts_with("busy:"), "{e}");
            assert!(fake.terminated().is_empty(), "未带 force 不得结束进程");
            assert!(mgr.list().is_empty());
        }
        // 带 force 才执行
        let (ext, fake, dir) = setup("force", true, 500);
        pid_file(&dir, 100, |v| v["status"] = "busy".into());
        let s = ext
            .take_over(&mgr, &reg, 100, 1_000_000_000, true, 24, 80)
            .await
            .unwrap();
        assert_eq!(fake.terminated(), vec![100]);
        assert!(s.is_running());
    }

    /// 用户确认的是会话 A；宿主机重新发现时同目录的推测变成了 B（或目录、工具变了），
    /// 不能结束原进程去恢复另一个对话——发信号之前就拒绝，什么都不动。
    #[tokio::test]
    async fn a_takeover_confirmed_for_one_session_never_resumes_another() {
        let reg = registry();
        let mgr = SessionManager::new();
        let (ext, fake, dir) = setup("expect-changed", true, 500);
        let confirmed = ext.list(&reg).await.remove(0);
        let want = Expected::of(&confirmed).expect("有会话 ID");
        assert_eq!(want.session_id, SID);
        // 确认之后、执行之前：重新发现得到的会话变了
        pid_file(&dir, 100, |v| {
            v["sessionId"] = "99999999-aaaa-bbbb-cccc-dddddddddddd".into()
        });
        let e = ext
            .take_over_checked(&mgr, &reg, 100, 1_000_000_000, Some(&want), true, 24, 80)
            .await
            .err()
            .expect("会话变了必须拒绝");
        assert!(e.starts_with("changed:"), "{e}");
        assert!(
            fake.terminated().is_empty(),
            "原进程不能被结束（force 也不行）"
        );
        assert!(mgr.list().is_empty(), "不能启动任何恢复会话");
        // 工作目录变了同样拒绝
        pid_file(&dir, 100, |v| {
            v["cwd"] = std::env::temp_dir().to_string_lossy().to_string().into()
        });
        let e = ext
            .take_over_checked(&mgr, &reg, 100, 1_000_000_000, Some(&want), true, 24, 80)
            .await
            .err()
            .expect("目录变了必须拒绝");
        assert!(
            e.starts_with("changed:") && fake.terminated().is_empty() && mgr.list().is_empty(),
            "{e}"
        );
        // 对象没变：正常接管，恢复的正是确认的那个会话
        pid_file(&dir, 100, |_| {});
        let s = ext
            .take_over_checked(&mgr, &reg, 100, 1_000_000_000, Some(&want), false, 24, 80)
            .await
            .expect("没变就正常接管");
        assert_eq!(fake.terminated(), vec![100]);
        assert!(s.is_running());
    }

    #[tokio::test]
    async fn a2_idle_takeover_resumes_the_same_session_in_the_same_directory() {
        let reg = registry();
        let mgr = SessionManager::new();
        let (ext, fake, dir) = setup("ok", true, 500);
        let s = ext
            .take_over(&mgr, &reg, 100, 1_000_000_000, false, 24, 80)
            .await
            .unwrap();
        assert_eq!(fake.terminated(), vec![100], "恰好结束一次");
        assert_eq!(mgr.list().len(), 1);
        assert_eq!(s.info().name, "claude");

        // 假 claude 把收到的参数与工作目录打在屏幕上
        let mut att = s.attach(24, 80).unwrap();
        let mut seen = String::from_utf8_lossy(&att.snapshot).to_string();
        let want = format!("RESUMED --resume {SID}");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !seen.contains(&want) && tokio::time::Instant::now() < deadline {
            if let Ok(Some(crate::session::SessionEvent::Output(b))) =
                tokio::time::timeout(Duration::from_millis(300), att.events.recv()).await
            {
                seen.push_str(&String::from_utf8_lossy(&b));
            }
        }
        assert!(seen.contains(&want), "应以 --resume <id> 启动：{seen:?}");
        let real_dir = dir.canonicalize().unwrap();
        assert!(
            seen.contains(&format!("PWD={}", real_dir.display()))
                || seen.contains(&format!("PWD={}", dir.display())),
            "应在原目录启动：{seen:?}"
        );
    }

    #[tokio::test]
    async fn a4_a_reused_pid_is_refused_and_nothing_is_signalled() {
        let reg = registry();
        let mgr = SessionManager::new();
        let (ext, fake, _d) = setup("reuse", true, 300);
        // 客户端手里是旧的启动时间：pid 现在是另一个进程
        let e = ext
            .take_over(&mgr, &reg, 100, 999_999_000, false, 24, 80)
            .await
            .err()
            .expect("must refuse");
        assert!(e.starts_with("not found"), "{e}");
        // pid 根本不存在
        assert!(ext
            .take_over(&mgr, &reg, 4242, 1_000_000_000, false, 24, 80)
            .await
            .is_err());
        assert!(fake.terminated().is_empty());
        assert!(mgr.list().is_empty());
    }

    #[tokio::test]
    async fn a5_session_id_with_option_syntax_is_refused() {
        let reg = registry();
        let mgr = SessionManager::new();
        let (ext, fake, dir) = setup("inject", true, 300);
        pid_file(&dir, 100, |v| {
            v["sessionId"] = "--dangerously-skip-permissions".into()
        });
        assert!(ext
            .take_over(&mgr, &reg, 100, 1_000_000_000, true, 24, 80)
            .await
            .is_err());
        assert!(fake.terminated().is_empty());
    }

    /// 等原进程退出的这段时间里宿主机开始关闭：不再启动新会话（建出来马上又要被结束），归还许可，
    /// 错误里给出的手动恢复命令要和这个工具的真实参数一致（codex 是 `resume <id>`，不是 `--resume`）。
    #[tokio::test]
    async fn a_takeover_does_not_start_a_session_when_the_host_began_closing_while_the_original_exited(
    ) {
        let reg = registry();
        let mgr = Arc::new(SessionManager::new());
        let (ext, fake, _d) = setup("closing", true, 500);
        let closer = mgr.clone();
        *fake.on_terminate.lock().unwrap() = Some(Box::new(move || {
            // 许可被接管持有：shutdown 等不到它，到期放弃，但封闭已经生效
            closer.shutdown_with(Duration::from_millis(50), Duration::from_millis(100));
        }));
        let e = ext
            .take_over(&mgr, &reg, 100, 1_000_000_000, false, 24, 80)
            .await
            .err()
            .expect("must refuse");
        assert!(e.starts_with("host is shutting down:"), "{e}");
        let e = rd_core::msg::render(&e.to_string(), true);
        assert!(
            e.contains(&format!("claude --resume {SID}")),
            "手动恢复命令要和工具的真实参数一致：{e}"
        );
        assert_eq!(
            fake.terminated(),
            vec![100],
            "原进程这时已经结束（不可恢复），所以错误里要给手动恢复的办法"
        );
        assert!(mgr.list().is_empty(), "关闭中不能再登记新会话");
    }

    /// 查不到原进程是否退出（`ps` 起不来之类）不能当成“已退出”——否则替代进程会和还没退出的原进程同时操作同一段对话。
    #[tokio::test]
    async fn a_takeover_never_starts_a_replacement_when_it_cannot_tell_whether_the_original_exited()
    {
        struct Blind(Arc<Fake>);
        impl System for Blind {
            fn processes(&self) -> Vec<ProcInfo> {
                self.0.processes()
            }
            fn process(&self, pid: u32) -> Option<ProcInfo> {
                self.0.process(pid)
            }
            fn terminate(&self, pid: u32, started: i64) -> std::io::Result<()> {
                self.0.terminate(pid, started)
            }
            fn liveness(&self, _pid: u32, _started: i64) -> Liveness {
                Liveness::Unknown
            }
        }
        let reg = registry();
        let mgr = SessionManager::new();
        let dir = scratch("blind");
        pid_file(&dir, 100, |_| {});
        let fake = Fake::new(vec![proc(100, 1_000_000_000, "claude")], true); // 进程其实已经退出了——但这边看不出来
        let ext = External::new(
            Arc::new(Blind(fake.clone())),
            Some(dir),
            Duration::from_millis(300),
        );
        let e = ext
            .take_over(&mgr, &reg, 100, 1_000_000_000, false, 24, 80)
            .await
            .err()
            .expect("must refuse");
        let e = rd_core::msg::render(&e.to_string(), true);
        assert!(e.starts_with("timeout:") && e.contains("没能确认"), "{e}");
        assert_eq!(fake.terminated(), vec![100]);
        assert!(
            mgr.list().is_empty(),
            "确认不了原进程退出，就不能启动替代进程"
        );
    }

    /// 同一个原进程同一时刻只允许一个接管。两个客户端同时接管、原进程退得慢时，以前两边都通过检查、
    /// 都发 SIGTERM，原进程一退出就各起一个恢复会话。
    #[tokio::test]
    async fn two_clients_taking_over_the_same_process_start_exactly_one_session() {
        let reg = registry();
        let mgr = SessionManager::new();
        let (ext, fake, _d) = setup("race", true, 2000);
        // 结束请求发出后，原进程要 400 毫秒才真正走完——这段时间里第二个客户端的请求到达
        *fake.on_terminate.lock().unwrap() =
            Some(Box::new(|| std::thread::sleep(Duration::from_millis(400))));
        let (a, b) = tokio::join!(
            ext.take_over(&mgr, &reg, 100, 1_000_000_000, false, 24, 80),
            ext.take_over(&mgr, &reg, 100, 1_000_000_000, false, 24, 80),
        );
        let (ok, err): (Vec<_>, Vec<_>) = [a, b].into_iter().partition(|r| r.is_ok());
        assert_eq!(ok.len(), 1, "恰好一个接管成功");
        let e = err.into_iter().next().unwrap().err().unwrap();
        assert!(e.starts_with("busy:"), "{e}");
        assert_eq!(fake.terminated(), vec![100], "原进程只被结束一次");
        assert_eq!(mgr.list().len(), 1, "只有一个恢复会话");
        // 占用记录在结束后释放：之后（原进程已经没了）再接管得到的是“找不到”，不是一直“正在被接管”
        let e = ext
            .take_over(&mgr, &reg, 100, 1_000_000_000, false, 24, 80)
            .await
            .err()
            .expect("must refuse");
        assert!(e.starts_with("not found"), "{e}");
    }

    #[test]
    fn the_manual_resume_hint_matches_each_tools_own_arguments() {
        assert_eq!(resume_args("codex", "abc").unwrap().join(" "), "resume abc");
        assert_eq!(
            resume_args("claude", "abc").unwrap().join(" "),
            "--resume abc"
        );
    }

    #[tokio::test]
    async fn a7_a_process_that_will_not_exit_is_not_replaced() {
        let reg = registry();
        let mgr = SessionManager::new();
        let (ext, fake, _d) = setup("stuck", false, 300);
        let e = ext
            .take_over(&mgr, &reg, 100, 1_000_000_000, false, 24, 80)
            .await
            .err()
            .expect("must fail");
        assert!(e.starts_with("timeout:"), "{e}");
        assert_eq!(
            fake.terminated(),
            vec![100],
            "只发一次 SIGTERM，不升级成强杀"
        );
        assert!(mgr.list().is_empty(), "原进程还在，不能再起 resume 的那个");
    }

    #[tokio::test]
    async fn the_original_is_left_alone_when_a_session_could_not_be_created_anyway() {
        let reg = registry();
        let mgr = SessionManager::new();
        // 占满会话上限
        let sleeper = reg.get("sleeper").unwrap();
        let keep: Vec<_> = (0..crate::handler::MAX_RUNNING_SESSIONS)
            .map(|_| {
                mgr.create(
                    "sleeper",
                    crate::session::SpawnSpec {
                        program: sleeper.program.clone(),
                        args: sleeper.args.clone(),
                        cwd: None,
                        env: vec![],
                        rows: 24,
                        cols: 80,
                    },
                )
                .unwrap()
            })
            .collect();
        // 这些会话是真实 PTY，macOS 可能分到 ttys001 这种名字；目标进程用独特的 tty，避免被当成自己的终端过滤掉
        let dir = scratch("full");
        pid_file(&dir, 100, |_| {});
        let fake = Fake::new(
            vec![ProcInfo {
                pid: 100,
                ppid: None,
                started: 1_000_000_000,
                tty: "rdx-test-only-tty".into(),
                argv0: "claude".into(),
                args: vec![],
            }],
            true,
        );
        let ext = External::new(fake.clone(), Some(dir.clone()), Duration::from_millis(300));
        let e = ext
            .take_over(&mgr, &reg, 100, 1_000_000_000, false, 24, 80)
            .await
            .err()
            .expect("must refuse");
        assert!(e.contains("too many"), "{e}");
        assert!(fake.terminated().is_empty(), "建不出会话就不能先杀掉原进程");
        drop(keep);
    }

    #[tokio::test]
    async fn a_missing_working_directory_is_refused_before_anything_is_killed() {
        let reg = registry();
        let mgr = SessionManager::new();
        let (ext, fake, dir) = setup("nocwd", true, 300);
        pid_file(&dir, 100, |v| v["cwd"] = "/definitely/not/here".into());
        let e = ext
            .take_over(&mgr, &reg, 100, 1_000_000_000, false, 24, 80)
            .await
            .err()
            .expect("must refuse");
        assert!(e.starts_with("cwd missing"), "{e}");
        assert!(fake.terminated().is_empty());
    }

    #[tokio::test]
    async fn if_resume_cannot_start_the_error_says_how_to_continue_by_hand() {
        let mgr = SessionManager::new();
        let broken = ToolRegistry::from_tools([(
            "claude".to_string(),
            Tool {
                program: "/no/such/program".into(),
                args: vec![],
                env: HashMap::new(),
            },
        )]);
        let (ext, fake, _d) = setup("spawnfail", true, 300);
        let e = ext
            .take_over(&mgr, &broken, 100, 1_000_000_000, false, 24, 80)
            .await
            .err()
            .expect("must fail");
        let e = rd_core::msg::render(&e.to_string(), true);
        assert!(
            e.contains("原进程已结束") && e.contains(&format!("--resume {SID}")),
            "{e}"
        );
        assert_eq!(fake.terminated(), vec![100]);
    }

    #[tokio::test]
    async fn without_a_session_directory_nothing_is_listed() {
        let fake = Fake::new(vec![proc(100, 1_000_000_000, "claude")], true);
        let ext = External::new(fake, None, Duration::from_millis(100));
        assert!(ext.list(&registry()).await.is_empty());
    }

    // ───────────── M3：codebuddy、codex、agy ─────────────

    fn reg_all() -> ToolRegistry {
        let t = |program: &str, args: &[&str]| Tool {
            program: program.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            env: HashMap::new(),
        };
        // 三个工具都由 sh 假装：把收到的参数和目录打出来，然后等着
        let fake = |name: &str| {
            (
                name.to_string(),
                t(
                    "sh",
                    &["-c", "echo RESUMED \"$@\" PWD=$PWD; exec cat", "sh"],
                ),
            )
        };
        ToolRegistry::from_tools([
            fake("claude"),
            fake("codebuddy"),
            fake("codex"),
            fake("agy"),
        ])
    }

    fn proc_args(pid: u32, started: i64, argv0: &str, args: &[&str]) -> ProcInfo {
        ProcInfo {
            pid,
            ppid: None,
            started,
            tty: "ttys002".into(),
            argv0: argv0.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn iso8601_timestamps_parse_to_unix_seconds() {
        assert_eq!(parse_iso8601_utc("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_iso8601_utc("2026-12-12T14:29:07.721Z"),
            Some(1_797_085_747)
        );
        assert_eq!(
            parse_iso8601_utc("2000-02-29T23:59:59Z"),
            Some(951_868_799),
            "闰日"
        );
        for bad in [
            "",
            "2026-12-12",
            "2026-12-12T14:29:07",
            "2026-13-01T00:00:00Z",
            "2026-12-12T25:00:00Z",
            "x-y-zT00:00:00Z",
        ] {
            assert_eq!(parse_iso8601_utc(bad), None, "{bad}");
        }
    }

    #[test]
    fn tools_launched_through_an_interpreter_are_recognized_and_background_modes_are_not() {
        let names: Vec<String> = ["claude", "codebuddy", "codex", "agy"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let d = |p: &ProcInfo| detect_tool(p, &names);
        // 真实命令行：node /opt/homebrew/bin/codebuddy --dangerously-skip-permissions
        assert_eq!(
            d(&proc_args(
                1,
                0,
                "node",
                &[
                    "/opt/homebrew/bin/codebuddy",
                    "--dangerously-skip-permissions"
                ]
            ))
            .as_deref(),
            Some("codebuddy")
        );
        assert_eq!(
            d(&proc_args(
                1,
                0,
                "node",
                &["--no-warnings", "/x/y/codebuddy"]
            ))
            .as_deref(),
            Some("codebuddy"),
            "解释器自己的选项先跳过"
        );
        assert_eq!(
            d(&proc_args(1, 0, "/Users/me/.local/bin/codex", &[])).as_deref(),
            Some("codex")
        );
        assert_eq!(d(&proc_args(1, 0, "agy", &[])).as_deref(), Some("agy"));
        // 解释器跑的不是登记的工具
        assert_eq!(d(&proc_args(1, 0, "node", &["/x/vite", "dev"])), None);
        assert_eq!(d(&proc_args(1, 0, "node", &[])), None);
        // codex 的后台服务和一次性用法不是交互式会话
        for sub in ["app-server", "exec", "mcp-server", "login"] {
            assert_eq!(d(&proc_args(1, 0, "codex", &[sub, "--x"])), None, "{sub}");
        }
        assert_eq!(
            d(&proc_args(
                1,
                0,
                "codex",
                &["-c", "features.x=true", "resume", "abc"]
            ))
            .as_deref(),
            Some("codex"),
            "带选项的交互用法仍然认"
        );
    }

    #[tokio::test]
    async fn codebuddy_is_confirmed_through_its_pid_file_but_its_status_is_unknown() {
        let dir = scratch("cb");
        let mk = |f: &dyn Fn(&mut serde_json::Value)| {
            let mut v = serde_json::json!({"pid": 200, "sessionId": SID, "cwd": dir.to_string_lossy(), "startedAt": 1_000_000_001_000_i64, "kind": "interactive", "version": "2.164.0", "lastHeartbeat": 1});
            f(&mut v);
            std::fs::write(dir.join("200.json"), v.to_string()).unwrap();
        };
        mk(&|_| {});
        let fake = Fake::new(
            vec![proc_args(
                200,
                1_000_000_000,
                "node",
                &[
                    "/opt/homebrew/bin/codebuddy",
                    "--dangerously-skip-permissions",
                ],
            )],
            true,
        );
        let ext = External::new(fake, None, Duration::from_millis(300)).with_codebuddy(dir.clone());
        let v = ext.list(&reg_all()).await;
        assert_eq!(v.len(), 1, "{v:?}");
        assert_eq!(
            (
                v[0].tool.as_str(),
                v[0].session_id.as_deref(),
                v[0].confirmed,
                v[0].status
            ),
            ("codebuddy", Some(SID), true, ExternalStatus::Unknown)
        );
        // 陈旧、pid 不符、非交互式、会话 ID 非法：都不列出
        mk(&|v| v["startedAt"] = 5_000_000_000_000_i64.into());
        assert!(ext.list(&reg_all()).await.is_empty());
        mk(&|v| v["pid"] = 1.into());
        assert!(ext.list(&reg_all()).await.is_empty());
        mk(&|v| v["kind"] = "sdk".into());
        assert!(ext.list(&reg_all()).await.is_empty());
        mk(&|v| v["sessionId"] = "--evil".into());
        assert!(ext.list(&reg_all()).await.is_empty());
    }

    #[tokio::test]
    async fn taking_over_codebuddy_needs_force_because_its_status_is_unknown_then_resumes_with_the_session(
    ) {
        let dir = scratch("cb2");
        std::fs::write(dir.join("200.json"), serde_json::json!({"pid": 200, "sessionId": SID, "cwd": dir.to_string_lossy(), "startedAt": 1_000_000_000_000_i64, "kind": "interactive"}).to_string()).unwrap();
        let fake = Fake::new(
            vec![proc_args(
                200,
                1_000_000_000,
                "node",
                &["/opt/homebrew/bin/codebuddy"],
            )],
            true,
        );
        let ext = External::new(fake.clone(), None, Duration::from_millis(500))
            .with_codebuddy(dir.clone());
        let mgr = SessionManager::new();
        let e = ext
            .take_over(&mgr, &reg_all(), 200, 1_000_000_000, false, 24, 80)
            .await
            .err()
            .expect("must refuse");
        assert!(e.starts_with("busy"), "{e}");
        assert!(fake.terminated().is_empty(), "被拒绝时原进程没被动过");
        let s = ext
            .take_over(&mgr, &reg_all(), 200, 1_000_000_000, true, 24, 80)
            .await
            .expect("force");
        assert_eq!(fake.terminated(), vec![200]);
        let mut out = String::new();
        for _ in 0..100 {
            out = String::from_utf8_lossy(&s.attach(24, 80).unwrap().snapshot).into_owned();
            if out.contains("RESUMED") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(out.contains(&format!("--resume {SID}")), "{out}");
    }

    /// 写一个 codex 会话文件：首行 session_meta，之后几行对话；mtime 设为 `mtime` 秒。
    fn rollout(
        root: &Path,
        day: &str,
        id: &str,
        cwd: &str,
        ts: &str,
        mtime: i64,
        pad: usize,
    ) -> PathBuf {
        let dir = root.join(day);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("rollout-{}-{id}.jsonl", ts.replace(':', "-")));
        let meta = serde_json::json!({"timestamp": ts, "type": "session_meta", "payload": {"id": id, "cwd": cwd, "timestamp": ts, "instructions": "x".repeat(pad)}});
        std::fs::write(&path, format!("{meta}\n{{\"type\":\"event\"}}\n")).unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(mtime as u64))
            .unwrap();
        path
    }

    const T0: i64 = 1_797_085_741; // 进程启动时间；对应 2026-12-12T14:29:01Z

    #[test]
    fn codex_session_is_inferred_from_cwd_and_start_time() {
        let root = scratch("cx");
        let work = scratch("cxwork");
        let cwd = work.to_string_lossy().into_owned();
        let other = scratch("cxother").to_string_lossy().into_owned();
        // 目标：创建于进程启动后 6 秒，之后还在写
        rollout(
            &root,
            "2026/12/12",
            "aaaaaaaa-0000-0000-0000-000000000001",
            &cwd,
            "2026-12-12T14:29:07.721Z",
            T0 + 300,
            600_000,
        );
        // 同目录但更早的会话（进程启动之前就没再写过）：不是它
        rollout(
            &root,
            "2026/12/02",
            "bbbbbbbb-0000-0000-0000-000000000002",
            &cwd,
            "2026-12-02T03:56:08.522Z",
            T0 - 86_400,
            10,
        );
        // 别的目录的会话，哪怕更新
        rollout(
            &root,
            "2026/12/12",
            "cccccccc-0000-0000-0000-000000000003",
            &other,
            "2026-12-12T14:29:09.000Z",
            T0 + 400,
            10,
        );
        assert_eq!(
            find_codex_session(&root, &work, T0).as_deref(),
            Some("aaaaaaaa-0000-0000-0000-000000000001"),
            "超大的首行也能解析"
        );

        // 没有“新开”的会话时（接着旧会话聊）：选最近写入过的同目录会话
        let root2 = scratch("cx2");
        rollout(
            &root2,
            "2026/11/20",
            "dddddddd-0000-0000-0000-000000000004",
            &cwd,
            "2026-11-20T01:00:00.000Z",
            T0 + 900,
            10,
        );
        rollout(
            &root2,
            "2026/11/21",
            "eeeeeeee-0000-0000-0000-000000000005",
            &cwd,
            "2026-11-21T01:00:00.000Z",
            T0 + 100,
            10,
        );
        assert_eq!(
            find_codex_session(&root2, &work, T0).as_deref(),
            Some("dddddddd-0000-0000-0000-000000000004")
        );

        // 两个候选都像新开的：取创建时间离进程启动最近的
        let root3 = scratch("cx3");
        rollout(
            &root3,
            "2026/12/12",
            "11111111-0000-0000-0000-00000000000a",
            &cwd,
            "2026-12-12T14:29:50.000Z",
            T0 + 500,
            10,
        );
        rollout(
            &root3,
            "2026/12/12",
            "22222222-0000-0000-0000-00000000000b",
            &cwd,
            "2026-12-12T14:29:07.000Z",
            T0 + 400,
            10,
        );
        assert_eq!(
            find_codex_session(&root3, &work, T0).as_deref(),
            Some("22222222-0000-0000-0000-00000000000b")
        );

        // 没有任何匹配、目录不存在、文件损坏：都是 None，不 panic
        assert_eq!(find_codex_session(&root, &scratch("empty"), T0), None);
        assert_eq!(
            find_codex_session(Path::new("/no/such/dir"), &work, T0),
            None
        );
        let bad = scratch("cxbad");
        std::fs::create_dir_all(bad.join("2026/12/12")).unwrap();
        std::fs::write(bad.join("2026/12/12/rollout-x.jsonl"), b"{not json\n").unwrap();
        std::fs::write(
            bad.join("2026/12/12/rollout-y.jsonl"),
            br#"{"type":"event","payload":{"id":"abc","cwd":"/x"}}"#,
        )
        .unwrap();
        assert_eq!(find_codex_session(&bad, &work, 0), None);
        // 会话 ID 非法的文件不采用
        let evil = scratch("cxevil");
        rollout(
            &evil,
            "2026/12/12",
            "--resume",
            &cwd,
            "2026-12-12T14:29:07.000Z",
            T0 + 10,
            10,
        );
        assert_eq!(find_codex_session(&evil, &work, T0), None);
    }

    #[tokio::test]
    async fn codex_is_listed_as_unconfirmed_and_taking_it_over_needs_force() {
        let root = scratch("cx4");
        let work = scratch("cx4work");
        rollout(
            &root,
            "2026/12/12",
            SID,
            &work.to_string_lossy(),
            "2026-12-12T14:29:07.000Z",
            T0 + 60,
            10,
        );
        let fake = Fake::new(
            vec![
                proc_args(300, T0, "/Users/me/.local/bin/codex", &[]),
                proc_args(301, T0, "codex", &["app-server", "daemon"]),
            ],
            true,
        );
        fake.set_cwd(300, &work);
        fake.set_cwd(301, &work);
        let ext = External::new(fake.clone(), None, Duration::from_millis(500)).with_codex(root);
        let v = ext.list(&reg_all()).await;
        assert_eq!(v.len(), 1, "app-server 不是交互会话：{v:?}");
        assert_eq!(
            (
                v[0].tool.as_str(),
                v[0].session_id.as_deref(),
                v[0].confirmed,
                v[0].status
            ),
            ("codex", Some(SID), false, ExternalStatus::Unknown)
        );
        assert_eq!(v[0].cwd, work.to_string_lossy());

        let mgr = SessionManager::new();
        let e = ext
            .take_over(&mgr, &reg_all(), 300, T0, false, 24, 80)
            .await
            .err()
            .expect("must refuse");
        assert!(e.starts_with("unconfirmed"), "{e}");
        assert!(fake.terminated().is_empty());
        let s = ext
            .take_over(&mgr, &reg_all(), 300, T0, true, 24, 80)
            .await
            .expect("force");
        assert_eq!(fake.terminated(), vec![300]);
        let mut out = String::new();
        for _ in 0..100 {
            out = String::from_utf8_lossy(&s.attach(24, 80).unwrap().snapshot).into_owned();
            if out.contains("RESUMED") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(
            out.contains(&format!("resume {SID}")),
            "codex 用 `resume <id>`：{out}"
        );
    }

    #[tokio::test]
    async fn codex_without_a_saved_session_and_agy_are_listed_but_cannot_be_taken_over() {
        let work = scratch("agywork");
        let fake = Fake::new(
            vec![
                proc_args(400, T0, "agy", &[]),
                proc_args(401, T0, "codex", &[]),
            ],
            true,
        );
        fake.set_cwd(400, &work);
        fake.set_cwd(401, &work);
        let ext = External::new(fake.clone(), None, Duration::from_millis(300))
            .with_codex(scratch("emptyroot"));
        let v = ext.list(&reg_all()).await;
        assert_eq!(v.len(), 2, "{v:?}");
        for i in &v {
            assert!(
                i.session_id.is_none() && !i.confirmed && i.cwd == work.to_string_lossy(),
                "{i:?}"
            );
        }
        let mgr = SessionManager::new();
        for pid in [400, 401] {
            let e = ext
                .take_over(&mgr, &reg_all(), pid, T0, true, 24, 80)
                .await
                .err()
                .expect("must refuse");
            assert!(e.starts_with("no session id"), "{pid}: {e}");
        }
        assert!(
            fake.terminated().is_empty(),
            "拒绝时不会结束任何进程，即使带了 force"
        );
    }

    #[tokio::test]
    async fn tools_running_inside_the_hosts_own_sessions_are_never_listed_or_taken_over() {
        use crate::session::SpawnSpec;
        let mgr = SessionManager::new();
        let own = mgr
            .create(
                "own",
                SpawnSpec {
                    program: "sh".into(),
                    args: vec!["-c".into(), "exec cat".into()],
                    cwd: None,
                    env: vec![],
                    rows: 24,
                    cols: 80,
                },
            )
            .unwrap();
        let tty = own.tty.clone().expect("unix 上 PTY 有终端名");
        assert!(!tty.starts_with("/dev/") && mgr.ttys() == vec![tty.clone()]);

        // 一个跑在宿主机自己 PTY 里的 claude（终端名相同），另一个在别的终端里
        let dir = scratch("own");
        pid_file(&dir, 100, |_| {});
        pid_file(&dir, 101, |_| {});
        let mut inside = proc(100, 1_000_000_000, "claude");
        inside.tty = tty;
        let outside = proc(101, 1_000_000_000, "claude");
        let fake = Fake::new(vec![inside, outside], true);
        let ext = External::new(fake.clone(), Some(dir), Duration::from_millis(300));
        let reg = registry();
        assert_eq!(ext.list(&reg).await.len(), 2, "不排除时两个都在");
        let v = ext.list_excluding(&reg, &mgr.ttys()).await;
        assert_eq!(v.iter().map(|i| i.pid).collect::<Vec<_>>(), vec![101]);
        // 接管宿主机自己会话里的进程：当作不存在，原进程不会被碰
        let e = ext
            .take_over(&mgr, &reg, 100, 1_000_000_000, true, 24, 80)
            .await
            .err()
            .expect("must refuse");
        assert!(e.starts_with("not found"), "{e}");
        assert!(fake.terminated().is_empty());

        // 会话结束后 PTY 已经放掉，终端名随时会被别的终端复用——
        // 它不能再排除，复用这个名字的外部工具要能被发现
        own.kill().unwrap();
        for _ in 0..250 {
            if own.is_settled() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(own.is_settled(), "会话应当已经结束");
        assert!(mgr.list().is_empty(), "结束的会话应从管理器里删掉");
        assert!(
            mgr.ttys().is_empty(),
            "结束的会话不再占用终端名：{:?}",
            mgr.ttys()
        );
        let v = ext.list_excluding(&reg, &mgr.ttys()).await;
        assert_eq!(
            v.iter().map(|i| i.pid).collect::<Vec<_>>(),
            vec![100, 101],
            "复用旧终端名的外部工具要能被发现"
        );
    }
}
