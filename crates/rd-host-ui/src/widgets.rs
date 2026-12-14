//! VS Code 风格的小部件：整行可点的列表行（缩进线、折叠箭头、悬停按钮）、标签页、面包屑、矢量图标。
//!
//! 约定：每个部件占且只占自己的那一行，**宽度取 `ui.available_width()`，文字超出时截断**，
//! 所以放进侧栏不会把面板撑宽（egui 会把撑出来的宽度存下来，不再缩回去），也不会占满剩下的高度。

use eframe::egui::{self, Color32, FontId, Pos2, Rect, Response, Sense, Stroke, TextFormat, Ui, Vec2};

pub const ROW_H: f32 = 27.0;
pub const INDENT: f32 = 14.0;
pub const TAB_H: f32 = 36.0;
/// VS Code 的强调色。
pub const ACCENT: Color32 = Color32::from_rgb(48, 99, 219);

fn body_font(ui: &Ui) -> FontId {
    egui::TextStyle::Body.resolve(ui.style())
}

fn small_font(ui: &Ui) -> FontId {
    egui::TextStyle::Small.resolve(ui.style())
}

/// 一行文字排成单行，放不下就在末尾用省略号截断。`parts` 是（文字，字体，颜色）。
fn one_line(ui: &Ui, max_width: f32, parts: &[(&str, FontId, Color32)]) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::default();
    job.wrap = egui::text::TextWrapping { max_width: max_width.max(1.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    for (text, font, color) in parts {
        job.append(text, 0.0, TextFormat { font_id: font.clone(), color: *color, ..Default::default() });
    }
    ui.fonts_mut(|f| f.layout_job(job))
}

pub fn search_button(ui: &mut Ui, label: &str, shortcut: &str, reserve: f32) -> Response {
    let width = (ui.available_width() - reserve).clamp(30.0, 300.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 29.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    let p = ui.painter_at(rect);
    let v = ui.visuals();
    let color = if v.dark_mode { Color32::from_rgb(170, 185, 208) } else { Color32::from_rgb(87, 103, 129) };
    p.rect_filled(rect, 7.0, if resp.hovered() { v.widgets.hovered.weak_bg_fill } else { v.panel_fill });
    p.rect_stroke(rect, 7.0, v.widgets.noninteractive.bg_stroke, egui::StrokeKind::Inside);
    let c = rect.left_center() + Vec2::new(14.0, -1.0);
    let stroke = Stroke::new(1.5, color);
    p.circle_stroke(c, 4.5, stroke);
    p.line_segment([c + Vec2::splat(3.0), c + Vec2::splat(7.0)], stroke);
    if width > 100.0 {
        let g = one_line(ui, width - 87.0, &[(label, small_font(ui), color)]);
        p.galley(rect.left_center() + Vec2::new(29.0, -g.size().y / 2.0), g, color);
        p.text(rect.right_center() - Vec2::new(10.0, 0.0), egui::Align2::RIGHT_CENTER, shortcut, small_font(ui), color);
    }
    resp.on_hover_text(label)
}

pub fn spark(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(46.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 14.0, ui.visuals().selection.bg_fill);
    let color = ui.visuals().selection.stroke.color;
    for (offset, size) in [(Vec2::new(-2.0, 2.0), 11.0), (Vec2::new(8.0, -8.0), 4.0)] {
        let c = rect.center() + offset;
        for axis in [Vec2::X, Vec2::Y, -Vec2::X, -Vec2::Y] {
            let tip = c + axis * size;
            let side = axis.rot90() * size * 0.28;
            let base = c + axis * size * 0.28;
            p.add(egui::Shape::convex_polygon(vec![c - axis * size * 0.14, base + side, tip, base - side], color, Stroke::NONE));
        }
    }
}

pub struct Row<'a> {
    pub tree_entry: bool,
    pub depth: usize,
    /// `Some(展开了吗)` 画折叠箭头；`None` 不画（文件），但仍按箭头的宽度缩进，和文件夹名对齐
    pub chevron: Option<bool>,
    pub label: &'a str,
    pub color: Option<Color32>,
    pub strong: bool,
    /// 跟在名字后面的灰色小字（例如文件所在目录）
    pub hint: Option<&'a str>,
    pub selected: bool,
    /// 靠右的小字（Git 状态字母、数量）
    pub right: Option<(&'a str, Color32)>,
    /// 画缩进线
    pub guides: bool,
}

impl<'a> Row<'a> {
    pub fn new(label: &'a str) -> Self {
        Self { tree_entry: false, depth: 0, chevron: None, label, color: None, strong: false, hint: None, selected: false, right: None, guides: true }
    }
}

/// 测试用：记录每一行实际画在哪里，用来检查布局（行有没有被挤到面板中间或屏幕外）。
#[cfg(test)]
pub mod probe {
    use eframe::egui::Rect;
    use std::cell::RefCell;
    thread_local! {
        static ROWS: RefCell<Vec<Rect>> = const { RefCell::new(Vec::new()) };
    }
    pub fn push(r: Rect) {
        ROWS.with(|v| v.borrow_mut().push(r));
    }
    pub fn take() -> Vec<Rect> {
        ROWS.with(|v| std::mem::take(&mut *v.borrow_mut()))
    }
}

pub struct RowOut {
    pub response: Response,
    /// 点中了第几个悬停按钮
    pub action: Option<usize>,
}

/// 一行列表项。`actions` 是鼠标移上去才出现的小按钮（字符，提示），从右往左排。
pub fn row(ui: &mut Ui, r: &Row, actions: &[(&str, &str)]) -> RowOut {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ROW_H), Sense::click());
    #[cfg(test)]
    probe::push(rect);
    let mut action = None;
    if !ui.is_rect_visible(rect) {
        return RowOut { response, action };
    }
    let hover = ui.rect_contains_pointer(rect);
    let visuals = ui.visuals().clone();
    let painter = ui.painter_at(rect);
    if r.selected {
        painter.rect_filled(rect.shrink2(Vec2::new(0.0, 1.0)), 5.0, visuals.selection.bg_fill);
    } else if hover {
        painter.rect_filled(rect.shrink2(Vec2::new(0.0, 1.0)), 5.0, visuals.widgets.hovered.weak_bg_fill);
    }
    let base = visuals.text_color();
    // 缩进线
    if r.guides {
        let stroke = Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color.gamma_multiply(0.7));
        for d in 0..r.depth {
            let x = rect.left() + 10.0 + d as f32 * INDENT;
            painter.vline(x, rect.y_range(), stroke);
        }
    }
    // 靠右：悬停按钮，然后是小字
    let mut right_x = rect.right() - 6.0;
    if hover && !actions.is_empty() {
        for (i, (glyph, tip)) in actions.iter().enumerate() {
            let ar = Rect::from_min_size(Pos2::new(right_x - 20.0, rect.top() + 1.0), Vec2::new(20.0, ROW_H - 2.0));
            let id = response.id.with(("action", i));
            let ar_resp = ui.interact(ar, id, Sense::click()).on_hover_text(*tip);
            if ar_resp.hovered() {
                painter.rect_filled(ar, 3.0, visuals.widgets.hovered.bg_fill);
            }
            painter.text(ar.center(), egui::Align2::CENTER_CENTER, *glyph, body_font(ui), base);
            if ar_resp.clicked() {
                action = Some(i);
            }
            right_x -= 22.0;
        }
    }
    if let Some((text, color)) = r.right {
        let g = one_line(ui, 80.0, &[(text, small_font(ui), color)]);
        let w = g.size().x;
        painter.galley(Pos2::new(right_x - w, rect.center().y - g.size().y / 2.0), g, color);
        right_x -= w + 6.0;
    }
    // 折叠箭头与名字
    let mut x = rect.left() + 6.0 + r.depth as f32 * INDENT;
    if let Some(open) = r.chevron {
        let c = Pos2::new(x + 5.0, rect.center().y);
        let pts = if open { vec![c + Vec2::new(-3.5, -2.0), c + Vec2::new(3.5, -2.0), c + Vec2::new(0.0, 2.5)] } else { vec![c + Vec2::new(-2.0, -3.5), c + Vec2::new(-2.0, 3.5), c + Vec2::new(2.5, 0.0)] };
        painter.add(egui::Shape::convex_polygon(pts, base.gamma_multiply(0.85), Stroke::NONE));
    }
    x += 14.0;
    if r.tree_entry {
        let c = Pos2::new(x + 6.0, rect.center().y);
        if r.chevron.is_some() {
            let blue = Color32::from_rgb(105, 151, 224);
            painter.rect_filled(Rect::from_min_size(c - Vec2::new(7.0, 6.0), Vec2::new(7.0, 5.0)), 1.5, blue);
            painter.rect_filled(Rect::from_min_size(c - Vec2::new(7.0, 4.0), Vec2::new(14.0, 10.0)), 2.0, blue);
        } else {
            paint_document(&painter, c, r.label);
        }
        x += 20.0;
    }
    let label_color = r.color.unwrap_or(if r.selected { visuals.selection.stroke.color } else { base });
    let font = if r.strong { egui::FontId::new(body_font(ui).size, egui::FontFamily::Proportional) } else { body_font(ui) };
    let mut parts: Vec<(&str, FontId, Color32)> = vec![(r.label, font, label_color)];
    let hint_text;
    if let Some(h) = r.hint.filter(|h| !h.is_empty()) {
        hint_text = format!("  {h}");
        parts.push((&hint_text, small_font(ui), base.gamma_multiply(0.5)));
    }
    let g = one_line(ui, right_x - x - 4.0, &parts);
    painter.galley(Pos2::new(x, rect.center().y - g.size().y / 2.0), g, label_color);
    RowOut { response, action }
}

