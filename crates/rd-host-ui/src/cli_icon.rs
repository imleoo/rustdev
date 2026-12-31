//! 项目标签上的 AI CLI 图标：决定显示哪个工具，以及把它画出来。
//!
//! 图标是各厂商的官方素材（商标归各自所有），只按原色、原比例缩放显示。

use eframe::egui::{self, Color32, Painter, Pos2, Rect, Vec2};

pub const SIZE: f32 = 14.0;

/// 一个 AI 会话里和图标有关的部分。
pub struct Session<'a> {
    pub id: u64,
    /// 所属项目；来源不明（手机等创建）时为 `None`
    pub project: Option<&'a str>,
    pub tool: &'a str,
    pub running: bool,
}

/// 项目标签该显示哪个工具：AI 栏挂接的会话（`attached` 只给当前选中的项目传；来源不明的也算）
/// → 这个项目上次看的会话 → 这个项目 ID 最大的会话。只看还在运行的。
pub fn pick<'a>(
    sessions: &[Session<'a>],
    project: &str,
    attached: Option<u64>,
    remembered: Option<u64>,
) -> Option<&'a str> {
    let running = || sessions.iter().filter(|s| s.running);
    let own = || running().filter(|s| s.project == Some(project));
    running()
        .find(|s| Some(s.id) == attached && s.project.is_none_or(|p| p == project))
        .or_else(|| own().find(|s| Some(s.id) == remembered))
        .or_else(|| own().max_by_key(|s| s.id))
        .map(|s| s.tool)
}

fn png(tool: &str) -> Option<&'static [u8]> {
    match tool {
        "claude" => Some(include_bytes!("../assets/cli-claude.png")),
        "codex" => Some(include_bytes!("../assets/cli-codex.png")),
        "agy" => Some(include_bytes!("../assets/cli-agy.png")),
        "codebuddy" => Some(include_bytes!("../assets/cli-codebuddy.png")),
        _ => None,
    }
}

fn texture(ctx: &egui::Context, tool: &str) -> Option<egui::TextureHandle> {
    let bytes = png(tool)?;
    let id = egui::Id::unique(("cli-icon", tool));
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(t);
    }
    let icon = eframe::icon_data::from_png_bytes(bytes).ok()?;
    let image = egui::ColorImage::from_rgba_unmultiplied(
        [icon.width as usize, icon.height as usize],
        &icon.rgba,
    );
    let options = egui::TextureOptions {
        mipmap_mode: Some(egui::TextureFilter::Linear),
        ..egui::TextureOptions::LINEAR
    };
    let t = ctx.load_texture(format!("cli-{tool}"), image, options);
    ctx.data_mut(|d| d.insert_temp(id, t.clone()));
    Some(t)
}

/// 以 `center` 为中心画图标；没有内置素材的工具（配置里自定义的）画首字母。
pub fn paint(ctx: &egui::Context, painter: &Painter, center: Pos2, tool: &str) {
    let rect = Rect::from_center_size(center, Vec2::splat(SIZE));
    if let Some(t) = texture(ctx, tool) {
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        painter.image(t.id(), rect, uv, Color32::WHITE);
        return;
    }
    let letter: String = tool.chars().take(1).flat_map(char::to_uppercase).collect();
    painter.rect_filled(rect, 4.0, Color32::from_gray(110));
    painter.text(
        center,
        egui::Align2::CENTER_CENTER,
        letter,
        egui::FontId::proportional(10.0),
        Color32::WHITE,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s<'a>(id: u64, project: Option<&'a str>, tool: &'a str, running: bool) -> Session<'a> {
        Session {
            id,
            project,
            tool,
            running,
        }
    }

    #[test]
    fn attached_session_wins_then_remembered_then_newest() {
        let all = [
            s(1, Some("a"), "claude", true),
            s(2, Some("a"), "codex", true),
            s(3, Some("a"), "agy", true),
            s(4, Some("b"), "codebuddy", true),
        ];
        assert_eq!(pick(&all, "a", Some(2), Some(1)), Some("codex"));
        assert_eq!(pick(&all, "a", None, Some(1)), Some("claude"));
        assert_eq!(pick(&all, "a", None, None), Some("agy"));
        assert_eq!(
            pick(&all, "a", Some(4), Some(4)),
            Some("agy"),
            "别的项目的会话不算"
        );
        assert_eq!(pick(&all, "c", None, None), None);
    }

    #[test]
    fn ended_sessions_are_skipped_and_unknown_ones_count_only_when_attached() {
        let all = [
            s(1, Some("a"), "claude", true),
            s(2, Some("a"), "codex", false),
            s(3, None, "agy", true),
        ];
        assert_eq!(pick(&all, "a", Some(2), Some(2)), Some("claude"));
        assert_eq!(pick(&all, "a", Some(3), None), Some("agy"));
        assert_eq!(pick(&all, "b", None, Some(3)), None);
    }

    #[test]
    fn every_ai_tool_has_a_decodable_icon() {
        for tool in rd_workbench::AI_TOOLS {
            let bytes = png(tool).unwrap_or_else(|| panic!("{tool} 没有图标"));
            let icon = eframe::icon_data::from_png_bytes(bytes).unwrap();
            assert_eq!((icon.width, icon.height), (64, 64), "{tool}");
        }
        assert!(png("shell").is_none());
    }
}
