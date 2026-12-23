//! L3：加密隧道内部的终端协议。
//!
//! 编码：`u32 大端长度 | postcard 正文`，在 Noise 分片之上重组，所以单条消息可以大于 64KB。
//! 单条消息上限 [`MAX_MSG`]，超出即视为对端异常。

use crate::e2e::SecureConn;
use anyhow::{anyhow, bail, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

/// 协议版本。2→3：移除旧的配对方式（`Pair`、`Paired`），其后的变体序号整体前移。
/// 3→4：新增 `ListExternal`、`Takeover`、`External`（追加在枚举末尾，已有变体序号不变），见 docs/Session-Takeover.md。
/// 5→6：新增 `InputTo`、`ResizeTo`（输入与改尺寸带目标会话号，切换会话时迟到的输入不会写进新会话）、
/// `SwitchFailed`、`GitFailed`、`GitReq` / `GitReply`（带编号的 git 请求与应答）、`TakeoverChecked`（接管带上用户确认时看到的恢复对象）。
/// 6→7：新增 `HostMsg::SessionWaiting`（“会话在等你”，推送第 0 步，见 docs/Competitive-Roadmap.md 0.2.0 #9）。
/// 4→5：新增 `BrowseDir`、`OpenProject`、`CloseProject`、`CreateDir` 与 `Browse`、`Opened`：桌面端远程选择目录、新建项目。
pub const PROTO_VERSION: u16 = 8;
/// 客户端能回退到的最低版本：宿主机不认识 [`PROTO_VERSION`] 时按它支持的版本重连。
/// 桌面端与手机端都依赖 6 起的带编号请求和带会话号的输入，更旧的宿主机仍然拒绝。
pub const MIN_CLIENT_VERSION: u16 = 6;
/// 带编号的项目请求（[`ClientMsg::ProjectReq`]）从这个版本起才能发。
pub const PROJECT_REQ_VERSION: u16 = 8;
/// 本机终端通道用的版本：它只用会话子集，协议 8 没有改这部分，固定在 7 让新旧命令行与常驻进程能混用。
pub const LOCAL_PROTO_VERSION: u16 = 7;
/// 7→8：新增 `ProjectReq` / `ProjectReply`（项目元数据、文件操作、任意文本写入、git 读写）。
/// 宿主机仍接受的最低客户端版本。4→5 只在枚举末尾追加变体，版本 4 的客户端（手机端）照常可用；握手时宿主机回应客户端发来的版本。
pub const MIN_PROTO_VERSION: u16 = 4;
/// 单条 L3 消息上限。快照最大约为 `行数 × 列数 × 每格转义序列`，4 MiB 绰绰有余，同时限制恶意对端占用内存。
pub const MAX_MSG: usize = 4 * 1024 * 1024;

/// 会话号低位的序号位数；高位是宿主机本次启动的时间，保证重启后旧会话号不会被复用。
pub const SESSION_SEQ_BITS: u32 = 24;

/// 给人看的会话号：去掉启动时间前缀，只剩序号。
pub fn short_session_id(id: u64) -> u64 {
    id & ((1 << SESSION_SEQ_BITS) - 1)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMsg {
    Hello {
        version: u16,
    },
    ListSessions,
    /// 按工具名启动新会话并自动挂接；`tool` 必须在 host 的工具注册表里。
    NewSession {
        tool: String,
        cwd: Option<String>,
        rows: u16,
        cols: u16,
    },
    Attach {
        session: u64,
        rows: u16,
        cols: u16,
    },
    Detach,
    /// 写入当前挂接会话的输入字节。
    Input(Vec<u8>),
    Resize {
        rows: u16,
        cols: u16,
    },
    Kill {
        session: u64,
    },
    ListTools,
    /// 列出宿主机配置的根目录下的 git 项目。
    ListProjects,
    /// 列目录。`project` 是 [`ProjectInfo::id`]，`path` 是相对项目根的路径（空串表示项目根）。
    ListDir {
        project: String,
        path: String,
    },
    ReadFile {
        project: String,
        path: String,
    },
    GitStatus {
        project: String,
    },
    /// `path` 为空则看整个项目相对 HEAD 的改动。
    GitDiff {
        project: String,
        path: Option<String>,
    },
    /// 在项目目录里启动工具并自动挂接。
    NewSessionInProject {
        tool: String,
        project: String,
        rows: u16,
        cols: u16,
    },
    /// （协议演进只在枚举末尾追加变体，已有变体的序号不变。）
    /// 覆盖写入一个已存在的 Markdown 文件。`base_rev` 是读取时拿到的 [`HostMsg::File::rev`]，
    /// 宿主机上的文件在此之后被改过就拒绝（错误信息以 `conflict` 开头），避免盖掉别处的改动。
    WriteFile {
        project: String,
        path: String,
        data: Vec<u8>,
        base_rev: String,
    },
    /// 列出宿主机上正在运行、可以接管的 CLI 进程（协议版本 4 起）。
    ListExternal,
    /// 接管一个本机进程：结束它，再在宿主机的 PTY 里用该工具的 resume 命令继续同一个对话，并自动挂接。
    /// `pid` 与 `started` 必须取自 [`HostMsg::External`]；进程已不是当时那个（pid 被复用）则拒绝。
    /// 进程不处于空闲状态时需要 `force`。
    Takeover {
        pid: u32,
        started: i64,
        force: bool,
        rows: u16,
        cols: u16,
    },
    /// 列出宿主机上某个目录的子目录（只给名字，不给文件），用来选项目目录（协议版本 5 起）。
    /// `path` 为空表示用户主目录；否则必须是绝对路径。
    BrowseDir {
        path: String,
        show_hidden: bool,
    },
    /// 把一个目录作为项目打开；`init_git` 为真且它还不是 git 仓库时先 `git init`。应答 `Opened` 再跟一条 `Projects`。
    OpenProject {
        path: String,
        init_git: bool,
    },
    /// 从宿主机的已打开项目里移除（只是不再列出，不删任何文件）。应答 `Projects`。
    CloseProject {
        project: String,
    },
    /// 在 `parent` 下新建一个子目录，应答对 `parent` 的 `Browse`（新目录已在其中）。
    CreateDir {
        parent: String,
        name: String,
    },
    /// 写入输入，并带上目标会话号（协议版本 6 起）。宿主机当前挂接的不是 `session`（刚切换走、迟到的输入）就丢弃，
    /// 不会写进别的会话。旧的 `Input` 没有目标，只给版本 4、5 的客户端用。
    InputTo {
        session: u64,
        data: Vec<u8>,
    },
    /// 改尺寸，同样带目标会话号（协议版本 6 起）。
    ResizeTo {
        session: u64,
        rows: u16,
        cols: u16,
    },
    /// 带请求编号的 git 请求（协议版本 6 起，桌面端用）：应答 [`HostMsg::GitReply`] 带回同一个编号，
    /// 客户端据此把应答对上请求（应答可能乱序、迟到、重复请求之间互相超越），不必靠“按序到达”的假设。
    /// 手机端和协议 4、5 的客户端仍用无编号的 `GitStatus` / `GitDiff`。
    GitReq {
        id: u64,
        req: GitRequest,
    },
    /// 带“用户确认时看到的恢复对象”的接管（协议版本 6 起）：宿主机重新发现之后，`tool`、`cwd`、`session_id`
    /// 有任何一项和这里不一样（同目录另一个会话刚写过、推测变了），就在结束原进程之前拒绝（错误以 `changed` 开头）。
    /// 旧的 `Takeover` 没有这个核对，只给协议 4、5 的客户端用。
    TakeoverChecked {
        pid: u32,
        started: i64,
        force: bool,
        rows: u16,
        cols: u16,
        tool: String,
        cwd: String,
        session_id: String,
    },
    /// 带编号的项目请求（协议版本 8 起）：应答 [`HostMsg::ProjectReply`] 带回同一个编号。
    ProjectReq {
        id: u64,
        req: ProjectRequest,
    },
}

/// 宿主机在 [`ProjectMeta::features`] 里声明能做的事。以后新增能力加一位，客户端按位决定是否显示入口，
/// 不必只靠协议版本号判断。
pub const FEATURE_FILE_OPS: u64 = 1;
pub const FEATURE_WRITE_TEXT: u64 = 2;
pub const FEATURE_GIT_WRITE: u64 = 4;

/// git 的一条改动（porcelain v1）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// 相对项目目录的路径，`/` 分隔。
    pub path: String,
    /// 重命名或复制时的原路径。
    pub orig: Option<String>,
    /// 暂存区状态（porcelain 的 X 列），无改动为 `' '`；未跟踪文件两列都是 `'?'`。
    pub index: char,
    /// 工作区状态（porcelain 的 Y 列）。
    pub worktree: char,
}

impl Change {
    pub fn untracked(&self) -> bool {
        self.index == '?'
    }
    pub fn conflicted(&self) -> bool {
        matches!(
            (self.index, self.worktree),
            ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D')
        )
    }
    /// 暂存区里有改动（VS Code 的“暂存的更改”）。
    pub fn staged(&self) -> bool {
        !self.untracked() && !self.conflicted() && self.index != ' '
    }
    /// 工作区里有改动（VS Code 的“更改”，含未跟踪与冲突）。
    pub fn unstaged(&self) -> bool {
        self.untracked() || self.conflicted() || self.worktree != ' '
    }
}

/// 用户开始写提交说明时看到的仓库状态：提交只能作用在**这个**暂存内容、这个分支、这个 HEAD 上。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitBase {
    /// 当前提交号；还没有任何提交的仓库为空串
    pub head: String,
    /// 当前分支；游离 HEAD 为空串
    pub branch: String,
    /// 暂存区的树对象号
    pub tree: String,
}

