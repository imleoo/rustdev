//! VS Code 风格的小部件：整行可点的列表行（缩进线、折叠箭头、悬停按钮）、标签页、面包屑、矢量图标。
//!
//! 约定：每个部件占且只占自己的那一行，**宽度取 `ui.available_width()`，文字超出时截断**，
//! 所以放进侧栏不会把面板撑宽（egui 会把撑出来的宽度存下来，不再缩回去），也不会占满剩下的高度。

use eframe::egui::{
    self, Color32, FontId, Pos2, Rect, Response, Sense, Stroke, TextFormat, Ui, Vec2,
};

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
fn one_line(
    ui: &Ui,
    max_width: f32,
    parts: &[(&str, FontId, Color32)],
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob {
        wrap: egui::text::TextWrapping {
            max_width: max_width.max(1.0),
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        },
        ..Default::default()
    };
    for (text, font, color) in parts {
        job.append(
            text,
            0.0,
            TextFormat {
                font_id: font.clone(),
                color: *color,
                ..Default::default()
            },
        );
    }
    ui.fonts_mut(|f| f.layout_job(job))
}

pub fn search_button(ui: &mut Ui, label: &str, shortcut: &str, reserve: f32) -> Response {
    let width = (ui.available_width() - reserve).clamp(30.0, 300.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 29.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    let p = ui.painter_at(rect);
    let v = ui.visuals();
    let color = if v.dark_mode {
        Color32::from_rgb(170, 185, 208)
    } else {
        Color32::from_rgb(87, 103, 129)
    };
    p.rect_filled(
        rect,
        7.0,
        if resp.hovered() {
            v.widgets.hovered.weak_bg_fill
        } else {
            v.panel_fill
        },
    );
    p.rect_stroke(
        rect,
        7.0,
        v.widgets.noninteractive.bg_stroke,
        egui::StrokeKind::Inside,
    );
    let c = rect.left_center() + Vec2::new(14.0, -1.0);
    let stroke = Stroke::new(1.5, color);
    p.circle_stroke(c, 4.5, stroke);
    p.line_segment([c + Vec2::splat(3.0), c + Vec2::splat(7.0)], stroke);
    if width > 100.0 {
        let g = one_line(ui, width - 87.0, &[(label, small_font(ui), color)]);
        p.galley(
            rect.left_center() + Vec2::new(29.0, -g.size().y / 2.0),
            g,
            color,
        );
        p.text(
            rect.right_center() - Vec2::new(10.0, 0.0),
            egui::Align2::RIGHT_CENTER,
            shortcut,
            small_font(ui),
            color,
        );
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
            p.add(egui::Shape::convex_polygon(
                vec![c - axis * size * 0.14, base + side, tip, base - side],
                color,
                Stroke::NONE,
            ));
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
        Self {
            tree_entry: false,
            depth: 0,
            chevron: None,
            label,
            color: None,
            strong: false,
            hint: None,
            selected: false,
            right: None,
            guides: true,
        }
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

/// 测试用：逐帧驱动界面、模拟鼠标点击。
#[cfg(test)]
pub mod uitest {
    use eframe::egui::{self, Pos2, Rect, Ui, Vec2};

    pub fn frame(ctx: &egui::Context, events: Vec<egui::Event>, f: &mut dyn FnMut(&mut Ui)) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 300.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| f(ui));
        out.textures_delta.clear();
    }

    /// 在 `pos` 点一下（移动、按下、松开各一帧），返回松开那一帧 `draw` 的结果（点击事件在这一帧才会被控件读到）。
    pub fn click<R: Default>(
        ctx: &egui::Context,
        pos: Pos2,
        draw: &mut dyn FnMut(&mut Ui) -> R,
    ) -> R {
        let btn = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(ctx, vec![egui::Event::PointerMoved(pos)], &mut |ui| {
            draw(ui);
        });
        frame(ctx, vec![btn(true)], &mut |ui| {
            draw(ui);
        });
        let mut out = R::default();
        frame(ctx, vec![btn(false)], &mut |ui| out = draw(ui));
        out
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
        painter.rect_filled(
            rect.shrink2(Vec2::new(0.0, 1.0)),
            5.0,
            visuals.selection.bg_fill,
        );
    } else if hover {
        painter.rect_filled(
            rect.shrink2(Vec2::new(0.0, 1.0)),
            5.0,
            visuals.widgets.hovered.weak_bg_fill,
        );
    }
    let base = visuals.text_color();
    // 缩进线
    if r.guides {
        let stroke = Stroke::new(
            1.0,
            visuals
                .widgets
                .noninteractive
                .bg_stroke
                .color
                .gamma_multiply(0.7),
        );
        for d in 0..r.depth {
            let x = rect.left() + 10.0 + d as f32 * INDENT;
            painter.vline(x, rect.y_range(), stroke);
        }
    }
    // 靠右：悬停按钮，然后是小字
    let mut right_x = rect.right() - 6.0;
    if hover && !actions.is_empty() {
        for (i, (glyph, tip)) in actions.iter().enumerate() {
            let ar = Rect::from_min_size(
                Pos2::new(right_x - 20.0, rect.top() + 1.0),
                Vec2::new(20.0, ROW_H - 2.0),
            );
            let id = response.id.with(("action", i));
            let ar_resp = ui.interact(ar, id, Sense::click()).on_hover_text(*tip);
            if ar_resp.hovered() {
                painter.rect_filled(ar, 3.0, visuals.widgets.hovered.bg_fill);
            }
            painter.text(
                ar.center(),
                egui::Align2::CENTER_CENTER,
                *glyph,
                body_font(ui),
                base,
            );
            if ar_resp.clicked() {
                action = Some(i);
            }
            right_x -= 22.0;
        }
    }
    if let Some((text, color)) = r.right {
        let g = one_line(ui, 80.0, &[(text, small_font(ui), color)]);
        let w = g.size().x;
        painter.galley(
            Pos2::new(right_x - w, rect.center().y - g.size().y / 2.0),
            g,
            color,
        );
        right_x -= w + 6.0;
    }
    // 折叠箭头与名字
    let mut x = rect.left() + 6.0 + r.depth as f32 * INDENT;
    if let Some(open) = r.chevron {
        let c = Pos2::new(x + 5.0, rect.center().y);
        let pts = if open {
            vec![
                c + Vec2::new(-3.5, -2.0),
                c + Vec2::new(3.5, -2.0),
                c + Vec2::new(0.0, 2.5),
            ]
        } else {
            vec![
                c + Vec2::new(-2.0, -3.5),
                c + Vec2::new(-2.0, 3.5),
                c + Vec2::new(2.5, 0.0),
            ]
        };
        painter.add(egui::Shape::convex_polygon(
            pts,
            base.gamma_multiply(0.85),
            Stroke::NONE,
        ));
    }
    x += 14.0;
    if r.tree_entry {
        let c = Pos2::new(x + 6.0, rect.center().y);
        if r.chevron.is_some() {
            let blue = Color32::from_rgb(105, 151, 224);
            painter.rect_filled(
                Rect::from_min_size(c - Vec2::new(7.0, 6.0), Vec2::new(7.0, 5.0)),
                1.5,
                blue,
            );
            painter.rect_filled(
                Rect::from_min_size(c - Vec2::new(7.0, 4.0), Vec2::new(14.0, 10.0)),
                2.0,
                blue,
            );
        } else {
            paint_document(&painter, c, r.label);
        }
        x += 20.0;
    }
    let label_color = r.color.unwrap_or(if r.selected {
        visuals.selection.stroke.color
    } else {
        base
    });
    let font = if r.strong {
        egui::FontId::new(body_font(ui).size, egui::FontFamily::Proportional)
    } else {
        body_font(ui)
    };
    let mut parts: Vec<(&str, FontId, Color32)> = vec![(r.label, font, label_color)];
    let hint_text;
    if let Some(h) = r.hint.filter(|h| !h.is_empty()) {
        hint_text = format!("  {h}");
        parts.push((&hint_text, small_font(ui), base.gamma_multiply(0.5)));
    }
    let g = one_line(ui, right_x - x - 4.0, &parts);
    painter.galley(
        Pos2::new(x, rect.center().y - g.size().y / 2.0),
        g,
        label_color,
    );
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

/// 编辑区上方的标签页：激活的有顶部强调线，关闭按钮常驻（和 Chrome 一样），未保存的显示圆点。
pub fn tabs(ui: &mut Ui, specs: &[TabSpec]) -> TabsOut {
    let mut out = TabsOut::default();
    let visuals = ui.visuals().clone();
    egui::ScrollArea::horizontal()
        .id_salt("tab-strip")
        .auto_shrink([false, true])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (i, t) in specs.iter().enumerate() {
                    let g_probe = one_line(
                        ui,
                        1000.0,
                        &[(t.title, body_font(ui), visuals.text_color())],
                    );
                    let w = (g_probe.size().x + 60.0).clamp(96.0, 220.0);
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, TAB_H), Sense::click());
                    let hover = resp.hovered() || ui.rect_contains_pointer(rect);
                    let bg = if t.active {
                        visuals.extreme_bg_color
                    } else {
                        visuals.faint_bg_color
                    };
                    let painter = ui.painter_at(rect);
                    painter.rect_filled(
                        rect,
                        0.0,
                        if hover && !t.active {
                            visuals.widgets.hovered.weak_bg_fill
                        } else {
                            bg
                        },
                    );
                    painter.vline(
                        rect.right(),
                        rect.y_range(),
                        Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color),
                    );
                    if t.active {
                        painter.hline(rect.x_range(), rect.top() + 1.0, Stroke::new(2.0, ACCENT));
                    }
                    let close_rect = Rect::from_center_size(
                        Pos2::new(rect.right() - 14.0, rect.center().y),
                        Vec2::splat(18.0),
                    );
                    let close = ui.interact(close_rect, resp.id.with("close"), Sense::click());
                    let color = if t.active {
                        visuals.text_color()
                    } else {
                        visuals.text_color().gamma_multiply(0.7)
                    };
                    paint_document(
                        &painter,
                        rect.left_center() + Vec2::new(16.0, 0.0),
                        t.tooltip,
                    );
                    let g = one_line(ui, w - 54.0, &[(t.title, body_font(ui), color)]);
                    painter.galley(
                        Pos2::new(rect.left() + 28.0, rect.center().y - g.size().y / 2.0),
                        g,
                        color,
                    );
                    if close.hovered() {
                        painter.rect_filled(close_rect, 3.0, visuals.widgets.hovered.bg_fill);
                    }
                    if t.dirty && !close.hovered() {
                        painter.circle_filled(close_rect.center(), 4.0, color);
                    } else {
                        for dy in [-3.5, 3.5] {
                            let d = Vec2::new(3.5, dy);
                            painter.line_segment(
                                [close_rect.center() - d, close_rect.center() + d],
                                Stroke::new(1.3, color),
                            );
                        }
                    }
                    resp.on_hover_text(t.tooltip);
                    if close.clicked() {
                        out.close = Some(i);
                    } else if ui.rect_contains_pointer(rect)
                        && ui.input(|inp| inp.pointer.primary_clicked())
                    {
                        out.activate = Some(i);
                    }
                }
            });
        });
    out
}

