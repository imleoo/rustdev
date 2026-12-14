//! 找一个系统里的中文字体。egui 自带字体不含汉字；找不到时界面退回英文，避免一屏方块。

use eframe::egui::{self, Color32};
use std::sync::Arc;

const CANDIDATES: &[&str] = &[
    // macOS
    "/System/Library/Fonts/PingFang.ttc",
    "/System/Library/Fonts/STHeiti Medium.ttc",
    "/System/Library/Fonts/Hiragino Sans GB.ttc",
    "/System/Library/Fonts/Supplemental/Songti.ttc",
    "/Library/Fonts/Arial Unicode.ttf",
    // Windows（微软雅黑、黑体、宋体）
    "C:\\Windows\\Fonts\\msyh.ttc",
    "C:\\Windows\\Fonts\\msyhl.ttc",
    "C:\\Windows\\Fonts\\simhei.ttf",
    "C:\\Windows\\Fonts\\simsun.ttc",
    // Linux
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
    "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
];

/// 安装中文字体，并把整体字号调大一档（默认字号偏小）；返回是否成功装上中文字体。
pub fn install_cjk(ctx: &egui::Context) -> bool {
    let mut ok = false;
    for path in CANDIDATES {
        let Ok(bytes) = std::fs::read(path) else { continue };
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert("cjk".into(), Arc::new(egui::FontData::from_owned(bytes)));
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            // 放在最后当后备：英文数字仍用 egui 自带字体，汉字落到这个字体
            fonts.families.entry(family).or_default().push("cjk".into());
        }
        ctx.set_fonts(fonts);
        ok = true;
        break;
    }
    // 字号整体调大一档：默认的 12.5px 正文在桌面端偏小（深浅两个主题都改）
    let sizes = [
        (egui::TextStyle::Heading, egui::FontId::proportional(20.0)),
        (egui::TextStyle::Body, egui::FontId::proportional(14.0)),
        (egui::TextStyle::Button, egui::FontId::proportional(14.0)),
        (egui::TextStyle::Small, egui::FontId::proportional(13.0)),
        (egui::TextStyle::Monospace, egui::FontId::monospace(14.0)),
    ];
    ctx.all_styles_mut(|style| {
        style.text_styles = sizes.clone().into();
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        style.spacing.interact_size.y = 26.0;
        let v = &mut style.visuals;
        let dark = v.dark_mode;
        let rgb = Color32::from_rgb;
        let text = if dark { rgb(218, 226, 240) } else { rgb(44, 57, 79) };
        let edge = if dark { rgb(52, 62, 79) } else { rgb(221, 227, 237) };
        let hover = if dark { rgb(48, 61, 82) } else { rgb(230, 236, 246) };
        v.panel_fill = if dark { rgb(29, 35, 46) } else { rgb(246, 248, 252) };
        v.extreme_bg_color = if dark { rgb(22, 27, 36) } else { Color32::WHITE };
        v.selection.bg_fill = if dark { rgb(41, 70, 116) } else { rgb(218, 232, 255) };
        v.selection.stroke.color = if dark { rgb(180, 210, 255) } else { rgb(26, 76, 174) };
        v.widgets.noninteractive.bg_stroke.color = edge;
        v.widgets.noninteractive.fg_stroke.color = text;
        v.widgets.inactive.fg_stroke.color = text;
        v.widgets.inactive.weak_bg_fill = if dark { rgb(41, 50, 66) } else { rgb(235, 240, 248) };
        v.widgets.hovered.weak_bg_fill = hover;
        v.widgets.hovered.bg_stroke.color = edge;
        v.widgets.hovered.expansion = 0.0;
        v.widgets.active.expansion = 0.0;
    });
    ok
}
