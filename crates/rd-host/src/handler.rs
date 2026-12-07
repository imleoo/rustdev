//! 一条已通过白名单的端到端连接上的终端协议处理。

use crate::{config::ToolRegistry, files, git, projects, HostState};
use crate::session::{Session, SessionEvent, SessionManager, SpawnSpec};
use anyhow::{bail, Result};
use rd_core::{
    link::LinkTx,
    proto::{ClientMsg, HostMsg, MsgConn, SessionInfo, PROTO_VERSION},
    wire::{Frame, FrameType},
};
use std::{path::PathBuf, sync::Arc};

/// 同时运行的会话数上限，避免被远端耗尽宿主机资源。
pub const MAX_RUNNING_SESSIONS: usize = 16;

struct Current {
    session: Arc<Session>,
    sub_id: u64,
    events: tokio::sync::mpsc::Receiver<SessionEvent>,
    size: (u16, u16),
}

async fn next_event(cur: &mut Option<Current>) -> Option<SessionEvent> {
    match cur {
        Some(c) => c.events.recv().await,
        None => std::future::pending().await,
    }
}

fn to_wire(i: crate::session::SessionInfo) -> SessionInfo {
    SessionInfo {
        id: i.id,
        name: i.name,
        rows: i.rows,
        cols: i.cols,
        running: i.running,
        exit_code: i.exit_code,
        attached: i.attached as u32,
    }
}

/// 版本握手：客户端先发 Hello，版本必须匹配。
async fn hello(conn: &mut MsgConn) -> Result<()> {
    match conn.recv::<ClientMsg>().await? {
        ClientMsg::Hello { version } if version == PROTO_VERSION => {
            conn.send(&HostMsg::Hello { version: PROTO_VERSION }).await?;
            Ok(())
        }
        _ => {
            let _ = conn.send(&HostMsg::Error(format!("expected Hello with version {PROTO_VERSION}"))).await;
            bail!("bad hello");
        }
    }
}

/// 对尚未被授权的设备：只接受一条 `Pair`。令牌正确则加入白名单，并告诉 server 允许它路由过来。
/// 返回是否配对成功。
pub async fn serve_pairing(mut conn: MsgConn, peer: &[u8], state: &HostState, link: &LinkTx) -> Result<bool> {
    hello(&mut conn).await?;
    let (token, name) = match conn.recv::<ClientMsg>().await? {
        ClientMsg::Pair { token, name } => (token, name),
        _ => {
            let _ = conn.send(&HostMsg::Error("pairing required".into())).await;
            return Ok(false);
        }
    };
    if !state.pairing.consume(&token) {
        // 猜错次数达到上限时窗口已作废：同步关闭 server 侧的窗口，别让它白白开到超时
        if state.pairing.remaining().is_none() {
            let _ = link.send(Frame::new(FrameType::PairWindow, 0, 0u16.to_be_bytes().to_vec())).await;
        }
        let _ = conn.send(&HostMsg::Error("pairing rejected".into())).await;
        return Ok(false);
    }
    state.policy.add(peer.to_vec(), &name)?;
    // 先让 server 允许该设备，再回复 Paired：设备收到后立刻重连，那时 server 必须已有这条配对关系
    link.send(Frame::new(FrameType::Allow, 0, peer.to_vec())).await?;
    link.send(Frame::new(FrameType::PairWindow, 0, 0u16.to_be_bytes().to_vec())).await?;
    conn.send(&HostMsg::Paired).await?;
    Ok(true)
}

pub async fn serve_terminal(mut conn: MsgConn, mgr: Arc<SessionManager>, tools: Arc<ToolRegistry>, roots: Arc<Vec<PathBuf>>) -> Result<()> {
    hello(&mut conn).await?;

    let mut cur: Option<Current> = None;
    let result = loop_messages(&mut conn, &mgr, &tools, &roots, &mut cur).await;
    if let Some(c) = cur.take() {
        c.session.detach(c.sub_id); // 断开只摘除订阅，会话继续运行
    }
    result
}