// ───────────── 会话标签（右侧 AI 栏 / 底部终端）─────────────

/// “需要处理”的提醒色
pub const ATTENTION: Color32 = Color32::from_rgb(245, 140, 30);

pub const SESSION_TAB_H: f32 = 32.0;
const SESSION_TAB_MIN_W: f32 = 84.0;
const SESSION_TAB_MAX_W: f32 = 190.0;

pub struct SessionTab<'a> {
    /// 会话号：事件回报的就是它，不是下标
    pub id: u64,
    pub title: &'a str,
    pub tooltip: &'a str,
    pub active: bool,
    /// 进程还在跑：标签左侧的小圆点是绿色，否则是灰色
    pub running: bool,
    /// 干完活停下来了、用户还没看过：圆点变成橙色
    pub attention: bool,
}

#[derive(Default)]
pub struct SessionTabsOut {
    pub activate: Option<u64>,
    pub close: Option<u64>,
}

/// 一个会话一个标签，横向排在面板顶部（和 VS Code 终端面板一样）：激活的有顶部强调线，底色与终端相同，
/// 标签太多时横向滚动，选中的标签会被滚进可见范围。右键菜单内容由 `menu(会话号, ui)` 提供。
/// `id_salt` 区分同一界面里的多条标签（AI 栏、底部终端）。
pub fn session_tabs(
    ui: &mut Ui,
    id_salt: &str,
    specs: &[SessionTab],
    mut menu: impl FnMut(u64, &mut Ui),
) -> SessionTabsOut {
    let mut out = SessionTabsOut::default();
    let visuals = ui.visuals().clone();
    let last_id = ui.scope_id().with((id_salt, "last-active"));
    let last_active: Option<u64> = ui.data(|d| d.get_temp(last_id));
    egui::ScrollArea::horizontal()
        .id_salt((id_salt, "scroll"))
        .auto_shrink([false, true])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for t in specs {
                    let probe = one_line(
                        ui,
                        1000.0,
                        &[(t.title, body_font(ui), visuals.text_color())],
                    );
                    let w = (probe.size().x + 54.0).clamp(SESSION_TAB_MIN_W, SESSION_TAB_MAX_W);
                    let (rect, resp) =
                        ui.allocate_exact_size(Vec2::new(w, SESSION_TAB_H), Sense::click());
                    #[cfg(test)]
                    probe::push(rect);
                    let hover = resp.hovered() || ui.rect_contains_pointer(rect);
                    let bg = if t.active {
                        visuals.extreme_bg_color
                    } else {
                        visuals.faint_bg_color
                    };
                    let painter = ui.painter_at(rect);
                    painter.rect_filled(
                        rect,
                        0.0,
                        if hover && !t.active {
                            visuals.widgets.hovered.weak_bg_fill
                        } else {
                            bg
                        },
                    );
                    painter.vline(
                        rect.right(),
                        rect.y_range(),
                        Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color),
                    );
                    if t.active {
                        painter.hline(rect.x_range(), rect.top() + 1.0, Stroke::new(2.0, ACCENT));
                    }
                    let color = if t.active {
                        visuals.text_color()
                    } else {
                        visuals.text_color().gamma_multiply(0.7)
                    };
                    let dot = if t.attention {
                        ATTENTION
                    } else if t.running {
                        REMOTE_ACCENT
                    } else {
                        visuals.text_color().gamma_multiply(0.35)
                    };
                    let radius = if t.attention { 4.5 } else { 3.5 };
                    painter.circle_filled(
                        Pos2::new(rect.left() + 14.0, rect.center().y),
                        radius,
                        dot,
                    );
                    let g = one_line(ui, w - 50.0, &[(t.title, body_font(ui), color)]);
                    painter.galley(
                        Pos2::new(rect.left() + 26.0, rect.center().y - g.size().y / 2.0),
                        g,
                        color,
                    );
                    let close_rect = Rect::from_center_size(
                        Pos2::new(rect.right() - 14.0, rect.center().y),
                        Vec2::splat(18.0),
                    );
                    let close = ui.interact(close_rect, resp.id.with("close"), Sense::click());
                    if close.hovered() {
                        painter.rect_filled(close_rect, 3.0, visuals.widgets.hovered.bg_fill);
                    }
                    {
                        for dy in [-3.5, 3.5] {
                            let d = Vec2::new(3.5, dy);
                            painter.line_segment(
                                [close_rect.center() - d, close_rect.center() + d],
                                Stroke::new(1.3, color),
                            );
                        }
                    }
                    if t.active && last_active != Some(t.id) {
                        resp.scroll_to_me(None);
                    }
                    resp.context_menu(|ui| menu(t.id, ui));
                    resp.on_hover_text(t.tooltip);
                    if close.clicked() {
                        out.close = Some(t.id);
                    } else if ui.rect_contains_pointer(rect)
                        && ui.input(|inp| inp.pointer.primary_clicked())
                    {
                        out.activate = Some(t.id);
                    }
                }
            });
        });
    ui.data_mut(|d| match specs.iter().find(|t| t.active) {
        Some(t) => {
            d.insert_temp(last_id, t.id);
        }
        None => {
            d.remove::<u64>(last_id);
        }
    });
    out
}

