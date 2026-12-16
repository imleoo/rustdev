//! 控制台界面的绘制。窗口宽度决定同时显示几栏，规则在 `rd_workbench::layout`，与桌面界面一致。

use crate::app::{App, GitItem, Popup};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, List, ListItem, Paragraph, Wrap},
    Frame,
};
use rd_core::account::format_device_code;
use rd_host::status::{AccountState, LinkState};
use rd_workbench::{
    highlight::{segments, Class},
    layout::{Mode, Pane},
    terminals::{assess, Assess, Caveat, Terminals},
    workbench::{status_of, Side, TabKind, Tone},
};

const GRAY: Color = Color::DarkGray;

/// 语法高亮用 16 色的标准 ANSI 色，8 色或 16 色的 Linux 终端上也能用，颜色随终端自己的配色方案走。
fn class_style(c: Class) -> Style {
    let fg = match c {
        Class::Plain | Class::Operator => return Style::default(),
        Class::Keyword => Color::LightBlue,
        Class::String => Color::Yellow,
        Class::Comment => GRAY,
        Class::Number => Color::LightGreen,
        Class::Constant => Color::LightMagenta,
        Class::Type => Color::Cyan,
        Class::Variable => Color::LightCyan,
        Class::Function => Color::LightYellow,
        Class::Heading => return Style::default().fg(Color::LightBlue).add_modifier(Modifier::BOLD),
    };
    Style::default().fg(fg)
}

/// 把一行按高亮段变成带颜色的片段，并从第 `skip` 个字符开始（横向滚动）。`plain` 是无高亮部分的样式。
fn styled_spans(line: &str, runs: &[rd_workbench::highlight::Run], skip: usize, plain: Style) -> Vec<Span<'static>> {
    let mut left = skip;
    let mut out = Vec::new();
    for (class, text) in segments(line, runs) {
        let n = text.chars().count();
        if left >= n {
            left -= n;
            continue;
        }
        let shown: String = text.chars().skip(left).collect();
        left = 0;
        out.push(Span::styled(shown, if class == Class::Plain { plain } else { plain.patch(class_style(class)) }));
    }
    out
}

fn tone(t: Tone) -> Color {
    match t {
        Tone::Added => Color::Green,
        Tone::Deleted => Color::Red,
        Tone::Renamed => Color::Cyan,
        Tone::Conflict => Color::LightRed,
        Tone::Modified => Color::Yellow,
    }
}

/// 各栏在 `body` 里的位置，按从左到右。
pub fn split_panes(body: Rect, mode: Mode, shown: &[Pane]) -> Vec<(Pane, Rect)> {
    if shown.len() == 1 {
        return vec![(shown[0], body)];
    }
    let w = body.width;
    let widths: Vec<Constraint> = match (mode, shown) {
        (Mode::Wide, _) => vec![Constraint::Length((w / 5).clamp(26, 40)), Constraint::Min(30), Constraint::Length((w * 2 / 5).max(40))],
        (_, [Pane::Explorer, Pane::Viewer]) => vec![Constraint::Length((w * 3 / 10).clamp(24, 44)), Constraint::Min(20)],
        _ => vec![Constraint::Min(20), Constraint::Length(w / 2)],
    };
    Layout::horizontal(widths).split(body).iter().zip(shown).map(|(r, p)| (*p, *r)).collect()
}

pub fn draw(app: &mut App, f: &mut Frame) {
    let area = f.area();
    let shown = app.relayout(area.width);
    // 太矮时依次去掉页脚和顶栏，给正文留位置
    let (header_h, footer_h) = (u16::from(area.height >= 8), u16::from(area.height >= 6));
    let tabs_h = u16::from(app.mode != Mode::Wide && area.height >= 8);
    let [header, tabs, body, footer] = Layout::vertical([Constraint::Length(header_h), Constraint::Length(tabs_h), Constraint::Min(1), Constraint::Length(footer_h)]).areas(area);
    if header_h > 0 {
        draw_header(app, f, header);
    }
    if tabs_h > 0 {
        draw_tabs(app, f, tabs, &shown);
    }
    if footer_h > 0 {
        draw_footer(app, f, footer);
    }
    app.rects = split_panes(body, app.mode, &shown);
    for (pane, rect) in app.rects.clone() {
        match pane {
            Pane::Explorer => draw_explorer(app, f, rect),
            Pane::Viewer => draw_viewer(app, f, rect),
            Pane::Terminal => draw_terminal(app, f, rect),
        }
    }
    draw_popup(app, f, area);
}

fn pane_block<'a>(app: &App, pane: Pane, title: String) -> Block<'a> {
    let focused = app.focus == pane;
    Block::default()
        .borders(Borders::ALL)
        .border_type(if focused { BorderType::Thick } else { BorderType::Plain })
        .border_style(Style::default().fg(if focused { Color::Cyan } else { GRAY }))
        .title(title)
}

fn pane_name(app: &App, p: Pane) -> &'static str {
    match p {
        Pane::Explorer => app.t("文件", "Files"),
        Pane::Viewer => app.t("查看", "View"),
        Pane::Terminal => app.t("终端", "Terminal"),
    }
}

fn draw_header(app: &App, f: &mut Frame, r: Rect) {
    let status = app.running.as_ref().map(|r| r.status());
    let (color, text) = match status.as_ref().map(|s| &s.link) {
        None => (Color::Gray, app.t("未运行", "Stopped").to_string()),
        Some(LinkState::Connecting) => (Color::Yellow, app.t("正在连接…", "Connecting…").to_string()),
        Some(LinkState::Connected) => (Color::Green, app.t("已连接", "Connected").to_string()),
        Some(LinkState::Offline { retry_secs, .. }) => (Color::Red, if app.cjk { format!("离线，{retry_secs} 秒后重试") } else { format!("Offline, retry in {retry_secs}s") }),
    };
    let mut spans = vec![Span::styled("● ", Style::default().fg(color)), Span::styled(text, Style::default().add_modifier(Modifier::BOLD))];
    if let Some(code) = status.as_ref().and_then(|s| s.code.as_ref()) {
        spans.push(Span::raw(format!("   {} ", app.t("设备码", "code"))));
        spans.push(Span::styled(format_device_code(&code.code), Style::default().fg(Color::Black).bg(Color::Yellow).add_modifier(Modifier::BOLD)));
    } else if let Some(AccountState::Joined { contact }) = status.as_ref().map(|s| &s.account) {
        spans.push(Span::styled(format!("   {contact}"), Style::default().fg(GRAY)));
    }
    if let Some(i) = app.wb.selected() {
        if let Some(p) = app.wb.projects().get(i) {
            spans.push(Span::styled(format!("   {}", p.name), Style::default().fg(Color::Cyan)));
            if let Some(b) = app.wb.branch() {
                spans.push(Span::raw(format!(" ⎇ {b}")));
            }
            if app.wb.change_count() > 0 {
                spans.push(Span::styled(format!(" ±{}", app.wb.change_count()), Style::default().fg(Color::Yellow)));
            }
        }
    }
    if let Some(m) = &app.message {
        spans.push(Span::styled(format!("   {m}"), Style::default().fg(Color::LightRed)));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), r);
}

