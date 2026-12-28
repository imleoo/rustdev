//! 嵌入界面的终端：挂接宿主机内部的 PTY 会话，用 vt100 解析输出，用 egui 绘制。
//!
//! 会话由宿主机的 `SessionManager` 持有，手机挂接的是同一个会话，所以两端看到同一屏、都能输入。
//! 界面这一端只是又一个订阅者：断开界面不会结束会话。

use eframe::egui::{self, Color32, FontId, Pos2, Rect, Sense, Vec2};
use rd_workbench::term::TermCore;

/// 终端配色：背景、默认前景、选区都取应用主题（背景与编辑区同色），不再自带一套深色。
#[derive(Clone, Copy)]
struct Palette {
    bg: Color32,
    fg: Color32,
    sel: Color32,
    dark: bool,
}

fn palette(v: &egui::Visuals) -> Palette {
    Palette {
        bg: v.extreme_bg_color,
        fg: v.text_color(),
        sel: v.selection.bg_fill,
        dark: v.dark_mode,
    }
}

/// 浅色主题下前景与背景至少要有的对比度（WCAG AA，和 VS Code 终端的 minimumContrastRatio 默认值一致）。
const MIN_CONTRAST: f32 = 4.5;

fn luminance(c: Color32) -> f32 {
    let lin = |v: u8| {
        let s = v as f32 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
}

fn contrast(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// 前景和背景反差不够时，把前景往黑（或白）逐步拉到够。TUI 程序按深色底设计的白字、浅灰字，放在白底上否则看不见。
fn ensure_contrast(fg: Color32, bg: Color32, min: f32) -> Color32 {
    if contrast(fg, bg) >= min {
        return fg;
    }
    let target = if contrast(Color32::BLACK, bg) >= contrast(Color32::WHITE, bg) {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    for step in 1..=20 {
        let t = step as f32 / 20.0;
        let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        let c = Color32::from_rgb(
            mix(fg.r(), target.r()),
            mix(fg.g(), target.g()),
            mix(fg.b(), target.b()),
        );
        if contrast(c, bg) >= min {
            return c;
        }
    }
    target
}

#[derive(Clone, Default)]
struct TermUiState {
    preedit: String,
    find_open: bool,
    find_focus: bool,
    find_query: String,
    find_hits: Vec<(i32, u16, u16)>,
    find_idx: usize,
    pending_paste: Option<String>,
}

/// 终端内可点击的路径：路径文本、可选行号，以及它占用的列范围（含两端，用于画下划线）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathHit {
    pub path: String,
    pub line: Option<usize>,
    pub start_col: u16,
    pub end_col: u16,
}

/// 终端渲染的交互输出。
#[derive(Default)]
pub struct TermOutput {
    pub clicked: bool,
    /// 用户按住 ⌘/Ctrl 点击终端内路径（如 `src/app.rs:215`）
    pub open_path: Option<PathHit>,
}

/// 宽字符占两列，第二列在列对齐的行文本里用它占位。
const WIDE_CONT: char = '\0';

/// 把一行屏幕内容按列对齐展开：下标就是列号，空格补空，宽字符的后半列填 `WIDE_CONT`。
fn row_cells(term: &TermCore, row: u16) -> Vec<char> {
    let screen = term.screen();
    (0..term.size().1)
        .map(|c| match screen.cell(row, c) {
            Some(cell) if cell.is_wide_continuation() => WIDE_CONT,
            Some(cell) => cell.contents().chars().next().unwrap_or(' '),
            None => ' ',
        })
        .collect()
}

/// 在列对齐的一行里取 `col` 处的路径 token，支持 `path:行`、`path:行:列`、`file://` 与 Windows 分隔符。
/// CJK、全角标点与制表符画线字符当作分隔符，所以中文句子里紧贴路径的文字不会被吞进去。
pub fn path_at_cells(cells: &[char], col: usize) -> Option<PathHit> {
    let is_delim = |ch: char| {
        ch.is_whitespace()
            || ch == WIDE_CONT
            || ch >= '\u{2E80}'
            || ('\u{2500}'..='\u{257F}').contains(&ch)
            || matches!(
                ch,
                '"' | '\'' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';' | '|' | '`' | '*'
            )
    };
    if col >= cells.len() || is_delim(cells[col]) {
        return None;
    }
    let mut start = col;
    while start > 0 && !is_delim(cells[start - 1]) {
        start -= 1;
    }
    let mut end = col;
    while end + 1 < cells.len() && !is_delim(cells[end + 1]) {
        end += 1;
    }
    // 句末标点不属于路径
    while end > start && matches!(cells[end], '.' | ':' | '!' | '?') {
        end -= 1;
    }
    if col > end {
        return None;
    }
    let token: String = cells[start..=end].iter().collect();
    let (path, line) = rd_workbench::workbench::split_loc(&token);
    let bare = path.strip_prefix("file://").unwrap_or(path);
    if bare.is_empty() || bare.contains("://") {
        return None;
    }
    // 至少要像个文件：带目录分隔符，或者 `名字.扩展名`（扩展名含字母，排除 1.2、e.g. 这类）
    // 单字母扩展名（.c / .h）只在带行号时认，避免把 `e.g.` 当文件
    let looks_like_file = bare.contains('/')
        || bare.contains('\\')
        || bare.rsplit_once('.').is_some_and(|(stem, ext)| {
            !stem.is_empty()
                && (1..=8).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
                && ext.chars().any(|c| c.is_ascii_alphabetic())
                && (ext.len() >= 2 || line.is_some())
        });
    looks_like_file.then(|| PathHit {
        path: path.to_string(),
        line,
        start_col: start as u16,
        end_col: end as u16,
    })
}

/// 单元格尺寸（逻辑点）：宽度取字体实际 advance，而不是只量一个排版后的字符串宽；
/// 高度取该字体一行的高度。不同平台/回退字体下都按同一套度量计算列数。
pub fn cell_metrics(ui: &egui::Ui, font: &FontId) -> (f32, f32) {
    // 同时量单字 advance 和实际排版的一串 ASCII：绘制时整段字串走排版引擎，
    // 两者取最大值，Linux 上不同回退/取整路径下也保证渲染宽度不超过算出来的字格。
    let advance = ui.ctx().fonts_mut(|f| f.glyph_width(font, 'M'));
    const PROBE_CHARS: usize = 32;
    let probe: String = std::iter::repeat_n('M', PROBE_CHARS).collect();
    let galley = ui
        .painter()
        .layout_no_wrap(probe, font.clone(), palette(ui.visuals()).fg);
    let size = galley.size();
    let shaped = size.x / PROBE_CHARS as f32;
    let cw = match (advance > 0.5, shaped > 0.5) {
        (true, true) => advance.max(shaped),
        (true, false) => advance,
        (false, true) => shaped,
        (false, false) => 1.0,
    };
    (cw.max(1.0), size.y.max(1.0))
}

/// 当前可用区域能容纳多少行、列；太小时返回 None。
pub fn available_grid(ui: &egui::Ui, font: &FontId) -> Option<(u16, u16)> {
    let (cw, ch) = cell_metrics(ui, font);
    let avail = ui.available_size();
    if avail.x < cw * 2.0 || avail.y < ch * 2.0 {
        return None;
    }
    Some(((avail.y / ch).floor() as u16, (avail.x / cw).floor() as u16))
}

/// 绘制并处理输入。`font` 必须是等宽字体。
/// `active_focus` 表示工作台当前键盘焦点落在本终端面板上。
pub fn show(
    term: &mut TermCore,
    ui: &mut egui::Ui,
    font: &FontId,
    active_focus: bool,
) -> TermOutput {
    term.pump();
    let state_id = ui.scope_id().with(("term_ui", term.session_id()));
    let mut st = ui
        .data(|d| d.get_temp::<TermUiState>(state_id))
        .unwrap_or_default();

    // 终端内查找条（macOS ⌘F / Windows&Linux Ctrl+Shift+F）
    if active_focus {
        let open_find = if cfg!(target_os = "macos") {
            ui.ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F))
        } else {
            ui.ctx().input_mut(|i| {
                i.consume_key(
                    egui::Modifiers {
                        command: true,
                        shift: true,
                        ..egui::Modifiers::NONE
                    },
                    egui::Key::F,
                )
            })
        };
        if open_find {
            st.find_open = true;
            st.find_focus = true;
            st.find_hits = term.search_history(&st.find_query);
        }
    }

    if st.find_open {
        let mut close_find = false;
        let mut jump_delta: i32 = 0;
        let mut query_changed = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let resp = ui.add(
                egui::TextEdit::singleline(&mut st.find_query)
                    .desired_width(180.0)
                    .hint_text(rd_workbench::lang::t(
                        "查找终端历史…",
                        "Search terminal history…",
                    )),
            );
            if st.find_focus {
                resp.request_focus();
                st.find_focus = false;
            }
            if resp.changed() {
                query_changed = true;
            }
            if resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                jump_delta = if ui.input(|i| i.modifiers.shift) {
                    -1
                } else {
                    1
                };
            }
            if (resp.has_focus() || active_focus) && ui.input(|i| i.key_pressed(egui::Key::Escape))
            {
                close_find = true;
            }
            let total = st.find_hits.len();
            let shown_idx = if total == 0 {
                0
            } else {
                (st.find_idx % total) + 1
            };
            ui.label(
                egui::RichText::new(format!("{shown_idx}/{total}"))
                    .small()
                    .color(Color32::GRAY),
            );
            if crate::widgets::glyph_button(ui, crate::widgets::Glyph::Up, total > 0).clicked() {
                jump_delta = -1;
            }
            if crate::widgets::glyph_button(ui, crate::widgets::Glyph::Down, total > 0).clicked() {
                jump_delta = 1;
            }
            if crate::widgets::glyph_button(ui, crate::widgets::Glyph::Close, true).clicked() {
                close_find = true;
            }
        });
        if query_changed {
            st.find_hits = term.search_history(&st.find_query);
            st.find_idx = st.find_hits.len().saturating_sub(1);
            if let Some(&(lr, _, _)) = st.find_hits.get(st.find_idx) {
                term.scroll_to_logical(lr);
            }
        }
        if jump_delta != 0 && !st.find_hits.is_empty() {
            let n = st.find_hits.len() as i32;
            st.find_idx = ((st.find_idx as i32 + jump_delta).rem_euclid(n)) as usize;
            if let Some(&(lr, _, _)) = st.find_hits.get(st.find_idx) {
                term.scroll_to_logical(lr);
            }
        }
        if close_find {
            st.find_open = false;
            st.find_hits.clear();
        }
    }

    // 输入被拒绝：之前的输入可能只写进去一部分，命令行是残缺的。这条提示占自己的一行（在终端正文之外，
    // 不会盖住命令行），窄窗口里文字自动换行、按钮始终可点；确认之前输入暂停，Ctrl-C 清掉这一行也算处理。
    if let Some(refusal) = term.input_refused() {
        let (seq, msg) = (refusal.seq, refusal.why);
        egui::Frame::new().fill(Color32::from_rgb(70, 45, 10)).inner_margin(4.0).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(Color32::from_rgb(255, 190, 90), rd_workbench::tf!("⚠ 输入被拒绝（{msg}），刚才的输入可能不完整，输入已暂停。按 Ctrl-C 清掉这一行，或", "⚠ Input rejected ({msg}); it may be incomplete and input is paused. Press Ctrl-C to clear the line, or"));
                if ui.small_button(rd_workbench::lang::t("我已检查，继续", "I checked, continue")).clicked() {
                    term.ack_input_refused(seq);
                }
            });
        });
    }

    // 多行粘贴确认弹窗（当目标程序未启用括号粘贴时防止误执行多条命令）
    if st.pending_paste.is_some() {
        ui.ctx()
            .data_mut(|d| d.insert_temp(crate::widgets::paste_pending_id(), true));
        // 告诉应用：现在有个模态确认
    }
    if let Some(paste_text) = st.pending_paste.clone() {
        let lines: Vec<&str> = paste_text.lines().collect();
        let preview: String = lines.iter().take(6).copied().collect::<Vec<_>>().join("\n");
        let mut decision = None;
        crate::widgets::dialog(
            ui.ctx(),
            "paste_confirm",
            rd_workbench::lang::t("确认多行粘贴", "Confirm multi-line paste"),
            440.0,
            |ui| {
                ui.label(rd_workbench::tf!(
                    "即将向未启用括号粘贴的终端发送 {} 行内容：",
                    "About to send {} lines to a terminal without bracketed paste:",
                    lines.len()
                ));
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("paste_preview")
                        .max_height(160.0)
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(&preview).monospace().small());
                            if lines.len() > 6 {
                                ui.label(
                                    egui::RichText::new(rd_workbench::tf!(
                                        "… 共 {} 行",
                                        "… {} lines in total",
                                        lines.len()
                                    ))
                                    .small()
                                    .color(crate::panes::weak_color()),
                                );
                            }
                        });
                });
                crate::widgets::dialog_actions(ui, |ui| {
                    if crate::widgets::danger_button(
                        ui,
                        rd_workbench::lang::t("粘贴并发送", "Paste and send"),
                    )
                    .clicked()
                    {
                        decision = Some(true);
                    }
                    if crate::widgets::secondary_button(ui, rd_workbench::lang::t("取消", "Cancel"))
                        .clicked()
                    {
                        decision = Some(false);
                    }
                });
            },
        );
        if decision.is_none() && crate::widgets::escape_pressed(ui.ctx()) {
            decision = Some(false);
        }
        match decision {
            Some(true) => {
                term.paste(&paste_text);
                st.pending_paste = None;
            }
            Some(false) => st.pending_paste = None,
            None => {}
        }
    }

    let (cw, ch) = cell_metrics(ui, font);
    let avail = ui.available_size();
    let (rect, resp) = ui.allocate_exact_size(avail, Sense::click_and_drag());
    let id = resp.id;
    // 右键也要拿到焦点：菜单里的“粘贴”发回来的事件只有有焦点的终端才收
    let clicked = resp.clicked() || resp.secondary_clicked() || resp.drag_started();
    if clicked
        || (active_focus
            && !st.find_open
            && st.pending_paste.is_none()
            && !resp.has_focus()
            && ui.ctx().memory(|m| m.focused().is_none()))
    {
        resp.request_focus();
    }
    let focused = active_focus
        && !st.find_open
        && st.pending_paste.is_none()
        && (resp.has_focus() || clicked);
    if focused {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
    }
    // 按控件大小调整 PTY：窗口形态变了（拖窄、切换面板）终端跟着变
    let panel_size = if rect.width() >= cw * 2.0 && rect.height() >= ch * 2.0 {
        let size = (
            (rect.height() / ch).floor() as u16,
            (rect.width() / cw).floor() as u16,
        );
        term.fit(size.0, size.1);
        Some((size.0.max(2), size.1.max(2)))
    } else {
        None
    };
    if focused {
        let (cr, cc) = term.screen().cursor_position();
        let cursor_rect = Rect::from_min_size(
            Pos2::new(rect.min.x + cc as f32 * cw, rect.min.y + cr as f32 * ch),
            Vec2::new(cw, ch),
        );
        let to_global = ui
            .ctx()
            .layer_transform_to_global(ui.layer_id())
            .unwrap_or_default();
        ui.output_mut(|o| {
            o.ime = Some(egui::output::IMEOutput {
                purpose: egui::IMEPurpose::Normal,
                rect: to_global * rect,
                cursor_rect: to_global * cursor_rect,
                should_interrupt_composition: false,
            });
        });
        handle_input(term, ui, &mut st);
    } else {
        st.preedit.clear();
    }
    if resp.hovered() {
        let dy = ui.input(|i| i.smooth_scroll_delta.y);
        if dy != 0.0 {
            let acc = ui.data_mut(|d| {
                let a = d.get_temp_mut_or_default::<f32>(id);
                *a += dy;
                let lines = (*a / ch) as i64;
                *a -= lines as f32 * ch;
                lines
            });
            let at = ui.input(|i| i.pointer.hover_pos());
            let (r, c) = cell_at(term, rect, at.unwrap_or(rect.min), cw, ch);
            term.wheel(acc, r, c);
        }
    }
    handle_selection(term, &resp, rect, cw, ch);
    context_menu(term, &resp);
    // 按住 ⌘/Ctrl 悬停在路径上：下划线 + 手形光标；点击则交给界面打开
    let link_mod = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
    let path_under = |term: &TermCore, p: Pos2| -> Option<(u16, PathHit)> {
        let (r, c) = cell_at(term, rect, p, cw, ch);
        path_at_cells(&row_cells(term, r), c as usize).map(|h| (r, h))
    };
    let mut open_path = None;
    let mut hover_link = None;
    if link_mod {
        if resp.clicked() {
            open_path = resp
                .interact_pointer_pos()
                .and_then(|p| path_under(term, p))
                .map(|(_, h)| h);
        }
        if resp.hovered() {
            hover_link = ui
                .input(|i| i.pointer.hover_pos())
                .and_then(|p| path_under(term, p));
        }
    }
    let active_hit = st.find_hits.get(st.find_idx).copied();
    paint(
        term,
        ui,
        rect,
        font,
        (cw, ch),
        focused,
        &st.preedit,
        &st.find_hits,
        active_hit,
    );
    if let Some((r, h)) = hover_link {
        let y = rect.min.y + (r as f32 + 1.0) * ch - 1.0;
        let x0 = rect.min.x + h.start_col as f32 * cw;
        let x1 = rect.min.x + (h.end_col as f32 + 1.0) * cw;
        ui.painter_at(rect).line_segment(
            [Pos2::new(x0, y), Pos2::new(x1, y)],
            egui::Stroke::new(1.0, Color32::from_rgb(120, 180, 255)),
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    scrollbar(term, ui, rect, id);

    // 右上角浮层提示：历史回滚“回到最新”、PTY 尺寸与本机面板不一致时的“适配窗口”
    let mut overlay_y = rect.top() + 4.0;
    if term.scrollback() > 0 {
        let label = if term.unseen_output() {
            rd_workbench::tf!("↓ 有新输出 (↑{})", "↓ New output (↑{})", term.scrollback())
        } else {
            rd_workbench::tf!(
                "↓ 回到最新 (↑{})",
                "↓ Back to latest (↑{})",
                term.scrollback()
            )
        };
        let btn_rect = Rect::from_min_size(
            Pos2::new((rect.right() - 150.0).max(rect.left() + 4.0), overlay_y),
            Vec2::new(146.0, 22.0),
        );
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(btn_rect));
        if child.small_button(label).clicked() {
            term.scroll_to_bottom();
        }
        overlay_y += 26.0;
    }
    if let Some((prows, pcols)) = panel_size {
        let (trows, tcols) = term.size();
        if (trows, tcols) != (prows, pcols) && term.exited.is_none() {
            let label =
                rd_workbench::tf!("{tcols}×{trows} · 适配窗口", "{tcols}×{trows} · Fit window");
            let tip = rd_workbench::tf!("当前终端尺寸为 {tcols}×{trows}（通常由手机等其他端调整）；点击适配回本机窗口 {pcols}×{prows}", "Terminal size is {tcols}×{trows} (usually set by another device); click to fit this window {pcols}×{prows}");
            let w = 136.0;
            let btn_rect = Rect::from_min_size(
                Pos2::new((rect.right() - w - 4.0).max(rect.left() + 4.0), overlay_y),
                Vec2::new(w, 22.0),
            );
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(btn_rect));
            if child.small_button(label).on_hover_text(tip).clicked() {
                term.force_fit();
            }
        }
    }

    ui.data_mut(|d| d.insert_temp(state_id, st));
    TermOutput { clicked, open_path }
}

