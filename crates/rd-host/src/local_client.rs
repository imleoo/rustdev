//! 本机终端客户端：`rd-host run` / `attach` / `ls`，经 [`crate::local`] 的本机通道连接常驻 host。
//!
//! 分离键：`Ctrl-]` 然后 `d`。连续按两次 `Ctrl-]` 发送一个真正的 `Ctrl-]`。
//! Unix 用 Unix socket；Windows 用命名管道（与单次 Spawn/ShowWindow 管道分开）。

#[cfg(unix)]
use crate::local::default_socket_path;
#[cfg(windows)]
use crate::local::local_pipe_name;
use crate::local::LocalConn;
use anyhow::{bail, Context, Result};
use rd_core::proto::{ClientMsg, HostMsg, SessionInfo, PROTO_VERSION};
use std::path::PathBuf;
use tokio::sync::mpsc as async_mpsc;

const DETACH_PREFIX: u8 = 0x1d; // Ctrl-]
const DETACH_KEY: u8 = b'd';

/// 把本机终端的按键转成发给会话的字节，同时识别分离键。跨多次 `feed` 保持状态。
#[derive(Default)]
pub struct DetachFilter {
    pending: bool,
}

impl DetachFilter {
    /// 返回 `(要发给会话的字节, 是否请求分离)`。请求分离后，本次输入里剩下的字节被丢弃。
    pub fn feed(&mut self, data: &[u8]) -> (Vec<u8>, bool) {
        let mut out = Vec::with_capacity(data.len());
        for &b in data {
            if self.pending {
                self.pending = false;
                match b {
                    DETACH_KEY => return (out, true),
                    DETACH_PREFIX => out.push(DETACH_PREFIX),
                    _ => {
                        out.push(DETACH_PREFIX);
                        out.push(b);
                    }
                }
            } else if b == DETACH_PREFIX {
                self.pending = true;
            } else {
                out.push(b);
            }
        }
        (out, false)
    }
}

pub fn format_sessions(list: &[SessionInfo]) -> String {
    if list.is_empty() {
        return "没有会话\n".into();
    }
    let mut s = String::from("ID    工具        状态      挂接\n");
    for i in list {
        let state = match (i.running, i.exit_code) {
            (true, _) => "运行中".to_string(),
            (false, Some(c)) => format!("已退出({c})"),
            (false, None) => "已退出".to_string(),
        };
        s.push_str(&format!(
            "{:<5} {:<11} {:<9} {}\n",
            i.id, i.name, state, i.attached
        ));
    }
    s
}

/// `rd-host run <tool> [--cwd DIR]`：新建会话并挂接。默认目录是当前目录。返回进程退出码。
pub async fn run(sock: Option<PathBuf>, tool: &str, cwd: Option<PathBuf>) -> Result<i32> {
    let cwd = match cwd {
        Some(p) => p,
        None => std::env::current_dir().context("读取当前目录失败")?,
    };
    let cwd = cwd
        .canonicalize()
        .with_context(|| format!("目录 {} 不存在", cwd.display()))?;
    let (rows, cols) = term_size();
    let first = ClientMsg::NewSession {
        tool: tool.to_string(),
        cwd: Some(cwd.to_string_lossy().into_owned()),
        rows,
        cols,
    };
    session(connect(sock).await?, first).await
}

/// `rd-host ls`：列出会话。
pub async fn ls(sock: Option<PathBuf>) -> Result<()> {
    let mut conn = connect(sock).await?;
    conn.send(&ClientMsg::ListSessions).await?;
    match conn.recv::<HostMsg>().await? {
        HostMsg::Sessions(list) => {
            print!("{}", format_sessions(&list));
            Ok(())
        }
        HostMsg::Error(e) => bail!("{}", rd_core::msg::render(&e, true)),
        _ => bail!("host 返回了意料之外的消息"),
    }
}

/// `rd-host attach <id>`：挂接已有会话。返回进程退出码。
pub async fn attach(sock: Option<PathBuf>, id: u64) -> Result<i32> {
    let (rows, cols) = term_size();
    session(
        connect(sock).await?,
        ClientMsg::Attach {
            session: id,
            rows,
            cols,
        },
    )
    .await
}