/// 文件树里一个条目的身份，删除前后核对是不是同一个对象。客户端只原样回传。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryToken {
    pub kind: u8,
    pub a: u64,
    pub b: u64,
}

/// 推送前给用户确认的内容。推送地址原文（可能含口令）和整份计划留在宿主机上，客户端只拿 `plan` 编号。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushPreview {
    pub plan: u64,
    pub branch: String,
    pub remote: String,
    pub remote_branch: String,
    pub new_upstream: bool,
    pub ahead: u64,
    pub commits: Vec<String>,
    /// 已去掉用户名口令
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMeta {
    /// 项目目录在宿主机上的绝对路径
    pub root: String,
    /// 被忽略规则排除的路径（目录以 `/` 结尾），不含敏感名称
    pub ignored: Vec<String>,
    pub branch: Option<String>,
    pub changes: Vec<Change>,
    /// 读不出 git 状态的原因（不是仓库等）
    pub git_error: Option<String>,
    pub features: u64,
}

/// [`ClientMsg::ProjectReq`] 的内容。`path`、`parent`、`paths` 都相对项目根、`/` 分隔。
/// （只在末尾追加变体。）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectRequest {
    Meta {
        project: String,
    },
    CreateFile {
        project: String,
        parent: String,
        name: String,
    },
    CreateDir {
        project: String,
        parent: String,
        name: String,
    },
    Rename {
        project: String,
        path: String,
        new_name: String,
    },
    /// 删除确认框打开时取条目身份
    Identify {
        project: String,
        path: String,
    },
    Delete {
        project: String,
        path: String,
        expect: EntryToken,
    },
    /// 覆盖写入一个已存在的文本文件；`base_rev` 不一致报 `conflict`
    WriteText {
        project: String,
        path: String,
        data: Vec<u8>,
        base_rev: String,
    },
    /// 单个文件在暂存区（`staged`）或工作区的差异
    Diff {
        project: String,
        path: String,
        staged: bool,
    },
    Stage {
        project: String,
        paths: Vec<String>,
    },
    Unstage {
        project: String,
        paths: Vec<String>,
    },
    StageAll {
        project: String,
    },
    UnstageAll {
        project: String,
    },
    CommitBase {
        project: String,
    },
    Commit {
        project: String,
        message: String,
        base: CommitBase,
    },
    PushPlan {
        project: String,
    },
    Push {
        project: String,
        plan: u64,
    },
}