// ───────────── 状态栏里的额度小胶囊 ─────────────

pub const QUOTA_CHIP_H: f32 = 16.0;

/// 额度组里的一段：`5h 43%`，底色按已用比例从左往右填充。
pub struct ChipSegment<'a> {
    pub label: &'a str,
    pub value: &'a str,
    pub fill: Option<f32>,
    /// 0 正常（绿），1 偏高（黄），2 将尽（红）
    pub level: u8,
}

/// 状态栏里一个工具的额度：`名字` + 每个窗口一小段胶囊。整组是一个控件，悬停看详情。
/// `stale` 有值表示最近一次刷新失败（数据可能是旧的），名字前画一个这个颜色的小圆点。
pub fn quota_group(
    ui: &mut Ui,
    name: &str,
    segments: &[ChipSegment],
    name_color: Color32,
    label_color: Color32,
    value_color: Color32,
    stale: Option<Color32>,
) -> Response {
    let font = small_font(ui);
    let dark = ui.visuals().dark_mode;
    let name_g = one_line(ui, 300.0, &[(name, font.clone(), name_color)]);
    let seg_g: Vec<_> = segments
        .iter()
        .map(|s| {
            let value_c = if s.level == 2 {
                if dark {
                    Color32::from_rgb(255, 170, 160)
                } else {
                    Color32::from_rgb(185, 28, 28)
                }
            } else {
                value_color
            };
            one_line(
                ui,
                300.0,
                &[
                    (s.label, font.clone(), label_color),
                    (
                        if s.label.is_empty() || s.value.is_empty() {
                            ""
                        } else {
                            " "
                        },
                        font.clone(),
                        label_color,
                    ),
                    (s.value, font.clone(), value_c),
                ],
            )
        })
        .collect();
    let (name_gap, seg_gap, pad): (f32, f32, f32) = (6.0, 4.0, 7.0);
    let dot_w = if stale.is_some() { 10.0 } else { 0.0 };
    let total = dot_w
        + name_g.size().x
        + seg_g
            .iter()
            .enumerate()
            .map(|(i, g)| if i == 0 { name_gap } else { seg_gap } + g.size().x + pad * 2.0)
            .sum::<f32>();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(total, QUOTA_CHIP_H), Sense::hover());
    #[cfg(test)]
    probe::push(rect);
    let p = ui.painter_at(rect);
    if let Some(c) = stale {
        p.circle_filled(Pos2::new(rect.left() + 3.5, rect.center().y), 3.0, c);
    }
    p.galley(
        Pos2::new(rect.left() + dot_w, rect.center().y - name_g.size().y / 2.0),
        name_g.clone(),
        name_color,
    );
    let radius = QUOTA_CHIP_H / 2.0;
    let mut x = rect.left() + dot_w + name_g.size().x + name_gap;
    for (s, g) in segments.iter().zip(seg_g) {
        let r = Rect::from_min_size(
            Pos2::new(x, rect.top()),
            Vec2::new(g.size().x + pad * 2.0, QUOTA_CHIP_H),
        );
        let hover = resp.hovered();
        p.rect_filled(
            r,
            radius,
            if dark {
                Color32::from_white_alpha(if hover { 30 } else { 20 })
            } else {
                Color32::from_black_alpha(if hover { 24 } else { 14 })
            },
        );
        if let Some(f) = s.fill.filter(|f| *f > 0.0) {
            let color = match s.level {
                2 => Color32::from_rgba_unmultiplied(255, 120, 110, 135),
                1 => Color32::from_rgba_unmultiplied(230, 190, 90, 120),
                _ => Color32::from_rgba_unmultiplied(90, 190, 130, 105),
            };
            let part = Rect::from_min_size(
                r.min,
                Vec2::new((r.width() * f.clamp(0.0, 1.0)).max(radius), r.height()),
            );
            p.with_clip_rect(part).rect_filled(r, radius, color);
        }
        p.galley(
            Pos2::new(r.left() + pad, r.center().y - g.size().y / 2.0),
            g,
            value_color,
        );
        x = r.right() + seg_gap;
    }
    resp
}

