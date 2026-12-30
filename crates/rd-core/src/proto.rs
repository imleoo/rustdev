//! L3：加密隧道内部的终端协议。
//!
//! 编码：`u32 大端长度 | postcard 正文`，在 Noise 分片之上重组，所以单条消息可以大于 64KB。
//! 单条消息上限 [`MAX_MSG`]，超出即视为对端异常。

use crate::e2e::SecureConn;
use anyhow::{anyhow, bail, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

/// 协议版本 `大版本.小版本`。规则见 `docs/Protocol-Compatibility.md`：
/// - 只追加枚举变体或新行为：小版本加一，两端按较低的小版本一起工作，新变体只发给认识它的对端。
/// - 改了已有消息（增删改字段、调整变体顺序）：大版本加一，两端必须一起升级。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtoVersion {
    pub major: u16,
    pub minor: u16,
}

impl ProtoVersion {
    pub const CURRENT: Self = Self {
        major: 10,
        minor: 5,
    };
    /// 从这个小版本起认识手机贴图
    pub const MINOR_IMAGE_PASTE: u16 = 1;
    /// 从这个小版本起认识图片上传与仓库克隆
    pub const MINOR_UPLOAD_AND_CLONE: u16 = 2;
    /// 从这个小版本起滚动历史按需分页：挂接只发最近的窗口，更早的历史用
    /// `ClientMsg::LoadHistory` 翻页拉取
    pub const MINOR_HISTORY_PAGING: u16 = 3;
    /// 从这个小版本起认识 [`ProjectRequest::Format`]
    pub const MINOR_FORMAT: u16 = 4;
    /// 从这个小版本起认识 [`ClientMsg::Usage`]
    pub const MINOR_USAGE: u16 = 5;

    /// `Hello` 里的数字：`大版本 * 100 + 小版本`。10.0 与 10.1 发布时用的是 `10`、`11`，保持原样。
    pub const fn wire(self) -> u16 {
        if self.major == 10 && self.minor < 2 {
            10 + self.minor
        } else {
            self.major * 100 + self.minor
        }
    }

    pub fn from_wire(v: u16) -> Self {
        let (major, minor) = match v {
            11 => (10, 1),
            0..100 => (v, 0),
            _ => (v / 100, v % 100),
        };
        Self { major, minor }
    }

    /// 与对端一起使用的版本；大版本不同则没有。
    pub fn negotiate(self, peer: Self) -> Option<Self> {
        (self.major == peer.major).then_some(Self {
            major: self.major,
            minor: self.minor.min(peer.minor),
        })
    }
}

impl std::fmt::Display for ProtoVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// 当前版本在 `Hello` 里的数字。
pub const PROTO_VERSION: u16 = ProtoVersion::CURRENT.wire();

/// 手机端贴图输入的前缀：`Input` 数据以它开头时，后面是图片文件字节，
/// 宿主机把图片放进剪贴板并向会话发送 Ctrl+V，而不是把字节写进终端。
pub const PASTE_IMAGE_PREFIX: &[u8] = b"\x1b]5522;rd-paste-image\x07";
/// 单条 L3 消息上限。快照最大约为 `行数 × 列数 × 每格转义序列`，4 MiB 绰绰有余，同时限制恶意对端占用内存。
pub const MAX_MSG: usize = 4 * 1024 * 1024;

