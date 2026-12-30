//! 手机 App 与宿主机之间的桥接 API。Dart 持有 [`RdClient`]，收到的宿主机消息以 `Stream<HostEvent>` 形式流出。

use crate::frb_generated::StreamSink;
use anyhow::{anyhow, Context, Result};
use flutter_rust_bridge::frb;
use rd_core::{
    client::connect_host,
    noise::Identity,
    proto::ProtoVersion,
    proto::{
        ClientMsg, HostMsg, MsgConn, ProjectRequest, ProjectResult, SessionInfo as WireSessionInfo,
        ToolUsage as WireToolUsage,
    },
};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Mutex, OnceLock},
};
use tokio::{
    runtime::Runtime,
    sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender},
};

/// 桥接层自己的 tokio 运行时：不依赖 frb 的异步执行器是否带 reactor。
pub(crate) fn rt() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build tokio runtime")
    })
}

/// 从 Dart 侧传入的安全存储内容加载身份；为空则降级到文件，文件也没有就生成并**写入文件**。
/// 返回 `(identity, should_persist_to_secure_storage)`：
/// `true` 表示当前身份来自明文文件，调用方应把它写入安全存储。
///
/// 任何情况下同一个 `key_path` 都得到同一个身份：没落盘的随机身份会让每次连接都换一个设备，
/// 账号登录态和宿主机上的“已确认设备”都对不上。
pub(crate) fn load_identity_from_params(
    key_path: &str,
    device_key_hex: Option<&String>,
) -> Result<(Identity, bool)> {
    if let Some(text) = device_key_hex.filter(|s| !s.trim().is_empty()) {
        let id = Identity::from_hex(text)?;
        return Ok((id, false));
    }
    let path = Path::new(key_path);
    if path.exists() {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        let id = Identity::from_hex(&text).context("device key file is invalid")?;
        return Ok((id, true));
    }
    Ok((Identity::load_or_create(path)?, true))
}

/// 生成一把新的设备密钥，返回两行 hex（私钥、公钥）。不落盘：由 Dart 侧写进 Android Keystore 保护的安全存储。
#[frb(sync)]
pub fn generate_device_key() -> Result<String> {
    Ok(Identity::generate()?.to_text())
}

/// 读取本机身份，不存在则生成并保存；返回公钥（hex）。
#[frb(sync)]
pub fn load_or_create_identity(key_path: String) -> Result<String> {
    Ok(Identity::load_or_create(Path::new(&key_path))?.public_hex())
}

/// 供 Dart 侧调用：加载或创建身份，返回 `(public_hex, should_persist_to_secure_storage)`。
#[frb(sync)]
pub fn load_identity_from_key(
    key_path: String,
    device_key_hex: Option<String>,
) -> Result<(String, bool)> {
    let (id, persist) = load_identity_from_params(&key_path, device_key_hex.as_ref())?;
    Ok((id.public_hex(), persist))
}

pub struct ConnectParams {
    /// `ws://` 或 `wss://`
    pub server_url: String,
    /// 宿主机公钥（64 位 hex）
    pub host_public_hex: String,
    /// 钉扎 server 公钥（64 位 hex），为空则不钉扎
    pub server_pin_hex: Option<String>,
    /// 本机密钥文件路径（迁移来源 / 降级存储）
    pub key_path: String,
    /// 安全存储里的设备密钥内容；由 Dart 侧从 Android Keystore 取出后传入。
    /// 为空则从 [key_path] 明文文件读取并生成。
    pub device_key_hex: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub id: i64,
    pub name: String,
    pub rows: u16,
    pub cols: u16,
    pub running: bool,
    pub exit_code: Option<i32>,
    pub attached: u32,
    /// 启动目录在宿主机上的绝对路径，列表据此显示会话所属项目；不知道时为空串。
    pub cwd: String,
}

impl From<WireSessionInfo> for SessionInfo {
    fn from(i: WireSessionInfo) -> Self {
        Self {
            id: i.id as i64,
            name: i.name,
            rows: i.rows,
            cols: i.cols,
            running: i.running,
            exit_code: i.exit_code,
            attached: i.attached,
            cwd: i.cwd,
        }
    }
}

