//! 本机通道：同一系统用户的终端经本机传输（Unix socket / Windows 命名管道）挂接 host 的会话，
//! 与手机共用同一个 PTY。协议与服务逻辑平台无关，只有监听/连接和终端控制按平台实现。
//!
//! 设计见 docs/Session-Takeover.md §3。
//!
//! | 项 | 规则 |
//! |---|---|
//! | 认证 | Unix：目录 0700、socket 0600、对端 uid 等于本进程 uid；Windows：命名管道 DACL 收紧到当前用户并核对对端用户 SID |
//! | 消息 | 复用 `ClientMsg` / `HostMsg` 的会话子集；项目、文件、git 消息一律拒绝 |
//! | 编码 | `u32 大端长度 | postcard`，单条上限与远端协议相同 |

use crate::{
    config::ToolRegistry,
    handler::{create_session, next_event, to_wire, Current},
    session::{Session, SessionEvent, SessionManager},
};
#[cfg(unix)]
use anyhow::Context;
use anyhow::{anyhow, bail, Result};
use rd_core::proto::{ClientMsg, HostMsg, LOCAL_PROTO_VERSION, MAX_MSG, PROTO_VERSION};
use serde::{de::DeserializeOwned, Serialize};
#[cfg(windows)]
use std::path::Path;
use std::sync::Arc;
#[cfg(unix)]
use std::{
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
        net::UnixStream as StdUnixStream,
    },
    path::{Path, PathBuf},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
#[cfg(unix)]
use tokio::net::UnixListener;

/// 默认的 socket 路径：`~/.rustdev/host.sock`。
#[cfg(unix)]
pub fn default_socket_path() -> Option<PathBuf> {
    crate::home_dir().map(|h| h.join(".rustdev").join("host.sock"))
}

#[cfg(unix)]
fn euid() -> u32 {
    // SAFETY: geteuid 没有前置条件，不会失败。
    unsafe { libc::geteuid() }
}

/// 确保 socket 所在目录存在，且只有当前用户能进入：不存在就以 0700 创建；
/// 已存在则必须是真实目录（不是符号链接）、属于当前用户、组和其他人没有任何权限，否则拒绝。
#[cfg(unix)]
fn prepare_dir(dir: &Path) -> Result<()> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) => {
            if !m.is_dir() {
                bail!("{} 不是目录（符号链接也不接受）", dir.display());
            }
            if m.uid() != euid() {
                bail!("{} 不属于当前用户", dir.display());
            }
            if m.mode() & 0o077 != 0 {
                bail!(
                    "{} 权限为 {:o}，组或其他用户可访问；请先 chmod 700",
                    dir.display(),
                    m.mode() & 0o777
                );
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .with_context(|| format!("创建 {} 失败", dir.display()))?;
            // 递归创建时父目录也按 0700 建出；已存在的父目录不动，所以再校验一次最终目录
            prepare_dir(dir)
        }
        Err(e) => Err(e).with_context(|| format!("读取 {} 失败", dir.display())),
    }
}