async fn loop_messages(
    conn: &mut MsgConn,
    mgr: &Arc<SessionManager>,
    tools: &Arc<ToolRegistry>,
    roots: &Arc<Vec<PathBuf>>,
    cur: &mut Option<Current>,
) -> Result<()> {
    loop {
        tokio::select! {
            msg = conn.recv::<ClientMsg>() => {
                handle(conn, mgr, tools, roots, cur, msg?).await?;
            }
            ev = next_event(cur) => {
                match ev {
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
}

/// 订阅通道被关闭：要么本连接太慢被丢弃（重新挂接，下发新快照），要么会话已结束。
async fn resync_or_finish(conn: &mut MsgConn, cur: &mut Option<Current>) -> Result<()> {
    let Some(c) = cur.take() else { return Ok(()) };
    let info = c.session.info();
    if !info.running {
        conn.send(&HostMsg::Exited { session: info.id, code: info.exit_code }).await?;
        return Ok(());
    }
    let att = c.session.attach(c.size.0, c.size.1)?;
    conn.send(&HostMsg::Snapshot(att.snapshot)).await?;
    *cur = Some(Current { session: c.session, sub_id: att.sub_id, events: att.events, size: att.size });
    Ok(())
}

async fn attach_to(
    conn: &mut MsgConn,
    cur: &mut Option<Current>,
    session: Arc<Session>,
    rows: u16,
    cols: u16,
) -> Result<()> {
    if let Some(old) = cur.take() {
        old.session.detach(old.sub_id);
    }
    let att = session.attach(rows, cols)?;
    conn.send(&HostMsg::Attached { session: session.id, rows: att.size.0, cols: att.size.1 }).await?;
    conn.send(&HostMsg::Snapshot(att.snapshot)).await?;
    match att.exited {
        Some(code) => conn.send(&HostMsg::Exited { session: session.id, code }).await?,
        None => *cur = Some(Current { session, sub_id: att.sub_id, events: att.events, size: att.size }),
    }
    Ok(())
}

async fn handle(
    conn: &mut MsgConn,
    mgr: &Arc<SessionManager>,
    tools: &Arc<ToolRegistry>,
    roots: &Arc<Vec<PathBuf>>,
    cur: &mut Option<Current>,
    msg: ClientMsg,
) -> Result<()> {
    let err = |m: &str| HostMsg::Error(m.to_string());
    match msg {
        ClientMsg::Hello { .. } => conn.send(&err("duplicate Hello")).await?,
        ClientMsg::Pair { .. } => conn.send(&err("already paired")).await?,
        ClientMsg::ListTools => conn.send(&HostMsg::Tools(tools.names())).await?,
        ClientMsg::ListSessions => {
            conn.send(&HostMsg::Sessions(mgr.list().into_iter().map(to_wire).collect())).await?
        }
        ClientMsg::NewSession { tool, cwd, rows, cols } => {
            let cwd = match cwd {
                None => None,
                Some(p) => match std::fs::canonicalize(&p) {
                    Ok(path) if path.is_dir() => Some(path),
                    _ => return conn.send(&err("cwd is not an existing directory")).await,
                },
            };
            start_session(conn, mgr, tools, cur, &tool, cwd, rows, cols).await?
        }
        ClientMsg::NewSessionInProject { tool, project, rows, cols } => match projects::resolve(roots, &project) {
            Ok(dir) => start_session(conn, mgr, tools, cur, &tool, Some(dir), rows, cols).await?,
            Err(e) => conn.send(&HostMsg::Error(format!("{e:#}"))).await?,
        },
        ClientMsg::ListProjects => conn.send(&HostMsg::Projects(projects::list(roots.clone()).await)).await?,
        ClientMsg::ListDir { project, path } => {
            let reply = match project_path(roots, &project, &path).await {
                Ok((_, real)) => match blocking(move || files::list_dir(&real)).await {
                    Ok(entries) => HostMsg::Dir { project, path, entries },
                    Err(e) => HostMsg::Error(format!("{e:#}")),
                },
                Err(e) => HostMsg::Error(format!("{e:#}")),
            };
            conn.send(&reply).await?
        }
        ClientMsg::ReadFile { project, path } => {
            let reply = match project_path(roots, &project, &path).await {
                Ok((_, real)) => match blocking(move || files::read_file(&real, files::MAX_READ)).await {
                    Ok(f) => HostMsg::File { project, path, size: f.size, truncated: f.truncated, binary: f.binary, data: f.data, rev: f.rev },
                    Err(e) => HostMsg::Error(format!("{e:#}")),
                },
                Err(e) => HostMsg::Error(format!("{e:#}")),
            };
            conn.send(&reply).await?
        }
        ClientMsg::WriteFile { project, path, data, base_rev } => {
            let reply = match project_path(roots, &project, &path).await {
                Ok((_, real)) => match blocking(move || files::write_text(&real, &data, &base_rev)).await {
                    Ok((size, rev)) => {
                        tracing::info!("wrote {path} ({size} bytes) in project {project}");
                        HostMsg::Written { project, path, size, rev }
                    }
                    Err(e) => HostMsg::Error(format!("{e:#}")),
                },
                Err(e) => HostMsg::Error(format!("{e:#}")),
            };
            conn.send(&reply).await?
        }
        ClientMsg::GitStatus { project } => {
            let reply = match projects::resolve(roots, &project) {
                Ok(dir) => match git::status(&dir).await {
                    Ok(text) => HostMsg::GitStatus { project, text },
                    Err(e) => HostMsg::Error(format!("{e:#}")),
                },
                Err(e) => HostMsg::Error(format!("{e:#}")),
            };
            conn.send(&reply).await?
        }
        ClientMsg::GitDiff { project, path } => {
            let reply = match git_diff(roots, &project, path.as_deref()).await {
                Ok((text, truncated)) => HostMsg::GitDiff { project, path, text, truncated },
                Err(e) => HostMsg::Error(format!("{e:#}")),
            };
            conn.send(&reply).await?
        }
        ClientMsg::Attach { session, rows, cols } => match mgr.get(session) {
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
        ClientMsg::Resize { rows, cols } => {
            if let Some(c) = cur {
                if let Err(e) = c.session.resize(rows, cols) {
                    conn.send(&HostMsg::Error(format!("{e:#}"))).await?;
                } else {
                    c.size = (rows.max(1), cols.max(1));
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
    }
    Ok(())
}

/// 在阻塞线程里执行文件系统操作，避免拖慢同一连接上的终端输出。
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await.map_err(|e| anyhow::anyhow!("task failed: {e}"))?
}

/// 项目 ID 加相对路径 -> 项目内的真实路径。
async fn project_path(roots: &Arc<Vec<PathBuf>>, project: &str, path: &str) -> Result<(PathBuf, PathBuf)> {
    let (roots, project, path) = (roots.clone(), project.to_string(), path.to_string());
    blocking(move || {
        let dir = projects::resolve(&roots, &project)?;
        let real = files::safe_join(&dir, &path)?;
        Ok((dir, real))
    })
    .await
}

async fn git_diff(roots: &Arc<Vec<PathBuf>>, project: &str, path: Option<&str>) -> Result<(String, bool)> {
    let dir = projects::resolve(roots, project)?;
    match path {
        None => git::diff(&dir, None).await,
        Some(p) => {
            // 先校验，再换成相对项目根的规范路径传给 git
            let (d, p) = (dir.clone(), p.to_string());
            let rel = blocking(move || {
                let real = files::safe_join(&d, &p)?;
                let root = d.canonicalize()?;
                Ok(real.strip_prefix(&root).map(|r| r.to_string_lossy().into_owned()).unwrap_or_default())
            })
            .await?;
            git::diff(&dir, Some(&rel)).await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn start_session(
    conn: &mut MsgConn,
    mgr: &Arc<SessionManager>,
    tools: &Arc<ToolRegistry>,
    cur: &mut Option<Current>,
    tool: &str,
    cwd: Option<PathBuf>,
    rows: u16,
    cols: u16,
) -> Result<()> {
    let Some(t) = tools.get(tool) else {
        return conn.send(&HostMsg::Error("unknown tool".into())).await;
    };
    if mgr.list().iter().filter(|i| i.running).count() >= MAX_RUNNING_SESSIONS {
        return conn.send(&HostMsg::Error("too many running sessions".into())).await;
    }
    let spec = SpawnSpec {
        program: t.program.clone(),
        args: t.args.clone(),
        cwd: cwd.or_else(|| std::env::var_os("HOME").map(PathBuf::from)),
        env: t.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        rows,
        cols,
    };
    match mgr.create(tool, spec) {
        Ok(s) => attach_to(conn, cur, s, rows, cols).await,
        Err(e) => conn.send(&HostMsg::Error(format!("{e:#}"))).await,
    }
}
