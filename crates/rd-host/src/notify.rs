//! “会话在等你”的检测（推送第 0 步，见 docs/Competitive-Roadmap.md 0.2.0 #9）。
//!
//! 信号源（只表示“会话在等你”，不带内容）：
//! - claude：`~/.claude/sessions/<pid>.json` 的 `status`（busy/idle），检测 busy→idle。
//! - codebuddy：pid 文件没有状态字段，只能靠通用启发式（本文件暂不处理）。
//! - codex / agy：无可靠状态字段，同上。
//!
//! 本文件只负责**检测**：轮询 pid 文件，检测 status 从 busy 变 idle，产生 [`NotifyEvent`]。
//! 怎么把事件送到 App（协议、推送、通知）在别处。

use serde::Deserialize;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// pid 文件大小上限，防止被塞进巨大的文件（与 external.rs 一致）。
const MAX_PID_FILE: u64 = 64 * 1024;

/// 一个“会话在等你”事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyEvent {
    /// 工具名，如 `claude`。
    pub tool: String,
    /// 进程号；用来判断它是不是宿主机自己某个会话里的进程。
    pub pid: u32,
    /// 会话 ID（claude 的 sessionId）；拿不到为 None。
    pub session_id: Option<String>,
    /// 进程工作目录。
    pub cwd: String,
}

#[derive(Debug, Deserialize)]
struct PidFile {
    pid: u32,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    cwd: Option<String>,
    #[serde(rename = "startedAt")]
    started_at_ms: Option<i64>,
    kind: Option<String>,
    status: Option<String>,
}

/// 上次看到的 status 的键：(工具名, pid 文件路径)。
type SeenKey = (String, PathBuf);
/// 上次看到的 status 的值：(启动时间, 是否 busy)。
type SeenVal = (i64, bool);

/// 检测器：轮询各工具的 pid 文件目录，检测 busy→idle。
pub struct Watcher {
    /// 各工具的 sessions 目录：(工具名, 目录)。
    dirs: Vec<(String, PathBuf)>,
    /// 上次看到的 status。只在“上次 busy、这次 idle”时产生事件；首次看到 busy 不产生（它还没完成过）。
    seen: Arc<Mutex<HashMap<SeenKey, SeenVal>>>,
}

impl Watcher {
    /// 用本机各工具的默认 sessions 目录（目前只有 claude：`CLAUDE_CONFIG_DIR` 或 `~/.claude`）。
    pub fn real() -> Self {
        let dir = |var: &str, default: &str| {
            std::env::var_os(var)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| crate::home_dir().map(|h| h.join(default)))
        };
        let mut dirs = Vec::new();
        if let Some(base) = dir("CLAUDE_CONFIG_DIR", ".claude") {
            dirs.push(("claude".to_string(), base.join("sessions")));
        }
        // codebuddy 的 pid 文件没有状态字段，检测不了 busy→idle，先不列。
        Self {
            dirs,
            seen: Arc::default(),
        }
    }

    /// 只监视指定的 claude sessions 目录，不碰本机真实的 `~/.claude`。
    /// 测试必须用它：用 `real()` 会把本机正在运行的 claude 也扫进来，结果随机器状态变化。
    pub fn only_claude(sessions: PathBuf) -> Self {
        Self {
            dirs: vec![("claude".to_string(), sessions)],
            seen: Arc::default(),
        }
    }

    /// 扫描一轮，返回这一轮新出现的“busy→idle”事件。
    ///
    /// 只认 `kind == "interactive"` 的会话（后台任务、SDK 调用不是用户在终端里用的那种）。
    /// 文件已经不在目录里（进程退出后被删）的记录清掉，常驻不增长；
    /// 文件还在但这一轮读不了（正在被改写）的记录保留，否则正好在 busy→idle 写入的瞬间丢掉“上次是 busy”，漏一次通知。
    pub fn poll(&self) -> Vec<NotifyEvent> {
        let mut out = Vec::new();
        let mut seen = self.seen.lock().unwrap();
        let mut listed: std::collections::HashSet<PathBuf> = Default::default();
        let mut unlisted_dirs: Vec<&PathBuf> = Vec::new();
        for (tool, dir) in &self.dirs {
            let Ok(rd) = std::fs::read_dir(dir) else {
                // 目录这一轮读不了：不能据此认定里面的进程都退出了
                unlisted_dirs.push(dir);
                continue;
            };
            for e in rd.flatten() {
                let path = e.path();
                if path.extension().and_then(|x| x.to_str()) != Some("json") {
                    continue;
                }
                listed.insert(path.clone());
                out.extend(self.check_one(tool, &path, &mut seen));
            }
        }
        seen.retain(|(_, path), _| {
            listed.contains(path) || unlisted_dirs.iter().any(|d| path.starts_with(d))
        });
        out
    }

    /// 检查一个 pid 文件，返回“busy→idle”事件（若有）。同时更新 `seen`。
    fn check_one(
        &self,
        tool: &str,
        path: &Path,
        seen: &mut HashMap<SeenKey, SeenVal>,
    ) -> Option<NotifyEvent> {
        let f = Self::read_interactive(path)?;
        let started = f.started_at_ms.unwrap_or(0) / 1000;
        let busy = f.status.as_deref() == Some("busy");
        let prev = seen.insert((tool.to_string(), path.to_path_buf()), (started, busy));
        // 只在“上次 busy、这次 idle”时产生事件。首次看到 busy 不产生（它还没完成过）。
        // 启动时间变了说明是新的同 pid 进程（pid 复用），重置。
        let was_busy = prev.is_some_and(|(s, b)| s == started && b);
        (was_busy && !busy).then(|| NotifyEvent {
            tool: tool.to_string(),
            pid: f.pid,
            session_id: f.session_id.clone(),
            cwd: f.cwd.clone().unwrap_or_default(),
        })
    }

    /// 读一个 pid 文件；超过大小上限、解析不了、不是交互式会话都返回 `None`。
    fn read_interactive(path: &Path) -> Option<PidFile> {
        let meta = std::fs::metadata(path).ok()?;
        if !meta.is_file() || meta.len() > MAX_PID_FILE {
            return None;
        }
        let f: PidFile = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        (f.kind.as_deref() == Some("interactive")).then_some(f)
    }
}