/// 绑定本机通道。残留的旧 socket（没有进程在监听）会被清理；已有 host 在监听则报错，不会顶掉它。
#[cfg(unix)]
pub fn bind(path: &Path) -> Result<UnixListener> {
    let dir = path
        .parent()
        .ok_or_else(|| anyhow!("socket 路径没有父目录"))?;
    prepare_dir(dir)?;
    match std::fs::symlink_metadata(path) {
        Ok(m) => {
            if !m.file_type().is_socket() {
                bail!("{} 已存在且不是 socket，拒绝覆盖", path.display());
            }
            if StdUnixStream::connect(path).is_ok() {
                bail!("{} 上已有 host 在监听", path.display());
            }
            std::fs::remove_file(path)
                .with_context(|| format!("清理旧 socket {} 失败", path.display()))?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("读取 {} 失败", path.display())),
    }
    let listener =
        UnixListener::bind(path).with_context(|| format!("绑定 {} 失败", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .context("设置 socket 权限失败")?;
    Ok(listener)
}

/// Windows 本机通道的命名管道名：与单次请求的 `\\.\pipe\rustdev-<hash>` 分开，避免和 Spawn/ShowWindow 冲突。
#[cfg(windows)]
pub fn local_pipe_name(host_dir: &Path) -> String {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(host_dir.to_string_lossy().as_bytes());
    format!(r"\\.\pipe\rustdev-local-{}", hex::encode(&h[..4]))
}

/// Windows：在 tokio 运行时内启动命名管道本机通道；失败只告警，不影响手机侧功能。
#[cfg(windows)]
pub fn spawn_default(mgr: Arc<SessionManager>, tools: Arc<ToolRegistry>) {
    let name = local_pipe_name(&crate::ipc::default_host_dir());
    tokio::spawn(async move {
        if let Err(e) = serve_windows(name, mgr, tools).await {
            tracing::warn!("local channel disabled: {e:#}");
        }
    });
}

#[cfg(windows)]
async fn serve_windows(
    name: String,
    mgr: Arc<SessionManager>,
    tools: Arc<ToolRegistry>,
) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    use tokio::net::windows::named_pipe::ServerOptions;
    use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;

    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(&name)?;
    if let Err(e) = crate::ipc::restrict_dacl_to_current_user(&server) {
        tracing::warn!("local pipe {name}: could not restrict DACL to the current user: {e}");
    }
    // SAFETY: 管道对象存活期间句柄有效；用完立即关闭临时句柄。
    let verify_peer = |pipe: &tokio::net::windows::named_pipe::NamedPipeServer| -> bool {
        let raw = pipe.as_raw_handle();
        let mut pid: u32 = 0;
        // SAFETY: raw 是有效的命名管道服务端句柄，pid 写入栈变量。
        let ok = unsafe {
            GetNamedPipeClientProcessId(raw as windows_sys::Win32::Foundation::HANDLE, &mut pid)
        } != 0;
        ok && pid != 0 && crate::win_proc::same_user(pid)
    };
    tracing::info!("local channel listening on {name}");
    loop {
        server.connect().await?;
        let next = ServerOptions::new()
            .reject_remote_clients(true)
            .create(&name)?;
        let old = std::mem::replace(&mut server, next);
        if !verify_peer(&old) {
            tracing::warn!("local channel: rejected client from another user");
            continue;
        }
        let (mgr, tools) = (mgr.clone(), tools.clone());
        tokio::spawn(async move {
            if let Err(e) = serve_conn(LocalConn::new(old), mgr, tools).await {
                tracing::debug!("local connection ended: {e:#}");
            }
        });
    }
}

/// 在默认路径上启动本机通道；失败只告警，不影响手机侧功能。必须在 tokio 运行时内调用。
#[cfg(unix)]
pub fn spawn_default(mgr: Arc<SessionManager>, tools: Arc<ToolRegistry>) {
    let Some(path) = default_socket_path() else {
        tracing::warn!("local channel disabled: no home directory");
        return;
    };
    match bind(&path) {
        Ok(listener) => {
            tracing::info!("local channel listening on {}", path.display());
            tokio::spawn(serve(listener, mgr, tools));
        }
        Err(e) => tracing::warn!("local channel disabled: {e:#}"),
    }
}

/// 接受本机连接，直到监听器出错。
#[cfg(unix)]
pub async fn serve(listener: UnixListener, mgr: Arc<SessionManager>, tools: Arc<ToolRegistry>) {
    loop {
        let stream = match listener.accept().await {
            Ok((s, _)) => s,
            Err(e) => {
                tracing::warn!("local accept failed: {e}");
                return;
            }
        };
        // 文件权限之外再查一次对端身份
        match stream.peer_cred() {
            Ok(c) if c.uid() == euid() => {}
            _ => continue,
        }
        let (mgr, tools) = (mgr.clone(), tools.clone());
        tokio::spawn(async move {
            if let Err(e) = serve_conn(LocalConn::new(stream), mgr, tools).await {
                tracing::debug!("local connection ended: {e:#}");
            }
        });
    }
}

/// 长度前缀 + postcard 的消息连接。`recv` 取消安全：已读到的字节保存在 `buf`，可放进 `select!`。
pub struct LocalConn<S> {
    s: S,
    buf: Vec<u8>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> LocalConn<S> {
    pub fn new(s: S) -> Self {
        Self { s, buf: Vec::new() }
    }

    pub async fn send<T: Serialize>(&mut self, msg: &T) -> Result<()> {
        let body = postcard::to_stdvec(msg).map_err(|e| anyhow!("encode: {e}"))?;
        if body.len() > MAX_MSG {
            bail!("message too large: {}", body.len());
        }
        let mut out = Vec::with_capacity(4 + body.len());
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
        self.s.write_all(&out).await?;
        self.s.flush().await?;
        Ok(())
    }

    pub async fn recv<T: DeserializeOwned>(&mut self) -> Result<T> {
        loop {
            if self.buf.len() >= 4 {
                let len = u32::from_be_bytes(self.buf[..4].try_into().unwrap()) as usize;
                if len > MAX_MSG {
                    bail!("peer sent oversized message: {len}");
                }
                if self.buf.len() >= 4 + len {
                    let msg = postcard::from_bytes(&self.buf[4..4 + len])
                        .map_err(|e| anyhow!("decode: {e}"));
                    self.buf.drain(..4 + len);
                    return msg;
                }
            }
            let mut chunk = [0u8; 16 * 1024];
            let n = self.s.read(&mut chunk).await?;
            if n == 0 {
                bail!("connection closed");
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }
}

async fn serve_conn<S: AsyncRead + AsyncWrite + Unpin>(
    mut conn: LocalConn<S>,
    mgr: Arc<SessionManager>,
    tools: Arc<ToolRegistry>,
) -> Result<()> {
    match conn.recv::<ClientMsg>().await? {
        // 本机通道的会话子集从版本 7 起没有变过：7 到当前版本的命令行都接受，按它的版本应答
        ClientMsg::Hello { version }
            if (LOCAL_PROTO_VERSION..=PROTO_VERSION).contains(&version) =>
        {
            conn.send(&HostMsg::Hello { version }).await?
        }
        _ => {
            let _ = conn
                .send(&HostMsg::Error(format!(
                    "expected Hello with version {LOCAL_PROTO_VERSION}..={PROTO_VERSION}"
                )))
                .await;
            bail!("bad hello");
        }
    }
    let mut cur: Option<Current> = None;
    let result = message_loop(&mut conn, &mgr, &tools, &mut cur).await;
    if let Some(c) = cur.take() {
        c.session.detach(c.sub_id); // 本机终端断开只摘除订阅，会话继续运行
    }
    result
}

async fn message_loop<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut LocalConn<S>,
    mgr: &Arc<SessionManager>,
    tools: &Arc<ToolRegistry>,
    cur: &mut Option<Current>,
) -> Result<()> {
    loop {
        tokio::select! {
            msg = conn.recv::<ClientMsg>() => handle(conn, mgr, tools, cur, msg?).await?,
            ev = next_event(cur) => match ev {
                Some(SessionEvent::Output(b)) => conn.send(&HostMsg::Output(b)).await?,
                Some(SessionEvent::Exited(code)) => {
                    if let Some(c) = cur.take() {
                        conn.send(&HostMsg::Exited { session: c.session.id, code }).await?;
                    }
                }
                None => resync_or_finish(conn, cur).await?,
            }
        }
    }
}

/// 订阅通道被关闭：本连接太慢被丢弃则重新挂接并下发快照；会话已结束则通知退出。
async fn resync_or_finish<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut LocalConn<S>,
    cur: &mut Option<Current>,
) -> Result<()> {
    let Some(c) = cur.take() else { return Ok(()) };
    let info = c.session.info();
    if !info.running {
        return conn
            .send(&HostMsg::Exited {
                session: info.id,
                code: info.exit_code,
            })
            .await;
    }
    let att = c.session.attach(c.size.0, c.size.1)?;
    conn.send(&HostMsg::Snapshot(att.snapshot)).await?;
    *cur = Some(Current {
        session: c.session,
        sub_id: att.sub_id,
        events: att.events,
        size: att.size,
    });
    Ok(())
}

async fn attach_to<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut LocalConn<S>,
    cur: &mut Option<Current>,
    session: Arc<Session>,
    rows: u16,
    cols: u16,
) -> Result<()> {
    if let Some(old) = cur.take() {
        old.session.detach(old.sub_id);
    }
    let att = session.attach(rows, cols)?;
    conn.send(&HostMsg::Attached {
        session: session.id,
        rows: att.size.0,
        cols: att.size.1,
    })
    .await?;
    conn.send(&HostMsg::Snapshot(att.snapshot)).await?;
    match att.exited {
        Some(code) => {
            conn.send(&HostMsg::Exited {
                session: session.id,
                code,
            })
            .await?
        }
        None => {
            *cur = Some(Current {
                session,
                sub_id: att.sub_id,
                events: att.events,
                size: att.size,
            })
        }
    }
    Ok(())
}

async fn handle<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut LocalConn<S>,
    mgr: &Arc<SessionManager>,
    tools: &Arc<ToolRegistry>,
    cur: &mut Option<Current>,
    msg: ClientMsg,
) -> Result<()> {
    let err = |m: &str| HostMsg::Error(m.to_string());
    match msg {
        ClientMsg::Hello { .. } => conn.send(&err("duplicate Hello")).await?,
        ClientMsg::ListTools => conn.send(&HostMsg::Tools(tools.names())).await?,
        ClientMsg::ListSessions => {
            conn.send(&HostMsg::Sessions(
                mgr.list_for_clients().into_iter().map(to_wire).collect(),
            ))
            .await?
        }
        ClientMsg::NewSession {
            tool,
            cwd,
            rows,
            cols,
        } => {
            let cwd = match cwd {
                None => None,
                Some(p) => match std::fs::canonicalize(&p) {
                    Ok(path) if path.is_dir() => Some(crate::simplified_path(path)),
                    _ => return conn.send(&err("cwd is not an existing directory")).await,
                },
            };
            match create_session(mgr, tools, &tool, cwd, rows, cols) {
                Ok(s) => attach_to(conn, cur, s, rows, cols).await?,
                Err(e) => conn.send(&HostMsg::Error(e)).await?,
            }
        }
        ClientMsg::Attach {
            session,
            rows,
            cols,
        } => match mgr.get(session) {
            Some(s) => attach_to(conn, cur, s, rows, cols).await?,
            None => conn.send(&err("no such session")).await?,
        },
        ClientMsg::Detach => {
            if let Some(c) = cur.take() {
                c.session.detach(c.sub_id);
            }
            conn.send(&HostMsg::Detached).await?;
        }
        ClientMsg::Input(data) => match cur {
            Some(c) => {
                if let Err(e) = c.session.write_input(&data) {
                    conn.send(&HostMsg::Error(format!("{e:#}"))).await?;
                }
            }
            None => conn.send(&err("not attached")).await?,
        },
        ClientMsg::InputTo { session, data } => {
            if let Some(c) = cur.as_ref().filter(|c| c.session.id == session) {
                if let Err(e) = c.session.write_input(&data) {
                    conn.send(&HostMsg::Error(format!("{e:#}"))).await?;
                }
            }
        }
        ClientMsg::ResizeTo {
            session,
            rows,
            cols,
        } => {
            if let Some(c) = cur.as_mut().filter(|c| c.session.id == session) {
                match c.session.resize(rows, cols) {
                    Ok(()) => c.size = (rows.max(1), cols.max(1)),
                    Err(e) => conn.send(&HostMsg::Error(format!("{e:#}"))).await?,
                }
            }
        }
        ClientMsg::Resize { rows, cols } => {
            if let Some(c) = cur {
                match c.session.resize(rows, cols) {
                    Ok(()) => c.size = (rows.max(1), cols.max(1)),
                    Err(e) => conn.send(&HostMsg::Error(format!("{e:#}"))).await?,
                }
            }
        }
        ClientMsg::Kill { session } => match mgr.get(session) {
            Some(s) => {
                if let Err(e) = s.kill() {
                    conn.send(&HostMsg::Error(format!("{e:#}"))).await?;
                }
            }
            None => conn.send(&err("no such session")).await?,
        },
        // 项目、文件、git 只经远端通道提供，本机通道不开放
        ClientMsg::ListProjects
        | ClientMsg::ProjectReq { .. }
        | ClientMsg::ListDir { .. }
        | ClientMsg::ReadFile { .. }
        | ClientMsg::WriteFile { .. }
        | ClientMsg::GitStatus { .. }
        | ClientMsg::GitDiff { .. }
        | ClientMsg::GitReq { .. }
        | ClientMsg::NewSessionInProject { .. }
        | ClientMsg::ListExternal
        | ClientMsg::Takeover { .. }
        | ClientMsg::TakeoverChecked { .. }
        | ClientMsg::BrowseDir { .. }
        | ClientMsg::OpenProject { .. }
        | ClientMsg::CloseProject { .. }
        | ClientMsg::CreateDir { .. } => {
            conn.send(&err("not available on the local channel"))
                .await?
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Tool;

    fn test_tools() -> Arc<ToolRegistry> {
        let mut tools = std::collections::BTreeMap::new();
        tools.insert(
            "shell".to_string(),
            Tool {
                program: "sh".into(),
                args: vec![],
                env: Default::default(),
            },
        );
        Arc::new(ToolRegistry::from_tools(tools))
    }

    /// 协议与服务循环不依赖具体传输：用内存双工流在任意平台验证握手、工具列表和拒绝消息。
    #[tokio::test]
    async fn handshake_and_session_subset_work_over_any_duplex_stream() {
        let (client, server) = tokio::io::duplex(4096);
        let mgr = Arc::new(SessionManager::new());
        tokio::spawn(serve_conn(LocalConn::new(server), mgr, test_tools()));
        let mut c = LocalConn::new(client);
        c.send(&ClientMsg::Hello {
            version: PROTO_VERSION,
        })
        .await
        .unwrap();
        match c.recv::<HostMsg>().await.unwrap() {
            HostMsg::Hello { version } => assert_eq!(version, PROTO_VERSION),
            other => panic!("unexpected handshake: {other:?}"),
        }
        c.send(&ClientMsg::ListTools).await.unwrap();
        match c.recv::<HostMsg>().await.unwrap() {
            HostMsg::Tools(names) => assert_eq!(names, vec!["shell".to_string()]),
            other => panic!("unexpected tools: {other:?}"),
        }
        c.send(&ClientMsg::ListSessions).await.unwrap();
        assert!(matches!(c.recv::<HostMsg>().await.unwrap(), HostMsg::Sessions(v) if v.is_empty()));
        c.send(&ClientMsg::ListDir {
            project: "p".into(),
            path: "".into(),
        })
        .await
        .unwrap();
        match c.recv::<HostMsg>().await.unwrap() {
            HostMsg::Error(e) => assert!(e.contains("not available")),
            other => panic!("unexpected reply: {other:?}"),
        }
    }
}
