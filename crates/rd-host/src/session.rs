//! 会话守护：宿主机上的 PTY 会话，生命周期独立于客户端连接。
//!
//! 重连还原不靠回放历史字节，而是在宿主机端用终端状态机（vt100）实时解析 PTY 输出，
//! 客户端 attach 时直接拿到"当前整屏"的还原序列。好处：
//! - 全屏 TUI（claude / codex / vim）重连后立刻正确显示，不依赖程序响应 resize；
//! - 慢客户端只需断开重连，不会因丢帧而失步。

use crate::agent_state::AgentState;
#[cfg(unix)]
use crate::ptyio;
use anyhow::{anyhow, Context, Result};
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use std::{
    borrow::Cow,
    collections::HashMap,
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
const SCROLLBACK: usize = 20_000;
#[cfg(windows)]
const READ_CHUNK: usize = 16 * 1024;
/// 等待写入 PTY 的输入块上限；超过说明程序很久没读输入。
const INPUT_QUEUE: usize = 256;
/// 等待写入 PTY 的输入总字节上限。块数上限单独不够：协议允许单条消息近 4 MiB，256 块就是 1 GiB。
/// 队列里已经有东西时，再排的输入加起来超过它就拒绝；队列是空的时一整块都收（一次大粘贴不能因为大而被拒）。
const INPUT_BYTES: usize = 1024 * 1024;
/// [`Session::kill`] 先发 SIGHUP 让程序自己收尾；这么久还没退出就强制结束（程序可以忽略 SIGHUP）。
const KILL_GRACE: Duration = Duration::from_secs(3);
/// 进程退出后等读取线程把剩下的输出读完的最长时间。正常情况下读到 EOF 马上就完；
/// 进程留下的后台程序还握着这个终端时不会有 EOF，到点就不再等，照样报告会话已结束。
const DRAIN_AFTER_EXIT: Duration = Duration::from_secs(2);
/// 强杀之后还等这么久；到点组/Job 里仍有成员（不可中断睡眠、关闭失败之类），放弃并把记录留给用户再处理。
const KILL_GIVE_UP: Duration = Duration::from_secs(5);
/// [`SessionManager::remove_when_ended`] 最多等多久。
const REMOVE_WAIT: Duration = Duration::from_secs(30);
/// [`SessionManager::shutdown`] 等在途创建的期限：要覆盖接管等原进程退出的时间（见 external 的 `DEFAULT_GRACE`，10 秒）并留余量。
const INFLIGHT_WAIT: Duration = Duration::from_secs(20);
/// 收尾等待里留给强杀的时间（与 [`KILL_GIVE_UP`] 同量级；Windows 没有强杀升级，用同一个数）。
const KILL_GIVE_UP_WAIT: Duration = Duration::from_secs(5);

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
        Self {
            held: Vec::new(),
            settled: !cfg!(windows),
        }
    }

    /// 返回要转发给客户端的字节，以及是否刚刚确认这是启动查询（需要代答）。
    fn feed<'a>(&mut self, chunk: &'a [u8]) -> (Cow<'a, [u8]>, bool) {
        if self.settled {
            return (Cow::Borrowed(chunk), false);
        }
        let mut buf = std::mem::take(&mut self.held);
        buf.extend_from_slice(chunk);
        let common = buf
            .iter()
            .zip(CURSOR_QUERY)
            .take_while(|(a, b)| a == b)
            .count();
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

/// 一段滚动历史及其在整段历史字节流里的绝对位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySlice {
    /// `data` 第一个字节的绝对偏移（从会话创建起累计的 PTY 输出字节数）
    pub start: u64,
    pub data: Vec<u8>,
    /// `start` 之前还有更早的历史可拉
    pub has_more: bool,
}

pub struct Attachment {
    pub sub_id: u64,
    /// 写入客户端终端即可还原当前整屏（含光标、输入模式、标题）。
    pub snapshot: Vec<u8>,
    /// 滚动历史（累积的 PTY 输出字节）。挂接时补发给手机，让它能向上翻到断开期间的输出；
    /// 协议 10.3 起只发最近窗口，更早的历史用 [`Session::attach_history`] 翻页拉取。
    /// 应在 `snapshot` **之前**推给客户端：客户端先渲染历史（进入滚动缓冲），
    /// 再被 `snapshot` 重置成当前屏，用户即可向上翻。
    pub history: HistorySlice,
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
    pub cwd: String,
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
    /// 最近一段连续输出（间隔不超过 [`ATTENTION_QUIET`]）的起点
    burst_start: Instant,
    /// AI 工具自己报告的状态，见 [`crate::agent_state`]
    report: Option<AgentState>,
    report_mark: u64,
    /// 最近一次转为“等你”的时刻
    waiting_since: Option<Instant>,
    /// 写 PTY 的有界队列的发送端，由独立的写线程消费：程序不读输入、内核缓冲写满时 `write_all` 会一直阻塞，
    /// 不能让它卡住连接的消息循环（输出、摘除、结束会话、文件回执都在那里）。读取线程的启动查询代答也走这里。
    /// 进程退出时置空（[`record_exit`]）：之后拒绝输入，发送端释放，写线程随之结束，已结束但仍保留历史的会话不占线程。
    input: Option<std::sync::mpsc::SyncSender<Vec<u8>>>,
    /// 队列里还没写完的输入字节数（写线程写完一块减一块）。
    queued: Arc<std::sync::atomic::AtomicUsize>,
    /// 输入被拒绝过（队列满）且还没有被确认：之前的输入可能只写进去一部分，命令行里是残缺的内容。
    /// 记在会话上而不是界面上，界面重新挂接、换面板、换 TUI 都还看得到，直到有人确认（[`Session::ack_input_refusal`]）。
    refused: Option<Refusal>,
    /// 拒绝事件的递增代次：界面确认时带上它看到的代次，只清掉那一次，不会误清之后发生的新拒绝。
    refusal_seq: u64,
    /// PTY 主端。Unix 上进程退出时释放（[`record_exit`]）：历史会话只保留解析器里的画面与退出码，不再占着终端设备。
    /// Windows 的 ConPTY 不在退出时关闭（关闭它可能卡在没读完的输出上，且没法在这里验证），随会话释放。
    master: Option<Box<dyn MasterPty + Send>>,
    /// 子进程（会话首进程）的 PID，**只在它还没退出时有值**：退出（被等待线程发现）的那一刻就置空，
    /// 之后不会再向这个号码发信号，避免它被回收、复用后误伤别的进程。所有发信号的地方都在 State 锁里检查它。
    pid: Option<u32>,
    /// 这个会话拥有的进程组号（= 首进程的 PID，子进程是自己会话的组长）。**创建时就拥有**，
    /// 直到确认整个进程组都没了才放弃（首进程退出后，组里的后代可能还在）：之后的 kill、关闭、shutdown 都靠它找到后代。
    /// 组里还有成员时，内核不会把这个号码分给别的进程，所以回收首进程之后对它发信号仍然安全；
    /// 首进程退出后立刻检查一次，已经空了就放弃，不会让一个过期的组号留到以后。
    #[cfg(unix)]
    group: Option<u32>,
    /// Windows 上这个会话独占的 Job Object：首进程和后代都在里面，结束与收尾都以它的活动进程数为准。
    #[cfg(windows)]
    job: Option<Arc<crate::win_proc::Job>>,
    /// 强制结束的最早期限；重复 kill 取更早的（退出流程要缩短宽限期）。
    kill_deadline: Option<Instant>,
    /// 结束进程组/Job 失败的原因（强杀出错、或强杀之后仍有成员）。此时会话**不算收尾**，
    /// 管理记录留着，用户可以再次结束。
    kill_failed: Option<String>,
    /// 强杀之后等进程清空的最长时间。
    give_up: Duration,
    /// 已经安排了“超时后强制结束”，不重复安排。
    escalating: bool,
    /// 滚动历史：累积的 PTY 输出字节（推送第 0 步 / 滚动历史补取，docs/Competitive-Roadmap.md 0.2.0 #8）。
    /// 挂接时补发给手机，让它能向上翻到断开期间的输出。上限 [`HISTORY_LIMIT`]，超过丢弃最前面的字节。
    /// vt100 0.18 的 scrollback 只暴露行数、取不了内容（`visible_rows` 被 `take` 限制在可见屏），所以自己存一份。
    history: Vec<u8>,
    /// 从会话创建起累计写入 `history` 的总字节数（单调递增，不因丢弃最前面的字节而回退）。
    /// `history` 当前保存的是绝对区间 [history_total - history.len(), history_total)。
    history_total: u64,
}

/// 滚动历史切片：按绝对偏移切，不要求对齐转义序列。
/// 分页数据连续拼回去就是原始 PTY 字节流，客户端按顺序喂给同一个解析器即可。
///
/// `total` 是从会话创建起累计写入的总字节数，`history` 只保存最近的一段
/// （绝对区间 [total - history.len(), total)，更早的已被丢弃）。
fn slice_history(history: &[u8], total: u64, end: u64, max_bytes: usize) -> HistorySlice {
    let buf_start = total.saturating_sub(history.len() as u64);
    let end = end.min(total);
    if end <= buf_start {
        return HistorySlice {
            start: buf_start,
            data: Vec::new(),
            has_more: false,
        };
    }
    let start = end.saturating_sub(max_bytes as u64).max(buf_start);
    let from = (start - buf_start) as usize;
    let to = (end - buf_start) as usize;
    HistorySlice {
        start,
        data: history[from..to].to_vec(),
        has_more: start > buf_start,
    }
}

impl State {
    /// 取绝对区间 [end - max_bytes, end) 内的历史（受当前缓冲区范围限制）。
    fn history_slice(&self, end: u64, max_bytes: usize) -> HistorySlice {
        slice_history(&self.history, self.history_total, end, max_bytes)
    }
}

/// 输出安静这么久，认为这一段工作停下来了。
const ATTENTION_QUIET: Duration = Duration::from_secs(3);
/// 连续输出至少这么久才算“干过活”：启动画面、改尺寸重绘、按键回显都远短于它。
const ATTENTION_WORK: Duration = Duration::from_secs(3);

/// AI 工具干活时会持续刷新画面，做完或停下来等确认时安静下来。
/// `start`/`last` 是最近一段连续输出的起止，`seen` 是用户最后一次看着这个会话的时刻。
fn needs_attention(start: Instant, last: Instant, seen: Option<Instant>, now: Instant) -> bool {
    last.duration_since(start) >= ATTENTION_WORK
        && now.duration_since(last) >= ATTENTION_QUIET
        && seen.is_none_or(|seen| last > seen)
}

/// 滚动历史的上限（字节）。500 行输出约几十 KB，2 MiB 足够覆盖断开期间的输出；超过丢弃最前面的。
const HISTORY_LIMIT: usize = 2 * 1024 * 1024;

/// 往写线程的队列里排输入失败的原因。
enum Enqueue {
    /// 会话已退出（队列已关）。
    Exited,
    /// 队列满（块数或总字节数到上限）：程序很久没有读输入。
    Full,
    /// 写线程已经结束（写 PTY 失败）。
    Closed,
}

impl State {
    /// 把一块输入排进写线程的队列，立即返回。`limit` 为真时受 [`INPUT_BYTES`] 约束（用户输入）；
    /// 程序启动查询的代答很短，只受块数约束。字节数记在 `queued` 里，写线程写完一块减一块，增减始终成对。
    fn enqueue(&self, data: &[u8], limit: bool) -> Result<(), Enqueue> {
        self.enqueue_with(data, limit, || {})
    }

    /// [`State::enqueue`]；`between` 在“记账已经加上、还没入队”的那一刻调用，测试用它制造写线程收尾清零的交错。
    fn enqueue_with(
        &self,
        data: &[u8],
        limit: bool,
        between: impl FnOnce(),
    ) -> Result<(), Enqueue> {
        use std::sync::atomic::Ordering::Relaxed;
        use std::sync::mpsc::TrySendError;
        let tx = self.input.as_ref().ok_or(Enqueue::Exited)?;
        let queued = self.queued.load(Relaxed);
        if limit && queued > 0 && queued + data.len() > INPUT_BYTES {
            return Err(Enqueue::Full);
        }
        self.queued.fetch_add(data.len(), Relaxed);
        between();
        tx.try_send(data.to_vec()).map_err(|e| {
            sub_queued(&self.queued, data.len());
            match e {
                TrySendError::Full(_) => Enqueue::Full,
                TrySendError::Disconnected(_) => Enqueue::Closed,
            }
        })
    }

