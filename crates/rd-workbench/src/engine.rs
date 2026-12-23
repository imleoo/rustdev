//! 在界面进程里启动与停止宿主机。
//!
//! 每次启动都用一个独立的 tokio 运行时：停止时把运行时整个关掉，所有连接任务一起结束，
//! 不会留下还在跑的后台任务。

use crate::settings::{self, Settings};
use anyhow::{Context, Result};
use rd_host::{
    config::ToolRegistry, projects::ProjectRegistry, run_forever, status::HostStatus, HostState,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::runtime::Runtime;

pub struct Running {
    rt: Runtime,
    pub state: Arc<HostState>,
    _key_lock: rd_host::HostKeyLock,
}

impl Running {
    /// 按配置启动。失败（密钥读不了、目录不可写等）直接返回错误。
    pub fn start(
        dir: &Path,
        s: &Settings,
        projects: Arc<ProjectRegistry>,
        on_change: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        std::fs::create_dir_all(dir)
            .with_context(|| crate::tf!("创建 {} 失败", "failed to create {}", dir.display()))?;
        let (id, key_lock) = rd_host::load_host_identity(&settings::key_path(dir))?;
        let tools = Arc::new(ToolRegistry::builtin());
        let state = HostState::new(Arc::new(id), tools, projects)
            .with_device_name(&s.device_name)
            // 界面版宿主机：同账号的设备直接连接，不弹确认框
            .with_auto_confirm(true)
            .with_confirmed_store(rd_host::confirmed_store_path(&settings::key_path(dir)));
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("rd-host")
            .build()
            .context(crate::lang::t(
                "创建运行时失败",
                "failed to create the runtime",
            ))?;
        let mut rx = state.subscribe();
        rt.spawn(async move {
            // 状态一变就通知界面重绘
            while rx.changed().await.is_ok() {
                on_change();
            }
        });
        {
            let _guard = rt.enter();
            rd_host::local::spawn_default(state.mgr.clone(), state.tools.clone());
        }
        rt.spawn(run_forever(s.server.clone(), s.pin_bytes(), state.clone()));
        Ok(Self {
            rt,
            state,
            _key_lock: key_lock,
        })
    }

    pub fn status(&self) -> HostStatus {
        self.state.status()
    }

    /// 正在占用宿主机的会话数：停止、重启会打断的东西。不只是首进程还在跑的会话——首进程已退出而组里还有后代的、
    /// 以及已经拿到创建许可还没建成的（接管结束了原进程、新会话还没登记）都算，否则这时点“重试”不经确认就关掉宿主机，
    /// 原进程没了、新会话也没启动起来。
    pub fn running_sessions(&self) -> usize {
        self.state.mgr.active_count()
    }

    /// 全部会话（含手机创建的、已退出的），供界面显示。
    pub fn sessions(&self) -> Vec<rd_host::session::SessionInfo> {
        self.state.mgr.list()
    }

    /// 结束一个会话；是否真的结束以会话状态为准，失败原因留给终止流程报告。
    pub fn kill_session(&self, id: u64) {
        if let Some(s) = self.state.mgr.get(id) {
            let _ = s.kill();
        }
    }

    /// 创建会话：ConPTY 创建与读线程都在运行时里做，不占 UI 线程；结果经 `on_done` 送回 UI。
    /// 行列取手机端常规值，客户端挂接时会按需 resize。
    pub fn create_session(
        &self,
        tool: String,
        cwd: Option<PathBuf>,
        on_done: impl FnOnce(anyhow::Result<u64>) + Send + 'static,
    ) {
        let (mgr, tools) = (self.state.mgr.clone(), self.state.tools.clone());
        self.rt.spawn(async move {
            let r = rd_host::handler::create_session(&mgr, &tools, &tool, cwd, 24, 100)
                .map(|s| s.id)
                .map_err(anyhow::Error::msg);
            on_done(r);
        });
    }

    /// 结束所有会话并关闭运行时。返回**没能结束**的会话数（信号发不出去、强杀后进程组仍有成员、
    /// 在途创建等不到）——调用方要告诉用户：界面马上就丢掉宿主机，这些进程可能还留在系统里。
    pub fn stop(self) -> usize {
        // 一起发结束信号并等它们退出；忽略 SIGHUP 的程序由超时后的强制结束兜底，不会留下孤儿进程
        let left = self.state.mgr.shutdown(std::time::Duration::from_secs(1));
        self.rt.shutdown_background();
        left
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workbench_host_admits_account_devices_without_confirmation() {
        let dir = std::env::temp_dir().join(format!("rd-engine-auto-{}", std::process::id()));
        let s = Settings {
            server: "ws://127.0.0.1:9/ws".into(),
            ..Default::default()
        };
        let projects = ProjectRegistry::new();
        let r = Running::start(&dir, &s, projects, || {}).unwrap();
        assert!(r.state.auto_confirm());
        r.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
