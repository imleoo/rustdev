//! 一条已被放行（同一账号）的端到端连接上的终端协议处理。

use crate::project_ops;
use crate::session::{Reservation, Session, SessionEvent, SessionManager, SpawnSpec};
use crate::{
    browse, config::ToolRegistry, external::External, files, notify, paste_image, projects,
};
use anyhow::{bail, Result};
use rd_core::proto::DirEntry;
use rd_core::proto::{
    ClientMsg, ClonedRepo, HostMsg, MsgConn, ProjectRequest, ProjectResult, ProtoVersion,
    SessionInfo, HISTORY_PAGE_MAX_BYTES, HISTORY_WINDOW_BYTES, PASTE_IMAGE_PREFIX,
};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc, task::Poll};

/// 同时运行的会话数上限，避免被远端耗尽宿主机资源。
pub const MAX_RUNNING_SESSIONS: usize = 16;
/// 结束请求发出后，等强杀最终结果的时间：要覆盖宽限期加强杀放弃时间（见 `session.rs`），到点没有结果就不报。
const KILL_REPORT_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

pub(crate) struct Current {
    pub(crate) session: Arc<Session>,
    pub(crate) sub_id: u64,
    pub(crate) events: tokio::sync::mpsc::Receiver<SessionEvent>,
    pub(crate) size: (u16, u16),
}

/// 一条连接上已挂接的会话（按会话号）。
pub(crate) type Attachments = BTreeMap<u64, Current>;

/// 任一已挂接会话的下一个事件；`turn` 轮换起点，话多的会话不会饿着别的。
pub(crate) async fn next_event(
    all: &mut Attachments,
    turn: &mut usize,
) -> (u64, Option<SessionEvent>) {
    std::future::poll_fn(|cx| {
        let n = all.len();
        *turn = turn.wrapping_add(1);
        for i in 0..n {
            let (id, c) = all
                .iter_mut()
                .nth((*turn + i) % n)
                .expect("index below len");
            if let Poll::Ready(ev) = c.events.poll_recv(cx) {
                return Poll::Ready((*id, ev));
            }
        }
        Poll::Pending
    })
    .await
}

pub(crate) fn detach(all: &mut Attachments, session: Option<u64>) {
    let gone: Vec<u64> = match session {
        Some(id) => vec![id],
        None => all.keys().copied().collect(),
    };
    for id in gone {
        if let Some(c) = all.remove(&id) {
            c.session.detach(c.sub_id);
        }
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
        cwd: i.cwd,
    }
}

/// 版本握手：客户端先发 Hello。大版本相同就按两端较低的小版本工作。
async fn hello(conn: &mut MsgConn) -> Result<()> {
    let got = match conn.recv::<ClientMsg>().await? {
        ClientMsg::Hello { version } => {
            let peer = ProtoVersion::from_wire(version);
            if let Some(v) = ProtoVersion::CURRENT.negotiate(peer) {
                conn.peer = v;
                return conn.send(&HostMsg::Hello { version: v.wire() }).await;
            }
            peer.to_string()
        }
        _ => "?".into(),
    };
    let _ = conn
        .send(&HostMsg::Error(format!(
            "协议版本不一致（宿主机 {}，客户端 {got}），请把两端升级到同一大版本",
            ProtoVersion::CURRENT
        )))
        .await;
    bail!("bad hello");
}

pub async fn serve_terminal(
    mut conn: MsgConn,
    mgr: Arc<SessionManager>,
    tools: Arc<ToolRegistry>,
    projects: Arc<projects::ProjectRegistry>,
    ext: Arc<External>,
) -> Result<()> {
    hello(&mut conn).await?;

    let mut attached = Attachments::new();
    let result = loop_messages(&mut conn, &mgr, &tools, &projects, &ext, &mut attached).await;
    detach(&mut attached, None); // 断开只摘除订阅，会话继续运行
    result
}

