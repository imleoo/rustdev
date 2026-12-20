//! 桌面端主题与样式管理：深浅两套配色、圆角、阴影和用户主题切换的唯一入口。
//!
//! Windows、Linux、macOS 三平台共用这里的调色板与样式规则，保证跨平台视觉一致；
//! 业务控件通过 `ui.visuals()` 或本模块的辅助函数取色，避免到处散落硬编码颜色。

use eframe::egui::{self, Color32, CornerRadius, Shadow};
use rd_workbench::settings::ThemeMode;

/// 某一套明暗主题的完整颜色板。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub dark: bool,
    /// 侧栏、工具条等主面板底色
    pub panel_fill: Color32,
    /// 编辑区、终端、卡片内容等极深/极浅底色
    pub extreme_bg: Color32,
    /// 对话框、浮动窗口底色
    pub window_fill: Color32,
    /// 交替行、未激活标签等弱底色
    pub faint_bg: Color32,
    /// 顶部项目标签条底色
    pub project_strip_bg: Color32,
    /// 正文文字
    pub text: Color32,
    /// 弱化文字（说明、占位、次要信息）
    pub muted: Color32,
    /// 边框与分隔线
    pub edge: Color32,
    /// 控件默认底色
    pub widget_bg: Color32,
    /// 悬停底色
    pub hover_bg: Color32,
    /// 选中背景
    pub selection_bg: Color32,
    /// 选中前景 / 强调文字
    pub selection_fg: Color32,
    /// 弹窗遮罩色
    pub scrim: Color32,
    /// 弹出菜单阴影
    pub popup_shadow: Shadow,
    /// 居中对话框阴影
    pub dialog_shadow: Shadow,
}

impl Palette {
    pub fn for_mode(dark: bool) -> Self {
        let rgb = Color32::from_rgb;
        if dark {
            Self {
                dark: true,
                panel_fill: rgb(29, 35, 46),
                extreme_bg: rgb(22, 27, 36),
                window_fill: rgb(32, 39, 51),
                faint_bg: rgb(35, 42, 55),
                project_strip_bg: rgb(29, 35, 46),
                text: rgb(218, 226, 240),
                muted: rgb(148, 163, 184),
                edge: rgb(52, 62, 79),
                widget_bg: rgb(41, 50, 66),
                hover_bg: rgb(48, 61, 82),
                selection_bg: rgb(41, 70, 116),
                selection_fg: rgb(180, 210, 255),
                scrim: Color32::from_black_alpha(150),
                popup_shadow: Shadow {
                    offset: [0, 6],
                    blur: 20,
                    spread: 0,
                    color: Color32::from_black_alpha(110),
                },
                dialog_shadow: Shadow {
                    offset: [0, 14],
                    blur: 40,
                    spread: 0,
                    color: Color32::from_black_alpha(140),
                },
            }
        } else {
            Self {
                dark: false,
                panel_fill: rgb(246, 248, 252),
                extreme_bg: Color32::WHITE,
                window_fill: Color32::WHITE,
                faint_bg: rgb(238, 242, 248),
                project_strip_bg: rgb(212, 219, 232),
                text: rgb(44, 57, 79),
                muted: rgb(88, 103, 128),
                edge: rgb(221, 227, 237),
                widget_bg: rgb(235, 240, 248),
                hover_bg: rgb(230, 236, 246),
                selection_bg: rgb(218, 232, 255),
                selection_fg: rgb(26, 76, 174),
                scrim: Color32::from_black_alpha(90),
                popup_shadow: Shadow {
                    offset: [0, 6],
                    blur: 20,
                    spread: 0,
                    color: Color32::from_black_alpha(40),
                },
                dialog_shadow: Shadow {
                    offset: [0, 14],
                    blur: 40,
                    spread: 0,
                    color: Color32::from_black_alpha(60),
                },
            }
        }
    }
}