fn draw_tabs(app: &App, f: &mut Frame, r: Rect, shown: &[Pane]) {
    let spans: Vec<Span> = Pane::ALL
        .iter()
        .enumerate()
        .flat_map(|(i, p)| {
            let on = app.focus == *p;
            let vis = shown.contains(p);
            let style = if on {
                Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else if vis {
                Style::default().fg(Color::Cyan)
            } else {
                Style::default().fg(GRAY)
            };
            [Span::styled(format!(" {} {} ", i + 1, pane_name(app, *p)), style), Span::raw(" ")]
        })
        .collect();
    f.render_widget(Paragraph::new(Line::from(spans)), r);
}

fn draw_footer(app: &App, f: &mut Frame, r: Rect) {
    let text = if app.prefix {
        app.t("命令：1/2/3 切栏  t 新会话  o 换工具  n/N 切会话  x 关会话  g 文件/Git  p 项目  s 状态  q 退出  Ctrl-] 发送 Ctrl-]", "cmd: 1/2/3 pane  t new  o tool  n/N session  x close  g files/git  p project  s status  q quit  Ctrl-] sends Ctrl-]").to_string()
    } else {
        match app.focus {
            Pane::Terminal if app.terminal_running() => app.t("所有按键交给 AI 工具；Ctrl-] 再按键 = 命令（? 帮助）", "Keys go to the tool; Ctrl-] then a key = command (? help)").to_string(),
            Pane::Terminal if app.terms.active_id().is_some() => app.t("t 新会话  o 换工具  n/N 切会话  x 关闭  Tab 切栏  ? 帮助", "t new session  o tool  n/N session  x close  Tab pane  ? help").to_string(),
            Pane::Terminal => app.t("t 新会话  o 换工具  E 其他终端里的工具  Tab 切栏  ? 帮助  q 退出", "t new session  o tool  E tools in other terminals  Tab pane  ? help  q quit").to_string(),
            Pane::Explorer if app.side == Side::Git => app.t("空格 暂存/取消  a 全部暂存  u 全部取消  c 提交  P 推送  Enter 看差异  g 文件  ? 帮助", "Space stage/unstage  a stage all  u unstage all  c commit  P push  Enter diff  g files  ? help").to_string(),
            Pane::Explorer => app.t("↑↓ 选择  Enter 打开  g 源代码管理  p 项目  Tab 切栏  ? 帮助  q 退出", "↑↓ move  Enter open  g source control  p project  Tab pane  ? help  q quit").to_string(),
            Pane::Viewer if app.editor.is_some() => app.t("编辑中：Ctrl-S 保存  Esc 退出编辑  Ctrl-] 命令", "Editing: Ctrl-S save  Esc done  Ctrl-] command").to_string(),
            Pane::Viewer => app.t("↑↓ 滚动  e 编辑  [ ] 切标签  w 关闭  Tab 切栏  ? 帮助  q 退出", "↑↓ scroll  e edit  [ ] tab  w close  Tab pane  ? help  q quit").to_string(),
        }
    };
    f.render_widget(Paragraph::new(text).style(Style::default().fg(GRAY)), r);
}

fn draw_explorer(app: &mut App, f: &mut Frame, r: Rect) {
    let title = match app.side {
        Side::Files => format!(" {} ", app.t("文件", "Files")),
        Side::Git => format!(" {} {} ", app.t("源代码管理", "Source Control"), app.wb.change_count()),
    };
    let block = pane_block(app, Pane::Explorer, title);
    let inner = block.inner(r);
    f.render_widget(block, r);
    if app.wb.selected().is_none() {
        let msg = app.t("还没有打开项目（按 p 项目管理，再按 a 打开目录）", "No projects open (press p then a to open a folder)");
        f.render_widget(Paragraph::new(msg).style(Style::default().fg(GRAY)).wrap(Wrap { trim: true }), inner);
        return;
    }
    let hl = Style::default().add_modifier(Modifier::REVERSED);
    match app.side {
        Side::Files => {
            let rows = app.tree_rows();
            let items: Vec<ListItem> = rows
                .iter()
                .map(|row| {
                    let indent = "  ".repeat(row.depth);
                    let mark = if row.is_dir { if row.expanded { "▾ " } else { "▸ " } } else { "  " };
                    let mut style = Style::default();
                    if row.dirty {
                        style = style.fg(Color::Yellow);
                    }
                    let mut spans = vec![Span::raw(indent), Span::styled(format!("{mark}{}", row.name), if let Some((_, t)) = row.status { style.fg(tone(t)) } else { style })];
                    if let Some((c, t)) = row.status {
                        spans.push(Span::styled(format!(" {c}"), Style::default().fg(tone(t))));
                    }
                    ListItem::new(Line::from(spans))
                })
                .collect();
            f.render_stateful_widget(List::new(items).highlight_style(hl), inner, &mut app.tree);
        }
        Side::Git => {
            let items_data = app.git_items();
            let mut lines: Vec<ListItem> = Vec::new();
            if let Some(b) = app.wb.branch() {
                lines.push(ListItem::new(Line::from(Span::styled(format!("⎇ {b}"), Style::default().add_modifier(Modifier::BOLD)))));
            }
            if let Some(e) = app.wb.git_error() {
                lines.push(ListItem::new(Line::from(Span::styled(e.to_string(), Style::default().fg(Color::LightRed)))));
            }
            if items_data.is_empty() && app.wb.branch().is_some() {
                lines.push(ListItem::new(Line::from(Span::styled(app.t("没有改动", "No changes"), Style::default().fg(GRAY)))));
            }
            // 顶部有分支等说明行时，选中项的下标要整体后移
            let offset = lines.len();
            for it in &items_data {
                lines.push(match it {
                    GitItem::Header(t) => ListItem::new(Line::from(Span::styled(t.clone(), Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)))),
                    GitItem::Change(c, staged) => {
                        let (ch, t) = status_of(c, *staged);
                        let (name, dir) = c.path.rsplit_once('/').map_or((c.path.as_str(), ""), |(d, n)| (n, d));
                        ListItem::new(Line::from(vec![Span::styled(format!(" {ch} "), Style::default().fg(tone(t)).add_modifier(Modifier::BOLD)), Span::styled(name.to_string(), Style::default().fg(tone(t))), Span::styled(format!(" {dir}"), Style::default().fg(GRAY))]))
                    }
                });
            }
            let mut st = ratatui::widgets::ListState::default().with_offset(0);
            st.select(app.git.selected().map(|i| i + offset));
            f.render_stateful_widget(List::new(lines).highlight_style(hl), inner, &mut st);
        }
    }
}

fn draw_shortcuts(app: &App, f: &mut Frame, area: Rect) {
    let heading = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
    let key = Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    let shortcuts = [
        ("", app.t("系统快捷键", "Keyboard shortcuts")),
        ("?", app.t("查看完整帮助", "Show all shortcuts")),
        ("Ctrl-]", app.t("终端输入时先按，再按命令键", "Prefix in a live terminal")),
        ("1 / 2 / 3", app.t("文件 / 查看 / 终端", "Files / View / Terminal")),
        ("Tab / Shift-Tab", app.t("循环切栏", "Cycle panes")),
        ("p", app.t("切换项目", "Switch project")),
        ("s / q", app.t("宿主机状态 / 退出宿主机", "Host status / Quit host")),
        ("", app.t("终端会话", "Terminal sessions")),
        ("t", app.t("在当前项目新建会话", "New session in project")),
        ("o", app.t("切换工具", "Switch tool")),
        ("n / N", app.t("下一个 / 上一个会话", "Next / previous session")),
        ("x", app.t("结束当前会话", "End current session")),
        ("E", app.t("查看外部工具", "External tools")),
        ("", app.t("文件与编辑", "Files and editing")),
        ("Enter", app.t("文件栏打开文件或差异", "Open file or diff in Files")),
        ("g / r", app.t("切换文件与 Git / 刷新", "Files or Git / Refresh")),
        ("[ / ] / w", app.t("上个 / 下个 / 关闭标签", "Previous / next / close tab")),
        ("e", app.t("编辑当前文件", "Edit current file")),
        ("Ctrl-S / Esc", app.t("保存 / 退出编辑", "Save / leave editor")),
    ];
    let spaced = area.height as usize >= shortcuts.len() + 2;
    let mut lines = Vec::with_capacity(shortcuts.len() + 2);
    for (keys, action) in shortcuts {
        if keys.is_empty() {
            if spaced && !lines.is_empty() {
                lines.push(Line::from(""));
            }
            lines.push(Line::from(Span::styled(action, heading)));
        } else {
            lines.push(Line::from(vec![Span::styled(format!("{keys:<16}"), key), Span::raw(action)]));
        }
    }
    let x = area.width.saturating_sub(44) / 2;
    let y = area.height.saturating_sub(lines.len() as u16) / 2;
    let rect = Rect::new(area.x + x, area.y + y, area.width - x, area.height - y);
    f.render_widget(Paragraph::new(lines), rect);
}