// ───────────── 项目标签栏（Chrome 风格） ─────────────

pub const PROJECT_TAB_H: f32 = 36.0;
/// 标签里 CLI 图标连同右侧间距占的宽度
const CLI_ICON_W: f32 = crate::cli_icon::SIZE + 4.0;

/// 标签栏的底色：浅色主题下比顶栏明显深一档，激活的标签（与顶栏同色）才一眼能看出来。
pub fn project_strip_fill(v: &egui::Visuals) -> Color32 {
    crate::theme::Palette::for_mode(v.dark_mode).project_strip_bg
}

pub struct ProjectTab<'a> {
    pub title: &'a str,
    pub tooltip: &'a str,
    pub active: bool,
    /// 有未保存的修改：关闭处显示圆点
    pub dirty: bool,
    /// 目录已不存在：标题变灰
    pub missing: bool,
    /// 远程宿主机标签：带显示器图标，激活线用绿色
    pub remote: bool,
    /// 项目里有 AI 会话需要处理：标题前画橙点
    pub attention: bool,
    /// 项目当前 AI 会话的工具名：标题前画它的图标
    pub cli: Option<&'a str>,
}

#[derive(Default)]
pub struct ProjectTabsOut {
    pub activate: Option<usize>,
    pub close: Option<usize>,
    pub new: bool,
    /// 点了"连接远程宿主机"
    pub new_remote: bool,
}

/// 窗口顶部的项目标签栏：激活的标签与下方顶栏同色相连，其余标签放在底色条上；
/// 标签放不下时整体等比变窄（最窄 56 点），关闭按钮常驻（窄于 72 点时不画），中键也能关闭；
/// 末尾的 ＋ 打开目录，没有任何项目时 ＋ 旁边带文字提示。
pub fn project_tabs(
    ui: &mut Ui,
    specs: &[ProjectTab],
    new_tip: &str,
    empty_label: &str,
    remote_tip: &str,
) -> ProjectTabsOut {
    let mut out = ProjectTabsOut::default();
    let visuals = ui.visuals().clone();
    let strip_bg = project_strip_fill(&visuals);
    let active_bg = visuals.extreme_bg_color;
    let sep = visuals.widgets.noninteractive.bg_stroke.color;
    let plus_w = if specs.is_empty() {
        30.0 + one_line(
            ui,
            1000.0,
            &[(empty_label, body_font(ui), visuals.text_color())],
        )
        .size()
        .x + 12.0
    } else {
        34.0
    };
    let remote_w = 34.0;
    // macOS 合并系统标题栏后，左侧留出红黄绿交通灯的安全区
    let left_pad = if cfg!(target_os = "macos") { 76.0 } else { 8.0 };
    let room = (ui.available_width() - plus_w - remote_w - left_pad - 8.0).max(56.0);
    let natural: Vec<f32> = specs
        .iter()
        .map(|t| {
            (one_line(
                ui,
                1000.0,
                &[(t.title, body_font(ui), visuals.text_color())],
            )
            .size()
            .x + 56.0
                + if t.remote { 16.0 } else { 0.0 }
                + if t.attention { 14.0 } else { 0.0 }
                + if t.cli.is_some() { CLI_ICON_W } else { 0.0 })
            .clamp(110.0, 236.0)
        })
        .collect();
    let total: f32 = natural.iter().sum();
    let scale = if total > room { room / total } else { 1.0 };
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    ui.horizontal(|ui| {
        ui.add_space(left_pad);
        for (i, t) in specs.iter().enumerate() {
            let w = (natural[i] * scale).max(56.0);
            let (slot, resp) = ui.allocate_exact_size(Vec2::new(w, PROJECT_TAB_H), Sense::click());
            #[cfg(test)]
            probe::push(slot);
            let rect = Rect::from_min_max(slot.min + Vec2::new(0.0, 4.0), slot.max);
            let hover = ui.rect_contains_pointer(rect);
            let painter = ui.painter_at(slot);
            let radius = egui::CornerRadius {
                nw: 9,
                ne: 9,
                sw: 0,
                se: 0,
            };
            if t.active {
                painter.rect_filled(rect, radius, active_bg);
                painter.rect_filled(
                    Rect::from_min_max(
                        rect.min + Vec2::new(9.0, 0.0),
                        Pos2::new(rect.right() - 9.0, rect.top() + 2.5),
                    ),
                    1.0,
                    if t.remote { REMOTE_ACCENT } else { ACCENT },
                );
            } else if hover {
                painter.rect_filled(
                    rect.shrink2(Vec2::new(2.0, 0.0)),
                    radius,
                    strip_bg.lerp_to_gamma(active_bg, 0.55),
                );
            } else if i + 1 < specs.len() && !specs[i + 1].active {
                painter.vline(
                    rect.right(),
                    Rect::from_center_size(
                        Pos2::new(rect.right(), rect.center().y),
                        Vec2::new(0.0, 16.0),
                    )
                    .y_range(),
                    Stroke::new(1.0, sep),
                );
            }
            let base = if t.missing {
                visuals.text_color().gamma_multiply(0.45)
            } else {
                visuals.text_color()
            };
            let color = if t.active {
                if t.missing {
                    base
                } else {
                    visuals.strong_text_color()
                }
            } else {
                base.gamma_multiply(0.62)
            };
            let close_rect = Rect::from_center_size(
                Pos2::new(rect.right() - 16.0, rect.center().y),
                Vec2::splat(18.0),
            );
            let close = ui.interact(close_rect, resp.id.with("close"), Sense::click());
            let text_right = rect.right() - if w >= 72.0 { 30.0 } else { 8.0 };
            let mut text_left = rect.left() + if t.remote { 32.0 } else { 14.0 };
            if t.attention {
                painter.circle_filled(Pos2::new(text_left + 3.0, rect.center().y), 4.5, ATTENTION);
                text_left += 14.0;
            }
            // 标签窄到放不下时不画，免得盖住 ×
            if let Some(tool) = t.cli {
                if text_left + crate::cli_icon::SIZE <= text_right {
                    let c = Pos2::new(text_left + crate::cli_icon::SIZE / 2.0, rect.center().y);
                    crate::cli_icon::paint(ui.ctx(), &painter, c, tool);
                    text_left += CLI_ICON_W;
                }
            }
            if t.remote {
                paint_monitor(
                    &painter,
                    Pos2::new(rect.left() + 21.0, rect.center().y),
                    color,
                );
            }
            let g = one_line(
                ui,
                (text_right - text_left).max(1.0),
                &[(t.title, body_font(ui), color)],
            );
            painter.galley(
                Pos2::new(text_left, rect.center().y - g.size().y / 2.0),
                g,
                color,
            );
            if w >= 72.0 {
                if close.hovered() {
                    painter.rect_filled(close_rect, 9.0, visuals.widgets.hovered.bg_fill);
                }
                if t.dirty && !close.hovered() {
                    painter.circle_filled(close_rect.center(), 4.0, color);
                } else {
                    for dy in [-3.5, 3.5] {
                        let d = Vec2::new(3.5, dy);
                        painter.line_segment(
                            [close_rect.center() - d, close_rect.center() + d],
                            Stroke::new(1.3, color),
                        );
                    }
                }
            }
            resp.clone().on_hover_text(t.tooltip);
            if (close.clicked() && w >= 72.0) || resp.middle_clicked() {
                out.close = Some(i);
            } else if hover && !close.hovered() && ui.input(|inp| inp.pointer.primary_clicked()) {
                out.activate = Some(i);
            }
        }
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(plus_w, PROJECT_TAB_H), Sense::click());
        #[cfg(test)]
        probe::push(rect);
        let btn = Rect::from_min_max(
            rect.min + Vec2::new(4.0, 7.0),
            Pos2::new(rect.right() - 2.0, rect.bottom() - 3.0),
        );
        let painter = ui.painter_at(rect);
        if resp.hovered() {
            painter.rect_filled(btn, 8.0, visuals.widgets.hovered.weak_bg_fill);
        }
        let color = visuals.text_color().gamma_multiply(0.75);
        let c = Pos2::new(btn.left() + 13.0, btn.center().y);
        painter.hline(c.x - 5.0..=c.x + 5.0, c.y, Stroke::new(1.5, color));
        painter.vline(c.x, c.y - 5.0..=c.y + 5.0, Stroke::new(1.5, color));
        if specs.is_empty() {
            let g = one_line(ui, plus_w - 30.0, &[(empty_label, body_font(ui), color)]);
            painter.galley(
                Pos2::new(btn.left() + 26.0, btn.center().y - g.size().y / 2.0),
                g,
                color,
            );
        }
        if resp.on_hover_text(new_tip).clicked() {
            out.new = true;
        }
        // 分隔“新建/打开项目”与“连接远程宿主机”
        let sep_x = rect.right();
        painter.vline(
            sep_x,
            Rect::from_center_size(Pos2::new(sep_x, btn.center().y), Vec2::new(0.0, 14.0))
                .y_range(),
            Stroke::new(1.0, sep),
        );
        // 连接远程宿主机
        let (rect, resp) =
            ui.allocate_exact_size(Vec2::new(remote_w, PROJECT_TAB_H), Sense::click());
        #[cfg(test)]
        probe::push(rect);
        let btn = Rect::from_min_max(
            rect.min + Vec2::new(2.0, 7.0),
            Pos2::new(rect.right() - 4.0, rect.bottom() - 3.0),
        );
        if resp.hovered() {
            ui.painter_at(rect)
                .rect_filled(btn, 8.0, visuals.widgets.hovered.weak_bg_fill);
        }
        paint_monitor(
            &ui.painter_at(rect),
            btn.center(),
            visuals.text_color().gamma_multiply(0.75),
        );
        if resp.on_hover_text(remote_tip).clicked() {
            out.new_remote = true;
        }
        // macOS 合并标题栏后，标签栏右侧空白区支持拖拽移动窗口与双击缩放
        if cfg!(target_os = "macos") {
            let drag_w = ui.available_width();
            if drag_w > 0.0 {
                let (_, drag) = ui
                    .allocate_exact_size(Vec2::new(drag_w, PROJECT_TAB_H), Sense::click_and_drag());
                if drag.drag_started_by(egui::PointerButton::Primary) {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if drag.double_clicked() {
                    let maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                }
            }
        }
    });
    out
}