// ───────────── 标签页 ─────────────

pub struct TabSpec<'a> {
    pub title: &'a str,
    pub tooltip: &'a str,
    pub active: bool,
    /// 有未保存的修改：关闭处显示圆点
    pub dirty: bool,
}

#[derive(Default)]
pub struct TabsOut {
    pub activate: Option<usize>,
    pub close: Option<usize>,
}

/// 编辑区上方的标签页：激活的有顶部强调线，关闭按钮悬停或激活时出现，未保存的显示圆点。
pub fn tabs(ui: &mut Ui, specs: &[TabSpec]) -> TabsOut {
    let mut out = TabsOut::default();
    let visuals = ui.visuals().clone();
    egui::ScrollArea::horizontal().id_salt("tab-strip").auto_shrink([false, true]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (i, t) in specs.iter().enumerate() {
                let g_probe = one_line(ui, 1000.0, &[(t.title, body_font(ui), visuals.text_color())]);
                let w = (g_probe.size().x + 60.0).clamp(96.0, 220.0);
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, TAB_H), Sense::click());
                let hover = resp.hovered() || ui.rect_contains_pointer(rect);
                let bg = if t.active { visuals.extreme_bg_color } else { visuals.faint_bg_color };
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 0.0, if hover && !t.active { visuals.widgets.hovered.weak_bg_fill } else { bg });
                painter.vline(rect.right(), rect.y_range(), Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color));
                if t.active {
                    painter.hline(rect.x_range(), rect.top() + 1.0, Stroke::new(2.0, ACCENT));
                }
                let close_rect = Rect::from_center_size(Pos2::new(rect.right() - 14.0, rect.center().y), Vec2::splat(18.0));
                let close = ui.interact(close_rect, resp.id.with("close"), Sense::click());
                let color = if t.active { visuals.text_color() } else { visuals.text_color().gamma_multiply(0.7) };
                paint_document(&painter, rect.left_center() + Vec2::new(16.0, 0.0), t.tooltip);
                let g = one_line(ui, w - 54.0, &[(t.title, body_font(ui), color)]);
                painter.galley(Pos2::new(rect.left() + 28.0, rect.center().y - g.size().y / 2.0), g, color);
                if close.hovered() {
                    painter.rect_filled(close_rect, 3.0, visuals.widgets.hovered.bg_fill);
                }
                if t.dirty && !close.hovered() {
                    painter.circle_filled(close_rect.center(), 4.0, color);
                } else if t.active || hover || close.hovered() {
                    for dy in [-3.5, 3.5] {
                        let d = Vec2::new(3.5, dy);
                        painter.line_segment([close_rect.center() - d, close_rect.center() + d], Stroke::new(1.3, color));
                    }
                }
                resp.on_hover_text(t.tooltip);
                if close.clicked() {
                    out.close = Some(i);
                } else if ui.rect_contains_pointer(rect) && ui.input(|inp| inp.pointer.primary_clicked()) {
                    out.activate = Some(i);
                }
            }
        });
    });
    out
}

