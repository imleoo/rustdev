//! 读 AI CLI 自己报告的状态，比按终端输出猜准。读不到时 [`Session::needs_attention`] 照旧按输出判断。
//!
//! - agy：状态栏脚本收到的 JSON 带 `agent_state`，写进本会话的状态文件（路径经环境变量传给子进程）。
//! - codebuddy：启动时用 `--settings` 挂上 hook（不改用户的配置文件），hook 写同一个状态文件。
//! - codex：会话日志里的 `task_started` / `task_complete`。日志里没有“等你确认”，所以运行中仍按输出判断。

use crate::session::{Session, SessionManager};
use std::{
    collections::HashMap,
    io::{BufRead, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, UNIX_EPOCH},
};

/// 会话里的进程从这个环境变量知道把状态写到哪。
pub const STATE_FILE_ENV: &str = "RUSTDEV_STATE_FILE";

/// 日志首行（含整段系统提示）的读取上限。
const MAX_META_LINE: u64 = 1024 * 1024;
const TAIL: u64 = 256 * 1024;
/// 多久重新找一次 codex 的日志文件。
const RESCAN: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentState {
    /// 工具明确在干活：不按输出猜
    Busy,
    /// 一轮开始了，但它可能停在确认框上（日志里看不出来）：仍按输出判断
    Active,
    /// 停下来等人
    Waiting,
}

/// 本用户自己的目录，不用公共的临时目录。
pub fn state_file(session: u64) -> Option<PathBuf> {
    crate::home_dir().map(|h| {
        h.join(".rustdev/state")
            .join(format!("{}-{session}", std::process::id()))
    })
}

fn agy_word(statusline: &str) -> Option<&'static str> {
    let v: serde_json::Value = serde_json::from_str(statusline).ok()?;
    if v.get("tool_confirmation_pending")
        .and_then(|x| x.as_bool())
        .unwrap_or(false)
    {
        return Some("waiting");
    }
    match v.get("agent_state")?.as_str()? {
        "idle" | "error" => Some("waiting"),
        "working" | "tool_use" | "reviewing" => Some("busy"),
        // 启动与登录阶段不算一轮，免得一打开就提醒
        _ => None,
    }
}

/// agy 状态栏进程调用：状态变了才写，文件修改时间就是变化时刻。
pub fn record_agy(statusline: &str, file: &Path) {
    let Some(word) = agy_word(statusline) else {
        return;
    };
    if std::fs::read_to_string(file).is_ok_and(|old| old == word) {
        return;
    }
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, word);
}

/// 状态变了才写，和 [`record_agy`] 一样让修改时间就是变化时刻。
fn hook_command(word: &str) -> String {
    format!(
        r#"f="${STATE_FILE_ENV}"; [ -z "$f" ] || [ "$(cat "$f" 2>/dev/null)" = {word} ] || printf {word} > "$f""#
    )
}

/// 传给 codebuddy `--settings` 的 hook 配置。运行中记 `active`：
/// hook 万一没触发，仍有按输出判断兜底。
fn codebuddy_settings() -> String {
    let hook = |command: String| serde_json::json!([{ "hooks": [{ "type": "command", "command": command }] }]);
    // 登录成功之类的通知不算，只认确认框
    let asks = format!(
        r#"grep -q '"notification_type" *: *"permission_prompt"' || exit 0; {}"#,
        hook_command("waiting")
    );
    serde_json::json!({ "hooks": {
        "UserPromptSubmit": hook(hook_command("active")),
        "PostToolUse": hook(hook_command("active")),
        "Stop": hook(hook_command("waiting")),
        "Notification": hook(asks),
    }})
    .to_string()
}

/// 启动 codebuddy 时要多带的参数。用户自己配了 `--settings`、或不是直接启动它（经脚本包装）时不加。
/// Windows 上 hook 用什么 shell 执行没有核实过，先不接。
pub(crate) fn extra_args(program: &str, args: &[String], state_file: &Path) -> Vec<String> {
    let codebuddy = Path::new(program)
        .file_stem()
        .is_some_and(|n| n == "codebuddy");
    if cfg!(windows) || !codebuddy || args.iter().any(|a| a.starts_with("--settings")) {
        return Vec::new();
    }
    if let Some(dir) = state_file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    vec!["--settings".into(), codebuddy_settings()]
}

fn mtime_nanos(path: &Path) -> Option<u128> {
    let t = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(t.duration_since(UNIX_EPOCH).ok()?.as_nanos())
}

fn read_state_file(file: &Path) -> Option<(AgentState, u64)> {
    let state = match std::fs::read_to_string(file).ok()?.as_str() {
        "busy" => AgentState::Busy,
        "active" => AgentState::Active,
        "waiting" => AgentState::Waiting,
        _ => return None,
    };
    Some((state, mtime_nanos(file)? as u64))
}