/// 远程宿主机的强调色（激活标签的顶线）：和本机项目的蓝色区分开。
pub const REMOTE_ACCENT: Color32 = Color32::from_rgb(34, 160, 98);

/// 小显示器图标：屏幕外框 + 底座。
pub fn paint_monitor(p: &egui::Painter, c: Pos2, color: Color32) {
    let stroke = Stroke::new(1.3, color);
    let screen = Rect::from_center_size(c - Vec2::new(0.0, 1.5), Vec2::new(13.0, 9.0));
    p.rect_stroke(screen, 1.5, stroke, egui::StrokeKind::Inside);
    p.line_segment(
        [
            Pos2::new(c.x, screen.bottom()),
            Pos2::new(c.x, screen.bottom() + 3.0),
        ],
        stroke,
    );
    p.line_segment(
        [
            Pos2::new(c.x - 3.5, screen.bottom() + 3.0),
            Pos2::new(c.x + 3.5, screen.bottom() + 3.0),
        ],
        stroke,
    );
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
        parts.push((
            s.to_string(),
            if i + 1 == segs.len() {
                visuals.text_color()
            } else {
                dim
            },
        ));
    }
    let refs: Vec<(&str, FontId, Color32)> = parts
        .iter()
        .map(|(t, c)| (t.as_str(), small_font(ui), *c))
        .collect();
    let g = one_line(ui, width, &refs);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, g.size().y + 6.0), Sense::hover());
    ui.painter_at(rect).galley(
        Pos2::new(rect.left() + 4.0, rect.center().y - g.size().y / 2.0),
        g,
        dim,
    );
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
    p.rect_stroke(
        Rect::from_center_size(c, Vec2::new(10.0, 13.0)),
        1.5,
        s,
        egui::StrokeKind::Middle,
    );
    for y in [-1.5, 1.5] {
        p.hline(c.x - 2.5..=c.x + 2.5, c.y + y, s);
    }
}

/// 用线条画的小按钮图标：界面字体里不一定有 ✕ ↑ ↓ 这些符号，缺了就是一个方块。
#[derive(Clone, Copy)]
pub enum Glyph {
    Up,
    Down,
    Close,
    Collapsed,
    Expanded,
}

pub const GLYPH_BUTTON: f32 = 22.0;