impl ProjectRequest {
    pub fn project(&self) -> &str {
        match self {
            Self::Meta { project }
            | Self::CreateFile { project, .. }
            | Self::CreateDir { project, .. }
            | Self::Rename { project, .. }
            | Self::Identify { project, .. }
            | Self::Delete { project, .. }
            | Self::WriteText { project, .. }
            | Self::Diff { project, .. }
            | Self::Stage { project, .. }
            | Self::Unstage { project, .. }
            | Self::StageAll { project }
            | Self::UnstageAll { project }
            | Self::CommitBase { project }
            | Self::Commit { project, .. }
            | Self::PushPlan { project }
            | Self::Push { project, .. } => project,
        }
    }

    /// 会改仓库或要很久的请求：宿主机单独排队，不堵住读取，断线也不中途掐掉。
    pub fn is_write(&self) -> bool {
        !matches!(
            self,
            Self::Meta { .. } | Self::Identify { .. } | Self::Diff { .. }
        )
    }
}

/// [`HostMsg::ProjectReply`] 的内容。（只在末尾追加变体。）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectResult {
    Failed(String),
    Meta(ProjectMeta),
    /// 新建或改名后的路径
    Path(String),
    Identity(EntryToken),
    Deleted,
    Written {
        rev: String,
    },
    Diff {
        text: String,
        truncated: bool,
    },
    /// git 写操作的原始输出
    GitOp {
        ok: bool,
        output: String,
    },
    CommitBase(CommitBase),
    PushPlan(PushPreview),
}

