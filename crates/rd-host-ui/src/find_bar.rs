//! 编辑器里的查找与替换：查找条本身、匹配高亮。匹配规则在 [`rd_workbench::editing::find_matches`]。

use crate::widgets::{self, Glyph};
use eframe::egui::{self, Color32, RichText};
use rd_workbench::editing::find_matches;
use std::ops::Range;

const FIELD_W: f32 = 220.0;
/// 计数那一格定宽：数字变化时右边的按钮不能跟着挪
const COUNT_W: f32 = 64.0;
/// 整个查找条内容的宽度：靠右放，不占满整行
const BAR_W: f32 = 430.0;
/// 第一行里除输入框外的控件占的宽度
const CONTROLS_W: f32 = 211.0;
const MARGIN: f32 = 6.0;

#[derive(Default)]
pub struct Find {
    pub open: bool,
    replace_open: bool,
    query: String,
    replacement: String,
    case_sensitive: bool,
    /// 当前匹配的序号
    current: usize,
    /// 下一帧让查找框拿焦点
    focus: bool,
    /// 按光标位置重新挑当前匹配
    pick: bool,
    /// 编辑器要把当前匹配滚进视口
    reveal: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FindAction {
    /// 关闭；带着当前匹配，让编辑器选中它
    Close(Option<Range<usize>>),
    /// 把这些范围换成给定文字
    Replace(Vec<Range<usize>>, String),
}

/// 交给编辑器的高亮参数。匹配在排版时按编辑器里的最新文字现算，免得和正在输入的内容错位。
#[derive(Clone)]
pub struct Marks {
    query: String,
    case_sensitive: bool,
    current: usize,
    pub reveal: bool,
}

impl Marks {
    /// 给排版任务里的匹配处上底色。
    pub fn paint(&self, job: &mut egui::text::LayoutJob, dark: bool) {
        let matches = find_matches(&job.text, &self.query, self.case_sensitive);
        let (other, current) = if dark {
            (
                Color32::from_rgb(88, 72, 28),
                Color32::from_rgb(160, 100, 20),
            )
        } else {
            (
                Color32::from_rgb(255, 234, 160),
                Color32::from_rgb(255, 180, 70),
            )
        };
        mark_job(job, &matches, self.current, other, current);
    }

    /// 当前匹配在 `text` 里的字符下标（编辑器按字符定位）。
    pub fn current_char(&self, text: &str) -> Option<usize> {
        let matches = find_matches(text, &self.query, self.case_sensitive);
        matches
            .get(self.current)
            .map(|m| text[..m.start].chars().count())
    }
}

impl Find {
    /// ⌘F：打开或重新聚焦，`selected` 是编辑器里选中的文字。
    pub fn show_with(&mut self, selected: Option<&str>, replace: bool) {
        if let Some(s) = selected.filter(|s| !s.is_empty() && !s.contains('\n')) {
            self.query = s.to_string();
        }
        self.open = true;
        self.replace_open |= replace;
        self.focus = true;
        self.pick = true;
    }

    pub fn marks(&mut self) -> Option<Marks> {
        (self.open && !self.query.is_empty()).then(|| Marks {
            query: self.query.clone(),
            case_sensitive: self.case_sensitive,
            current: self.current,
            reveal: std::mem::take(&mut self.reveal),
        })
    }