pub fn glyph_button(ui: &mut Ui, glyph: Glyph, enabled: bool) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(GLYPH_BUTTON), sense);
    let visuals = ui.visuals();
    if enabled && response.hovered() {
        ui.painter()
            .rect_filled(rect, 5.0, visuals.widgets.hovered.weak_bg_fill);
    }
    let color = if enabled {
        visuals.text_color()
    } else {
        visuals.weak_text_color().gamma_multiply(0.5)
    };
    let stroke = Stroke::new(1.6, color);
    let c = rect.center();
    let at = |x: f32, y: f32| c + Vec2::new(x, y);
    let lines: &[[Pos2; 2]] = &match glyph {
        Glyph::Up => [
            [at(-4.5, 2.0), at(0.0, -2.5)],
            [at(0.0, -2.5), at(4.5, 2.0)],
        ],
        Glyph::Down => [
            [at(-4.5, -2.0), at(0.0, 2.5)],
            [at(0.0, 2.5), at(4.5, -2.0)],
        ],
        Glyph::Close => [
            [at(-4.0, -4.0), at(4.0, 4.0)],
            [at(4.0, -4.0), at(-4.0, 4.0)],
        ],
        Glyph::Collapsed => [
            [at(-2.0, -4.5), at(2.5, 0.0)],
            [at(2.5, 0.0), at(-2.0, 4.5)],
        ],
        Glyph::Expanded => [
            [at(-4.5, -2.0), at(0.0, 2.5)],
            [at(0.0, 2.5), at(4.5, -2.0)],
        ],
    };
    for line in lines {
        ui.painter().line_segment(*line, stroke);
    }
    response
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
    let (a, b, d) = (
        c + Vec2::new(-4.0, -7.0) * k,
        c + Vec2::new(-4.0, 7.0) * k,
        c + Vec2::new(5.0, -3.0) * k,
    );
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

/// 克隆仓库图标：前后错开的双圆角矩形（复制/克隆语义），避免与通用“下载”图标混淆。
pub fn paint_clone_icon(p: &egui::Painter, c: Pos2, color: Color32) {
    let s = Stroke::new(1.5, color);
    // 后层轮廓（左上角露出 L 形边）
    let back = Rect::from_center_size(c + Vec2::new(-2.5, -2.5), Vec2::new(11.0, 12.0));
    p.line_segment([back.left_bottom(), back.left_top()], s);
    p.line_segment([back.left_top(), back.right_top()], s);
    // 前层圆角框（仓库/副本主体）
    let front = Rect::from_center_size(c + Vec2::new(2.0, 2.0), Vec2::new(11.0, 12.0));
    p.rect_stroke(front, 2.0, s, egui::StrokeKind::Inside);
    // 前层内部的小加号（新建本地副本）
    let fc = front.center();
    p.hline(fc.x - 2.6..=fc.x + 2.6, fc.y, s);
    p.vline(fc.x, fc.y - 2.6..=fc.y + 2.6, s);
}