/// 面包屑：`src › main › lib.rs`，最后一段是当前文件。超出宽度时截断。
pub fn breadcrumb(ui: &mut Ui, rel: &str) {
    let width = ui.available_width();
    let visuals = ui.visuals().clone();
    let dim = visuals.text_color().gamma_multiply(0.55);
    let segs: Vec<&str> = rel.split('/').collect();
    let mut parts: Vec<(String, Color32)> = vec![];
    for (i, s) in segs.iter().enumerate() {
        if i > 0 {
            parts.push((" › ".into(), dim));
        }
        parts.push((s.to_string(), if i + 1 == segs.len() { visuals.text_color() } else { dim }));
    }
    let refs: Vec<(&str, FontId, Color32)> = parts.iter().map(|(t, c)| (t.as_str(), small_font(ui), *c)).collect();
    let g = one_line(ui, width, &refs);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, g.size().y + 6.0), Sense::hover());
    ui.painter_at(rect).galley(Pos2::new(rect.left() + 4.0, rect.center().y - g.size().y / 2.0), g, dim);
}

// ───────────── 矢量图标（不依赖字体里有没有这个字形） ─────────────

fn paint_document(p: &egui::Painter, c: Pos2, name: &str) {
    let color = match name.rsplit('.').next().unwrap_or_default() {
        "rs" | "html" | "json" | "toml" => Color32::from_rgb(201, 119, 49),
        "md" | "ts" | "py" | "go" => Color32::from_rgb(69, 134, 218),
        "gradle" | "properties" | "vue" => Color32::from_rgb(32, 151, 136),
        _ => Color32::from_rgb(130, 145, 169),
    };
    let s = Stroke::new(1.2, color);
    p.rect_stroke(Rect::from_center_size(c, Vec2::new(10.0, 13.0)), 1.5, s, egui::StrokeKind::Middle);
    for y in [-1.5, 1.5] {
        p.hline(c.x - 2.5..=c.x + 2.5, c.y + y, s);
    }
}