    fn resize_pty(&self, rows: u16, cols: u16) -> Result<()> {
        match &self.master {
            Some(m) => m.resize(pty_size(rows, cols)).context("resize pty"),
            None => Ok(()), // 已退出：没有终端可调整
        }
    }
}

/// 输入被拒绝过之后，下一次输入怎么处理。
#[derive(Debug, PartialEq, Eq)]
enum Gate {
    /// 单独一个 Ctrl-C：用户在清掉这一行，解除门控并送出。
    ClearsLine,
    /// 其余一切输入：命令行可能是残缺的，输入暂停，不送出。
    Hold,
}

/// 门控被触发时给客户端看的原因。
pub const HELD_MESSAGE: &str = "earlier input was refused, so the command line may be incomplete; input is paused: press Ctrl-C to clear the line first";
/// 第一次被拒绝就把恢复方法带上：用户不必先试一次回车才知道要按 Ctrl-C。
pub const REFUSED_MESSAGE: &str = "terminal is not accepting input (input queue full); the command line may be incomplete, input is paused: press Ctrl-C to clear the line";

/// 一次输入被拒绝。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// 递增代次，见 [`Session::ack_input_refusal`]。
    pub seq: u64,
    pub why: String,
}

/// 被拒绝之后的门控：**除单独一个 Ctrl-C 之外，一切输入都暂停**，直到用户清行（Ctrl-C）或在界面上确认。
/// 以前的做法是枚举“能提交命令行的字节”（回车、Ctrl-D、Ctrl-O、Ctrl-X，后来又加上随终端配置变化的 EOF/EOL、ISTRIP），
/// 一轮轮被真实终端的新反例绕过：Zsh 默认的 `Esc a`（accept-and-hold）两个字节分开发都能执行现有命令行，
/// 而这类“跨消息的编辑器绑定”靠逐字节判断根本拦不住。命令行里是什么、哪个按键会提交它，取决于 Shell 和它的配置，
/// 宿主机没有办法完整知道——所以不再猜：暂停输入，用户用 Ctrl-C 清行后再继续。
fn refusal_gate(data: &[u8]) -> Gate {
    if data == [0x03] {
        Gate::ClearsLine
    } else {
        Gate::Hold
    }
}

pub struct Session {
    /// 启动目录，空串表示沿用宿主机程序的目录
    cwd: String,
    pub id: u64,
    pub name: String,
    /// 这个会话的 PTY 在进程表里显示的终端名（如 `ttys012`、`pts/3`）。会话里的进程不能被当成“别的终端里的工具”去接管。
    pub tty: Option<String>,
    /// 启动时刻，用来认出本会话写下的日志
    pub(crate) started: std::time::SystemTime,
    state_file: Option<std::path::PathBuf>,
    state: Arc<Mutex<State>>,
}

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v.max(1)).unwrap()
}