/// 图标栏里的一个按钮：激活时高亮背景；`badge` 是右上角的数字。
pub fn activity_button(
    ui: &mut Ui,
    active: bool,
    badge: usize,
    tip: &str,
    paint: impl FnOnce(&egui::Painter, Pos2, Color32),
) -> Response {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), tip));
    let visuals = ui.visuals().clone();
    let color = if active {
        visuals.selection.stroke.color
    } else {
        visuals.text_color()
    };
    let painter = ui.painter_at(rect);
    if active {
        painter.rect_filled(
            Rect::from_center_size(rect.center(), Vec2::splat(36.0)),
            9.0,
            visuals.selection.bg_fill,
        );
    } else if resp.hovered() {
        painter.rect_filled(
            Rect::from_center_size(rect.center(), Vec2::splat(36.0)),
            9.0,
            visuals.widgets.hovered.weak_bg_fill,
        );
    }
    paint(&painter, rect.center(), color);
    if badge > 0 {
        let c = Pos2::new(rect.right() - 11.0, rect.top() + 12.0);
        let text = if badge > 99 {
            "99+".to_string()
        } else {
            badge.to_string()
        };
        let w = (text.len() as f32 * 6.0 + 8.0).max(16.0);
        painter.rect_filled(Rect::from_center_size(c, Vec2::new(w, 14.0)), 7.0, ACCENT);
        painter.text(
            c,
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(10.0),
            Color32::WHITE,
        );
    }
    resp.on_hover_text(tip)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(w: f32, h: f32, f: impl FnOnce(&mut Ui)) {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h))),
            ..Default::default()
        };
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
                    assert!(
                        (out.response.rect.height() - ROW_H).abs() < 0.01,
                        "每行恰好一行高"
                    );
                    assert!(
                        out.response.rect.width() <= avail + 0.5,
                        "行宽 {} 超出可用宽度 {avail}",
                        out.response.rect.width()
                    );
                    ys.push(out.response.rect.top());
                }
                assert!(
                    ys.windows(2).all(|w| (w[1] - w[0] - ROW_H).abs() < 0.01),
                    "自上而下紧挨着排：{ys:?}"
                );
                let used = ui.min_rect();
                assert!(
                    used.height() <= 4.0 * ROW_H + 0.5 && used.width() <= avail + 0.5,
                    "内容 {:?} 不能比 4 行更高或比可用宽度更宽",
                    used.size()
                );
                assert!((ys[0] - top).abs() < 0.01, "第一行贴着顶部");
            });
        }
    }

    #[test]
    fn tab_strip_is_one_tab_high_even_with_many_long_tabs() {
        run(500.0, 600.0, |ui| {
            let titles: Vec<String> = (0..12)
                .map(|i| format!("a-pretty-long-file-name-number-{i}.rs"))
                .collect();
            let specs: Vec<TabSpec> = titles
                .iter()
                .enumerate()
                .map(|(i, t)| TabSpec {
                    title: t,
                    tooltip: t,
                    active: i == 3,
                    dirty: i == 5,
                })
                .collect();
            let before = ui.cursor().top();
            let out = tabs(ui, &specs);
            assert!(out.activate.is_none() && out.close.is_none());
            let h = ui.min_rect().height() - (before - ui.min_rect().top());
            assert!(h <= TAB_H + 14.0, "标签条高度 {h}");
            assert!(
                ui.min_rect().width() <= 500.0 + 0.5,
                "标签太多时横向滚动，不撑宽"
            );
        });
    }

    #[test]
    fn quota_groups_are_one_small_pill_high_and_stay_in_a_row() {
        run(900.0, 100.0, |ui| {
            let _ = probe::take();
            ui.horizontal(|ui| {
                let two = [
                    ChipSegment {
                        label: "5h",
                        value: "43%",
                        fill: Some(0.43),
                        level: 0,
                    },
                    ChipSegment {
                        label: "7d",
                        value: "92%",
                        fill: Some(0.92),
                        level: 2,
                    },
                ];
                let cost = [
                    ChipSegment {
                        label: "24h",
                        value: "232",
                        fill: None,
                        level: 0,
                    },
                    ChipSegment {
                        label: "7d",
                        value: "2118",
                        fill: None,
                        level: 0,
                    },
                ];
                let none = [ChipSegment {
                    label: "",
                    value: "—",
                    fill: None,
                    level: 0,
                }];
                for (name, segs) in [
                    ("claude", &two[..]),
                    ("codex", &two[..]),
                    ("agy", &two[..]),
                    ("codebuddy", &cost[..]),
                    ("x", &none[..]),
                ] {
                    quota_group(
                        ui,
                        name,
                        segs,
                        Color32::GRAY,
                        Color32::GRAY,
                        Color32::WHITE,
                        if name == "x" {
                            Some(Color32::YELLOW)
                        } else {
                            None
                        },
                    );
                }
            });
            let groups = probe::take();
            assert_eq!(groups.len(), 5);
            assert!(
                groups
                    .iter()
                    .all(|r| (r.height() - QUOTA_CHIP_H).abs() < 0.01),
                "{groups:?}"
            );
            assert!(
                groups.windows(2).all(|w| w[0].right() <= w[1].left() + 0.5
                    && (w[0].center().y - w[1].center().y).abs() < 0.5),
                "{groups:?}"
            );
            assert!(
                groups[4].right() < 900.0,
                "五组应该放得进 900 点宽：{groups:?}"
            );
        });
    }

    #[test]
    fn breadcrumb_and_icons_do_not_take_more_than_a_line() {
        run(300.0, 400.0, |ui| {
            ui.set_max_width(180.0);
            let top = ui.min_rect().top();
            breadcrumb(
                ui,
                "crates/rd-host-ui/src/some/very/deeply/nested/directory/with/a-long-name.rs",
            );
            assert!(
                ui.min_rect().height() - (ui.min_rect().top() - top) < 30.0
                    && ui.min_rect().width() <= 180.5
            );
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
            paint_files_icon(&ui.painter_at(rect), rect.center(), Color32::WHITE);
            paint_branch_icon(&ui.painter_at(rect), rect.center(), 16.0, Color32::WHITE);
        });
    }

    use super::uitest::{click as click_at, frame};

    #[test]
    fn session_tabs_report_clicks_by_session_id_and_close_by_the_x() {
        // 标题足够长：每个标签都是最大宽度，位置可以直接算出来
        let long = "a-very-long-session-name-".repeat(6);
        let ids = [11_u64, 22, 33];
        let titles: Vec<String> = ids.iter().map(|i| format!("{long}{i}")).collect();
        let origin = std::cell::Cell::new(Pos2::ZERO);
        let draw = |ui: &mut Ui| -> SessionTabsOut {
            origin.set(ui.cursor().min);
            let specs: Vec<SessionTab> = ids
                .iter()
                .zip(&titles)
                .map(|(id, t)| SessionTab {
                    id: *id,
                    title: t,
                    tooltip: t,
                    active: *id == 11,
                    running: *id != 33,
                    attention: false,
                })
                .collect();
            session_tabs(ui, "t", &specs, |_, _| {})
        };
        let ctx = egui::Context::default();
        frame(&ctx, vec![], &mut |ui| {
            draw(ui);
        });
        let o = origin.get();
        let y = o.y + SESSION_TAB_H / 2.0;

        let out = click_at(
            &ctx,
            Pos2::new(o.x + SESSION_TAB_MAX_W + 60.0, y),
            &mut |ui| draw(ui),
        );
        assert_eq!(
            (out.activate, out.close),
            (Some(22), None),
            "点第二个标签：切到它的会话号，不是下标 1"
        );

        let out = click_at(
            &ctx,
            Pos2::new(o.x + SESSION_TAB_MAX_W * 3.0 - 14.0, y),
            &mut |ui| draw(ui),
        );
        assert_eq!(
            (out.activate, out.close),
            (None, Some(33)),
            "点第三个标签的 ×：只关它，不顺带激活"
        );

        let out = click_at(
            &ctx,
            Pos2::new(o.x + SESSION_TAB_MAX_W * 3.0 + 40.0, y),
            &mut |ui| draw(ui),
        );
        assert_eq!(
            (out.activate, out.close),
            (None, None),
            "点在标签外面什么也不报"
        );
    }

    #[test]
    fn session_tabs_stay_one_tab_high_and_scroll_when_there_are_many() {
        run(360.0, 400.0, |ui| {
            let titles: Vec<String> = (0..15)
                .map(|i| format!("claude-session-with-a-long-name-{i}"))
                .collect();
            let specs: Vec<SessionTab> = titles
                .iter()
                .enumerate()
                .map(|(i, t)| SessionTab {
                    id: i as u64,
                    title: t,
                    tooltip: t,
                    active: i == 9,
                    running: i % 2 == 0,
                    attention: false,
                })
                .collect();
            let top = ui.min_rect().top();
            let out = session_tabs(ui, "many", &specs, |_, _| {});
            assert!(out.activate.is_none() && out.close.is_none());
            let h = ui.min_rect().bottom() - top;
            assert!(h <= SESSION_TAB_H + 14.0, "标签条高度 {h}");
            assert!(
                ui.min_rect().width() <= 360.0 + 0.5,
                "标签太多时横向滚动，不撑宽面板：{}",
                ui.min_rect().width()
            );
        });
    }

    /// 画一帧（指针不在界面上），数出关闭按钮 × 的笔画数。
    fn close_strokes(draw: &mut dyn FnMut(&mut Ui)) -> usize {
        fn count(s: &egui::Shape) -> usize {
            match s {
                egui::Shape::Vec(v) => v.iter().map(count).sum(),
                // 只数斜线：＋ 和分隔线都是横平竖直的
                egui::Shape::LineSegment { points: [a, b], .. } => {
                    usize::from(a.x != b.x && a.y != b.y)
                }
                _ => 0,
            }
        }
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 300.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| draw(ui));
        out.textures_delta.clear();
        out.shapes.iter().map(|c| count(&c.shape)).sum()
    }

    #[test]
    fn inactive_tabs_keep_their_close_button() {
        // 两个标签、第一个激活：两个 ×，每个两笔
        let editor = close_strokes(&mut |ui| {
            let specs = [true, false].map(|active| TabSpec {
                title: "a.rs",
                tooltip: "a.rs",
                active,
                dirty: false,
            });
            tabs(ui, &specs);
        });
        let session = close_strokes(&mut |ui| {
            let specs = [(1, true), (2, false)].map(|(id, active)| SessionTab {
                id,
                title: "s",
                tooltip: "s",
                active,
                running: true,
                attention: false,
            });
            session_tabs(ui, "close", &specs, |_, _| {});
        });
        let project = close_strokes(&mut |ui| {
            let specs = [true, false].map(|active| ProjectTab {
                title: "p",
                tooltip: "p",
                active,
                dirty: false,
                missing: false,
                remote: false,
                attention: false,
                cli: None,
            });
            project_tabs(ui, &specs, "+", "+", "r");
        });
        assert_eq!((editor, session, project), (4, 4, 4));
    }

    #[test]
    fn a_project_tab_with_a_cli_icon_still_closes_by_the_x() {
        let ctx = egui::Context::default();
        let mut draw = |ui: &mut Ui| {
            let _ = probe::take();
            let specs = [ProjectTab {
                title: "a-project-name-long-enough-to-reach-the-widest-tab",
                tooltip: "p",
                active: true,
                dirty: false,
                missing: false,
                remote: false,
                attention: true,
                cli: Some("claude"),
            }];
            project_tabs(ui, &specs, "+", "+", "r")
        };
        uitest::frame(&ctx, vec![], &mut |ui| {
            draw(ui);
        });
        let slot = probe::take()[0];
        let x = Pos2::new(slot.right() - 16.0, slot.center().y + 2.0);
        let out = uitest::click(&ctx, x, &mut draw);
        assert_eq!((out.close, out.activate), (Some(0), None));
    }

    #[test]
    fn session_tabs_with_no_sessions_take_no_events() {
        run(300.0, 100.0, |ui| {
            let out = session_tabs(ui, "none", &[], |_, _| panic!("没有标签就不会有右键菜单"));
            assert!(out.activate.is_none() && out.close.is_none());
        });
    }
}

