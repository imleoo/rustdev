//! 会话守护：宿主机上的 PTY 会话，生命周期独立于客户端连接。
//!
//! 重连还原不靠回放历史字节，而是在宿主机端用终端状态机（vt100）实时解析 PTY 输出，
//! 客户端 attach 时直接拿到"当前整屏"的还原序列。好处：
//! - 全屏 TUI（claude / codex / vim）重连后立刻正确显示，不依赖程序响应 resize；
//! - 慢客户端只需断开重连，不会因丢帧而失步。

use anyhow::{anyhow, Context, Result};
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::{
    borrow::Cow,
    collections::HashMap,
    io::{Read, Write},
    num::NonZeroU16,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

/// 每个订阅者的输出队列深度。队列满即视为慢客户端并丢弃，绝不阻塞 PTY 读取线程。
const SUB_QUEUE: usize = 256;
/// 状态机保留的滚动行数。
const SCROLLBACK: usize = 2000;
const READ_CHUNK: usize = 16 * 1024;

/// Windows 的 ConPTY 创建时带有“继承光标”标志：conhost 在启动子程序之前先向终端查询光标位置
/// （`ESC[6n`），收到回应才开始运行子程序。有客户端在线时由它的终端回应；没有客户端时没人回应，
/// 会话会一直卡在启动。所以宿主机看到输出流开头的这条查询就代答“光标在左上角”，并把查询扣下不转发：
/// 转发的话客户端也会回应一次，多出来的回应会被当成键盘输入送进子程序。
const CURSOR_QUERY: &[u8] = b"\x1b[6n";
const CURSOR_REPLY: &[u8] = b"\x1b[1;1R";

/// 输出流开头是不是 ConPTY 的启动查询。判定之前，与查询前缀相同的字节先扣下不转发。
struct StartupQuery {
    held: Vec<u8>,
    settled: bool,
}

impl StartupQuery {
    /// 只有 Windows 的 ConPTY 会发这条查询，其他平台一开始就已判定：一律原样放行。
    fn new() -> Self {
        Self { held: Vec::new(), settled: !cfg!(windows) }
    }

    /// 返回要转发给客户端的字节，以及是否刚刚确认这是启动查询（需要代答）。
    fn feed<'a>(&mut self, chunk: &'a [u8]) -> (Cow<'a, [u8]>, bool) {
        if self.settled {
            return (Cow::Borrowed(chunk), false);
        }
        let mut buf = std::mem::take(&mut self.held);
        buf.extend_from_slice(chunk);
        let common = buf.iter().zip(CURSOR_QUERY).take_while(|(a, b)| a == b).count();
        if common == CURSOR_QUERY.len() {
            self.settled = true;
            return (Cow::Owned(buf[CURSOR_QUERY.len()..].to_vec()), true);
        }
        if common == buf.len() {
            self.held = buf; // 到目前为止都相符，但还没收齐，继续等
            return (Cow::Borrowed(&[]), false);
        }
        self.settled = true;
        (Cow::Owned(buf), false)
    }

    /// 输出流结束时还没判定（子程序只输出了查询的一部分）：把扣下的字节放行。
    fn flush(&mut self) -> Cow<'_, [u8]> {
        Cow::Owned(std::mem::take(&mut self.held))
    }
}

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
    /// 最近一次收到输出的时刻。Windows 上据此判断子进程退出后输出是否已经结束。
    #[cfg_attr(not(windows), allow(dead_code))]
    last_output: Instant,
}

pub struct Session {
    pub id: u64,
    pub name: String,
    /// 这个会话的 PTY 在进程表里显示的终端名（如 `ttys012`、`pts/3`）。会话里的进程不能被当成“别的终端里的工具”去接管。
    pub tty: Option<String>,
    state: Arc<Mutex<State>>,
    /// 读取线程在代答启动查询时也要写，所以共享。
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
}

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v.max(1)).unwrap()
}

fn pty_size(rows: u16, cols: u16) -> PtySize {
    PtySize { rows: rows.max(1), cols: cols.max(1), pixel_width: 0, pixel_height: 0 }
}