async fn loop_messages(
    conn: &mut MsgConn,
    mgr: &Arc<SessionManager>,
    tools: &Arc<ToolRegistry>,
    projects: &Arc<projects::ProjectRegistry>,
    ext: &Arc<External>,
    attached: &mut Attachments,
) -> Result<()> {
    // 慢请求交给后台工作者按顺序处理（写入保持先后），终端输入输出不被它们堵住
    let (slow_tx, mut slow_rx) = tokio::sync::mpsc::channel::<ClientMsg>(32);
    let (reply_tx, mut reply_rx) = tokio::sync::mpsc::channel::<Vec<HostMsg>>(32);
    // 结束请求的最终结果（后台才知道强杀失败）也从这里发回
    let notices = reply_tx.clone();
    // 项目列表的后台补全任务：每连接同时只保留一个，新请求取消旧任务，连接结束也取消
    let fill: FillHandle = Default::default();
    // “会话在等你”广播（推送第 0 步）：检测器检测到外部 claude busy→idle 时广播，
    // 这条连接收到就推 SessionWaiting 给 App。
    let mut notify_rx = notify::subscribe();
    // 宿主机自己的会话另按终端输出判断：pid 文件只有 claude 有状态
    let mut watch = notify::SessionWatch::default();
    let mut watch_tick = tokio::time::interval(std::time::Duration::from_secs(1));
    watch_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // 项目写操作单独排队：push 可能要几十秒，不能堵住读取；断线时也不中途掐掉正在执行的 git
    let (write_tx, mut write_rx) = tokio::sync::mpsc::channel::<(u64, ProjectRequest)>(16);
    tokio::spawn({
        let projects = projects.clone();
        let reply_tx = reply_tx.clone();
        async move {
            let mut plans = project_ops::Plans::default();
            while let Some((id, req)) = write_rx.recv().await {
                let result = project_ops::handle(&projects, &mut plans, req).await;
                // 连接已经断了：排在后面的写操作不再执行
                if reply_tx
                    .send(vec![HostMsg::ProjectReply { id, result }])
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
    });
    // 每条连接同时最多跑几个格式化器
    let formats = Arc::new(tokio::sync::Semaphore::new(2));
    let worker = tokio::spawn({
        let (mgr, tools, projects, ext) =
            (mgr.clone(), tools.clone(), projects.clone(), ext.clone());
        let fill = fill.clone();
        async move {
            while let Some(m) = slow_rx.recv().await {
                let replies = handle_slow(&mgr, &tools, &projects, &ext, &fill, m).await;
                if reply_tx.send(replies).await.is_err() {
                    break;
                }
            }
        }
    });
    let result = async {
        let mut turn = 0;
        loop {
            tokio::select! {
                msg = conn.recv::<ClientMsg>() => {
                    let msg = msg?;
                    // 项目列表：扫描、发骨架、补全 git 信息全放进后台 fill 任务，经 notices 按序发送。
                    // 扫描（最多 20000 个目录）与 210 个仓库的 `git status` 都可能慢，不能占住这条
                    // 连接的处理循环——否则扫描期间终端输出与其他请求都排队。每连接只保留一个
                    // fill 任务：新请求取消旧任务，连接结束也取消（见下方的 fill）。
                    if matches!(msg, ClientMsg::ListProjects) {
                        if let Some(old) = fill.lock().unwrap().take() {
                            old.abort();
                        }
                        let reg = projects.clone();
                        let notices = notices.clone();
                        let handle = tokio::spawn(async move {
                            // scan 是同步的目录遍历，放阻塞线程池，不占 async worker
                            let collected = projects::collect_blocking(reg).await;
                            if notices
                                .send(vec![HostMsg::Projects(
                                    projects::skeleton_of(&collected),
                                )])
                                .await
                                .is_err()
                            {
                                return;
                            }
                            let full = projects::list_full(collected).await;
                            let _ = notices.send(vec![HostMsg::Projects(full)]).await;
                        });
                        *fill.lock().unwrap() = Some(handle);
                        continue;
                    }
                    if let ClientMsg::ProjectReq { id, req } = &msg {
                        // 格式化最长要跑十几秒，单独跑：不堵读取，也不堵保存和推送
                        if matches!(req, ProjectRequest::Format { .. }) {
                            let Ok(permit) = formats.clone().try_acquire_owned() else {
                                conn.send(&project_refused(*id)).await?;
                                continue;
                            };
                            let (projects, notices) = (projects.clone(), notices.clone());
                            let (id, req) = (*id, req.clone());
                            tokio::spawn(async move {
                                let result =
                                    project_ops::handle(&projects, &mut Default::default(), req).await;
                                let _ = notices.send(vec![HostMsg::ProjectReply { id, result }]).await;
                                drop(permit);
                            });
                            continue;
                        }
                        if req.is_write() {
                            if write_tx.try_send((*id, req.clone())).is_err() {
                                conn.send(&project_refused(*id)).await?;
                            }
                            continue;
                        }
                    }
                    // 访问 GitHub 和克隆可能要几分钟，各自单独跑，不占慢请求的队列。
                    // 克隆不随连接结束而取消：手机切到后台会断线
                    if let ClientMsg::GithubRepos { id } = msg {
                        let notices = notices.clone();
                        tokio::spawn(async move {
                            let result = crate::clone::github_repos()
                                .await
                                .map_err(|e| format!("{e:#}"));
                            let _ = notices.send(vec![HostMsg::GithubRepos { id, result }]).await;
                        });
                        continue;
                    }
                    if let ClientMsg::CloneRepo { id, source, parent } = msg {
                        let (notices, projects) = (notices.clone(), projects.clone());
                        tokio::spawn(async move {
                            let result = clone_and_open(&projects, source, parent)
                                .await
                                .map_err(|e| format!("{e:#}"));
                            let _ = notices.send(vec![HostMsg::Cloned { id, result }]).await;
                        });
                        continue;
                    }
                    if is_slow(&msg) {
                        // 队列满：请求没有被接收。带编号的请求拒收时带回同一个编号
                        let refused = match &msg {
                            ClientMsg::ProjectReq { id, .. } => project_refused(*id),
                            ClientMsg::UploadImage { id, .. } => HostMsg::ImageUploaded {
                                id: *id,
                                result: Err("too many pending requests".into()),
                            },
                            _ => HostMsg::Error("too many pending requests".into()),
                        };
                        if slow_tx.try_send(msg).is_err() {
                            conn.send(&refused).await?;
                        }
                    } else {
                        handle(conn, mgr, tools, projects, ext, attached, &notices, &fill, msg).await?;
                    }
                }
                Some(replies) = reply_rx.recv() => {
                    for r in replies {
                        conn.send(&r).await?;
                    }
                }
                (session, ev) = next_event(attached, &mut turn) => {
                    match ev {
                        Some(SessionEvent::Output(data)) => {
                            conn.send(&HostMsg::Output { session, data }).await?
                        }
                        Some(SessionEvent::Exited(code)) => {
                            if let Some(c) = attached.remove(&session) {
                                conn.send(&HostMsg::Exited { session, code }).await?;
                                // 首进程是自然退出的：留在组里的后代由自动收尾去杀，它们杀不掉要很久之后才知道。
                                // 这条连接盯着的会话，到那时要主动告诉客户端（以前只有显式“结束”才登记，自然退出的路径没人报）
                                after_first_exit(c.session.clone(), mgr.clone(), notices.clone());
                            }
                        }
                        None => resync_or_finish(conn, attached, session, mgr, &notices).await?,
                    }
                }
                _ = watch_tick.tick() => {
                    for s in watch.poll(mgr) {
                        conn.send(&HostMsg::SessionWaiting {
                            session: Some(s.id),
                            tool: s.name,
                            cwd: s.cwd,
                        })
                        .await?;
                    }
                }
                res = notify_rx.recv() => {
                    // “会话在等你”：推给 App，它弹本地通知。
                    // 不在宿主机会话里的进程（外部终端里的）：session 为 None（还没被接管）。
                    // 通道关闭（检测器停了）或落后太多丢了事件：都不退出连接，继续服务其他消息。
                    // 通知丢一两个无所谓，检测器是常驻的，下一个事件还会来。
                    if let Ok(event) = res {
                        // 进程在宿主机自己的某个会话里就带上会话号，App 据此判断是不是正在看的那个
                        let session = mgr.session_of_pid(event.pid);
                        if let Some(id) = session {
                            watch.reported(id);
                        }
                        conn.send(&HostMsg::SessionWaiting {
                            session,
                            tool: event.tool,
                            cwd: event.cwd,
                        })
                        .await?;
                    }
                }
            }
        }
    }
    .await;
    worker.abort();
    // 连接结束：取消还在跑的项目列表补全，别让它白跑
    if let Some(h) = fill.lock().unwrap().take() {
        h.abort();
    }
    result
}

/// 结束请求发出去之后，信号是否真的奏效要等强杀的结果：同步返回的 `Ok` 只表示信号发出去了。
/// 后台等它收尾；最终失败（强杀后组里仍有成员）就向发起的客户端发一条错误，不能让它一直看着“已发送结束”。
/// 等的时间比内部的强杀放弃时间长，到点还没有结果就不报（会话列表里它仍显示为运行中，可以再次结束）。
/// 首进程退出的那一刻调用：登记“之后若自动收尾失败就通知这条连接”。和显式结束走同一个报告，只是登记点不同。
pub(crate) fn after_first_exit(
    s: Arc<Session>,
    mgr: Arc<SessionManager>,
    notices: tokio::sync::mpsc::Sender<Vec<HostMsg>>,
) {
    report_kill_outcome(s, mgr, notices, false);
}

fn report_kill_outcome(
    s: Arc<Session>,
    mgr: Arc<SessionManager>,
    notices: tokio::sync::mpsc::Sender<Vec<HostMsg>>,
    refresh_on_success: bool,
) {
    tokio::spawn(async move {
        let end = tokio::time::Instant::now() + KILL_REPORT_WAIT;
        let sessions =
            || HostMsg::Sessions(mgr.list_for_clients().into_iter().map(to_wire).collect());
        loop {
            if s.is_settled() {
                // 列表页结束的是未挂接的会话，这条连接收不到 Exited。
                if refresh_on_success {
                    let _ = notices.send(vec![sessions()]).await;
                }
                return;
            }
            if let Some(why) = s.termination_failure() {
                // 错误之后紧跟一份最新的会话列表：客户端可能已经在首进程退出时刷新过列表（那时还没有失败，显示“已结束”、
                // 没有结束按钮），不一起发的话，这个过期的状态会一直留到用户手动刷新
                let msg = HostMsg::Error(rd_core::msg!(
                    SessionKillFailedHint,
                    rd_core::proto::short_session_id(s.id),
                    why
                ));
                let _ = notices.send(vec![msg, sessions()]).await;
                return;
            }
            if tokio::time::Instant::now() >= end {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    });
}

/// 订阅通道被关闭：要么本连接太慢被丢弃（重新挂接，下发新快照），要么会话已结束。
async fn resync_or_finish(
    conn: &mut MsgConn,
    attached: &mut Attachments,
    session: u64,
    mgr: &Arc<SessionManager>,
    notices: &tokio::sync::mpsc::Sender<Vec<HostMsg>>,
) -> Result<()> {
    let Some(c) = attached.remove(&session) else {
        return Ok(());
    };
    let info = c.session.info();
    if !info.running {
        conn.send(&HostMsg::Exited {
            session,
            code: info.exit_code,
        })
        .await?;
        // 订阅队列满被移除的慢客户端、以及重新同步时发现首进程已经退出：也要登记之后的收尾失败通知
        after_first_exit(c.session.clone(), mgr.clone(), notices.clone());
        return Ok(());
    }
    // 重同步只需要快照，不补发历史
    let att = c.session.attach_with_history(c.size.0, c.size.1, Some(0))?;
    conn.send(&HostMsg::Snapshot {
        session,
        data: att.snapshot,
    })
    .await?;
    attached.insert(
        session,
        Current {
            session: c.session,
            sub_id: att.sub_id,
            events: att.events,
            size: att.size,
        },
    );
    Ok(())
}

async fn attach_to(
    conn: &mut MsgConn,
    attached: &mut Attachments,
    session: Arc<Session>,
    rows: u16,
    cols: u16,
) -> Result<()> {
    let id = session.id;
    detach(attached, Some(id)); // 重复挂接：换一份新订阅

    // 协议 10.3 起只补发最近的滚动历史窗口，更早的历史由客户端翻页拉取；
    // 旧客户端仍按原样整段补发（Output 在 Snapshot 之前，客户端先渲染历史再被快照重置成当前屏）。
    let paging = conn.peer.minor >= ProtoVersion::MINOR_HISTORY_PAGING;
    let att = if paging {
        session.attach_with_history(rows, cols, Some(HISTORY_WINDOW_BYTES))?
    } else {
        session.attach(rows, cols)?
    };
    conn.send(&HostMsg::Attached {
        session: id,
        rows: att.size.0,
        cols: att.size.1,
    })
    .await?;
    if paging {
        conn.send(&HostMsg::HistoryPage {
            session: id,
            start: att.history.start,
            data: att.history.data,
            has_more: att.history.has_more,
            snapshot: None,
        })
        .await?;
    } else if !att.history.data.is_empty() {
        conn.send(&HostMsg::Output {
            session: id,
            data: att.history.data,
        })
        .await?;
    }
    conn.send(&HostMsg::Snapshot {
        session: id,
        data: att.snapshot,
    })
    .await?;
    match att.exited {
        Some(code) => conn.send(&HostMsg::Exited { session: id, code }).await?,
        None => {
            attached.insert(
                id,
                Current {
                    session,
                    sub_id: att.sub_id,
                    events: att.events,
                    size: att.size,
                },
            );
        }
    }
    Ok(())
}

/// 换会话（挂接、新建、接管）失败。
async fn switch_failed(conn: &mut MsgConn, msg: String) -> Result<()> {
    conn.send(&HostMsg::SwitchFailed(msg)).await
}

#[allow(clippy::too_many_arguments)]
async fn handle(
    conn: &mut MsgConn,
    mgr: &Arc<SessionManager>,
    tools: &Arc<ToolRegistry>,
    projects: &Arc<projects::ProjectRegistry>,
    ext: &Arc<External>,
    attached: &mut Attachments,
    notices: &tokio::sync::mpsc::Sender<Vec<HostMsg>>,
    fill: &FillHandle,
    msg: ClientMsg,
) -> Result<()> {
    let err = |m: &str| HostMsg::Error(m.to_string());
    match msg {
        ClientMsg::Hello { .. } => conn.send(&err("duplicate Hello")).await?,
        // 读用量要联网，可能要十几秒：单独开任务，不占慢请求队列
        ClientMsg::Usage => {
            let notices = notices.clone();
            tokio::spawn(async move {
                let usage = blocking(|| {
                    crate::quota::refresh_due(&crate::ipc::default_host_dir());
                    Ok(crate::quota::to_wire(&crate::quota::snapshot()))
                })
                .await;
                if let Ok(usage) = usage {
                    let _ = notices.send(vec![HostMsg::Usage(usage)]).await;
                }
            });
        }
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
        } => match validate_cwd(cwd.as_deref()) {
            Ok(cwd) => start_session(conn, mgr, tools, attached, &tool, cwd, rows, cols).await?,
            Err(e) => return switch_failed(conn, format!("{e:#}")).await,
        },
        ClientMsg::NewSessionInProject {
            tool,
            project,
            rows,
            cols,
        } => match projects.resolve(&project) {
            Ok(dir) => {
                start_session(conn, mgr, tools, attached, &tool, Some(dir), rows, cols).await?
            }
            Err(e) => switch_failed(conn, format!("{e:#}")).await?,
        },
        m @ (ClientMsg::ListDir { .. }
        | ClientMsg::ReadFile { .. }
        | ClientMsg::BrowseDir { .. }
        | ClientMsg::CreateDir { .. }
        | ClientMsg::OpenProject { .. }
        | ClientMsg::CloseProject { .. }
        | ClientMsg::ListExternal
        | ClientMsg::ProjectReq { .. }
        | ClientMsg::UploadImage { .. }) => {
            for r in handle_slow(mgr, tools, projects, ext, fill, m).await {
                conn.send(&r).await?;
            }
        }
        ClientMsg::Attach {
            session,
            rows,
            cols,
        } => match mgr.get(session) {
            Some(s) => {
                let gone = !s.is_running();
                attach_to(conn, attached, s.clone(), rows, cols).await?;
                if gone {
                    // 挂接的会话首进程早已退出（直接拿到退出消息）：收尾若随后失败，也要告诉这条连接
                    after_first_exit(s, mgr.clone(), notices.clone());
                }
            }
            None => switch_failed(conn, "no such session".into()).await?,
        },
        ClientMsg::Detach { session } => {
            detach(attached, session);
            conn.send(&HostMsg::Detached).await?;
        }
        ClientMsg::Input { session, data } => match attached.get(&session) {
            Some(c) => {
                if let Some(image) = data.strip_prefix(PASTE_IMAGE_PREFIX) {
                    // 手机贴图：宿主机放进剪贴板并按 Ctrl+V，由控制台自己的粘贴图片功能接收
                    if let Err(e) = paste_image::paste_image(c.session.clone(), image).await {
                        conn.send(&HostMsg::Error(format!("{e:#}"))).await?;
                    }
                } else if let Err(e) = c.session.write_input(&data) {
                    conn.send(&HostMsg::Error(format!("{e:#}"))).await?;
                }
            }
            // 已经摘除：这是切换前发出的输入，不能落到别的会话里
            None => tracing::debug!("dropped input for session {session}: not attached"),
        },
        ClientMsg::LoadHistory {
            session,
            before,
            max_bytes,
        } => {
            if conn.peer.minor >= ProtoVersion::MINOR_HISTORY_PAGING {
                match attached.remove(&session) {
                    Some(c) => {
                        // 像重新挂接一样在同一把锁内取新快照、历史页和新订阅：
                        // 旧订阅里排队的输出直接丢弃，之后的实时输出走新订阅，
                        // 客户端用历史页 + 新快照重建终端后既不会缺也不会重复。
                        c.session.detach(c.sub_id);
                        let max_bytes = (max_bytes as usize).min(HISTORY_PAGE_MAX_BYTES);
                        match c
                            .session
                            .attach_history(c.size.0, c.size.1, before, max_bytes)
                        {
                            Ok(att) => {
                                conn.send(&HostMsg::HistoryPage {
                                    session,
                                    start: att.history.start,
                                    data: att.history.data,
                                    has_more: att.history.has_more,
                                    snapshot: Some(att.snapshot),
                                })
                                .await?;
                                match att.exited {
                                    Some(code) => {
                                        conn.send(&HostMsg::Exited { session, code }).await?
                                    }
                                    None => {
                                        attached.insert(
                                            session,
                                            Current {
                                                session: c.session,
                                                sub_id: att.sub_id,
                                                events: att.events,
                                                size: att.size,
                                            },
                                        );
                                    }
                                }
                            }
                            Err(e) => {
                                conn.send(&HostMsg::Error(format!("{e:#}"))).await?;
                            }
                        }
                    }
                    // 没挂接这个会话（已切走或已结束）：回一个空页让客户端停止等待
                    None => {
                        conn.send(&HostMsg::HistoryPage {
                            session,
                            start: before,
                            data: Vec::new(),
                            has_more: false,
                            snapshot: None,
                        })
                        .await?;
                    }
                }
            }
        }
        ClientMsg::Resize {
            session,
            rows,
            cols,
        } => {
            if let Some(c) = attached.get_mut(&session) {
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
                } else {
                    report_kill_outcome(s, mgr.clone(), notices.clone(), true);
                }
            }
            None => conn.send(&err("no such session")).await?,
        },
        ClientMsg::Takeover {
            pid,
            started,
            force,
            rows,
            cols,
            tool,
            cwd,
            session_id,
        } => {
            let expect = crate::external::Expected {
                tool,
                cwd,
                session_id,
            };
            match ext
                .take_over_checked(mgr, tools, pid, started, Some(&expect), force, rows, cols)
                .await
            {
                Ok(s) => attach_to(conn, attached, s, rows, cols).await?,
                Err(e) => switch_failed(conn, e).await?,
            }
        }
        // ListProjects 在 loop_messages 里单独处理（骨架先返回、补全可取消），不会到这里
        ClientMsg::ListProjects => {}
        // 已在消息循环里单独处理
        ClientMsg::GithubRepos { .. } | ClientMsg::CloneRepo { .. } => {}
    }
    Ok(())
}

/// 克隆仓库并把它作为项目打开。
async fn clone_and_open(
    registry: &Arc<projects::ProjectRegistry>,
    source: String,
    parent: String,
) -> Result<ClonedRepo> {
    let dir = crate::clone::clone(&source, &parent).await?;
    let path = dir.to_string_lossy().into_owned();
    tracing::info!("repository cloned remotely: {path}");
    let (registry, opened) = (registry.clone(), path.clone());
    let project = blocking(move || browse::open_project(&registry, &opened, false)).await?;
    Ok(ClonedRepo {
        project: project.id,
        path,
    })
}

/// 会慢的请求（扫描项目、读写文件、跑 git、列外部进程…）：交给连接上的后台工作者按顺序处理，
/// 处理期间同一条连接上的终端输入、输出和改尺寸照常运转。
fn is_slow(m: &ClientMsg) -> bool {
    matches!(
        m,
        ClientMsg::ListDir { .. }
            | ClientMsg::ReadFile { .. }
            | ClientMsg::BrowseDir { .. }
            | ClientMsg::CreateDir { .. }
            | ClientMsg::OpenProject { .. }
            | ClientMsg::CloseProject { .. }
            | ClientMsg::ListExternal
            | ClientMsg::ProjectReq { .. }
            | ClientMsg::UploadImage { .. }
    )
}

fn failure(e: impl std::fmt::Display) -> HostMsg {
    HostMsg::Error(format!("{e:#}"))
}

fn project_refused(id: u64) -> HostMsg {
    HostMsg::ProjectReply {
        id,
        result: ProjectResult::Failed("too many pending requests".into()),
    }
}

type FillHandle = std::sync::Arc<std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>;

/// 处理 [`is_slow`] 的请求，返回要依次发回的应答。
async fn handle_slow(
    mgr: &Arc<SessionManager>,
    tools: &Arc<ToolRegistry>,
    projects: &Arc<projects::ProjectRegistry>,
    ext: &Arc<External>,
    fill: &FillHandle,
    msg: ClientMsg,
) -> Vec<HostMsg> {
    match msg {
        // 只读的项目请求（写操作走单独的队列）
        ClientMsg::ProjectReq { id, req } => {
            let result = project_ops::handle(projects, &mut Default::default(), req).await;
            vec![HostMsg::ProjectReply { id, result }]
        }
        ClientMsg::UploadImage { id, data } => {
            let result = blocking(move || crate::upload::save_image(&data))
                .await
                .map_err(|e| format!("{e:#}"));
            vec![HostMsg::ImageUploaded { id, result }]
        }
        ClientMsg::ListDir { project, path } => {
            vec![match list_project_dir(projects, &project, &path).await {
                Ok(entries) => HostMsg::Dir {
                    project,
                    path,
                    entries,
                },
                Err(e) => failure(e),
            }]
        }
        ClientMsg::ReadFile { project, path } => {
            vec![match project_path(projects, &project, &path).await {
                Ok((_, real)) => {
                    match blocking(move || files::read_file(&real, files::MAX_READ)).await {
                        Ok(f) => HostMsg::File {
                            project,
                            path,
                            size: f.size,
                            truncated: f.truncated,
                            binary: f.binary,
                            data: f.data,
                            rev: f.rev,
                        },
                        Err(e) => failure(e),
                    }
                }
                Err(e) => failure(e),
            }]
        }
        ClientMsg::BrowseDir { path, show_hidden } => {
            vec![
                match blocking(move || browse::browse(&path, show_hidden)).await {
                    Ok(l) => HostMsg::Browse(l),
                    Err(e) => failure(e),
                },
            ]
        }
        ClientMsg::CreateDir { parent, name } => {
            vec![
                match blocking(move || browse::create_dir(&parent, &name)).await {
                    Ok(l) => HostMsg::Browse(l),
                    Err(e) => failure(e),
                },
            ]
        }
        ClientMsg::OpenProject { path, init_git } => {
            // 项目列表变了：先取消还在跑的补全，免得它把旧列表（不含新项目）推回手机
            if let Some(old) = fill.lock().unwrap().take() {
                old.abort();
            }
            let reg = projects.clone();
            match blocking(move || browse::open_project(&reg, &path, init_git)).await {
                Ok(p) => {
                    tracing::info!("project opened remotely: {}", p.name);
                    let collected = projects::collect_blocking(projects.clone()).await;
                    vec![
                        HostMsg::Opened { project: p.id },
                        HostMsg::Projects(projects::list_full(collected).await),
                    ]
                }
                Err(e) => vec![failure(e)],
            }
        }
        ClientMsg::CloseProject { project } => {
            // 同上：关闭项目后旧补全若还在跑，会把已关闭的项目又推回手机
            if let Some(old) = fill.lock().unwrap().take() {
                old.abort();
            }
            vec![match projects.try_remove(&project) {
                Err(e) => failure(e),
                Ok(_) => {
                    let collected = projects::collect_blocking(projects.clone()).await;
                    HostMsg::Projects(projects::list_full(collected).await)
                }
            }]
        }
        ClientMsg::ListExternal => vec![HostMsg::External(
            ext.list_excluding_all(tools, &mgr.ttys(), &mgr.own_pids())
                .await,
        )],
        _ => vec![HostMsg::Error("internal: not a slow request".into())],
    }
}

/// 在阻塞线程里执行文件系统操作，避免拖慢同一连接上的终端输出。
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| anyhow::anyhow!("task failed: {e}"))?
}

