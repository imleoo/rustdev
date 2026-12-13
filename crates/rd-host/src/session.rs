//! 会话守护：宿主机上的 PTY 会话，生命周期独立于客户端连接。
//!
//! 重连还原不靠回放历史字节，而是在宿主机端用终端状态机（vt100）实时解析 PTY 输出，
//! 客户端 attach 时直接拿到"当前整屏"的还原序列。好处：
//! - 全屏 TUI（claude / codex / vim）重连后立刻正确显示，不依赖程序响应 resize；
//! - 慢客户端只需断开重连，不会因丢帧而失步。

use anyhow::{anyhow, Context, Result};
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::{
    collections::HashMap,
    io::{Read, Write},
    num::NonZeroU16,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use tokio::sync::mpsc;

/// 每个订阅者的输出队列深度。队列满即视为慢客户端并丢弃，绝不阻塞 PTY 读取线程。
const SUB_QUEUE: usize = 256;
/// 状态机保留的滚动行数。
const SCROLLBACK: usize = 2000;
const READ_CHUNK: usize = 16 * 1024;

pub struct SpawnSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub rows: u16,
    pub cols: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    Output(Vec<u8>),
    /// 子进程已退出；退出码未知（如被信号终止）时为 None。
    Exited(Option<i32>),
}

pub struct Attachment {
    pub sub_id: u64,
    /// 写入客户端终端即可还原当前整屏（含光标、输入模式、标题）。
    pub snapshot: Vec<u8>,
    pub size: (u16, u16),
    /// 会话已结束时不再有实时事件，`events` 立即关闭。
    pub exited: Option<Option<i32>>,
    pub events: mpsc::Receiver<SessionEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: u64,
    pub name: String,
    pub rows: u16,
    pub cols: u16,
    pub running: bool,
    pub exit_code: Option<i32>,
    pub attached: usize,
}

struct State {
    parser: vt100::Parser,
    subs: HashMap<u64, mpsc::Sender<SessionEvent>>,
    next_sub: u64,
    exit: Option<Option<i32>>,
    size: (u16, u16),
}

pub struct Session {
    pub id: u64,
    pub name: String,
    /// 这个会话的 PTY 在进程表里显示的终端名（如 `ttys012`、`pts/3`）。会话里的进程不能被当成“别的终端里的工具”去接管。
    pub tty: Option<String>,
    state: Arc<Mutex<State>>,
    writer: Mutex<Box<dyn Write + Send>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
}

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v.max(1)).unwrap()
}

fn pty_size(rows: u16, cols: u16) -> PtySize {
    PtySize { rows: rows.max(1), cols: cols.max(1), pixel_width: 0, pixel_height: 0 }
}

impl Session {
    pub fn spawn(id: u64, name: &str, spec: SpawnSpec) -> Result<Arc<Session>> {
        let (rows, cols) = (spec.rows.max(1), spec.cols.max(1));
        let pair = native_pty_system().openpty(pty_size(rows, cols)).context("open pty")?;

        let mut cmd = CommandBuilder::new(&spec.program);
        cmd.args(&spec.args);
        if let Some(cwd) = &spec.cwd {
            cmd.cwd(cwd);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        let mut child = pair.slave.spawn_command(cmd).with_context(|| format!("spawn {}", spec.program))?;
        // 必须丢弃 slave 端，否则子进程退出后 master 读不到 EOF
        drop(pair.slave);

        let tty = pair.master.tty_name().and_then(|p| p.to_str().map(|s| s.strip_prefix("/dev/").unwrap_or(s).to_string()));
        let mut reader = pair.master.try_clone_reader().context("clone pty reader")?;
        let writer = pair.master.take_writer().context("take pty writer")?;
        let killer = child.clone_killer();

        let state = Arc::new(Mutex::new(State {
            parser: vt100::Parser::new(nz(rows), nz(cols), SCROLLBACK),
            subs: HashMap::new(),
            next_sub: 1,
            exit: None,
            size: (rows, cols),
        }));

        // PTY 读取是阻塞的，放在独立线程
        let st = state.clone();
        std::thread::Builder::new()
            .name(format!("pty-reader-{id}"))
            .spawn(move || {
                let mut buf = vec![0u8; READ_CHUNK];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break, // Linux 上子进程退出时读到 EIO，等同 EOF
                        Ok(n) => {
                            let chunk = &buf[..n];
                            let mut s = st.lock().unwrap();
                            s.parser.process(chunk);
                            // 队列满或对端已关闭：丢弃该订阅者，PTY 读取继续
                            s.subs.retain(|_, tx| tx.try_send(SessionEvent::Output(chunk.to_vec())).is_ok());
                        }
                    }
                }
                let code = child.wait().ok().map(|status| status.exit_code() as i32);
                let mut s = st.lock().unwrap();
                s.exit = Some(code);
                for (_, tx) in s.subs.drain() {
                    let _ = tx.try_send(SessionEvent::Exited(code));
                }
            })
            .context("spawn reader thread")?;