/// 是不是普通 shell：它的输出停下来不算“在等你”。
pub fn is_shell_tool(name: &str) -> bool {
    matches!(
        name,
        "shell" | "sh" | "bash" | "zsh" | "fish" | "powershell" | "pwsh" | "cmd"
    )
}

/// pid 文件检测器报过的会话，这段时间内不再按输出重复报。
const REPORTED_FOR: std::time::Duration = std::time::Duration::from_secs(10);

/// 一条连接上按终端输出判断宿主机自己的 AI 会话是否在等人，和界面版本机提醒同一套判断。
#[derive(Default)]
pub struct SessionWatch {
    waiting: HashMap<u64, bool>,
    reported: HashMap<u64, std::time::Instant>,
    primed: bool,
}

impl SessionWatch {
    /// 别的检测器刚为这个会话发过通知。
    pub fn reported(&mut self, session: u64) {
        self.reported.insert(session, std::time::Instant::now());
    }

    /// 刚变成“在等你”的会话。第一次只记现状：重连不把早就停着的会话再报一遍。
    pub fn poll(
        &mut self,
        mgr: &crate::session::SessionManager,
    ) -> Vec<crate::session::SessionInfo> {
        let mut out = Vec::new();
        let mut now = HashMap::new();
        for info in mgr.list() {
            if !info.running || is_shell_tool(&info.name) {
                continue;
            }
            let Some(session) = mgr.get(info.id) else {
                continue;
            };
            let waiting = session.needs_attention(None);
            now.insert(info.id, waiting);
            let fresh = waiting && !self.waiting.get(&info.id).copied().unwrap_or(false);
            let told = self
                .reported
                .get(&info.id)
                .is_some_and(|t| t.elapsed() < REPORTED_FOR);
            if self.primed && fresh && !told {
                out.push(info);
            }
        }
        self.waiting = now;
        self.reported.retain(|_, t| t.elapsed() < REPORTED_FOR);
        self.primed = true;
        out
    }
}

/// 全局的“会话在等你”广播通道。检测器往里发，各连接的 `loop_messages` 订阅它，
/// 收到就推 `HostMsg::SessionWaiting` 给 App。用广播而不是点对点：一个事件要通知所有在线连接。
static BUS: std::sync::OnceLock<tokio::sync::broadcast::Sender<NotifyEvent>> =
    std::sync::OnceLock::new();

fn bus() -> &'static tokio::sync::broadcast::Sender<NotifyEvent> {
    BUS.get_or_init(|| {
        let (tx, _rx) = tokio::sync::broadcast::channel(64);
        tx
    })
}

/// 订阅“会话在等你”事件。返回的 receiver 若落后太多（缓冲区满），会收到 `RecvError::Lagged`，
/// 调用方应重新订阅或忽略（通知丢一两个无所谓，下一个事件还会来）。
pub fn subscribe() -> tokio::sync::broadcast::Receiver<NotifyEvent> {
    bus().subscribe()
}