const SCROLLBAR_W: f32 = 10.0;

/// 右侧滚动条：有滚动历史时出现，点击或拖动直接跳到对应位置（历史很长时靠滚轮翻不过来）。
fn scrollbar(term: &mut TermCore, ui: &mut egui::Ui, rect: Rect, id: egui::Id) {
    let history = term.history_len();
    if history == 0 || term.alternate_screen() {
        return;
    }
    let track = Rect::from_min_max(Pos2::new(rect.right() - SCROLLBAR_W, rect.top()), rect.max);
    let resp = ui.interact(track, id.with("scrollbar"), Sense::click_and_drag());
    let rows = term.size().0 as f32;
    let thumb_h = (track.height() * rows / (history as f32 + rows)).max(24.0);
    let travel = (track.height() - thumb_h).max(1.0);
    if let Some(p) = resp
        .interact_pointer_pos()
        .filter(|_| resp.clicked() || resp.dragged())
    {
        let from_top = ((p.y - track.top() - thumb_h / 2.0) / travel).clamp(0.0, 1.0);
        let target = ((1.0 - from_top) * history as f32).round() as i64;
        term.scroll(target - term.scrollback() as i64);
    }
    let from_top = 1.0 - term.scrollback() as f32 / history as f32;
    let thumb = Rect::from_min_size(
        Pos2::new(track.left() + 2.0, track.top() + from_top * travel),
        Vec2::new(SCROLLBAR_W - 4.0, thumb_h),
    );
    let strength = if resp.hovered() || resp.dragged() {
        0.55
    } else {
        0.3
    };
    ui.painter_at(rect).rect_filled(
        thumb,
        3.0,
        ui.visuals().text_color().gamma_multiply(strength),
    );
}