/// 挂接时补发的最近滚动历史窗口（字节，协议 10.3）。更早的历史由客户端翻页拉取。
pub const HISTORY_WINDOW_BYTES: usize = 64 * 1024;
/// 一次翻页请求最多返回的字节数；宿主机对客户端传入的 `max_bytes` 按此封顶。
pub const HISTORY_PAGE_MAX_BYTES: usize = 128 * 1024;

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
    /// 挂接会话。一条连接可以同时挂多个会话（AI 栏和底部 Shell），重复挂同一个会话等于重取快照。
    /// `rows` 或 `cols` 为 0 表示不改会话尺寸，应答 [`HostMsg::Attached`] 带回当前尺寸。
    Attach {
        session: u64,
        rows: u16,
        cols: u16,
    },
    /// 摘除订阅（不结束会话）。`None` 表示这条连接上的全部会话。
    Detach {
        session: Option<u64>,
    },
    /// 写入输入。`session` 没有挂接（刚摘除、迟到的输入）就丢弃。
    Input {
        session: u64,
        data: Vec<u8>,
    },
    Resize {
        session: u64,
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
    /// 在项目目录里启动工具并自动挂接。
    NewSessionInProject {
        tool: String,
        project: String,
        rows: u16,
        cols: u16,
    },
    /// 列出宿主机上正在运行、可以接管的 CLI 进程。
    ListExternal,
    /// 接管一个本机进程：结束它，再在宿主机的 PTY 里用该工具的 resume 命令继续同一个对话，并自动挂接。
    /// `pid` 与 `started` 必须取自 [`HostMsg::External`]；进程不处于空闲状态时需要 `force`。
    /// `tool`、`cwd`、`session_id` 是用户确认时看到的恢复对象，宿主机重新发现后对不上就拒绝（错误以 `changed` 开头）。
    Takeover {
        pid: u32,
        started: i64,
        force: bool,
        rows: u16,
        cols: u16,
        tool: String,
        cwd: String,
        session_id: String,
    },
    /// 列出宿主机上某个目录的子目录（只给名字，不给文件），用来选项目目录。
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
    /// 带编号的项目请求：应答 [`HostMsg::ProjectReply`] 带回同一个编号。
    ProjectReq {
        id: u64,
        req: ProjectRequest,
    },
    /// 传一张图片（PNG / JPEG）到宿主机临时目录。应答 [`HostMsg::ImageUploaded`] 带回同一个编号。
    UploadImage {
        id: u64,
        data: Vec<u8>,
    },
    /// 列出宿主机上 `gh` 登录账号能访问的 GitHub 仓库。应答 [`HostMsg::GithubRepos`]。
    GithubRepos {
        id: u64,
    },
    /// 把仓库克隆到 `parent` 目录下并作为项目打开。`source` 是 `owner/name` 或 git 地址。
    /// 应答 [`HostMsg::Cloned`]；连接断开后宿主机继续克隆。
    CloneRepo {
        id: u64,
        source: String,
        parent: String,
    },
    /// 拉取更早的滚动历史（协议 10.3）。`before` 是客户端当前已加载的最早绝对偏移，
    /// `max_bytes` 是本次希望的最大字节数（宿主机按上限封顶）。
    /// 应答 [`HostMsg::HistoryPage`]，其中附带当时的整屏快照供客户端重建终端。
    LoadHistory {
        session: u64,
        before: u64,
        max_bytes: u32,
    },
    /// 问各 AI 工具的订阅用量（协议 10.5）。应答 [`HostMsg::Usage`]。
    Usage,
}

/// 一个用量窗口。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageWindow {
    /// `5h`、`7d`、`gemini 5h`
    pub label: String,
    /// 已用百分比（取整）
    pub used_pct: u8,
    /// 重置时间（Unix 秒）
    pub resets_at: Option<i64>,
}

/// 一个工具的用量。只有数字和套餐名，登录令牌不出宿主机。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolUsage {
    pub tool: String,
    pub plan: Option<String>,
    pub windows: Vec<UsageWindow>,
    /// 没有上限可比时的累计消耗：（窗口名，十分之一积分）
    pub consumed_tenths: Vec<(String, u64)>,
    /// 数据时间（Unix 秒），没有读数时为 0
    pub as_of: i64,
    /// 最近一次读取失败的原因
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubRepo {
    /// `owner/name`
    pub full_name: String,
    pub description: String,
    pub private: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClonedRepo {
    /// 项目 ID
    pub project: String,
    /// 宿主机上的绝对路径
    pub path: String,
}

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
}

/// [`ClientMsg::ProjectReq`] 的内容。`path`、`parent`、`paths` 都相对项目根、`/` 分隔。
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
    /// 项目里可打开的文件清单（快速打开用）
    Files {
        project: String,
    },
    /// 在项目文本文件里搜索
    Search {
        project: String,
        query: String,
        limit: u32,
    },
    /// 从 `offset` 起读一段原始字节（图片、PDF 预览用），一次最多 [`BYTES_CHUNK`]
    ReadBytes {
        project: String,
        path: String,
        offset: u64,
    },
    /// `git status --short --branch` 的原文（手机端展示）
    Status {
        project: String,
    },
    /// 相对 HEAD 的改动（含未跟踪文件）；`path` 为空看整个项目
    DiffHead {
        project: String,
        path: Option<String>,
    },
    /// 用宿主机上装的格式化器处理编辑缓冲（协议 10.4）。只算结果，不写文件；`path` 决定格式化器与配置。
    Format {
        project: String,
        path: String,
        text: String,
    },
}