/// 子进程已退出：记下退出码并通知订阅者；之后订阅者不再收到事件。
fn record_exit(st: &Arc<Mutex<State>>, code: Option<i32>) {
    let mut s = st.lock().unwrap();
    s.exit = Some(code);
    for (_, tx) in s.subs.drain() {
        let _ = tx.try_send(SessionEvent::Exited(code));
    }
}

/// Windows 的 ConPTY 没有文件结束信号：子进程退出后输出管道不会关闭，而且最后一帧往往在子进程退出
/// **之后**才画出来（实测晚十几毫秒）。所以子进程退出后先等输出安静下来，再报告会话结束，
/// 否则订阅者会在结尾的输出送到之前就收到退出事件。
#[cfg(windows)]
const OUTPUT_QUIET: Duration = Duration::from_millis(150);

/// 等到距离上一次输出已经过去 [`OUTPUT_QUIET`]。
#[cfg(windows)]
fn wait_for_output_to_settle(st: &Arc<Mutex<State>>) {
    loop {
        let left = OUTPUT_QUIET.saturating_sub(st.lock().unwrap().last_output.elapsed());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left);
    }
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

        // portable-pty 只在 Unix 上提供终端设备名；Windows 的 ConPTY 没有，也不需要（外部会话发现只支持 Unix）
        #[cfg(unix)]
        let tty = pair.master.tty_name().and_then(|p| p.to_str().map(|s| s.strip_prefix("/dev/").unwrap_or(s).to_string()));
        #[cfg(not(unix))]
        let tty: Option<String> = None;
        let mut reader = pair.master.try_clone_reader().context("clone pty reader")?;
        let writer = Arc::new(Mutex::new(pair.master.take_writer().context("take pty writer")?));
        let killer = child.clone_killer();

        let state = Arc::new(Mutex::new(State {
            parser: vt100::Parser::new(nz(rows), nz(cols), SCROLLBACK),
            subs: HashMap::new(),
            next_sub: 1,
            exit: None,
            size: (rows, cols),
            last_output: Instant::now(),
        }));

        // Windows 上子进程退出后 ConPTY 的输出管道不会关闭，读取线程读不到 EOF，所以单独起一个线程等待进程句柄。
        // 其他平台上读取线程读到 EOF 就是子进程已退出，由它在输出读完之后收尾，订阅者一定先收完全部输出再收到退出事件。
        #[cfg(windows)]
        {
            let st = state.clone();
            std::thread::Builder::new()
                .name(format!("pty-wait-{id}"))
                .spawn(move || {
                    let code = child.wait().ok().map(|status| status.exit_code() as i32);
                    wait_for_output_to_settle(&st);
                    record_exit(&st, code);
                })
                .context("spawn waiter thread")?;
        }

        // PTY 读取是阻塞的，放在独立线程
        let st = state.clone();
        let reply_writer = writer.clone();
        std::thread::Builder::new()
            .name(format!("pty-reader-{id}"))
            .spawn(move || {
                let mut buf = vec![0u8; READ_CHUNK];
                let mut startup = StartupQuery::new();
                let forward = |st: &Arc<Mutex<State>>, chunk: &[u8]| {
                    let mut s = st.lock().unwrap();
                    s.parser.process(chunk);
                    s.last_output = Instant::now();
                    // 队列满或对端已关闭：丢弃该订阅者，PTY 读取继续
                    s.subs.retain(|_, tx| tx.try_send(SessionEvent::Output(chunk.to_vec())).is_ok());
                };
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => {
                            // Linux 上子进程退出时读到 EIO，等同 EOF
                            let rest = startup.flush();
                            if !rest.is_empty() {
                                forward(&st, &rest);
                            }
                            break;
                        }
                        Ok(n) => {
                            let (data, reply) = startup.feed(&buf[..n]);
                            if reply {
                                // 代答失败（比如子程序已经退出）无所谓：查询方已经不在了
                                let _ = reply_writer.lock().unwrap().write_all(CURSOR_REPLY);
                            }
                            forward(&st, &data);
                        }
                    }
                }
                #[cfg(not(windows))]
                {
                    let code = child.wait().ok().map(|status| status.exit_code() as i32);
                    record_exit(&st, code);
                }
            })
            .context("spawn reader thread")?;

        Ok(Arc::new(Session {
            id,
            name: name.to_string(),
            tty,
            state,
            writer,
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
        tracing::debug!("session {} resize {:?} -> {:?}（{} 个挂接）", self.id, s.size, (rows, cols), s.subs.len());
        self.master.lock().unwrap().resize(pty_size(rows, cols)).context("resize pty")?;
        s.parser.set_size(nz(rows), nz(cols));
        s.size = (rows, cols);
        Ok(())
    }

    pub fn kill(&self) -> Result<()> {
        let killed = self.killer.lock().unwrap().kill();
        match killed {
            // portable-pty 0.9 的 Windows 实现把 TerminateProcess 的结果判反了：终止成功时返回错误，
            // 进程已经退出时反而返回成功。那里的返回值不可信，是否真的结束以 [`Session::is_running`] 为准。
            Err(e) if !cfg!(windows) => Err(anyhow!("kill: {e}")),
            _ => Ok(()),
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 未判定的状态，与平台无关（Windows 上 `new()` 就是这样，其他平台上要显式构造才能测匹配规则）。
    fn pending() -> StartupQuery {
        StartupQuery { held: Vec::new(), settled: false }
    }

    #[test]
    fn startup_cursor_query_is_answered_and_not_forwarded() {
        let mut q = pending();
        assert_eq!(q.feed(b"\x1b[6n"), (Cow::<[u8]>::Owned(vec![]), true));
        // 之后的任何内容原样转发，哪怕又是同一条查询（那是子程序自己发的，应由客户端回应）
        assert_eq!(q.feed(b"\x1b[6n hello"), (Cow::<[u8]>::Borrowed(b"\x1b[6n hello"), false));
        // 紧跟在同一批里的其余内容照常转发
        let mut q = pending();
        assert_eq!(q.feed(b"\x1b[6nnext"), (Cow::<[u8]>::Owned(b"next".to_vec()), true));
    }

    #[test]
    fn startup_cursor_query_split_across_reads_is_matched() {
        let mut q = pending();
        assert_eq!(q.feed(b"\x1b"), (Cow::<[u8]>::Borrowed(&[]), false), "相符的前缀先扣下");
        assert_eq!(q.feed(b"[6"), (Cow::<[u8]>::Borrowed(&[]), false));
        assert_eq!(q.feed(b"n"), (Cow::<[u8]>::Owned(vec![]), true));
    }

    #[test]
    fn anything_else_at_the_start_is_passed_through() {
        // 不是查询：扣下的前缀连同新字节一起放行
        let mut q = pending();
        assert_eq!(q.feed(b"\x1b"), (Cow::<[u8]>::Borrowed(&[]), false));
        assert_eq!(q.feed(b"[?1049h\x1b[H"), (Cow::<[u8]>::Owned(b"\x1b[?1049h\x1b[H".to_vec()), false));
        assert_eq!(q.feed(b"\x1b[6n"), (Cow::<[u8]>::Borrowed(b"\x1b[6n"), false));

        let mut q = pending();
        assert_eq!(q.feed(b"hello"), (Cow::<[u8]>::Borrowed(b"hello"), false));
    }

    #[test]
    fn a_partial_query_at_eof_is_flushed() {
        let mut q = pending();
        assert_eq!(q.feed(b"\x1b[6"), (Cow::<[u8]>::Borrowed(&[]), false));
        assert_eq!(q.flush(), Cow::<[u8]>::Owned(b"\x1b[6".to_vec()));
        assert_eq!(q.flush(), Cow::<[u8]>::Owned(vec![]), "只能放行一次");
    }

    #[cfg(not(windows))]
    #[test]
    fn other_platforms_never_hold_back_output() {
        let mut q = StartupQuery::new();
        assert_eq!(q.feed(b"\x1b[6n"), (Cow::<[u8]>::Borrowed(b"\x1b[6n"), false));
        assert_eq!(q.flush(), Cow::<[u8]>::Owned(vec![]));
    }
}