// ───────────── 对话框：统一的外观 ─────────────
//
// 所有弹窗都走 `dialog`：压暗背景、圆角卡片、大标题、统一的按钮。不要再直接用 `egui::Window` 做对话框。

/// 对话框背后的遮罩：压暗整个窗口并吃掉点击，让用户只能操作对话框。
/// 返回遮罩本身是否被点击（点在对话框外面），浮层类对话框据此关闭。
pub fn scrim(ctx: &egui::Context) -> bool {
    let rect = ctx.content_rect();
    let scrim = crate::theme::Palette::for_mode(ctx.global_style().visuals.dark_mode).scrim;
    egui::Area::new(egui::Id::unique("dialog_scrim"))
        .order(egui::Order::Middle)
        .fixed_pos(rect.min)
        .interactable(true)
        .show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(rect.size(), Sense::click_and_drag());
            ui.painter().rect_filled(r, 0.0, scrim);
            resp.clicked()
        })
        .inner
}

/// 用户按了 Esc（对话框用它当"取消"）。
pub fn escape_pressed(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.key_pressed(egui::Key::Escape))
        || ctx
            .data(|d| d.get_temp::<bool>(modal_escape_id()))
            .unwrap_or(false)
}

/// 终端里有一个多行粘贴在等确认时，终端每帧把它记在这里；应用把它当模态对话框（别的面板不得消费快捷键）。
pub fn paste_pending_id() -> egui::Id {
    egui::Id::unique("rd-paste-pending")
}

/// 模态对话框开着时，应用在帧首把所有键盘事件（包括 Esc）从输入里拿掉，免得底下的终端 / 编辑器收到；
/// 其中的 Esc 换成这个标记，对话框的“Esc 取消”照样读得到。
pub fn modal_escape_id() -> egui::Id {
    egui::Id::unique("rd-modal-escape")
}

/// 对话框：居中的圆角卡片，上面是大标题，下面是 `body` 画的内容。`id` 要在整个程序里唯一。
/// 内容宽度固定为 `width`；按钮请放进 [`dialog_actions`]。
pub fn dialog<R>(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    width: f32,
    body: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    dialog_at(
        ctx,
        id,
        Some(title),
        width,
        egui::Align2::CENTER_CENTER,
        [0.0, -24.0],
        body,
    )
}

/// 同 [`dialog`]，但可以指定位置，也可以没有标题（快速打开这类浮层）。
pub fn dialog_at<R>(
    ctx: &egui::Context,
    id: &str,
    title: Option<&str>,
    width: f32,
    anchor: egui::Align2,
    offset: [f32; 2],
    body: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    dialog_overlay(ctx, id, title, width, anchor, offset, body).0
}

/// 同 [`dialog_at`]，另外返回"点在了对话框外面"，快速打开、搜索这类浮层用它来关闭自己。
pub fn dialog_overlay<R>(
    ctx: &egui::Context,
    id: &str,
    title: Option<&str>,
    width: f32,
    anchor: egui::Align2,
    offset: [f32; 2],
    body: impl FnOnce(&mut Ui) -> R,
) -> (Option<R>, bool) {
    let outside = scrim(ctx);
    let v = ctx.global_style().visuals.clone();
    let frame = egui::Frame::new()
        .fill(v.window_fill)
        .stroke(Stroke::new(1.0, v.widgets.noninteractive.bg_stroke.color))
        .corner_radius(14)
        .inner_margin(egui::Margin::same(22))
        .shadow(crate::theme::Palette::for_mode(v.dark_mode).dialog_shadow);
    let inner = egui::Window::new(id)
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .order(egui::Order::Foreground)
        .anchor(anchor, offset)
        .frame(frame)
        .show(ctx, |ui| {
            let max_w = (ctx.content_rect().width() - 64.0).max(200.0);
            ui.set_width(width.min(max_w));
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 9.0);
            ui.spacing_mut().button_padding = Vec2::new(14.0, 6.0);
            if let Some(t) = title {
                ui.label(egui::RichText::new(t).size(17.0).strong());
                ui.add_space(2.0);
            }
            body(ui)
        })
        .and_then(|r| r.inner);
    (inner, outside)
}

/// 对话框底部的按钮行：靠右，**先加的在最右边**，所以先加主要按钮，再加"取消"。
pub fn dialog_actions<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.add_space(8.0);
    // 不能直接用 right_to_left 布局：它会占满剩下的全部高度，把对话框撑得很高
    egui::containers::Sides::new().show(ui, |_| {}, add).1
}

const BUTTON_MIN: Vec2 = Vec2::new(84.0, 32.0);

fn filled_button(ui: &mut Ui, text: &str, fill: Color32) -> Response {
    ui.add(
        egui::Button::new(egui::RichText::new(text).color(Color32::WHITE).strong())
            .fill(fill)
            .min_size(BUTTON_MIN),
    )
}

/// 主要操作（蓝色）。
pub fn primary_button(ui: &mut Ui, text: &str) -> Response {
    filled_button(ui, text, ACCENT)
}

/// 危险操作（红色）：结束进程、丢弃修改。
pub fn danger_button(ui: &mut Ui, text: &str) -> Response {
    filled_button(ui, text, Color32::from_rgb(204, 62, 52))
}

/// 次要操作（取消、关闭）。
pub fn secondary_button(ui: &mut Ui, text: &str) -> Response {
    ui.add(egui::Button::new(text).min_size(BUTTON_MIN))
}

/// 对话框里的说明文字：次要颜色、自动换行。
pub fn dialog_hint(ui: &mut Ui, text: impl Into<String>) {
    ui.add(
        egui::Label::new(
            egui::RichText::new(text.into())
                .small()
                .color(crate::panes::weak_color()),
        )
        .wrap(),
    );
}