fn finish(outcome: Result<Outcome>, id: u64) -> Result<i32> {
    match outcome {
        Ok(Outcome::Detached) => {
            eprintln!("\r\n[已分离，会话 {id} 仍在运行；`rd-host attach {id}` 重新挂接]");
            Ok(0)
        }
        Ok(Outcome::Exited(code)) => {
            eprintln!(
                "\r\n[会话 {id} 已结束{}]",
                code.map(|c| format!("，退出码 {c}")).unwrap_or_default()
            );
            Ok(code.unwrap_or(0))
        }
        Ok(Outcome::Error(e)) => bail!("{e}"),
        Err(e) => {
            eprintln!("\r\n[与 host 的连接中断，会话 {id} 若仍在运行可 `rd-host attach {id}`]");
            Err(e)
        }
    }
}

enum Outcome {
    Detached,
    Exited(Option<i32>),
    Error(String),
}

/// 已建立并完成 Hello 握手的本机连接。
async fn handshake<C: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: C,
) -> Result<LocalConn<C>> {
    let mut conn = LocalConn::new(stream);
    conn.send(&ClientMsg::Hello {
        version: PROTO_VERSION,
    })
    .await?;
    match conn.recv::<HostMsg>().await? {
        HostMsg::Hello { version } if version == PROTO_VERSION => Ok(conn),
        HostMsg::Error(e) => bail!("host 拒绝连接：{}", rd_core::msg::render(&e, true)),
        _ => bail!("host 返回了意料之外的握手"),
    }
}

#[cfg(unix)]
mod transport {
    use super::*;
    use std::io::{Read, Write};
    use tokio::net::UnixStream;
    use tokio::signal::unix::{signal, SignalKind};

    pub type Conn = LocalConn<UnixStream>;

    /// 把标准输入切到 raw 模式，析构时还原。标准输入不是终端时不做任何事。
    struct RawMode {
        orig: libc::termios,
    }

    impl RawMode {
        fn enter() -> Option<Self> {
            // SAFETY: termios 是纯数据结构，tcgetattr 成功后才使用；失败（非终端）直接返回 None。
            unsafe {
                let mut t: libc::termios = std::mem::zeroed();
                if libc::tcgetattr(0, &mut t) != 0 {
                    return None;
                }
                let orig = t;
                libc::cfmakeraw(&mut t);
                if libc::tcsetattr(0, libc::TCSANOW, &t) != 0 {
                    return None;
                }
                Some(Self { orig })
            }
        }
    }

    impl Drop for RawMode {
        fn drop(&mut self) {
            // SAFETY: orig 来自成功的 tcgetattr。
            unsafe {
                libc::tcsetattr(0, libc::TCSANOW, &self.orig);
            }
        }
    }

    /// 当前终端的 (行, 列)；拿不到时用 24×80。
    pub fn term_size() -> (u16, u16) {
        // SAFETY: winsize 是纯数据结构，ioctl 失败时不使用其内容。
        unsafe {
            let mut ws: libc::winsize = std::mem::zeroed();
            if libc::ioctl(1, libc::TIOCGWINSZ, &mut ws) == 0 && ws.ws_row > 0 && ws.ws_col > 0 {
                (ws.ws_row, ws.ws_col)
            } else {
                (24, 80)
            }
        }
    }

    pub async fn connect(path: Option<PathBuf>) -> Result<Conn> {
        let path = path
            .or_else(default_socket_path)
            .ok_or_else(|| anyhow::anyhow!("找不到家目录，无法确定 socket 路径"))?;
        let stream = UnixStream::connect(&path)
            .await
            .with_context(|| format!("连不上 {}：rd-host 没有在运行（或本机通道未启用）。本机经 host 启动的会话依赖它常驻", path.display()))?;
        handshake(stream).await
    }

    enum Incoming {
        Data(Vec<u8>),
    }

