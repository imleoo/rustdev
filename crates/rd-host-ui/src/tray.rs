//! Windows 系统托盘：关窗后宿主机继续在后台跑，托盘图标是唯一的可见入口。
//!
//! 事件模型：托盘/菜单事件进 tray-icon 的全局通道，`App::ui` 每帧 drain；
//! `set_event_handler` 会在事件到来时请求重绘，点击响应毫秒级，1 秒重绘是兜底。
//! 创建必须在 winit 主线程（`App::new`）：Windows 上托盘窗口的消息由该线程的事件循环分发。

use anyhow::Result;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder, TrayIconEvent};

pub enum TrayAction {
    Show,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    id_show: MenuId,
    id_quit: MenuId,
}

pub fn build(tooltip: &str) -> Result<Tray> {
    let menu = Menu::new();
    let id_show = MenuId::new("show");
    let id_quit = MenuId::new("quit");
    menu.append(&MenuItem::with_id(id_show.clone(), "打开界面", true, None))?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&MenuItem::with_id(id_quit.clone(), "退出宿主机", true, None))?;
    let icon = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip(tooltip)
        .with_icon(tray_icon::Icon::from_rgba(icon_rgba(), ICON_SIZE as u32, ICON_SIZE as u32)?)
        .build()?;
    Ok(Tray { icon, id_show, id_quit })
}

impl Tray {
    pub fn set_tooltip(&self, tip: &str) -> Result<()> {
        self.icon.set_tooltip(Some(tip))?;
        Ok(())
    }

    /// 菜单事件 → 动作；不认识的事件忽略。
    pub fn action_for(&self, ev: &MenuEvent) -> Option<TrayAction> {
        if ev.id == &self.id_show {
            Some(TrayAction::Show)
        } else if ev.id == &self.id_quit {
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
    matches!(ev, TrayIconEvent::Click { .. } | TrayIconEvent::DoubleClick { .. })
}

const ICON_SIZE: usize = 32;

/// 32×32 品牌绿实心圆（直通 alpha，非预乘；主体全不透明，圆外全透明），不引入 image crate。
pub fn icon_rgba() -> Vec<u8> {
    let mut v = vec![0u8; ICON_SIZE * ICON_SIZE * 4];
    let c = (ICON_SIZE as f32 - 1.0) / 2.0;
    let r2 = c * c + 1.0; // 圆内（含边界）
    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let dx = x as f32 - c;
            let dy = y as f32 - c;
            if dx * dx + dy * dy <= r2 {
                let i = (y * ICON_SIZE + x) * 4;
                (v[i], v[i + 1], v[i + 2], v[i + 3]) = (60, 190, 100, 255); // 与界面状态绿一致
            }
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_rgba_is_a_green_disc() {
        let v = icon_rgba();
        assert_eq!(v.len(), ICON_SIZE * ICON_SIZE * 4);
        let px = |x: usize, y: usize| (v[(y * ICON_SIZE + x) * 4], v[(y * ICON_SIZE + x) * 4 + 3]);
        let (r, a) = px(16, 16);
        assert_eq!((r, a), (60, 255), "圆心不透明的品牌绿");
        let (_, a) = px(0, 0);
        assert_eq!(a, 0, "圆角外透明");
        assert!(v.iter().any(|&b| b != 0), "不能是全空图标");
    }
}