fn pty_size(rows: u16, cols: u16) -> PtySize {
    PtySize {
        rows: rows.max(1),
        cols: cols.max(1),
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// 子进程已退出：记下退出码并通知订阅者；之后订阅者不再收到事件。
fn record_exit(st: &Arc<Mutex<State>>, code: Option<i32>) {
    let mut s = st.lock().unwrap();
    s.exit = Some(code);
    s.input = None;
    // 会话已结束：没有命令行需要处理了，别留着一个永远不会被确认的“输入被拒绝”
    s.refused = None;
    s.pid = None;
    // 释放 master：Unix 释放 PTY；Windows 关闭 pseudoconsole 也让阻塞在输出管道上的读线程结束。
    s.master = None;
    for (_, tx) in s.subs.drain() {
        let _ = tx.try_send(SessionEvent::Exited(code));
    }
}

/// Windows 的 ConPTY 没有文件结束信号：子进程退出后输出管道不会关闭，而且最后一帧往往在子进程退出
/// **之后**才画出来（实测晚十几毫秒）。所以子进程退出后先等输出安静下来，再报告会话结束，
/// 否则订阅者会在结尾的输出送到之前就收到退出事件。
#[cfg(windows)]
const OUTPUT_QUIET: Duration = Duration::from_millis(150);

/// 等到距离上一次输出已经过去 [`OUTPUT_QUIET`]，但最多等 `max`：
/// 后台子进程持续输出时不能无限等下去，否则会话永远不会报告结束。
#[cfg(windows)]
fn wait_for_output_to_settle(st: &Arc<Mutex<State>>, max: Duration) {
    let deadline = Instant::now() + max;
    loop {
        let quiet_left = OUTPUT_QUIET.saturating_sub(st.lock().unwrap().last_output.elapsed());
        if quiet_left.is_zero() {
            return;
        }
        let left = quiet_left.min(deadline.saturating_duration_since(Instant::now()));
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left);
    }
}

/// 在状态锁内生成整屏快照：尺寸与当前不同时先调整 PTY，程序随后重绘的内容会作为实时输出跟上。
/// 任一维为 0：只取画面，不改尺寸。
/// vt100 的 state_formatted 只含内容与输入模式，不含屏幕切换序列：
/// 先让客户端进入或离开备用屏幕，再还原内容，否则全屏程序会画到主屏幕上并污染它。
fn make_snapshot(s: &mut State, rows: u16, cols: u16) -> Result<Vec<u8>> {
    if s.exit.is_none() && rows > 0 && cols > 0 && s.size != (rows, cols) {
        s.resize_pty(rows, cols)?;
        s.parser.set_size(nz(rows), nz(cols));
        s.size = (rows, cols);
    }
    let screen = s.parser.screen();
    let mut snapshot: Vec<u8> = Vec::new();
    snapshot.extend_from_slice(if screen.alternate_screen() {
        b"\x1b[?1049h"
    } else {
        b"\x1b[?1049l"
    });
    snapshot.extend_from_slice(screen.state_formatted().as_bytes());
    Ok(snapshot)
}

/// 在状态锁内登记一份新订阅；会话已结束时不再登记，events 立即关闭。
fn subscribe(s: &mut State) -> (u64, mpsc::Receiver<SessionEvent>, Option<Option<i32>>) {
    let (tx, events) = mpsc::channel(SUB_QUEUE);
    let sub_id = s.next_sub;
    s.next_sub += 1;
    let exited = s.exit;
    if exited.is_none() {
        s.subs.insert(sub_id, tx);
    }
    (sub_id, events, exited)
}

impl Session {
    /// 创建会话。每一步获得的资源与失败时的回收：
    /// - 打开 PTY：随作用域关闭
    /// - 启动子进程：[`ChildGuard`] 对整组 SIGKILL 并回收
    /// - 复制描述符 / 读写线程：置停止标志，线程一轮 poll 内结束
    /// - 等待线程：未启动成功则仍由 [`ChildGuard`] 回收
    pub fn spawn(id: u64, name: &str, spec: SpawnSpec) -> Result<Arc<Session>> {
        let (rows, cols) = (spec.rows.max(1), spec.cols.max(1));
        let pair = native_pty_system()
            .openpty(pty_size(rows, cols))
            .context("open pty")?;

        let mut cmd = CommandBuilder::new(&spec.program);
        cmd.args(&spec.args);
        if let Some(cwd) = &spec.cwd {
            // 收口：无论 cwd 来自协议、rd-spawn 还是外部进程接管，都去掉 Windows 的 \\?\ 前缀，
            // 否则 ConPTY 里启动的 cmd.exe 会把它当 UNC 拒绝并回退到系统目录。
            cmd.cwd(crate::simplified_path(cwd.clone()));
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        // 覆盖从外层会话继承来的值
        let state_file = crate::agent_state::state_file(id);
        if let Some(f) = &state_file {
            let _ = std::fs::remove_file(f);
            cmd.env(crate::agent_state::STATE_FILE_ENV, f);
            cmd.args(crate::agent_state::extra_args(&spec.program, &spec.args, f));
        }
        let child = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| format!("spawn {}", spec.program))?;
        // 必须丢弃 slave 端，否则子进程退出后 master 读不到 EOF
        drop(pair.slave);
        // 从这一刻起子进程已经在跑：任何后续失败都由守卫结束并回收它
        #[allow(unused_mut)] // Windows 上要把 Job 挂到守卫里
        let mut guard = ChildGuard::new(child);

        // Windows：给会话建一个独占 Job，把首进程放进去；之后派生的后代自动继承 Job。
        // 加入失败就结束并回收子进程，不降级成只结束首进程。
        #[cfg(windows)]
        let job = {
            let pid = guard.pid().ok_or_else(|| anyhow!("child has no pid"))?;
            let job = Arc::new(crate::win_proc::Job::new().context("create job")?);
            job.kill_on_close().context("configure job")?;
            guard.attach_job(job.clone());
            job.assign(pid)
                .with_context(|| format!("assign pid {pid} to job"))?;
            job
        };

        // portable-pty 只在 Unix 上提供终端设备名；Windows 的 ConPTY 没有，也不需要（外部会话发现按 Job 后代排除）
        #[cfg(unix)]
        let tty = pair.master.tty_name().and_then(|p| {
            p.to_str()
                .map(|s| s.strip_prefix("/dev/").unwrap_or(s).to_string())
        });
        #[cfg(not(unix))]
        let tty: Option<String> = None;

        let (input, input_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(INPUT_QUEUE);
        let queued = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        #[cfg(unix)]
        let io_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));

        // Unix：自己复制主端描述符做可取消的读写（见 ptyio）；Windows：用 portable-pty 的读写器
        #[cfg(unix)]
        let (reader_file, writer_file) = {
            let fd = pair
                .master
                .as_raw_fd()
                .ok_or_else(|| anyhow!("pty master has no fd"))?;
            let (r, w) = (
                ptyio::dup_fd(fd).context("dup pty reader")?,
                ptyio::dup_fd(fd).context("dup pty writer")?,
            );
            ptyio::set_nonblocking(fd).context("set pty nonblocking")?;
            (r, w)
        };
        #[cfg(windows)]
        let (mut reader, mut writer): (
            Box<dyn std::io::Read + Send>,
            Box<dyn std::io::Write + Send>,
        ) = (
            pair.master.try_clone_reader().context("clone pty reader")?,
            pair.master.take_writer().context("take pty writer")?,
        );

        let state = Arc::new(Mutex::new(State {
            parser: vt100::Parser::new(nz(rows), nz(cols), SCROLLBACK),
            subs: HashMap::new(),
            next_sub: 1,
            exit: None,
            size: (rows, cols),
            last_output: Instant::now(),
            burst_start: Instant::now(),
            report: None,
            report_mark: 0,
            waiting_since: None,
            input: Some(input),
            queued: queued.clone(),
            refused: None,
            refusal_seq: 0,
            master: Some(pair.master),
            pid: guard.pid(),
            #[cfg(unix)]
            group: guard.pid(),
            #[cfg(windows)]
            job: Some(job.clone()),
            kill_deadline: None,
            kill_failed: None,
            give_up: KILL_GIVE_UP,
            escalating: false,
            history: Vec::new(),
            history_total: 0,
        }));

        // 之后的步骤任何一步失败：先让已经启动的读写线程停下，再返回错误（守卫随后结束子进程）
        let started = (|| -> Result<()> {
            #[cfg(unix)]
            {
                let (stop, queued) = (io_stop.clone(), queued.clone());
                std::thread::Builder::new()
                    .name(format!("pty-writer-{id}"))
                    .spawn(move || ptyio::write_loop(writer_file, input_rx, &stop, &queued))
                    .context("spawn writer thread")?;
            }
            #[cfg(windows)]
            {
                let queued = queued.clone();
                std::thread::Builder::new()
                    .name(format!("pty-writer-{id}"))
                    .spawn(move || {
                        // 会话被丢弃（发送端全部关闭）或 PTY 写失败（进程已退出）就结束
                        use std::io::Write as _;
                        while let Ok(data) = input_rx.recv() {
                            let ok = writer.write_all(&data).and_then(|_| writer.flush()).is_ok();
                            sub_queued(&queued, data.len());
                            if !ok {
                                break;
                            }
                        }
                    })
                    .context("spawn writer thread")?;
            }

            // 读取线程读完输出（或被停止）时放开 `done_tx`，等待线程据此知道输出已经排空
            let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
            let (st, reply_st) = (state.clone(), state.clone());
            #[cfg(unix)]
            let stop = io_stop.clone();
            std::thread::Builder::new()
                .name(format!("pty-reader-{id}"))
                .spawn(move || {
                    let _done = done_tx;
                    let mut startup = StartupQuery::new();
                    let forward = |st: &Arc<Mutex<State>>, chunk: &[u8]| {
                        let mut s = st.lock().unwrap();
                        // 会话已经报告退出：画面与快照不再变化（挂接的用户已经收到退出事件，之后挂接的看到的是同一份）
                        if s.exit.is_some() {
                            return;
                        }
                        s.parser.process(chunk);
                        let now = Instant::now();
                        if now.duration_since(s.last_output) >= ATTENTION_QUIET {
                            s.burst_start = now;
                        }
                        s.last_output = now;
                        // 滚动历史补取（0.2.0 #8）：累积输出字节，挂接时补发给手机。
                        // 超上限丢弃最前面的字节（保留最近的）；绝对偏移继续累加。
                        s.history_total += chunk.len() as u64;
                        s.history.extend_from_slice(chunk);
                        if s.history.len() > HISTORY_LIMIT {
                            let drop = s.history.len() - HISTORY_LIMIT;
                            s.history.drain(..drop);
                        }
                        // 队列满或对端已关闭：丢弃该订阅者，PTY 读取继续
                        s.subs.retain(|_, tx| {
                            tx.try_send(SessionEvent::Output(chunk.to_vec())).is_ok()
                        });
                    };
                    let mut on_chunk = |chunk: &[u8]| {
                        let (data, reply) = startup.feed(chunk);
                        if reply {
                            // 代答失败（比如子程序已经退出）无所谓：查询方已经不在了
                            let _ = reply_st.lock().unwrap().enqueue(CURSOR_REPLY, false);
                        }
                        forward(&st, &data);
                    };
                    #[cfg(unix)]
                    {
                        // 对端关闭（读到 EOF）时，把扣下的半截查询也放出去；被停止则不再处理
                        if ptyio::read_loop(&reader_file, &stop, &mut on_chunk)
                            == ptyio::ReadEnd::Eof
                        {
                            let rest = startup.flush();
                            if !rest.is_empty() {
                                forward(&st, &rest);
                            }
                        }
                    }
                    #[cfg(windows)]
                    {
                        use std::io::Read as _;
                        let mut buf = vec![0u8; READ_CHUNK];
                        loop {
                            match reader.read(&mut buf) {
                                Ok(0) | Err(_) => {
                                    let rest = startup.flush();
                                    if !rest.is_empty() {
                                        forward(&st, &rest);
                                    }
                                    break;
                                }
                                Ok(n) => on_chunk(&buf[..n]),
                            }
                        }
                    }
                })
                .context("spawn reader thread")?;

            let st = state.clone();
            let slot = guard.slot();
            #[cfg(unix)]
            let (pid, stop) = (guard.pid(), io_stop.clone());
            std::thread::Builder::new()
                .name(format!("pty-wait-{id}"))
                .spawn(move || {
                    let Some(mut child) = slot.lock().unwrap().take() else {
                        return;
                    };
                    #[cfg(unix)]
                    settle_exit(&st, pid, &done_rx, DRAIN_AFTER_EXIT, &stop, move || {
                        child.wait().ok().map(|status| status.exit_code() as i32)
                    });
                    // Windows：子进程退出后 ConPTY 的输出管道不会关闭，读取线程读不到 EOF，所以由这里等进程句柄
                    #[cfg(windows)]
                    {
                        let _ = &done_rx;
                        let code = child.wait().ok().map(|status| status.exit_code() as i32);
                        wait_for_output_to_settle(&st, DRAIN_AFTER_EXIT);
                        record_exit(&st, code);
                        settle_job_after_exit(&st);
                    }
                })
                .context("spawn waiter thread")?;
            Ok(())
        })();
        if let Err(e) = started {
            #[cfg(unix)]
            io_stop.store(true, std::sync::atomic::Ordering::Relaxed);
            return Err(e);
        }

        guard.disarm();
        let cwd = spec
            .cwd
            .as_ref()
            .map(|p| crate::simplified_path(p.clone()).display().to_string())
            .unwrap_or_default();
        Ok(Arc::new(Session {
            started: std::time::SystemTime::now(),
            state_file,
            cwd,
            id,
            name: name.to_string(),
            tty,
            state,
        }))
    }

    /// 挂接：在同一把锁内取快照并登记订阅，保证快照与后续实时输出之间既无缺口也无重复。
    /// 尺寸与当前不同时会先调整 PTY，程序随后重绘的内容会作为实时输出跟上。
    /// 带回全量滚动历史（旧客户端行为）；新协议见 [`Session::attach_with_history`]。
    pub fn attach(&self, rows: u16, cols: u16) -> Result<Attachment> {
        self.attach_with_history(rows, cols, None)
    }

    /// 挂接并按 `history_limit` 截取最近的滚动历史窗口（`None` 为全量，`Some(0)` 只取快照）。
    pub fn attach_with_history(
        &self,
        rows: u16,
        cols: u16,
        history_limit: Option<usize>,
    ) -> Result<Attachment> {
        let mut s = self.state.lock().unwrap();
        let snapshot = make_snapshot(&mut s, rows, cols)?;
        let limit = history_limit.unwrap_or(usize::MAX);
        let history = s.history_slice(s.history_total, limit);
        let (sub_id, events, exited) = subscribe(&mut s);
        Ok(Attachment {
            sub_id,
            snapshot,
            history,
            size: s.size,
            exited,
            events,
        })
    }

    /// 翻页挂接：取整屏快照、绝对偏移 `before` 之前的一段历史，并换一份新订阅。
    /// 与 [`Session::attach`] 一样在同一把锁内完成快照、历史与订阅切换，
    /// 保证客户端重建终端后收到的实时输出既不缺也不重。
    pub fn attach_history(
        &self,
        rows: u16,
        cols: u16,
        before: u64,
        max_bytes: usize,
    ) -> Result<Attachment> {
        let mut s = self.state.lock().unwrap();
        let snapshot = make_snapshot(&mut s, rows, cols)?;
        let history = s.history_slice(before, max_bytes);
        let (sub_id, events, exited) = subscribe(&mut s);
        Ok(Attachment {
            sub_id,
            snapshot,
            history,
            size: s.size,
            exited,
            events,
        })
    }

    /// 这个会话干完一段活停下来了，而用户在 `seen` 之后还没看过。
    pub fn needs_attention(&self, seen: Option<Instant>) -> bool {
        let s = self.state.lock().unwrap();
        match s.report {
            Some(AgentState::Busy) => false,
            Some(AgentState::Waiting) => s
                .waiting_since
                .is_some_and(|t| seen.is_none_or(|seen| seen < t)),
            _ => needs_attention(s.burst_start, s.last_output, seen, Instant::now()),
        }
    }

    /// 记下工具报告的状态。`mark` 区分两次“等你”；第一次报告就是“等你”不算（刚打开，还没干过活）。
    pub fn report(&self, state: AgentState, mark: u64) {
        let mut s = self.state.lock().unwrap();
        let turned = match s.report {
            None => false,
            Some(old) => old != AgentState::Waiting || s.report_mark != mark,
        };
        if state == AgentState::Waiting && turned {
            s.waiting_since = Some(Instant::now());
        }
        s.report = Some(state);
        s.report_mark = mark;
    }

    /// 读不到工具的状态了：回到按输出判断。
    pub(crate) fn clear_report(&self) {
        self.state.lock().unwrap().report = None;
    }

    /// 这个会话里的进程写状态用的文件。
    pub fn state_file(&self) -> Option<&std::path::Path> {
        self.state_file.as_deref()
    }

    /// 实际的工作目录：没指定时沿用宿主机程序的。
    pub(crate) fn work_dir(&self) -> std::path::PathBuf {
        if self.cwd.is_empty() {
            std::env::current_dir().unwrap_or_default()
        } else {
            self.cwd.clone().into()
        }
    }

    pub fn detach(&self, sub_id: u64) {
        self.state.lock().unwrap().subs.remove(&sub_id);
    }

    /// 把输入交给写线程，立即返回：队列满说明程序长时间不读输入（明确报错，不无限堆积也不阻塞调用方）。
    ///
    /// **提交门控在这里做**（所有客户端——本机桌面、TUI、手机、远程桌面——共用这一道，检查和入队在同一把锁内完成）：
    /// 之前有输入被拒绝过，命令行里可能是残缺的内容，这时**一切输入都暂停**，不排队（见 [`refusal_gate`]）；
    /// 单独一个 Ctrl-C 视为用户在清掉这一行，解除门控并照常送出；界面上的人工确认也可以解除。
    pub fn write_input(&self, data: &[u8]) -> Result<()> {
        let mut s = self.state.lock().unwrap();
        if s.refused.is_some() {
            match refusal_gate(data) {
                Gate::Hold => return Err(anyhow!("{HELD_MESSAGE}")),
                Gate::ClearsLine => s.refused = None,
            }
        }
        let why = match s.enqueue(data, true) {
            Ok(()) => return Ok(()),
            // 已退出：界面本来就知道，不算“被拒绝”，也没有残缺命令要处理
            Err(Enqueue::Exited) => return Err(anyhow!("write to pty: the session has exited")),
            Err(Enqueue::Full) => anyhow!("{REFUSED_MESSAGE}"),
            Err(Enqueue::Closed) => anyhow!("write to pty: session is closed"),
        };
        s.refusal_seq += 1;
        let seq = s.refusal_seq;
        s.refused = Some(Refusal {
            seq,
            why: format!("{why}"),
        });
        Err(why)
    }

    /// 排在队列里、还没写进终端的输入字节数（诊断与测试用）。
    pub fn pending_input_bytes(&self) -> usize {
        self.state
            .lock()
            .unwrap()
            .queued
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// 最近一次被拒绝的输入的原因；没有未确认的拒绝为 `None`。
    pub fn input_refusal(&self) -> Option<Refusal> {
        self.state.lock().unwrap().refused.clone()
    }

    /// 用户已经知道输入被拒绝过并处理了命令行（确认继续；清行用单独一个 Ctrl-C，由 [`Session::write_input`] 处理）。
    /// 只在当前拒绝仍是 `seq` 那一次时才清掉：界面显示的是第 N 次，用户确认的就是第 N 次；
    /// 确认的同时另一个客户端又发生了新的拒绝（代次变了），新的这次仍然保持，回车继续被拦。
    pub fn ack_input_refusal(&self, seq: u64) {
        let mut s = self.state.lock().unwrap();
        if s.refused.as_ref().is_some_and(|r| r.seq == seq) {
            s.refused = None;
        }
    }

    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        let (rows, cols) = (rows.max(1), cols.max(1));
        let mut s = self.state.lock().unwrap();
        if s.exit.is_some() || s.size == (rows, cols) {
            return Ok(());
        }
        tracing::debug!(
            "session {} resize {:?} -> {:?}（{} 个挂接）",
            self.id,
            s.size,
            (rows, cols),
            s.subs.len()
        );
        s.resize_pty(rows, cols)?;
        s.parser.set_size(nz(rows), nz(cols));
        s.size = (rows, cols);
        Ok(())
    }

    /// 结束会话，立即返回：先发 SIGHUP 让程序自己收尾，[`KILL_GRACE`] 后还没退出就强制结束，
    /// 程序忽略 SIGHUP 也一定会结束。会话是否真的结束以 [`Session::is_running`] 为准。
    /// 已经退出的会话什么也不做（不会向已回收的 PID 发信号）。
    pub fn kill(&self) -> Result<()> {
        self.kill_with_grace(KILL_GRACE)
    }

    /// 结束会话的整个进程组：先对整组发 SIGHUP；`grace` 之后组里还有人（程序忽略 SIGHUP、或后代还在）
    /// 就对整组 SIGKILL。会话从创建起就拥有这个进程组，所以首进程已经退出（自然退出或 kill 过）、后代还在也照样处理。
    /// 后代如果自己换了进程组或会话（作业控制的前台任务、`setsid` 出去的守护进程），不在这个范围；
    /// 它们靠终端挂断时内核给前台进程组的 SIGHUP 收场。
    /// 信号发不出去、或强杀之后组里仍有成员：不会当成成功，原因见 [`Session::termination_failure`]，记录保留，可以再次调用。
    #[cfg(unix)]
    pub fn kill_with_grace(&self, grace: Duration) -> Result<()> {
        begin_group_kill(&self.state, grace, format!("pty-kill-{}", self.id))
            .map_err(|e| anyhow!("kill: {e}"))
    }

    /// Windows：先向 PTY 写一个 Ctrl-C 让程序有机会收尾；`grace` 后 Job 里还有进程就 `TerminateJobObject`
    /// 结束整棵树。Job 清空才算收尾，失败原因见 [`Session::termination_failure`]。
    #[cfg(windows)]
    pub fn kill_with_grace(&self, grace: Duration) -> Result<()> {
        begin_job_kill(&self.state, grace, format!("pty-kill-{}", self.id))
            .map_err(|e| anyhow!("kill: {e}"))
    }

    /// 结束并等它真的结束（最多 `grace` 加几秒）；返回是否已经结束。会阻塞调用线程，只给退出流程用。
    pub fn terminate(&self, grace: Duration) -> bool {
        let _ = self.kill_with_grace(grace);
        let deadline = Instant::now() + grace + Duration::from_secs(6);
        while !self.is_settled() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        self.is_settled()
    }

    /// 结束进程组失败的原因：发 SIGKILL 出错，或 SIGKILL 之后进程组里仍有成员。没有失败为 `None`。
    pub fn termination_failure(&self) -> Option<String> {
        self.state.lock().unwrap().kill_failed.clone()
    }

    /// 会话已经退出，并且它的进程组确认已经没有成员（进程组号随之放弃）。
    /// 关闭会话要等它为真才能把管理记录拿掉；`is_running` 为假但进程组里还有后代、或强杀失败时，它为假。
    pub fn is_settled(&self) -> bool {
        let s = self.state.lock().unwrap();
        #[cfg(unix)]
        {
            // 失败还在（哪怕已经没有组号：失去观察能力、放弃了组号）就不算收尾：进程可能还在
            s.exit.is_some() && s.group.is_none() && s.kill_failed.is_none()
        }
        #[cfg(windows)]
        {
            s.exit.is_some() && s.job.is_none() && s.kill_failed.is_none()
        }
    }

    /// 还在运行的会话首进程 PID；已退出（含已被回收）为 `None`。
    pub fn pid(&self) -> Option<u32> {
        self.state.lock().unwrap().pid
    }

    /// 进程 `pid` 是否在这个会话里：首进程本身，或它的后代（同一个 PTY 会话）。
    /// Unix 看会话号：会话的首进程自己 `setsid`，它名下的进程会话号都等于首进程的 PID；
    /// 后代自己再 `setsid` 出去的（守护进程）不算。已退出的会话没有首进程，返回假。
    pub fn owns_pid(&self, pid: u32) -> bool {
        #[cfg(unix)]
        {
            let Some(leader) = self.pid() else {
                return false;
            };
            // SAFETY: getsid 只读，查询任意 pid 的会话号；失败返回 -1。
            leader == pid || unsafe { libc::getsid(pid as libc::pid_t) } == leader as libc::pid_t
        }
        #[cfg(windows)]
        {
            self.job_pids().contains(&pid)
        }
    }

    /// Windows：这个会话 Job 里当前所有 PID（含首进程与后代），用于外部工具发现时排除宿主机自己的会话。
    #[cfg(windows)]
    pub fn job_pids(&self) -> Vec<u32> {
        self.state
            .lock()
            .unwrap()
            .job
            .as_ref()
            .map(|j| j.process_ids())
            .unwrap_or_default()
    }

    #[cfg(not(windows))]
    pub fn job_pids(&self) -> Vec<u32> {
        Vec::new()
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
            cwd: self.cwd.clone(),
        }
    }

    pub fn is_running(&self) -> bool {
        self.state.lock().unwrap().exit.is_none()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // 会话对象被丢弃（移除、宿主机退出）时还没退出的进程要结束；强制结束由独立线程兜底，不阻塞这里
        let _ = self.kill();
    }
}