fn draw_viewer(app: &mut App, f: &mut Frame, r: Rect) {
    let block = pane_block(app, Pane::Viewer, format!(" {} ", app.t("查看", "View")));
    let inner = block.inner(r);
    f.render_widget(block, r);
    if app.wb.tabs().is_empty() {
        draw_shortcuts(app, f, inner);
        return;
    }
    let [tab_row, body] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    let active = app.wb.active();
    let tabs: Vec<Span> = app
        .wb
        .tabs()
        .iter()
        .enumerate()
        .flat_map(|(i, t)| [Span::styled(format!(" {}{} ", if i == active && app.editor.as_ref().is_some_and(|e| e.dirty) { "● " } else { "" }, t.title()), if i == active { Style::default().fg(Color::Black).bg(Color::Cyan) } else { Style::default().fg(GRAY) }), Span::raw(" ")])
        .collect();
    f.render_widget(Paragraph::new(Line::from(tabs)), tab_row);
    if app.editor.is_some() {
        // 编辑缓冲的实时语法高亮；后台重算前，没变的行沿用旧颜色
        let runs = app.wb.active_tab().and_then(|t| t.edit.as_ref()).map(|e| e.live.runs());
        let focused = app.focus == Pane::Viewer && app.popup.is_none();
        let Some(ed) = app.editor.as_mut() else { return };
        let digits = ed.lines.len().to_string().len().max(3);
        let (rows, cols) = (body.height as usize, (body.width as usize).saturating_sub(digits + 1));
        let cx = ed.scroll_to_cursor(rows, cols);
        let view: Vec<Line> = ed
            .lines
            .iter()
            .enumerate()
            .skip(ed.top)
            .take(rows)
            .map(|(i, l)| {
                let line_runs = runs.as_ref().and_then(|r| r.get(i)).map_or(&[][..], |r| r.as_slice());
                let mut spans = vec![Span::styled(format!("{:>w$} ", i + 1, w = digits), Style::default().fg(GRAY))];
                spans.extend(styled_spans(l, line_runs, ed.left, Style::default()));
                Line::from(spans)
            })
            .collect();
        f.render_widget(Paragraph::new(view), body);
        if focused {
            f.set_cursor_position((body.x + (digits + 1 + cx) as u16, body.y + (ed.row - ed.top) as u16));
        }
        return;
    }
    let Some(tab) = app.wb.active_tab() else { return };
    let (note_h, rows) = (u16::from(tab.note.is_some()), body.height.saturating_sub(u16::from(tab.note.is_some())) as usize);
    let max_y = tab.lines.len().saturating_sub(rows.max(1));
    app.scroll.0 = app.scroll.0.min(max_y);
    let (y, x) = app.scroll;
    let is_diff = matches!(tab.kind, TabKind::Diff { .. });
    let digits = tab.lines.len().to_string().len().max(3);
    let lines: Vec<Line> = tab
        .lines
        .iter()
        .enumerate()
        .skip(y)
        .take(rows)
        .map(|(i, l)| {
            let runs = tab.hl.get(i).map_or(&[][..], |r| r.as_slice());
            if is_diff {
                // 文件头与 @@ 行整行着色；代码行第一列按 +/- 着色，代码本身按语法着色，无高亮的部分跟随 +/- 的颜色
                if l.starts_with("+++") || l.starts_with("---") || l.starts_with("diff ") || l.starts_with("index ") {
                    return Line::from(Span::styled(l.chars().skip(x).collect::<String>(), Style::default().fg(GRAY)));
                }
                if l.starts_with("@@") {
                    return Line::from(Span::styled(l.chars().skip(x).collect::<String>(), Style::default().fg(Color::Cyan)));
                }
                let plain = if l.starts_with('+') {
                    Style::default().fg(Color::Green)
                } else if l.starts_with('-') {
                    Style::default().fg(Color::Red)
                } else {
                    Style::default()
                };
                // 第一列是标记，高亮段的偏移相对整行，所以整行一起切；标记本身是 Plain，会带上 plain 的颜色
                Line::from(styled_spans(l, runs, x, plain))
            } else {
                let mut spans = vec![Span::styled(format!("{:>w$} ", i + 1, w = digits), Style::default().fg(GRAY))];
                spans.extend(styled_spans(l, runs, x, Style::default()));
                Line::from(spans)
            }
        })
        .collect();
    let mut all = Vec::new();
    if let Some(n) = &tab.note {
        all.push(Line::from(Span::styled(n.clone(), Style::default().fg(Color::Yellow))));
    }
    all.extend(lines);
    let _ = note_h;
    f.render_widget(Paragraph::new(all), body);
}

fn draw_terminal(app: &mut App, f: &mut Frame, r: Rect) {
    let focused = app.focus == Pane::Terminal;
    let block = pane_block(app, Pane::Terminal, format!(" {} ", app.t("终端", "Terminal")));
    let inner = block.inner(r);
    f.render_widget(block, r);
    let Some(host) = app.running.as_ref().map(|r| r.state.clone()) else {
        f.render_widget(Paragraph::new(app.t("宿主机没有运行（检查 host.toml 里的服务器地址）", "The host is not running (check the server URL in host.toml)")).style(Style::default().fg(GRAY)).wrap(Wrap { trim: true }), inner);
        return;
    };
    app.terms.ensure_tool(&host);
    let active = app.terms.active_id();
    let mut spans = vec![Span::styled(format!(" {} ", app.terms.tool), Style::default().fg(Color::Black).bg(Color::Green)), Span::raw(" ")];
    for s in Terminals::sessions(&host) {
        let phones = s.attached.saturating_sub(usize::from(active == Some(s.id)));
        let label = format!("{}{}#{}{}", if s.running { "●" } else { "○" }, s.name, s.id, if phones > 0 { format!(" 📱{phones}") } else { String::new() });
        spans.push(Span::styled(label, if active == Some(s.id) { Style::default().add_modifier(Modifier::REVERSED) } else { Style::default().fg(GRAY) }));
        spans.push(Span::raw(" "));
    }
    let ext_n = app.terms.externals().len();
    if ext_n > 0 {
        spans.push(Span::styled(format!("E:{} {}", app.t("外部", "external"), ext_n), Style::default().fg(Color::Yellow)));
    }
    if let Some(t) = &app.terms.taking {
        spans.push(Span::styled(format!("  ⏳ {} {t}…", app.t("正在接管", "taking over")), Style::default().fg(Color::Yellow)));
    }
    let [bar, term_area] = if inner.height >= 6 { Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner) } else { [Rect::default(), inner] };
    if bar.height > 0 {
        f.render_widget(Paragraph::new(Line::from(spans)), bar);
    }
    let hint = app.t("t 新会话  o 换工具；手机端的会话列表里也能看到、一起操作", "t new session, o switch tool; sessions also show on the phone and both can type");
    let err = app.terms.error.clone();
    let Some(t) = app.terms.active() else {
        let mut text = hint.to_string();
        if let Some(e) = err {
            text = format!("{e}\n{text}");
        }
        f.render_widget(Paragraph::new(text).style(Style::default().fg(GRAY)).wrap(Wrap { trim: true }), term_area);
        return;
    };
    t.pump();
    t.fit(term_area.height, term_area.width);
    let (rows, cols) = t.size();
    let screen = t.screen();
    let buf = f.buffer_mut();
    for row in 0..rows.min(term_area.height) {
        for col in 0..cols.min(term_area.width) {
            let Some(cell) = screen.cell(row, col) else { continue };
            if cell.is_wide_continuation() {
                continue;
            }
            let mut style = Style::default().fg(conv(cell.fgcolor())).bg(conv(cell.bgcolor()));
            let mut m = Modifier::empty();
            if cell.bold() {
                m |= Modifier::BOLD;
            }
            if cell.dim() {
                m |= Modifier::DIM;
            }
            if cell.italic() {
                m |= Modifier::ITALIC;
            }
            if cell.underline() {
                m |= Modifier::UNDERLINED;
            }
            if cell.inverse() {
                m |= Modifier::REVERSED;
            }
            style = style.add_modifier(m);
            let c = &mut buf[(term_area.x + col, term_area.y + row)];
            let text = cell.contents();
            c.set_symbol(if text.is_empty() { " " } else { text });
            c.set_style(style);
        }
    }
    let cursor = (t.exited.is_none() && !screen.hide_cursor() && screen.scrollback() == 0 && focused && app.popup.is_none()).then(|| screen.cursor_position());
    if let Some((cy, cx)) = cursor {
        if cx < term_area.width && cy < term_area.height {
            f.set_cursor_position((term_area.x + cx, term_area.y + cy));
        }
    }
    if let Some(code) = t.exited {
        let msg = match code {
            Some(c) => format!(" {} {c} ", app.t("会话已结束，退出码", "Session ended, exit code")),
            None => format!(" {} ", app.t("会话已结束", "Session ended")),
        };
        let msg = format!("{msg} ·  {} ", app.t("t 新会话", "t new session"));
        let y = term_area.y + term_area.height.saturating_sub(1);
        f.render_widget(Paragraph::new(msg).style(Style::default().fg(Color::White).bg(Color::Red)), Rect::new(term_area.x, y, term_area.width, 1));
    }
}