/// [`ClientMsg::GitReq`] 的内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitRequest {
    Status {
        project: String,
    },
    /// `path` 为空则看整个项目相对 HEAD 的改动。
    Diff {
        project: String,
        path: Option<String>,
    },
}

/// [`HostMsg::GitReply`] 的内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitResult {
    Status(String),
    Diff { text: String, truncated: bool },
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectInfo {
    /// 不透明 ID，只能原样回传给宿主机。
    pub id: String,
    pub name: String,
    /// 相对其根目录的路径，仅供显示。
    pub rel_path: String,
    pub branch: Option<String>,
    /// 有未提交的改动（含未跟踪文件）。
    pub dirty: bool,
    /// 最近一次提交的摘要，如 `a1b2c3d 修复登录`。
    pub last_commit: Option<String>,
    /// 最近一次提交的时间，Unix 秒。
    pub last_commit_time: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: u64,
    pub name: String,
    pub rows: u16,
    pub cols: u16,
    pub running: bool,
    pub exit_code: Option<i32>,
    pub attached: u32,
}

/// 本机进程里工具自己报告的状态。只有明确报告 `Idle` 才算空闲，其余一律按「可能正在工作」处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExternalStatus {
    Idle,
    Busy,
    Unknown,
}

/// 一个可以接管的本机进程。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostMsg {
    Hello {
        version: u16,
    },
    Sessions(Vec<SessionInfo>),
    Tools(Vec<String>),
    Attached {
        session: u64,
        rows: u16,
        cols: u16,
    },
    /// 整屏还原序列，客户端应直接写入终端（会重置屏幕状态）。
    Snapshot(Vec<u8>),
    Output(Vec<u8>),
    Exited {
        session: u64,
        code: Option<i32>,
    },
    Detached,
    Error(String),
    Projects(Vec<ProjectInfo>),
    Dir {
        project: String,
        path: String,
        entries: Vec<DirEntry>,
    },
    /// 文件内容。二进制文件只返回大小，`data` 为空；超过上限则截断。
    /// `rev` 是完整内容的 SHA-256（hex），用于之后写回时检测冲突；二进制或被截断时为空，此时不可写回。
    File {
        project: String,
        path: String,
        size: u64,
        truncated: bool,
        binary: bool,
        data: Vec<u8>,
        rev: String,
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
    /// 写入成功，`rev` 是新内容的 SHA-256。
    Written {
        project: String,
        path: String,
        size: u64,
        rev: String,
    },
    /// `ListExternal` 的应答（协议版本 4 起）。
    External(Vec<ExternalInfo>),
    /// `BrowseDir` / `CreateDir` 的应答（协议版本 5 起）。
    Browse(BrowseListing),
    /// `OpenProject` 成功：项目 ID（随后会跟一条 `Projects`）。
    Opened {
        project: String,
    },
    /// 挂接、新建、接管会话失败（会话不存在、数量到上限、目录无效…）（协议版本 6 起，只发给协议 6 的客户端）。
    /// 和 `Error` 分开：客户端据此确定是它的切换请求失败了，不会把别的请求（读文件、git…）的错误误当成切换失败。
    SwitchFailed(String),
    /// `GitStatus` / `GitDiff` 失败（协议版本 6 起，只发给协议 6 的客户端，老客户端仍收到 `Error`）。
    /// 每个 git 请求恰好得到一条应答：成功是 `GitStatus` / `GitDiff`，失败是它。客户端据此把失败对上请求
    /// （`diff` 区分是状态还是 diff，`path` 是 diff 的路径），不会再把 git 的失败当成别的请求的错误，
    /// 也不会因为失败没有应答而永远认为请求还在途。
    GitFailed {
        project: String,
        path: Option<String>,
        diff: bool,
        message: String,
    },
    /// [`ClientMsg::GitReq`] 的应答，`id` 与请求相同。每个请求恰好一条应答，成功或失败（队列满被拒收时也是）。
    GitReply {
        id: u64,
        result: GitResult,
    },
    /// “会话在等你”（协议版本 7 起，推送第 0 步）：宿主机检测到某个 AI CLI 会话从 busy 变 idle
    /// （claude 的 pid 文件 `status`，或宿主机 PTY 会话的输出静默启发式）。只表示“在等你”，不带内容。
    /// `session` 为 `Some` 表示宿主机的 PTY 会话；`None` 表示外部终端里的进程（还没被接管）。
    /// App 收到后弹本地通知，点击回到该会话。
    SessionWaiting {
        session: Option<u64>,
        tool: String,
        cwd: String,
    },
    /// [`ClientMsg::ProjectReq`] 的应答（协议版本 8 起）。
    ProjectReply {
        id: u64,
        result: ProjectResult,
    },
}

