//! RustDev 宿主机的桌面界面：启动、配置，并显示设备码。

// Windows 发布版不弹黑色的控制台窗口（调试版保留，方便看日志）
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod autostart;
mod ai_panel;
mod app;
mod fonts;
mod panes;
mod preview;
mod quota;
mod remote_ui;
mod terminal;
#[cfg(windows)]
mod tray;
mod wake;
mod widgets;

use eframe::egui;

fn main() -> eframe::Result {
    // agy 的状态栏命令入口：不开窗口，只把额度写进配置目录
    if std::env::args().nth(1).as_deref() == Some("--agy-statusline") {
        std::process::exit(quota::agy_statusline_main(&rd_workbench::settings::dir()));
    }
    // 单实例：宿主机已在后台跑（管道可连）时，请它显示窗口后本进程退出
    #[cfg(windows)]
    if wake::wake_running_host() {
        return Ok(());
    }
    // 从 Finder 启动时 PATH 很短，先补全，宿主机才找得到 claude、codex（Windows 的桌面程序继承的就是用户 PATH，不需要）
    #[cfg(unix)]
    rd_workbench::env_path::extend_from_login_shell();
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into())).init();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("RustDev 宿主机").with_inner_size([1280.0, 800.0]).with_min_inner_size([320.0, 360.0]),
        ..Default::default()
    };
    eframe::run_native("RustDev Host", options, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}
