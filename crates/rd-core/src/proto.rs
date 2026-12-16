//! L3：加密隧道内部的终端协议。
//!
//! 编码：`u32 大端长度 | postcard 正文`，在 Noise 分片之上重组，所以单条消息可以大于 64KB。
//! 单条消息上限 [`MAX_MSG`]，超出即视为对端异常。

use crate::e2e::SecureConn;
use anyhow::{anyhow, bail, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

/// 协议版本。2→3：移除旧的配对方式（`Pair`、`Paired`），其后的变体序号整体前移。
/// 3→4：新增 `ListExternal`、`Takeover`、`External`（追加在枚举末尾，已有变体序号不变），见 docs/Session-Takeover.md。
/// 4→5：新增 `BrowseDir`、`OpenProject`、`CloseProject`、`CreateDir` 与 `Browse`、`Opened`：桌面端远程选择目录、新建项目。
pub const PROTO_VERSION: u16 = 5;
/// 宿主机仍接受的最低客户端版本。4→5 只在枚举末尾追加变体，版本 4 的客户端（手机端）照常可用；握手时宿主机回应客户端发来的版本。
pub const MIN_PROTO_VERSION: u16 = 4;
/// 单条 L3 消息上限。快照最大约为 `行数 × 列数 × 每格转义序列`，4 MiB 绰绰有余，同时限制恶意对端占用内存。
pub const MAX_MSG: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMsg {
    Hello { version: u16 },
    ListSessions,
    /// 按工具名启动新会话并自动挂接；`tool` 必须在 host 的工具注册表里。
    NewSession { tool: String, cwd: Option<String>, rows: u16, cols: u16 },
    Attach { session: u64, rows: u16, cols: u16 },
    Detach,
    /// 写入当前挂接会话的输入字节。
    Input(Vec<u8>),
    Resize { rows: u16, cols: u16 },
    Kill { session: u64 },
    ListTools,
    /// 列出宿主机配置的根目录下的 git 项目。
    ListProjects,
    /// 列目录。`project` 是 [`ProjectInfo::id`]，`path` 是相对项目根的路径（空串表示项目根）。
    ListDir { project: String, path: String },
    ReadFile { project: String, path: String },
    GitStatus { project: String },
    /// `path` 为空则看整个项目相对 HEAD 的改动。
    GitDiff { project: String, path: Option<String> },
    /// 在项目目录里启动工具并自动挂接。
    NewSessionInProject { tool: String, project: String, rows: u16, cols: u16 },
    /// （协议演进只在枚举末尾追加变体，已有变体的序号不变。）
    /// 覆盖写入一个已存在的 Markdown 文件。`base_rev` 是读取时拿到的 [`HostMsg::File::rev`]，
    /// 宿主机上的文件在此之后被改过就拒绝（错误信息以 `conflict` 开头），避免盖掉别处的改动。
    WriteFile { project: String, path: String, data: Vec<u8>, base_rev: String },
    /// 列出宿主机上正在运行、可以接管的 CLI 进程（协议版本 4 起）。
    ListExternal,
    /// 接管一个本机进程：结束它，再在宿主机的 PTY 里用该工具的 resume 命令继续同一个对话，并自动挂接。
    /// `pid` 与 `started` 必须取自 [`HostMsg::External`]；进程已不是当时那个（pid 被复用）则拒绝。
    /// 进程不处于空闲状态时需要 `force`。
    Takeover { pid: u32, started: i64, force: bool, rows: u16, cols: u16 },
    /// 列出宿主机上某个目录的子目录（只给名字，不给文件），用来选项目目录（协议版本 5 起）。
    /// `path` 为空表示用户主目录；否则必须是绝对路径。
    BrowseDir { path: String, show_hidden: bool },
    /// 把一个目录作为项目打开；`init_git` 为真且它还不是 git 仓库时先 `git init`。应答 `Opened` 再跟一条 `Projects`。
    OpenProject { path: String, init_git: bool },
    /// 从宿主机的已打开项目里移除（只是不再列出，不删任何文件）。应答 `Projects`。
    CloseProject { project: String },
    /// 在 `parent` 下新建一个子目录，应答对 `parent` 的 `Browse`（新目录已在其中）。
    CreateDir { parent: String, name: String },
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
    Hello { version: u16 },
    Sessions(Vec<SessionInfo>),
    Tools(Vec<String>),
    Attached { session: u64, rows: u16, cols: u16 },
    /// 整屏还原序列，客户端应直接写入终端（会重置屏幕状态）。
    Snapshot(Vec<u8>),
    Output(Vec<u8>),
    Exited { session: u64, code: Option<i32> },
    Detached,
    Error(String),
    Projects(Vec<ProjectInfo>),
    Dir { project: String, path: String, entries: Vec<DirEntry> },
    /// 文件内容。二进制文件只返回大小，`data` 为空；超过上限则截断。
    /// `rev` 是完整内容的 SHA-256（hex），用于之后写回时检测冲突；二进制或被截断时为空，此时不可写回。
    File { project: String, path: String, size: u64, truncated: bool, binary: bool, data: Vec<u8>, rev: String },
    GitStatus { project: String, text: String },
    GitDiff { project: String, path: Option<String>, text: String, truncated: bool },
    /// 写入成功，`rev` 是新内容的 SHA-256。
    Written { project: String, path: String, size: u64, rev: String },
    /// `ListExternal` 的应答（协议版本 4 起）。
    External(Vec<ExternalInfo>),
    /// `BrowseDir` / `CreateDir` 的应答（协议版本 5 起）。
    Browse(BrowseListing),
    /// `OpenProject` 成功：项目 ID（随后会跟一条 `Projects`）。
    Opened { project: String },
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
        Self { sc, buf: Vec::new() }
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
                    let msg = postcard::from_bytes(&self.buf[4..4 + len]).map_err(|e| anyhow!("decode: {e}"));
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
            ClientMsg::Hello { version: PROTO_VERSION },
            ClientMsg::NewSession { tool: "shell".into(), cwd: Some("/tmp".into()), rows: 24, cols: 80 },
            ClientMsg::Input(vec![0, 1, 2, 255]),
            ClientMsg::Resize { rows: 1, cols: 65535 },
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
    }

    #[test]
    fn garbage_does_not_decode_as_a_valid_message() {
        assert!(postcard::from_bytes::<ClientMsg>(&[0xff, 0xff, 0xff, 0xff]).is_err());
        assert!(postcard::from_bytes::<HostMsg>(&[]).is_err());
    }
}
