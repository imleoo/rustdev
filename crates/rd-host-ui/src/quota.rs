//! 各 AI 工具的订阅额度（只读）：
//! - claude：用本机 Claude Code 的 OAuth 登录态（macOS 钥匙串 / `~/.claude/.credentials.json`）查 Anthropic 的用量接口。
//! - codex：用 `~/.codex/auth.json` 里的登录态查 ChatGPT 的 `wham/usage`（不消耗额度）；失败时退回读本机会话日志里 codex 自己记录的 `rate_limits`。
//!   claude 和 codex 都只读令牌、不刷新（刷新会轮换 refresh token，可能把工具自己的登录弄掉）；令牌过期就提示，等工具自己刷新。
//! - agy：agy 只在运行时通过状态栏命令的 stdin 给出额度。用户在设置里启用后，agy 的 `statusLine` 指向一个小脚本，
//!   脚本调用本程序的 `--agy-statusline`，只把额度和套餐写进配置目录的 `agy-quota.json`（不存邮箱、目录、会话标题）；这里只读那个文件。
//! - codebuddy：没有可读的余额，只汇总本机会话记录里每次请求的 `credit`（近 24 小时 / 近 7 天已消耗，不是余额）。
//!
//! 后台线程定时刷新，界面只读快照。令牌只在函数内使用，不写日志、不落盘。

use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    /// 窗口名：`5h`、`7d`
    pub label: String,
    pub used_pct: f64,
    /// 重置时间（Unix 秒）
    pub resets_at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub plan: Option<String>,
    pub windows: Vec<Window>,
    /// 没有额度上限可比时的累计消耗（codebuddy）：（窗口名，数量）
    pub consumed: Vec<(String, f64)>,
    /// 这份数据的时间（Unix 秒）：claude 是查询时刻，codex 是日志里那条记录的时刻
    pub as_of: i64,
}

#[derive(Clone, Debug)]
pub struct ToolQuota {
    pub tool: &'static str,
    /// 最近一次成功的读数；之后查询失败时保留，靠 `as_of` 体现新旧
    pub reading: Option<Reading>,
    /// 最近一次失败的原因（成功后清空）
    pub error: Option<String>,
}

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 后台刷新的额度快照。
#[derive(Clone)]
pub struct Quotas {
    shared: Arc<Mutex<Vec<ToolQuota>>>,
}

struct Every {
    period: Duration,
    last: Option<std::time::Instant>,
}

impl Every {
    fn new(secs: u64) -> Self {
        Self {
            period: Duration::from_secs(secs),
            last: None,
        }
    }
    fn due(&mut self) -> bool {
        if self.last.is_none_or(|t| t.elapsed() >= self.period) {
            self.last = Some(std::time::Instant::now());
            true
        } else {
            false
        }
    }
}

impl Quotas {
    /// 启动后台线程；每次有新数据就调用 `notify` 让界面重绘。`cfg_dir` 是宿主机配置目录（agy 的额度文件放在这里）。
    pub fn spawn(notify: Arc<dyn Fn() + Send + Sync>, cfg_dir: PathBuf) -> Self {
        let tools = ["claude", "codex", "agy", "codebuddy"];
        let shared = Arc::new(Mutex::new(
            tools
                .iter()
                .map(|t| ToolQuota {
                    tool: t,
                    reading: None,
                    error: None,
                })
                .collect::<Vec<_>>(),
        ));
        let me = Self {
            shared: shared.clone(),
        };
        let _ = std::thread::Builder::new()
            .name("quota".into())
            .spawn(move || {
                // 联网的 5 分钟一次；读本机文件的更勤一点
                let (mut claude, mut codex, mut agy, mut codebuddy) = (
                    Every::new(300),
                    Every::new(300),
                    Every::new(30),
                    Every::new(300),
                );
                loop {
                    if claude.due() {
                        store(&shared, "claude", fetch_claude().map(Some));
                    }
                    if codex.due() {
                        store(&shared, "codex", fetch_codex());
                    }
                    if agy.due() {
                        store(&shared, "agy", fetch_agy(&cfg_dir));
                    }
                    if codebuddy.due() {
                        store(&shared, "codebuddy", fetch_codebuddy());
                    }
                    notify();
                    std::thread::sleep(Duration::from_secs(30));
                }
            });
        me
    }

    pub fn snapshot(&self) -> Vec<ToolQuota> {
        self.shared.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

/// `Ok(None)` 表示这个工具没有可显示的东西（没装、没启用），界面不占位。
fn store(shared: &Mutex<Vec<ToolQuota>>, tool: &str, result: Result<Option<Reading>, String>) {
    let Ok(mut g) = shared.lock() else { return };
    if let Some(q) = g.iter_mut().find(|q| q.tool == tool) {
        match result {
            Ok(Some(r)) => {
                q.reading = Some(r);
                q.error = None;
            }
            Ok(None) => {
                q.reading = None;
                q.error = None;
            }
            Err(e) => q.error = Some(e),
        }
    }
}

// ───────────── 时间与文字 ─────────────

/// 解析 RFC 3339（`2026-12-16T08:59:59.783823+00:00` / `...Z`）为 Unix 秒。
pub fn parse_rfc3339(s: &str) -> Option<i64> {
    let (date, rest) = s.split_once('T')?;
    let mut d = date.split('-');
    let (y, m, day): (i64, i64, i64) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    let tz_at = rest.find(['Z', '+', '-']).unwrap_or(rest.len());
    let (clock, tz) = rest.split_at(tz_at);
    let mut c = clock.split(':');
    let (hh, mm): (i64, i64) = (c.next()?.parse().ok()?, c.next()?.parse().ok()?);
    let ss: i64 = c.next()?.split('.').next()?.parse().ok()?;
    let offset = match tz.chars().next() {
        Some(sign @ ('+' | '-')) => {
            let (oh, om) = tz[1..].split_once(':')?;
            let secs = oh.parse::<i64>().ok()? * 3600 + om.parse::<i64>().ok()? * 60;
            if sign == '+' {
                secs
            } else {
                -secs
            }
        }
        _ => 0,
    };
    // 公历日期转天数（Howard Hinnant 的 days_from_civil）
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + hh * 3600 + mm * 60 + ss - offset)
}

/// 窗口分钟数 → 名字：300 → `5h`，10080 → `7d`。
pub fn window_label(minutes: i64) -> String {
    if minutes > 0 && minutes % 1440 == 0 {
        format!("{}d", minutes / 1440)
    } else if minutes > 0 && minutes % 60 == 0 {
        format!("{}h", minutes / 60)
    } else {
        format!("{minutes}m")
    }
}

/// 距离某个时刻还有多久：`2 小时 15 分` / `3 天 4 小时`；已过去返回 `None`。
pub fn remaining_text(until: i64, now: i64, cjk: bool) -> Option<String> {
    let secs = until - now;
    if secs <= 0 {
        return None;
    }
    let (d, h, m) = (secs / 86400, secs % 86400 / 3600, secs % 3600 / 60);
    Some(match (d, h, cjk) {
        (0, 0, true) if m == 0 => "不到 1 分".to_string(),
        (0, 0, false) if m == 0 => "under 1 min".to_string(),
        (0, 0, true) => format!("{m} 分"),
        (0, 0, false) => format!("{m} min"),
        (0, _, true) => format!("{h} 小时 {m} 分"),
        (0, _, false) => format!("{h} h {m} min"),
        (_, _, true) => format!("{d} 天 {h} 小时"),
        (_, _, false) => format!("{d} d {h} h"),
    })
}

// ───────────── codex ─────────────

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn codex_sessions_dir() -> Option<PathBuf> {
    let base = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".codex")))?;
    Some(base.join("sessions"))
}