    pub async fn session(mut conn: Conn, first: ClientMsg) -> Result<i32> {
        conn.send(&first).await?;
        let id = match conn.recv::<HostMsg>().await? {
            HostMsg::Attached { session, .. } => session,
            HostMsg::Error(e) => bail!("{}", rd_core::msg::render(&e, true)),
            _ => bail!("host 返回了意料之外的消息"),
        };

        // 标准输入是阻塞读取，放在独立线程；主任务退出时进程随之结束，不会被它卡住
        let (tx, mut stdin_rx) = async_mpsc::channel::<Incoming>(64);
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut stdin = std::io::stdin().lock();
            while let Ok(n) = stdin.read(&mut buf) {
                if n == 0 || tx.blocking_send(Incoming::Data(buf[..n].to_vec())).is_err() {
                    break;
                }
            }
        });

        let raw = RawMode::enter();
        let mut winch = signal(SignalKind::window_change()).context("监听窗口变化失败")?;
        let mut filter = DetachFilter::default();
        let mut stdin_open = true;
        let mut out = std::io::stdout();

        let outcome: Result<Outcome> = async {
            loop {
                tokio::select! {
                    ev = stdin_rx.recv(), if stdin_open => match ev {
                        Some(Incoming::Data(data)) => {
                            let (bytes, detach) = filter.feed(&data);
                            if !bytes.is_empty() {
                                conn.send(&ClientMsg::Input { session: id, data: bytes }).await?;
                            }
                            if detach {
                                let _ = conn.send(&ClientMsg::Detach { session: Some(id) }).await;
                                return Ok(Outcome::Detached);
                            }
                        }
                        None => stdin_open = false,
                    },
                    _ = winch.recv() => {
                        let (rows, cols) = term_size();
                        conn.send(&ClientMsg::Resize { session: id, rows, cols }).await?;
                    }
                    msg = conn.recv::<HostMsg>() => match msg? {
                        HostMsg::Snapshot { data: b, .. } | HostMsg::Output { data: b, .. } => {
                            out.write_all(&b)?;
                            out.flush()?;
                        }
                        HostMsg::Exited { code, .. } => return Ok(Outcome::Exited(code)),
                        HostMsg::Error(e) => return Ok(Outcome::Error(rd_core::msg::render(&e, true))),
                        _ => {}
                    },
                }
            }
        }
        .await;

        drop(raw); // 先还原终端，再打印提示
        finish(outcome, id)
    }
}