/// 列项目内的一层目录。工作区的顶层是它的各个文件夹。
async fn list_project_dir(
    registry: &Arc<projects::ProjectRegistry>,
    project: &str,
    path: &str,
) -> Result<Vec<DirEntry>> {
    let (registry, project, path) = (registry.clone(), project.to_string(), path.to_string());
    blocking(move || registry.resolve_roots(&project)?.list_dir(&path)).await
}

/// 项目 ID 加相对路径 -> 项目内的真实路径。
async fn project_path(
    registry: &Arc<projects::ProjectRegistry>,
    project: &str,
    path: &str,
) -> Result<(PathBuf, PathBuf)> {
    let (registry, project, path) = (registry.clone(), project.to_string(), path.to_string());
    blocking(move || {
        let roots = registry.resolve_roots(&project)?;
        let (dir, inner) = roots.locate(&path)?;
        let real = files::safe_join(dir, &inner)?;
        Ok((dir.to_path_buf(), real))
    })
    .await
}

/// cwd 校验：规范化并确认是目录；`None` 原样通过。
pub fn validate_cwd(cwd: Option<&str>) -> Result<Option<PathBuf>> {
    match cwd {
        None => Ok(None),
        Some(p) => match std::fs::canonicalize(p) {
            // Windows 的 canonicalize 带 \\?\ 前缀，cmd.exe / ConPTY 不认，先还原成普通路径
            Ok(path) if path.is_dir() => Ok(Some(crate::simplified_path(path))),
            _ => bail!("cwd is not an existing directory"),
        },
    }
}

