//! 手机 App 与宿主机之间的桥接 API。Dart 持有 [`RdClient`]，收到的宿主机消息以 `Stream<HostEvent>` 形式流出。

use crate::frb_generated::StreamSink;
use anyhow::{anyhow, Context, Result};
use flutter_rust_bridge::frb;
use rd_core::{
    client::connect_host,
    noise::Identity,
    proto::{ClientMsg, HostMsg, MsgConn, SessionInfo as WireSessionInfo},
};
use std::{path::Path, sync::{Mutex, OnceLock}};
use tokio::{
    runtime::Runtime,
    sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender},
};

/// 桥接层自己的 tokio 运行时：不依赖 frb 的异步执行器是否带 reactor。
pub(crate) fn rt() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("build tokio runtime")
    })
}

/// 读取本机身份，不存在则生成并保存；返回公钥（hex），用于在宿主机上配对。
#[frb(sync)]
pub fn load_or_create_identity(key_path: String) -> Result<String> {
    Ok(Identity::load_or_create(Path::new(&key_path))?.public_hex())
}

pub struct ConnectParams {
    /// `ws://` 或 `wss://`
    pub server_url: String,
    /// 宿主机公钥（64 位 hex）
    pub host_public_hex: String,
    /// 钉扎 server 公钥（64 位 hex），为空则不钉扎
    pub server_pin_hex: Option<String>,
    /// 本机密钥文件路径
    pub key_path: String,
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
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<i64>,
}

#[derive(Debug, Clone)]
pub enum HostEvent {
    Sessions { list: Vec<SessionInfo> },
    Tools { names: Vec<String> },
    Attached { session: i64, rows: u16, cols: u16 },
    /// 整屏还原序列，直接写入终端（会重置屏幕状态）
    Snapshot { data: Vec<u8> },
    Output { data: Vec<u8> },
    Exited { session: i64, code: Option<i32> },
    Detached,
    Error { message: String },
    Projects { list: Vec<ProjectInfo> },
    Dir { project: String, path: String, entries: Vec<DirEntry> },
    /// 二进制文件只有大小，`data` 为空；过大的文件被截断
    File { project: String, path: String, size: u64, truncated: bool, binary: bool, data: Vec<u8>, rev: String },
    /// 保存成功；`rev` 是新内容的版本号，下次保存要带上
    Written { project: String, path: String, size: u64, rev: String },
    GitStatus { project: String, text: String },
    GitDiff { project: String, path: Option<String>, text: String, truncated: bool },
    /// 连接已结束（对端关闭、网络错误或本端 close）。Dart 侧据此决定是否重连。
    Closed { reason: String },
}

fn to_event(m: HostMsg) -> Option<HostEvent> {
    Some(match m {
        HostMsg::Hello { .. } => return None,
        HostMsg::Sessions(l) => HostEvent::Sessions { list: l.into_iter().map(Into::into).collect() },
        HostMsg::Tools(names) => HostEvent::Tools { names },
        HostMsg::Attached { session, rows, cols } => HostEvent::Attached { session: session as i64, rows, cols },
        HostMsg::Snapshot(data) => HostEvent::Snapshot { data },
        HostMsg::Output(data) => HostEvent::Output { data },
        HostMsg::Exited { session, code } => HostEvent::Exited { session: session as i64, code },
        HostMsg::Detached => HostEvent::Detached,
        HostMsg::Error(message) => HostEvent::Error { message },
        // 只出现在配对连接上，由 `pair_host` 处理，事件流里不需要
        HostMsg::Paired => return None,
        HostMsg::Projects(l) => HostEvent::Projects { list: l.into_iter().map(Into::into).collect() },
        HostMsg::Dir { project, path, entries } => HostEvent::Dir {
            project,
            path,
            entries: entries.into_iter().map(|e| DirEntry { name: e.name, is_dir: e.is_dir, size: e.size, modified: e.modified }).collect(),
        },
        HostMsg::File { project, path, size, truncated, binary, data, rev } => HostEvent::File { project, path, size, truncated, binary, data, rev },
        HostMsg::Written { project, path, size, rev } => HostEvent::Written { project, path, size, rev },
        HostMsg::GitStatus { project, text } => HostEvent::GitStatus { project, text },
        HostMsg::GitDiff { project, path, text, truncated } => HostEvent::GitDiff { project, path, text, truncated },
    })
}