fn conv(c: rd_workbench::vt100::Color) -> Color {
    match c {
        rd_workbench::vt100::Color::Default => Color::Reset,
        rd_workbench::vt100::Color::Idx(i) => Color::Indexed(i),
        rd_workbench::vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let (w, h) = (w.min(area.width), h.min(area.height));
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

fn draw_popup(app: &mut App, f: &mut Frame, area: Rect) {
    let Some(p) = &app.popup else { return };
    let (title, lines): (String, Vec<Line>) = match p {
        Popup::Help => (
            app.t("帮助", "Help").into(),
            if app.cjk {
                vec![
                    "终端有焦点时，所有按键都交给 AI 工具；Ctrl-] 是前缀键，再按一个键执行命令：",
                    "  1 / 2 / 3   切到 文件 / 查看 / 终端 栏（Tab、Shift-Tab 轮换）",
                    "  t   在当前项目里用选中的工具新建会话     o   换工具（claude、codex、agy、codebuddy、shell）",
                    "  n / N   切到下一个 / 上一个会话          x   结束当前会话",
                    "  g   文件 / 源代码管理 切换               p   项目管理（↑↓ 切换、a 打开目录、d 关闭项目）  r 刷新",
                    "  s   宿主机状态（设备码、账号、设备）      q   退出（会结束宿主机和会话）",
                    "  E   别的终端里正在运行的 claude / codex / codebuddy / agy：列出、接管（结束原进程，在这里继续同一个对话）",
                    "  Ctrl-]   连按两次，发送一个真正的 Ctrl-]",
                    "查看栏：e 编辑当前文件（Ctrl-S 保存，Esc 退出；磁盘上的文件被别处改过会提示冲突）。",
                    "源代码管理：空格 暂存/取消暂存，a 全部暂存，u 全部取消，c 提交，P 推送（先显示内容，按 y 才推送，从不强制）。",
                    "焦点在文件或查看栏时不需要前缀，直接按命令键即可。",
                    "窗口宽（≥150 列）显示三栏；中等（≥90 列）显示两栏；更窄一次一栏，用 1/2/3 或 Tab 切换。",
                    "鼠标：点击切栏，滚轮滚动。需要用终端自带的选择复制时，按住 Shift 再拖动。",
                ]
            } else {
                vec![
                    "With the terminal focused every key goes to the tool; Ctrl-] is the prefix, then press a command key:",
                    "  1 / 2 / 3   focus Files / View / Terminal (Tab, Shift-Tab cycle)",
                    "  t   new session in the current project with the selected tool   o   switch tool",
                    "  n / N   next / previous session          x   end the current session",
                    "  g   Files / Source Control               p   projects (↑↓ switch, a open folder, d close)  r refresh",
                    "  s   host status (device code, account, devices)   q   quit (stops the host and sessions)",
                    "  E   claude / codex / codebuddy / agy running in other terminals: list and take over (ends the original, continues the conversation here)",
                    "  Ctrl-]   press twice to send a literal Ctrl-]",
                    "View pane: e edits the file (Ctrl-S saves, Esc leaves; a conflict is reported if the file changed on disk).",
                    "Source Control: Space stage/unstage, a stage all, u unstage all, c commit, P push (shows what first, y to send, never forced).",
                    "Without a terminal focus the command keys work without the prefix.",
                    "Wide windows (>=150 cols) show 3 panes, medium (>=90) show 2, narrower show 1: switch with 1/2/3 or Tab.",
                    "Mouse: click to focus, wheel to scroll. Hold Shift while dragging to use the terminal's own selection.",
                ]
            }
            .into_iter()
            .map(Line::from)
            .collect(),
        ),
        Popup::Status => {
            let mut v = Vec::new();
            match app.running.as_ref() {
                None => v.push(Line::from(app.t("宿主机没有运行", "The host is not running"))),
                Some(r) => {
                    let st = r.status();
                    v.push(Line::from(match &st.account {
                        AccountState::Joined { contact } => format!("{} {contact}", app.t("已加入账号", "Account:")),
                        _ => app.t("还没有加入账号：在手机 App 的“添加宿主机”里输入设备码", "Not in an account yet: enter the device code in the phone app (Add host)").to_string(),
                    }));
                    if let Some(c) = &st.code {
                        v.push(Line::from(Span::styled(format!("{}  {}", app.t("设备码", "Device code"), format_device_code(&c.code)), Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD))));
                    }
                    v.push(Line::from(format!("{} {}", app.t("可用工具：", "Tools:"), r.state.tools.names().join(", "))));
                    v.push(Line::from(format!("{} {}", app.t("已连接的设备：", "Connected devices:"), st.devices.len())));
                    for d in &st.devices {
                        v.push(Line::from(format!("  {}", d.fingerprint)));
                    }
                }
            }
            v.push(Line::from(Span::styled(format!("{} {}", app.t("配置与密钥目录：", "Config & key folder:"), app.dir.display()), Style::default().fg(GRAY))));
            (app.t("宿主机", "Host").into(), v)
        }
        Popup::Projects(sel) => {
            let mut v: Vec<Line> = vec![Line::from(Span::styled(
                app.t("↑↓ 选择　Enter 切换　a 打开目录　d 关闭项目　Esc 取消", "↑↓ select  Enter switch  a open folder  d close project  Esc cancel"),
                Style::default().fg(GRAY),
            )), Line::from("")];
            if app.wb.projects().is_empty() {
                v.push(Line::from(app.t("还没有项目，按 a 浏览并打开目录", "No projects yet; press a to browse and open a folder")));
            }
            for (i, p) in app.wb.projects().iter().enumerate() {
                let dirty = app.wb.project_has_unsaved(&p.id);
                let marker = if dirty { "● " } else { "  " };
                let suffix = if p.missing() { app.t("（目录不存在）", "(missing)") } else { "" };
                let style = if i == *sel { Style::default().add_modifier(Modifier::REVERSED) } else { Style::default() };
                v.push(Line::from(Span::styled(format!(" {i}. {marker}{} {suffix}", p.name), style)));
            }
            (app.t("项目（Enter 切换，Esc 取消）", "Projects (Enter switch, Esc cancel)").into(), v)
        }
        Popup::BrowseProject(b) => {
            let hint = app.t("↑↓ 选择　Enter 进入/打开当前目录　←/Backspace 上级　t 输入路径　Esc 取消", "↑↓ select  Enter enter/open current  ←/Backspace parent  t type path  Esc cancel");
            let mut v = vec![
                Line::from(Span::styled(format!("{}  {}", app.t("目录", "Folder"), b.dir.display()), Style::default().add_modifier(Modifier::BOLD))),
                Line::from(Span::styled(hint, Style::default().fg(GRAY))),
                Line::from(""),
            ];
            let push = |v: &mut Vec<Line>, i: usize, text: String| {
                let style = if i == b.sel { Style::default().add_modifier(Modifier::REVERSED) } else { Style::default() };
                v.push(Line::from(Span::styled(format!(" {text}"), style)));
            };
            push(&mut v, 0, app.t("[ 打开当前目录 ]", "[ Open this folder ]").to_string());
            let mut i = 1;
            if b.parent().is_some() {
                push(&mut v, i, app.t(".. 上级目录", ".. parent folder").to_string());
                i += 1;
            }
            for d in &b.dirs {
                let name = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                push(&mut v, i, format!("{name}/"));
                i += 1;
            }
            (app.t("打开项目目录", "Open Project Folder").into(), v)
        }
        Popup::OpenProject(input) => {
            let mut v = vec![
                Line::from(Span::styled(
                    app.t("输入项目目录路径（支持 ~/），Enter 打开，Esc 取消", "Enter a folder path (supports ~/), Enter opens, Esc cancels"),
                    Style::default().fg(GRAY),
                )),
                Line::from(""),
                Line::from(format!("{input}█")),
            ];
            v.push(Line::from(Span::styled(
                app.t("也可以先粘贴路径（Ctrl-V / 右键粘贴）", "You can paste a path (Ctrl-V / right-click paste)"),
                Style::default().fg(GRAY),
            )));
            (app.t("打开项目目录", "Open Project Folder").into(), v)
        }
        Popup::ConfirmCloseProject { name, .. } => {
            let body = if app.cjk {
                format!("项目「{name}」有未保存的修改。关闭项目只移除工作区，不会结束该项目的终端会话。")
            } else {
                format!("Project \"{name}\" has unsaved changes. Closing removes its workspace only; terminal sessions keep running.")
            };
            (
                app.t("关闭项目？", "Close project?").into(),
                vec![
                    Line::from(body),
                    Line::from(Span::styled(
                        app.t("s 保存并关闭　d 放弃并关闭　Esc 取消", "s save & close  d discard & close  Esc cancel"),
                        Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                    )),
                ],
            )
        }
        Popup::External(sel) => {
            let list = app.terms.externals();
            let mut v: Vec<Line> = vec![Line::from(Span::styled(app.t("↑↓ 选择　Enter 接管　Esc 关闭　（这里不含宿主机自己会话里的工具）", "↑↓ select  Enter take over  Esc close  (tools in this host's own sessions are not listed)"), Style::default().fg(GRAY))), Line::from("")];
            if list.is_empty() {
                v.push(Line::from(app.t("没有发现。只列出当前用户、有终端、且已登记的 claude / codex / agy / codebuddy。", "None found. Only claude / codex / agy / codebuddy of this user with a terminal are listed.")));
            }
            for (i, e) in list.iter().enumerate() {
                use rd_core::proto::ExternalStatus;
                let status = match e.status {
                    ExternalStatus::Idle => app.t("空闲", "idle"),
                    ExternalStatus::Busy => app.t("忙", "busy"),
                    ExternalStatus::Unknown => app.t("状态未知", "unknown"),
                };
                let how = match assess(e) {
                    Assess::Takeable { caveats } if caveats.is_empty() => app.t("可接管", "ready"),
                    Assess::Takeable { .. } => app.t("需确认", "confirm"),
                    Assess::Unavailable { .. } => app.t("不能接管", "no"),
                };
                let short = e.cwd.rsplit('/').take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("/");
                let style = if i == *sel { Style::default().add_modifier(Modifier::REVERSED) } else { Style::default() };
                v.push(Line::from(Span::styled(format!(" {:<10} {:<8} {:<9} {:<8} {}", e.tool, status, how, e.tty, short), style)));
            }
            (format!("{} ({})", app.t("本机其他终端里的 AI 工具", "AI tools in other terminals"), list.len()), v)
        }
        Popup::ConfirmTakeover(e) => {
            let id = e.session_id.clone().unwrap_or_default();
            let cmd = if e.tool == "codex" { format!("{} resume {id}", e.tool) } else { format!("{} --resume {id}", e.tool) };
            let caveats = match assess(e) {
                Assess::Takeable { caveats } => caveats,
                Assess::Unavailable { .. } => vec![],
            };
            let id8: String = id.chars().take(8).collect();
            let mut v = vec![
                Line::from(Span::styled(format!("pid {} · {} · {}", e.pid, e.tty, e.cwd), Style::default().fg(GRAY))),
                Line::from(if app.cjk { format!("会结束那个终端里的进程，并在这里用 `{cmd}` 继续同一个对话。只延续对话，不延续屏幕和进行中的工具调用。") } else { format!("Ends the process in that terminal and continues the same conversation here with `{cmd}`. Only the conversation continues, not the screen or in-flight tool calls.") }),
            ];
            for c in &caveats {
                let t = match (c, app.cjk) {
                    (Caveat::Busy, true) => "原进程正在工作，现在结束会丢掉进行中的内容。".to_string(),
                    (Caveat::Busy, false) => "The process is working; ending it now loses what it is doing.".to_string(),
                    (Caveat::StatusUnknown, true) => "无法判断原进程是否空闲，结束它可能丢掉进行中的内容。".to_string(),
                    (Caveat::StatusUnknown, false) => "Can't tell whether the process is idle; ending it may lose work in progress.".to_string(),
                    (Caveat::Inferred, true) => format!("会话是按目录和启动时间推测的（{id8}…），可能不是你正在用的那个。"),
                    (Caveat::Inferred, false) => format!("The conversation is inferred from directory and start time ({id8}…) and may not be the one you are using."),
                };
                v.push(Line::from(Span::styled(format!("⚠ {t}"), Style::default().fg(Color::Yellow))));
            }
            v.push(Line::from(Span::styled(app.t("原来的启动参数（如 --dangerously-skip-permissions）不会带过来。", "Original launch flags (e.g. --dangerously-skip-permissions) are not carried over."), Style::default().fg(GRAY))));
            v.push(Line::from(Span::styled(app.t("y 接管并结束原进程　其他键返回", "y take over and end the original   any other key goes back"), Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD))));
            (format!("{} {}", app.t("接管", "Take over"), e.tool), v)
        }
        Popup::ConfirmQuit => (app.t("退出？", "Quit?").into(), vec![Line::from(app.t("有设备连着、会话在运行或有未保存的修改，退出会丢掉它们。按 y 退出，其他键取消。", "Devices are connected, sessions are running or edits are unsaved; quitting loses them. y to quit, any other key cancels."))]),
        Popup::Commit(msg) => {
            let mut v: Vec<Line> = vec![Line::from(Span::styled(app.t("Enter 提交　Alt-Enter 换行　Esc 取消　（仓库里的 pre-commit 等钩子会照常执行）", "Enter commit  Alt-Enter newline  Esc cancel  (repo hooks like pre-commit run as usual)"), Style::default().fg(GRAY))), Line::from("")];
            let n = msg.split('\n').count();
            for (i, l) in msg.split('\n').enumerate() {
                v.push(Line::from(if i + 1 == n { format!("{l}█") } else { l.to_string() }));
            }
            (format!("{} ({})", app.t("提交说明", "Commit message"), app.wb.change_groups().0.len()), v)
        }
        Popup::Push => {
            use rd_workbench::workbench::PlanState;
            let (title, v): (String, Vec<Line>) = match app.wb.push_plan() {
                PlanState::Idle | PlanState::Loading => (app.t("推送", "Push").into(), vec![Line::from(app.t("正在检查要推送的内容…（Esc 取消）", "Checking what will be pushed… (Esc cancels)"))]),
                PlanState::Failed(e) => (app.t("不能推送", "Can't push").into(), vec![Line::from(Span::styled(e.clone(), Style::default().fg(Color::LightRed))), Line::from(""), Line::from(Span::styled(app.t("按任意键关闭", "Any key closes"), Style::default().fg(GRAY)))]),
                PlanState::Ready(p) => {
                    let mut v = vec![Line::from(Span::styled(format!("{}  →  {}/{}", p.branch, p.remote, p.remote_branch), Style::default().add_modifier(Modifier::BOLD))), Line::from(Span::styled(p.url.clone(), Style::default().fg(GRAY)))];
                    if p.ahead == 0 && !p.new_upstream {
                        v.push(Line::from(app.t("没有要推送的提交（按任意键关闭）", "Nothing to push (any key closes)")));
                    } else {
                        v.push(Line::from(if app.cjk { format!("{} 个提交{}", p.ahead, if p.new_upstream { "；远端还没有这个分支，推送后会建立并关联" } else { "" }) } else { format!("{} commit(s){}", p.ahead, if p.new_upstream { "; new branch on the remote, will be set as upstream" } else { "" }) }));
                        v.extend(p.commits.iter().map(|c| Line::from(format!("  {c}"))));
                        v.push(Line::from(""));
                        v.push(Line::from(Span::styled(app.t("不会强制推送；认证用本机已有的 SSH 密钥或凭据助手。", "Never forced; uses your existing SSH keys or credential helper."), Style::default().fg(GRAY))));
                        v.push(Line::from(Span::styled(app.t("y 推送　Esc 取消", "y push   Esc cancel"), Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD))));
                    }
                    (app.t("确认推送", "Confirm push").into(), v)
                }
            };
            (title, v)
        }
        Popup::Conflict => (
            app.t("文件已被改动", "File changed on disk").into(),
            vec![
                Line::from(app.t("打开之后这个文件在磁盘上又变了（可能是 AI 在写）。", "The file changed on disk since you opened it (maybe the AI wrote it).")),
                Line::from(app.t("o 覆盖（丢掉磁盘上的新内容）　r 放弃我的修改并重新载入　Esc 取消", "o overwrite (lose the disk version)   r discard mine and reload   Esc cancel")),
            ],
        ),
        Popup::ConfirmDiscard => (app.t("放弃未保存的修改？", "Discard unsaved changes?").into(), vec![Line::from(app.t("y 放弃，其他键继续编辑", "y discard, any other key keeps editing"))]),
        Popup::Output(title, ok, text) => (
            format!("{} {}", if *ok { "✓" } else { "✗" }, title),
            text.lines().take(40).map(|l| Line::from(Span::styled(l.to_string(), Style::default().fg(if *ok { Color::Reset } else { Color::LightRed })))).chain([Line::from(""), Line::from(Span::styled(app.t("按任意键关闭", "Any key closes"), Style::default().fg(GRAY)))]).collect(),
        ),
    };
    let w = (lines.iter().map(|l| l.width()).max().unwrap_or(20) as u16 + 4).clamp(30, area.width.max(1));
    let h = (lines.len() as u16 + 2).min(area.height.max(1));
    let rect = centered(area, w, h);
    f.render_widget(Clear, rect);
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(Block::default().borders(Borders::ALL).title(format!(" {title} "))), rect);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, Popup};
    use ratatui::{
        backend::TestBackend,
        crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
        Terminal,
    };
    use rd_workbench::{settings::Settings, Notify};
    use std::{path::PathBuf, sync::Arc, time::Duration};

    fn notify() -> Notify {
        Arc::new(|| {})
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rd-tui-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap()
    }

    fn text(t: &Terminal<TestBackend>) -> String {
        let b = t.backend().buffer();
        (0..b.area.height).map(|y| (0..b.area.width).map(|x| b[(x, y)].symbol()).collect::<String>()).collect::<Vec<_>>().join("\n")
    }

    fn render(app: &mut App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(app, f)).unwrap();
        text(&t)
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn app_in(dir: PathBuf, roots: Vec<String>) -> App {
        let reg = rd_host::projects::ProjectRegistry::new();
        for root in &roots {
            for p in rd_host::projects::scan(&[PathBuf::from(root)]) {
                let _ = reg.open(&p.dir);
            }
        }
        let s = Settings { server: "ws://127.0.0.1:9/x".into(), projects: reg.saved(), ..Settings::default() };
        App::new(dir, s, false, notify())
    }

    #[test]
    fn pane_split_follows_the_terminal_width() {
        let body = Rect::new(0, 0, 160, 30);
        let wide = split_panes(body, Mode::Wide, &[Pane::Explorer, Pane::Viewer, Pane::Terminal]);
        assert_eq!(wide.iter().map(|(p, _)| *p).collect::<Vec<_>>(), [Pane::Explorer, Pane::Viewer, Pane::Terminal]);
        assert_eq!(wide.iter().map(|(_, r)| r.width).sum::<u16>(), 160, "三栏刚好铺满");
        let two = split_panes(Rect::new(0, 0, 100, 30), Mode::Medium, &[Pane::Viewer, Pane::Terminal]);
        assert_eq!((two[0].1.width, two[1].1.width), (50, 50));
        let one = split_panes(Rect::new(0, 0, 60, 30), Mode::Narrow, &[Pane::Viewer]);
        assert_eq!(one, vec![(Pane::Viewer, Rect::new(0, 0, 60, 30))]);
    }

    #[test]
    fn layout_adapts_when_the_terminal_is_resized_and_never_panics() {
        let dir = tmp("adapt");
        let mut app = app_in(dir.join("cfg"), vec![dir.display().to_string()]);
        let wide = render(&mut app, 170, 40);
        assert!(wide.contains("Files") && wide.contains("View") && wide.contains("Terminal"), "宽终端三栏都在");
        assert!(wide.contains("Keyboard shortcuts") && wide.contains("New session in project"));
        assert!(!wide.contains(" 1 Files "), "三栏时不需要栏切换条");

        app.focus = Pane::Terminal;
        let medium = render(&mut app, 90, 24);
        assert!(medium.contains("View") && medium.contains("Terminal") && medium.contains(" 1 Files "), "中等宽度显示相邻两栏并出现切换条");
        assert_eq!(app.rects.len(), 2);
        assert!(medium.contains("Keyboard shortcuts") && medium.contains("Save / leave editor"));

        let narrow = render(&mut app, 60, 20);
        assert_eq!(app.rects.len(), 1, "窄终端一次一栏");
        assert!(narrow.contains(" 3 Terminal "));
        app.on_key(key('2'));
        assert!(render(&mut app, 60, 20).contains("Keyboard shortcuts"));
        app.cjk = true;
        // 测试缓冲逐格读取，中文宽字符的第二格为空格。
        let chinese = render(&mut app, 90, 24).replace(' ', "");
        assert!(chinese.contains("系统快捷键") && chinese.contains("保存/退出编辑"), "{chinese}");
        app.cjk = false;
        app.on_key(key('1'));
        let narrow = render(&mut app, 60, 20);
        assert!(narrow.contains("Files") && app.rects[0].0 == Pane::Explorer, "按 1 切到文件栏");

        for (w, h) in [(20, 6), (10, 3), (5, 2), (1, 1), (200, 5), (40, 100)] {
            render(&mut app, w, h); // 极小或极扁的终端也不能崩
        }
    }

    #[test]
    fn explorer_and_viewer_show_files_and_diffs_from_a_git_project() {
        let root = tmp("proj");
        let repo = root.join("demo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            assert!(std::process::Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"]).args(args).current_dir(&repo).env("GIT_CONFIG_GLOBAL", "/dev/null").status().unwrap().success());
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("main.rs"), "fn main() {}\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        std::fs::write(repo.join("main.rs"), "fn main() {}\n// changed\n").unwrap();

        let mut app = app_in(tmp("cfg1"), vec![root.display().to_string()]);
        app.focus = Pane::Explorer;
        let mut shown = String::new();
        for _ in 0..200 {
            app.wb.tick();
            shown = render(&mut app, 170, 30);
            if shown.contains("main.rs") && shown.contains("±1") {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(shown.contains("main.rs") && shown.contains("demo") && shown.contains("main") && shown.contains("±1"), "{shown}");

        app.on_key(key('g')); // 切到源代码管理
        let git_view = render(&mut app, 170, 30);
        assert!(git_view.contains("Source Control") && git_view.contains("Changes 1"), "{git_view}");
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)); // 打开 diff
        let mut diff = String::new();
        for _ in 0..200 {
            app.wb.tick();
            diff = render(&mut app, 170, 30);
            if diff.contains("+// changed") {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(diff.contains("+// changed") && app.focus == Pane::Viewer, "{diff}");
        assert!(!diff.contains("Keyboard shortcuts"));
        app.on_key(key('w'));
        assert!(render(&mut app, 170, 30).contains("Keyboard shortcuts"));
    }

    #[test]
    fn the_viewer_colors_code_by_syntax_with_ansi_colors() {
        let root = tmp("hl");
        let repo = root.join("demo");
        std::fs::create_dir_all(&repo).unwrap();
        assert!(std::process::Command::new("git").args(["init", "-q", "-b", "main"]).current_dir(&repo).env("GIT_CONFIG_GLOBAL", "/dev/null").status().unwrap().success());
        std::fs::write(repo.join("main.rs"), "fn main() { let n = 42; } // hi\n").unwrap();
        let mut app = app_in(tmp("cfg3"), vec![root.display().to_string()]);
        app.focus = Pane::Explorer;
        for _ in 0..200 {
            app.wb.tick();
            render(&mut app, 170, 30);
            if app.wb.selected().is_some() && !app.wb.tree_rows().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)); // 打开 main.rs
        let mut t = Terminal::new(TestBackend::new(170, 30)).unwrap();
        let mut colors = vec![];
        for _ in 0..400 {
            app.wb.tick();
            t.draw(|f| draw(&mut app, f)).unwrap();
            let b = t.backend().buffer();
            colors.clear();
            for y in 0..b.area.height {
                let row: String = (0..b.area.width).map(|x| b[(x, y)].symbol()).collect();
                if let Some(col) = row.find("fn main()") {
                    let col = row[..col].chars().count() as u16;
                    colors = vec![b[(col, y)].fg, b[(col + 3, y)].fg, b[(col + 20, y)].fg, b[(col + 26, y)].fg];
                }
            }
            if colors.first() == Some(&Color::LightBlue) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        // "fn" 关键字、"main" 函数名、"42" 数字、"// hi" 注释
        assert_eq!(colors, [Color::LightBlue, Color::LightYellow, Color::LightGreen, Color::DarkGray], "{colors:?}");
    }

    /// 屏幕上第一次出现 `needle` 的位置往后 `offset` 个字符处那个格子的前景色。
    fn fg_at(app: &mut App, needle: &str, offset: u16) -> Option<Color> {
        let mut t = Terminal::new(TestBackend::new(170, 30)).unwrap();
        t.draw(|f| draw(app, f)).unwrap();
        let b = t.backend().buffer();
        for y in 0..b.area.height {
            let row: String = (0..b.area.width).map(|x| b[(x, y)].symbol()).collect();
            if let Some(i) = row.find(needle) {
                return Some(b[(row[..i].chars().count() as u16 + offset, y)].fg);
            }
        }
        None
    }

    #[test]
    fn the_editor_is_syntax_highlighted_and_stays_colored_while_typing() {
        let root = tmp("edhl");
        let repo = root.join("demo");
        std::fs::create_dir_all(&repo).unwrap();
        assert!(std::process::Command::new("git").args(["init", "-q", "-b", "main"]).current_dir(&repo).env("GIT_CONFIG_GLOBAL", "/dev/null").status().unwrap().success());
        std::fs::write(repo.join("main.rs"), "fn main() {}\nlet n = 1;\n").unwrap();
        let mut app = app_in(tmp("cfg5"), vec![root.display().to_string()]);
        app.focus = Pane::Explorer;
        pump(&mut app, |a, s| a.wb.selected().is_some() && s.contains("main.rs"));
        app.on_key(enter());
        pump(&mut app, |a, _| a.wb.active_tab().is_some_and(|t| t.hl.iter().any(|r| !r.is_empty())));
        app.on_key(key('e'));
        assert!(app.editor.is_some());
        assert_eq!(fg_at(&mut app, "fn main", 0), Some(Color::LightBlue), "刚进入编辑，关键字就是有颜色的");

        // 在第二行末尾输入注释：别的行的颜色立刻还在，新输入的注释稍后变灰
        app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.on_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        for c in " // note".chars() {
            app.on_key(key(c));
        }
        assert_eq!(fg_at(&mut app, "fn main", 0), Some(Color::LightBlue), "输入时其他行不闪成纯文本");
        assert_eq!(fg_at(&mut app, "let n", 0), Some(Color::LightBlue), "同一行没改动的部分也保持着色");
        let mut got = None;
        for _ in 0..400 {
            app.wb.tick();
            got = fg_at(&mut app, "// note", 3);
            if got == Some(Color::DarkGray) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(got, Some(Color::DarkGray), "新输入的注释重算后着色");
        assert_eq!(app.editor.as_ref().unwrap().to_text(), "fn main() {}\nlet n = 1; // note\n", "着色不改变缓冲内容");
    }

    #[cfg(unix)]
    #[test]
    fn the_external_tools_popup_lists_them_asks_before_taking_over_and_surfaces_refusals() {
        use rd_core::proto::{ExternalInfo, ExternalStatus};
        let root = tmp("ext");
        let mut app = app_in(tmp("cfg6"), vec![root.display().to_string()]);
        app.start(notify()).unwrap();
        assert!(app.running.is_some());
        let mk = |pid: u32, tool: &str, sid: Option<&str>, confirmed: bool, status: ExternalStatus| ExternalInfo { pid, started: 1, tool: tool.into(), cwd: "/Users/me/work/proj".into(), session_id: sid.map(str::to_string), confirmed, status, tty: format!("ttys{pid}") };
        // pid 不存在：即使确认了接管，宿主机重新发现时也找不到它，不会动任何真实进程
        app.terms.inject_externals(vec![
            mk(2_000_001, "claude", Some("aaaaaaaa-1111"), true, ExternalStatus::Idle),
            mk(2_000_002, "agy", None, false, ExternalStatus::Unknown),
            mk(2_000_003, "codex", Some("bbbbbbbb-2222"), false, ExternalStatus::Unknown),
        ]);
        app.focus = Pane::Terminal;
        app.on_key(key('E')); // 终端有焦点但还没有会话：命令键直接生效
        let s = render(&mut app, 170, 40);
        assert!(s.contains("AI tools in other terminals (3)") && s.contains("claude") && s.contains("agy") && s.contains("codex"), "{s}");
        assert!(s.contains("ready") && s.contains("confirm") && s.contains("no "), "三种状态：可接管 / 需确认 / 不能接管\n{s}");

        // agy 不能接管：只提示，不进入确认
        app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.on_key(enter());
        assert!(matches!(app.popup, Some(crate::app::Popup::External(1))) && app.message.as_deref().is_some_and(|m| m.contains("Can't")), "{:?}", app.message);

        // codex 是推测的：确认框里写明风险
        app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.on_key(enter());
        let s = render(&mut app, 170, 40);
        assert!(s.contains("Take over codex") && s.contains("codex resume bbbbbbbb-2222") && s.contains("inferred") && s.contains("idle") && s.contains("not carried over"), "{s}");
        // 其他键：回到列表，不接管
        app.on_key(key('n'));
        assert!(matches!(app.popup, Some(crate::app::Popup::External(_))) && app.terms.taking.is_none());

        // 选 claude（空闲、确认）→ y：交给宿主机，宿主机找不到这个 pid，报错显示出来，没有任何进程被结束
        app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        app.on_key(enter());
        let s = render(&mut app, 170, 40);
        assert!(s.contains("Take over claude") && s.contains("claude --resume aaaaaaaa-1111") && !s.contains("⚠"), "空闲且已确认时没有风险提示\n{s}");
        app.on_key(key('y'));
        assert!(app.popup.is_none());
        let mut err = None;
        for _ in 0..200 {
            let host = app.running.as_ref().map(|r| r.state.clone());
            app.terms.poll(host.as_ref(), false);
            err = app.terms.error.clone();
            if err.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(err.as_deref().is_some_and(|e| e.starts_with("not found")), "{err:?}");
        app.stop();
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn enter() -> KeyEvent {
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    }

    /// 反复刷新直到条件成立；返回最后一屏文字。
    fn pump(app: &mut App, cond: impl Fn(&App, &str) -> bool) -> String {
        let mut screen = String::new();
        for _ in 0..400 {
            app.wb.tick();
            app.poll_results();
            screen = render(app, 170, 40);
            if cond(app, &screen) {
                return screen;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("等待超时，最后一屏：\n{screen}");
    }

    #[test]
    fn edit_stage_commit_and_push_from_the_keyboard_with_guards() {
        let root = tmp("rw");
        let remote = root.join("remote.git");
        let repo = root.join("demo");
        std::fs::create_dir_all(&remote).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let git = |dir: &std::path::Path, args: &[&str]| {
            let o = std::process::Command::new("git").args(args).current_dir(dir).env("GIT_CONFIG_GLOBAL", "/dev/null").output().unwrap();
            assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        git(&remote, &["init", "-q", "--bare", "-b", "main"]);
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "t"]);
        git(&repo, &["config", "user.email", "t@t"]);
        git(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
        std::fs::write(repo.join("a.txt"), "old\n").unwrap();
        std::fs::write(repo.join("b.txt"), "bee\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        git(&repo, &["push", "-q", "-u", "origin", "main"]);

        let mut app = app_in(tmp("cfg4"), vec![root.display().to_string()]);
        app.focus = Pane::Explorer;
        pump(&mut app, |a, s| a.wb.selected().is_some() && s.contains("a.txt"));

        // 编辑：打开 a.txt，按 e，在开头输入 X
        app.on_key(enter());
        assert_eq!(app.focus, Pane::Viewer);
        pump(&mut app, |a, _| a.wb.active_tab().is_some_and(|t| t.lines == ["old"]));
        app.on_key(key('e'));
        assert!(app.editor.is_some());
        app.on_key(key('X'));
        let s = pump(&mut app, |_, s| s.contains("Xold"));
        assert!(s.contains("Editing") || s.contains("编辑"), "页脚显示编辑提示");

        // 有未保存的修改：不能切到别的文件（编辑时 'q'、'1' 都只是输入文字）
        app.on_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL));
        app.on_key(key('1'));
        assert_eq!(app.focus, Pane::Explorer);
        app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.on_key(enter());
        assert!(app.message.as_deref().is_some_and(|m| m.contains("Unsaved")), "{:?}", app.message);
        assert_eq!(app.wb.active_tab().unwrap().rel, "a.txt", "仍停在被编辑的文件上");
        app.on_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL));
        app.on_key(key('q'));
        assert!(matches!(app.popup, Some(crate::app::Popup::ConfirmQuit)) && !app.quit, "有未保存的修改时退出要确认");
        app.on_key(key('n'));

        // 保存
        app.focus = Pane::Viewer;
        app.on_key(ctrl('s'));
        assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "Xold\n");
        assert!(!app.editor.as_ref().unwrap().dirty);
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.editor.is_none(), "保存后 Esc 直接退出编辑");

        // 源代码管理：空格暂存，c 提交
        app.focus = Pane::Explorer;
        app.on_key(key('g'));
        pump(&mut app, |_, s| s.contains("Changes 1"));
        app.on_key(key(' '));
        pump(&mut app, |_, s| s.contains("Staged Changes 1"));
        app.on_key(key('c'));
        for c in "edit a".chars() {
            app.on_key(key(c));
        }
        app.on_key(enter());
        pump(&mut app, |a, _| a.wb.commits_made == 1);
        assert_eq!(git(&repo, &["log", "-1", "--format=%s"]), "edit a");

        // 推送：先确认；Esc 取消时远端不变
        app.on_key(key('P'));
        let s = pump(&mut app, |_, s| s.contains("Confirm push"));
        assert!(s.contains("main  →  origin/main") && s.contains("edit a") && s.contains("1 commit"), "{s}");
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.popup.is_none());
        assert_eq!(git(&remote, &["log", "-1", "--format=%s", "main"]), "init", "取消后远端没有变化");
        app.on_key(key('P'));
        pump(&mut app, |_, s| s.contains("Confirm push"));
        app.on_key(key('y'));
        pump(&mut app, |a, _| a.wb.busy_op().is_none() && git(&remote, &["log", "-1", "--format=%s", "main"]) == "edit a");
        pump(&mut app, |a, _| matches!(a.popup, Some(crate::app::Popup::Output(..))));
        app.on_key(key('x')); // 任意键关闭推送输出
        assert!(app.popup.is_none());

        // 没有要推送的提交时，计划里 ahead 为 0，不会出现“y 推送”
        app.on_key(key('P'));
        let s = pump(&mut app, |_, s| s.contains("Nothing to push"));
        assert!(!s.contains("y push"), "{s}");
        app.on_key(key('z'));
        assert!(app.popup.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn exited_terminal_accepts_new_session_without_prefix() {
        let root = tmp("exit-project");
        std::fs::create_dir(root.join(".git")).unwrap();
        let mut app = app_in(tmp("exit-config"), vec![root.display().to_string()]);
        app.start(notify()).unwrap();
        pump(&mut app, |a, _| a.wb.selected().is_some());
        app.terms.tool = "shell".into();
        app.on_key(key('t'));
        let first = app.terms.active_id().unwrap();
        for c in "exit 0".chars() {
            app.on_key(key(c));
        }
        assert_eq!(app.terms.active_id(), Some(first), "运行中输入 t 仍交给 shell");
        app.on_key(enter());
        let ended = pump(&mut app, |_, s| s.contains("Session ended, exit code 0"));
        app.on_key(key('t'));
        let next = app.terms.active_id().unwrap();
        assert_ne!(first, next, "退出后按 t 应新建会话");
        assert!(ended.contains("t new session") && !ended.contains("Keys go to the tool"));
        assert_eq!(app.terms.meta(next).unwrap().cwd.as_ref(), Some(&root));
        app.on_key(ctrl(']'));
        app.on_key(key('N'));
        assert_eq!(app.terms.active_id(), Some(first));
        app.on_key(key('n'));
        assert_eq!(app.terms.active_id(), Some(next));
        app.stop();
    }

    #[cfg(unix)]
    #[test]
    fn a_session_started_in_the_ui_runs_a_shell_and_shows_up_for_other_clients() {
        let root = tmp("term");
        let mut app = app_in(tmp("cfg2"), vec![root.display().to_string()]);
        app.start(notify()).unwrap();
        assert!(app.running.is_some(), "{:?}", app.message);
        app.on_key(key('t')); // 新会话（默认选中第一个工具；测试机上通常只有 shell 或 AI 工具，下面强制用 shell）
        if let Some(id) = app.terms.active_id() {
            let host = app.running.as_ref().unwrap().state.clone();
            app.terms.close(id, &host);
        }
        app.terms.tool = "shell".into();
        app.on_key(key('t'));
        assert_eq!(app.focus, Pane::Terminal);
        let host = app.running.as_ref().unwrap().state.clone();
        assert_eq!(host.mgr.list().len(), 1, "会话在宿主机的 SessionManager 里，手机也能看到");

        render(&mut app, 170, 40); // 按终端栏大小调整 PTY
        for ch in "echo RD_$((20+22))\r".chars() {
            app.on_key(if ch == '\r' { KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE) } else { key(ch) });
        }
        let mut out = String::new();
        for _ in 0..200 {
            out = render(&mut app, 170, 40);
            if out.contains("RD_42") {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(out.contains("RD_42"), "{out}");

        // 终端栏被收起（窄终端切到别的栏）时，PTY 不再被它调整
        let before = host.mgr.list()[0].cols;
        app.on_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL));
        app.on_key(key('2'));
        render(&mut app, 60, 20);
        assert_eq!(host.mgr.list()[0].cols, before);
        app.stop();
    }

    #[test]
    fn projects_can_be_opened_switched_and_closed_in_tui() {
        let base = tmp("projmgmt");
        let p1 = base.join("one");
        let p2 = base.join("two");
        std::fs::create_dir_all(&p1).unwrap();
        std::fs::create_dir_all(&p2).unwrap();
        let cfg = tmp("cfg-pm");
        let mut app = app_in(cfg.clone(), vec![]);

        // p -> 项目列表，a -> 输入目录路径
        app.on_key(key('p'));
        assert!(matches!(app.popup, Some(Popup::Projects(_))));
        app.on_key(key('a'));
        assert!(matches!(app.popup, Some(Popup::BrowseProject(_))), "a 打开目录浏览器");
        app.on_key(key('t'));
        assert!(matches!(app.popup, Some(Popup::OpenProject(_))), "t 切换到路径输入");
        app.on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)); // Ctrl-U 清空预填的当前目录
        for c in p1.to_string_lossy().chars() {
            app.on_key(key(c));
        }
        app.on_key(enter());
        assert_eq!(app.wb.project_dir(), Some(p1.canonicalize().unwrap()));
        assert_eq!(app.settings.projects.len(), 1);

        // 再打开第二个项目：用目录浏览器进上级目录，选中 two 后打开当前目录
        app.on_key(key('p'));
        app.on_key(key('a'));
        assert!(matches!(app.popup, Some(Popup::BrowseProject(_))));
        let down = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
        app.on_key(down);
        app.on_key(enter()); // .. 上级目录 -> base
        for _ in 0..3 {
            app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        app.on_key(enter()); // 进入 two
        app.on_key(enter()); // 打开当前目录
        assert_eq!(app.wb.project_dir(), Some(p2.canonicalize().unwrap()));
        assert_eq!(app.settings.projects.len(), 2);
        assert_eq!(Settings::load(&cfg).unwrap().projects.len(), 2);

        // 在项目列表里切回第一个
        app.on_key(key('p'));
        app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        app.on_key(enter());
        assert_eq!(app.wb.project_dir(), Some(p1.canonicalize().unwrap()));

        // 关闭没有未保存修改的项目：不弹确认
        app.on_key(key('p'));
        app.on_key(key('d'));
        assert_eq!(app.wb.projects().len(), 1);
        assert_eq!(app.wb.project_dir(), Some(p2.canonicalize().unwrap()));
        assert_eq!(Settings::load(&cfg).unwrap().projects.len(), 1);

        // 关闭有未保存修改的项目：先确认，按 d 放弃并关闭
        std::fs::write(p2.join("a.txt"), "one\n").unwrap();
        app.wb.open_file("a.txt");
        app.wb.begin_edit().unwrap();
        app.wb.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "changed\n".into();
        app.on_key(key('p'));
        app.on_key(key('d'));
        assert!(matches!(app.popup, Some(Popup::ConfirmCloseProject { .. })));
        app.on_key(key('d'));
        assert!(app.wb.projects().is_empty());
        assert!(app.wb.selected().is_none());
        assert_eq!(Settings::load(&cfg).unwrap().projects.len(), 0);

        let _ = std::fs::remove_dir_all(base);
    }
}