fn cell_at(term: &TermCore, rect: Rect, pos: Pos2, cw: f32, ch: f32) -> (u16, u16) {
    let (rows, cols) = term.size();
    let col = (((pos.x - rect.min.x) / cw).floor().max(0.0) as u16).min(cols - 1);
    let row = (((pos.y - rect.min.y) / ch).floor().max(0.0) as u16).min(rows - 1);
    (row, col)
}

fn handle_selection(term: &mut TermCore, resp: &egui::Response, rect: Rect, cw: f32, ch: f32) {
    if resp.triple_clicked() {
        if let Some(p) = resp.interact_pointer_pos() {
            let (r, _) = cell_at(term, rect, p, cw, ch);
            term.select_line(r);
        }
        return;
    }
    if resp.double_clicked() {
        if let Some(p) = resp.interact_pointer_pos() {
            let (r, c) = cell_at(term, rect, p, cw, ch);
            term.select_word(r, c);
        }
        return;
    }
    let left = egui::PointerButton::Primary;
    let anchor_id = resp.id.with("drag_anchor");
    if resp.drag_started_by(left) {
        // 起点用按下的位置：判定为拖动时指针已经移出去几个像素，甚至到了下一个字上
        let pressed = resp.ctx.input(|i| i.pointer.press_origin());
        if let Some(p) = pressed.or_else(|| resp.interact_pointer_pos()) {
            let anchor = boundary_at(term, rect, p, cw, ch);
            resp.ctx.data_mut(|d| d.insert_temp(anchor_id, anchor));
            term.sel = None;
        }
    }
    if resp.dragged_by(left) {
        let anchor = resp.ctx.data(|d| d.get_temp::<(i32, u16)>(anchor_id));
        if let (Some(p), Some(a)) = (resp.interact_pointer_pos(), anchor) {
            if p.y < rect.min.y {
                // 拖到边缘外自动滚动：超出越远滚得越快，选区跟着延伸
                term.scroll(edge_scroll_lines(rect.min.y - p.y, ch));
            } else if p.y > rect.max.y {
                term.scroll(-edge_scroll_lines(p.y - rect.max.y, ch));
            }
            term.sel = span(a, boundary_at(term, rect, p, cw, ch), term.size().1);
        }
    } else if resp.clicked() {
        term.sel = None;
    }
}