/// 资源管理器：两页叠着的文件。
pub fn paint_files_icon(p: &egui::Painter, c: Pos2, color: Color32) {
    let s = Stroke::new(1.6, color);
    let back = Rect::from_center_size(c + Vec2::new(3.0, -2.0), Vec2::new(12.0, 15.0));
    let front = Rect::from_center_size(c + Vec2::new(-3.0, 2.0), Vec2::new(12.0, 15.0));
    p.rect_stroke(back, 1.5, s, egui::StrokeKind::Middle);
    p.rect_filled(front, 1.5, p.ctx().global_style().visuals.panel_fill);
    p.rect_stroke(front, 1.5, s, egui::StrokeKind::Middle);
}

/// 源代码管理 / 分支：三个圆点用线连起来。
pub fn paint_branch_icon(p: &egui::Painter, c: Pos2, size: f32, color: Color32) {
    let k = size / 20.0;
    let s = Stroke::new(1.6 * k.max(0.6), color);
    let (a, b, d) = (c + Vec2::new(-4.0, -7.0) * k, c + Vec2::new(-4.0, 7.0) * k, c + Vec2::new(5.0, -3.0) * k);
    p.line_segment([a, b], s);
    p.line_segment([d, c + Vec2::new(-4.0, 3.0) * k], s);
    for pt in [a, b, d] {
        p.circle_stroke(pt, 2.8 * k, s);
    }
}

pub fn paint_settings(p: &egui::Painter, c: Pos2, color: Color32) {
    let s = Stroke::new(1.5, color);
    for (x, y) in [(-3.0, -6.0), (4.0, 0.0), (-2.0, 6.0)] {
        p.hline(c.x - 9.0..=c.x + x - 2.0, c.y + y, s);
        p.hline(c.x + x + 2.0..=c.x + 9.0, c.y + y, s);
        p.circle_stroke(c + Vec2::new(x, y), 2.0, s);
    }
}

