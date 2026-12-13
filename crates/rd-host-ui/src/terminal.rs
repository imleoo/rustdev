//! 嵌入界面的终端：挂接宿主机内部的 PTY 会话，用 vt100 解析输出，用 egui 绘制。
//!
//! 会话由宿主机的 `SessionManager` 持有，手机挂接的是同一个会话，所以两端看到同一屏、都能输入。
//! 界面这一端只是又一个订阅者：断开界面不会结束会话。

use eframe::egui::{self, Color32, FontId, Pos2, Rect, Sense, Vec2};
use rd_workbench::term::TermCore;

const BG: Color32 = Color32::from_rgb(24, 24, 27);
const FG: Color32 = Color32::from_rgb(212, 212, 216);

/// 绘制并处理输入。`font` 必须是等宽字体。
pub fn show(term: &mut TermCore, ui: &mut egui::Ui, font: &FontId) {
    term.pump();
    let cell = ui.painter().layout_no_wrap("M".into(), font.clone(), FG).size();
    let (cw, ch) = (cell.x.max(1.0), cell.y.max(1.0));
    let avail = ui.available_size();
    let (rect, resp) = ui.allocate_exact_size(avail, Sense::click_and_drag());
    let id = resp.id;
    if resp.clicked() || resp.drag_started() {
        resp.request_focus();
    }
    let focused = resp.has_focus();
    if focused {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true });
        });
    }
    // 按控件大小调整 PTY：窗口形态变了（拖窄、切换面板）终端跟着变
    term.fit((rect.height() / ch).floor() as u16, (rect.width() / cw).floor() as u16);
    if focused {
        handle_input(term, ui);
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
            term.scroll(acc);
        }
    }
    handle_selection(term, &resp, rect, cw, ch);
    paint(term, ui, rect, font, (cw, ch), focused);
}

fn cell_at(term: &TermCore, rect: Rect, pos: Pos2, cw: f32, ch: f32) -> (u16, u16) {
    let (rows, cols) = term.size();
    let col = (((pos.x - rect.min.x) / cw).floor().max(0.0) as u16).min(cols - 1);
    let row = (((pos.y - rect.min.y) / ch).floor().max(0.0) as u16).min(rows - 1);
    (row, col)
}

fn handle_selection(term: &mut TermCore, resp: &egui::Response, rect: Rect, cw: f32, ch: f32) {
    if term.scrollback() != 0 {
        return;
    }
    if resp.drag_started() {
        if let Some(p) = resp.interact_pointer_pos() {
            let c = cell_at(term, rect, p, cw, ch);
            term.sel = Some((c, c));
        }
    } else if resp.dragged() {
        if let (Some(p), Some((a, _))) = (resp.interact_pointer_pos(), term.sel) {
            term.sel = Some((a, cell_at(term, rect, p, cw, ch)));
        }
    } else if resp.clicked() {
        term.sel = None;
    }
}

fn handle_input(term: &mut TermCore, ui: &mut egui::Ui) {
    let events = ui.input(|i| i.events.clone());
    let mac = cfg!(target_os = "macos");
    for ev in events {
        match ev {
            egui::Event::Text(t) => term.send(t.as_bytes()),
            egui::Event::Paste(t) => term.paste(&t),
            egui::Event::Copy => match term.selected_text() {
                Some(t) => ui.ctx().copy_text(t),
                None if !mac => term.send(&[0x03]), // Windows/Linux 的 Ctrl+C 没有选区时就是中断
                None => {}
            },
            egui::Event::Cut if !mac => term.send(&[0x18]),
            egui::Event::Key { key, pressed: true, modifiers, .. } => {
                if let Some(b) = key_bytes(key, modifiers, term.application_cursor()) {
                    term.send(&b);
                }
            }
            _ => {}
        }
    }
}