    /// 画查找条。`cursor` 是编辑器光标的字节位置，用来决定从哪个匹配开始。
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        text: &str,
        cursor: usize,
        cjk: bool,
    ) -> Option<FindAction> {
        let t = |zh: &'static str, en: &'static str| if cjk { zh } else { en };
        let mut matches = find_matches(text, &self.query, self.case_sensitive);
        let mut action = None;
        let mut step: isize = 0;
        let mut close = false;
        let find_id = egui::Id::unique("find_query");
        let replace_id = egui::Id::unique("find_replacement");

        ui.horizontal(|ui| {
            // 面板很窄时（分屏、小窗口）跟着收窄
            let width = (ui.available_width() - 2.0 * MARGIN - 2.0).clamp(1.0, BAR_W);
            ui.add_space((ui.available_width() - width - 2.0 * MARGIN - 2.0).max(0.0));
            egui::Frame::new()
                .fill(ui.visuals().window_fill)
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .corner_radius(8)
                .inner_margin(MARGIN)
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        let compact = width < CONTROLS_W + 90.0;
                        let field_w = if compact {
                            (width - widgets::GLYPH_BUTTON - 4.0).max(1.0)
                        } else {
                            (width - CONTROLS_W).min(FIELD_W)
                        };
                        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                        let row = |ui: &mut egui::Ui| {
                            let chevron = if self.replace_open {
                                Glyph::Expanded
                            } else {
                                Glyph::Collapsed
                            };
                            if find_button(
                                ui,
                                chevron,
                                true,
                                if self.replace_open {
                                    t("收起替换", "Hide replace")
                                } else {
                                    t("展开替换", "Show replace")
                                },
                            )
                            .clicked()
                            {
                                self.replace_open = !self.replace_open;
                            }
                            let hint = t("查找", "Find");
                            let resp = field(ui, find_id, &mut self.query, hint, field_w);
                            if std::mem::take(&mut self.focus) {
                                resp.request_focus();
                                select_all(ui.ctx(), find_id, &self.query);
                            }
                            let mut changed = resp.changed();
                            // 单行输入框按回车会失焦：认下这次跳转，再把焦点要回来
                            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                step = if ui.input(|i| i.modifiers.shift) {
                                    -1
                                } else {
                                    1
                                };
                                resp.request_focus();
                            }
                            if compact {
                                ui.end_row();
                            }
                            if ui
                                .selectable_label(self.case_sensitive, "Aa")
                                .on_hover_text(t("区分大小写", "Match case"))
                                .clicked()
                            {
                                self.case_sensitive = !self.case_sensitive;
                                changed = true;
                            }
                            if changed {
                                matches = find_matches(text, &self.query, self.case_sensitive);
                                self.pick = true;
                            }
                            if std::mem::take(&mut self.pick) {
                                self.current =
                                    matches.iter().position(|m| m.start >= cursor).unwrap_or(0);
                                self.reveal = true;
                            }
                            let (count, color) = if self.query.is_empty() {
                                (String::new(), ui.visuals().weak_text_color())
                            } else if matches.is_empty() {
                                (
                                    t("无结果", "No results").to_string(),
                                    ui.visuals().error_fg_color,
                                )
                            } else {
                                (
                                    format!(
                                        "{}/{}",
                                        self.current.min(matches.len() - 1) + 1,
                                        matches.len()
                                    ),
                                    ui.visuals().weak_text_color(),
                                )
                            };
                            ui.add_sized(
                                [COUNT_W, 20.0],
                                egui::Label::new(RichText::new(count).small().color(color)),
                            );
                            let any = !matches.is_empty();
                            if find_button(
                                ui,
                                Glyph::Up,
                                any,
                                t("上一个 ⇧Enter", "Previous ⇧Enter"),
                            )
                            .clicked()
                            {
                                step = -1;
                            }
                            if find_button(ui, Glyph::Down, any, t("下一个 Enter", "Next Enter"))
                                .clicked()
                            {
                                step = 1;
                            }
                            if find_button(ui, Glyph::Close, true, t("关闭 Esc", "Close Esc"))
                                .clicked()
                            {
                                close = true;
                            }
                        };
                        if compact {
                            ui.horizontal_wrapped(row);
                        } else {
                            ui.horizontal(row);
                        }
                        if self.replace_open {
                            ui.horizontal_wrapped(|ui| {
                                ui.add_space(widgets::GLYPH_BUTTON + 4.0);
                                let hint = t("替换为", "Replace with");
                                let resp =
                                    field(ui, replace_id, &mut self.replacement, hint, field_w);
                                let enter = resp.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                if enter {
                                    resp.request_focus();
                                }
                                if compact {
                                    ui.end_row();
                                }
                                let any = !matches.is_empty();
                                let one = ui
                                    .add_enabled(any, egui::Button::new(t("替换", "Replace")))
                                    .clicked();
                                let all = ui
                                    .add_enabled(any, egui::Button::new(t("全部替换", "All")))
                                    .clicked();
                                if any && (one || enter) {
                                    let at = self.current.min(matches.len() - 1);
                                    action = Some(FindAction::Replace(
                                        vec![matches[at].clone()],
                                        self.replacement.clone(),
                                    ));
                                } else if any && all {
                                    action = Some(FindAction::Replace(
                                        matches.clone(),
                                        self.replacement.clone(),
                                    ));
                                }
                            });
                        }
                    });
                });
        });

        if !matches.is_empty() {
            let n = matches.len() as isize;
            self.current = self.current.min(matches.len() - 1);
            if step != 0 {
                self.current = (self.current as isize + step).rem_euclid(n) as usize;
                self.reveal = true;
            }
        }
        if close || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.open = false;
            return Some(FindAction::Close(matches.get(self.current).cloned()));
        }
        action
    }

    /// 替换之后：跳到换进去的文字后面的下一个匹配（换进去的文字里可能又含有查找词）。
    pub fn after_replace(&mut self, text: &str, resume_at: usize) {
        let matches = find_matches(text, &self.query, self.case_sensitive);
        self.current = matches
            .iter()
            .position(|m| m.start >= resume_at)
            .unwrap_or(0);
        self.reveal = true;
    }
}

