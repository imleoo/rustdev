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
    show_item: MenuItem,
    id_show: MenuId,
    id_quit: MenuId,
}

/// Linux 的 libappindicator-sys 在找不到动态库时会直接 panic；先探测再创建，缺库时降级。
#[cfg(target_os = "linux")]
fn linux_appindicator_available() -> bool {
    const LIBS: &[&str] = &["libayatana-appindicator3.so.1", "libappindicator3.so.1"];
    if let Ok(o) = std::process::Command::new("ldconfig").arg("-p").output().or_else(|_| std::process::Command::new("/sbin/ldconfig").arg("-p").output()) {
        let text = String::from_utf8_lossy(&o.stdout);
        if LIBS.iter().any(|l| text.contains(l)) {
            return true;
        }
    }
    let dirs = ["/usr/lib", "/usr/lib64", "/usr/local/lib", "/usr/lib/x86_64-linux-gnu", "/usr/lib/aarch64-linux-gnu", "/lib/x86_64-linux-gnu", "/lib/aarch64-linux-gnu"];
    dirs.iter().any(|d| LIBS.iter().any(|l| std::path::Path::new(d).join(l).is_file()))
}

pub fn build(tooltip: &str) -> Result<Tray> {
    #[cfg(target_os = "linux")]
    if !linux_appindicator_available() {
        anyhow::bail!("缺少 libayatana-appindicator3 或 libappindicator3，托盘不可用");
    }
    let menu = Menu::new();
    let id_show = MenuId::new("show");
    let id_quit = MenuId::new("quit");
    let show_item = MenuItem::with_id(id_show.clone(), "打开界面", true, None);
    menu.append(&show_item)?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&MenuItem::with_id(id_quit.clone(), "退出宿主机", true, None))?;
    let rgba = icon_rgba();
    // libappindicator-sys 的初始化 panic 捕获不到 Result，用 catch_unwind 兜底转而走无托盘模式
    let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<TrayIcon> {
        Ok(TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(tooltip)
            .with_icon(tray_icon::Icon::from_rgba(rgba, ICON_SIZE as u32, ICON_SIZE as u32)?)
            .build()?)
    }));
    let icon = match built {
        Ok(Ok(icon)) => icon,
        Ok(Err(e)) => return Err(e),
        Err(_) => anyhow::bail!("托盘初始化失败（缺少桌面托盘支持）"),
    };
    Ok(Tray { icon, show_item, id_show, id_quit })
}

impl Tray {
    pub fn set_tooltip(&self, tip: &str) -> Result<()> {
        // Linux 的 tray-icon GTK 后端不实现 tooltip；把状态写进第一个菜单项，至少菜单里能看到
        #[cfg(target_os = "linux")]
        self.show_item.set_text(format!("打开界面（{tip}）"));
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