#[derive(Debug, Clone)]
pub struct UsageWindow {
    pub label: String,
    pub used_pct: u8,
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct UsageAmount {
    pub label: String,
    pub credits: f64,
}

#[derive(Debug, Clone)]
pub struct ToolUsage {
    pub tool: String,
    pub plan: Option<String>,
    pub windows: Vec<UsageWindow>,
    pub consumed: Vec<UsageAmount>,
    pub as_of: i64,
    pub error: Option<String>,
}

impl From<WireToolUsage> for ToolUsage {
    fn from(u: WireToolUsage) -> Self {
        Self {
            tool: u.tool,
            plan: u.plan,
            windows: u
                .windows
                .into_iter()
                .map(|w| UsageWindow {
                    label: w.label,
                    used_pct: w.used_pct,
                    resets_at: w.resets_at,
                })
                .collect(),
            consumed: u
                .consumed_tenths
                .into_iter()
                .map(|(label, v)| UsageAmount {
                    label,
                    credits: v as f64 / 10.0,
                })
                .collect(),
            as_of: u.as_of,
            error: u.error,
        }
    }
}

/// 本机进程里工具自己报告的状态。只有明确报告 `Idle` 才算空闲，其余一律按「可能正在工作」处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalStatus {
    Idle,
    Busy,
    Unknown,
}

/// 一个可以接管的本机进程（别的终端里正在跑的 claude / codex / codebuddy / agy）。
#[derive(Debug, Clone)]
pub struct ExternalInfo {
    pub pid: u32,
    /// 进程启动时间（Unix 秒）。与 `pid` 一起标识进程，防止 pid 被复用后误操作别的进程。
    pub started: i64,
    /// 工具注册表里的名字，如 `claude`。
    pub tool: String,
    /// 进程的工作目录；接管后在同一目录里恢复。
    pub cwd: String,
    /// 工具里的会话 ID；拿不到时为 `None`，此时不能接管。
    pub session_id: Option<String>,
    /// 会话 ID 是否由工具自己明确给出。`false` 表示是推测的，接管前应让用户确认。
    pub confirmed: bool,
    pub status: ExternalStatus,
    /// 进程所在的终端，如 `ttys002`。
    pub tty: String,
}

impl From<rd_core::proto::ExternalStatus> for ExternalStatus {
    fn from(s: rd_core::proto::ExternalStatus) -> Self {
        match s {
            rd_core::proto::ExternalStatus::Idle => ExternalStatus::Idle,
            rd_core::proto::ExternalStatus::Busy => ExternalStatus::Busy,
            rd_core::proto::ExternalStatus::Unknown => ExternalStatus::Unknown,
        }
    }
}