/// [`ProjectRequest::ReadBytes`] 一次返回的上限，以及能整份读取的文件大小上限。
pub const BYTES_CHUNK: usize = 1024 * 1024;
pub const MAX_PREVIEW_BYTES: u64 = 32 * 1024 * 1024;

/// 项目全文搜索的一条命中。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub rel: String,
    pub line: u32,
    pub text: String,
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
            | Self::Push { project, .. }
            | Self::Files { project }
            | Self::Search { project, .. }
            | Self::ReadBytes { project, .. }
            | Self::Status { project }
            | Self::DiffHead { project, .. }
            | Self::Format { project, .. } => project,
        }
    }

    /// 会改仓库或要很久的请求：宿主机单独排队，不堵住读取，断线也不中途掐掉。
    pub fn is_write(&self) -> bool {
        !matches!(
            self,
            Self::Meta { .. }
                | Self::Identify { .. }
                | Self::Diff { .. }
                | Self::Files { .. }
                | Self::Search { .. }
                | Self::ReadBytes { .. }
                | Self::Status { .. }
                | Self::DiffHead { .. }
                | Self::Format { .. }
        )
    }
}

/// [`HostMsg::ProjectReply`] 的内容。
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
    Files(Vec<String>),
    Hits(Vec<SearchHit>),
    Bytes {
        data: Vec<u8>,
        /// 整个文件的大小
        total: u64,
    },
    Status(String),
    /// [`ProjectRequest::Format`] 的结果
    Formatted {
        text: String,
    },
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
    /// 启动目录在宿主机上的绝对路径，客户端据此解析终端里点到的相对路径；不知道时为空串。
    pub cwd: String,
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
    Snapshot {
        session: u64,
        data: Vec<u8>,
    },
    Output {
        session: u64,
        data: Vec<u8>,
    },
    Exited {
        session: u64,
        code: Option<i32>,
    },
    /// 对 `Detach` 的应答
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
    /// `ListExternal` 的应答。
    External(Vec<ExternalInfo>),
    /// `BrowseDir` / `CreateDir` 的应答。
    Browse(BrowseListing),
    /// `OpenProject` 成功：项目 ID（随后会跟一条 `Projects`）。
    Opened {
        project: String,
    },
    /// 挂接、新建、接管会话失败（会话不存在、数量到上限、目录无效…）。
    /// 和 `Error` 分开：客户端据此确定是它的切换请求失败了。
    SwitchFailed(String),
    /// “会话在等你”：宿主机检测到某个 AI CLI 会话从 busy 变 idle
    /// （claude 的 pid 文件 `status`，或宿主机 PTY 会话的输出静默启发式）。只表示“在等你”，不带内容。
    /// `session` 为 `Some` 表示宿主机的 PTY 会话；`None` 表示外部终端里的进程（还没被接管）。
    SessionWaiting {
        session: Option<u64>,
        tool: String,
        cwd: String,
    },
    /// [`ClientMsg::ProjectReq`] 的应答。
    ProjectReply {
        id: u64,
        result: ProjectResult,
    },
    /// [`ClientMsg::UploadImage`] 的应答：成功是图片在宿主机上的绝对路径，失败是原因。
    ImageUploaded {
        id: u64,
        result: Result<String, String>,
    },
    /// [`ClientMsg::GithubRepos`] 的应答。
    GithubRepos {
        id: u64,
        result: Result<Vec<GithubRepo>, String>,
    },
    /// [`ClientMsg::CloneRepo`] 的应答。
    Cloned {
        id: u64,
        result: Result<ClonedRepo, String>,
    },
    /// 滚动历史分页（协议 10.3）：`data` 是从绝对偏移 `start` 起的一段历史字节，
    /// `has_more` 表示 `start` 之前还有更早的历史可拉。
    /// 翻页应答附带当时的整屏快照 `snapshot`（与 [`HostMsg::Snapshot`] 同格式），
    /// 客户端据此重建终端；挂接时下发的首个窗口 `snapshot` 为 `None`（随后单独发 `Snapshot`）。
    HistoryPage {
        session: u64,
        start: u64,
        data: Vec<u8>,
        has_more: bool,
        snapshot: Option<Vec<u8>>,
    },
    /// [`ClientMsg::Usage`] 的应答（协议 10.5）。
    Usage(Vec<ToolUsage>),
}