/// 首行是终端里开的、非子代理的会话，且工作目录对得上。
fn codex_log_matches(path: &Path, cwd: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut line = String::new();
    if std::io::BufReader::new(file.take(MAX_META_LINE))
        .read_line(&mut line)
        .is_err()
    {
        return false;
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
        return false;
    };
    let p = &v["payload"];
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    v["type"] == "session_meta"
        && p["originator"] == "codex-tui"
        && p["thread_source"] != "subagent"
        && !p["source"].is_object()
        && p["cwd"]
            .as_str()
            .is_some_and(|c| real(Path::new(c)) == real(cwd))
}

/// 会话启动后写过的日志里，唯一对得上的那个；有两个以上就分不清是谁的。
fn find_codex_log(root: &Path, cwd: &Path, since: u128) -> Option<PathBuf> {
    let mut found = None;
    let mut stack = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = e.path();
            if path.is_dir() {
                if depth < 3 {
                    stack.push((path, depth + 1));
                }
            } else if path.extension().is_some_and(|x| x == "jsonl")
                && mtime_nanos(&path).is_some_and(|t| t >= since)
                && codex_log_matches(&path, cwd)
                && found.replace(path).is_some()
            {
                return None;
            }
        }
    }
    found
}

#[derive(Debug, PartialEq, Eq)]
struct Turn {
    done: bool,
    /// 事件时间（Unix 秒）与整串时间戳的标记
    at: i64,
    mark: u64,
}

/// 日志末尾最后一个“开始 / 结束”事件。
fn last_turn(path: &Path) -> Option<Turn> {
    use std::hash::{Hash, Hasher};
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).ok()?;
    let found = String::from_utf8_lossy(&tail)
        .lines()
        .rev()
        .filter(|l| l.contains("\"event_msg\""))
        .find_map(|l| {
            let v: serde_json::Value = serde_json::from_str(l).ok()?;
            let done = match v["payload"]["type"].as_str()? {
                "task_started" => false,
                "task_complete" | "turn_aborted" => true,
                _ => return None,
            };
            let stamp = v["timestamp"].as_str()?;
            let mut h = std::collections::hash_map::DefaultHasher::new();
            stamp.hash(&mut h);
            Some(Turn {
                done,
                at: crate::quota::parse_rfc3339(stamp)?,
                mark: h.finish(),
            })
        });
    // 一轮的输出多到把开始事件挤出了末尾这一段：还在干活
    found.or_else(|| {
        (len > TAIL).then_some(Turn {
            done: false,
            at: 0,
            mark: 0,
        })
    })
}

#[derive(Default)]
struct CodexTrack {
    log: Option<PathBuf>,
    scanned: Option<Instant>,
    seen: bool,
}

/// 把工具报告的状态写到各会话上。
pub struct Poller {
    codex_root: Option<PathBuf>,
    codex: HashMap<u64, CodexTrack>,
}

impl Poller {
    pub fn new(codex_root: Option<PathBuf>) -> Self {
        Self {
            codex_root,
            codex: HashMap::new(),
        }
    }

    pub fn real() -> Self {
        Self::new(
            std::env::var_os("CODEX_HOME")
                .map(PathBuf::from)
                .or_else(|| crate::home_dir().map(|h| h.join(".codex")))
                .map(|p| p.join("sessions")),
        )
    }

    pub fn poll(&mut self, mgr: &SessionManager) {
        let sessions: Vec<Arc<Session>> = mgr
            .list()
            .into_iter()
            .filter(|i| i.running)
            .filter_map(|i| mgr.get(i.id))
            .collect();
        self.codex
            .retain(|id, _| sessions.iter().any(|s| s.id == *id));
        for s in &sessions {
            match s.name.as_str() {
                "agy" | "codebuddy" => {
                    if let Some((state, mark)) = s.state_file().and_then(read_state_file) {
                        s.report(state, mark);
                    }
                }
                "codex" => {
                    let alone = sessions
                        .iter()
                        .filter(|o| o.name == s.name && o.work_dir() == s.work_dir())
                        .count()
                        == 1;
                    self.poll_codex(s, alone);
                }
                _ => {}
            }
        }
    }

    fn poll_codex(&mut self, s: &Session, alone: bool) {
        let Some(root) = self.codex_root.as_deref() else {
            return;
        };
        let since = s
            .started
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let track = self.codex.entry(s.id).or_default();
        if track.scanned.is_none_or(|t| t.elapsed() >= RESCAN) {
            track.scanned = Some(Instant::now());
            track.log = alone
                .then(|| find_codex_log(root, &s.work_dir(), since))
                .flatten();
        }
        let Some(turn) = track.log.as_deref().and_then(last_turn) else {
            s.clear_report();
            return;
        };
        if turn.done {
            // 第一次看到就已经结束：事件发生在本会话启动之后，说明这一轮是在两次轮询之间跑完的
            if !track.seen && turn.at >= (since / 1_000_000_000) as i64 {
                s.report(AgentState::Active, 0);
            }
            s.report(AgentState::Waiting, turn.mark);
        } else {
            s.report(AgentState::Active, turn.mark);
        }
        track.seen = true;
    }
}

