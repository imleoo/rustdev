//! 在界面进程里启动与停止宿主机。
//!
//! 每次启动都用一个独立的 tokio 运行时：停止时把运行时整个关掉，所有连接任务一起结束，
//! 不会留下还在跑的后台任务。

use crate::settings::{self, Settings};
use anyhow::{Context, Result};
use rd_core::noise::Identity;
use rd_host::{config::ToolRegistry, run_forever, status::HostStatus, HostState};
use std::{path::Path, sync::Arc};
use tokio::runtime::Runtime;

pub struct Running {
    rt: Runtime,
    pub state: Arc<HostState>,
}

impl Running {
    /// 按配置启动。失败（密钥读不了、目录不可写等）直接返回错误。
    pub fn start(dir: &Path, s: &Settings, on_change: impl Fn() + Send + 'static) -> Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("创建 {} 失败", dir.display()))?;
        let id = Arc::new(Identity::load_or_create(&settings::key_path(dir)).context("读取宿主机密钥失败")?);
        let tools = Arc::new(ToolRegistry::builtin());
        println!("tools: {}", tools.names().join(", "));
        let state = HostState::new(id, tools, s.effective_roots()).with_device_name(&s.device_name);
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().thread_name("rd-host").build().context("创建运行时失败")?;
        let mut rx = state.subscribe();
        rt.spawn(async move {
            // 状态一变就通知界面重绘
            while rx.changed().await.is_ok() {
                on_change();
            }
        });
        #[cfg(unix)]
        {
            let _guard = rt.enter();
            rd_host::local::spawn_default(state.mgr.clone(), state.tools.clone());
        }
        rt.spawn(run_forever(s.server.clone(), s.pin_bytes(), state.clone()));
        Ok(Self { rt, state })
    }

    pub fn status(&self) -> HostStatus {
        self.state.status()
    }

    /// 还在运行的会话数。
    pub fn running_sessions(&self) -> usize {
        self.state.mgr.list().iter().filter(|s| s.running).count()
    }

    /// 结束所有会话并关闭运行时。
    pub fn stop(self) {
        for info in self.state.mgr.list() {
            if let Some(s) = self.state.mgr.get(info.id) {
                let _ = s.kill();
            }
            self.state.mgr.remove(info.id);
        }
        self.rt.shutdown_background();
    }
}