        Ok(Arc::new(Session {
            id,
            name: name.to_string(),
            tty,
            state,
            writer: Mutex::new(writer),
            master: Mutex::new(pair.master),
            killer: Mutex::new(killer),
        }))
    }

    /// 挂接：在同一把锁内取快照并登记订阅，保证快照与后续实时输出之间既无缺口也无重复。
    /// 尺寸与当前不同时会先调整 PTY，程序随后重绘的内容会作为实时输出跟上。
    pub fn attach(&self, rows: u16, cols: u16) -> Result<Attachment> {
        let (rows, cols) = (rows.max(1), cols.max(1));
        let mut s = self.state.lock().unwrap();
        if s.exit.is_none() && s.size != (rows, cols) {
            self.master.lock().unwrap().resize(pty_size(rows, cols)).context("resize pty")?;
            s.parser.set_size(nz(rows), nz(cols));
            s.size = (rows, cols);
        }
        // vt100 的 state_formatted 只含内容与输入模式，不含屏幕切换序列：
        // 先让客户端进入或离开备用屏幕，再还原内容，否则全屏程序会画到主屏幕上并污染它。
        let screen = s.parser.screen();
        let mut snapshot: Vec<u8> = Vec::new();
        snapshot.extend_from_slice(if screen.alternate_screen() { b"\x1b[?1049h" } else { b"\x1b[?1049l" });
        snapshot.extend_from_slice(screen.state_formatted().as_bytes());
        let (tx, events) = mpsc::channel(SUB_QUEUE);
        let sub_id = s.next_sub;
        s.next_sub += 1;
        let exited = s.exit;
        if exited.is_none() {
            s.subs.insert(sub_id, tx);
        }
        Ok(Attachment { sub_id, snapshot, size: s.size, exited, events })
    }

    pub fn detach(&self, sub_id: u64) {
        self.state.lock().unwrap().subs.remove(&sub_id);
    }

    pub fn write_input(&self, data: &[u8]) -> Result<()> {
        let mut w = self.writer.lock().unwrap();
        w.write_all(data).map_err(|e| anyhow!("write to pty: {e}"))?;
        w.flush().map_err(|e| anyhow!("flush pty: {e}"))
    }

    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        let (rows, cols) = (rows.max(1), cols.max(1));
        let mut s = self.state.lock().unwrap();
        if s.exit.is_some() || s.size == (rows, cols) {
            return Ok(());
        }
        self.master.lock().unwrap().resize(pty_size(rows, cols)).context("resize pty")?;
        s.parser.set_size(nz(rows), nz(cols));
        s.size = (rows, cols);
        Ok(())
    }

    pub fn kill(&self) -> Result<()> {
        self.killer.lock().unwrap().kill().map_err(|e| anyhow!("kill: {e}"))
    }

    pub fn info(&self) -> SessionInfo {
        let s = self.state.lock().unwrap();
        SessionInfo {
            id: self.id,
            name: self.name.clone(),
            rows: s.size.0,
            cols: s.size.1,
            running: s.exit.is_none(),
            exit_code: s.exit.flatten(),
            attached: s.subs.len(),
        }
    }

    pub fn is_running(&self) -> bool {
        self.state.lock().unwrap().exit.is_none()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.killer.lock().unwrap().kill();
    }
}

#[derive(Default)]
pub struct SessionManager {
    sessions: Mutex<HashMap<u64, Arc<Session>>>,
    next: AtomicU64,
}

impl SessionManager {
    pub fn new() -> Self {
        Self { sessions: Mutex::new(HashMap::new()), next: AtomicU64::new(1) }
    }

    pub fn create(&self, name: &str, spec: SpawnSpec) -> Result<Arc<Session>> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let s = Session::spawn(id, name, spec)?;
        self.sessions.lock().unwrap().insert(id, s.clone());
        Ok(s)
    }

    pub fn get(&self, id: u64) -> Option<Arc<Session>> {
        self.sessions.lock().unwrap().get(&id).cloned()
    }

    pub fn list(&self) -> Vec<SessionInfo> {
        let mut v: Vec<_> = self.sessions.lock().unwrap().values().map(|s| s.info()).collect();
        v.sort_by_key(|i| i.id);
        v
    }

    /// 所有会话占用的终端名；发现“别的终端里的工具”时要排除这些。
    pub fn ttys(&self) -> Vec<String> {
        self.sessions.lock().unwrap().values().filter_map(|s| s.tty.clone()).collect()
    }

    pub fn remove(&self, id: u64) -> bool {
        self.sessions.lock().unwrap().remove(&id).is_some()
    }
}