/// 指针所在的字间缝隙：（逻辑行，0..=列数）。过了一个字的一半才算越过它；宽字符按整个字形算。
fn boundary_at(term: &TermCore, rect: Rect, pos: Pos2, cw: f32, ch: f32) -> (i32, u16) {
    let (row, _) = cell_at(term, rect, pos, cw, ch);
    let cols = term.size().1;
    let x = ((pos.x - rect.min.x) / cw).clamp(0.0, f32::from(cols));
    let mut col = x.round() as u16;
    let inside_wide = term
        .screen()
        .cell(row, col)
        .is_some_and(|c| c.is_wide_continuation());
    if inside_wide {
        col = if x >= f32::from(col) {
            col + 1
        } else {
            col - 1
        };
    }
    (term.view_to_logical(row), col)
}

/// 两个缝隙之间的字格（首尾都含），没有字时为 `None`。
fn span(a: (i32, u16), b: (i32, u16), cols: u16) -> rd_workbench::term::Selection {
    let (start, end) = if a <= b { (a, b) } else { (b, a) };
    let start = if start.1 >= cols {
        (start.0 + 1, 0)
    } else {
        start
    };
    let end = if end.1 == 0 {
        (end.0 - 1, cols.saturating_sub(1))
    } else {
        (end.0, end.1 - 1)
    };
    (start <= end).then_some((start, end))
}

/// 终端的右键菜单。粘贴走系统的粘贴事件，和快捷键粘贴同一条路（多行确认也一样生效）。
fn context_menu(term: &mut TermCore, resp: &egui::Response) {
    resp.context_menu(|ui| {
        let copy = egui::Button::new(rd_workbench::lang::t("复制", "Copy"));
        if ui.add_enabled(term.sel.is_some(), copy).clicked() {
            if let Some(t) = term.selected_text() {
                ui.ctx().copy_text(t);
            }
            ui.close();
        }
        let paste = egui::Button::new(rd_workbench::lang::t("粘贴", "Paste"));
        if ui.add_enabled(term.exited.is_none(), paste).clicked() {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            resp.request_focus();
            ui.close();
        }
    });
}

/// 拖选越出边缘时的每帧滚动行数：每超出一个行高多滚一行，至少 1 行。
fn edge_scroll_lines(distance: f32, row_h: f32) -> i64 {
    (1.0 + (distance / row_h).max(0.0)) as i64
}