#[allow(clippy::too_many_arguments)]
async fn start_session(
    conn: &mut MsgConn,
    mgr: &Arc<SessionManager>,
    tools: &Arc<ToolRegistry>,
    attached: &mut Attachments,
    tool: &str,
    cwd: Option<PathBuf>,
    rows: u16,
    cols: u16,
) -> Result<()> {
    match create_session(mgr, tools, tool, cwd, rows, cols) {
        Ok(s) => attach_to(conn, attached, s, rows, cols).await,
        Err(e) => switch_failed(conn, e).await,
    }
}

/// 创建会话前取得许可：工具已登记，宿主机没有在关闭，运行中加在途的会话没到上限。
/// 接管要在结束原进程**之前**先拿到它，拿到的许可再交给 [`create_session_reserved`] 用掉（见 [`crate::session::Reservation`]）。
pub fn reserve_session<'a>(
    mgr: &'a SessionManager,
    tools: &ToolRegistry,
    tool: &str,
) -> std::result::Result<Reservation<'a>, String> {
    reserve_capped(mgr, tools, tool, MAX_RUNNING_SESSIONS)
}

/// 同 [`reserve_session`]，上限作为参数（测试里用小上限，不必真的开十几个会话）。
fn reserve_capped<'a>(
    mgr: &'a SessionManager,
    tools: &ToolRegistry,
    tool: &str,
    max_running: usize,
) -> std::result::Result<Reservation<'a>, String> {
    if tools.get(tool).is_none() {
        return Err("unknown tool".into());
    }
    mgr.reserve(max_running)
}