/// 一个目录的内容。`path` 是规范化后的绝对路径，客户端只把它原样回传。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowseListing {
    pub path: String,
    /// 上一级；已在根时为 `None`
    pub parent: Option<String>,
    pub home: String,
    /// 这个目录本身是不是 git 仓库
    pub is_git: bool,
    pub dirs: Vec<BrowseEntry>,
    /// 子目录太多，只列了前面一部分
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowseEntry {
    pub name: String,
    pub is_git: bool,
}

/// 在 [`SecureConn`] 上收发 L3 消息，负责长度前缀与跨分片重组。
///
/// `recv` 可以放进 `select!`：已读到的分片保存在 `buf` 里，被取消后不会丢数据。
pub struct MsgConn {
    sc: SecureConn,
    buf: Vec<u8>,
}

impl MsgConn {
    pub fn new(sc: SecureConn) -> Self {
        Self {
            sc,
            buf: Vec::new(),
        }
    }

    pub async fn send<T: Serialize>(&mut self, msg: &T) -> Result<()> {
        let body = postcard::to_stdvec(msg).map_err(|e| anyhow!("encode: {e}"))?;
        if body.len() > MAX_MSG {
            bail!("message too large: {}", body.len());
        }
        let mut out = Vec::with_capacity(4 + body.len());
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
        self.sc.send(&out).await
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
            let chunk = self.sc.recv().await?;
            self.buf.extend_from_slice(&chunk);
        }
    }

    pub async fn close(&self) {
        self.sc.close().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_roundtrip_through_postcard() {
        let msgs = vec![
            ClientMsg::Hello {
                version: PROTO_VERSION,
            },
            ClientMsg::NewSession {
                tool: "shell".into(),
                cwd: Some("/tmp".into()),
                rows: 24,
                cols: 80,
            },
            ClientMsg::Input(vec![0, 1, 2, 255]),
            ClientMsg::Resize {
                rows: 1,
                cols: 65535,
            },
            ClientMsg::GitReq {
                id: u64::MAX,
                req: GitRequest::Diff {
                    project: "p".into(),
                    path: Some("a b/中.rs".into()),
                },
            },
            ClientMsg::GitReq {
                id: 0,
                req: GitRequest::Status {
                    project: "p".into(),
                },
            },
            ClientMsg::TakeoverChecked {
                pid: u32::MAX,
                started: i64::MIN,
                force: true,
                rows: 24,
                cols: 80,
                tool: "claude".into(),
                cwd: "/a b/中".into(),
                session_id: "s-1".into(),
            },
        ];
        for m in msgs {
            let b = postcard::to_stdvec(&m).unwrap();
            assert_eq!(postcard::from_bytes::<ClientMsg>(&b).unwrap(), m);
        }
        let h = HostMsg::Sessions(vec![SessionInfo {
            id: 7,
            name: "x".into(),
            rows: 24,
            cols: 80,
            running: false,
            exit_code: Some(-1),
            attached: 2,
        }]);
        let b = postcard::to_stdvec(&h).unwrap();
        assert_eq!(postcard::from_bytes::<HostMsg>(&b).unwrap(), h);
        for r in [
            GitResult::Status("M a".into()),
            GitResult::Diff {
                text: "d".into(),
                truncated: true,
            },
            GitResult::Failed("x".into()),
        ] {
            let m = HostMsg::GitReply { id: 7, result: r };
            let b = postcard::to_stdvec(&m).unwrap();
            assert_eq!(postcard::from_bytes::<HostMsg>(&b).unwrap(), m);
        }
    }

    /// 变体 → 序号：**穷尽的 match**，枚举里新增变体而这里没补，编译就失败，不会悄悄漏测。
    fn client_index(m: &ClientMsg) -> usize {
        match m {
            ClientMsg::Hello { .. } => 0,
            ClientMsg::ListSessions => 1,
            ClientMsg::NewSession { .. } => 2,
            ClientMsg::Attach { .. } => 3,
            ClientMsg::Detach => 4,
            ClientMsg::Input(_) => 5,
            ClientMsg::Resize { .. } => 6,
            ClientMsg::Kill { .. } => 7,
            ClientMsg::ListTools => 8,
            ClientMsg::ListProjects => 9,
            ClientMsg::ListDir { .. } => 10,
            ClientMsg::ReadFile { .. } => 11,
            ClientMsg::GitStatus { .. } => 12,
            ClientMsg::GitDiff { .. } => 13,
            ClientMsg::NewSessionInProject { .. } => 14,
            ClientMsg::WriteFile { .. } => 15,
            ClientMsg::ListExternal => 16,
            ClientMsg::Takeover { .. } => 17,
            ClientMsg::BrowseDir { .. } => 18,
            ClientMsg::OpenProject { .. } => 19,
            ClientMsg::CloseProject { .. } => 20,
            ClientMsg::CreateDir { .. } => 21,
            ClientMsg::InputTo { .. } => 22,
            ClientMsg::ResizeTo { .. } => 23,
            ClientMsg::GitReq { .. } => 24,
            ClientMsg::TakeoverChecked { .. } => 25,
            ClientMsg::ProjectReq { .. } => 26,
        }
    }

    fn host_index(m: &HostMsg) -> usize {
        match m {
            HostMsg::Hello { .. } => 0,
            HostMsg::Sessions(_) => 1,
            HostMsg::Tools(_) => 2,
            HostMsg::Attached { .. } => 3,
            HostMsg::Snapshot(_) => 4,
            HostMsg::Output(_) => 5,
            HostMsg::Exited { .. } => 6,
            HostMsg::Detached => 7,
            HostMsg::Error(_) => 8,
            HostMsg::Projects(_) => 9,
            HostMsg::Dir { .. } => 10,
            HostMsg::File { .. } => 11,
            HostMsg::GitStatus { .. } => 12,
            HostMsg::GitDiff { .. } => 13,
            HostMsg::Written { .. } => 14,
            HostMsg::External(_) => 15,
            HostMsg::Browse(_) => 16,
            HostMsg::Opened { .. } => 17,
            HostMsg::SwitchFailed(_) => 18,
            HostMsg::GitFailed { .. } => 19,
            HostMsg::GitReply { .. } => 20,
            HostMsg::SessionWaiting { .. } => 21,
            HostMsg::ProjectReply { .. } => 22,
        }
    }

    /// 枚举声明里写了多少个变体（读本文件源码数出来，与测试表无关）。
    /// 只用“表里最大序号 + 1”核对总数有漏洞：新增变体并补上穷尽 match 的一行、却忘了往表里加实例时，
    /// 表里原有的序号依然连续，测试照样通过。这里独立数一遍源码里的变体，表少一项就失败。
    fn declared_variants(enum_header: &str) -> usize {
        let src = include_str!("proto.rs");
        let start = src
            .find(enum_header)
            .unwrap_or_else(|| panic!("找不到 {enum_header}"));
        let body = &src[start + enum_header.len()..];
        // 用 "\n}" 而非 "\n}\n"：CRLF 文件里 } 后面是 \r\n，整串匹配会失败。
        let body = &body[..body.find("\n}").expect("枚举没有结束")];
        // 变体是缩进恰好 4 格、以大写字母开头的行（字段在更深的缩进，注释以 / 开头）
        body.lines()
            .filter(|l| {
                l.starts_with("    ")
                    && l[4..]
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_uppercase())
            })
            .count()
    }

    /// 每一个变体的序号都锁死：postcard 按序号编码，已经发布的变体换了位置，老客户端就会把消息当成别的消息解码；
    /// 新变体只能追加在枚举末尾。这里逐个列出（新增变体时必须在此补一行，漏了会因为总数对不上而失败）。
    #[test]
    fn every_variant_index_is_pinned() {
        let e = String::new;
        let client: Vec<(&str, ClientMsg)> = vec![
            ("Hello", ClientMsg::Hello { version: 1 }),
            ("ListSessions", ClientMsg::ListSessions),
            (
                "NewSession",
                ClientMsg::NewSession {
                    tool: e(),
                    cwd: None,
                    rows: 1,
                    cols: 1,
                },
            ),
            (
                "Attach",
                ClientMsg::Attach {
                    session: 1,
                    rows: 1,
                    cols: 1,
                },
            ),
            ("Detach", ClientMsg::Detach),
            ("Input", ClientMsg::Input(vec![])),
            ("Resize", ClientMsg::Resize { rows: 1, cols: 1 }),
            ("Kill", ClientMsg::Kill { session: 1 }),
            ("ListTools", ClientMsg::ListTools),
            ("ListProjects", ClientMsg::ListProjects),
            (
                "ListDir",
                ClientMsg::ListDir {
                    project: e(),
                    path: e(),
                },
            ),
            (
                "ReadFile",
                ClientMsg::ReadFile {
                    project: e(),
                    path: e(),
                },
            ),
            ("GitStatus", ClientMsg::GitStatus { project: e() }),
            (
                "GitDiff",
                ClientMsg::GitDiff {
                    project: e(),
                    path: None,
                },
            ),
            (
                "NewSessionInProject",
                ClientMsg::NewSessionInProject {
                    tool: e(),
                    project: e(),
                    rows: 1,
                    cols: 1,
                },
            ),
            (
                "WriteFile",
                ClientMsg::WriteFile {
                    project: e(),
                    path: e(),
                    data: vec![],
                    base_rev: e(),
                },
            ),
            ("ListExternal", ClientMsg::ListExternal),
            (
                "Takeover",
                ClientMsg::Takeover {
                    pid: 1,
                    started: 1,
                    force: false,
                    rows: 1,
                    cols: 1,
                },
            ),
            (
                "BrowseDir",
                ClientMsg::BrowseDir {
                    path: e(),
                    show_hidden: false,
                },
            ),
            (
                "OpenProject",
                ClientMsg::OpenProject {
                    path: e(),
                    init_git: false,
                },
            ),
            ("CloseProject", ClientMsg::CloseProject { project: e() }),
            (
                "CreateDir",
                ClientMsg::CreateDir {
                    parent: e(),
                    name: e(),
                },
            ),
            (
                "InputTo",
                ClientMsg::InputTo {
                    session: 1,
                    data: vec![],
                },
            ),
            (
                "ResizeTo",
                ClientMsg::ResizeTo {
                    session: 1,
                    rows: 1,
                    cols: 1,
                },
            ),
            (
                "GitReq",
                ClientMsg::GitReq {
                    id: 1,
                    req: GitRequest::Status { project: e() },
                },
            ),
            (
                "TakeoverChecked",
                ClientMsg::TakeoverChecked {
                    pid: 1,
                    started: 1,
                    force: false,
                    rows: 1,
                    cols: 1,
                    tool: e(),
                    cwd: e(),
                    session_id: e(),
                },
            ),
            (
                "ProjectReq",
                ClientMsg::ProjectReq {
                    id: 1,
                    req: ProjectRequest::StageAll { project: e() },
                },
            ),
        ];
        for (i, (name, m)) in client.iter().enumerate() {
            assert_eq!(
                postcard::to_stdvec(m).unwrap()[0] as usize,
                i,
                "ClientMsg::{name} 的序号变了"
            );
            assert_eq!(
                client_index(m),
                i,
                "ClientMsg::{name} 在表里的位置与穷尽 match 不一致"
            );
        }
        // 表要列全：最大序号 + 1 就是变体总数（穷尽 match 保证没有比它更大的）
        assert_eq!(
            client.len(),
            client.iter().map(|(_, m)| client_index(m)).max().unwrap() + 1,
            "ClientMsg 的表缺了变体"
        );
        assert_eq!(
            client.len(),
            declared_variants("pub enum ClientMsg {"),
            "ClientMsg 声明了变体，但上面的表没有列出（或相反）"
        );
        let host: Vec<(&str, HostMsg)> = vec![
            ("Hello", HostMsg::Hello { version: 1 }),
            ("Sessions", HostMsg::Sessions(vec![])),
            ("Tools", HostMsg::Tools(vec![])),
            (
                "Attached",
                HostMsg::Attached {
                    session: 1,
                    rows: 1,
                    cols: 1,
                },
            ),
            ("Snapshot", HostMsg::Snapshot(vec![])),
            ("Output", HostMsg::Output(vec![])),
            (
                "Exited",
                HostMsg::Exited {
                    session: 1,
                    code: None,
                },
            ),
            ("Detached", HostMsg::Detached),
            ("Error", HostMsg::Error(e())),
            ("Projects", HostMsg::Projects(vec![])),
            (
                "Dir",
                HostMsg::Dir {
                    project: e(),
                    path: e(),
                    entries: vec![],
                },
            ),
            (
                "File",
                HostMsg::File {
                    project: e(),
                    path: e(),
                    size: 0,
                    truncated: false,
                    binary: false,
                    data: vec![],
                    rev: e(),
                },
            ),
            (
                "GitStatus",
                HostMsg::GitStatus {
                    project: e(),
                    text: e(),
                },
            ),
            (
                "GitDiff",
                HostMsg::GitDiff {
                    project: e(),
                    path: None,
                    text: e(),
                    truncated: false,
                },
            ),
            (
                "Written",
                HostMsg::Written {
                    project: e(),
                    path: e(),
                    size: 0,
                    rev: e(),
                },
            ),
            ("External", HostMsg::External(vec![])),
            (
                "Browse",
                HostMsg::Browse(BrowseListing {
                    path: e(),
                    parent: None,
                    home: e(),
                    is_git: false,
                    dirs: vec![],
                    truncated: false,
                }),
            ),
            ("Opened", HostMsg::Opened { project: e() }),
            ("SwitchFailed", HostMsg::SwitchFailed(e())),
            (
                "GitFailed",
                HostMsg::GitFailed {
                    project: e(),
                    path: None,
                    diff: false,
                    message: e(),
                },
            ),
            (
                "GitReply",
                HostMsg::GitReply {
                    id: 1,
                    result: GitResult::Status(e()),
                },
            ),
            (
                "SessionWaiting",
                HostMsg::SessionWaiting {
                    session: Some(1),
                    tool: e(),
                    cwd: e(),
                },
            ),
            (
                "ProjectReply",
                HostMsg::ProjectReply {
                    id: 1,
                    result: ProjectResult::Deleted,
                },
            ),
        ];
        for (i, (name, m)) in host.iter().enumerate() {
            assert_eq!(
                postcard::to_stdvec(m).unwrap()[0] as usize,
                i,
                "HostMsg::{name} 的序号变了"
            );
            assert_eq!(
                host_index(m),
                i,
                "HostMsg::{name} 在表里的位置与穷尽 match 不一致"
            );
        }
        assert_eq!(
            host.len(),
            host.iter().map(|(_, m)| host_index(m)).max().unwrap() + 1,
            "HostMsg 的表缺了变体"
        );
        assert_eq!(
            host.len(),
            declared_variants("pub enum HostMsg {"),
            "HostMsg 声明了变体，但上面的表没有列出（或相反）"
        );
        // 已经发布的最后一个变体（协议 5）：之后的都是协议 6 才有的
        assert_eq!(client.iter().position(|(n, _)| *n == "CreateDir"), Some(21));
        assert_eq!(host.iter().position(|(n, _)| *n == "Opened"), Some(17));
    }

    #[test]
    fn protocol_8_payloads_roundtrip() {
        let req = ClientMsg::ProjectReq {
            id: 9,
            req: ProjectRequest::Delete {
                project: "p".into(),
                path: "a/b".into(),
                expect: EntryToken {
                    kind: 1,
                    a: 2,
                    b: 3,
                },
            },
        };
        let b = postcard::to_stdvec(&req).unwrap();
        assert_eq!(postcard::from_bytes::<ClientMsg>(&b).unwrap(), req);
        let rep = HostMsg::ProjectReply {
            id: 9,
            result: ProjectResult::Meta(ProjectMeta {
                root: "/p".into(),
                ignored: vec!["target/".into()],
                branch: Some("main".into()),
                changes: vec![Change {
                    path: "a".into(),
                    orig: None,
                    index: 'M',
                    worktree: ' ',
                }],
                git_error: None,
                features: FEATURE_FILE_OPS | FEATURE_GIT_WRITE,
            }),
        };
        let b = postcard::to_stdvec(&rep).unwrap();
        assert_eq!(postcard::from_bytes::<HostMsg>(&b).unwrap(), rep);
    }

    #[test]
    fn garbage_does_not_decode_as_a_valid_message() {
        assert!(postcard::from_bytes::<ClientMsg>(&[0xff, 0xff, 0xff, 0xff]).is_err());
        assert!(postcard::from_bytes::<HostMsg>(&[]).is_err());
    }
}