#[cfg(windows)]
mod transport {
    use super::*;
    use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
    use std::io::{Read, Write};
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};

    pub type Conn = LocalConn<NamedPipeClient>;

    struct RawMode;

    impl RawMode {
        fn enter() -> Option<Self> {
            enable_vt_output();
            match crossterm::terminal::enable_raw_mode() {
                Ok(()) => Some(Self),
                Err(_) => None, // stdin/stdout 不是控制台（重定向）：退回纯字节流模式
            }
        }
    }

    impl Drop for RawMode {
        fn drop(&mut self) {
            let _ = crossterm::terminal::disable_raw_mode();
        }
    }

    /// 让 Windows 控制台解释 ANSI 转义序列（输出快照/增量都依赖它）。
    fn enable_vt_output() {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Console::{
            GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
            STD_OUTPUT_HANDLE,
        };
        // SAFETY: 只读写标准输出句柄的控制台模式，失败时保持原样。
        unsafe {
            let h = GetStdHandle(STD_OUTPUT_HANDLE);
            if h.is_null() || h == INVALID_HANDLE_VALUE {
                return;
            }
            let mut mode = 0u32;
            if GetConsoleMode(h, &mut mode) == 0 {
                return;
            }
            let _ = SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
        }
    }

    pub fn term_size() -> (u16, u16) {
        match crossterm::terminal::size() {
            Ok((cols, rows)) if rows > 0 && cols > 0 => (rows, cols),
            _ => (24, 80),
        }
    }

    pub async fn connect(_path: Option<PathBuf>) -> Result<Conn> {
        use std::time::Duration;
        let name = local_pipe_name(&crate::ipc::default_host_dir());
        let mut last = None;
        // 宿主机刚启动时管道可能正在创建：短暂重试 ERROR_PIPE_BUSY / NotFound。
        for _ in 0..10 {
            match ClientOptions::new().open(&name) {
                Ok(stream) => return handshake(stream).await,
                Err(e) => {
                    last = Some(e);
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
        let e = last
            .map(|e| e.to_string())
            .unwrap_or_else(|| "unknown error".into());
        bail!("连不上 {name}：rd-host 没有在运行（或本机通道未启用）；{e}")
    }

    enum Incoming {
        Data(Vec<u8>),
        Resize((u16, u16)),
    }

    fn is_prefix(k: &KeyEvent) -> bool {
        k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char(']' | '5'))
    }

    /// 把 crossterm 按键翻译成终端字节（与 TUI 使用同一套映射）。
    fn key_bytes(k: &KeyEvent, app_cursor: bool) -> Option<Vec<u8>> {
        if is_prefix(k) {
            return Some(vec![0x1d]);
        }
        let (ctrl, alt, shift) = (
            k.modifiers.contains(KeyModifiers::CONTROL),
            k.modifiers.contains(KeyModifiers::ALT),
            k.modifiers.contains(KeyModifiers::SHIFT),
        );
        let arrow = |c: char| -> Vec<u8> {
            if alt {
                format!("\x1b\x1b[{c}").into_bytes()
            } else if ctrl {
                format!("\x1b[1;5{c}").into_bytes()
            } else if shift {
                format!("\x1b[1;2{c}").into_bytes()
            } else if app_cursor {
                format!("\x1bO{c}").into_bytes()
            } else {
                format!("\x1b[{c}").into_bytes()
            }
        };
        let mut out = match k.code {
            KeyCode::Char(c) if ctrl => match c.to_ascii_lowercase() {
                'a'..='z' => vec![c.to_ascii_lowercase() as u8 - b'a' + 1],
                '@' | ' ' => vec![0],
                '[' => vec![0x1b],
                '\\' | '4' => vec![0x1c],
                ']' | '5' => vec![0x1d],
                '^' | '6' => vec![0x1e],
                '_' | '7' => vec![0x1f],
                _ => return None,
            },
            KeyCode::Char(c) => c.to_string().into_bytes(),
            KeyCode::Enter if alt => b"\x1b\r".to_vec(),
            KeyCode::Enter => b"\r".to_vec(),
            KeyCode::Backspace => vec![0x7f],
            KeyCode::Tab => b"\t".to_vec(),
            KeyCode::BackTab => b"\x1b[Z".to_vec(),
            KeyCode::Esc => vec![0x1b],
            KeyCode::Up => arrow('A'),
            KeyCode::Down => arrow('B'),
            KeyCode::Right => arrow('C'),
            KeyCode::Left => arrow('D'),
            KeyCode::Home => b"\x1b[H".to_vec(),
            KeyCode::End => b"\x1b[F".to_vec(),
            KeyCode::PageUp => b"\x1b[5~".to_vec(),
            KeyCode::PageDown => b"\x1b[6~".to_vec(),
            KeyCode::Delete => b"\x1b[3~".to_vec(),
            KeyCode::Insert => b"\x1b[2~".to_vec(),
            KeyCode::F(n) => match n {
                1..=4 => format!("\x1bO{}", (b'P' + n - 1) as char).into_bytes(),
                5 => b"\x1b[15~".to_vec(),
                6..=8 => format!("\x1b[{}~", 17 + n - 6).into_bytes(),
                9 | 10 => format!("\x1b[{}~", 20 + n - 9).into_bytes(),
                11 | 12 => format!("\x1b[{}~", 23 + n - 11).into_bytes(),
                _ => return None,
            },
            _ => return None,
        };
        if alt && matches!(k.code, KeyCode::Char(_) | KeyCode::Backspace) && !ctrl {
            out.insert(0, 0x1b);
        }
        Some(out)
    }

    pub async fn session(mut conn: Conn, first: ClientMsg) -> Result<i32> {
        conn.send(&first).await?;
        let id = match conn.recv::<HostMsg>().await? {
            HostMsg::Attached { session, .. } => session,
            HostMsg::Error(e) => bail!("{}", rd_core::msg::render(&e, true)),
            _ => bail!("host 返回了意料之外的消息"),
        };

        let raw = RawMode::enter();
        let interactive = raw.is_some();
        let (tx, mut rx) = async_mpsc::channel::<Incoming>(64);
        if interactive {
            std::thread::spawn(move || loop {
                match event::read() {
                    Ok(Event::Key(k)) => {
                        if let Some(bytes) = key_bytes(&k, false) {
                            if tx.blocking_send(Incoming::Data(bytes)).is_err() {
                                break;
                            }
                        }
                    }
                    Ok(Event::Paste(s)) => {
                        if tx.blocking_send(Incoming::Data(s.into_bytes())).is_err() {
                            break;
                        }
                    }
                    Ok(Event::Resize(cols, rows)) => {
                        if tx.blocking_send(Incoming::Resize((rows, cols))).is_err() {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            });
        } else {
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let mut stdin = std::io::stdin().lock();
                while let Ok(n) = stdin.read(&mut buf) {
                    if n == 0 || tx.blocking_send(Incoming::Data(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            });
        }

        let mut filter = DetachFilter::default();
        let mut stdin_open = true;
        let mut out = std::io::stdout();
        let mut last_size = term_size();

        let outcome: Result<Outcome> = async {
            loop {
                tokio::select! {
                    ev = rx.recv(), if stdin_open => match ev {
                        Some(Incoming::Data(data)) => {
                            let (bytes, detach) = filter.feed(&data);
                            if !bytes.is_empty() {
                                conn.send(&ClientMsg::Input { session: id, data: bytes }).await?;
                            }
                            if detach {
                                let _ = conn.send(&ClientMsg::Detach { session: Some(id) }).await;
                                return Ok(Outcome::Detached);
                            }
                        }
                        Some(Incoming::Resize((rows, cols))) => {
                            last_size = (rows, cols);
                            conn.send(&ClientMsg::Resize { session: id, rows, cols }).await?;
                        }
                        None => stdin_open = false,
                    },
                    _ = tokio::time::sleep(std::time::Duration::from_millis(500)), if interactive => {
                        let now = term_size();
                        if now != last_size {
                            last_size = now;
                            conn.send(&ClientMsg::Resize { session: id, rows: now.0, cols: now.1 }).await?;
                        }
                    }
                    msg = conn.recv::<HostMsg>() => match msg? {
                        HostMsg::Snapshot { data: b, .. } | HostMsg::Output { data: b, .. } => {
                            out.write_all(&b)?;
                            out.flush()?;
                        }
                        HostMsg::Exited { code, .. } => return Ok(Outcome::Exited(code)),
                        HostMsg::Error(e) => return Ok(Outcome::Error(rd_core::msg::render(&e, true))),
                        _ => {}
                    },
                }
            }
        }
        .await;

        drop(raw);
        finish(outcome, id)
    }
}

#[cfg(unix)]
use transport::{connect, session, term_size};
#[cfg(windows)]
use transport::{connect, session, term_size};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_input_passes_through() {
        let mut f = DetachFilter::default();
        assert_eq!(f.feed(b"hello"), (b"hello".to_vec(), false));
    }

    #[test]
    fn prefix_then_d_detaches_and_drops_the_rest() {
        let mut f = DetachFilter::default();
        assert_eq!(f.feed(b"ab\x1dxyz"), (b"ab\x1dxyz".to_vec(), false)); // \x1d x：不是分离键，原样转发
        let mut f = DetachFilter::default();
        assert_eq!(f.feed(b"ab\x1ddzzz"), (b"ab".to_vec(), true));
    }

    #[test]
    fn prefix_state_survives_across_chunks() {
        let mut f = DetachFilter::default();
        assert_eq!(f.feed(b"a\x1d"), (b"a".to_vec(), false));
        assert_eq!(f.feed(b"d"), (vec![], true));
    }

    #[test]
    fn double_prefix_sends_one_literal() {
        let mut f = DetachFilter::default();
        assert_eq!(f.feed(b"\x1d\x1dq"), (b"\x1dq".to_vec(), false));
    }

    #[test]
    fn prefix_followed_by_other_key_forwards_both() {
        let mut f = DetachFilter::default();
        assert_eq!(f.feed(b"\x1dq"), (b"\x1dq".to_vec(), false));
    }

    #[test]
    fn format_lists_sessions() {
        let list = vec![
            SessionInfo {
                id: 1,
                name: "claude".into(),
                rows: 24,
                cols: 80,
                running: true,
                exit_code: None,
                attached: 2,
                cwd: String::new(),
            },
            SessionInfo {
                id: 2,
                name: "shell".into(),
                rows: 24,
                cols: 80,
                running: false,
                exit_code: Some(0),
                attached: 0,
                cwd: String::new(),
            },
        ];
        let s = format_sessions(&list);
        assert!(
            s.contains("claude") && s.contains("运行中") && s.contains("已退出(0)"),
            "{s}"
        );
        assert_eq!(format_sessions(&[]), "没有会话\n");
    }
}
