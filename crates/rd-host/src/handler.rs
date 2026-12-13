//! 一条已被放行（同一账号）的端到端连接上的终端协议处理。

use crate::{config::ToolRegistry, external::External, files, git, projects};
use crate::session::{Session, SessionEvent, SessionManager, SpawnSpec};
use anyhow::{bail, Result};
use rd_core::proto::{ClientMsg, HostMsg, MsgConn, SessionInfo, PROTO_VERSION};
use std::{path::PathBuf, sync::Arc};

/// 同时运行的会话数上限，避免被远端耗尽宿主机资源。
pub const MAX_RUNNING_SESSIONS: usize = 16;

pub(crate) struct Current {
    pub(crate) session: Arc<Session>,
    pub(crate) sub_id: u64,
    pub(crate) events: tokio::sync::mpsc::Receiver<SessionEvent>,
    pub(crate) size: (u16, u16),
}

pub(crate) async fn next_event(cur: &mut Option<Current>) -> Option<SessionEvent> {
    match cur {
        Some(c) => c.events.recv().await,
        None => std::future::pending().await,
    }
}

pub(crate) fn to_wire(i: crate::session::SessionInfo) -> SessionInfo {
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

pub async fn serve_terminal(
    mut conn: MsgConn,
    mgr: Arc<SessionManager>,
    tools: Arc<ToolRegistry>,
    roots: Arc<Vec<PathBuf>>,
    ext: Arc<External>,
) -> Result<()> {
    hello(&mut conn).await?;

    let mut cur: Option<Current> = None;
    let result = loop_messages(&mut conn, &mgr, &tools, &roots, &ext, &mut cur).await;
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
    ext: &Arc<External>,
    cur: &mut Option<Current>,
) -> Result<()> {
    loop {
        tokio::select! {
            msg = conn.recv::<ClientMsg>() => {
                handle(conn, mgr, tools, roots, ext, cur, msg?).await?;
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
    ext: &Arc<External>,
    cur: &mut Option<Current>,
    msg: ClientMsg,
) -> Result<()> {
    let err = |m: &str| HostMsg::Error(m.to_string());
    match msg {
        ClientMsg::Hello { .. } => conn.send(&err("duplicate Hello")).await?,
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
        ClientMsg::ListExternal => conn.send(&HostMsg::External(ext.list_excluding(tools, &mgr.ttys()).await)).await?,
        ClientMsg::Takeover { pid, started, force, rows, cols } => match ext.take_over(mgr, tools, pid, started, force, rows, cols).await {
            Ok(s) => attach_to(conn, cur, s, rows, cols).await?,
            Err(e) => conn.send(&HostMsg::Error(e)).await?,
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
    match create_session(mgr, tools, tool, cwd, rows, cols) {
        Ok(s) => attach_to(conn, cur, s, rows, cols).await,
        Err(e) => conn.send(&HostMsg::Error(e)).await,
    }
}

/// 创建会话前的检查：工具已登记，且运行中的会话没到上限。接管要在结束原进程之前先过这一关。
pub fn can_create(mgr: &SessionManager, tools: &ToolRegistry, tool: &str) -> std::result::Result<(), String> {
    if tools.get(tool).is_none() {
        return Err("unknown tool".into());
    }
    if mgr.list().iter().filter(|i| i.running).count() >= MAX_RUNNING_SESSIONS {
        return Err("too many running sessions".into());
    }
    Ok(())
}

/// 按工具注册表启动会话：只认登记过的工具，并限制同时运行的数量。
/// 远端通道与本机通道共用这一处，保证两边的白名单与上限一致。错误信息可直接回给客户端。
pub fn create_session(
    mgr: &SessionManager,
    tools: &ToolRegistry,
    tool: &str,
    cwd: Option<PathBuf>,
    rows: u16,
    cols: u16,
) -> std::result::Result<Arc<Session>, String> {
    create_session_with_args(mgr, tools, tool, &[], cwd, rows, cols)
}

/// 同 [`create_session`]，另在登记的参数之后追加 `extra_args`（接管时用来传 resume 参数）。
/// `extra_args` 只能由宿主机代码生成，不能来自客户端。
pub fn create_session_with_args(
    mgr: &SessionManager,
    tools: &ToolRegistry,
    tool: &str,
    extra_args: &[String],
    cwd: Option<PathBuf>,
    rows: u16,
    cols: u16,
) -> std::result::Result<Arc<Session>, String> {
    can_create(mgr, tools, tool)?;
    let t = tools.get(tool).ok_or_else(|| "unknown tool".to_string())?;
    let mut args = t.args.clone();
    args.extend_from_slice(extra_args);
    let spec = SpawnSpec {
        program: t.program.clone(),
        args,
        cwd: cwd.or_else(crate::home_dir),
        env: t.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        rows,
        cols,
    };
    mgr.create(tool, spec).map_err(|e| format!("{e:#}"))
}