/// 按工具注册表启动会话：只认登记过的工具，并限制同时运行的数量。
/// 手机协议 handler、本机通道、桌面与控制台界面、Windows 的 rd-spawn 管道都走这一处，
/// 保证各通道的白名单与上限一致。只负责校验与创建，attach / 回包由调用方自理；会话名 = 工具名。
/// 错误信息可直接回给客户端。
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
    spawn_session(
        mgr,
        tools,
        tool,
        extra_args,
        cwd,
        rows,
        cols,
        MAX_RUNNING_SESSIONS,
    )
}

/// 用已经取得的许可创建会话（接管：许可在结束原进程之前就拿到了）。
#[allow(clippy::too_many_arguments)]
pub fn create_session_reserved(
    mgr: &SessionManager,
    reservation: Reservation<'_>,
    tools: &ToolRegistry,
    tool: &str,
    extra_args: &[String],
    cwd: Option<PathBuf>,
    rows: u16,
    cols: u16,
) -> std::result::Result<Arc<Session>, String> {
    build_session(mgr, reservation, tools, tool, extra_args, cwd, rows, cols)
}

/// 同 [`create_session`]，上限作为参数，给 Windows 的上限测试用。
#[cfg(all(windows, test))]
fn create_session_capped(
    mgr: &SessionManager,
    tools: &ToolRegistry,
    tool: &str,
    cwd: Option<PathBuf>,
    rows: u16,
    cols: u16,
    max_running: usize,
) -> std::result::Result<Arc<Session>, String> {
    spawn_session(mgr, tools, tool, &[], cwd, rows, cols, max_running)
}