/// 启动常驻检测器：每 `interval` 扫描一轮 pid 文件，有“busy→idle”就广播。
/// 返回的 `JoinHandle` 在宿主机退出时 abort。
pub fn spawn_watcher(interval: std::time::Duration) -> tokio::task::JoinHandle<()> {
    let watcher = Watcher::real();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(interval);
        loop {
            tick.tick().await;
            for event in watcher.poll() {
                tracing::info!(
                    "session waiting: tool={} cwd={} session={:?}",
                    event.tool,
                    event.cwd,
                    event.session_id
                );
                // 没有订阅者时 send 返回 Err，忽略即可
                let _ = bus().send(event);
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("rd-notify-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn write_pid_file(dir: &Path, pid: u32, status: &str, session_id: &str) {
        let f = serde_json::json!({
            "pid": pid,
            "sessionId": session_id,
            "cwd": "/tmp/proj",
            "startedAt": 1_700_000_000_000i64,
            "kind": "interactive",
            "status": status,
        });
        std::fs::write(dir.join(format!("{pid}.json")), f.to_string()).unwrap();
    }

    #[test]
    fn busy_to_idle_produces_one_event() {
        let dir = tmp("busy-idle");
        let w = Watcher::only_claude(dir.clone());
        write_pid_file(&dir, 100, "busy", "sess-1");
        // 首次看到 busy：不产生事件（它还没完成过）
        assert!(w.poll().is_empty());
        // busy → idle：产生一个事件
        write_pid_file(&dir, 100, "idle", "sess-1");
        let events = w.poll();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].tool, "claude");
        assert_eq!(events[0].session_id.as_deref(), Some("sess-1"));
        assert_eq!(events[0].cwd, "/tmp/proj");
        // 再次 idle：不重复产生
        assert!(w.poll().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 进程退出后 pid 文件被删：记录要跟着清掉（常驻进程不能无限增长），同 pid 的新进程从头算。
    #[test]
    fn records_of_vanished_pid_files_are_dropped() {
        let dir = tmp("vanish");
        let w = Watcher::only_claude(dir.clone());
        write_pid_file(&dir, 500, "busy", "sess-5");
        assert!(w.poll().is_empty());
        assert_eq!(w.seen.lock().unwrap().len(), 1);
        std::fs::remove_file(dir.join("500.json")).unwrap();
        assert!(w.poll().is_empty());
        assert!(w.seen.lock().unwrap().is_empty(), "文件没了记录也要清掉");
        // 同 pid、同启动时间的文件又出现且已是 idle：没有 busy 记录，不能凭空产生事件
        write_pid_file(&dir, 500, "idle", "sess-5");
        assert!(w.poll().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// pid 文件正好在 busy→idle 时被改写，这一轮读到半截内容：记录要留着，下一轮读到 idle 照常通知。
    #[test]
    fn a_file_caught_mid_rewrite_does_not_lose_the_busy_record() {
        let dir = tmp("mid-rewrite");
        let w = Watcher::only_claude(dir.clone());
        write_pid_file(&dir, 600, "busy", "sess-6");
        assert!(w.poll().is_empty());
        std::fs::write(dir.join("600.json"), "{\"pid\": 600, \"sta").unwrap();
        assert!(w.poll().is_empty());
        write_pid_file(&dir, 600, "idle", "sess-6");
        assert_eq!(w.poll().len(), 1, "半截内容那一轮不能让“上次是 busy”丢掉");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn idle_to_busy_does_not_produce_event() {
        let dir = tmp("idle-busy");
        let w = Watcher::only_claude(dir.clone());
        write_pid_file(&dir, 200, "idle", "sess-2");
        assert!(w.poll().is_empty());
        write_pid_file(&dir, 200, "busy", "sess-2");
        assert!(w.poll().is_empty(), "idle→busy 不产生事件");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn non_interactive_is_ignored() {
        let dir = tmp("non-interactive");
        let w = Watcher::only_claude(dir.clone());
        let write = |status: &str| {
            let f = serde_json::json!({
                "pid": 300,
                "sessionId": "sess-3",
                "cwd": "/tmp",
                "startedAt": 1_700_000_000_000i64,
                "kind": "background",
                "status": status,
            });
            std::fs::write(dir.join("300.json"), f.to_string()).unwrap();
        };
        write("busy");
        assert!(w.poll().is_empty());
        write("idle");
        assert!(w.poll().is_empty(), "非交互会话不产生事件");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pid_reuse_resets() {
        let dir = tmp("pid-reuse");
        let w = Watcher::only_claude(dir.clone());
        // 旧进程（startedAt 较早）busy
        let old = serde_json::json!({
            "pid": 400, "sessionId": "old", "cwd": "/tmp",
            "startedAt": 1_600_000_000_000i64, "kind": "interactive", "status": "busy",
        });
        std::fs::write(dir.join("400.json"), old.to_string()).unwrap();
        assert!(w.poll().is_empty());
        // 同 pid 新进程（startedAt 较晚）busy：启动时间变了，重置，不产生事件
        let new = serde_json::json!({
            "pid": 400, "sessionId": "new", "cwd": "/tmp",
            "startedAt": 1_700_000_000_000i64, "kind": "interactive", "status": "busy",
        });
        std::fs::write(dir.join("400.json"), new.to_string()).unwrap();
        assert!(w.poll().is_empty(), "pid 复用（启动时间变了）不产生事件");
        // 新进程 busy→idle：产生事件
        write_pid_file(&dir, 400, "idle", "new");
        let events = w.poll();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].session_id.as_deref(), Some("new"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