/// 配对：在宿主机打开的配对窗口内，凭一次性令牌把本设备加入宿主机白名单。
/// 成功后用 [`RdClient::connect`] 正常连接。
pub async fn pair_host(params: ConnectParams, token_hex: String, device_name: String) -> Result<()> {
    let host_pub = decode_key("host public key", &params.host_public_hex)?;
    let pin = params.server_pin_hex.as_deref().filter(|s| !s.trim().is_empty()).map(|s| decode_key("server pin", s)).transpose()?;
    let token = hex::decode(token_hex.trim()).context("pairing token is not valid hex")?;
    if token.len() != 16 {
        return Err(anyhow!("pairing token must be 16 bytes (32 hex chars), got {}", token.len()));
    }
    let id = Identity::load_or_create(Path::new(&params.key_path))?;
    let url = params.server_url;
    rt().spawn(async move { rd_core::client::pair_host(&url, &id, &host_pub, pin.as_deref(), &token, &device_name).await })
        .await
        .map_err(|e| anyhow!("pair task failed: {e}"))?
}

/// 宿主机打印的配对链接：`rustdev://pair?server=…&host=…&token=…[&pin=…]`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingLink {
    pub server_url: String,
    pub host_public_hex: String,
    pub token_hex: String,
    pub server_pin_hex: Option<String>,
}

fn pct_decode(s: &str) -> Result<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = s.get(i + 1..i + 3).ok_or_else(|| anyhow!("truncated % escape"))?;
            out.push(u8::from_str_radix(h, 16).map_err(|_| anyhow!("bad % escape"))?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| anyhow!("not valid UTF-8"))
}

/// 解析并校验配对链接。长度与进制都在这里查，调用方拿到的一定是格式正确的值。
#[frb(sync)]
pub fn parse_pairing_link(link: String) -> Result<PairingLink> {
    let rest = link.trim().strip_prefix("rustdev://pair?").ok_or_else(|| anyhow!("not a rustdev pairing link"))?;
    let (mut server, mut host, mut token, mut pin) = (None, None, None, None);
    for kv in rest.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = kv.split_once('=').ok_or_else(|| anyhow!("malformed parameter"))?;
        let v = pct_decode(v)?;
        match k {
            "server" => server = Some(v),
            "host" => host = Some(v),
            "token" => token = Some(v),
            "pin" => pin = Some(v),
            _ => {} // 忽略未知参数，便于以后扩展
        }
    }
    let server_url = server.ok_or_else(|| anyhow!("missing server"))?;
    if !(server_url.starts_with("ws://") || server_url.starts_with("wss://")) {
        return Err(anyhow!("server must start with ws:// or wss://"));
    }
    let host_public_hex = host.ok_or_else(|| anyhow!("missing host"))?;
    decode_key("host", &host_public_hex)?;
    let token_hex = token.ok_or_else(|| anyhow!("missing token"))?;
    if hex::decode(&token_hex).map(|t| t.len()).unwrap_or(0) != 16 {
        return Err(anyhow!("token must be 32 hex chars"));
    }
    if let Some(p) = &pin {
        decode_key("pin", p)?;
    }
    Ok(PairingLink { server_url, host_public_hex, token_hex, server_pin_hex: pin })
}

enum Cmd {
    Msg(ClientMsg),
    Close,
}