/// 子目录按名字倒序（年/月/日目录名都是定宽数字，倒序即从新到旧）。
fn sorted_desc(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|r| r.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    v.sort();
    v.reverse();
    v
}

/// 最近的若干个会话日志（先看最新的几个日期目录，每个目录里按修改时间从新到旧）。
fn recent_rollouts(root: &Path, max_files: usize) -> Vec<PathBuf> {
    let mut out: Vec<(SystemTime, PathBuf)> = vec![];
    'scan: for y in sorted_desc(root) {
        for m in sorted_desc(&y) {
            for d in sorted_desc(&m) {
                let mut day: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(&d)
                    .map(|r| {
                        r.flatten()
                            .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
                            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
                            .collect()
                    })
                    .unwrap_or_default();
                day.sort_by_key(|(mtime, _)| std::cmp::Reverse(*mtime));
                out.extend(day);
                if out.len() >= max_files {
                    break 'scan;
                }
            }
        }
    }
    out.sort_by_key(|(mtime, _)| std::cmp::Reverse(*mtime));
    out.into_iter().take(max_files).map(|(_, p)| p).collect()
}

/// 读文件末尾最多 `max` 字节（丢掉开头可能被截断的半行）。
fn read_tail(path: &Path, max: u64) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(max);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    f.take(max).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf).into_owned();
    Some(if start > 0 {
        text.split_once('\n')
            .map(|(_, r)| r.to_string())
            .unwrap_or_default()
    } else {
        text
    })
}

/// 解析 codex 日志里的一行：带非空 `rate_limits` 的 token_count 记录。
pub fn parse_codex_line(line: &str) -> Option<Reading> {
    if !line.contains("\"rate_limits\":{") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let rl = v.get("payload")?.get("rate_limits")?;
    let mut windows = vec![];
    for key in ["primary", "secondary"] {
        let Some(w) = rl.get(key).filter(|w| w.is_object()) else {
            continue;
        };
        windows.push(Window {
            label: window_label(w.get("window_minutes")?.as_i64()?),
            used_pct: w.get("used_percent")?.as_f64()?,
            resets_at: w.get("resets_at").and_then(Value::as_i64),
        });
    }
    if windows.is_empty() {
        return None;
    }
    Some(Reading {
        plan: rl
            .get("plan_type")
            .and_then(Value::as_str)
            .map(str::to_string),
        windows,
        consumed: vec![],
        as_of: v
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339)?,
    })
}

fn fetch_codex_logs() -> Result<Reading, String> {
    let root = codex_sessions_dir()
        .filter(|p| p.is_dir())
        .ok_or(rd_workbench::lang::t(
            "没有找到 codex 会话日志",
            "No codex session log found",
        ))?;
    let mut best: Option<Reading> = None;
    for path in recent_rollouts(&root, 6) {
        let Some(text) = read_tail(&path, 2 * 1024 * 1024) else {
            continue;
        };
        if let Some(r) = text.lines().rev().find_map(parse_codex_line) {
            if best.as_ref().is_none_or(|b| r.as_of > b.as_of) {
                best = Some(r);
            }
        }
    }
    best.ok_or_else(|| {
        rd_workbench::lang::t(
            "最近的 codex 会话里没有额度记录，用一次 codex 后会出现",
            "No quota record in recent codex sessions; use codex once",
        )
        .to_string()
    })
}

/// 解析 `wham/usage` 的返回：`rate_limit` 里的主窗口（5 小时）和次窗口（每周）。
pub fn parse_wham_usage(body: &str, now: i64) -> Option<Reading> {
    let v: Value = serde_json::from_str(body).ok()?;
    let rl = v.get("rate_limit")?;
    let mut windows = vec![];
    for key in ["primary_window", "secondary_window"] {
        let Some(w) = rl.get(key).filter(|w| w.is_object()) else {
            continue;
        };
        let resets_at = w.get("reset_at").and_then(Value::as_i64).or_else(|| {
            w.get("reset_after_seconds")
                .and_then(Value::as_i64)
                .map(|s| now + s)
        });
        windows.push(Window {
            label: window_label(w.get("limit_window_seconds")?.as_i64()? / 60),
            used_pct: w.get("used_percent")?.as_f64()?,
            resets_at,
        });
    }
    if windows.is_empty() {
        return None;
    }
    Some(Reading {
        plan: v
            .get("plan_type")
            .and_then(Value::as_str)
            .map(str::to_string),
        windows,
        consumed: vec![],
        as_of: now,
    })
}

fn codex_login() -> Option<(String, String)> {
    let base = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".codex")))?;
    let v: Value =
        serde_json::from_str(&std::fs::read_to_string(base.join("auth.json")).ok()?).ok()?;
    let t = v.get("tokens")?;
    Some((
        t.get("access_token")?.as_str()?.to_string(),
        t.get("account_id")?.as_str()?.to_string(),
    ))
}

fn fetch_codex_live() -> Result<Reading, String> {
    let (token, account) = codex_login().ok_or(rd_workbench::lang::t(
        "没有找到 codex 的登录信息",
        "No codex sign-in found",
    ))?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let mut resp = agent
        .get("https://chatgpt.com/backend-api/wham/usage")
        .header("Authorization", &format!("Bearer {token}"))
        .header("chatgpt-account-id", &account)
        .header("Accept", "application/json")
        .header("User-Agent", "codex_cli_rs/0.1.0")
        .header("originator", "codex_cli_rs")
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(code) => rd_workbench::tf!(
                "codex 用量接口返回 {code}",
                "codex usage API returned {code}"
            ),
            other => rd_workbench::tf!(
                "codex 用量接口不可达：{other}",
                "codex usage API unreachable: {other}"
            ),
        })?;
    let body = resp.body_mut().read_to_string().map_err(|e| {
        rd_workbench::tf!(
            "读取 codex 用量失败：{e}",
            "Failed to read codex usage: {e}"
        )
    })?;
    parse_wham_usage(&body, now_secs()).ok_or_else(|| {
        rd_workbench::lang::t(
            "codex 用量接口的返回格式无法识别",
            "Unrecognized codex usage response",
        )
        .to_string()
    })
}