fn find_button(ui: &mut egui::Ui, glyph: Glyph, enabled: bool, label: &str) -> egui::Response {
    let response = widgets::glyph_button(ui, glyph, enabled);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            5.0,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Inside,
        );
    }
    response.on_hover_text(label)
}

/// 带边框的单行输入框；有焦点时边框换成强调色。
fn field(
    ui: &mut egui::Ui,
    id: egui::Id,
    text: &mut String,
    hint: &str,
    width: f32,
) -> egui::Response {
    let stroke = if ui.memory(|m| m.has_focus(id)) {
        egui::Stroke::new(1.5, ui.visuals().selection.stroke.color)
    } else {
        ui.visuals().widgets.noninteractive.bg_stroke
    };
    ui.add(
        egui::TextEdit::singleline(text)
            .id(id)
            .hint_text(hint)
            .desired_width(width)
            .frame(
                egui::Frame::new()
                    .fill(ui.visuals().extreme_bg_color)
                    .stroke(stroke)
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(8, 4)),
            ),
    )
}

fn select_all(ctx: &egui::Context, id: egui::Id, text: &str) {
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(text.chars().count()),
        )));
    state.store(ctx, id);
}

/// 把排版任务的分段按匹配边界切开，匹配处加底色；文字与其他格式不变。
fn mark_job(
    job: &mut egui::text::LayoutJob,
    matches: &[Range<usize>],
    current: usize,
    other_bg: Color32,
    current_bg: Color32,
) {
    use egui::epaint::text::ByteIndex;
    let mut next = 0;
    let mut out = Vec::with_capacity(job.sections.len() + matches.len() * 2);
    for section in job.sections.drain(..) {
        let (mut at, end) = (section.byte_range.start.0, section.byte_range.end.0);
        let mut leading_space = section.leading_space;
        while at < end {
            while matches.get(next).is_some_and(|m| m.end <= at) {
                next += 1;
            }
            let (stop, background) = match matches.get(next) {
                Some(m) if m.start <= at => (
                    m.end.min(end),
                    Some(if next == current {
                        current_bg
                    } else {
                        other_bg
                    }),
                ),
                Some(m) => (m.start.min(end), None),
                None => (end, None),
            };
            let mut format = section.format.clone();
            if let Some(bg) = background {
                format.background = bg;
            }
            out.push(egui::text::LayoutSection {
                leading_space: std::mem::take(&mut leading_space),
                byte_range: ByteIndex(at)..ByteIndex(stop),
                format,
            });
            at = stop;
        }
    }
    job.sections = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(
        ctx: &egui::Context,
        find: &mut Find,
        text: &str,
        events: Vec<egui::Event>,
    ) -> Option<FindAction> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 400.0),
            )),
            events,
            ..Default::default()
        };
        let mut action = None;
        let mut out = ctx.run_ui(input, |ui| action = find.show(ui, text, 0, true));
        out.textures_delta.clear();
        action
    }

    fn key(key: egui::Key, shift: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: if shift {
                egui::Modifiers::SHIFT
            } else {
                egui::Modifiers::NONE
            },
        }
    }

    #[test]
    fn typing_enter_and_escape_drive_the_find_bar_from_the_keyboard() {
        let ctx = egui::Context::default();
        let mut find = Find::default();
        let text = "ab AB ab";
        find.show_with(None, false);
        frame(&ctx, &mut find, text, vec![]); // 拿到焦点
        frame(&ctx, &mut find, text, vec![egui::Event::Text("ab".into())]);
        assert_eq!(find.query, "ab", "打开后应当直接可以输入");
        assert_eq!(find.current, 0);

        // 连按两次回车：第二次能生效说明焦点还在查找框里
        for want in [1, 2, 0] {
            frame(&ctx, &mut find, text, vec![key(egui::Key::Enter, false)]);
            assert_eq!(find.current, want);
            frame(&ctx, &mut find, text, vec![]);
        }

        let got = frame(&ctx, &mut find, text, vec![key(egui::Key::Escape, false)]);
        assert_eq!(got, Some(FindAction::Close(Some(0..2))));
        assert!(!find.open);
    }

    #[test]
    fn find_and_replace_fit_a_narrow_editor() {
        let ctx = egui::Context::default();
        crate::fonts::install_cjk(&ctx);
        for cjk in [false, true] {
            let mut find = Find::default();
            find.show_with(Some("apple"), true);
            for _ in 0..2 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(230.0, 400.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        let right = ui.max_rect().right();
                        find.show(ui, "apple", 0, cjk);
                        assert!(ui.min_rect().right() <= right, "{:?}", ui.min_rect());
                    },
                );
                out.textures_delta.clear();
            }
        }
    }

    #[test]
    fn selected_text_seeds_the_query_but_a_multiline_selection_does_not() {
        let mut find = Find::default();
        find.show_with(Some("foo"), false);
        assert_eq!(find.query, "foo");
        find.show_with(Some("a\nb"), true);
        assert_eq!(find.query, "foo");
        assert!(find.replace_open);
    }

    #[test]
    fn highlighting_splits_sections_without_touching_the_text() {
        let mut job = egui::text::LayoutJob::default();
        job.append("hello wo", 0.0, egui::TextFormat::default());
        job.append("rld", 0.0, egui::TextFormat::default());
        let marks = Marks {
            query: "WOR".into(),
            case_sensitive: false,
            current: 0,
            reveal: false,
        };
        marks.paint(&mut job, false);
        let painted: String = job
            .sections
            .iter()
            .filter(|s| s.format.background != Color32::TRANSPARENT)
            .map(|s| &job.text[s.byte_range.start.0..s.byte_range.end.0])
            .collect();
        assert_eq!(painted, "wor", "匹配跨两段时两段都要上色");
        let all: String = job
            .sections
            .iter()
            .map(|s| &job.text[s.byte_range.start.0..s.byte_range.end.0])
            .collect();
        assert_eq!(all, "hello world");
    }
}
