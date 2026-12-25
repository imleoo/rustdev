//! Windows 系统托盘：关窗后宿主机继续在后台跑，托盘图标是唯一的可见入口。
//!
//! 事件模型：托盘/菜单事件进 tray-icon 的全局通道，`App::ui` 每帧 drain；
//! `set_event_handler` 会在事件到来时请求重绘，点击响应毫秒级，1 秒重绘是兜底。
//! 创建必须在 winit 主线程（`App::new`）：Windows 上托盘窗口的消息由该线程的事件循环分发。

use anyhow::Result;
use std::sync::{Arc, Mutex, OnceLock};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder, TrayIconEvent};

pub enum TrayAction {
    Show,
    Quit,
}

pub enum TrayEvent {
    Icon(TrayIconEvent),
    Menu(MenuEvent),
}

static TRAY_EVENTS: OnceLock<Mutex<Vec<TrayEvent>>> = OnceLock::new();

fn events() -> &'static Mutex<Vec<TrayEvent>> {
    TRAY_EVENTS.get_or_init(|| Mutex::new(Vec::new()))
}

/// 注册托盘事件回调：事件先放入自有队列再请求重绘。
/// 不能用 muda 的 receiver 同时注册 set_event_handler——注册处理器后事件不会再进
/// receiver 通道，会被直接吞掉，菜单点击因此没有反应。
pub fn install_handlers(repaint: impl Fn() + Send + Sync + 'static) {
    let repaint = Arc::new(repaint);
    let r1 = repaint.clone();
    tray_icon::TrayIconEvent::set_event_handler(Some(move |ev| {
        events().lock().unwrap().push(TrayEvent::Icon(ev));
        r1();
    }));
    tray_icon::menu::MenuEvent::set_event_handler(Some(Arc::new(move |ev| {
        events().lock().unwrap().push(TrayEvent::Menu(ev));
        repaint();
    })));
}

#[cfg(test)]
pub fn push_event(ev: TrayEvent) {
    events().lock().unwrap().push(ev);
}

pub fn take_events() -> Vec<TrayEvent> {
    std::mem::take(&mut *events().lock().unwrap())
}

pub struct Tray {
    icon: TrayIcon,
    show_item: MenuItem,
    quit_item: MenuItem,
    id_show: MenuId,
    id_quit: MenuId,
}

pub fn build(tooltip: &str) -> Result<Tray> {
    let menu = Menu::new();
    let id_show = MenuId::new("show");
    let id_quit = MenuId::new("quit");
    let show_item = MenuItem::with_id(id_show.clone(), show_label(), true, None);
    menu.append(&show_item)?;
    menu.append(&PredefinedMenuItem::separator())?;
    let quit_item = MenuItem::with_id(id_quit.clone(), quit_label(), true, None);
    menu.append(&quit_item)?;
    let icon_data = tray_icon_data()?;
    // 托盘后端初始化失败时降级为无托盘模式，不影响宿主机主流程
    let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<TrayIcon> {
        Ok(TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(tooltip)
            .with_icon(tray_icon::Icon::from_rgba(
                icon_data.rgba,
                icon_data.width,
                icon_data.height,
            )?)
            .build()?)
    }));
    let icon = match built {
        Ok(Ok(icon)) => icon,
        Ok(Err(e)) => return Err(e),
        Err(_) => anyhow::bail!(
            "{}",
            rd_workbench::lang::t(
                "托盘初始化失败（缺少桌面托盘支持）",
                "Tray init failed (no desktop tray support)"
            )
        ),
    };
    Ok(Tray {
        icon,
        show_item,
        quit_item,
        id_show,
        id_quit,
    })
}

fn show_label() -> &'static str {
    rd_workbench::lang::t("打开界面", "Show window")
}

fn quit_label() -> &'static str {
    rd_workbench::lang::t("退出", "Quit")
}

impl Tray {
    /// 语言切换后重写菜单文字；提示文字由每帧的状态刷新负责。
    pub fn retitle(&self) {
        self.show_item.set_text(show_label());
        self.quit_item.set_text(quit_label());
    }

    pub fn set_tooltip(&self, tip: &str) -> Result<()> {
        // Linux 的 tray-icon GTK 后端不实现 tooltip；把状态写进第一个菜单项，至少菜单里能看到
        #[cfg(target_os = "linux")]
        self.show_item.set_text(rd_workbench::tf!(
            "打开界面（{tip}）",
            "Show window ({tip})"
        ));
        self.icon.set_tooltip(Some(tip))?;
        Ok(())
    }

    /// 菜单事件 → 动作；不认识的事件忽略。
    pub fn action_for(&self, ev: &MenuEvent) -> Option<TrayAction> {
        if ev.id == self.id_show {
            Some(TrayAction::Show)
        } else if ev.id == self.id_quit {
            Some(TrayAction::Quit)
        } else {
            None
        }
    }

    /// 显式移除图标，防止进程退出时的残影。
    pub fn hide(&mut self) {
        let _ = self.icon.set_visible(false);
    }
}

/// 托盘单击/双击都当作“打开界面”。
pub fn is_open_click(ev: &TrayIconEvent) -> bool {
    matches!(
        ev,
        TrayIconEvent::Click { .. } | TrayIconEvent::DoubleClick { .. }
    )
}

const TRAY_ICON_PNG: &[u8] = include_bytes!("../assets/tray-icon.png");
const APP_ICON_PNG: &[u8] = include_bytes!("../assets/app-icon.png");

/// 窗口 / Dock 应用图标（由 `scripts/macos/make-icon.py` 生成），避免 eframe 用自带默认图标覆盖 macOS Dock。
pub fn app_icon() -> eframe::egui::IconData {
    eframe::icon_data::from_png_bytes(APP_ICON_PNG)
        .expect("embedded app-icon.png must be valid PNG")
}

/// 64×64 托盘图标（由 `scripts/macos/make-icon.py` 生成，裁去四周多余留白）。
fn tray_icon_data() -> Result<eframe::egui::IconData> {
    eframe::icon_data::from_png_bytes(TRAY_ICON_PNG).map_err(|e| {
        anyhow::anyhow!(
            "{}",
            rd_workbench::tf!(
                "解析托盘图标失败：{e}",
                "Failed to decode the tray icon: {e}"
            )
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icons_decode_with_transparent_corners() {
        let tray = tray_icon_data().expect("tray icon decodes");
        assert_eq!((tray.width, tray.height), (64, 64));
        assert_eq!(tray.rgba.len(), 64 * 64 * 4);
        assert_eq!(tray.rgba[3], 0, "托盘图标圆角外透明");
        let mid = ((32 * 64) + 32) * 4;
        assert_eq!(tray.rgba[mid + 3], 255, "托盘图标中心不透明");

        let app = app_icon();
        assert_eq!((app.width, app.height), (256, 256));
        assert_eq!(app.rgba.len(), 256 * 256 * 4);
        assert_eq!(app.rgba[3], 0, "应用图标圆角外透明");
        let app_mid = ((128 * 256) + 128) * 4;
        assert_eq!(app.rgba[app_mid + 3], 255, "应用图标中心不透明");
    }
}