/// 先问接口拿实时数据；不通时退回会话日志（数据停在最近一次用 codex 的时刻）。
fn fetch_codex() -> Result<Option<Reading>, String> {
    match fetch_codex_live() {
        Ok(r) => Ok(Some(r)),
        Err(live) => fetch_codex_logs()
            .map(Some)
            .map_err(|logs| format!("{live}；{logs}")),
    }
}

// ───────────── claude ─────────────

struct ClaudeLogin {
    token: String,
    expires_at: Option<i64>,
    plan: Option<String>,
}

fn parse_claude_login(json: &str) -> Option<ClaudeLogin> {
    let v: Value = serde_json::from_str(json).ok()?;
    let o = v.get("claudeAiOauth")?;
    Some(ClaudeLogin {
        token: o.get("accessToken")?.as_str()?.to_string(),
        expires_at: o
            .get("expiresAt")
            .and_then(Value::as_i64)
            .map(|ms| ms / 1000),
        plan: o
            .get("subscriptionType")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn claude_login() -> Option<ClaudeLogin> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("security")
            .args([
                "find-generic-password",
                "-s",
                "Claude Code-credentials",
                "-w",
            ])
            .output()
            .ok()?;
        if out.status.success() {
            if let Some(l) = parse_claude_login(String::from_utf8_lossy(&out.stdout).trim()) {
                return Some(l);
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        // 新版 Claude Code 可能把凭据放进系统密钥环：文件读不到时试 secret-tool（不弹解锁提示）
        if let Ok(o) = std::process::Command::new("timeout")
            .args([
                "2",
                "secret-tool",
                "lookup",
                "service",
                "Claude Code-credentials",
            ])
            .output()
        {
            if o.status.success() {
                if let Some(l) = parse_claude_login(String::from_utf8_lossy(&o.stdout).trim()) {
                    return Some(l);
                }
            }
        }
    }
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".claude")))?;
    parse_claude_login(&std::fs::read_to_string(dir.join(".credentials.json")).ok()?)
}

/// 解析 Anthropic 用量接口的返回：`five_hour`、`seven_day` 两个窗口。
pub fn parse_claude_usage(body: &str, plan: Option<String>, now: i64) -> Option<Reading> {
    let v: Value = serde_json::from_str(body).ok()?;
    let mut windows = vec![];
    for (key, label) in [("five_hour", "5h"), ("seven_day", "7d")] {
        let Some(w) = v.get(key).filter(|w| w.is_object()) else {
            continue;
        };
        windows.push(Window {
            label: label.to_string(),
            used_pct: w.get("utilization")?.as_f64()?,
            resets_at: w
                .get("resets_at")
                .and_then(Value::as_str)
                .and_then(parse_rfc3339),
        });
    }
    if windows.is_empty() {
        return None;
    }
    Some(Reading {
        plan,
        windows,
        consumed: vec![],
        as_of: now,
    })
}

fn fetch_claude() -> Result<Reading, String> {
    let login = claude_login().ok_or(rd_workbench::lang::t(
        "没有找到 Claude Code 的登录信息",
        "No Claude Code sign-in found",
    ))?;
    let now = now_secs();
    if login.expires_at.is_some_and(|t| t <= now) {
        return Err(rd_workbench::lang::t(
            "Claude 登录令牌已过期，用一次 claude 后会自动恢复",
            "Claude token expired; use claude once to refresh it",
        )
        .into());
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let mut resp = agent
        .get("https://api.anthropic.com/api/oauth/usage")
        .header("Authorization", &format!("Bearer {}", login.token))
        .header("anthropic-beta", "oauth-2025-04-20")
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(code) => rd_workbench::tf!(
                "Claude 用量接口返回 {code}",
                "Claude usage API returned {code}"
            ),
            other => rd_workbench::tf!(
                "Claude 用量接口不可达：{other}",
                "Claude usage API unreachable: {other}"
            ),
        })?;
    let body = resp.body_mut().read_to_string().map_err(|e| {
        rd_workbench::tf!(
            "读取 Claude 用量失败：{e}",
            "Failed to read Claude usage: {e}"
        )
    })?;
    parse_claude_usage(&body, login.plan, now).ok_or_else(|| {
        rd_workbench::lang::t(
            "Claude 用量接口的返回格式无法识别",
            "Unrecognized Claude usage response",
        )
        .to_string()
    })
}

// ───────────── agy ─────────────

pub fn agy_cache_path(cfg_dir: &Path) -> PathBuf {
    cfg_dir.join("agy-quota.json")
}

/// 从 agy 传给状态栏命令的 JSON 里只挑出额度和套餐，生成要落盘的内容；没有 `quota` 时返回 `None`（保留旧文件）。
pub fn extract_agy_cache(stdin_json: &str, now: i64) -> Option<String> {
    let v: Value = serde_json::from_str(stdin_json).ok()?;
    let quota = v.get("quota")?.as_object()?;
    let mut buckets = serde_json::Map::new();
    for (name, b) in quota {
        let Some(f) = b.get("remaining_fraction").and_then(Value::as_f64) else {
            continue;
        };
        let mut o = serde_json::Map::new();
        o.insert("remaining_fraction".into(), f.into());
        if let Some(t) = b.get("reset_time").and_then(Value::as_str) {
            o.insert("reset_time".into(), t.into());
        }
        buckets.insert(name.clone(), o.into());
    }
    if buckets.is_empty() {
        return None;
    }
    let mut out = serde_json::Map::new();
    out.insert("as_of".into(), now.into());
    if let Some(p) = v.get("plan_tier").and_then(Value::as_str) {
        out.insert("plan".into(), p.into());
    }
    out.insert("quota".into(), buckets.into());
    serde_json::to_string(&Value::Object(out)).ok()
}

/// `agy-statusline` 入口：读 stdin、写额度文件，什么都不输出（agy 默认状态栏照常显示）。返回进程退出码。
pub fn agy_statusline_main(cfg_dir: &Path) -> i32 {
    let mut input = String::new();
    if std::io::stdin()
        .take(1 << 20)
        .read_to_string(&mut input)
        .is_err()
    {
        return 0;
    }
    if let Some(cache) = extract_agy_cache(&input, now_secs()) {
        let _ = write_private(&agy_cache_path(cfg_dir), cache.as_bytes());
    }
    0
}

/// 先写临时文件再改名；文件只有本用户可读写。
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, path)
}