/// 将颜色、圆角和阴影写入 egui `Style`（深浅两套各自独立配置）。
pub fn apply_to_style(style: &mut egui::Style) {
    let p = Palette::for_mode(style.visuals.dark_mode);
    let v = &mut style.visuals;
    v.panel_fill = p.panel_fill;
    v.extreme_bg_color = p.extreme_bg;
    v.window_fill = p.window_fill;
    v.faint_bg_color = p.faint_bg;
    v.selection.bg_fill = p.selection_bg;
    v.selection.stroke.color = p.selection_fg;
    v.weak_text_color = Some(p.muted);

    v.widgets.noninteractive.bg_stroke.color = p.edge;
    v.widgets.noninteractive.fg_stroke.color = p.text;
    v.widgets.inactive.fg_stroke.color = p.text;
    v.widgets.inactive.weak_bg_fill = p.widget_bg;
    v.widgets.hovered.weak_bg_fill = p.hover_bg;
    v.widgets.hovered.bg_stroke.color = p.edge;
    v.widgets.hovered.expansion = 0.0;
    v.widgets.active.expansion = 0.0;

    let r = CornerRadius::same(7);
    let w = &mut v.widgets;
    for s in [
        &mut w.noninteractive,
        &mut w.inactive,
        &mut w.hovered,
        &mut w.active,
        &mut w.open,
    ] {
        s.corner_radius = r;
    }
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(10);
    v.popup_shadow = p.popup_shadow;
}

/// 为 egui 上下文安装深浅两套完整主题样式（启动时调用一次）。
pub fn install(ctx: &egui::Context, mode: ThemeMode) {
    ctx.all_styles_mut(apply_to_style);
    apply_preference(ctx, mode);
}

/// 解析 XDG portal `color-scheme` 的 gdbus 输出：1 = 深色，2 = 浅色。
#[allow(dead_code)]
pub fn parse_portal_color_scheme(output: &str) -> Option<bool> {
    let mut nums = output
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<u32>().ok());
    nums.find_map(|n| match n {
        Some(1) => Some(true),
        Some(2) => Some(false),
        _ => None,
    })
}

/// 解析 `gsettings get org.gnome.desktop.interface color-scheme`。
#[allow(dead_code)]
pub fn parse_gsettings_color_scheme(output: &str) -> Option<bool> {
    match output.trim().trim_matches('\'').trim() {
        "prefer-dark" => Some(true),
        "prefer-light" => Some(false),
        "default" => Some(false),
        _ => None,
    }
}