fn handle_input(term: &mut TermCore, ui: &mut egui::Ui, st: &mut TermUiState) {
    let events = ui.input(|i| i.events.clone());
    let mac = cfg!(target_os = "macos");
    for ev in events {
        // 多行粘贴正等着确认：这一批里排在后面的输入（文字、回车、快捷键）不能越过确认框直接进程序
        if st.pending_paste.is_some() {
            break;
        }
        match ev {
            egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
                st.preedit = text;
            }
            egui::Event::Ime(egui::ImeEvent::Commit(text)) => {
                st.preedit.clear();
                if !text.is_empty() {
                    term.send(text.as_bytes());
                }
            }
            egui::Event::Text(t) => {
                term.send(t.as_bytes());
            }
            egui::Event::Paste(t) => {
                let multiline = t.contains('\n') || t.contains('\r');
                if multiline && !term.bracketed_paste() {
                    st.pending_paste = Some(t);
                } else {
                    term.paste(&t);
                }
            }
            egui::Event::Copy => {
                if term.sel.is_some() {
                    // 即使选中的是纯空白，也绝不误发 Ctrl+C 中断信号
                    if let Some(t) = term.selected_text() {
                        ui.ctx().copy_text(t);
                    }
                } else if !mac {
                    term.send(&[0x03]); // Windows/Linux 无选区时 Ctrl+C 才是中断
                }
            }
            egui::Event::Cut if !mac => {
                term.send(&[0x18]);
            }
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } if st.preedit.is_empty() => {
                if let Some(b) = key_bytes(key, modifiers, term.application_cursor()) {
                    term.send(&b);
                }
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint(
    term: &TermCore,
    ui: &egui::Ui,
    rect: Rect,
    font: &FontId,
    (cw, ch): (f32, f32),
    focused: bool,
    preedit: &str,
    find_hits: &[(i32, u16, u16)],
    active_hit: Option<(i32, u16, u16)>,
) {
    let painter = ui.painter_at(rect);
    let pal = palette(ui.visuals());
    painter.rect_filled(rect, 0.0, pal.bg);
    let screen = term.screen();
    let (rows, cols) = term.size();
    let cursor =
        (!screen.hide_cursor() && screen.scrollback() == 0).then(|| screen.cursor_position());
    let sel = term.sel.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
    let in_sel = |r: u16, c: u16| {
        let lr = term.view_to_logical(r);
        sel.is_some_and(|(s, e)| (lr, c) >= s && (lr, c) <= e)
    };
    let hit_bg = |r: u16, c: u16| -> Option<Color32> {
        if find_hits.is_empty() {
            return None;
        }
        let lr = term.view_to_logical(r);
        if let Some((hr, hc, hl)) = active_hit {
            if lr == hr && c >= hc && c < hc.saturating_add(hl) {
                return Some(if pal.dark {
                    Color32::from_rgb(190, 120, 30)
                } else {
                    Color32::from_rgb(255, 196, 92)
                });
            }
        }
        if find_hits
            .iter()
            .any(|&(hr, hc, hl)| lr == hr && c >= hc && c < hc.saturating_add(hl))
        {
            return Some(if pal.dark {
                Color32::from_rgb(110, 90, 35)
            } else {
                Color32::from_rgb(255, 234, 160)
            });
        }
        None
    };
    let sel_bg = pal.sel;
    for r in 0..rows {
        let y = rect.min.y + r as f32 * ch;
        if y > rect.max.y {
            break;
        }
        // 同样式的连续窄字符合并成一段文字绘制，减少布局次数；宽字符单独画
        let mut run = String::new();
        let mut run_x = 0.0;
        let mut run_style: Option<(Color32, bool)> = None;
        let flush = |run: &mut String, x: f32, style: Option<(Color32, bool)>| {
            if let (false, Some((fg, underline))) = (run.is_empty(), style) {
                let w = painter
                    .text(
                        Pos2::new(x, y),
                        egui::Align2::LEFT_TOP,
                        run.as_str(),
                        font.clone(),
                        fg,
                    )
                    .width();
                if underline {
                    painter.line_segment(
                        [Pos2::new(x, y + ch - 1.0), Pos2::new(x + w, y + ch - 1.0)],
                        egui::Stroke::new(1.0, fg),
                    );
                }
            }
            run.clear();
        };
        for c in 0..cols {
            let Some(cell) = screen.cell(r, c) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            let x = rect.min.x + c as f32 * cw;
            let width = if cell.is_wide() { 2.0 * cw } else { cw };
            let mut fg = color(cell.fgcolor(), true, pal);
            let mut bg = color(cell.bgcolor(), false, pal);
            if cell.inverse() {
                std::mem::swap(&mut fg, &mut bg);
            }
            if !pal.dark {
                fg = ensure_contrast(fg, bg, MIN_CONTRAST);
            }
            if cell.dim() {
                fg = fg.gamma_multiply(0.6);
            }
            if let Some(hbg) = hit_bg(r, c) {
                bg = hbg;
            }
            if in_sel(r, c) {
                bg = sel_bg;
            }
            let is_cursor = cursor == Some((r, c));
            if is_cursor && focused {
                std::mem::swap(&mut fg, &mut bg);
                if bg == fg {
                    fg = pal.bg;
                }
            }
            if bg != pal.bg || (is_cursor && focused) || in_sel(r, c) {
                painter.rect_filled(
                    Rect::from_min_size(Pos2::new(x, y), Vec2::new(width, ch)),
                    0.0,
                    bg,
                );
            }
            if is_cursor && !focused {
                painter.rect_stroke(
                    Rect::from_min_size(Pos2::new(x, y), Vec2::new(width, ch)),
                    0.0,
                    egui::Stroke::new(1.0, pal.fg),
                    egui::StrokeKind::Inside,
                );
            }
            let text = cell.contents();
            if text.is_empty() || text == " " {
                flush(&mut run, run_x, run_style);
                run_style = None;
                continue;
            }
            let style = (fg, cell.underline());
            // 宽字符和 non-ASCII 字符回退到 CJK/系统字体，advance 不一定等于整格宽度：
            // 单独按格绘制，避免同一行后续字符被字体排版宽度带偏（Linux 下回退字体更宽，容易出现错位/折行观感）。
            if cell.is_wide() || !text.is_ascii() {
                flush(&mut run, run_x, run_style);
                run_x = x;
                run_style = Some(style);
                run.push_str(text);
                flush(&mut run, run_x, run_style);
                run_style = None;
                continue;
            }
            if run_style != Some(style) {
                flush(&mut run, run_x, run_style);
                run_x = x;
                run_style = Some(style);
            }
            run.push_str(text);
            // 窄字符之间隔了空格：上面已 flush，这里不需要补空格
        }
        flush(&mut run, run_x, run_style);
    }

    if focused && !preedit.is_empty() {
        let (cr, cc) = screen.cursor_position();
        let pos = Pos2::new(rect.min.x + cc as f32 * cw, rect.min.y + cr as f32 * ch);
        let galley = painter.layout_no_wrap(preedit.to_string(), font.clone(), Color32::WHITE);
        let box_rect = Rect::from_min_size(pos, Vec2::new(galley.size().x.max(cw), ch));
        painter.rect_filled(box_rect, 0.0, Color32::from_rgb(50, 60, 80));
        painter.galley(pos, galley, Color32::WHITE);
        painter.line_segment(
            [
                Pos2::new(box_rect.min.x, box_rect.max.y - 1.0),
                Pos2::new(box_rect.max.x, box_rect.max.y - 1.0),
            ],
            egui::Stroke::new(1.0, Color32::from_rgb(160, 200, 255)),
        );
    }

    if let Some(code) = term.exited {
        let msg = match code {
            Some(c) => {
                rd_workbench::tf!("会话已结束（退出码 {c}）", "Session ended (exit code {c})")
            }
            None => rd_workbench::lang::t("会话已结束", "Session ended").to_string(),
        };
        let bar = Rect::from_min_size(
            Pos2::new(rect.min.x, rect.max.y - 24.0),
            Vec2::new(rect.width(), 24.0),
        );
        painter.rect_filled(bar, 0.0, Color32::from_rgb(70, 40, 40));
        painter.text(
            bar.left_center() + Vec2::new(8.0, 0.0),
            egui::Align2::LEFT_CENTER,
            msg,
            FontId::proportional(13.0),
            Color32::from_rgb(240, 200, 200),
        );
    }
}

fn color(c: rd_workbench::vt100::Color, is_fg: bool, pal: Palette) -> Color32 {
    match c {
        rd_workbench::vt100::Color::Default => {
            if is_fg {
                pal.fg
            } else {
                pal.bg
            }
        }
        rd_workbench::vt100::Color::Idx(i) => xterm_color(i, pal.dark),
        rd_workbench::vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    }
}

fn xterm_color(i: u8, dark: bool) -> Color32 {
    const DARK: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (205, 49, 49),
        (13, 188, 121),
        (229, 229, 16),
        (36, 114, 200),
        (188, 63, 188),
        (17, 168, 205),
        (229, 229, 229),
        (102, 102, 102),
        (241, 76, 76),
        (35, 209, 139),
        (245, 245, 67),
        (59, 142, 234),
        (214, 112, 214),
        (41, 184, 219),
        (255, 255, 255),
    ];
    // 浅色底上“白”要是深灰、“亮白”要是浅灰（VS Code Light+ 的终端色）：否则按深底设计的 TUI 里的白字在白底上消失
    const LIGHT: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (205, 49, 49),
        (0, 188, 0),
        (148, 152, 0),
        (4, 81, 165),
        (188, 5, 188),
        (5, 152, 188),
        (85, 85, 85),
        (102, 102, 102),
        (205, 49, 49),
        (20, 206, 20),
        (181, 186, 0),
        (4, 81, 165),
        (188, 5, 188),
        (5, 152, 188),
        (165, 165, 165),
    ];
    match i {
        0..=15 => {
            let (r, g, b) = if dark {
                DARK[i as usize]
            } else {
                LIGHT[i as usize]
            };
            Color32::from_rgb(r, g, b)
        }
        16..=231 => {
            let n = i - 16;
            let lv = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Color32::from_rgb(lv(n / 36), lv(n / 6 % 6), lv(n % 6))
        }
        232..=255 => {
            let g = 8 + (i - 232) * 10;
            Color32::from_rgb(g, g, g)
        }
    }
}

