//! 本机终端客户端：`rd-host run` / `attach` / `ls`，经 [`crate::local`] 的 socket 连接常驻的 host。
//!
//! 分离键：`Ctrl-]` 然后 `d`。连续按两次 `Ctrl-]` 发送一个真正的 `Ctrl-]`。

use crate::local::{default_socket_path, LocalConn};
use anyhow::{anyhow, bail, Context, Result};
use rd_core::proto::{ClientMsg, HostMsg, SessionInfo, PROTO_VERSION};
use std::{
    io::{Read, Write},
    path::PathBuf,
};
use tokio::{net::UnixStream, signal::unix::{signal, SignalKind}, sync::mpsc};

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
fn term_size() -> (u16, u16) {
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

async fn connect(path: Option<PathBuf>) -> Result<LocalConn<UnixStream>> {
    let path = path.or_else(default_socket_path).ok_or_else(|| anyhow!("找不到家目录，无法确定 socket 路径"))?;
    let stream = UnixStream::connect(&path)
        .await
        .with_context(|| format!("连不上 {}：rd-host 没有在运行（或本机通道未启用）。本机经 host 启动的会话依赖它常驻", path.display()))?;
    let mut conn = LocalConn::new(stream);
    conn.send(&ClientMsg::Hello { version: PROTO_VERSION }).await?;
    match conn.recv::<HostMsg>().await? {
        HostMsg::Hello { version } if version == PROTO_VERSION => Ok(conn),
        HostMsg::Error(e) => bail!("host 拒绝连接：{e}"),
        _ => bail!("host 返回了意料之外的握手"),
    }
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
        HostMsg::Error(e) => bail!("{e}"),
        _ => bail!("host 返回了意料之外的消息"),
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
        s.push_str(&format!("{:<5} {:<11} {:<9} {}\n", i.id, i.name, state, i.attached));
    }
    s
}

/// `rd-host run <tool> [--cwd DIR]`：新建会话并挂接。默认目录是当前目录。返回进程退出码。
pub async fn run(sock: Option<PathBuf>, tool: &str, cwd: Option<PathBuf>) -> Result<i32> {
    let cwd = match cwd {
        Some(p) => p,
        None => std::env::current_dir().context("读取当前目录失败")?,
    };
    let cwd = cwd.canonicalize().with_context(|| format!("目录 {} 不存在", cwd.display()))?;
    let (rows, cols) = term_size();
    let first = ClientMsg::NewSession { tool: tool.to_string(), cwd: Some(cwd.to_string_lossy().into_owned()), rows, cols };
    session(connect(sock).await?, first).await
}

/// `rd-host attach <id>`：挂接已有会话。返回进程退出码。
pub async fn attach(sock: Option<PathBuf>, id: u64) -> Result<i32> {
    let (rows, cols) = term_size();
    session(connect(sock).await?, ClientMsg::Attach { session: id, rows, cols }).await
}

async fn session(mut conn: LocalConn<UnixStream>, first: ClientMsg) -> Result<i32> {
    conn.send(&first).await?;
    let id = match conn.recv::<HostMsg>().await? {
        HostMsg::Attached { session, .. } => session,
        HostMsg::Error(e) => bail!("{e}"),
        _ => bail!("host 返回了意料之外的消息"),
    };

    // 标准输入是阻塞读取，放在独立线程；主任务退出时进程随之结束，不会被它卡住
    let (tx, mut stdin_rx) = mpsc::channel::<Vec<u8>>(64);
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut stdin = std::io::stdin().lock();
        while let Ok(n) = stdin.read(&mut buf) {
            if n == 0 || tx.blocking_send(buf[..n].to_vec()).is_err() {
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
                chunk = stdin_rx.recv(), if stdin_open => match chunk {
                    Some(data) => {
                        let (bytes, detach) = filter.feed(&data);
                        if !bytes.is_empty() {
                            conn.send(&ClientMsg::Input(bytes)).await?;
                        }
                        if detach {
                            let _ = conn.send(&ClientMsg::Detach).await;
                            return Ok(Outcome::Detached);
                        }
                    }
                    None => stdin_open = false,
                },
                _ = winch.recv() => {
                    let (rows, cols) = term_size();
                    conn.send(&ClientMsg::Resize { rows, cols }).await?;
                }
                msg = conn.recv::<HostMsg>() => match msg? {
                    HostMsg::Snapshot(b) | HostMsg::Output(b) => {
                        out.write_all(&b)?;
                        out.flush()?;
                    }
                    HostMsg::Exited { code, .. } => return Ok(Outcome::Exited(code)),
                    HostMsg::Error(e) => return Ok(Outcome::Error(e)),
                    _ => {}
                },
            }
        }
    }
    .await;

    drop(raw); // 先还原终端，再打印提示
    match outcome {
        Ok(Outcome::Detached) => {
            eprintln!("\r\n[已分离，会话 {id} 仍在运行；`rd-host attach {id}` 重新挂接]");
            Ok(0)
        }
        Ok(Outcome::Exited(code)) => {
            eprintln!("\r\n[会话 {id} 已结束{}]", code.map(|c| format!("，退出码 {c}")).unwrap_or_default());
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
            SessionInfo { id: 1, name: "claude".into(), rows: 24, cols: 80, running: true, exit_code: None, attached: 2 },
            SessionInfo { id: 2, name: "shell".into(), rows: 24, cols: 80, running: false, exit_code: Some(0), attached: 0 },
        ];
        let s = format_sessions(&list);
        assert!(s.contains("claude") && s.contains("运行中") && s.contains("已退出(0)"), "{s}");
        assert_eq!(format_sessions(&[]), "没有会话\n");
    }
}