/// 当前系统的明暗偏好；探测不到返回 `None`（交给 egui 自己的回落）。
pub fn system_prefers_dark() -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(o) = std::process::Command::new("gdbus")
            .args([
                "call",
                "--session",
                "--dest",
                "org.freedesktop.portal.Desktop",
                "--object-path",
                "/org/freedesktop/portal/desktop",
                "--method",
                "org.freedesktop.portal.Settings.ReadOne",
                "org.freedesktop.appearance",
                "color-scheme",
            ])
            .output()
        {
            if o.status.success() {
                if let Some(d) = parse_portal_color_scheme(&String::from_utf8_lossy(&o.stdout)) {
                    return Some(d);
                }
            }
        }
        if let Ok(o) = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "color-scheme"])
            .output()
        {
            if o.status.success() {
                if let Some(d) = parse_gsettings_color_scheme(&String::from_utf8_lossy(&o.stdout)) {
                    return Some(d);
                }
            }
        }
        if let Ok(v) = std::env::var("GTK_THEME") {
            return Some(v.to_ascii_lowercase().contains("dark"));
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// 切换用户主题偏好（跟随系统 / 浅色 / 深色）。立即生效，无需重启。
pub fn apply_preference(ctx: &egui::Context, mode: ThemeMode) {
    // Linux detects the desktop preference itself; other platforms return None here.
    let system_dark = if mode == ThemeMode::System {
        system_prefers_dark()
    } else {
        None
    };
    ctx.set_theme(resolve_preference(mode, system_dark));
}

fn resolve_preference(mode: ThemeMode, system_dark: Option<bool>) -> egui::ThemePreference {
    use egui::ThemePreference;
    match mode {
        ThemeMode::System => match system_dark {
            Some(true) => ThemePreference::Dark,
            Some(false) => ThemePreference::Light,
            None => ThemePreference::System,
        },
        ThemeMode::Light => ThemePreference::Light,
        ThemeMode::Dark => ThemePreference::Dark,
    }
}

/// Linux 上周期性检查系统主题变化（跟随系统时窗口打开期间也能切换）。其他平台无操作。
pub fn poll_system_theme(ctx: &egui::Context, mode: ThemeMode) {
    #[cfg(target_os = "linux")]
    {
        if mode != ThemeMode::System {
            return;
        }
        use std::sync::Mutex;
        use std::time::{Duration, Instant};
        static LAST: Mutex<Option<(Instant, Option<bool>)>> = Mutex::new(None);
        let now = Instant::now();
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, prev)) = *last {
            if now.duration_since(at) < Duration::from_secs(2) {
                return;
            }
            let cur = system_prefers_dark();
            if cur != prev {
                *last = Some((now, cur));
                if let Some(dark) = cur {
                    ctx.set_theme(if dark {
                        egui::ThemePreference::Dark
                    } else {
                        egui::ThemePreference::Light
                    });
                    ctx.request_repaint();
                }
                return;
            }
            *last = Some((now, cur));
        } else {
            *last = Some((now, system_prefers_dark()));
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (ctx, mode);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color32) -> f32 {
        let ch = |v: u8| {
            let s = v as f32 / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn both_palettes_have_readable_contrast_on_main_surfaces() {
        for dark in [false, true] {
            let p = Palette::for_mode(dark);
            for bg in [p.panel_fill, p.extreme_bg, p.window_fill] {
                assert!(
                    contrast(p.text, bg) >= 4.5,
                    "正文对比度不足 (dark={dark}, bg={bg:?})"
                );
                assert!(
                    contrast(p.muted, bg) >= 4.5,
                    "弱化文字对比度不足 (dark={dark}, bg={bg:?})"
                );
            }
        }
    }

    #[test]
    fn apply_preference_sets_expected_theme() {
        let ctx = egui::Context::default();
        install(&ctx, ThemeMode::Light);
        assert_eq!(
            ctx.options(|o| o.theme_preference),
            egui::ThemePreference::Light
        );
        assert!(!ctx.global_style().visuals.dark_mode);
        apply_preference(&ctx, ThemeMode::Dark);
        assert_eq!(
            ctx.options(|o| o.theme_preference),
            egui::ThemePreference::Dark
        );
        assert!(ctx.global_style().visuals.dark_mode);
    }

    #[test]
    fn system_preference_uses_detected_theme_or_falls_back() {
        use egui::ThemePreference;
        for (system_dark, expected) in [
            (Some(true), ThemePreference::Dark),
            (Some(false), ThemePreference::Light),
            (None, ThemePreference::System),
        ] {
            assert_eq!(resolve_preference(ThemeMode::System, system_dark), expected);
        }
    }

    #[test]
    fn linux_theme_probe_parsers_are_platform_independent() {
        assert_eq!(parse_portal_color_scheme("(<uint32 1>,)"), Some(true));
        assert_eq!(parse_portal_color_scheme("(<uint32 2>,)"), Some(false));
        assert_eq!(parse_portal_color_scheme("error"), None);
        assert_eq!(parse_gsettings_color_scheme("'prefer-dark'\n"), Some(true));
        assert_eq!(
            parse_gsettings_color_scheme("'prefer-light'\n"),
            Some(false)
        );
        assert_eq!(parse_gsettings_color_scheme("'default'\n"), Some(false));
        assert_eq!(parse_gsettings_color_scheme("garbage"), None);
    }
}