/// 把按键翻译成终端字节。可打印字符走 `Text` 事件，这里只管功能键与 Ctrl/Alt 组合。
fn key_bytes(key: egui::Key, m: egui::Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    use egui::Key::*;
    if m.mac_cmd || (m.command && !m.ctrl) {
        return None; // Cmd+字母留给界面自己（复制粘贴等）
    }
    let arrow = |c: char| -> Vec<u8> {
        if m.alt {
            format!("\x1b\x1b[{c}").into_bytes()
        } else if m.ctrl {
            format!("\x1b[1;5{c}").into_bytes()
        } else if m.shift {
            format!("\x1b[1;2{c}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{c}").into_bytes()
        } else {
            format!("\x1b[{c}").into_bytes()
        }
    };
    let b = match key {
        Enter if m.shift || m.alt => b"\x1b\r".to_vec(), // 多数 CLI 把它当“换行而不提交”
        Enter => b"\r".to_vec(),
        Backspace if m.alt => b"\x1b\x7f".to_vec(),
        Backspace if m.ctrl => vec![0x08],
        Backspace => vec![0x7f],
        Tab if m.shift => b"\x1b[Z".to_vec(),
        Tab => b"\t".to_vec(),
        Escape => vec![0x1b],
        ArrowUp => arrow('A'),
        ArrowDown => arrow('B'),
        ArrowRight => arrow('C'),
        ArrowLeft => arrow('D'),
        Home => b"\x1b[H".to_vec(),
        End => b"\x1b[F".to_vec(),
        PageUp => b"\x1b[5~".to_vec(),
        PageDown => b"\x1b[6~".to_vec(),
        Delete => b"\x1b[3~".to_vec(),
        Insert => b"\x1b[2~".to_vec(),
        k if m.ctrl => {
            let name = k.name();
            let ch = name
                .chars()
                .next()
                .filter(|_| name.len() == 1)?
                .to_ascii_lowercase();
            match ch {
                'a'..='z' => vec![ch as u8 - b'a' + 1],
                '[' => vec![0x1b],
                '\\' => vec![0x1c],
                ']' => vec![0x1d],
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Key, Modifiers};

    #[derive(Default)]
    struct Sent(std::sync::Mutex<Vec<u8>>);
    impl rd_workbench::term::RemoteIo for Sent {
        fn write_input(&self, bytes: &[u8]) -> bool {
            self.0.lock().unwrap().extend_from_slice(bytes);
            true
        }
        fn resize(&self, _: u16, _: u16) {}
        fn kill(&self) {}
    }

    /// 在终端上向上滚一格滚轮，返回（发给程序的字节，回看行数）。
    fn wheel_up(setup: &[u8]) -> (Vec<u8>, usize) {
        let sent = std::sync::Arc::new(Sent::default());
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut screen = setup.to_vec();
        screen.extend((0..100).flat_map(|i| format!("{i}\r\n").into_bytes()));
        let mut term = TermCore::remote(
            1,
            24,
            80,
            &screen,
            sent.clone(),
            rx,
            std::sync::Arc::new(|| {}),
        );
        let ctx = egui::Context::default();
        let font = FontId::monospace(14.0);
        let at = Pos2::new(100.0, 100.0);
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: Vec2::new(0.0, 3.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        };
        let mut t = 0.0;
        for events in [vec![egui::Event::PointerMoved(at)], vec![wheel]]
            .into_iter()
            .chain(std::iter::repeat_n(vec![], 30))
        {
            t += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 500.0))),
                time: Some(t),
                events,
                ..Default::default()
            };
            let mut o = ctx.run_ui(input, |ui| {
                show(&mut term, ui, &font, false);
            });
            o.textures_delta.clear();
        }
        let bytes = sent.0.lock().unwrap().clone();
        (bytes, term.scrollback())
    }

    #[test]
    fn wheel_goes_to_full_screen_programs_and_scrolls_history_otherwise() {
        // Codex：备用屏幕 + SGR 鼠标上报
        let (bytes, _) = wheel_up(b"\x1b[?1049h\x1b[?1000h\x1b[?1006h");
        assert!(
            bytes.starts_with(b"\x1b[<64;"),
            "{:?}",
            String::from_utf8_lossy(&bytes)
        );
        // less 之类：备用屏幕、没开鼠标，换成方向键
        let (bytes, _) = wheel_up(b"\x1b[?1049h");
        assert!(
            bytes.starts_with(b"\x1b[A"),
            "{:?}",
            String::from_utf8_lossy(&bytes)
        );
        // 主屏幕：本地回看，什么都不发
        let (bytes, back) = wheel_up(b"");
        assert!(bytes.is_empty() && back > 0, "{bytes:?} {back}");
    }

    #[test]
    fn dragging_the_scrollbar_to_the_top_shows_the_oldest_line() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let screen: Vec<u8> = (0..5000)
            .flat_map(|i| format!("{i}\r\n").into_bytes())
            .collect();
        let mut term = TermCore::remote(
            1,
            24,
            80,
            &screen,
            std::sync::Arc::new(Sent::default()),
            rx,
            std::sync::Arc::new(|| {}),
        );
        let ctx = egui::Context::default();
        let font = FontId::monospace(14.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let (from, to) = (Pos2::new(895.0, 480.0), Pos2::new(895.0, 0.0));
        for (i, events) in [
            vec![],
            vec![egui::Event::PointerMoved(from)],
            vec![button(from, true)],
            vec![egui::Event::PointerMoved(to)],
            vec![button(to, false)],
        ]
        .into_iter()
        .enumerate()
        {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 500.0))),
                time: Some(i as f64 * 0.05),
                events,
                ..Default::default()
            };
            let mut o = ctx.run_ui(input, |ui| {
                show(&mut term, ui, &font, false);
            });
            o.textures_delta.clear();
        }
        assert_eq!(term.scrollback(), term.history_len());
        assert!(term.screen().contents().starts_with("0\n"));
    }

    /// 多行粘贴需要确认时，同一批里排在它后面的输入不能越过确认框进程序。真实 PTY：`cat` 把收到的都写进文件。
    /// 依赖 sh / stty，只在 Unix 上运行。
    #[cfg(unix)]
    #[test]
    fn input_after_a_multiline_paste_waits_behind_its_confirmation() {
        use rd_host::session::{SessionManager, SpawnSpec};
        let dir = std::env::temp_dir().join(format!("rd-paste-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("received.txt");
        let m = SessionManager::new();
        let script = format!("stty raw -echo; echo READY; cat > '{}'", out.display());
        let s = m
            .create(
                "cat",
                SpawnSpec {
                    program: "sh".into(),
                    args: vec!["-c".into(), script],
                    cwd: None,
                    env: vec![],
                    rows: 24,
                    cols: 80,
                },
            )
            .unwrap();
        let mut term = TermCore::attach(s.clone(), std::sync::Arc::new(|| {})).unwrap();
        let ctx = egui::Context::default();
        let font = FontId::monospace(14.0);
        let mut t = 0.0;
        let mut frame = |term: &mut TermCore, events: Vec<egui::Event>| {
            t += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 500.0))),
                time: Some(t),
                events,
                ..Default::default()
            };
            let mut o = ctx.run_ui(input, |ui| {
                show(term, ui, &font, true);
            });
            o.textures_delta.clear();
        };
        // 等到程序进入 raw 模式
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !term.screen().contents().contains("READY") {
            assert!(std::time::Instant::now() < end, "程序没有就绪");
            term.pump();
            frame(&mut term, vec![]);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let received = || std::fs::read_to_string(&out).unwrap_or_default();
        let wait_for = |want: &str| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while std::time::Instant::now() < end {
                if received().contains(want) {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            false
        };
        // 对照：普通文字照常到达程序（否则下面的“没到”什么也证明不了）
        frame(&mut term, vec![egui::Event::Text("ok-1\n".into())]);
        assert!(
            wait_for("ok-1"),
            "对照失败：终端没有收到普通输入：{:?}",
            received()
        );
        // 多行粘贴 + 同一批里后面的文字：粘贴等确认，后面的文字也不能先到
        frame(
            &mut term,
            vec![
                egui::Event::Paste("l1\nl2\n".into()),
                egui::Event::Text("LEAK\n".into()),
            ],
        );
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(
            !received().contains("LEAK") && !received().contains("l1"),
            "确认之前输入就进了程序：{:?}",
            received()
        );
        let _ = s.kill_with_grace(std::time::Duration::from_millis(100));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cell_width_and_grid_use_the_font_advance_on_all_platforms() {
        let ctx = egui::Context::default();
        let font = FontId::monospace(14.0);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0))),
            ..Default::default()
        };
        let mut seen = false;
        let mut out = ctx.run_ui(input, |ui| {
            ui.set_min_size(Vec2::new(400.0, 300.0));
            let (cw, ch) = cell_metrics(ui, &font);
            let avail = ui.available_size();
            assert!(cw >= 1.0 && ch >= 1.0, "有效字格尺寸");
            let (rows, cols) = available_grid(ui, &font).expect("有足够空间");
            assert_eq!(cols, (avail.x / cw).floor() as u16);
            assert_eq!(rows, (avail.y / ch).floor() as u16);
            // 两次测量必须稳定，列数不能随重绘漂移
            let (cw2, ch2) = cell_metrics(ui, &font);
            assert!(
                (cw2 - cw).abs() < 0.01 && (ch2 - ch).abs() < 0.01,
                "字格尺寸稳定"
            );
            seen = true;
        });
        out.textures_delta.clear();
        assert!(seen, "界面闭包应执行");
    }

    /// 驱动一个画着 `screen` 的终端：返回（终端，上下文，字格尺寸）和一个“喂事件画一帧”的闭包用的帧函数。
    struct Pane {
        term: TermCore,
        ctx: egui::Context,
        t: f64,
        cell: (f32, f32),
        copied: Vec<String>,
    }

    impl Pane {
        fn new(screen: &str) -> Self {
            let (_tx, rx) = std::sync::mpsc::channel();
            let term = TermCore::remote(
                1,
                24,
                80,
                screen.as_bytes(),
                std::sync::Arc::new(Sent::default()),
                rx,
                std::sync::Arc::new(|| {}),
            );
            let mut p = Pane {
                term,
                ctx: egui::Context::default(),
                t: 0.0,
                cell: (0.0, 0.0),
                copied: vec![],
            };
            p.frame(vec![]);
            p
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            self.t += 0.5; // 帧间隔拉开，免得两次点击被认成双击
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 500.0))),
                time: Some(self.t),
                events,
                ..Default::default()
            };
            let font = FontId::monospace(14.0);
            let (term, cell) = (&mut self.term, &mut self.cell);
            let mut o = self.ctx.run_ui(input, |ui| {
                *cell = cell_metrics(ui, &font);
                show(term, ui, &font, false);
            });
            o.textures_delta.clear();
            for c in o.platform_output.commands {
                if let egui::OutputCommand::CopyText(t) = c {
                    self.copied.push(t);
                }
            }
        }

        /// 第 `row` 行、横向第 `col` 个字格处（可带小数）。
        fn at(&self, col: f32, row: usize) -> Pos2 {
            Pos2::new(col * self.cell.0, (row as f32 + 0.5) * self.cell.1)
        }

        fn button(&mut self, pos: Pos2, button: egui::PointerButton, pressed: bool) {
            self.frame(vec![egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }

        /// 按住 `button` 从 `from` 一步拖到 `to`。
        fn drag(&mut self, button: egui::PointerButton, from: Pos2, to: Pos2) {
            self.frame(vec![egui::Event::PointerMoved(from)]);
            self.button(from, button, true);
            self.frame(vec![egui::Event::PointerMoved(to)]);
            self.button(to, button, false);
        }

        fn select(&mut self, from: (f32, usize), to: (f32, usize)) -> Option<String> {
            let (from, to) = (self.at(from.0, from.1), self.at(to.0, to.1));
            self.drag(egui::PointerButton::Primary, from, to);
            self.term.selected_text()
        }
    }

    #[test]
    fn drag_selects_from_where_the_button_went_down_and_only_past_half_a_cell() {
        let mut p = Pane::new("abcdefghij\r\nklmnopqrst");
        assert_eq!(p.select((2.1, 0), (5.1, 0)).as_deref(), Some("cde"));
        assert_eq!(
            p.select((4.9, 0), (2.1, 0)).as_deref(),
            Some("cde"),
            "反向拖"
        );
        assert_eq!(p.select((2.7, 0), (5.7, 0)).as_deref(), Some("def"));
        assert_eq!(
            p.select((8.1, 0), (2.1, 1)).as_deref(),
            Some("ij\nkl"),
            "跨行"
        );
    }

    #[test]
    fn drag_takes_a_wide_character_once_past_its_middle() {
        let mut p = Pane::new("中文字符");
        assert_eq!(p.select((0.2, 0), (3.2, 0)).as_deref(), Some("中文"));
        assert_eq!(p.select((0.2, 0), (2.8, 0)).as_deref(), Some("中"));
        assert_eq!(p.select((1.2, 0), (4.1, 0)).as_deref(), Some("文"));
    }

    #[test]
    fn right_button_keeps_the_selection_and_its_menu_copies_it() {
        let mut p = Pane::new("abcdefghij");
        assert_eq!(p.select((0.1, 0), (3.1, 0)).as_deref(), Some("abc"));
        let (from, to) = (p.at(5.0, 0), p.at(9.0, 0));
        p.drag(egui::PointerButton::Secondary, from, to);
        assert_eq!(
            p.term.selected_text().as_deref(),
            Some("abc"),
            "右键拖动不改选区"
        );

        let at = p.at(20.0, 2);
        p.frame(vec![egui::Event::PointerMoved(at)]);
        p.button(at, egui::PointerButton::Secondary, true);
        p.button(at, egui::PointerButton::Secondary, false);
        p.frame(vec![]);
        assert!(egui::Popup::is_any_open(&p.ctx), "右键弹出菜单");
        // 菜单第一项是“复制”
        let item = at + Vec2::new(20.0, 14.0);
        p.frame(vec![egui::Event::PointerMoved(item)]);
        p.button(item, egui::PointerButton::Primary, true);
        p.button(item, egui::PointerButton::Primary, false);
        assert_eq!(p.copied, ["abc"]);
    }

    #[test]
    fn drag_beyond_the_edge_scrolls_faster_the_further_it_goes() {
        assert_eq!(edge_scroll_lines(0.5, 20.0), 1, "刚出边缘：每帧一行");
        assert_eq!(
            edge_scroll_lines(65.0, 20.0),
            4,
            "超出 3 个多行高：每帧滚 4 行"
        );
        assert_eq!(edge_scroll_lines(0.0, 20.0), 1);
    }

    #[test]
    fn function_keys_and_ctrl_combos_map_to_terminal_bytes() {
        let none = Modifiers::NONE;
        assert_eq!(key_bytes(Key::Enter, none, false), Some(b"\r".to_vec()));
        assert_eq!(key_bytes(Key::Backspace, none, false), Some(vec![0x7f]));
        assert_eq!(
            key_bytes(Key::ArrowUp, none, false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            key_bytes(Key::ArrowUp, none, true),
            Some(b"\x1bOA".to_vec()),
            "应用光标模式"
        );
        assert_eq!(key_bytes(Key::C, Modifiers::CTRL, false), Some(vec![3]));
        assert_eq!(key_bytes(Key::D, Modifiers::CTRL, false), Some(vec![4]));
        assert_eq!(
            key_bytes(Key::Tab, Modifiers::SHIFT, false),
            Some(b"\x1b[Z".to_vec())
        );
        assert_eq!(
            key_bytes(Key::A, none, false),
            None,
            "可打印字符由 Text 事件负责，避免重复输入"
        );
    }

    /// 按终端列对齐展开：宽字符占两列，后半列用 WIDE_CONT 占位。
    fn cells(s: &str) -> Vec<char> {
        s.chars()
            .flat_map(|c| {
                if c >= '\u{2E80}' {
                    vec![c, WIDE_CONT]
                } else {
                    vec![c]
                }
            })
            .collect()
    }

    fn hit(line: &str, col: usize) -> Option<(String, Option<usize>, u16, u16)> {
        path_at_cells(&cells(line), col).map(|h| (h.path, h.line, h.start_col, h.end_col))
    }

    #[test]
    fn compiler_style_locations_are_clickable() {
        let l = "  --> crates/rd-host-ui/src/app.rs:215:5";
        assert_eq!(
            hit(l, 10),
            Some(("crates/rd-host-ui/src/app.rs".into(), Some(215), 6, 39)),
            "取行号、丢列号，范围含 :行:列"
        );
        assert_eq!(
            hit(l, 39),
            Some(("crates/rd-host-ui/src/app.rs".into(), Some(215), 6, 39)),
            "点在列号上也算"
        );
        assert_eq!(hit(l, 3), None, "箭头不是路径");
        assert_eq!(
            hit("Edit ./README.md.", 8).map(|h| h.0),
            Some("./README.md".into()),
            "句末的点不属于路径，开头的 ./ 保留"
        );
        assert_eq!(
            hit("error: see `src/lib.rs:9`, then", 14).map(|h| (h.0, h.1)),
            Some(("src/lib.rs".into(), Some(9))),
            "反引号、逗号是边界"
        );
        assert_eq!(
            hit(r"C:\work\app\main.rs:12", 5).map(|h| (h.0, h.1)),
            Some((r"C:\work\app\main.rs".into(), Some(12))),
            "Windows 盘符路径"
        );
    }

    #[test]
    fn wide_characters_do_not_shift_the_clicked_column() {
        // “错误在 ” 占 6 列，路径从第 7 列开始；点路径中间必须命中，点在中文上不命中
        let l = "错误在 src/app.rs:7";
        assert_eq!(
            hit(l, 10).map(|h| (h.0, h.1, h.2)),
            Some(("src/app.rs".into(), Some(7), 7))
        );
        assert_eq!(hit(l, 2), None, "点中文不命中");
        // 路径后紧跟中文：中文是边界，不会被吞进路径
        let l = "见src/a.rs:3处";
        assert_eq!(
            hit(l, 4).map(|h| (h.0, h.1)),
            Some(("src/a.rs".into(), Some(3)))
        );
    }

    #[test]
    fn non_file_text_is_not_a_link() {
        assert_eq!(
            hit("see https://example.com/a/b.html now", 12),
            None,
            "网址交给浏览器，不当文件"
        );
        assert_eq!(hit("version 1.2 released", 9), None, "版本号不是文件");
        assert_eq!(hit("e.g. this", 1), None);
        assert_eq!(
            hit("main.c:12: error", 2).map(|h| (h.0, h.1)),
            Some(("main.c".into(), Some(12))),
            "单字母扩展名带行号才算"
        );
        assert_eq!(hit("plain words here", 2), None);
        assert_eq!(hit("a.rs", 99), None, "越界列号不 panic");
    }

    #[test]
    fn xterm_palette_has_the_standard_anchor_colors() {
        assert_eq!(xterm_color(0, true), Color32::from_rgb(0, 0, 0));
        assert_eq!(xterm_color(15, true), Color32::from_rgb(255, 255, 255));
        assert_eq!(xterm_color(16, true), Color32::from_rgb(0, 0, 0));
        assert_eq!(xterm_color(196, true), Color32::from_rgb(255, 0, 0));
        assert_eq!(xterm_color(231, true), Color32::from_rgb(255, 255, 255));
        assert_eq!(xterm_color(232, true), Color32::from_rgb(8, 8, 8));
        // 6×6×6 色块与灰阶不分深浅
        assert_eq!(xterm_color(196, false), xterm_color(196, true));
        assert_eq!(xterm_color(232, false), xterm_color(232, true));
    }

    #[test]
    fn terminal_background_and_default_text_follow_the_app_theme() {
        for visuals in [egui::Visuals::light(), egui::Visuals::dark()] {
            let pal = palette(&visuals);
            assert_eq!(pal.bg, visuals.extreme_bg_color, "终端底色和编辑区同色");
            assert_eq!(pal.fg, visuals.text_color());
            assert_eq!(pal.sel, visuals.selection.bg_fill);
            assert_eq!(
                color(rd_workbench::vt100::Color::Default, false, pal),
                visuals.extreme_bg_color
            );
            assert_eq!(
                color(rd_workbench::vt100::Color::Default, true, pal),
                visuals.text_color()
            );
        }
        // 浅色主题下终端不是黑的
        let light = palette(&egui::Visuals::light());
        assert!(
            luminance(light.bg) > 0.8,
            "浅色主题的终端底色应该是浅的：{:?}",
            light.bg
        );
        assert!(
            contrast(light.fg, light.bg) >= MIN_CONTRAST,
            "默认前景在底色上要看得清"
        );
    }

    #[test]
    fn light_theme_ansi_white_is_dark_enough_to_read_on_the_light_background() {
        let bg = palette(&egui::Visuals::light()).bg;
        // 按深色底设计的 TUI 会大量用 ANSI 白（7）：浅色主题下它必须能在白底上读出来
        assert!(
            contrast(xterm_color(7, false), bg) >= MIN_CONTRAST,
            "ANSI 7 在浅色底上对比度 {}",
            contrast(xterm_color(7, false), bg)
        );
        assert_eq!(
            xterm_color(7, true),
            Color32::from_rgb(229, 229, 229),
            "深色主题的调色板不变"
        );
    }

    #[test]
    fn contrast_is_raised_to_the_minimum_without_touching_readable_colors() {
        let white = Color32::WHITE;
        // 白底白字：拉到够
        let fixed = ensure_contrast(Color32::WHITE, white, MIN_CONTRAST);
        assert!(contrast(fixed, white) >= MIN_CONTRAST, "{fixed:?}");
        // 已经够的不动
        let dark_grey = Color32::from_rgb(40, 40, 40);
        assert_eq!(ensure_contrast(dark_grey, white, MIN_CONTRAST), dark_grey);
        // 浅灰字（TUI 常用的 dim 白）
        let fixed = ensure_contrast(Color32::from_rgb(212, 212, 216), white, MIN_CONTRAST);
        assert!(contrast(fixed, white) >= MIN_CONTRAST);
        // 反过来：深底上的深字往白拉
        let dark_bg = Color32::from_rgb(22, 27, 36);
        let fixed = ensure_contrast(Color32::from_rgb(30, 30, 30), dark_bg, MIN_CONTRAST);
        assert!(contrast(fixed, dark_bg) >= MIN_CONTRAST);
    }
}