/// 每秒读一次，直到宿主机退出。
pub fn spawn(mgr: Arc<SessionManager>) -> tokio::task::JoinHandle<()> {
    let mut poller = Poller::real();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            poller.poll(&mgr);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("rd-state-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn agy_statusline_state_is_recorded_only_when_it_changes() {
        let file = tmp("agy").join("s");
        record_agy(r#"{"agent_state":"initializing"}"#, &file);
        assert_eq!(read_state_file(&file), None, "启动阶段不记");
        record_agy(r#"{"agent_state":"working"}"#, &file);
        assert_eq!(read_state_file(&file).unwrap().0, AgentState::Busy);
        record_agy(
            r#"{"agent_state":"tool_use","tool_confirmation_pending":true}"#,
            &file,
        );
        let first = read_state_file(&file).unwrap();
        assert_eq!(first.0, AgentState::Waiting);
        std::thread::sleep(Duration::from_millis(20));
        record_agy(r#"{"agent_state":"idle"}"#, &file);
        assert_eq!(read_state_file(&file), Some(first), "同一状态不改修改时间");
    }

    /// 真的用 sh 跑生成的 hook：确认框才算等你，登录通知不算。
    #[cfg(unix)]
    #[test]
    fn codebuddy_hooks_write_the_state_file() {
        use std::io::Write;
        let file = tmp("codebuddy").join("s");
        let settings: serde_json::Value = serde_json::from_str(&codebuddy_settings()).unwrap();
        let run = |event: &str, input: &str| {
            let command = settings["hooks"][event][0]["hooks"][0]["command"]
                .as_str()
                .unwrap();
            let mut child = std::process::Command::new("sh")
                .args(["-c", command])
                .env(STATE_FILE_ENV, &file)
                .stdin(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            // 不读输入的 hook 可能已经退出
            let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
            assert!(child.wait().unwrap().success(), "{event}");
            read_state_file(&file).map(|s| s.0)
        };
        assert_eq!(run("UserPromptSubmit", "{}"), Some(AgentState::Active));
        let login = r#"{"notification_type":"auth_success"}"#;
        assert_eq!(run("Notification", login), Some(AgentState::Active));
        let ask = r#"{"notification_type": "permission_prompt"}"#;
        assert_eq!(run("Notification", ask), Some(AgentState::Waiting));
        assert_eq!(run("PostToolUse", "{}"), Some(AgentState::Active));
        assert_eq!(run("Stop", "{}"), Some(AgentState::Waiting));
    }

    #[test]
    fn codebuddy_keeps_the_users_own_settings_argument() {
        let file = tmp("args").join("s");
        let own = vec!["--settings".to_string(), "x.json".to_string()];
        assert!(extra_args("codebuddy", &own, &file).is_empty());
        assert!(extra_args("/bin/sh", &[], &file).is_empty());
        assert_eq!(
            extra_args("/usr/bin/codebuddy", &[], &file).is_empty(),
            cfg!(windows)
        );
    }

    fn log(dir: &Path, name: &str, cwd: &Path, origin: &str, events: &[(&str, &str)]) {
        let mut text = serde_json::json!({"type":"session_meta","payload":{
            "cwd": cwd, "originator": origin, "thread_source": "user", "source": "vscode"}})
        .to_string();
        for (kind, stamp) in events {
            text.push('\n');
            text.push_str(
                &serde_json::json!({"timestamp":stamp,"type":"event_msg","payload":{"type":kind}})
                    .to_string(),
            );
        }
        std::fs::write(dir.join(name), text).unwrap();
    }

    #[test]
    fn codex_log_is_used_only_when_it_is_unambiguous() {
        let dir = tmp("codex");
        let cwd = dir.clone();
        log(&dir, "ide.jsonl", &cwd, "Claude Code", &[]);
        assert_eq!(find_codex_log(&dir, &cwd, 0), None, "IDE 插件的会话不算");
        log(
            &dir,
            "a.jsonl",
            &cwd,
            "codex-tui",
            &[
                ("task_started", "2027-01-02T03:00:00.000Z"),
                ("task_complete", "2027-01-02T03:00:01.000Z"),
            ],
        );
        let found = find_codex_log(&dir, &cwd, 0).unwrap();
        assert!(last_turn(&found).unwrap().done);
        log(&dir, "b.jsonl", &cwd, "codex-tui", &[]);
        assert_eq!(find_codex_log(&dir, &cwd, 0), None, "两个都对得上就分不清");
    }
}