/// 等子进程退出并收尾（等待线程的全部工作，单独成函数以便不起真实 PTY 就能测）：
/// 1. 等首进程退出但不回收；2. **立刻**把 PID 置空（此后不再把它当“活着的首进程”）；
/// 3. 最多等 `drain` 让读取线程读完剩下的输出（读取线程结束会放开 `done` 的发送端）；
/// 4. 置读写线程的停止标志，并再等它们真的结束（一轮 poll），之后才报告退出——
///    否则退出事件发出之后读取线程还会把最后一批输出写进画面，已经挂接的用户收不到、之后挂接的看到不同的快照；
/// 5. 回收并报告会话结束；6. 检查进程组：首进程退出后组里还有成员（后代），按和 kill 相同的流程收尾
///    （会话结束了，它名下的进程不留下来当孤儿）。
///
/// 第 1 步出错（比如已经被别处回收）时没法判断进程是否真的退出：不能提前置停止标志（进程可能还在跑，
/// 读写线程停了它就失去终端），先阻塞回收到它退出，再收尾。
#[cfg(unix)]
fn settle_exit(
    st: &Arc<Mutex<State>>,
    pid: Option<u32>,
    done: &std::sync::mpsc::Receiver<()>,
    drain: Duration,
    stop: &std::sync::atomic::AtomicBool,
    reap: impl FnOnce() -> Option<i32>,
) {
    use std::sync::atomic::Ordering::Relaxed;
    if pid.is_none_or(wait_exited_without_reaping) {
        st.lock().unwrap().pid = None;
        let _ = done.recv_timeout(drain);
        stop.store(true, Relaxed);
        // 读写线程每轮 poll 都看停止标志；等读取线程结束（它放开发送端）再报告，上限几轮
        let _ = done.recv_timeout(Duration::from_millis(ptyio::POLL_MS as u64 * 5));
        let code = reap();
        st.lock().unwrap().pid = None;
        record_exit(st, code);
    } else {
        let code = reap(); // 阻塞到进程退出
        st.lock().unwrap().pid = None;
        stop.store(true, Relaxed);
        let _ = done.recv_timeout(Duration::from_millis(ptyio::POLL_MS as u64 * 5));
        record_exit(st, code);
    }
    settle_group_after_exit(st);
}

/// 首进程已经退出并回收：进程组里已经没人就放弃组号；还有成员就按 kill 的流程结束它们。
#[cfg(unix)]
fn settle_group_after_exit(st: &Arc<Mutex<State>>) {
    // 检查与放弃组号在同一把锁内：之间插进来的 kill 不会被漏掉（它会把 escalating 置位，这里就不放弃）
    {
        let mut s = st.lock().unwrap();
        let Some(group) = s.group else { return };
        if s.escalating {
            return; // 已经有升级线程在管（kill 过）：它会等到组清空
        }
        if group_is_gone(group) {
            if s.pid.is_none() {
                s.group = None;
                s.kill_deadline = None;
                s.kill_failed = None;
            }
            return;
        }
    }
    let _ = begin_group_kill(st, KILL_GRACE, "pty-kill-orphans".into());
}

/// 对进程组发 SIGHUP 并安排强制结束（见 [`Session::kill_with_grace`]）。
#[cfg(unix)]
fn begin_group_kill(st: &Arc<Mutex<State>>, grace: Duration, name: String) -> std::io::Result<()> {
    let mut s = st.lock().unwrap();
    let Some(group) = s.group else {
        return Ok(());
    };
    if !s.escalating && s.pid.is_none() && group_is_gone(group) {
        s.group = None;
        s.kill_deadline = None;
        s.kill_failed = None;
        return Ok(());
    }
    let deadline = Instant::now() + grace;
    s.kill_deadline = Some(s.kill_deadline.map_or(deadline, |d| d.min(deadline)));
    if s.escalating {
        return Ok(());
    }
    s.kill_failed = None;
    if let Err(e) = send_group_signal(group, libc::SIGHUP) {
        if e.kind() == std::io::ErrorKind::InvalidInput {
            s.kill_failed = Some(format!("SIGHUP to process group {group} refused: {e}"));
            s.kill_deadline = None;
            return Err(e);
        }
    }
    s.escalating = true;
    drop(s);
    let st2 = st.clone();
    if std::thread::Builder::new()
        .name(name)
        .spawn(move || escalate_kill(st2))
        .is_err()
    {
        let _ = send_group_signal(group, libc::SIGKILL);
        st.lock().unwrap().escalating = false;
    }
    Ok(())
}

/// 对整个进程组发信号。组已经没有成员（ESRCH）当成成功。
/// 调用方在 State 锁内确认过这个组号还属于我们：首进程没被回收（僵尸占着组号），或它回收后组里仍有成员
/// （组里有成员时内核不会把这个号码分给别的进程）。
#[cfg(unix)]
fn send_group_signal(group: u32, sig: libc::c_int) -> std::io::Result<()> {
    // 最后一道保险：绝不向 0/1 号组、也绝不向宿主机自己所在的进程组发信号——会话的进程组是它自己 setsid 出来的，
    // 不可能是这些；真出现了说明组号记错了，宁可报错也不能把宿主机自己（或整个容器）带走。
    // SAFETY: getpgrp 没有参数，只读。
    if group <= 1 || group > i32::MAX as u32 || group as libc::pid_t == unsafe { libc::getpgrp() } {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("refusing to signal process group {group}"),
        ));
    }
    #[cfg(test)]
    tests_support::record_signal(group, sig);
    // SAFETY: killpg(2) 只按组号发信号，不涉及内存。
    if unsafe { libc::killpg(group as libc::pid_t, sig) } == 0 {
        return Ok(());
    }
    let e = std::io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::ESRCH) {
        Ok(())
    } else {
        Err(e)
    }
}

/// 进程组里已经一个成员都没有（连僵尸也没有）。
#[cfg(unix)]
fn group_is_gone(group: u32) -> bool {
    // SAFETY: 信号 0 只检查组是否存在。
    unsafe {
        libc::killpg(group as libc::pid_t, 0) != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
}

/// 阻塞到进程退出，但**不回收**（留着僵尸）：这样“进程已退出”与“PID 可能被复用”之间没有空档，
/// 调用方在它返回后先把 PID 置空，再回收。返回 `false` 表示没能等到（ECHILD 等），进程状态未知。
#[cfg(unix)]
fn wait_exited_without_reaping(pid: u32) -> bool {
    loop {
        // SAFETY: 全零的 siginfo_t 是合法的初始值，waitid 只往里写。
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let r = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if r == 0 {
            return true;
        }
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return false;
        }
    }
}