#[allow(clippy::too_many_arguments)]
fn spawn_session(
    mgr: &SessionManager,
    tools: &ToolRegistry,
    tool: &str,
    extra_args: &[String],
    cwd: Option<PathBuf>,
    rows: u16,
    cols: u16,
    max_running: usize,
) -> std::result::Result<Arc<Session>, String> {
    let reservation = reserve_capped(mgr, tools, tool, max_running)?;
    build_session(mgr, reservation, tools, tool, extra_args, cwd, rows, cols)
}

#[allow(clippy::too_many_arguments)]
fn build_session(
    mgr: &SessionManager,
    reservation: Reservation<'_>,
    tools: &ToolRegistry,
    tool: &str,
    extra_args: &[String],
    cwd: Option<PathBuf>,
    rows: u16,
    cols: u16,
) -> std::result::Result<Arc<Session>, String> {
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
    mgr.create_reserved(reservation, tool, spec)
        .map_err(|e| format!("{e:#}"))
}

#[cfg(all(windows, test))]
mod tests {
    use super::*;
    use crate::config::Tool;
    use std::collections::HashMap;

    fn reg(program: &str) -> Arc<ToolRegistry> {
        Arc::new(ToolRegistry::from_tools([(
            "t".into(),
            Tool {
                program: program.into(),
                args: vec![],
                env: HashMap::new(),
            },
        )]))
    }