/// 把 agy 额度文件的内容变成读数：`gemini-5h` → `gemini 5h`，`weekly` → `7d`；剩余比例换算成已用百分比。
pub fn parse_agy_cache(text: &str) -> Option<Reading> {
    let v: Value = serde_json::from_str(text).ok()?;
    let mut windows: Vec<Window> = v
        .get("quota")?
        .as_object()?
        .iter()
        .filter_map(|(name, b)| {
            Some(Window {
                label: name.replace("weekly", "7d").replace('-', " "),
                used_pct: ((1.0 - b.get("remaining_fraction")?.as_f64()?) * 100.0)
                    .clamp(0.0, 100.0),
                resets_at: b
                    .get("reset_time")
                    .and_then(Value::as_str)
                    .and_then(parse_rfc3339),
            })
        })
        .collect();
    if windows.is_empty() {
        return None;
    }
    windows.sort_by(|a, b| a.label.cmp(&b.label));
    Some(Reading {
        plan: v.get("plan").and_then(Value::as_str).map(str::to_string),
        windows,
        consumed: vec![],
        as_of: v.get("as_of")?.as_i64()?,
    })
}

fn fetch_agy(cfg_dir: &Path) -> Result<Option<Reading>, String> {
    let path = agy_cache_path(cfg_dir);
    let Ok(text) = std::fs::read_to_string(&path) else {
        // 没启用状态栏桥接就不显示；启用了但 agy 还没跑过则提示
        return if agy_bridge_state(&agy_settings_path(), &agy_script_path()) == AgyBridge::Enabled {
            Err(rd_workbench::lang::t(
                "还没有数据，打开一次 agy 会话后出现",
                "No data yet; open an agy session once",
            )
            .into())
        } else {
            Ok(None)
        };
    };
    parse_agy_cache(&text).map(Some).ok_or_else(|| {
        rd_workbench::lang::t("agy 额度文件无法识别", "Unrecognized agy quota file").to_string()
    })
}

// ───────────── agy 状态栏桥接（设置里的开关） ─────────────

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AgyBridge {
    /// 没装 agy，或当前系统不支持
    Unavailable,
    Disabled,
    Enabled,
    /// agy 里已经有用户自己的状态栏命令，不覆盖
    Custom,
}

fn agy_dir() -> PathBuf {
    home()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".gemini/antigravity-cli")
}

pub fn agy_settings_path() -> PathBuf {
    agy_dir().join("settings.json")
}

/// 状态栏命令的小脚本放在 agy 自己的目录里；Windows 直接写可执行文件路径，不需要脚本。
pub fn agy_script_path() -> PathBuf {
    agy_dir().join(if cfg!(windows) {
        "rustdev-statusline.cmd"
    } else {
        "rustdev-statusline.sh"
    })
}