impl From<rd_core::proto::ExternalInfo> for ExternalInfo {
    fn from(i: rd_core::proto::ExternalInfo) -> Self {
        Self {
            pid: i.pid,
            started: i.started,
            tool: i.tool,
            cwd: i.cwd,
            session_id: i.session_id,
            confirmed: i.confirmed,
            status: i.status.into(),
            tty: i.tty,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProjectInfo {
    /// 不透明 ID，原样回传给宿主机
    pub id: String,
    pub name: String,
    pub rel_path: String,
    pub branch: Option<String>,
    pub dirty: bool,
    pub last_commit: Option<String>,
    /// Unix 秒
    pub last_commit_time: Option<i64>,
}

impl From<rd_core::proto::ProjectInfo> for ProjectInfo {
    fn from(p: rd_core::proto::ProjectInfo) -> Self {
        Self {
            id: p.id,
            name: p.name,
            rel_path: p.rel_path,
            branch: p.branch,
            dirty: p.dirty,
            last_commit: p.last_commit,
            last_commit_time: p.last_commit_time,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GithubRepo {
    /// `owner/name`
    pub full_name: String,
    pub description: String,
    pub private: bool,
}

#[derive(Debug, Clone)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<i64>,
}

#[derive(Debug, Clone)]
pub enum HostEvent {
    Sessions {
        list: Vec<SessionInfo>,
    },
    /// 本机其他终端里正在运行的 AI CLI（可接管）。
    Externals {
        list: Vec<ExternalInfo>,
    },
    Tools {
        names: Vec<String>,
    },
    /// 各 AI 工具的订阅用量（协议 10.5）。
    Usage {
        list: Vec<ToolUsage>,
    },
    Attached {
        session: i64,
        rows: u16,
        cols: u16,
    },
    /// 整屏还原序列，直接写入终端（会重置屏幕状态）
    Snapshot {
        data: Vec<u8>,
    },
    Output {
        data: Vec<u8>,
    },
    Exited {
        session: i64,
        code: Option<i32>,
    },
    Detached,
    Error {
        message: String,
    },
    /// 挂接、新建、接管会话失败。与 `Error` 分开，让界面确定是自己的切换请求失败了。
    SwitchFailed {
        message: String,
    },
    /// `github_repos` 的应答：`error` 非空时 `repos` 为空。
    GithubRepos {
        id: i64,
        repos: Vec<GithubRepo>,
        error: Option<String>,
    },
    /// `clone_repo` 的应答：`path` 与 `error` 恰有一个非空。
    Cloned {
        id: i64,
        path: Option<String>,
        error: Option<String>,
    },
    /// `browse_dir` 的应答：宿主机上一个目录的子目录。
    Browse {
        path: String,
        parent: Option<String>,
        dirs: Vec<String>,
        truncated: bool,
    },
    /// `upload_image` 的应答：`path` 与 `error` 恰有一个非空。
    ImageUploaded {
        id: i64,
        path: Option<String>,
        error: Option<String>,
    },
    Projects {
        list: Vec<ProjectInfo>,
    },
    Dir {
        project: String,
        path: String,
        entries: Vec<DirEntry>,
    },
    /// 二进制文件只有大小，`data` 为空；过大的文件被截断
    File {
        project: String,
        path: String,
        size: u64,
        truncated: bool,
        binary: bool,
        data: Vec<u8>,
        rev: String,
    },
    /// 保存成功；`rev` 是新内容的版本号，下次保存要带上
    Written {
        project: String,
        path: String,
        size: u64,
        rev: String,
    },
    /// `read_bytes` 的应答：从 `offset` 起的一段原始字节，`total` 是文件总大小
    Bytes {
        project: String,
        path: String,
        offset: u64,
        data: Vec<u8>,
        total: u64,
    },
    GitStatus {
        project: String,
        text: String,
    },
    GitDiff {
        project: String,
        path: Option<String>,
        text: String,
        truncated: bool,
    },
    /// 连接已结束（对端关闭、网络错误或本端 close）。Dart 侧据此决定是否重连。
    Closed {
        reason: String,
    },
    /// “会话在等你”（推送第 0 步）：宿主机检测到 AI CLI 会话从 busy 变 idle。
    /// `session` 为 `Some` 表示宿主机的 PTY 会话；`None` 表示外部终端里的进程（还没被接管）。
    /// App 收到后弹本地通知，点击回到该会话。
    SessionWaiting {
        session: Option<i64>,
        tool: String,
        cwd: String,
    },
    /// 滚动历史分页（协议 10.3）：`data` 从绝对偏移 `start` 起，
    /// `has_more` 表示 `start` 之前还有更早历史可拉。
    /// 挂接时的首个窗口 `snapshot` 为 `None`；翻页应答附带当时的整屏快照，
    /// 客户端用已保存的历史块 + 该快照重建终端。
    HistoryPage {
        start: u64,
        data: Vec<u8>,
        has_more: bool,
        snapshot: Option<Vec<u8>>,
    },
}

/// 宿主机消息与 Dart 事件之间的状态：当前挂接的会话、在途的项目请求。
///
/// 协议允许一条连接挂多个会话、git 与写文件走带编号的项目请求；手机端界面一次只看一个终端，
/// 事件仍是 `GitStatus` / `GitDiff` / `Written`，这些差别都在这里抹平，Dart 侧不用知道。
#[derive(Default)]
#[frb(ignore)]
struct Bridge {
    attached: Option<u64>,
    next_id: u64,
    pending: HashMap<u64, ProjectRequest>,
}

impl Bridge {
    /// 给项目请求编号并记下内容，应答到达时据此还原成事件。
    fn request(&mut self, req: ProjectRequest) -> ClientMsg {
        self.next_id += 1;
        self.pending.insert(self.next_id, req.clone());
        ClientMsg::ProjectReq {
            id: self.next_id,
            req,
        }
    }

    /// 返回要交给 Dart 的事件，以及要发回宿主机的消息（换会话后摘除旧的订阅）。
    fn on_message(&mut self, m: HostMsg) -> (Option<HostEvent>, Option<ClientMsg>) {
        let mut reply = None;
        // 手机端界面目前只有中文
        let event = match m.localize(true) {
            HostMsg::Attached {
                session,
                rows,
                cols,
            } => {
                if let Some(old) = self.attached.replace(session).filter(|o| *o != session) {
                    reply = Some(ClientMsg::Detach { session: Some(old) });
                }
                Some(HostEvent::Attached {
                    session: session as i64,
                    rows,
                    cols,
                })
            }
            // 刚换掉的会话可能还有在路上的输出，不能画进现在的终端
            HostMsg::Snapshot { session, data } => {
                (self.attached == Some(session)).then_some(HostEvent::Snapshot { data })
            }
            HostMsg::Output { session, data } => {
                (self.attached == Some(session)).then_some(HostEvent::Output { data })
            }
            HostMsg::HistoryPage {
                session,
                start,
                data,
                has_more,
                snapshot,
            } => (self.attached == Some(session)).then_some(HostEvent::HistoryPage {
                start,
                data,
                has_more,
                snapshot,
            }),
            HostMsg::ProjectReply { id, result } => self
                .pending
                .remove(&id)
                .and_then(|req| project_event(req, result)),
            m => to_event(m),
        };
        (event, reply)
    }
}

fn project_event(req: ProjectRequest, result: ProjectResult) -> Option<HostEvent> {
    Some(match (req, result) {
        (_, ProjectResult::Failed(message)) => HostEvent::Error { message },
        (ProjectRequest::Status { project }, ProjectResult::Status(text)) => {
            HostEvent::GitStatus { project, text }
        }
        (ProjectRequest::DiffHead { project, path }, ProjectResult::Diff { text, truncated }) => {
            HostEvent::GitDiff {
                project,
                path,
                text,
                truncated,
            }
        }
        (
            ProjectRequest::WriteText {
                project,
                path,
                data,
                ..
            },
            ProjectResult::Written { rev },
        ) => HostEvent::Written {
            project,
            path,
            size: data.len() as u64,
            rev,
        },
        (
            ProjectRequest::ReadBytes {
                project,
                path,
                offset,
            },
            ProjectResult::Bytes { data, total },
        ) => HostEvent::Bytes {
            project,
            path,
            offset,
            data,
            total,
        },
        _ => return None,
    })
}

fn to_event(m: HostMsg) -> Option<HostEvent> {
    Some(match m {
        HostMsg::Hello { .. } => return None,
        HostMsg::Sessions(l) => HostEvent::Sessions {
            list: l.into_iter().map(Into::into).collect(),
        },
        HostMsg::Tools(names) => HostEvent::Tools { names },
        HostMsg::Usage(l) => HostEvent::Usage {
            list: l.into_iter().map(Into::into).collect(),
        },
        HostMsg::Exited { session, code } => HostEvent::Exited {
            session: session as i64,
            code,
        },
        HostMsg::Detached => HostEvent::Detached,
        HostMsg::Error(message) => HostEvent::Error { message },
        HostMsg::SwitchFailed(message) => HostEvent::SwitchFailed { message },
        HostMsg::ImageUploaded { id, result } => {
            let (path, error) = match result {
                Ok(path) => (Some(path), None),
                Err(error) => (None, Some(error)),
            };
            HostEvent::ImageUploaded {
                id: id as i64,
                path,
                error,
            }
        }
        HostMsg::Projects(l) => HostEvent::Projects {
            list: l.into_iter().map(Into::into).collect(),
        },
        HostMsg::Dir {
            project,
            path,
            entries,
        } => HostEvent::Dir {
            project,
            path,
            entries: entries
                .into_iter()
                .map(|e| DirEntry {
                    name: e.name,
                    is_dir: e.is_dir,
                    size: e.size,
                    modified: e.modified,
                })
                .collect(),
        },
        HostMsg::File {
            project,
            path,
            size,
            truncated,
            binary,
            data,
            rev,
        } => HostEvent::File {
            project,
            path,
            size,
            truncated,
            binary,
            data,
            rev,
        },
        HostMsg::SessionWaiting { session, tool, cwd } => HostEvent::SessionWaiting {
            session: session.map(|s| s as i64),
            tool,
            cwd,
        },
        HostMsg::External(list) => HostEvent::Externals {
            list: list.into_iter().map(Into::into).collect(),
        },
        HostMsg::GithubRepos { id, result } => {
            let (repos, error) = match result {
                Ok(repos) => (repos, None),
                Err(error) => (Vec::new(), Some(error)),
            };
            HostEvent::GithubRepos {
                id: id as i64,
                repos: repos
                    .into_iter()
                    .map(|r| GithubRepo {
                        full_name: r.full_name,
                        description: r.description,
                        private: r.private,
                    })
                    .collect(),
                error,
            }
        }
        HostMsg::Cloned { id, result } => {
            let (path, error) = match result {
                Ok(cloned) => (Some(cloned.path), None),
                Err(error) => (None, Some(error)),
            };
            HostEvent::Cloned {
                id: id as i64,
                path,
                error,
            }
        }
        HostMsg::Browse(l) => HostEvent::Browse {
            path: l.path,
            parent: l.parent,
            dirs: l.dirs.into_iter().map(|d| d.name).collect(),
            truncated: l.truncated,
        },
        // Opened 在 App 侧暂不用；带状态的几种在 [`Bridge::on_message`] 里处理
        HostMsg::Opened { .. }
        | HostMsg::Attached { .. }
        | HostMsg::Snapshot { .. }
        | HostMsg::Output { .. }
        | HostMsg::HistoryPage { .. }
        | HostMsg::ProjectReply { .. } => return None,
    })
}

enum Cmd {
    Msg(ClientMsg),
    Project(ProjectRequest),
    Close,
}

#[frb(opaque)]
pub struct RdClient {
    tx: UnboundedSender<Cmd>,
    minor: u16,
    /// 已握手的连接与命令队列，等 Dart 取走事件流时才开始收发；在此之前发出的命令会排队，不会丢。
    pending: Mutex<Option<(MsgConn, UnboundedReceiver<Cmd>)>>,
}

fn decode_key(label: &str, hex_str: &str) -> Result<Vec<u8>> {
    let v = hex::decode(hex_str.trim()).with_context(|| format!("{label} is not valid hex"))?;
    if v.len() != 32 {
        return Err(anyhow!(
            "{label} must be 32 bytes (64 hex chars), got {}",
            v.len()
        ));
    }
    Ok(v)
}

impl RdClient {
    /// 连接宿主机并完成端到端握手。失败（网络、认证、宿主机拒绝）直接返回错误。
    /// 成功后调用 [`RdClient::events`] 取事件流。
    pub async fn connect(params: ConnectParams) -> Result<RdClient> {
        let host_pub = decode_key("host public key", &params.host_public_hex)?;
        let pin = params
            .server_pin_hex
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| decode_key("server pin", s))
            .transpose()?;
        let (id, _) = load_identity_from_params(&params.key_path, params.device_key_hex.as_ref())?;
        let url = params.server_url;

        let conn = rt()
            .spawn(async move { connect_host(&url, &id, &host_pub, pin.as_deref()).await })
            .await
            .map_err(|e| anyhow!("connect task failed: {e}"))??;

        let (tx, rx) = unbounded_channel();
        Ok(RdClient {
            tx,
            minor: conn.peer.minor,
            pending: Mutex::new(Some((conn, rx))),
        })
    }

    /// 取宿主机事件流，只能调用一次。流以 `Closed` 事件结束，Dart 侧据此决定是否重连。
    pub fn events(&self, sink: StreamSink<HostEvent>) -> Result<()> {
        let (conn, rx) = self
            .pending
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| anyhow!("events() was already called"))?;
        rt().spawn(run(conn, rx, sink));
        Ok(())
    }

    fn send(&self, m: ClientMsg) -> Result<()> {
        self.tx
            .send(Cmd::Msg(m))
            .map_err(|_| anyhow!("connection is closed"))
    }

    fn project(&self, req: ProjectRequest) -> Result<()> {
        self.tx
            .send(Cmd::Project(req))
            .map_err(|_| anyhow!("connection is closed"))
    }

    #[frb(sync)]
    pub fn list_tools(&self) -> Result<()> {
        self.send(ClientMsg::ListTools)
    }

    #[frb(sync)]
    pub fn list_sessions(&self) -> Result<()> {
        self.send(ClientMsg::ListSessions)
    }

    /// 问宿主机各 AI 工具的订阅用量。只在协议 10.5 起的宿主机上发：旧版读到不认识的消息会断开连接。
    #[frb(sync)]
    pub fn list_usage(&self) -> Result<()> {
        if self.minor < ProtoVersion::MINOR_USAGE {
            return Ok(());
        }
        self.send(ClientMsg::Usage)
    }

    /// 列出本机其他终端里正在运行、可以接管的 AI CLI（claude / codex / codebuddy / agy）。
    #[frb(sync)]
    pub fn list_external(&self) -> Result<()> {
        self.send(ClientMsg::ListExternal)
    }

    /// 接管一个本机进程：结束它，再在宿主机的 PTY 里用该工具的 resume 命令继续同一个对话，并自动挂接。
    /// `pid` 与 `started` 取自 [`ExternalInfo`]；进程不处于空闲状态时需要 `force`。
    /// `tool`、`cwd`、`session_id` 是用户确认时看到的恢复对象，宿主机重新发现后核对，不一致就拒绝。
    #[frb(sync)]
    #[allow(clippy::too_many_arguments)]
    pub fn takeover(
        &self,
        pid: u32,
        started: i64,
        force: bool,
        rows: u16,
        cols: u16,
        tool: String,
        cwd: String,
        session_id: String,
    ) -> Result<()> {
        self.send(ClientMsg::Takeover {
            pid,
            started,
            force,
            rows,
            cols,
            tool,
            cwd,
            session_id,
        })
    }

    #[frb(sync)]
    pub fn new_session(
        &self,
        tool: String,
        cwd: Option<String>,
        rows: u16,
        cols: u16,
    ) -> Result<()> {
        self.send(ClientMsg::NewSession {
            tool,
            cwd,
            rows,
            cols,
        })
    }

    #[frb(sync)]
    pub fn attach(&self, session: i64, rows: u16, cols: u16) -> Result<()> {
        self.send(ClientMsg::Attach {
            session: session as u64,
            rows,
            cols,
        })
    }

    /// 拉取更早的滚动历史（协议 10.3）：`before` 是客户端当前已加载的最早绝对偏移。
    /// 应答是 `HostEvent::HistoryPage`（附带当时的整屏快照，供客户端重建终端）。
    #[frb(sync)]
    pub fn load_history(&self, session: i64, before: u64, max_bytes: u32) -> Result<()> {
        self.send(ClientMsg::LoadHistory {
            session: session as u64,
            before,
            max_bytes,
        })
    }

    #[frb(sync)]
    pub fn detach(&self) -> Result<()> {
        self.send(ClientMsg::Detach { session: None })
    }

    /// 写入输入。`session` 是产生这次输入时界面上显示的会话：宿主机当前挂的不是它（刚切走）就丢弃，不会写进新会话。
    /// 目标必须由 Dart 在产生输入时给出：在 Rust 侧出队时再绑定，会把旧画面上敲的字标成新会话的。
    #[frb(sync)]
    pub fn input(&self, session: i64, data: Vec<u8>) -> Result<()> {
        self.send(ClientMsg::Input {
            session: session as u64,
            data,
        })
    }

    /// 传一张图片到宿主机临时目录；应答是带同一个 `id` 的 `ImageUploaded`。
    #[frb(sync)]
    pub fn upload_image(&self, id: i64, data: Vec<u8>) -> Result<()> {
        self.send(ClientMsg::UploadImage {
            id: id as u64,
            data,
        })
    }

    /// 协商出的小版本号：界面据此隐藏旧宿主机不支持的功能。
    #[frb(sync)]
    pub fn protocol_minor(&self) -> u16 {
        self.minor
    }

    /// 列出宿主机上 `gh` 账号的 GitHub 仓库；应答是带同一个 `id` 的 `GithubRepos`。
    #[frb(sync)]
    pub fn github_repos(&self, id: i64) -> Result<()> {
        self.send(ClientMsg::GithubRepos { id: id as u64 })
    }

    /// 把仓库克隆到宿主机的 `parent` 目录下；应答是带同一个 `id` 的 `Cloned`。
    #[frb(sync)]
    pub fn clone_repo(&self, id: i64, source: String, parent: String) -> Result<()> {
        self.send(ClientMsg::CloneRepo {
            id: id as u64,
            source,
            parent,
        })
    }

    /// 列出宿主机上某个目录的子目录，空串是主目录；应答是 `Browse`。
    #[frb(sync)]
    pub fn browse_dir(&self, path: String) -> Result<()> {
        self.send(ClientMsg::BrowseDir {
            path,
            show_hidden: false,
        })
    }

    #[frb(sync)]
    pub fn resize(&self, session: i64, rows: u16, cols: u16) -> Result<()> {
        self.send(ClientMsg::Resize {
            session: session as u64,
            rows,
            cols,
        })
    }

    #[frb(sync)]
    pub fn kill(&self, session: i64) -> Result<()> {
        self.send(ClientMsg::Kill {
            session: session as u64,
        })
    }

    #[frb(sync)]
    pub fn list_projects(&self) -> Result<()> {
        self.send(ClientMsg::ListProjects)
    }

    #[frb(sync)]
    pub fn list_dir(&self, project: String, path: String) -> Result<()> {
        self.send(ClientMsg::ListDir { project, path })
    }

    #[frb(sync)]
    pub fn read_file(&self, project: String, path: String) -> Result<()> {
        self.send(ClientMsg::ReadFile { project, path })
    }

    /// 从 `offset` 起读一段原始字节（PDF 预览用），应答是 `HostEvent::Bytes`。
    /// 单次与整份文件的上限由宿主机限制。
    #[frb(sync)]
    pub fn read_bytes(&self, project: String, path: String, offset: u64) -> Result<()> {
        self.project(ProjectRequest::ReadBytes {
            project,
            path,
            offset,
        })
    }

    /// 覆盖保存一个已存在的 Markdown 文件。`base_rev` 取自读取时的 `HostEvent::File.rev`；
    /// 宿主机上的文件之后被改过会返回以 `conflict` 开头的错误。
    #[frb(sync)]
    pub fn write_file(
        &self,
        project: String,
        path: String,
        data: Vec<u8>,
        base_rev: String,
    ) -> Result<()> {
        self.project(ProjectRequest::WriteText {
            project,
            path,
            data,
            base_rev,
        })
    }

    #[frb(sync)]
    pub fn git_status(&self, project: String) -> Result<()> {
        self.project(ProjectRequest::Status { project })
    }

    /// `path` 为空则看整个项目相对 HEAD 的改动
    #[frb(sync)]
    pub fn git_diff(&self, project: String, path: Option<String>) -> Result<()> {
        self.project(ProjectRequest::DiffHead { project, path })
    }

    /// 在项目目录里启动工具并自动挂接
    #[frb(sync)]
    pub fn new_session_in_project(
        &self,
        tool: String,
        project: String,
        rows: u16,
        cols: u16,
    ) -> Result<()> {
        self.send(ClientMsg::NewSessionInProject {
            tool,
            project,
            rows,
            cols,
        })
    }

    /// 主动关闭连接。会话在宿主机上继续运行。
    #[frb(sync)]
    pub fn close(&self) {
        let _ = self.tx.send(Cmd::Close);
        // 还没人取事件流（`events()` 没调过）时没有任务在消费 `Cmd::Close`：已握手的连接要在这里关掉，
        // 否则它会一直占着 server 和宿主机的连接，直到被回收
        if let Some((conn, _)) = self.pending.lock().unwrap().take() {
            rt().spawn(async move {
                conn.close().await;
            });
        }
    }
}

/// 同时处理 Dart 发来的指令与宿主机的消息。`MsgConn::recv` 取消安全，可以放进 select。
async fn run(mut conn: MsgConn, mut cmds: UnboundedReceiver<Cmd>, events: StreamSink<HostEvent>) {
    let mut bridge = Bridge::default();
    let reason = loop {
        tokio::select! {
            cmd = cmds.recv() => match cmd {
                Some(Cmd::Msg(m)) => {
                    if let Err(e) = conn.send(&m).await {
                        break format!("send failed: {e:#}");
                    }
                }
                Some(Cmd::Project(req)) => {
                    let m = bridge.request(req);
                    if let Err(e) = conn.send(&m).await {
                        break format!("send failed: {e:#}");
                    }
                }
                Some(Cmd::Close) | None => break "closed by app".to_string(),
            },
            msg = conn.recv::<HostMsg>() => match msg {
                Ok(m) => {
                    let (ev, reply) = bridge.on_message(m);
                    if let Some(r) = reply {
                        if let Err(e) = conn.send(&r).await {
                            break format!("send failed: {e:#}");
                        }
                    }
                    if ev.is_some_and(|ev| events.add(ev).is_err()) {
                        break "event stream was closed".to_string();
                    }
                }
                Err(e) => break format!("{e:#}"),
            },
        }
    };
    let _ = events.add(HostEvent::Closed { reason });
    conn.close().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_key_path(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rd-bridge-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("device.key")
    }

    /// 新装机：安全存储里没有、文件也不存在。每次调用必须得到同一个身份，否则登录之后的下一次调用
    /// 就是另一台“设备”，账号显示未登录。
    #[test]
    fn a_fresh_install_gets_one_stable_identity_that_is_written_down() {
        let path = temp_key_path("fresh");
        let p = path.to_str().unwrap();
        let (a, persist_a) = load_identity_from_params(p, None).unwrap();
        let (b, _) = load_identity_from_params(p, None).unwrap();
        assert_eq!(a.public_hex(), b.public_hex());
        assert!(persist_a, "来自明文文件，调用方要把它迁进安全存储");
        assert!(path.exists());
    }

    #[test]
    fn the_secure_storage_content_wins_over_the_file() {
        let path = temp_key_path("wins");
        let p = path.to_str().unwrap();
        let (from_file, _) = load_identity_from_params(p, None).unwrap();
        let other = Identity::generate().unwrap();
        let text = other.to_text();
        let (id, persist) = load_identity_from_params(p, Some(&text)).unwrap();
        assert_eq!(id.public_hex(), other.public_hex());
        assert_ne!(id.public_hex(), from_file.public_hex());
        assert!(!persist);
    }

    #[test]
    fn broken_secure_storage_content_is_an_error_not_a_new_identity() {
        let path = temp_key_path("broken");
        let bad = "not-hex\nnot-hex\n".to_string();
        assert!(load_identity_from_params(path.to_str().unwrap(), Some(&bad)).is_err());
        assert!(!path.exists(), "读不懂的密钥不能被悄悄换成新的");
    }

    #[test]
    fn generated_device_keys_round_trip_and_differ() {
        let a = generate_device_key().unwrap();
        let b = generate_device_key().unwrap();
        assert_ne!(a, b);
        let id = Identity::from_hex(&a).unwrap();
        assert_eq!(id.to_text(), a);
    }

    /// 项目请求的失败要原样转成带原因的 `Error`，丢掉的话 Dart 会一直等到超时。
    #[test]
    fn a_failed_git_request_reaches_dart_as_an_error_with_its_reason() {
        let mut b = Bridge::default();
        let ClientMsg::ProjectReq { id, .. } = b.request(ProjectRequest::Status {
            project: "p".into(),
        }) else {
            panic!("expected a project request");
        };
        let (ev, _) = b.on_message(HostMsg::ProjectReply {
            id,
            result: ProjectResult::Failed("not a repo".into()),
        });
        assert!(matches!(ev, Some(HostEvent::Error { message }) if message == "not a repo"));
    }

    #[test]
    fn a_byte_range_reply_reaches_dart_with_the_offset_it_was_asked_for() {
        let mut b = Bridge::default();
        let ClientMsg::ProjectReq { id, .. } = b.request(ProjectRequest::ReadBytes {
            project: "p".into(),
            path: "a.pdf".into(),
            offset: 7,
        }) else {
            panic!("expected a project request");
        };
        let (ev, _) = b.on_message(HostMsg::ProjectReply {
            id,
            result: ProjectResult::Bytes {
                data: vec![1, 2],
                total: 9,
            },
        });
        assert!(matches!(
            ev,
            Some(HostEvent::Bytes { path, offset: 7, total: 9, data, .. })
                if path == "a.pdf" && data == [1, 2]
        ));
    }

    /// 换会话后摘除旧订阅；旧会话在路上的输出不能画进新终端。
    #[test]
    fn switching_sessions_detaches_the_old_one_and_drops_its_output() {
        let mut b = Bridge::default();
        let attached = |session| HostMsg::Attached {
            session,
            rows: 24,
            cols: 80,
        };
        assert!(b.on_message(attached(1)).1.is_none());
        assert!(matches!(
            b.on_message(attached(2)).1,
            Some(ClientMsg::Detach { session: Some(1) })
        ));
        let output = |session| HostMsg::Output {
            session,
            data: vec![1],
        };
        assert!(b.on_message(output(1)).0.is_none());
        assert!(b.on_message(output(2)).0.is_some());
    }

    #[test]
    fn switch_failures_stay_distinct_from_ordinary_errors() {
        assert!(matches!(
            to_event(HostMsg::SwitchFailed("no such session".into())),
            Some(HostEvent::SwitchFailed { .. })
        ));
        assert!(matches!(
            to_event(HostMsg::Error("x".into())),
            Some(HostEvent::Error { .. })
        ));
    }
}
