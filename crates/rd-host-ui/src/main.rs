//! RustDev 宿主机的桌面界面：启动、配置，并显示设备码。

// Windows 发布版不弹黑色的控制台窗口（调试版保留，方便看日志）
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ai_panel;
mod app;
mod autostart;
mod cli_icon;
mod clone_dialog;
mod ended_ai;
mod file_dialog;
mod find_bar;
mod fonts;
mod git_view;
mod panes;
mod preview;
mod quota;
mod remote_ui;
mod reveal;
mod shell_panel;
mod sysnotify;
mod terminal;
mod theme;
mod tray;
mod tree_view;
mod update;
mod wake;
mod widgets;

use eframe::egui;

/// Linux：统一在 GTK 初始化前决定显示后端。XWayland 可用时强制走 X11（预览需要）；
/// 纯 Wayland 且没有 XWayland 时保留原生 Wayland 运行，但禁用内嵌预览并给出提示。
#[cfg(target_os = "linux")]
fn configure_linux_display() {
    let non_empty = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    if non_empty("WAYLAND_DISPLAY") {
        if non_empty("DISPLAY") {
            std::env::set_var("GDK_BACKEND", "x11");
            std::env::remove_var("WAYLAND_DISPLAY");
            std::env::remove_var("WAYLAND_SOCKET");
        } else {
            std::env::set_var("RD_PREVIEW_UNAVAILABLE", "1");
        }
    }
}

fn main() -> eframe::Result {
    // agy 的状态栏命令入口：不开窗口，只把额度写进配置目录
    if std::env::args().nth(1).as_deref() == Some("--agy-statusline") {
        std::process::exit(quota::agy_statusline_main(&rd_workbench::settings::dir()));
    }
    #[cfg(target_os = "linux")]
    {
        configure_linux_display();
        // 托盘菜单与内嵌 WebView 都依赖同一线程的 GTK，启动时先初始化一次。
        if let Err(e) = preview::ensure_gtk() {
            eprintln!("warning: {e}");
        }
    }
    // 单实例：宿主机已在后台跑（本地 IPC 可连）时，请它显示窗口后本进程退出
    if wake::wake_running_host() {
        return Ok(());
    }
    // 状态栏脚本里写死了程序路径：换过安装位置后指回现在这个
    if let Ok(exe) = std::env::current_exe() {
        quota::agy_bridge_refresh(&quota::agy_settings_path(), &quota::agy_script_path(), &exe);
    }
    // 从 Finder 启动时 PATH 很短，先补全，宿主机才找得到 claude、codex（Windows 的桌面程序继承的就是用户 PATH，不需要）
    #[cfg(unix)]
    rd_workbench::env_path::extend_from_login_shell();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .init();
    let viewport = egui::ViewportBuilder::default()
        .with_title("RustDev")
        .with_app_id("rustdev-host-ui")
        .with_icon(tray::app_icon())
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([320.0, 360.0]);
    #[cfg(target_os = "macos")]
    let viewport = viewport
        .with_fullsize_content_view(true)
        .with_titlebar_shown(false)
        .with_title_shown(false);
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let result = eframe::run_native(
        "RustDev Host",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    );
    if let Some(mut next) = update::RELAUNCH.lock().ok().and_then(|mut c| c.take()) {
        if let Err(e) = next.spawn() {
            eprintln!("warning: restart after update failed: {e}");
        }
    }
    result
}