    #[test]
    fn unknown_tool_is_rejected_without_spawning() {
        let mgr = Arc::new(SessionManager::new());
        let err = match create_session(&mgr, &reg("cmd.exe"), "nope", None, 24, 80) {
            Err(e) => e,
            Ok(_) => panic!("expected unknown-tool error"),
        };
        assert_eq!(format!("{err:#}"), "unknown tool");
        assert!(mgr.list().is_empty());
    }

    #[test]
    fn running_session_limit_is_enforced() {
        let mgr = Arc::new(SessionManager::new());
        let tools = reg("cmd.exe");
        let first = create_session_capped(&mgr, &tools, "t", None, 24, 80, 1).unwrap();
        let err = match create_session_capped(&mgr, &tools, "t", None, 24, 80, 1) {
            Err(e) => e,
            Ok(_) => panic!("expected too-many-sessions error"),
        };
        assert_eq!(format!("{err:#}"), "too many running sessions");
        first.kill().unwrap();
        mgr.remove(first.id);
    }

    #[test]
    fn validate_cwd_rejects_missing_paths_and_accepts_dirs() {
        assert_eq!(validate_cwd(None).unwrap(), None);
        let dir = std::env::temp_dir();
        assert_eq!(
            validate_cwd(Some(dir.to_string_lossy().as_ref())).unwrap(),
            Some(crate::simplified_path(dir.canonicalize().unwrap()))
        );
        assert!(validate_cwd(Some("Z:\\definitely-missing-dir-xyz")).is_err());
        assert!(validate_cwd(Some("not-a-path-镁")).is_err());
    }
}

