//! 右栏的会话管理：选工具、在当前项目里新建会话、切换、关闭。
//! 会话在宿主机的 `SessionManager` 里，手机端的会话列表里同样看得到、也能挂接同一个会话。

use crate::{order_tools, term::TermCore, Notify};
use rd_core::proto::{ExternalInfo, ExternalStatus};
use rd_host::{
    handler,
    session::{Session, SessionInfo},
    HostState,
};
use std::{
    path::PathBuf,
    sync::{
        mpsc::{channel, Receiver},
        Arc,
    },
    time::{Duration, Instant},
};

/// 多久重新找一次别的终端里的 AI 工具（要跑 `ps` 与 `lsof`，不能太勤）。
const EXTERNAL_POLL: Duration = Duration::from_secs(5);

/// 接管前要让用户知道的风险。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Caveat {
    /// 原进程正在工作，现在结束会丢掉进行中的内容
    Busy,
    /// 无法判断原进程是否空闲
    StatusUnknown,
    /// 会话是按目录和启动时间推测的，可能不是用户正在用的那个
    Inferred,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Assess {
    /// 不能接管：没有可靠的会话映射（agy），或者还没有保存的会话（刚打开的 codex）
    Unavailable { no_mapping: bool },
    /// 可以接管。`caveats` 为空才是安全的；非空时必须让用户明确确认，接管会带 `force`
    Takeable { caveats: Vec<Caveat> },
}

/// 评估一个外部进程能不能接管、有什么风险。与 `External::take_over` 的拒绝规则一致。
pub fn assess(info: &ExternalInfo) -> Assess {
    if info.session_id.is_none() {
        return Assess::Unavailable { no_mapping: info.tool == "agy" };
    }
    let mut caveats = vec![];
    match info.status {
        ExternalStatus::Idle => {}
        ExternalStatus::Busy => caveats.push(Caveat::Busy),
        ExternalStatus::Unknown => caveats.push(Caveat::StatusUnknown),
    }
    if !info.confirmed {
        caveats.push(Caveat::Inferred);
    }
    Assess::Takeable { caveats }
}

pub struct Terminals {
    notify: Notify,
    /// 新建会话用的工具
    pub tool: String,
    /// 最近一次失败的原因（工具不存在、会话数到上限等）
    pub error: Option<String>,
    active: Option<TermCore>,
    externals: Vec<ExternalInfo>,
    ext_rx: Option<Receiver<Vec<ExternalInfo>>>,
    ext_at: Option<Instant>,
    take_rx: Option<Receiver<Result<Arc<Session>, String>>>,
    /// 正在接管的工具名（接管要等原进程退出，最多十几秒）
    pub taking: Option<String>,
}

impl Terminals {
    pub fn new(notify: Notify) -> Self {
        Self { notify, tool: String::new(), error: None, active: None, externals: vec![], ext_rx: None, ext_at: None, take_rx: None, taking: None }
    }

    /// 可选工具：AI 工具在前，shell 在最后。
    pub fn tool_names(host: &HostState) -> Vec<String> {
        order_tools(host.tools.names())
    }

    /// 没选过工具时默认第一个（有 AI 工具就是它）。
    pub fn ensure_tool(&mut self, host: &HostState) {
        let names = Self::tool_names(host);
        if !names.contains(&self.tool) {
            self.tool = names.into_iter().next().unwrap_or_default();
        }
    }

    pub fn sessions(host: &HostState) -> Vec<SessionInfo> {
        host.mgr.list()
    }

    /// 在 `cwd`（当前项目目录）里用当前工具新建会话并切过去。
    pub fn create(&mut self, host: &Arc<HostState>, cwd: Option<PathBuf>) {
        match handler::create_session(&host.mgr, &host.tools, &self.tool, cwd, 30, 100) {
            Ok(s) => self.attach(s.id, host),
            Err(e) => self.error = Some(e),
        }
    }