/// 规范化 statusLine 命令用于比较（大小写、引号、多余空白）。
fn normalize_status_command(s: &str) -> String {
    s.trim()
        .trim_matches('"')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// Windows 上期望写入的 statusLine 命令：直接调用当前可执行文件的 `--agy-statusline`。
fn windows_status_command() -> Option<String> {
    std::env::current_exe()
        .ok()
        .map(|exe| format!("\"{}\" --agy-statusline", exe.display()))
}

/// `cmd` 是否就是本程序为 agy 写入的状态栏命令。纯函数，跨平台可测。
pub fn status_command_matches(
    cmd: &str,
    script: &Path,
    windows_expected: Option<&str>,
    windows: bool,
) -> bool {
    let got = normalize_status_command(cmd);
    if !windows {
        return cmd == script.to_string_lossy();
    }
    let script_text = normalize_status_command(&script.to_string_lossy());
    let exe_text = windows_expected.map(normalize_status_command);
    got == script_text || exe_text.as_deref().is_some_and(|e| e == got)
}

pub fn agy_backup_path(cfg_dir: &Path) -> PathBuf {
    cfg_dir.join("agy-statusline-backup.json")
}

fn read_agy_settings(settings: &Path) -> Result<serde_json::Map<String, Value>, String> {
    match std::fs::read_to_string(settings) {
        Ok(t) => match serde_json::from_str::<Value>(&t) {
            Ok(Value::Object(m)) => Ok(m),
            _ => Err(rd_workbench::lang::t(
                "agy 的 settings.json 不是合法的 JSON 对象，没有改动",
                "agy's settings.json is not a valid JSON object; left unchanged",
            )
            .into()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(serde_json::Map::new()),
        Err(e) => Err(rd_workbench::tf!(
            "读取 agy 设置失败：{e}",
            "Failed to read agy settings: {e}"
        )),
    }
}

fn write_agy_settings(settings: &Path, m: serde_json::Map<String, Value>) -> Result<(), String> {
    let mut text = serde_json::to_string_pretty(&Value::Object(m)).map_err(|e| e.to_string())?;
    text.push('\n');
    write_private(settings, text.as_bytes()).map_err(|e| {
        rd_workbench::tf!(
            "写入 agy 设置失败：{e}",
            "Failed to write agy settings: {e}"
        )
    })
}

pub fn agy_bridge_state(settings: &Path, script: &Path) -> AgyBridge {
    if !settings.parent().is_some_and(Path::is_dir) {
        return AgyBridge::Unavailable;
    }
    let Ok(m) = read_agy_settings(settings) else {
        return AgyBridge::Unavailable;
    };
    let expected = if cfg!(windows) {
        windows_status_command()
    } else {
        None
    };
    match m
        .get("statusLine")
        .and_then(|s| s.get("command"))
        .and_then(Value::as_str)
        .filter(|c| !c.trim().is_empty())
    {
        None => AgyBridge::Disabled,
        Some(c) if status_command_matches(c, script, expected.as_deref(), cfg!(windows)) => {
            AgyBridge::Enabled
        }
        Some(_) => AgyBridge::Custom,
    }
}

/// 启用：备份原来的 `statusLine`，写出脚本，把 `statusLine` 指向它（保留 agy 自己的默认状态栏）。
pub fn agy_bridge_enable(
    settings: &Path,
    script: &Path,
    exe: &Path,
    backup: &Path,
) -> Result<(), String> {
    match agy_bridge_state(settings, script) {
        AgyBridge::Unavailable => {
            return Err(rd_workbench::lang::t(
                "没有找到 agy，或当前系统不支持",
                "agy not found, or unsupported on this system",
            )
            .into())
        }
        AgyBridge::Custom => {
            return Err(rd_workbench::lang::t(
                "agy 里已经有自定义状态栏，为避免覆盖没有启用",
                "agy already has a custom status line; not enabled to avoid overwriting it",
            )
            .into())
        }
        AgyBridge::Enabled => return Ok(()),
        AgyBridge::Disabled => {}
    }
    let mut m = read_agy_settings(settings)?;
    let original = m.get("statusLine").cloned().unwrap_or(Value::Null);
    write_private(
        backup,
        serde_json::to_string(&original)
            .map_err(|e| e.to_string())?
            .as_bytes(),
    )
    .map_err(|e| rd_workbench::tf!("保存备份失败：{e}", "Failed to save the backup: {e}"))?;
    let command = if cfg!(windows) {
        let Some(cmd) = windows_status_command() else {
            return Err(rd_workbench::lang::t(
                "无法确定当前程序路径",
                "Cannot determine the program path",
            )
            .into());
        };
        cmd
    } else {
        let exe_quoted = exe.to_string_lossy().replace('\'', "'\\''");
        write_private(
            script,
            format!("#!/bin/sh\nexec '{exe_quoted}' --agy-statusline\n").as_bytes(),
        )
        .map_err(|e| rd_workbench::tf!("写入脚本失败：{e}", "Failed to write the script: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| e.to_string())?;
        }
        script.to_string_lossy().into_owned()
    };
    m.insert("statusLine".into(), serde_json::json!({ "type": "command", "command": command, "enabled": true, "stack_with_default": true }));
    write_agy_settings(settings, m)
}

/// 关闭：把 `statusLine` 还原成启用前的样子，删除脚本和备份（不删已采集的额度文件）。
pub fn agy_bridge_disable(settings: &Path, script: &Path, backup: &Path) -> Result<(), String> {
    if agy_bridge_state(settings, script) != AgyBridge::Enabled {
        return Ok(());
    }
    let original: Value = std::fs::read_to_string(backup)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    let mut m = read_agy_settings(settings)?;
    if original.is_null() {
        m.remove("statusLine");
    } else {
        m.insert("statusLine".into(), original);
    }
    write_agy_settings(settings, m)?;
    let _ = std::fs::remove_file(script);
    let _ = std::fs::remove_file(backup);
    Ok(())
}

// ───────────── codebuddy ─────────────

fn codebuddy_project_dirs() -> Vec<PathBuf> {
    let Some(h) = home() else { return vec![] };
    [".codebuddy/projects", ".codebuddycn/projects"]
        .iter()
        .map(|d| h.join(d))
        .filter(|d| d.is_dir())
        .collect()
}

/// 汇总会话记录（`*.jsonl`）里每次请求的 `providerData.rawUsage.credit`：近 24 小时、近 7 天。
pub fn sum_codebuddy_credits(project_dirs: &[PathBuf], now: i64) -> (f64, f64) {
    let (mut day, mut week) = (0.0, 0.0);
    let cutoff = now - 7 * 86400;
    for root in project_dirs {
        for proj in std::fs::read_dir(root).into_iter().flatten().flatten() {
            for f in std::fs::read_dir(proj.path())
                .into_iter()
                .flatten()
                .flatten()
            {
                let path = f.path();
                if path.extension().is_none_or(|x| x != "jsonl") {
                    continue;
                }
                // 7 天内没改过的文件不可能有 7 天内的记录
                let fresh = f
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .is_some_and(|d| d.as_secs() as i64 >= cutoff);
                if !fresh {
                    continue;
                }
                let Ok(file) = std::fs::File::open(&path) else {
                    continue;
                };
                for line in
                    std::io::BufRead::lines(std::io::BufReader::new(file)).map_while(Result::ok)
                {
                    if !line.contains("\"credit\"") {
                        continue;
                    }
                    let Ok(v) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    let (Some(c), Some(ts)) = (
                        v.pointer("/providerData/rawUsage/credit")
                            .and_then(Value::as_f64),
                        v.get("timestamp").and_then(Value::as_i64),
                    ) else {
                        continue;
                    };
                    let ts = ts / 1000;
                    if ts >= cutoff {
                        week += c;
                    }
                    if ts >= now - 86400 {
                        day += c;
                    }
                }
            }
        }
    }
    (day, week)
}

fn fetch_codebuddy() -> Result<Option<Reading>, String> {
    let dirs = codebuddy_project_dirs();
    if dirs.is_empty() {
        return Ok(None);
    }
    let now = now_secs();
    let (day, week) = sum_codebuddy_credits(&dirs, now);
    if week <= 0.0 {
        return Ok(None);
    }
    Ok(Some(Reading {
        plan: None,
        windows: vec![],
        consumed: vec![("24h".into(), day), ("7d".into(), week)],
        as_of: now,
    }))
}

// ───────────── 状态栏显示 ─────────────

/// 状态栏里一个窗口的一小段：`5h 43%`。
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    /// 窗口名：`5h`、`7d`、`24h`
    pub label: String,
    /// 已用百分比（`43%`）、codebuddy 的消耗量（`232`），读不到是 `—`
    pub value: String,
    /// 已用比例 0..1，用来画底色进度；没有上限可比时为 `None`
    pub fill: Option<f32>,
    /// 0 正常，1 偏高（≥70%），2 将尽（≥90%）
    pub level: u8,
}

pub struct Display {
    /// 工具名：`claude`
    pub name: String,
    /// 最近一次刷新失败：数据可能是旧的（界面在名字前画一个警告点）
    pub stale: bool,
    /// 每个窗口一段（5 小时、每周……），不合并
    pub segments: Vec<Segment>,
    pub tooltip: String,
}

/// 窗口名取最后一个词：`gemini 5h` → `5h`，同名的窗口合成一段，取其中最紧的。
fn segment_label(label: &str) -> &str {
    label.rsplit(' ').next().unwrap_or(label)
}

/// 把一个工具的额度整理成状态栏分段和悬停详情；还没读过也没出错时返回 `None`（不占位）。
pub fn display(q: &ToolQuota, now: i64, cjk: bool) -> Option<Display> {
    let Some(r) = &q.reading else {
        return q.error.as_ref().map(|e| Display {
            name: q.tool.to_string(),
            stale: true,
            segments: vec![Segment {
                label: String::new(),
                value: "—".into(),
                fill: None,
                level: 0,
            }],
            tooltip: format!("{}：{e}", q.tool),
        });
    };
    let mut tip = vec![match &r.plan {
        Some(p) => format!("{}（{p}）", q.tool),
        None => q.tool.to_string(),
    }];
    let amount = |v: f64| {
        if v < 100.0 {
            format!("{v:.1}")
        } else {
            format!("{v:.0}")
        }
    };
    let mut segments: Vec<Segment> = vec![];
    for (label, v) in &r.consumed {
        segments.push(Segment {
            label: label.clone(),
            value: amount(*v),
            fill: None,
            level: 0,
        });
        tip.push(if cjk {
            format!("{label}：已消耗 {} 积分", amount(*v))
        } else {
            format!("{label}: {} credits used", amount(*v))
        });
    }
    if !r.consumed.is_empty() {
        tip.push(if cjk {
            "这是本机会话记录累计的消耗，不是剩余余额".into()
        } else {
            "Sum of credits used in local session logs, not the remaining balance".to_string()
        });
    }
    for w in &r.windows {
        let live = w.resets_at.is_none_or(|t| t > now);
        let label = segment_label(&w.label).to_string();
        if live {
            // 先取整再判等级：显示成 90% 的就按 90% 的颜色，不会出现“89.6% 显示 90% 却还是黄色”
            let shown = w.used_pct.round();
            let level = if shown >= 90.0 {
                2
            } else if shown >= 70.0 {
                1
            } else {
                0
            };
            let (value, fill) = (
                format!("{}%", shown as i64),
                Some((w.used_pct / 100.0).clamp(0.0, 1.0) as f32),
            );
            match segments.iter_mut().find(|s| s.label == label) {
                Some(s) if s.fill.is_some_and(|f| f >= fill.unwrap_or(0.0)) => {}
                Some(s) => {
                    *s = Segment {
                        label,
                        value,
                        fill,
                        level,
                    }
                }
                None => segments.push(Segment {
                    label,
                    value,
                    fill,
                    level,
                }),
            }
            let reset = w.resets_at.and_then(|t| remaining_text(t, now, cjk));
            tip.push(match (reset, cjk) {
                (Some(r), true) => format!(
                    "{}：已用 {}%，{r}后重置",
                    w.label,
                    w.used_pct.round() as i64
                ),
                (Some(r), false) => format!(
                    "{}: {}% used, resets in {r}",
                    w.label,
                    w.used_pct.round() as i64
                ),
                (None, true) => format!("{}：已用 {}%", w.label, w.used_pct.round() as i64),
                (None, false) => format!("{}: {}% used", w.label, w.used_pct.round() as i64),
            });
        } else {
            if !segments.iter().any(|s| s.label == label) {
                segments.push(Segment {
                    label,
                    value: "—".into(),
                    fill: None,
                    level: 0,
                });
            }
            tip.push(if cjk {
                format!("{}：窗口已重置，用一次 {} 后刷新", w.label, q.tool)
            } else {
                format!("{}: window reset, use {} once to refresh", w.label, q.tool)
            });
        }
    }
    let age = if now - r.as_of < 60 {
        if cjk {
            "刚刚".to_string()
        } else {
            "just now".to_string()
        }
    } else {
        remaining_text(now, r.as_of, cjk)
            .map(|t| {
                if cjk {
                    format!("{t}前")
                } else {
                    format!("{t} ago")
                }
            })
            .unwrap_or_default()
    };
    tip.push(if cjk {
        format!("数据时间：{age}")
    } else {
        format!("As of: {age}")
    });
    if let Some(e) = &q.error {
        tip.push(if cjk {
            format!("最近一次刷新失败：{e}")
        } else {
            format!("Last refresh failed: {e}")
        });
    }
    if segments.is_empty() {
        segments.push(Segment {
            label: String::new(),
            value: "—".into(),
            fill: None,
            level: 0,
        });
    }
    Some(Display {
        name: q.tool.to_string(),
        stale: q.error.is_some(),
        segments,
        tooltip: tip.join("\n"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_matches_known_unix_times() {
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(
            parse_rfc3339("2026-12-16T08:59:59.783823+00:00"),
            Some(1_797_411_599)
        );
        assert_eq!(
            parse_rfc3339("2026-12-16T10:00:00+01:00"),
            Some(1_797_411_600)
        );
        assert_eq!(
            parse_rfc3339("2026-12-15T15:26:23.058Z"),
            Some(1_797_348_383)
        );
        assert_eq!(parse_rfc3339("garbage"), None);
    }

    #[test]
    fn window_labels_and_remaining_text() {
        assert_eq!(window_label(300), "5h");
        assert_eq!(window_label(10080), "7d");
        assert_eq!(window_label(45), "45m");
        assert_eq!(
            remaining_text(1000 + 2 * 3600 + 15 * 60, 1000, true).as_deref(),
            Some("2 小时 15 分")
        );
        assert_eq!(
            remaining_text(1000 + 3 * 86400 + 4 * 3600, 1000, true).as_deref(),
            Some("3 天 4 小时")
        );
        assert_eq!(
            remaining_text(1000 + 90, 1000, false).as_deref(),
            Some("1 min")
        );
        assert_eq!(remaining_text(1000, 1000, true), None);
    }

    #[test]
    fn codex_rate_limits_line_is_parsed_and_null_is_skipped() {
        let line = r#"{"timestamp":"2026-12-15T15:26:23.058Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"limit_id":"codex","primary":{"used_percent":21.0,"window_minutes":300,"resets_at":1797361798},"secondary":{"used_percent":41.0,"window_minutes":10080,"resets_at":1797656332},"plan_type":"plus"}}}"#;
        let r = parse_codex_line(line).unwrap();
        assert_eq!(r.plan.as_deref(), Some("plus"));
        assert_eq!(r.windows.len(), 2);
        assert_eq!(
            (
                r.windows[0].label.as_str(),
                r.windows[0].used_pct,
                r.windows[0].resets_at
            ),
            ("5h", 21.0, Some(1797361798))
        );
        assert_eq!(r.windows[1].label, "7d");
        assert_eq!(r.as_of, 1_797_348_383);
        let none = r#"{"timestamp":"2026-12-15T15:26:23.058Z","payload":{"type":"token_count","rate_limits":null}}"#;
        assert!(parse_codex_line(none).is_none());
        assert!(parse_codex_line("not json").is_none());
    }

    #[test]
    fn claude_usage_keeps_the_two_windows_and_ignores_null_ones() {
        let body = r#"{"five_hour":{"utilization":28.0,"resets_at":"2026-12-16T08:59:59.783823+00:00"},"seven_day":{"utilization":53.0,"resets_at":"2026-12-17T00:59:59+00:00"},"seven_day_opus":null}"#;
        let r = parse_claude_usage(body, Some("pro".into()), 5).unwrap();
        assert_eq!(r.windows.len(), 2);
        assert_eq!(
            (r.windows[0].label.as_str(), r.windows[0].used_pct),
            ("5h", 28.0)
        );
        assert_eq!(r.windows[1].resets_at, Some(1_797_469_199));
        assert_eq!((r.plan.as_deref(), r.as_of), (Some("pro"), 5));
        assert!(parse_claude_usage(r#"{"five_hour":null}"#, None, 0).is_none());
    }

    #[test]
    fn display_shows_windows_levels_and_marks_reset_windows() {
        let reading = Reading {
            plan: Some("plus".into()),
            windows: vec![
                Window {
                    label: "5h".into(),
                    used_pct: 92.4,
                    resets_at: Some(1000 + 3600),
                },
                Window {
                    label: "7d".into(),
                    used_pct: 41.0,
                    resets_at: Some(900),
                },
            ],
            consumed: vec![],
            as_of: 1000 - 300,
        };
        let q = ToolQuota {
            tool: "codex",
            reading: Some(reading),
            error: Some("boom".into()),
        };
        let d = display(&q, 1000, true).unwrap();
        assert_eq!(d.name, "codex");
        assert_eq!(
            d.segments.len(),
            2,
            "5 小时和每周都要显示：{:?}",
            d.segments
        );
        assert_eq!(
            (
                d.segments[0].label.as_str(),
                d.segments[0].value.as_str(),
                d.segments[0].level
            ),
            ("5h", "92%", 2)
        );
        assert!(
            d.segments[0].fill.is_some_and(|f| (f - 0.924).abs() < 1e-3),
            "{:?}",
            d.segments[0].fill
        );
        assert_eq!(
            (
                d.segments[1].label.as_str(),
                d.segments[1].value.as_str(),
                d.segments[1].fill
            ),
            ("7d", "—", None)
        );
        assert!(
            d.tooltip.contains("5h：已用 92%，1 小时 0 分后重置"),
            "{}",
            d.tooltip
        );
        assert!(d.tooltip.contains("7d：窗口已重置"), "{}", d.tooltip);
        assert!(
            d.tooltip.contains("数据时间：5 分前") && d.tooltip.contains("最近一次刷新失败：boom"),
            "{}",
            d.tooltip
        );
        let failed = ToolQuota {
            tool: "claude",
            reading: None,
            error: Some("令牌已过期".into()),
        };
        let d = display(&failed, 1000, true).unwrap();
        assert_eq!(
            (
                d.name.as_str(),
                d.segments[0].value.as_str(),
                d.segments[0].fill
            ),
            ("claude", "—", None)
        );
        assert!(display(
            &ToolQuota {
                tool: "claude",
                reading: None,
                error: None
            },
            1000,
            true
        )
        .is_none());
    }

    #[test]
    fn claude_login_json_is_read_without_exposing_more_than_needed() {
        let l = parse_claude_login(r#"{"claudeAiOauth":{"accessToken":"tok","refreshToken":"r","expiresAt":1797420965948,"subscriptionType":"pro"}}"#).unwrap();
        assert_eq!(
            (l.token.as_str(), l.expires_at, l.plan.as_deref()),
            ("tok", Some(1_797_420_965), Some("pro"))
        );
        assert!(parse_claude_login("{}").is_none());
    }

    #[test]
    fn rollouts_are_found_newest_first_and_the_tail_skips_the_cut_line() {
        let root = std::env::temp_dir().join(format!("rd-quota-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let old = root.join("2026/12/14");
        let new = root.join("2026/12/15");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(old.join("a.jsonl"), "x\n").unwrap();
        std::fs::write(new.join("b.jsonl"), "y\n").unwrap();
        let found = recent_rollouts(&root, 6);
        assert_eq!(found.len(), 2);
        assert!(found[0].ends_with("2026/12/15/b.jsonl"), "{found:?}");
        let long = root.join("long.txt");
        std::fs::write(&long, "AAAAAAAAAA\nline2\nline3\n").unwrap();
        assert_eq!(read_tail(&long, 12).as_deref(), Some("line3\n"));
        assert_eq!(
            read_tail(&long, 1000).as_deref(),
            Some("AAAAAAAAAA\nline2\nline3\n")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn wham_usage_gives_both_windows_with_reset_times() {
        let body = r#"{"plan_type":"plus","rate_limit":{"primary_window":{"used_percent":10,"limit_window_seconds":18000,"reset_after_seconds":4590,"reset_at":1797415137},"secondary_window":{"used_percent":48,"limit_window_seconds":604800,"reset_after_seconds":245786}},"credits":{"balance":"0"}}"#;
        let r = parse_wham_usage(body, 1000).unwrap();
        assert_eq!(r.plan.as_deref(), Some("plus"));
        assert_eq!(
            (
                r.windows[0].label.as_str(),
                r.windows[0].used_pct,
                r.windows[0].resets_at
            ),
            ("5h", 10.0, Some(1797415137))
        );
        assert_eq!(
            (r.windows[1].label.as_str(), r.windows[1].resets_at),
            ("7d", Some(1000 + 245786))
        );
        assert!(parse_wham_usage(r#"{"rate_limit":{}}"#, 0).is_none());
    }

    #[test]
    fn agy_cache_keeps_only_quota_and_plan_never_email_or_paths() {
        let stdin = r#"{"cwd":"/Users/x/secret","email":"a@b.c","conversation_title":"t","plan_tier":"Google AI Pro","quota":{"gemini-5h":{"remaining_fraction":0.8,"reset_time":"2026-12-16T11:26:27Z","reset_in_seconds":10128},"gemini-weekly":{"remaining_fraction":0.42,"reset_time":"2026-12-21T02:04:52Z"},"bad":{"x":1}}}"#;
        let cache = extract_agy_cache(stdin, 77).unwrap();
        assert!(
            !cache.contains("a@b.c")
                && !cache.contains("secret")
                && !cache.contains("reset_in_seconds"),
            "{cache}"
        );
        let r = parse_agy_cache(&cache).unwrap();
        assert_eq!((r.plan.as_deref(), r.as_of), (Some("Google AI Pro"), 77));
        assert_eq!(r.windows.len(), 2);
        assert_eq!(r.windows[0].label, "gemini 5h");
        assert!((r.windows[0].used_pct - 20.0).abs() < 1e-9);
        assert_eq!(r.windows[1].label, "gemini 7d");
        assert!((r.windows[1].used_pct - 58.0).abs() < 1e-9);
        assert!(extract_agy_cache(r#"{"cwd":"/x"}"#, 1).is_none());
        assert!(extract_agy_cache("not json", 1).is_none());
    }

    #[test]
    fn status_command_matching_handles_windows_and_unix_forms() {
        let script = Path::new(r"C:\Users\me\.gemini\antigravity-cli\rustdev-statusline.cmd");
        let expected = r#""C:\Program Files\RustDev\rd-host-ui.exe" --agy-statusline"#;
        assert!(status_command_matches(
            expected,
            script,
            Some(expected),
            true
        ));
        assert!(status_command_matches(
            r#""c:\program files\rustdev\rd-host-ui.exe"  --agy-statusline"#,
            script,
            Some(expected),
            true
        ));
        assert!(status_command_matches(
            &script.to_string_lossy(),
            script,
            Some(expected),
            true
        ));
        assert!(!status_command_matches(
            r#""C:\other\tool.exe" --x"#,
            script,
            Some(expected),
            true
        ));
        let uscript = Path::new("/tmp/rustdev-statusline.sh");
        assert!(status_command_matches(
            "/tmp/rustdev-statusline.sh",
            uscript,
            None,
            false
        ));
        assert!(!status_command_matches(
            "/tmp/other.sh",
            uscript,
            None,
            false
        ));
    }

    #[cfg(unix)]
    #[test]
    fn agy_bridge_enable_and_disable_restore_the_original_statusline() {
        let root = std::env::temp_dir().join(format!("rd-agy-bridge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let (settings, script, backup) = (
            root.join("settings.json"),
            root.join("rustdev-statusline.sh"),
            root.join("backup.json"),
        );
        let original = r#"{"copyOnSelect":false,"model":"m","statusLine":{"command":"","enabled":true,"type":""},"trustedWorkspaces":["/a"]}"#;
        std::fs::write(&settings, original).unwrap();
        assert_eq!(agy_bridge_state(&settings, &script), AgyBridge::Disabled);
        let exe = Path::new("/Applications/RustDev Host.app/it's/rd-host-ui");
        agy_bridge_enable(&settings, &script, exe, &backup).unwrap();
        assert_eq!(agy_bridge_state(&settings, &script), AgyBridge::Enabled);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(
            v["statusLine"]["command"],
            script.to_string_lossy().as_ref()
        );
        assert_eq!(v["statusLine"]["stack_with_default"], true);
        assert_eq!(
            (
                v["model"].as_str(),
                v["copyOnSelect"].as_bool(),
                v["trustedWorkspaces"][0].as_str()
            ),
            (Some("m"), Some(false), Some("/a"))
        );
        let sh = std::fs::read_to_string(&script).unwrap();
        assert!(
            sh.contains(
                r#"exec '/Applications/RustDev Host.app/it'\''s/rd-host-ui' --agy-statusline"#
            ),
            "{sh}"
        );
        agy_bridge_disable(&settings, &script, &backup).unwrap();
        assert_eq!(agy_bridge_state(&settings, &script), AgyBridge::Disabled);
        let after: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(after, serde_json::from_str::<Value>(original).unwrap());
        assert!(!script.exists() && !backup.exists());
        // 用户自己已有状态栏命令：不覆盖
        std::fs::write(
            &settings,
            r#"{"statusLine":{"type":"command","command":"/me/mine.sh"}}"#,
        )
        .unwrap();
        assert_eq!(agy_bridge_state(&settings, &script), AgyBridge::Custom);
        assert!(agy_bridge_enable(&settings, &script, exe, &backup).is_err());
        assert!(std::fs::read_to_string(&settings)
            .unwrap()
            .contains("/me/mine.sh"));
        // 原来根本没有 statusLine：关闭后也不留下这一项
        std::fs::write(&settings, r#"{"model":"m"}"#).unwrap();
        agy_bridge_enable(&settings, &script, exe, &backup).unwrap();
        agy_bridge_disable(&settings, &script, &backup).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&std::fs::read_to_string(&settings).unwrap()).unwrap(),
            serde_json::json!({"model":"m"})
        );
        assert_eq!(
            agy_bridge_state(&root.join("missing-dir/settings.json"), &script),
            AgyBridge::Unavailable
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn codebuddy_credits_are_summed_per_window_from_session_logs() {
        let root = std::env::temp_dir().join(format!("rd-cb-credits-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj = root.join("Users-x-proj");
        std::fs::create_dir_all(&proj).unwrap();
        let now = now_secs();
        let line = |ms: i64, c: f64| {
            format!(r#"{{"timestamp":{ms},"providerData":{{"rawUsage":{{"credit":{c}}}}}}}"#)
        };
        let body = [
            line((now - 3600) * 1000, 1.5),
            line((now - 3 * 86400) * 1000, 10.0),
            line((now - 9 * 86400) * 1000, 100.0),
            r#"{"timestamp":1,"note":"no credit here"}"#.to_string(),
            "not json \"credit\"".to_string(),
        ]
        .join("\n");
        std::fs::write(proj.join("a.jsonl"), body).unwrap();
        std::fs::write(proj.join("ignored.txt"), line((now - 10) * 1000, 999.0)).unwrap();
        let (day, week) = sum_codebuddy_credits(std::slice::from_ref(&root), now);
        assert!(
            (day - 1.5).abs() < 1e-9 && (week - 11.5).abs() < 1e-9,
            "day={day} week={week}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn display_of_consumption_is_labeled_as_used_not_remaining() {
        let q = ToolQuota {
            tool: "codebuddy",
            reading: Some(Reading {
                plan: None,
                windows: vec![],
                consumed: vec![("24h".into(), 18.72), ("7d".into(), 2124.6)],
                as_of: 100,
            }),
            error: None,
        };
        let d = display(&q, 100, true).unwrap();
        assert_eq!(
            d.segments
                .iter()
                .map(|s| (s.label.as_str(), s.value.as_str()))
                .collect::<Vec<_>>(),
            vec![("24h", "18.7"), ("7d", "2125")]
        );
        assert!(d.tooltip.contains("不是剩余余额"), "{}", d.tooltip);
    }

    #[test]
    fn display_merges_same_named_windows_keeping_the_tightest() {
        let w = |label: &str, used: f64| Window {
            label: label.into(),
            used_pct: used,
            resets_at: Some(9999),
        };
        let q = ToolQuota {
            tool: "agy",
            reading: Some(Reading {
                plan: None,
                windows: vec![
                    w("3p 5h", 0.0),
                    w("3p 7d", 43.0),
                    w("gemini 5h", 19.0),
                    w("gemini 7d", 58.0),
                ],
                consumed: vec![],
                as_of: 0,
            }),
            error: None,
        };
        let d = display(&q, 100, true).unwrap();
        assert_eq!(
            d.segments
                .iter()
                .map(|s| (s.label.as_str(), s.value.as_str()))
                .collect::<Vec<_>>(),
            vec![("5h", "19%"), ("7d", "58%")]
        );
        assert!(
            d.tooltip.contains("3p 7d：已用 43%") && d.tooltip.contains("gemini 5h：已用 19%"),
            "{}",
            d.tooltip
        );
    }

    #[test]
    fn alert_level_follows_the_rounded_number_and_tiny_ages_read_naturally() {
        let w = |used: f64| Window {
            label: "5h".into(),
            used_pct: used,
            resets_at: Some(9999),
        };
        let mk = |used: f64, as_of: i64, error: Option<&str>| ToolQuota {
            tool: "claude",
            reading: Some(Reading {
                plan: None,
                windows: vec![w(used)],
                consumed: vec![],
                as_of,
            }),
            error: error.map(str::to_string),
        };
        // 89.6% 显示成 90%，就按 90% 的等级（红）
        let d = display(&mk(89.6, 100, None), 100, true).unwrap();
        assert_eq!(
            (d.segments[0].value.as_str(), d.segments[0].level),
            ("90%", 2)
        );
        let d = display(&mk(69.5, 100, None), 100, true).unwrap();
        assert_eq!(
            (d.segments[0].value.as_str(), d.segments[0].level),
            ("70%", 1)
        );
        assert_eq!(
            display(&mk(69.4, 100, None), 100, true).unwrap().segments[0].level,
            0
        );
        // 刚读到：刚刚；半分钟前也是刚刚，不是“0 分前”
        assert!(display(&mk(10.0, 100, None), 100, true)
            .unwrap()
            .tooltip
            .contains("数据时间：刚刚"));
        assert!(display(&mk(10.0, 70, None), 100, true)
            .unwrap()
            .tooltip
            .contains("数据时间：刚刚"));
        assert!(display(&mk(10.0, 10, None), 100, true)
            .unwrap()
            .tooltip
            .contains("数据时间：1 分前"));
        assert_eq!(
            remaining_text(1030, 1000, true).as_deref(),
            Some("不到 1 分")
        );
        // 刷新失败：标记为过期（界面画警告点）；正常的不标
        assert!(
            display(&mk(10.0, 100, Some("令牌过期")), 100, true)
                .unwrap()
                .stale
        );
        assert!(!display(&mk(10.0, 100, None), 100, true).unwrap().stale);
    }
}