#[frb(opaque)]
pub struct RdClient {
    tx: UnboundedSender<Cmd>,
    /// 已握手的连接与命令队列，等 Dart 取走事件流时才开始收发；在此之前发出的命令会排队，不会丢。
    pending: Mutex<Option<(MsgConn, UnboundedReceiver<Cmd>)>>,
}

fn decode_key(label: &str, hex_str: &str) -> Result<Vec<u8>> {
    let v = hex::decode(hex_str.trim()).with_context(|| format!("{label} is not valid hex"))?;
    if v.len() != 32 {
        return Err(anyhow!("{label} must be 32 bytes (64 hex chars), got {}", v.len()));
    }
    Ok(v)
}

impl RdClient {
    /// 连接宿主机并完成端到端握手。失败（网络、认证、宿主机拒绝）直接返回错误。
    /// 成功后调用 [`RdClient::events`] 取事件流。
    pub async fn connect(params: ConnectParams) -> Result<RdClient> {
        let host_pub = decode_key("host public key", &params.host_public_hex)?;
        let pin = params.server_pin_hex.as_deref().filter(|s| !s.trim().is_empty()).map(|s| decode_key("server pin", s)).transpose()?;
        let id = Identity::load_or_create(Path::new(&params.key_path))?;
        let url = params.server_url;

        let conn = rt()
            .spawn(async move { connect_host(&url, &id, &host_pub, pin.as_deref()).await })
            .await
            .map_err(|e| anyhow!("connect task failed: {e}"))??;

        let (tx, rx) = unbounded_channel();
        Ok(RdClient { tx, pending: Mutex::new(Some((conn, rx))) })
    }

    /// 取宿主机事件流，只能调用一次。流以 `Closed` 事件结束，Dart 侧据此决定是否重连。
    pub fn events(&self, sink: StreamSink<HostEvent>) -> Result<()> {
        let (conn, rx) = self.pending.lock().unwrap().take().ok_or_else(|| anyhow!("events() was already called"))?;
        rt().spawn(run(conn, rx, sink));
        Ok(())
    }

    fn send(&self, m: ClientMsg) -> Result<()> {
        self.tx.send(Cmd::Msg(m)).map_err(|_| anyhow!("connection is closed"))
    }

    #[frb(sync)]
    pub fn list_tools(&self) -> Result<()> {
        self.send(ClientMsg::ListTools)
    }

    #[frb(sync)]
    pub fn list_sessions(&self) -> Result<()> {
        self.send(ClientMsg::ListSessions)
    }

    #[frb(sync)]
    pub fn new_session(&self, tool: String, cwd: Option<String>, rows: u16, cols: u16) -> Result<()> {
        self.send(ClientMsg::NewSession { tool, cwd, rows, cols })
    }

    #[frb(sync)]
    pub fn attach(&self, session: i64, rows: u16, cols: u16) -> Result<()> {
        self.send(ClientMsg::Attach { session: session as u64, rows, cols })
    }

    #[frb(sync)]
    pub fn detach(&self) -> Result<()> {
        self.send(ClientMsg::Detach)
    }

    #[frb(sync)]
    pub fn input(&self, data: Vec<u8>) -> Result<()> {
        self.send(ClientMsg::Input(data))
    }