    pub fn attach(&mut self, id: u64, host: &HostState) {
        self.error = None;
        let Some(s) = host.mgr.get(id) else { return };
        match TermCore::attach(s, self.notify.clone()) {
            Ok(t) => self.active = Some(t),
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    /// 结束并移除会话。
    pub fn close(&mut self, id: u64, host: &HostState) {
        if self.active.as_ref().is_some_and(|t| t.session_id() == id) {
            self.active = None;
        }
        if let Some(s) = host.mgr.get(id) {
            let _ = s.kill();
        }
        host.mgr.remove(id);
    }

    /// 别的终端里正在运行的 AI 工具（不含宿主机自己会话里的）。
    pub fn externals(&self) -> &[ExternalInfo] {
        &self.externals
    }

    /// 直接设置外部进程列表，给界面测试用（真实运行时列表由 [`poll`](Self::poll) 刷新）。
    pub fn inject_externals(&mut self, list: Vec<ExternalInfo>) {
        self.externals = list;
        self.ext_at = Some(Instant::now());
    }

    /// 每帧调用：收后台结果；`visible` 为真（右栏正在显示）时才定期刷新外部进程列表。
    pub fn poll(&mut self, host: Option<&Arc<HostState>>, visible: bool) {
        let Some(host) = host else {
            self.externals.clear();
            self.ext_rx = None;
            self.take_rx = None;
            self.taking = None;
            return;
        };
        if let Some(rx) = &self.ext_rx {
            if let Ok(list) = rx.try_recv() {
                self.externals = list;
                self.ext_rx = None;
            }
        }
        if visible && self.ext_rx.is_none() && self.ext_at.is_none_or(|t| t.elapsed() >= EXTERNAL_POLL) {
            self.ext_at = Some(Instant::now());
            let (tx, rx) = channel();
            let (h, notify) = (host.clone(), self.notify.clone());
            std::thread::spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    let ttys = h.mgr.ttys();
                    let _ = tx.send(rt.block_on(h.external.list_excluding(&h.tools, &ttys)));
                }
                notify();
            });
            self.ext_rx = Some(rx);
        }
        if let Some(rx) = &self.take_rx {
            if let Ok(res) = rx.try_recv() {
                self.take_rx = None;
                self.taking = None;
                self.ext_at = None; // 原进程没了，马上刷新列表
                match res {
                    Ok(s) => self.attach(s.id, host),
                    Err(e) => self.error = Some(e),
                }
            }
        }
    }

    /// 接管：结束原进程，在宿主机的 PTY 里 resume 同一个会话。`force` 由界面在用户看过风险并确认后才传真。
    /// 后台执行，结果在 [`poll`](Self::poll) 里收；成功后自动切到新会话。
    pub fn take_over(&mut self, host: &Arc<HostState>, info: &ExternalInfo, force: bool) {
        if self.take_rx.is_some() {
            return;
        }
        self.error = None;
        let (tx, rx) = channel();
        let (h, notify, (pid, started)) = (host.clone(), self.notify.clone(), (info.pid, info.started));
        std::thread::spawn(move || {
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                let _ = tx.send(rt.block_on(h.external.take_over(&h.mgr, &h.tools, pid, started, force, 30, 100)));
            }
            notify();
        });
        self.take_rx = Some(rx);
        self.taking = Some(info.tool.clone());
    }

    /// 宿主机停止、或当前会话被别处移除后，丢掉挂接。
    pub fn sync(&mut self, host: Option<&HostState>) {
        let gone = match (&self.active, host) {
            (Some(_), None) => true,
            (Some(t), Some(h)) => h.mgr.get(t.session_id()).is_none(),
            _ => false,
        };
        if gone {
            self.active = None;
        }
    }

    pub fn active(&mut self) -> Option<&mut TermCore> {
        self.active.as_mut()
    }

    pub fn active_id(&self) -> Option<u64> {
        self.active.as_ref().map(|t| t.session_id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use rd_core::noise::Identity;
    #[cfg(unix)]
    use rd_host::{
        config::{Tool, ToolRegistry},
        external::{External, ProcInfo, System},
    };
    #[cfg(unix)]
    use std::{collections::HashMap, sync::Mutex};

    const SID: &str = "11111111-2222-3333-4444-555555555555";

    fn info(tool: &str, session: Option<&str>, confirmed: bool, status: ExternalStatus) -> ExternalInfo {
        ExternalInfo { pid: 1, started: 1, tool: tool.into(), cwd: "/x".into(), session_id: session.map(str::to_string), confirmed, status, tty: "ttys001".into() }
    }

    #[test]
    fn assess_matches_what_the_host_would_refuse() {
        assert_eq!(assess(&info("claude", Some(SID), true, ExternalStatus::Idle)), Assess::Takeable { caveats: vec![] });
        assert_eq!(assess(&info("claude", Some(SID), true, ExternalStatus::Busy)), Assess::Takeable { caveats: vec![Caveat::Busy] });
        assert_eq!(assess(&info("codebuddy", Some(SID), true, ExternalStatus::Unknown)), Assess::Takeable { caveats: vec![Caveat::StatusUnknown] });
        assert_eq!(assess(&info("codex", Some(SID), false, ExternalStatus::Unknown)), Assess::Takeable { caveats: vec![Caveat::StatusUnknown, Caveat::Inferred] });
        assert_eq!(assess(&info("agy", None, false, ExternalStatus::Unknown)), Assess::Unavailable { no_mapping: true });
        assert_eq!(assess(&info("codex", None, false, ExternalStatus::Unknown)), Assess::Unavailable { no_mapping: false });
    }

    /// 假进程表：一个在别的终端里的 claude；收到 SIGTERM 就消失。
    #[cfg(unix)]
    struct Sys(Mutex<Vec<ProcInfo>>);
    #[cfg(unix)]
    impl System for Sys {
        fn processes(&self) -> Vec<ProcInfo> {
            self.0.lock().unwrap().clone()
        }
        fn process(&self, pid: u32) -> Option<ProcInfo> {
            self.0.lock().unwrap().iter().find(|p| p.pid == pid).cloned()
        }
        fn terminate(&self, pid: u32, _started: i64) -> std::io::Result<()> {
            self.0.lock().unwrap().retain(|p| p.pid != pid);
            Ok(())
        }
    }

    #[cfg(unix)]
    fn wait<T>(mut f: impl FnMut() -> Option<T>) -> T {
        for _ in 0..400 {
            if let Some(v) = f() {
                return v;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("等待超时");
    }

    #[cfg(unix)]
    #[test]
    fn external_tools_are_listed_in_the_background_and_taken_over_into_a_new_session() {
        let dir = std::env::temp_dir().join(format!("rd-term-ext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("100.json"), serde_json::json!({"pid": 100, "sessionId": SID, "cwd": dir.to_string_lossy(), "startedAt": 1_000_000_000_000_i64, "kind": "interactive", "status": "idle"}).to_string()).unwrap();
        let sys = Arc::new(Sys(Mutex::new(vec![ProcInfo { pid: 100, started: 1_000_000_000, tty: "ttys099".into(), argv0: "claude".into(), args: vec![] }])));
        let tool = Tool { program: "sh".into(), args: vec!["-c".into(), "echo RESUMED \"$@\"; exec cat".into(), "sh".into()], env: HashMap::new() };
        let tools = Arc::new(ToolRegistry::from_tools([("claude".to_string(), tool)]));
        let host = HostState::new(Arc::new(Identity::generate().unwrap()), tools, vec![]).with_external(External::new(sys.clone(), Some(dir.clone()), Duration::from_secs(2)));

        let mut t = Terminals::new(Arc::new(|| {}));
        t.poll(Some(&host), false);
        std::thread::sleep(Duration::from_millis(100));
        t.poll(Some(&host), false);
        assert!(t.externals().is_empty(), "右栏不可见时不去扫描");
        let list = wait(|| {
            t.poll(Some(&host), true);
            (!t.externals().is_empty()).then(|| t.externals().to_vec())
        });
        assert_eq!((list[0].tool.as_str(), list[0].session_id.as_deref(), assess(&list[0])), ("claude", Some(SID), Assess::Takeable { caveats: vec![] }));

        t.take_over(&host, &list[0], false);
        assert_eq!(t.taking.as_deref(), Some("claude"));
        wait(|| {
            t.poll(Some(&host), true);
            t.active_id()
        });
        assert!(t.taking.is_none() && t.error.is_none(), "{:?}", t.error);
        assert_eq!(host.mgr.list().len(), 1, "接管后宿主机里多了一个会话，手机也能看到");
        // 原进程已被结束；下一轮扫描列表为空
        t.ext_at = None;
        wait(|| {
            t.poll(Some(&host), true);
            t.externals().is_empty().then_some(())
        });
        // 宿主机停止后清空
        t.poll(None, true);
        assert!(t.externals().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_takeover_surfaces_the_reason_and_leaves_the_process_alone() {
        let dir = std::env::temp_dir().join(format!("rd-term-ext2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("100.json"), serde_json::json!({"pid": 100, "sessionId": SID, "cwd": dir.to_string_lossy(), "startedAt": 1_000_000_000_000_i64, "kind": "interactive", "status": "busy"}).to_string()).unwrap();
        let sys = Arc::new(Sys(Mutex::new(vec![ProcInfo { pid: 100, started: 1_000_000_000, tty: "ttys099".into(), argv0: "claude".into(), args: vec![] }])));
        let tools = Arc::new(ToolRegistry::from_tools([("claude".to_string(), Tool { program: "sh".into(), args: vec![], env: HashMap::new() })]));
        let host = HostState::new(Arc::new(Identity::generate().unwrap()), tools, vec![]).with_external(External::new(sys.clone(), Some(dir.clone()), Duration::from_secs(1)));
        let mut t = Terminals::new(Arc::new(|| {}));
        let list = wait(|| {
            t.poll(Some(&host), true);
            (!t.externals().is_empty()).then(|| t.externals().to_vec())
        });
        assert_eq!(assess(&list[0]), Assess::Takeable { caveats: vec![Caveat::Busy] });
        t.take_over(&host, &list[0], false); // 没带 force：忙的进程被拒绝
        wait(|| {
            t.poll(Some(&host), true);
            t.error.clone()
        });
        assert!(t.error.as_deref().unwrap().starts_with("busy"), "{:?}", t.error);
        assert_eq!(sys.0.lock().unwrap().len(), 1, "原进程还在");
        assert!(host.mgr.list().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