#[cfg(test)]
mod fill_tests {
    use super::*;

    /// 项目列表变了（打开、关闭项目）必须先取消还在跑的补全任务，免得旧结果晚到，
    /// 把已关闭的项目又推回手机。e2e 里补全与关闭谁先结束不确定，抓不住这个回归，所以直接测 `handle_slow`。
    #[tokio::test]
    async fn opening_or_closing_a_project_cancels_the_running_fill() {
        let dir = std::env::temp_dir().join(format!("rd-handler-fill-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let a = dir.join("a");
        let b = dir.join("b");
        for d in [&a, &b] {
            std::fs::create_dir_all(d).unwrap();
            let ok = std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(d)
                .status()
                .unwrap()
                .success();
            assert!(ok);
        }
        let mgr = Arc::new(SessionManager::new());
        let tools = Arc::new(ToolRegistry::builtin());
        let ext = Arc::new(External::real());
        let projects = projects::ProjectRegistry::new();
        let id_a = projects.open(&a).unwrap().id;
        let fill: FillHandle = Default::default();

        // 一个永远不会自己结束的“补全任务”：被取消时它持有的发送端被丢弃，接收端立刻收到 Err
        let pending_fill = |fill: &FillHandle| {
            let (tx, rx) = tokio::sync::oneshot::channel::<()>();
            let h = tokio::spawn(async move {
                let _keep = tx;
                std::future::pending::<()>().await;
            });
            *fill.lock().unwrap() = Some(h);
            rx
        };
        let cancelled = |rx: tokio::sync::oneshot::Receiver<()>| async move {
            matches!(
                tokio::time::timeout(std::time::Duration::from_secs(2), rx).await,
                Ok(Err(_))
            )
        };

        let rx = pending_fill(&fill);
        let _ = handle_slow(
            &mgr,
            &tools,
            &projects,
            &ext,
            &fill,
            ClientMsg::OpenProject {
                path: b.display().to_string(),
                init_git: false,
            },
        )
        .await;
        assert!(cancelled(rx).await, "OpenProject 必须取消还在跑的补全");
        assert!(fill.lock().unwrap().is_none());

        let rx = pending_fill(&fill);
        let _ = handle_slow(
            &mgr,
            &tools,
            &projects,
            &ext,
            &fill,
            ClientMsg::CloseProject { project: id_a },
        )
        .await;
        assert!(cancelled(rx).await, "CloseProject 必须取消还在跑的补全");
        assert!(fill.lock().unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod workspace_listing_tests {
    use super::*;

    #[tokio::test]
    async fn the_top_level_lists_folders_and_below_it_their_files() {
        let d = std::env::temp_dir().join(format!("rd-list-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for p in ["api", "web"] {
            std::fs::create_dir_all(d.join(p)).unwrap();
        }
        std::fs::write(d.join("web/b.ts"), "x").unwrap();
        let file = d.join("a.code-workspace");
        std::fs::write(&file, r#"{"folders":[{"path":"web"},{"path":"api"}]}"#).unwrap();
        let reg = projects::ProjectRegistry::new();
        let id = reg.open_workspace(&file).unwrap().id;
        let names = |v: Vec<DirEntry>| v.into_iter().map(|e| e.name).collect::<Vec<_>>();
        let top = list_project_dir(&reg, &id, "").await.unwrap();
        assert_eq!(names(top), ["web", "api"], "按工作区文件里的顺序");
        let web = list_project_dir(&reg, &id, "web").await.unwrap();
        assert_eq!(names(web), ["b.ts"]);
        assert!(list_project_dir(&reg, &id, "web/..").await.is_err());
        let (_, real) = project_path(&reg, &id, "web/b.ts").await.unwrap();
        assert!(real.ends_with("web/b.ts"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