    #[frb(sync)]
    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        self.send(ClientMsg::Resize { rows, cols })
    }

    #[frb(sync)]
    pub fn kill(&self, session: i64) -> Result<()> {
        self.send(ClientMsg::Kill { session: session as u64 })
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

    /// 覆盖保存一个已存在的 Markdown 文件。`base_rev` 取自读取时的 `HostEvent::File.rev`；
    /// 宿主机上的文件之后被改过会返回以 `conflict` 开头的错误。
    #[frb(sync)]
    pub fn write_file(&self, project: String, path: String, data: Vec<u8>, base_rev: String) -> Result<()> {
        self.send(ClientMsg::WriteFile { project, path, data, base_rev })
    }

    #[frb(sync)]
    pub fn git_status(&self, project: String) -> Result<()> {
        self.send(ClientMsg::GitStatus { project })
    }

    /// `path` 为空则看整个项目相对 HEAD 的改动
    #[frb(sync)]
    pub fn git_diff(&self, project: String, path: Option<String>) -> Result<()> {
        self.send(ClientMsg::GitDiff { project, path })
    }

    /// 在项目目录里启动工具并自动挂接
    #[frb(sync)]
    pub fn new_session_in_project(&self, tool: String, project: String, rows: u16, cols: u16) -> Result<()> {
        self.send(ClientMsg::NewSessionInProject { tool, project, rows, cols })
    }

    /// 主动关闭连接。会话在宿主机上继续运行。
    #[frb(sync)]
    pub fn close(&self) {
        let _ = self.tx.send(Cmd::Close);
    }
}

/// 同时处理 Dart 发来的指令与宿主机的消息。`MsgConn::recv` 取消安全，可以放进 select。
async fn run(mut conn: MsgConn, mut cmds: UnboundedReceiver<Cmd>, events: StreamSink<HostEvent>) {
    let reason = loop {
        tokio::select! {
            cmd = cmds.recv() => match cmd {
                Some(Cmd::Msg(m)) => {
                    if let Err(e) = conn.send(&m).await {
                        break format!("send failed: {e:#}");
                    }
                }
                Some(Cmd::Close) | None => break "closed by app".to_string(),
            },
            msg = conn.recv::<HostMsg>() => match msg {
                Ok(m) => {
                    if let Some(ev) = to_event(m) {
                        if events.add(ev).is_err() {
                            break "event stream was closed".to_string();
                        }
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

    const HOST: &str = "16ab20517a5210c7d77080354978eb9cd6523ffdf818c424ada287af33cb1209";
    const PIN: &str = "a2de5d8ba3011054400e115038549c212266daf0a4a17b735978a7afebe29101";
    const TOKEN: &str = "00112233445566778899aabbccddeeff";

    fn link(server: &str, extra: &str) -> String {
        format!("rustdev://pair?server={server}&host={HOST}&token={TOKEN}{extra}")
    }

    #[test]
    fn parses_a_valid_link_with_percent_encoding() {
        let l = parse_pairing_link(link("wss%3A%2F%2Fexample.com%2Frustdev%2Fws", &format!("&pin={PIN}"))).unwrap();
        assert_eq!(l.server_url, "wss://example.com/rustdev/ws");
        assert_eq!((l.host_public_hex.as_str(), l.token_hex.as_str()), (HOST, TOKEN));
        assert_eq!(l.server_pin_hex.as_deref(), Some(PIN));
        // pin 可省略；多余空白与未知参数不影响
        let l = parse_pairing_link(format!("  {}&future=1 \n", link("ws%3A%2F%2F127.0.0.1%3A18443%2Fws", ""))).unwrap();
        assert_eq!(l.server_pin_hex, None);
    }

    #[test]
    fn rejects_malformed_links() {
        for bad in [
            "https://example.com".to_string(),
            "rustdev://pair?".to_string(),
            link("http%3A%2F%2Fexample.com", ""),                      // 不是 ws/wss
            format!("rustdev://pair?server=ws%3A%2F%2Fa&host=zz&token={TOKEN}"),   // host 不是 hex
            format!("rustdev://pair?server=ws%3A%2F%2Fa&host={HOST}&token=abcd"),  // 令牌太短
            format!("rustdev://pair?server=ws%3A%2F%2Fa&host={HOST}"),             // 缺令牌
            link("ws%3A%2F%2Fa", "&pin=1234"),                          // pin 太短
            link("ws%3A%2F%2Fa%", ""),                                  // 截断的转义
        ] {
            assert!(parse_pairing_link(bad.clone()).is_err(), "应拒绝：{bad}");
        }
    }
}