/// 图标栏里的一个按钮：激活时高亮背景；`badge` 是右上角的数字。
pub fn activity_button(ui: &mut Ui, active: bool, badge: usize, tip: &str, paint: impl FnOnce(&egui::Painter, Pos2, Color32)) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), tip));
    let visuals = ui.visuals().clone();
    let color = if active { visuals.selection.stroke.color } else { visuals.text_color() };
    let painter = ui.painter_at(rect);
    if active {
        painter.rect_filled(Rect::from_center_size(rect.center(), Vec2::splat(36.0)), 9.0, visuals.selection.bg_fill);
    } else if resp.hovered() {
        painter.rect_filled(Rect::from_center_size(rect.center(), Vec2::splat(36.0)), 9.0, visuals.widgets.hovered.weak_bg_fill);
    }
    paint(&painter, rect.center(), color);
    if badge > 0 {
        let c = Pos2::new(rect.right() - 11.0, rect.top() + 12.0);
        let text = if badge > 99 { "99+".to_string() } else { badge.to_string() };
        let w = (text.len() as f32 * 6.0 + 8.0).max(16.0);
        painter.rect_filled(Rect::from_center_size(c, Vec2::new(w, 14.0)), 7.0, ACCENT);
        painter.text(c, egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(10.0), Color32::WHITE);
    }
    resp.on_hover_text(tip)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(w: f32, h: f32, f: impl FnOnce(&mut Ui)) {
        let ctx = egui::Context::default();
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h))), ..Default::default() };
        let mut f = Some(f);
        let mut out = ctx.run_ui(input, |ui| {
            if let Some(f) = f.take() {
                f(ui);
            }
        });
        out.textures_delta.clear();
    }

    #[test]
    fn rows_are_exactly_one_line_high_stack_top_down_and_never_exceed_the_width() {
        for avail in [80.0_f32, 160.0, 300.0, 600.0] {
            run(avail + 40.0, 600.0, |ui| {
                ui.set_max_width(avail);
                ui.spacing_mut().item_spacing.y = 0.0;
                let top = ui.cursor().top();
                let long = "an-extremely-long-file-name-that-would-otherwise-stretch-the-panel.rs";
                let mut ys = vec![];
                for depth in 0..4 {
                    let mut r = Row::new(long);
                    r.depth = depth;
                    r.hint = Some("some/deeply/nested/directory");
                    r.right = Some(("M", Color32::YELLOW));
                    r.chevron = if depth % 2 == 0 { Some(true) } else { None };
                    let out = row(ui, &r, &[("+", "stage")]);
                    assert!((out.response.rect.height() - ROW_H).abs() < 0.01, "每行恰好一行高");
                    assert!(out.response.rect.width() <= avail + 0.5, "行宽 {} 超出可用宽度 {avail}", out.response.rect.width());
                    ys.push(out.response.rect.top());
                }
                assert!(ys.windows(2).all(|w| (w[1] - w[0] - ROW_H).abs() < 0.01), "自上而下紧挨着排：{ys:?}");
                let used = ui.min_rect();
                assert!(used.height() <= 4.0 * ROW_H + 0.5 && used.width() <= avail + 0.5, "内容 {:?} 不能比 4 行更高或比可用宽度更宽", used.size());
                assert!((ys[0] - top).abs() < 0.01, "第一行贴着顶部");
            });
        }
    }

    #[test]
    fn tab_strip_is_one_tab_high_even_with_many_long_tabs() {
        run(500.0, 600.0, |ui| {
            let titles: Vec<String> = (0..12).map(|i| format!("a-pretty-long-file-name-number-{i}.rs")).collect();
            let specs: Vec<TabSpec> = titles.iter().enumerate().map(|(i, t)| TabSpec { title: t, tooltip: t, active: i == 3, dirty: i == 5 }).collect();
            let before = ui.cursor().top();
            let out = tabs(ui, &specs);
            assert!(out.activate.is_none() && out.close.is_none());
            let h = ui.min_rect().height() - (before - ui.min_rect().top());
            assert!(h <= TAB_H + 14.0, "标签条高度 {h}");
            assert!(ui.min_rect().width() <= 500.0 + 0.5, "标签太多时横向滚动，不撑宽");
        });
    }

    #[test]
    fn breadcrumb_and_icons_do_not_take_more_than_a_line() {
        run(300.0, 400.0, |ui| {
            ui.set_max_width(180.0);
            let top = ui.min_rect().top();
            breadcrumb(ui, "crates/rd-host-ui/src/some/very/deeply/nested/directory/with/a-long-name.rs");
            assert!(ui.min_rect().height() - (ui.min_rect().top() - top) < 30.0 && ui.min_rect().width() <= 180.5);
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
            paint_files_icon(&ui.painter_at(rect), rect.center(), Color32::WHITE);
            paint_branch_icon(&ui.painter_at(rect), rect.center(), 16.0, Color32::WHITE);
        });
    }
}