impl HostMsg {
    /// 把宿主机给出的提示换成指定语言（见 [`crate::msg`]），客户端收到后显示前调用。
    pub fn localize(self, zh: bool) -> Self {
        let render = |s: String| crate::msg::render(&s, zh);
        match self {
            HostMsg::Error(e) => HostMsg::Error(render(e)),
            HostMsg::SwitchFailed(e) => HostMsg::SwitchFailed(render(e)),
            HostMsg::ProjectReply { id, result } => HostMsg::ProjectReply {
                id,
                result: match result {
                    ProjectResult::Failed(e) => ProjectResult::Failed(render(e)),
                    ProjectResult::GitOp { ok, output } => ProjectResult::GitOp {
                        ok,
                        output: render(output),
                    },
                    other => other,
                },
            },
            HostMsg::ImageUploaded { id, result } => HostMsg::ImageUploaded {
                id,
                result: result.map_err(render),
            },
            HostMsg::GithubRepos { id, result } => HostMsg::GithubRepos {
                id,
                result: result.map_err(render),
            },
            HostMsg::Cloned { id, result } => HostMsg::Cloned {
                id,
                result: result.map_err(render),
            },
            other => other,
        }
    }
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
    /// 握手协商出的版本：新消息只能发给认识它的对端
    pub peer: ProtoVersion,
    sc: SecureConn,
    buf: Vec<u8>,
}

impl MsgConn {
    pub fn new(sc: SecureConn) -> Self {
        Self {
            peer: ProtoVersion::CURRENT,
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

    fn roundtrip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(m: T) {
        let b = postcard::to_stdvec(&m).unwrap();
        assert_eq!(postcard::from_bytes::<T>(&b).unwrap(), m);
    }

    #[test]
    fn messages_roundtrip_through_postcard() {
        roundtrip(ClientMsg::NewSession {
            tool: "shell".into(),
            cwd: Some("/tmp".into()),
            rows: 24,
            cols: 80,
        });
        roundtrip(ClientMsg::Input {
            session: u64::MAX,
            data: vec![0, 1, 2, 255],
        });
        roundtrip(ClientMsg::Detach { session: None });
        roundtrip(ClientMsg::UploadImage {
            id: 3,
            data: vec![0x89, b'P', b'N', b'G'],
        });
        roundtrip(HostMsg::ImageUploaded {
            id: 3,
            result: Err("图片太大".into()),
        });
        roundtrip(ClientMsg::Takeover {
            pid: u32::MAX,
            started: i64::MIN,
            force: true,
            rows: 24,
            cols: 80,
            tool: "claude".into(),
            cwd: "/a b/中".into(),
            session_id: "s-1".into(),
        });
        roundtrip(ClientMsg::ProjectReq {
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
        });
        roundtrip(HostMsg::Output {
            session: 7,
            data: b"x".to_vec(),
        });
        roundtrip(ClientMsg::Usage);
        roundtrip(HostMsg::Usage(vec![ToolUsage {
            tool: "claude".into(),
            plan: Some("pro".into()),
            windows: vec![UsageWindow {
                label: "5h".into(),
                used_pct: 43,
                resets_at: Some(1),
            }],
            consumed_tenths: vec![("24h".into(), 13)],
            as_of: 2,
            error: None,
        }]));
        roundtrip(ClientMsg::LoadHistory {
            session: u64::MAX,
            before: 1234567890123,
            max_bytes: 64 * 1024,
        });
        roundtrip(HostMsg::HistoryPage {
            session: 7,
            start: 42,
            data: b"history".to_vec(),
            has_more: true,
            snapshot: Some(b"\x1b[?1049l".to_vec()),
        });
        roundtrip(HostMsg::HistoryPage {
            session: 7,
            start: 0,
            data: Vec::new(),
            has_more: false,
            snapshot: None,
        });
        roundtrip(HostMsg::ProjectReply {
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
            }),
        });
    }

    #[test]
    fn garbage_does_not_decode_as_a_valid_message() {
        assert!(postcard::from_bytes::<ClientMsg>(&[0xff, 0xff, 0xff, 0xff]).is_err());
        assert!(postcard::from_bytes::<HostMsg>(&[]).is_err());
    }
}