/// 强制结束升级：每 20ms 检查一次，整组清空则放弃组号；到期发 SIGKILL；超过 `give_up` 仍有成员则记为失败。
#[cfg(unix)]
fn escalate_kill(st: Arc<Mutex<State>>) {
    let mut killed_at: Option<Instant> = None;
    let mut sigkill_error: Option<String> = None;
    loop {
        {
            let mut s = st.lock().unwrap();
            let Some(group) = s.group else {
                s.escalating = false;
                return;
            };
            let now = Instant::now();
            if s.pid.is_none() && group_is_gone(group) {
                s.group = None;
                s.kill_deadline = None;
                s.kill_failed = None;
                s.escalating = false;
                return;
            }
            if killed_at.is_none() && s.kill_deadline.is_some_and(|d| now >= d) {
                if let Err(e) = send_group_signal(group, libc::SIGKILL) {
                    sigkill_error = Some(format!("SIGKILL failed: {e}"));
                }
                killed_at = Some(now);
            }
            if killed_at.is_some_and(|t| now.duration_since(t) >= s.give_up) {
                let secs = s.give_up.as_secs_f32();
                let detail = sigkill_error
                    .as_deref()
                    .map(|e| format!(" ({e})"))
                    .unwrap_or_default();
                s.kill_failed = Some(format!(
                    "process group {group} still has members {secs:.0}s after SIGKILL{detail}"
                ));
                s.kill_deadline = None;
                s.escalating = false;
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(windows)]
fn settle_job_after_exit(st: &Arc<Mutex<State>>) {
    // 首进程已经退出：Job 里没有别的进程就释放 Job；还有后代就按 kill 的流程结束它们。
    {
        let mut s = st.lock().unwrap();
        let Some(job) = s.job.clone() else { return };
        if s.escalating {
            return; // 已经有升级线程在管
        }
        match job.active_processes() {
            Some(0) => {
                s.job = None;
                s.kill_deadline = None;
                s.kill_failed = None;
                return;
            }
            _ => {}
        }
    }
    let _ = begin_job_kill(st, KILL_GRACE, "pty-kill-orphans".into());
}

/// 对 Job 发 Ctrl-C 并安排超时强杀（见 Windows [`Session::kill_with_grace`]）。
#[cfg(windows)]
fn begin_job_kill(st: &Arc<Mutex<State>>, grace: Duration, name: String) -> anyhow::Result<()> {
    let mut s = st.lock().unwrap();
    let Some(job) = s.job.clone() else {
        return Ok(());
    };
    if !s.escalating && s.pid.is_none() && job.active_processes() == Some(0) {
        s.job = None;
        s.kill_deadline = None;
        s.kill_failed = None;
        return Ok(());
    }
    let deadline = Instant::now() + grace;
    s.kill_deadline = Some(s.kill_deadline.map_or(deadline, |d| d.min(deadline)));
    if s.escalating {
        return Ok(());
    }
    s.kill_failed = None;
    // 先给程序一个收尾机会：往 PTY 队列排一个 Ctrl-C（不阻塞；进程已退出或队列满时忽略）。
    let _ = s.enqueue(&[0x03], false);
    s.escalating = true;
    drop(s);
    let st2 = st.clone();
    if std::thread::Builder::new()
        .name(name)
        .spawn(move || escalate_job_kill(st2))
        .is_err()
    {
        let _ = job.terminate(1);
        st.lock().unwrap().escalating = false;
    }
    Ok(())
}

#[cfg(windows)]
fn escalate_job_kill(st: Arc<Mutex<State>>) {
    let mut killed_at: Option<Instant> = None;
    loop {
        {
            let mut s = st.lock().unwrap();
            let Some(job) = s.job.clone() else {
                s.escalating = false;
                return;
            };
            let active = job.active_processes();
            if s.pid.is_none() && active == Some(0) {
                s.job = None;
                s.kill_deadline = None;
                s.kill_failed = None;
                s.escalating = false;
                return;
            }
            let now = Instant::now();
            if killed_at.is_none() && s.kill_deadline.is_some_and(|d| now >= d) {
                match job.terminate(1) {
                    Ok(()) => killed_at = Some(now),
                    Err(e) => {
                        s.kill_failed = Some(format!("TerminateJobObject failed: {e:#}"));
                        s.kill_deadline = None;
                        s.escalating = false;
                        return;
                    }
                }
            }
            if let Some(at) = killed_at {
                if active == Some(0) {
                    s.job = None;
                    s.kill_deadline = None;
                    s.kill_failed = None;
                    s.escalating = false;
                    return;
                }
                if at.elapsed() >= s.give_up && s.kill_failed.is_none() {
                    s.kill_failed = Some(format!(
                        "processes in job {} still alive {}s after TerminateJobObject",
                        s.pid.map_or_else(|| "?".to_string(), |p| p.to_string()),
                        s.give_up.as_secs()
                    ));
                    s.escalating = false;
                    return;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

type BoxedChild = Box<dyn portable_pty::Child + Send + Sync>;

/// 子进程启动之后、会话建成之前的守卫：这中间任何一步失败，守卫析构时结束整个进程组并回收，
/// 不留下孤儿进程和僵尸。会话建成（等待线程接手回收）后 [`ChildGuard::disarm`]。
struct ChildGuard {
    slot: Arc<Mutex<Option<BoxedChild>>>,
    armed: bool,
    pid: Option<u32>,
    #[cfg(windows)]
    job: Option<Arc<crate::win_proc::Job>>,
}

impl ChildGuard {
    fn new(child: BoxedChild) -> Self {
        let pid = child.process_id();
        Self {
            slot: Arc::new(Mutex::new(Some(child))),
            armed: true,
            pid,
            #[cfg(windows)]
            job: None,
        }
    }
    /// 等待线程从这里接走子进程（线程没起来时它仍在这里，守卫析构负责收拾）。
    fn slot(&self) -> Arc<Mutex<Option<BoxedChild>>> {
        self.slot.clone()
    }
    fn pid(&self) -> Option<u32> {
        self.pid
    }
    #[cfg(windows)]
    fn attach_job(&mut self, job: Arc<crate::win_proc::Job>) {
        self.job = Some(job);
    }
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Some(mut child) = self.slot.lock().unwrap().take() {
            // 子进程还没被回收：它的 PID 和进程组号都还是我们的
            #[cfg(unix)]
            if let Some(pid) = self.pid {
                let _ = send_group_signal(pid, libc::SIGKILL);
            }
            #[cfg(windows)]
            {
                if let Some(job) = &self.job {
                    let _ = job.terminate(1);
                }
                let _ = child.kill();
            }
            // 回收：信号没能生效（权限、不可中断睡眠）时不能永远卡在这里，最多等几秒就放弃
            let end = Instant::now() + Duration::from_secs(5);
            loop {
                match child.try_wait() {
                    Ok(None) if Instant::now() < end => {
                        std::thread::sleep(Duration::from_millis(20))
                    }
                    _ => break,
                }
            }
        }
    }
}

/// 队列字节记账的减法：饱和，不会下溢（写线程收尾清零与入队失败的回滚可能交错）。
fn sub_queued(counter: &std::sync::atomic::AtomicUsize, n: usize) {
    let _ = counter.fetch_update(
        std::sync::atomic::Ordering::Relaxed,
        std::sync::atomic::Ordering::Relaxed,
        |v| Some(v.saturating_sub(n)),
    );
}

#[cfg(test)]
pub(crate) mod tests_support {
    #[cfg(unix)]
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    #[cfg(unix)]
    pub fn serial() -> std::sync::MutexGuard<'static, ()> {
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }
    #[cfg(unix)]
    static SENT: std::sync::Mutex<Vec<(u32, i32)>> = std::sync::Mutex::new(Vec::new());
    #[cfg(unix)]
    pub fn record_signal(group: u32, sig: i32) {
        SENT.lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((group, sig));
    }
    #[cfg(unix)]
    pub fn signals_sent_to(group: u32) -> Vec<i32> {
        SENT.lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(g, _)| *g == group)
            .map(|(_, s)| *s)
            .collect()
    }
}

/// 会话注册表与创建的在途计数在同一把锁里，shutdown 才能看到全貌。
struct Registry {
    sessions: HashMap<u64, Arc<Session>>,
    /// 宿主机正在退出（[`SessionManager::shutdown`] 之后）：不再给出新的创建许可。
    closed: bool,
    /// 已经给出许可、还没有创建完的数量。
    inflight: usize,
    /// shutdown 等在途创建等到了期限、已经放弃等待：之后才建成的会话不再登记，建出来就结束。
    abandoned: bool,
}

pub struct SessionManager {
    reg: Mutex<Registry>,
    /// 在途创建归零时通知（shutdown 在等）。
    idle: std::sync::Condvar,
    next: AtomicU64,
}

/// 创建会话的许可：持有它期间，运行中的会话数加上在途的许可数不会超过上限，shutdown 也会等它用完。
/// 接管要在结束原进程**之前**先拿到它：拿不到（宿主机正在关闭、已到上限）就不动原进程。
/// 丢弃时归还（没用上也会归还）。
pub struct Reservation<'a> {
    mgr: &'a SessionManager,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let mut reg = self.mgr.reg.lock().unwrap();
        reg.inflight = reg.inflight.saturating_sub(1);
        self.mgr.idle.notify_all();
    }
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionManager {
    pub fn new() -> Self {
        // 高位放本次启动的时间（毫秒，39 位够 17 年不回绕，整体仍在 i64 范围内），低 24 位是序号：
        // 宿主机重启后旧会话号不会再被新会话复用，手机按旧号重连只会得到“没有这个会话”，不会挂到别的进程上。
        let boot = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64)
            & ((1 << 39) - 1);
        Self {
            reg: Mutex::new(Registry {
                sessions: HashMap::new(),
                closed: false,
                inflight: 0,
                abandoned: false,
            }),
            idle: std::sync::Condvar::new(),
            next: AtomicU64::new((boot << rd_core::proto::SESSION_SEQ_BITS) | 1),
        }
    }

    /// 取得一份创建许可。宿主机正在关闭、或运行中加在途的会话已经到 `max_running` 都拒绝（错误信息可直接回给客户端）。
    pub fn reserve(&self, max_running: usize) -> std::result::Result<Reservation<'_>, String> {
        let mut reg = self.reg.lock().unwrap();
        if reg.closed {
            return Err("host is shutting down".into());
        }
        // 按“还没收尾”算，不只是首进程还在：首进程已经退出、组里的后代还在（甚至强杀失败杀不掉）的会话
        // 仍然占着真实的进程；只数首进程的话，持续创建这样的会话可以超过上限
        let running = reg.sessions.values().filter(|s| !s.is_settled()).count();
        if running + reg.inflight >= max_running {
            return Err("too many running sessions".into());
        }
        reg.inflight += 1;
        drop(reg);
        Ok(Reservation { mgr: self })
    }

    /// 正在占用宿主机的会话数：还没收尾的会话（含首进程已退出、组里还有后代的）加上已经拿到创建许可、
    /// 还没建成的（接管在结束原进程之后、新会话登记之前就是这个状态）。停止或重启宿主机之前用它判断“有没有东西会被打断”。
    pub fn active_count(&self) -> usize {
        let reg = self.reg.lock().unwrap();
        reg.inflight + reg.sessions.values().filter(|s| !s.is_settled()).count()
    }

    /// 宿主机是否正在关闭（接管在做不可恢复的动作之前再看一眼）。
    pub fn is_closed(&self) -> bool {
        self.reg.lock().unwrap().closed
    }

    /// 原子检查空闲并封闭创建入口：有在途许可或未收尾会话时不改状态并返回 `false`。
    pub fn close_if_idle(&self) -> bool {
        let mut reg = self.reg.lock().unwrap();
        if reg.closed {
            return true;
        }
        if reg.inflight > 0 || reg.sessions.values().any(|s| !s.is_settled()) {
            return false;
        }
        reg.closed = true;
        true
    }

    pub fn create(&self, name: &str, spec: SpawnSpec) -> Result<Arc<Session>> {
        let r = self.reserve(usize::MAX).map_err(|e| anyhow!(e))?;
        self.create_reserved(r, name, spec)
    }

    /// 用许可创建会话。拿到许可后即使 shutdown 已开始也照常建成，shutdown 会等在途创建完成再清点。
    pub fn create_reserved(
        &self,
        reservation: Reservation<'_>,
        name: &str,
        spec: SpawnSpec,
    ) -> Result<Arc<Session>> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let s = Session::spawn(id, name, spec)?;
        {
            let mut reg = self.reg.lock().unwrap();
            if reg.abandoned {
                // shutdown 等这次创建等到了期限、已经放弃：它不会再清点了，这里建出来的会话自己结束，不能漏出去
                drop(reg);
                s.terminate(Duration::from_millis(500));
                return Err(anyhow!("host is shutting down"));
            }
            reg.sessions.insert(id, s.clone());
        }
        drop(reservation); // 登记之后才归还许可：shutdown 等到在途归零时，这个会话已经在注册表里
        Ok(s)
    }

    /// 取注册表，顺手删掉已经结束的会话记录。没收尾干净的（进程组里还有成员、强制结束失败）保留，
    /// 否则就没有入口再去结束它了。还挂接着的连接自己持有会话对象，不受影响。
    fn live(&self) -> std::sync::MutexGuard<'_, Registry> {
        let mut reg = self.reg.lock().unwrap();
        reg.sessions.retain(|_, s| !s.is_settled());
        reg
    }

    pub fn get(&self, id: u64) -> Option<Arc<Session>> {
        self.live().sessions.get(&id).cloned()
    }

    pub fn list(&self) -> Vec<SessionInfo> {
        let mut v: Vec<_> = self.live().sessions.values().map(|s| s.info()).collect();
        v.sort_by_key(|i| i.id);
        v
    }

    /// 给客户端（手机、远程界面）看的会话列表：**没能结束的会话按“仍在运行”报告**。
    /// 首进程已经退出、但进程组里的成员杀不掉（强杀后仍在、信号发不出去）时，`info().running` 是假——
    /// 客户端据此显示“已结束”并去掉结束按钮，用户就没有办法再试了。这里让它继续显示为运行中，保留结束入口。
    pub fn list_for_clients(&self) -> Vec<SessionInfo> {
        let mut v: Vec<_> = self
            .live()
            .sessions
            .values()
            .map(|s| {
                let mut i = s.info();
                if !i.running && s.termination_failure().is_some() {
                    i.running = true;
                }
                i
            })
            .collect();
        v.sort_by_key(|i| i.id);
        v
    }

    /// 仍占用终端的会话的终端名；发现“别的终端里的工具”时要排除这些。
    /// 已经结束的会话已经放掉了 PTY（历史画面还留着），名字随时会被别的终端复用（macOS 上连续创建会反复分到同一个名字）：
    /// 它们不能再排除，否则复用这个名字的外部工具永远发现不了、接管不了。
    pub fn ttys(&self) -> Vec<String> {
        self.reg
            .lock()
            .unwrap()
            .sessions
            .values()
            .filter(|s| s.is_running())
            .filter_map(|s| s.tty.clone())
            .collect()
    }

    /// 进程 `pid` 属于哪个还在运行的宿主机会话。
    pub fn session_of_pid(&self, pid: u32) -> Option<u64> {
        self.reg
            .lock()
            .unwrap()
            .sessions
            .iter()
            .find(|(_, s)| s.is_running() && s.owns_pid(pid))
            .map(|(id, _)| *id)
    }

    /// 宿主机自己会话占用的进程 PID（Windows 用 Job 的活动进程列表；Unix 外部发现靠 tty 排除）。
    pub fn own_pids(&self) -> Vec<u32> {
        #[cfg(windows)]
        {
            let mut out: Vec<u32> = self
                .reg
                .lock()
                .unwrap()
                .sessions
                .values()
                .filter(|s| s.is_running())
                .flat_map(|s| s.job_pids())
                .collect();
            out.sort_unstable();
            out.dedup();
            out
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    }

    /// 立刻移除管理记录。会话还在结束的过程中就用 [`SessionManager::remove_when_ended`]。
    pub fn remove(&self, id: u64) -> bool {
        self.reg.lock().unwrap().sessions.remove(&id).is_some()
    }

    /// 等会话真的结束（含它的进程组确认清空，见 [`Session::is_settled`]）再移除管理记录：
    /// 关闭会话时先发结束信号，进程可能还要几秒才走，记录留着，宿主机退出时的 [`SessionManager::shutdown`] 仍管得到它。
    /// 结束失败（信号发不出去、强杀后仍有成员，见 [`Session::termination_failure`]）或等了 [`REMOVE_WAIT`] 还没结束：
    /// **保留记录**并调用 `on_failed` 把原因交给界面，用户可以再次结束。
    pub fn remove_when_ended(
        self: &Arc<Self>,
        id: u64,
        on_failed: impl FnOnce(String) + Send + 'static,
    ) {
        let this = self.clone();
        let _ = std::thread::Builder::new()
            .name(format!("pty-remove-{id}"))
            .spawn(move || {
                let deadline = Instant::now() + REMOVE_WAIT;
                loop {
                    let Some(s) = this.get(id) else { return };
                    if s.is_settled() {
                        this.remove(id);
                        return;
                    }
                    if let Some(why) = s.termination_failure() {
                        on_failed(rd_core::msg!(
                            SessionKillFailed,
                            rd_core::proto::short_session_id(id),
                            why
                        ));
                        return;
                    }
                    if Instant::now() >= deadline {
                        on_failed(rd_core::msg!(
                            SessionKillSlow,
                            rd_core::proto::short_session_id(id),
                            REMOVE_WAIT.as_secs()
                        ));
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            });
    }

    /// 宿主机退出时结束全部会话并移除：
    /// 1. 先置“正在退出”（之后不再给创建许可）并清点现有会话，一起发结束信号；
    /// 2. 等**已经拿到许可的在途创建**完成（独立期限 [`INFLIGHT_WAIT`]，要覆盖接管等原进程退出的时间），
    ///    再清点一次、同样结束；到了期限还有在途创建就放弃等待、计入残留，之后才建成的会话自己结束（不登记）；
    /// 3. 等所有会话收尾，**期限重新计**（宽限 + 强杀等待 + 余量，不和前面的等待共用）。
    ///
    /// 返回没有收尾的会话数加上放弃等待的在途创建数，调用方据此告警。
    pub fn shutdown(&self, grace: Duration) -> usize {
        self.shutdown_with(grace, INFLIGHT_WAIT)
    }

    /// 同 [`SessionManager::shutdown`]，等在途创建的期限作为参数（测试用小值）。
    pub fn shutdown_with(&self, grace: Duration, inflight_wait: Duration) -> usize {
        let mut seen: Vec<Arc<Session>> = Vec::new();
        {
            let mut reg = self.reg.lock().unwrap();
            reg.closed = true;
            seen.extend(reg.sessions.values().cloned());
        }
        for s in &seen {
            let _ = s.kill_with_grace(grace);
        }
        // 在途创建：许可是承诺，让它们建完，再把建出来的一并结束
        let mut unfinished = 0;
        {
            let end = Instant::now() + inflight_wait;
            let mut reg = self.reg.lock().unwrap();
            while reg.inflight > 0 {
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                reg = self.idle.wait_timeout(reg, left).unwrap().0;
            }
            if reg.inflight > 0 {
                unfinished = reg.inflight;
                reg.abandoned = true;
            }
            for (id, s) in reg.sessions.iter() {
                if !seen.iter().any(|x| x.id == *id) {
                    seen.push(s.clone());
                }
            }
        }
        for s in &seen {
            let _ = s.kill_with_grace(grace);
        }
        // 收尾的期限从这里重新计：新结束的会话也要有完整的宽限期与强杀等待
        let deadline = Instant::now() + grace + KILL_GIVE_UP_WAIT + Duration::from_secs(3);
        while seen
            .iter()
            .any(|s| !s.is_settled() && s.termination_failure().is_none())
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let left = seen.iter().filter(|s| !s.is_settled()).count() + unfinished;
        self.reg.lock().unwrap().sessions.clear();
        left
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 未判定的状态，与平台无关（Windows 上 `new()` 就是这样，其他平台上要显式构造才能测匹配规则）。
    fn pending() -> StartupQuery {
        StartupQuery {
            held: Vec::new(),
            settled: false,
        }
    }

    #[test]
    fn attention_means_sustained_output_then_quiet_and_unseen() {
        let t = Instant::now();
        let at = |secs| t + Duration::from_secs(secs);
        assert!(needs_attention(at(0), at(10), None, at(13)));
        assert!(
            needs_attention(at(0), at(10), Some(at(5)), at(13)),
            "看过之后才做完"
        );
        assert!(!needs_attention(at(0), at(10), None, at(12)), "还没安静够");
        assert!(
            !needs_attention(at(0), at(2), None, at(60)),
            "启动画面、重绘这类短输出"
        );
        assert!(
            !needs_attention(at(0), at(10), Some(at(11)), at(60)),
            "已经看过"
        );
    }

    /// 手工搭一个只有状态、没有真实 PTY 的会话状态。
    #[cfg(unix)]
    fn bare_state(pid: Option<u32>) -> Arc<Mutex<State>> {
        Arc::new(Mutex::new(State {
            parser: vt100::Parser::new(nz(24), nz(80), 10),
            subs: HashMap::new(),
            next_sub: 1,
            exit: None,
            size: (24, 80),
            last_output: Instant::now(),
            burst_start: Instant::now(),
            report: None,
            report_mark: 0,
            waiting_since: None,
            input: None,
            queued: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            refused: None,
            refusal_seq: 0,
            master: None,
            pid,
            // 不要拥有真实的进程组：测试里的 PID 可能是假的（比如 1 号进程，容器里它的进程组就是整个测试进程）。
            // 需要组的测试自己显式设置。
            group: None,
            kill_deadline: None,
            kill_failed: None,
            give_up: KILL_GIVE_UP,
            escalating: false,
            history: Vec::new(),
            history_total: 0,
        }))
    }

    /// 不启动写线程，确保队列满后不会有空位在下一次写入前被腾出。
    #[cfg(unix)]
    #[test]
    fn acknowledging_an_old_refusal_does_not_clear_a_newer_one() {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(1);
        let state = bare_state(None);
        state.lock().unwrap().input = Some(tx);
        let s = Session {
            started: std::time::SystemTime::now(),
            state_file: None,
            id: 1,
            name: "input-refusal-test".into(),
            cwd: String::new(),
            tty: None,
            state,
        };

        s.write_input(b"x").unwrap();
        assert!(s.write_input(b"y").is_err());
        let seen_by_user = s.input_refusal().unwrap();
        assert!(s.write_input(&[0x03]).is_err());
        let newer = s.input_refusal().unwrap();
        assert!(newer.seq > seen_by_user.seq);

        s.ack_input_refusal(seen_by_user.seq);
        assert_eq!(s.input_refusal(), Some(newer), "旧确认不能清掉新的拒绝");
        assert_eq!(s.write_input(b"\r").unwrap_err().to_string(), HELD_MESSAGE);
        assert_eq!(rx.try_recv().unwrap(), b"x");
        assert!(rx.try_recv().is_err(), "拒绝的输入不能进入队列");
    }

    /// 进程退出后，读取线程却迟迟不结束（它留下的后台程序还握着终端）：PID 要立刻置空，
    /// 会话最多再等 `drain` 就报告结束，并带上真实的退出码。
    #[cfg(unix)]
    #[test]
    fn exit_clears_the_pid_at_once_then_waits_only_a_bounded_time_for_output() {
        let child = std::process::Command::new("sh")
            .args(["-c", "exit 7"])
            .spawn()
            .unwrap();
        let pid = child.id();
        let st = bare_state(Some(pid));
        let (_reader_still_running, done) = std::sync::mpsc::channel::<()>();
        let drain = Duration::from_millis(600);
        let worker = {
            let st = st.clone();
            std::thread::spawn(move || {
                let mut child = child;
                settle_exit(
                    &st,
                    Some(pid),
                    &done,
                    drain,
                    &std::sync::atomic::AtomicBool::new(false),
                    move || child.wait().ok().and_then(|s| s.code()),
                )
            })
        };
        let t0 = Instant::now();
        while st.lock().unwrap().pid.is_some() {
            assert!(
                t0.elapsed() < Duration::from_secs(5),
                "进程退出后 PID 一直没有清掉"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            st.lock().unwrap().exit.is_none(),
            "PID 清掉时还在等输出，不该已经报告结束"
        );
        assert!(t0.elapsed() < drain, "PID 要在等输出之前就清掉");
        worker.join().unwrap();
        assert!(t0.elapsed() >= drain, "读取线程没结束时要等满 drain");
        assert!(
            t0.elapsed() < drain + Duration::from_secs(3),
            "等输出不能超过 drain：{:?}",
            t0.elapsed()
        );
        assert_eq!(st.lock().unwrap().exit, Some(Some(7)));
    }

    /// 读取线程已经读完（发送端放开）：不用等 drain，马上报告结束。
    #[cfg(unix)]
    #[test]
    fn exit_is_reported_at_once_when_the_reader_is_already_done() {
        let mut child = std::process::Command::new("sh")
            .args(["-c", "exit 0"])
            .spawn()
            .unwrap();
        let pid = child.id();
        let st = bare_state(Some(pid));
        let (done_tx, done) = std::sync::mpsc::channel::<()>();
        drop(done_tx);
        let t0 = Instant::now();
        settle_exit(
            &st,
            Some(pid),
            &done,
            Duration::from_secs(30),
            &std::sync::atomic::AtomicBool::new(false),
            move || child.wait().ok().and_then(|s| s.code()),
        );
        assert!(t0.elapsed() < Duration::from_secs(5), "读完输出后不该再等");
        assert_eq!(st.lock().unwrap().exit, Some(Some(0)));
    }

    /// 最后一道保险：向 0/1 号组、或宿主机自己的进程组发信号一律拒绝（组号记错时不能把宿主机自己带走）。
    #[cfg(unix)]
    #[test]
    fn signalling_our_own_or_the_init_process_group_is_refused() {
        // SAFETY: getpgrp 只读。
        let own = unsafe { libc::getpgrp() } as u32;
        // 大于 i32::MAX 的号码转成 pid_t 会变成负数（= 向别的进程组发信号），一并拒绝
        for g in [0u32, 1, own, i32::MAX as u32 + 1, u32::MAX] {
            let e = send_group_signal(g, libc::SIGHUP).expect_err("必须拒绝");
            assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "组 {g}");
        }
    }

    /// 没有待处理的结束（没有进程组号）时升级线程什么信号都不发：旁观进程毫发无损。
    #[cfg(unix)]
    #[test]
    fn escalation_never_signals_an_unrelated_process_when_no_group_is_pending() {
        let mut bystander = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let st = bare_state(None);
        {
            let mut s = st.lock().unwrap();
            s.escalating = true;
            s.kill_deadline = Some(Instant::now()); // 期限已到：如果它还要发信号，现在就会发
        }
        escalate_kill(st.clone());
        assert!(
            bystander.try_wait().unwrap().is_none(),
            "没有待处理的结束，升级线程却发了信号"
        );
        assert!(!st.lock().unwrap().escalating);
        let _ = bystander.kill();
        let _ = bystander.wait();
    }

    /// 进程组已经没有成员（组长已回收、后代也没了）：升级线程认定清空并收尾，不会再向这个号码发 SIGKILL
    /// （它可能已经被别的进程复用）。
    #[cfg(unix)]
    #[test]
    fn a_group_that_is_already_gone_is_closed_out_without_a_kill() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let gone = child.id();
        child.wait().unwrap(); // 回收：这个进程号现在既没有进程也没有进程组
        let st = bare_state(None);
        {
            let mut s = st.lock().unwrap();
            s.escalating = true;
            s.group = Some(gone);
            s.kill_deadline = Some(Instant::now());
        }
        let t0 = Instant::now();
        escalate_kill(st.clone());
        assert!(t0.elapsed() < Duration::from_secs(2));
        let s = st.lock().unwrap();
        assert!(
            s.group.is_none() && !s.escalating && s.kill_deadline.is_none(),
            "清空的组要收尾"
        );
    }

    /// 进程组里还有成员、期限已到：整组 SIGKILL，成员被带走，之后收尾。
    #[cfg(unix)]
    #[test]
    fn escalation_kills_the_whole_group_once_the_deadline_passes() {
        use std::os::unix::process::CommandExt;
        // 自成一组的 sleep（组号 = 它自己的 PID），就像会话首进程
        let mut member = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let group = member.id();
        let st = bare_state(None);
        {
            let mut s = st.lock().unwrap();
            s.escalating = true;
            s.group = Some(group);
            s.kill_deadline = Some(Instant::now());
        }
        let worker = {
            let st = st.clone();
            std::thread::spawn(move || escalate_kill(st))
        };
        // 成员被 SIGKILL 杀死（我们是它的父进程，等它退出即回收）
        let t0 = Instant::now();
        loop {
            if member.try_wait().unwrap().is_some() {
                break;
            }
            assert!(
                t0.elapsed() < Duration::from_secs(5),
                "到期后整组没有被 SIGKILL"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        worker.join().unwrap();
        assert!(st.lock().unwrap().group.is_none());
    }

    #[cfg(unix)]
    fn wait_until_zombie(pid: u32) {
        assert!(wait_exited_without_reaping(pid), "进程 {pid} 没有等到退出");
    }

    #[cfg(unix)]
    fn wait_for(secs: u64, f: impl Fn() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        f()
    }

    /// SIGKILL 之后组里仍有未回收僵尸：等了 `give_up` 后记为失败并保留组号；回收后可收尾。
    #[cfg(unix)]
    #[test]
    fn a_group_that_survives_sigkill_is_reported_after_the_give_up_time() {
        use std::os::unix::process::CommandExt;
        let _g = tests_support::serial();
        let mut zombie = std::process::Command::new("true")
            .process_group(0)
            .spawn()
            .unwrap();
        let group = zombie.id();
        // 等它退出成僵尸（不回收）
        wait_until_zombie(group); // 已经退出成僵尸、没有回收
        let st = bare_state(None);
        {
            let mut s = st.lock().unwrap();
            s.group = Some(group);
            s.escalating = true;
            s.kill_deadline = Some(Instant::now());
            s.give_up = Duration::from_millis(300);
        }
        escalate_kill(st.clone());
        {
            let s = st.lock().unwrap();
            assert_eq!(s.group, Some(group), "没清空就不能放弃组号");
            let why = s.kill_failed.clone().expect("放弃追杀要记为失败");
            assert!(why.contains("still has members"), "{why}");
            assert!(!s.escalating);
        }
        // 回收僵尸，组才真的没了：再处理一次就能收尾
        zombie.wait().unwrap();
        st.lock().unwrap().escalating = true;
        escalate_kill(st.clone());
        let s = st.lock().unwrap();
        assert!(s.group.is_none() && s.kill_failed.is_none());
    }

    /// 首进程刚退出成还没回收的僵尸、组里只剩它的时候 kill / shutdown：
    /// macOS 对只剩僵尸的进程组发任何信号都返回 EPERM（Linux 返回成功）。这不是失败——回收之后组就空了。
    /// 第一次 kill 不能立刻判失败；已经在升级时再 kill 只缩短期限、不重发信号、不留失败状态。
    #[cfg(unix)]
    #[test]
    fn killing_a_group_that_holds_only_an_unreaped_zombie_is_not_a_failure() {
        use std::os::unix::process::CommandExt;
        let _g = tests_support::serial();
        let mut zombie = std::process::Command::new("true")
            .process_group(0)
            .spawn()
            .unwrap();
        let group = zombie.id();
        wait_until_zombie(group); // 已经退出成僵尸、没有回收
        let st = bare_state(None);
        st.lock().unwrap().group = Some(group);
        begin_group_kill(&st, Duration::from_secs(5), "t".into())
            .expect("SIGHUP 的 EPERM 不能作为错误返回");
        {
            let s = st.lock().unwrap();
            assert!(
                s.kill_failed.is_none(),
                "不能因为僵尸组的 EPERM 立即判失败：{:?}",
                s.kill_failed
            );
            assert!(s.escalating, "照常升级");
        }
        // 已经在升级中再 kill（第二个客户端、shutdown）：不重发信号、不失败，只缩短期限
        begin_group_kill(&st, Duration::from_millis(100), "t".into()).unwrap();
        assert_eq!(
            tests_support::signals_sent_to(group)
                .iter()
                .filter(|s| **s == libc::SIGHUP)
                .count(),
            1,
            "SIGHUP 只发一次：{:?}",
            tests_support::signals_sent_to(group)
        );
        assert!(st.lock().unwrap().kill_failed.is_none());
        assert!(
            st.lock()
                .unwrap()
                .kill_deadline
                .is_some_and(|d| d <= Instant::now() + Duration::from_millis(200)),
            "期限被缩短"
        );
        // 回收僵尸：组空了，升级线程收尾，没有任何失败残留
        zombie.wait().unwrap();
        assert!(
            wait_for(8, || st.lock().unwrap().group.is_none()),
            "回收之后组应当被判定清空"
        );
        let s = st.lock().unwrap();
        assert!(s.kill_failed.is_none() && !s.escalating);
    }

    /// 自然退出后发现组已空：放弃组号并清掉残留的失败状态与过期期限。
    #[cfg(unix)]
    #[test]
    fn an_empty_group_after_exit_leaves_no_stale_failure_and_a_retry_gets_its_own_grace() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let gone = child.id();
        child.wait().unwrap(); // 回收：这个号现在既没有进程也没有进程组
        let st = bare_state(None);
        {
            let mut s = st.lock().unwrap();
            s.group = Some(gone);
            s.kill_failed = Some("old failure".into());
            s.kill_deadline = Some(Instant::now() - Duration::from_secs(60));
        }
        settle_group_after_exit(&st);
        {
            let s = st.lock().unwrap();
            assert!(
                s.group.is_none() && s.kill_failed.is_none() && s.kill_deadline.is_none(),
                "{:?}",
                s.kill_failed
            );
        }
    }

    /// 原子检查并封闭创建入口：有在途许可或未收尾会话时不改状态；空闲才封闭。
    #[test]
    fn close_if_idle_checks_and_closes_in_one_step() {
        let m = SessionManager::new();
        let permit = m.reserve(16).expect("许可");
        assert!(!m.close_if_idle(), "有在途的创建：不能关");
        assert!(!m.is_closed(), "没关成就什么都不改");
        drop(permit);
        assert!(m.reserve(16).is_ok(), "之后照常创建");
        assert!(m.close_if_idle(), "空闲：关");
        assert!(m.is_closed());
        assert!(m.reserve(16).is_err(), "关闭之后拿不到许可");

        // 有会话在运行：不能关
        #[cfg(unix)]
        {
            let m = SessionManager::new();
            let s = m
                .create(
                    "cat",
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
            assert!(!m.close_if_idle());
            assert!(m.reserve(16).is_ok(), "没关成，仍然能创建");
            s.kill_with_grace(Duration::from_millis(100)).unwrap();
            assert!(wait_for(8, || s.is_settled()));
            assert!(m.close_if_idle());
        }
    }

    /// “会话在等你”要带会话号：进程在宿主机会话里（首进程或它的后代）才算，外部终端里的进程不算。
    #[cfg(unix)]
    #[test]
    fn a_pid_is_matched_to_the_host_session_it_runs_in() {
        let m = SessionManager::new();
        let s = m
            .create(
                "sh",
                SpawnSpec {
                    program: "sh".into(),
                    args: vec!["-c".into(), "sleep 30 & wait".into()],
                    cwd: None,
                    env: vec![],
                    rows: 24,
                    cols: 80,
                },
            )
            .unwrap();
        let leader = s.pid().expect("首进程");
        assert_eq!(m.session_of_pid(leader), Some(s.id), "首进程本身");
        // 首进程的后代（sleep）
        let child = std::cell::Cell::new(None);
        assert!(wait_for(8, || {
            let out = std::process::Command::new("pgrep")
                .args(["-P", &leader.to_string()])
                .output()
                .unwrap();
            child.set(
                String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .next()
                    .and_then(|l| l.trim().parse::<u32>().ok()),
            );
            child.get().is_some()
        }));
        assert_eq!(
            m.session_of_pid(child.get().unwrap()),
            Some(s.id),
            "后代进程"
        );
        // 外面的进程（测试进程自己）不属于任何会话
        assert_eq!(m.session_of_pid(std::process::id()), None);
        s.kill_with_grace(Duration::from_millis(100)).unwrap();
        assert!(wait_for(8, || s.is_settled()));
        assert_eq!(m.session_of_pid(leader), None, "会话结束后不再匹配");
    }

    /// 组已清空时重试直接放弃组号，不发信号、不进入升级。
    #[cfg(unix)]
    #[test]
    fn a_retry_never_signals_a_group_that_has_already_emptied() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let gone = child.id();
        child.wait().unwrap(); // 回收：这个号现在既没有进程也没有进程组
        let st = bare_state(None);
        {
            let mut s = st.lock().unwrap();
            s.group = Some(gone);
            s.kill_failed = Some("earlier failure".into());
        }
        begin_group_kill(&st, Duration::from_secs(3), "t".into()).unwrap();
        assert!(
            tests_support::signals_sent_to(gone).is_empty(),
            "组已空，不能再按这个号发任何信号：{:?}",
            tests_support::signals_sent_to(gone)
        );
        let s = st.lock().unwrap();
        assert!(
            s.group.is_none() && s.kill_failed.is_none(),
            "组已空：放弃组号并清掉旧失败"
        );
        assert!(
            !s.escalating && s.kill_deadline.is_none(),
            "没有信号可发，不能进入升级"
        );
    }

    /// 失败（强杀后组里仍有成员）之后的重试：升级线程放弃时清掉了已经过期的期限，重试传入的宽限期按新的算，
    /// 不会被旧的过期期限吃掉而立刻强杀。
    #[cfg(unix)]
    #[test]
    fn a_retry_after_a_failure_gets_its_own_grace_period() {
        use std::os::unix::process::CommandExt;
        let _g = tests_support::serial();
        let mut zombie = std::process::Command::new("true")
            .process_group(0)
            .spawn()
            .unwrap();
        let group = zombie.id();
        wait_until_zombie(group); // 已经退出成僵尸、没有回收
        let st = bare_state(None);
        {
            let mut s = st.lock().unwrap();
            s.group = Some(group);
            s.give_up = Duration::from_millis(200);
        }
        begin_group_kill(&st, Duration::from_millis(50), "t".into()).unwrap();
        assert!(
            wait_for(5, || st.lock().unwrap().kill_failed.is_some()),
            "没回收的僵尸：到 give_up 之后应当报失败"
        );
        {
            let s = st.lock().unwrap();
            assert!(s.kill_deadline.is_none(), "放弃时要清掉已经过期的期限");
            assert!(!s.escalating && s.group == Some(group), "失败保留组号");
        }
        // 重试，宽限期 3 秒：期限是现在 + 3 秒，不是旧的过期值
        begin_group_kill(&st, Duration::from_secs(3), "t".into()).unwrap();
        {
            let s = st.lock().unwrap();
            assert!(s.kill_failed.is_none(), "重试开始时清掉旧的失败");
            assert!(
                s.kill_deadline
                    .is_some_and(|d| d > Instant::now() + Duration::from_secs(2)),
                "重试的宽限期被旧期限吃掉了"
            );
        }
        zombie.wait().unwrap();
        assert!(wait_for(8, || st.lock().unwrap().group.is_none()));
    }

    /// 入队失败的回滚、写线程收尾清零与并发：计数永远不会下溢。
    #[cfg(unix)]
    #[test]
    fn queued_bytes_never_underflow_when_enqueue_fails_after_the_writer_cleared() {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(4);
        let st = bare_state(None);
        let queued = st.lock().unwrap().queued.clone();
        st.lock().unwrap().input = Some(tx);
        drop(rx); // 写线程已经收尾：之后入队一定因通道断开而失败
                  // 真实的交错：入队已经把记账加上，写线程收尾 `queued.store(0)` 恰好发生在入队失败的回滚之前——
                  // 回滚再用普通减法就会绕回 usize::MAX 附近
        let q2 = queued.clone();
        let e = st.lock().unwrap().enqueue_with(&[0u8; 100], true, move || {
            q2.store(0, std::sync::atomic::Ordering::Relaxed)
        });
        assert!(matches!(e, Err(Enqueue::Closed)));
        assert_eq!(
            queued.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "回滚不能下溢"
        );
        // 正常情况（没有交错）也回到 0
        let e = st.lock().unwrap().enqueue(&[0u8; 100], true);
        assert!(matches!(e, Err(Enqueue::Closed)));
        assert_eq!(queued.load(std::sync::atomic::Ordering::Relaxed), 0);
        // 直接制造“回滚时计数已经被清零”：回滚用饱和减，不会绕回 usize::MAX
        sub_queued(&queued, 100);
        assert_eq!(
            queued.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "已经是 0 再减也不能下溢"
        );
        queued.store(30, std::sync::atomic::Ordering::Relaxed);
        sub_queued(&queued, 100);
        assert_eq!(queued.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    /// waitid 出错（等不到退出）：不能先置停止标志——进程可能还在跑，读写线程一停它就没有终端了；
    /// 要先阻塞回收到它退出，再收尾。
    #[cfg(unix)]
    #[test]
    fn a_failed_wait_keeps_the_io_threads_alive_until_the_process_is_really_gone() {
        let st = bare_state(Some(1)); // 1 号进程不是我们的子进程：waitid 失败
        let (_reader_alive, done) = std::sync::mpsc::channel::<()>();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let stop_seen_by_reap = std::sync::atomic::AtomicBool::new(true);
        settle_exit(&st, Some(1), &done, Duration::from_secs(30), &stop, || {
            // 回收（阻塞到进程退出）发生的时候，读写线程还不能被停掉
            stop_seen_by_reap.store(
                stop.load(std::sync::atomic::Ordering::Relaxed),
                std::sync::atomic::Ordering::Relaxed,
            );
            std::thread::sleep(Duration::from_millis(200));
            Some(3)
        });
        assert!(
            !stop_seen_by_reap.load(std::sync::atomic::Ordering::Relaxed),
            "进程还没确认退出，不能先停读写线程"
        );
        assert!(
            stop.load(std::sync::atomic::Ordering::Relaxed),
            "回收之后要收尾"
        );
        assert_eq!(st.lock().unwrap().exit, Some(Some(3)));
    }

    /// 退出事件之前读取线程要先结束：否则事件发出之后它还会把最后一批输出写进画面，
    /// 已挂接的用户收不到、之后挂接的看到不同的快照。
    #[cfg(unix)]
    #[test]
    fn the_exit_is_reported_only_after_the_reader_has_stopped() {
        let mut child = std::process::Command::new("sh")
            .args(["-c", "exit 0"])
            .spawn()
            .unwrap();
        let pid = child.id();
        let st = bare_state(Some(pid));
        let (reader_alive, done) = std::sync::mpsc::channel::<()>();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        // “读取线程”：看到停止标志后再过 250ms 才结束（放开 done 的发送端），期间还在“处理最后一批输出”
        let reader = {
            let stop = stop.clone();
            let st = st.clone();
            std::thread::spawn(move || {
                let _alive = reader_alive;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                std::thread::sleep(Duration::from_millis(250));
                // 读取线程结束的这一刻，退出还不能已经被报告
                assert!(
                    st.lock().unwrap().exit.is_none(),
                    "读取线程还在收尾，退出事件不能已经发出"
                );
            })
        };
        settle_exit(
            &st,
            Some(pid),
            &done,
            Duration::from_millis(100),
            &stop,
            move || child.wait().ok().and_then(|s| s.code()),
        );
        reader.join().unwrap();
        assert_eq!(st.lock().unwrap().exit, Some(Some(0)));
    }

    /// waitid 出错（ECHILD）时直接阻塞回收并报告结束，不提前等排空期。
    #[cfg(unix)]
    #[test]
    fn a_failed_wait_falls_back_to_reaping_and_still_reports_the_exit() {
        let st = bare_state(Some(1)); // 1 号进程不是我们的子进程：waitid 失败
        let (_reader_alive, done) = std::sync::mpsc::channel::<()>();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let t0 = Instant::now();
        settle_exit(&st, Some(1), &done, Duration::from_secs(30), &stop, || {
            Some(9)
        });
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "没拿到退出状态时不能等排空期：{:?}",
            t0.elapsed()
        );
        assert_eq!(st.lock().unwrap().exit, Some(Some(9)));
        assert!(st.lock().unwrap().pid.is_none());
        assert!(
            stop.load(std::sync::atomic::Ordering::Relaxed),
            "收尾要让读写线程停下"
        );
    }

    #[test]
    fn session_ids_are_not_reused_after_host_restart() {
        let first = SessionManager::new().next.load(Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(3));
        let second = SessionManager::new().next.load(Ordering::Relaxed);
        assert_ne!(first, second, "重启后的第一个会话号不能和上一次相同");
        assert_eq!(rd_core::proto::short_session_id(second), 1);
        assert!(
            second < i64::MAX as u64,
            "会话号要能放进手机端的 64 位有符号整数"
        );
    }

    #[test]
    fn startup_cursor_query_is_answered_and_not_forwarded() {
        let mut q = pending();
        assert_eq!(q.feed(b"\x1b[6n"), (Cow::<[u8]>::Owned(vec![]), true));
        // 之后的任何内容原样转发，哪怕又是同一条查询（那是子程序自己发的，应由客户端回应）
        assert_eq!(
            q.feed(b"\x1b[6n hello"),
            (Cow::<[u8]>::Borrowed(b"\x1b[6n hello"), false)
        );
        // 紧跟在同一批里的其余内容照常转发
        let mut q = pending();
        assert_eq!(
            q.feed(b"\x1b[6nnext"),
            (Cow::<[u8]>::Owned(b"next".to_vec()), true)
        );
    }

    #[test]
    fn startup_cursor_query_split_across_reads_is_matched() {
        let mut q = pending();
        assert_eq!(
            q.feed(b"\x1b"),
            (Cow::<[u8]>::Borrowed(&[]), false),
            "相符的前缀先扣下"
        );
        assert_eq!(q.feed(b"[6"), (Cow::<[u8]>::Borrowed(&[]), false));
        assert_eq!(q.feed(b"n"), (Cow::<[u8]>::Owned(vec![]), true));
    }

    #[test]
    fn anything_else_at_the_start_is_passed_through() {
        // 不是查询：扣下的前缀连同新字节一起放行
        let mut q = pending();
        assert_eq!(q.feed(b"\x1b"), (Cow::<[u8]>::Borrowed(&[]), false));
        assert_eq!(
            q.feed(b"[?1049h\x1b[H"),
            (Cow::<[u8]>::Owned(b"\x1b[?1049h\x1b[H".to_vec()), false)
        );
        assert_eq!(
            q.feed(b"\x1b[6n"),
            (Cow::<[u8]>::Borrowed(b"\x1b[6n"), false)
        );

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

    #[test]
    fn history_slices_by_absolute_offset_and_reports_earlier_data() {
        let buf = b"0123456789";
        // 尚未截断：绝对区间 [0, 10)，最近 4 字节是 6..10
        let w = slice_history(buf, 10, 10, 4);
        assert_eq!(
            (w.start, w.data.as_slice(), w.has_more),
            (6, &b"6789"[..], true)
        );
        // 向前翻页取 [0, 6)：max 4 得到 2..6，还有更早的 0..2
        let p = slice_history(buf, 10, 6, 4);
        assert_eq!(
            (p.start, p.data.as_slice(), p.has_more),
            (2, &b"2345"[..], true)
        );
        // 再往前拿到头：has_more 变 false
        let p = slice_history(buf, 10, 2, 4);
        assert_eq!(
            (p.start, p.data.as_slice(), p.has_more),
            (0, &b"01"[..], false)
        );
        // 请求比缓冲区还早（已被 HISTORY_LIMIT 丢弃）：返回空页并停止
        let total = 100u64;
        let kept = b"abcdefghij"; // 缓冲区实际是 [90, 100)
        let p = slice_history(kept, total, 50, 4);
        assert_eq!(
            (p.start, p.data.as_slice(), p.has_more),
            (90, &b""[..], false)
        );
        // 窗口超过整块缓冲区：start 落在缓冲区起点
        let p = slice_history(kept, total, 100, 1000);
        assert_eq!(
            (p.start, p.data.as_slice(), p.has_more),
            (90, &b"abcdefghij"[..], false)
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn other_platforms_never_hold_back_output() {
        let mut q = StartupQuery::new();
        assert_eq!(
            q.feed(b"\x1b[6n"),
            (Cow::<[u8]>::Borrowed(b"\x1b[6n"), false)
        );
        assert_eq!(q.flush(), Cow::<[u8]>::Owned(vec![]));
    }
}
