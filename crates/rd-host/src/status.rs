//! 宿主机对外可观察的运行状态与可下发的命令。界面（rd-host-ui）订阅状态、下发命令；
//! 命令行版本不用它们，行为不变。

use std::collections::VecDeque;

/// 最多保留多少条事件。
pub const MAX_EVENTS: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkState {
    /// 正在连接 server
    Connecting,
    Connected,
    /// 连接失败或断开，`retry_secs` 秒后重试
    Offline {
        error: String,
        retry_secs: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountState {
    /// 还不知道（刚连上，等 server 应答）
    Unknown,
    /// 还没加入账号，应该有一个待认领的设备码
    NotJoined,
    /// 已加入；`contact` 是脱敏后的联系方式
    Joined { contact: String },
}

/// 等待手机认领的设备码。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeInfo {
    pub code: String,
    /// 过期时间，Unix 秒
    pub expires_unix: u64,
}

/// 等待宿主机确认的设备（推送/接管安全：新设备首次连宿主机时，宿主机侧确认再放行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingConfirm {
    /// 设备公钥指纹，与界面、日志里显示的一致。
    pub fingerprint: String,
    /// 发起确认的时刻，Unix 秒。
    pub since_unix: u64,
}

/// 当前连着的客户端。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveDevice {
    pub conn: u64,
    pub fingerprint: String,
    pub since_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventKind {
    LinkUp,
    LinkDown(String),
    CodeIssued,
    Joined(String),
    Left,
    DeviceConnected { fingerprint: String },
    DeviceDisconnected { fingerprint: String },
    DeviceRejected { fingerprint: String },
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub at_unix: u64,
    pub kind: EventKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostStatus {
    pub link: LinkState,
    pub account: AccountState,
    pub code: Option<CodeInfo>,
    pub devices: Vec<ActiveDevice>,
    /// 最近的事件，新的在后
    pub events: VecDeque<Event>,
    /// 本地「显示窗口」请求的累计次数（单实例唤醒：第二次启动 rd-host-ui 时经命名管道发来）。
    /// 不进手机协议，只给界面轮询比对。
    pub show_requests: u64,
    /// 等待宿主机确认的设备（新设备首次连时，宿主机侧确认再放行）。`None` 表示没有待确认。
    pub pending_confirm: Option<PendingConfirm>,
}

impl Default for HostStatus {
    fn default() -> Self {
        Self {
            link: LinkState::Connecting,
            account: AccountState::Unknown,
            code: None,
            devices: vec![],
            events: VecDeque::new(),
            show_requests: 0,
            pending_confirm: None,
        }
    }
}

impl HostStatus {
    pub fn push_event(&mut self, kind: EventKind) {
        if self.events.len() >= MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(Event {
            at_unix: now_unix(),
            kind,
        });
    }
}

/// 界面下发给宿主机的命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostCmd {
    /// 让本机退出当前账号（之后会自动申请新的设备码）
    LeaveAccount,
    /// 作废当前设备码并申请新的
    NewCode,
    /// 确认或拒绝一个待加入的设备（宿主机侧确认再放行，docs/Competitive-Roadmap.md 0.2.0 #10）。
    /// `allow` 为真放行该设备，为假拒绝并关闭它的连接。
    ConfirmDevice { fingerprint: String, allow: bool },
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
