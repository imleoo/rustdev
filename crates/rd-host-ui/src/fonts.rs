//! 找一个系统里的中文字体。egui 自带字体不含汉字；找不到时界面退回英文，避免一屏方块。

use eframe::egui;
use std::sync::Arc;

fn candidates() -> Vec<std::path::PathBuf> {
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    // Linux：先问 fontconfig，适配各发行版的不同安装路径
    #[cfg(target_os = "linux")]
    {
        if let Ok(o) = std::process::Command::new("fc-match")
            .args(["-f", "%{file}"])
            .arg(":lang=zh")
            .output()
        {
            if o.status.success() {
                let p = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if !p.is_empty() {
                    out.push(std::path::PathBuf::from(p));
                }
            }
        }
    }
    // Windows：系统盘可能不是 C:，从 %SystemRoot% 取
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
        let fonts = root.join("Fonts");
        for name in [
            "msyh.ttc",
            "msyhl.ttc",
            "simhei.ttf",
            "simsun.ttc",
            "msyhbd.ttc",
        ] {
            out.push(fonts.join(name));
        }
    }
    for p in [
        // macOS
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/Supplemental/Songti.ttc",
        "/Library/Fonts/Arial Unicode.ttf",
        // Windows（非标准盘符兜底）
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\msyhl.ttc",
        "C:\\Windows\\Fonts\\simhei.ttf",
        "C:\\Windows\\Fonts\\simsun.ttc",
        // Linux 常见路径兜底
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
    ] {
        out.push(std::path::PathBuf::from(p));
    }
    out
}

/// 安装中文字体，并把整体字号调大一档（默认字号偏小）；返回是否成功装上中文字体。
pub fn install_cjk(ctx: &egui::Context) -> bool {
    let mut ok = false;
    for path in candidates() {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let mut fonts = egui::FontDefinitions::default();
        fonts
            .font_data
            .insert("cjk".into(), Arc::new(egui::FontData::from_owned(bytes)));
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
    });
    ok
}