fn paint(term: &TermCore, ui: &egui::Ui, rect: Rect, font: &FontId, (cw, ch): (f32, f32), focused: bool) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, BG);
    let screen = term.screen();
    let (rows, cols) = term.size();
    let cursor = (!screen.hide_cursor() && screen.scrollback() == 0).then(|| screen.cursor_position());
    let sel = term.sel.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
    let in_sel = |r: u16, c: u16| sel.is_some_and(|(s, e)| (r, c) >= s && (r, c) <= e);
    let sel_bg = Color32::from_rgb(38, 79, 120);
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
                let w = painter.text(Pos2::new(x, y), egui::Align2::LEFT_TOP, run.as_str(), font.clone(), fg).width();
                if underline {
                    painter.line_segment([Pos2::new(x, y + ch - 1.0), Pos2::new(x + w, y + ch - 1.0)], egui::Stroke::new(1.0, fg));
                }
            }
            run.clear();
        };
        for c in 0..cols {
            let Some(cell) = screen.cell(r, c) else { continue };
            if cell.is_wide_continuation() {
                continue;
            }
            let x = rect.min.x + c as f32 * cw;
            let width = if cell.is_wide() { 2.0 * cw } else { cw };
            let mut fg = color(cell.fgcolor(), true);
            let mut bg = color(cell.bgcolor(), false);
            if cell.inverse() {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.dim() {
                fg = fg.gamma_multiply(0.6);
            }
            let is_cursor = cursor == Some((r, c));
            if is_cursor && focused {
                std::mem::swap(&mut fg, &mut bg);
                if bg == fg {
                    fg = BG;
                }
            }
            if in_sel(r, c) {
                bg = sel_bg;
            }
            if bg != BG || (is_cursor && focused) || in_sel(r, c) {
                painter.rect_filled(Rect::from_min_size(Pos2::new(x, y), Vec2::new(width, ch)), 0.0, bg);
            }
            if is_cursor && !focused {
                painter.rect_stroke(Rect::from_min_size(Pos2::new(x, y), Vec2::new(width, ch)), 0.0, egui::Stroke::new(1.0, FG), egui::StrokeKind::Inside);
            }
            let text = cell.contents();
            if text.is_empty() || text == " " {
                flush(&mut run, run_x, run_style);
                run_style = None;
                continue;
            }
            let style = (fg, cell.underline());
            if cell.is_wide() || run_style != Some(style) {
                flush(&mut run, run_x, run_style);
                run_x = x;
                run_style = Some(style);
            }
            run.push_str(text);
            if cell.is_wide() {
                flush(&mut run, run_x, run_style);
                run_style = None;
            }
            // 窄字符之间隔了空格：上面已 flush，这里不需要补空格
        }
        flush(&mut run, run_x, run_style);
    }

    if screen.scrollback() > 0 {
        painter.text(rect.right_top() + Vec2::new(-6.0, 4.0), egui::Align2::RIGHT_TOP, format!("↑ {}", screen.scrollback()), FontId::proportional(11.0), Color32::from_gray(150));
    }
    if let Some(code) = term.exited {
        let msg = match code {
            Some(c) => format!("会话已结束（退出码 {c}）"),
            None => "会话已结束".to_string(),
        };
        let bar = Rect::from_min_size(Pos2::new(rect.min.x, rect.max.y - 24.0), Vec2::new(rect.width(), 24.0));
        painter.rect_filled(bar, 0.0, Color32::from_rgb(70, 40, 40));
        painter.text(bar.left_center() + Vec2::new(8.0, 0.0), egui::Align2::LEFT_CENTER, msg, FontId::proportional(13.0), Color32::from_rgb(240, 200, 200));
    }
}

fn color(c: rd_workbench::vt100::Color, is_fg: bool) -> Color32 {
    match c {
        rd_workbench::vt100::Color::Default => {
            if is_fg {
                FG
            } else {
                BG
            }
        }
        rd_workbench::vt100::Color::Idx(i) => xterm_color(i),
        rd_workbench::vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    }
}

fn xterm_color(i: u8) -> Color32 {
    const BASE: [(u8, u8, u8); 16] = [
        (0, 0, 0), (205, 49, 49), (13, 188, 121), (229, 229, 16), (36, 114, 200), (188, 63, 188), (17, 168, 205), (229, 229, 229),
        (102, 102, 102), (241, 76, 76), (35, 209, 139), (245, 245, 67), (59, 142, 234), (214, 112, 214), (41, 184, 219), (255, 255, 255),
    ];
    match i {
        0..=15 => {
            let (r, g, b) = BASE[i as usize];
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
            let ch = name.chars().next().filter(|_| name.len() == 1)?.to_ascii_lowercase();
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

    #[test]
    fn function_keys_and_ctrl_combos_map_to_terminal_bytes() {
        let none = Modifiers::NONE;
        assert_eq!(key_bytes(Key::Enter, none, false), Some(b"\r".to_vec()));
        assert_eq!(key_bytes(Key::Backspace, none, false), Some(vec![0x7f]));
        assert_eq!(key_bytes(Key::ArrowUp, none, false), Some(b"\x1b[A".to_vec()));
        assert_eq!(key_bytes(Key::ArrowUp, none, true), Some(b"\x1bOA".to_vec()), "应用光标模式");
        assert_eq!(key_bytes(Key::C, Modifiers::CTRL, false), Some(vec![3]));
        assert_eq!(key_bytes(Key::D, Modifiers::CTRL, false), Some(vec![4]));
        assert_eq!(key_bytes(Key::Tab, Modifiers::SHIFT, false), Some(b"\x1b[Z".to_vec()));
        assert_eq!(key_bytes(Key::A, none, false), None, "可打印字符由 Text 事件负责，避免重复输入");
    }

    #[test]
    fn xterm_palette_has_the_standard_anchor_colors() {
        assert_eq!(xterm_color(0), Color32::from_rgb(0, 0, 0));
        assert_eq!(xterm_color(15), Color32::from_rgb(255, 255, 255));
        assert_eq!(xterm_color(16), Color32::from_rgb(0, 0, 0));
        assert_eq!(xterm_color(196), Color32::from_rgb(255, 0, 0));
        assert_eq!(xterm_color(231), Color32::from_rgb(255, 255, 255));
        assert_eq!(xterm_color(232), Color32::from_rgb(8, 8, 8));
    }
}
