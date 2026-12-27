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
    terminals::{assess, Assess, Caveat, TermSlot},
    workbench::{status_of, PlanState, Side, TabKind, Tone},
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
        Class::Heading => {
            return Style::default()
                .fg(Color::LightBlue)
                .add_modifier(Modifier::BOLD)
        }
    };
    Style::default().fg(fg)
}

/// 把一行按高亮段变成带颜色的片段，并从第 `skip` 个字符开始（横向滚动）。`plain` 是无高亮部分的样式。
fn styled_spans(
    line: &str,
    runs: &[rd_workbench::highlight::Run],
    skip: usize,
    plain: Style,
) -> Vec<Span<'static>> {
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
        out.push(Span::styled(
            shown,
            if class == Class::Plain {
                plain
            } else {
                plain.patch(class_style(class))
            },
        ));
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
        (Mode::Wide, _) => vec![
            Constraint::Length((w / 5).clamp(26, 40)),
            Constraint::Min(30),
            Constraint::Length((w * 2 / 5).max(40)),
        ],
        (_, [Pane::Explorer, Pane::Viewer]) => vec![
            Constraint::Length((w * 3 / 10).clamp(24, 44)),
            Constraint::Min(20),
        ],
        _ => vec![Constraint::Min(20), Constraint::Length(w / 2)],
    };
    Layout::horizontal(widths)
        .split(body)
        .iter()
        .zip(shown)
        .map(|(r, p)| (*p, *r))
        .collect()
}

pub fn draw(app: &mut App, f: &mut Frame) {
    app.follow_project_session();
    let area = f.area();
    let shown = app.relayout(area.width);
    // 太矮时依次去掉页脚和顶栏，给正文留位置
    let (header_h, footer_h) = (u16::from(area.height >= 8), u16::from(area.height >= 6));
    let tabs_h = u16::from(app.mode != Mode::Wide && area.height >= 8);
    let [header, tabs, body, footer] = Layout::vertical([
        Constraint::Length(header_h),
        Constraint::Length(tabs_h),
        Constraint::Min(1),
        Constraint::Length(footer_h),
    ])
    .areas(area);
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
    let fits = draw_popup(app, f, area);
    // 确认框**完整**画出来了才开始接受确认：记下这一帧的编号（画完刷新之后 `frames` 才加一），
    // 之后采集到的按键才算数。终端太小、内容被挤掉一部分时不允许确认，并提示放大终端。
    let needs_sight = app.popup.as_ref().is_some_and(|p| p.needs_sight());
    let sig = confirm_signature(app);
    if needs_sight && fits {
        // 第一次完整画出来、或者画的内容变了（推送计划算出来了）：从这一帧起重新计
        if app.confirm_frame.is_none() || app.confirm_sig != sig {
            app.confirm_frame = Some(app.frames.load(std::sync::atomic::Ordering::SeqCst) + 1);
            app.confirm_sig = sig;
        }
    } else {
        app.confirm_frame = None;
        if needs_sight {
            app.message = Some(app.t("终端太小，确认框显示不全：放大终端后再确认（Esc 取消）", "Terminal too small to show the whole prompt: enlarge it to confirm (Esc cancels)").into());
        }
    }
}

fn pane_block<'a>(app: &App, pane: Pane, title: String) -> Block<'a> {
    let focused = app.focus == pane;
    Block::default()
        .borders(Borders::ALL)
        .border_type(if focused {
            BorderType::Thick
        } else {
            BorderType::Plain
        })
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
        Some(LinkState::Connecting) => {
            (Color::Yellow, app.t("正在连接…", "Connecting…").to_string())
        }
        Some(LinkState::Connected) => (Color::Green, app.t("已连接", "Connected").to_string()),
        Some(LinkState::Offline { retry_secs, .. }) => (
            Color::Red,
            if app.cjk {
                format!("离线，{retry_secs} 秒后重试")
            } else {
                format!("Offline, retry in {retry_secs}s")
            },
        ),
    };
    let mut spans = vec![
        Span::styled("● ", Style::default().fg(color)),
        Span::styled(text, Style::default().add_modifier(Modifier::BOLD)),
    ];
    if let Some(code) = status.as_ref().and_then(|s| s.code.as_ref()) {
        spans.push(Span::raw(format!("   {} ", app.t("设备码", "code"))));
        spans.push(Span::styled(
            format_device_code(&code.code),
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
    } else if let Some(AccountState::Joined { contact }) = status.as_ref().map(|s| &s.account) {
        spans.push(Span::styled(
            format!("   {contact}"),
            Style::default().fg(GRAY),
        ));
    }
    if let Some(i) = app.wb.selected() {
        if let Some(p) = app.wb.projects().get(i) {
            spans.push(Span::styled(
                format!("   {}", p.name),
                Style::default().fg(Color::Cyan),
            ));
            if let Some(b) = app.wb.branch() {
                spans.push(Span::raw(format!(" ⎇ {b}")));
            }
            if app.wb.change_count() > 0 {
                spans.push(Span::styled(
                    format!(" ±{}", app.wb.change_count()),
                    Style::default().fg(Color::Yellow),
                ));
            }
        }
    }
    if let Some(m) = &app.message {
        spans.push(Span::styled(
            format!("   {m}"),
            Style::default().fg(Color::LightRed),
        ));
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
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else if vis {
                Style::default().fg(Color::Cyan)
            } else {
                Style::default().fg(GRAY)
            };
            [
                Span::styled(format!(" {} {} ", i + 1, pane_name(app, *p)), style),
                Span::raw(" "),
            ]
        })
        .collect();
    f.render_widget(Paragraph::new(Line::from(spans)), r);
}

fn draw_footer(app: &App, f: &mut Frame, r: Rect) {
    // 本机会话拒绝过输入且没处理：命令行可能是残缺的，回车已被拦下，这条提示压过其他一切提示，直到 Ctrl-C 清掉这一行
    let refused = app
        .terms
        .active_id()
        .and_then(|id| app.running.as_ref()?.state.mgr.get(id)?.input_refusal());
    if refused.is_some() {
        let text = app.t(
            "⚠ 按 Ctrl-C 清行：输入被拒绝过，命令行可能不完整，输入已暂停",
            "⚠ Press Ctrl-C to clear the line: input was refused, input is paused",
        );
        f.render_widget(
            Paragraph::new(text).style(
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            r,
        );
        return;
    }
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
        Side::Git => {
            // 工作区里源代码管理只覆盖第一个文件夹，标题里写明是哪个
            let folder = app
                .wb
                .roots()
                .filter(|r| r.is_workspace())
                .map(|r| format!("[{}] ", r.primary().name))
                .unwrap_or_default();
            format!(
                " {} {folder}{} ",
                app.t("源代码管理", "Source Control"),
                app.wb.change_count()
            )
        }
    };
    let block = pane_block(app, Pane::Explorer, title);
    let inner = block.inner(r);
    f.render_widget(block, r);
    if app.wb.selected().is_none() {
        let msg = app.t(
            "还没有打开项目（按 p 项目管理，再按 a 打开目录）",
            "No projects open (press p then a to open a folder)",
        );
        f.render_widget(
            Paragraph::new(msg)
                .style(Style::default().fg(GRAY))
                .wrap(Wrap { trim: true }),
            inner,
        );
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
                    let mark = if row.is_dir {
                        if row.expanded {
                            "▾ "
                        } else {
                            "▸ "
                        }
                    } else {
                        "  "
                    };
                    let mut style = Style::default();
                    if row.dirty {
                        style = style.fg(Color::Yellow);
                    }
                    let mut spans = vec![
                        Span::raw(indent),
                        Span::styled(
                            format!("{mark}{}", row.name),
                            if let Some((_, t)) = row.status {
                                style.fg(tone(t))
                            } else {
                                style
                            },
                        ),
                    ];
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
                lines.push(ListItem::new(Line::from(Span::styled(
                    format!("⎇ {b}"),
                    Style::default().add_modifier(Modifier::BOLD),
                ))));
            }
            if let Some(e) = app.wb.git_error() {
                lines.push(ListItem::new(Line::from(Span::styled(
                    e.to_string(),
                    Style::default().fg(Color::LightRed),
                ))));
            }
            if items_data.is_empty() && app.wb.branch().is_some() {
                lines.push(ListItem::new(Line::from(Span::styled(
                    app.t("没有改动", "No changes"),
                    Style::default().fg(GRAY),
                ))));
            }
            // 顶部有分支等说明行时，选中项的下标要整体后移
            let offset = lines.len();
            for it in &items_data {
                lines.push(match it {
                    GitItem::Header(t) => ListItem::new(Line::from(Span::styled(
                        t.clone(),
                        Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                    ))),
                    GitItem::Change(c, staged) => {
                        let (ch, t) = status_of(c, *staged);
                        let (name, dir) = c
                            .path
                            .rsplit_once('/')
                            .map_or((c.path.as_str(), ""), |(d, n)| (n, d));
                        ListItem::new(Line::from(vec![
                            Span::styled(
                                format!(" {ch} "),
                                Style::default().fg(tone(t)).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(name.to_string(), Style::default().fg(tone(t))),
                            Span::styled(format!(" {dir}"), Style::default().fg(GRAY)),
                        ]))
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
    let heading = Style::default()
        .fg(Color::Cyan)
        .add_modifier(Modifier::BOLD);
    let key = Style::default()
        .fg(Color::Yellow)
        .add_modifier(Modifier::BOLD);
    let shortcuts = [
        ("", app.t("系统快捷键", "Keyboard shortcuts")),
        ("?", app.t("查看完整帮助", "Show all shortcuts")),
        (
            "Ctrl-]",
            app.t("终端输入时先按，再按命令键", "Prefix in a live terminal"),
        ),
        (
            "1 / 2 / 3",
            app.t("文件 / 查看 / 终端", "Files / View / Terminal"),
        ),
        ("Tab / Shift-Tab", app.t("循环切栏", "Cycle panes")),
        ("p", app.t("切换项目", "Switch project")),
        (
            "s / q",
            app.t("宿主机状态 / 退出宿主机", "Host status / Quit host"),
        ),
        ("", app.t("终端会话", "Terminal sessions")),
        ("t", app.t("在当前项目新建会话", "New session in project")),
        ("o", app.t("切换工具", "Switch tool")),
        (
            "n / N",
            app.t("下一个 / 上一个会话", "Next / previous session"),
        ),
        ("x", app.t("结束当前会话", "End current session")),
        ("E", app.t("查看外部工具", "External tools")),
        ("", app.t("文件与编辑", "Files and editing")),
        (
            "Enter",
            app.t("文件栏打开文件或差异", "Open file or diff in Files"),
        ),
        (
            "g / r",
            app.t("切换文件与 Git / 刷新", "Files or Git / Refresh"),
        ),
        (
            "[ / ] / w",
            app.t("上个 / 下个 / 关闭标签", "Previous / next / close tab"),
        ),
        ("e", app.t("编辑当前文件", "Edit current file")),
        (
            "Ctrl-S / Esc",
            app.t("保存 / 退出编辑", "Save / leave editor"),
        ),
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
            lines.push(Line::from(vec![
                Span::styled(format!("{keys:<16}"), key),
                Span::raw(action),
            ]));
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
    let [tab_row, body] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    let active = app.wb.active();
    let tabs: Vec<Span> = app
        .wb
        .tabs()
        .iter()
        .enumerate()
        .flat_map(|(i, t)| {
            [
                Span::styled(
                    format!(
                        " {}{} ",
                        if i == active && app.editor.as_ref().is_some_and(|e| e.dirty) {
                            "● "
                        } else {
                            ""
                        },
                        t.title()
                    ),
                    if i == active {
                        Style::default().fg(Color::Black).bg(Color::Cyan)
                    } else {
                        Style::default().fg(GRAY)
                    },
                ),
                Span::raw(" "),
            ]
        })
        .collect();
    f.render_widget(Paragraph::new(Line::from(tabs)), tab_row);
    if app.editor.is_some() {
        // 编辑缓冲的实时语法高亮；后台重算前，没变的行沿用旧颜色
        let runs = app
            .wb
            .active_tab()
            .and_then(|t| t.edit.as_ref())
            .map(|e| e.live.runs());
        let focused = app.focus == Pane::Viewer && app.popup.is_none();
        let Some(ed) = app.editor.as_mut() else {
            return;
        };
        let digits = ed.lines.len().to_string().len().max(3);
        let (rows, cols) = (
            body.height as usize,
            (body.width as usize).saturating_sub(digits + 1),
        );
        let cx = ed.scroll_to_cursor(rows, cols);
        let view: Vec<Line> = ed
            .lines
            .iter()
            .enumerate()
            .skip(ed.top)
            .take(rows)
            .map(|(i, l)| {
                let line_runs = runs
                    .as_ref()
                    .and_then(|r| r.get(i))
                    .map_or(&[][..], |r| r.as_slice());
                let mut spans = vec![Span::styled(
                    format!("{:>w$} ", i + 1, w = digits),
                    Style::default().fg(GRAY),
                )];
                spans.extend(styled_spans(l, line_runs, ed.left, Style::default()));
                Line::from(spans)
            })
            .collect();
        f.render_widget(Paragraph::new(view), body);
        if focused {
            f.set_cursor_position((
                body.x + (digits + 1 + cx) as u16,
                body.y + (ed.row - ed.top) as u16,
            ));
        }
        return;
    }
    let Some(tab) = app.wb.active_tab() else {
        return;
    };
    let (note_h, rows) = (
        u16::from(tab.note.is_some()),
        body.height.saturating_sub(u16::from(tab.note.is_some())) as usize,
    );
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
                if l.starts_with("+++")
                    || l.starts_with("---")
                    || l.starts_with("diff ")
                    || l.starts_with("index ")
                {
                    return Line::from(Span::styled(
                        l.chars().skip(x).collect::<String>(),
                        Style::default().fg(GRAY),
                    ));
                }
                if l.starts_with("@@") {
                    return Line::from(Span::styled(
                        l.chars().skip(x).collect::<String>(),
                        Style::default().fg(Color::Cyan),
                    ));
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
                let mut spans = vec![Span::styled(
                    format!("{:>w$} ", i + 1, w = digits),
                    Style::default().fg(GRAY),
                )];
                spans.extend(styled_spans(l, runs, x, Style::default()));
                Line::from(spans)
            }
        })
        .collect();
    let mut all = Vec::new();
    if let Some(n) = &tab.note {
        all.push(Line::from(Span::styled(
            n.clone(),
            Style::default().fg(Color::Yellow),
        )));
    }
    all.extend(lines);
    let _ = note_h;
    f.render_widget(Paragraph::new(all), body);
}

fn draw_terminal(app: &mut App, f: &mut Frame, r: Rect) {
    let focused = app.focus == Pane::Terminal;
    let block = pane_block(
        app,
        Pane::Terminal,
        format!(" {} ", app.t("终端", "Terminal")),
    );
    let inner = block.inner(r);
    f.render_widget(block, r);
    let Some(host) = app.running.as_ref().map(|r| r.state.clone()) else {
        f.render_widget(
            Paragraph::new(app.t(
                "宿主机没有运行（检查 host.toml 里的服务器地址）",
                "The host is not running (check the server URL in host.toml)",
            ))
            .style(Style::default().fg(GRAY))
            .wrap(Wrap { trim: true }),
            inner,
        );
        return;
    };
    app.terms.ensure_tool(&host);
    let active = app.terms.active_id();
    let mut spans = vec![
        Span::styled(
            format!(" {} ", app.terms.tool),
            Style::default().fg(Color::Black).bg(Color::Green),
        ),
        Span::raw(" "),
    ];
    for s in app.sessions_in_project(&host) {
        let phones = s.attached.saturating_sub(usize::from(active == Some(s.id)));
        let label = format!(
            "{}{}#{}{}",
            if s.running { "●" } else { "○" },
            s.name,
            rd_core::proto::short_session_id(s.id),
            if phones > 0 {
                format!(" 📱{phones}")
            } else {
                String::new()
            }
        );
        spans.push(Span::styled(
            label,
            if active == Some(s.id) {
                Style::default().add_modifier(Modifier::REVERSED)
            } else {
                Style::default().fg(GRAY)
            },
        ));
        spans.push(Span::raw(" "));
    }
    let ext_n = app.terms.externals().len();
    if ext_n > 0 {
        spans.push(Span::styled(
            format!("E:{} {}", app.t("外部", "external"), ext_n),
            Style::default().fg(Color::Yellow),
        ));
    }
    if let Some(t) = &app.terms.taking {
        spans.push(Span::styled(
            format!("  ⏳ {} {t}…", app.t("正在接管", "taking over")),
            Style::default().fg(Color::Yellow),
        ));
    }
    let [bar, term_area] = if inner.height >= 6 {
        Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner)
    } else {
        [Rect::default(), inner]
    };
    // 新建/接管会话直接按终端栏当前实际行列启动：先起成 30×100 再重排的话，首屏会按错的宽度折行
    app.terms
        .set_initial_size(TermSlot::Ai, term_area.height, term_area.width);
    if bar.height > 0 {
        f.render_widget(Paragraph::new(Line::from(spans)), bar);
    }
    let hint = app.t(
        "t 新会话  o 换工具；手机端的会话列表里也能看到、一起操作",
        "t new session, o switch tool; sessions also show on the phone and both can type",
    );
    let err = app.terms.error.clone();
    let Some(t) = app.terms.active() else {
        let mut text = hint.to_string();
        if let Some(e) = err {
            text = format!("{e}\n{text}");
        }
        f.render_widget(
            Paragraph::new(text)
                .style(Style::default().fg(GRAY))
                .wrap(Wrap { trim: true }),
            term_area,
        );
        return;
    };
    t.pump();
    t.fit(term_area.height, term_area.width);
    let (rows, cols) = t.size();
    let screen = t.screen();
    let buf = f.buffer_mut();
    for row in 0..rows.min(term_area.height) {
        for col in 0..cols.min(term_area.width) {
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            let mut style = Style::default()
                .fg(conv(cell.fgcolor()))
                .bg(conv(cell.bgcolor()));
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
    let cursor = (t.exited.is_none()
        && !screen.hide_cursor()
        && screen.scrollback() == 0
        && focused
        && app.popup.is_none())
    .then(|| screen.cursor_position());
    if let Some((cy, cx)) = cursor {
        if cx < term_area.width && cy < term_area.height {
            f.set_cursor_position((term_area.x + cx, term_area.y + cy));
        }
    }
    if let Some(code) = t.exited {
        let msg = match code {
            Some(c) => format!(
                " {} {c} ",
                app.t("会话已结束，退出码", "Session ended, exit code")
            ),
            None => format!(" {} ", app.t("会话已结束", "Session ended")),
        };
        let msg = format!("{msg} ·  {} ", app.t("t 新会话", "t new session"));
        let y = term_area.y + term_area.height.saturating_sub(1);
        f.render_widget(
            Paragraph::new(msg).style(Style::default().fg(Color::White).bg(Color::Red)),
            Rect::new(term_area.x, y, term_area.width, 1),
        );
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
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

/// 确认框当前画的内容的签名：推送确认框先是“正在检查”、算出来之后才是真正要用户看的计划。
fn confirm_signature(app: &App) -> String {
    match &app.popup {
        // 项目也是内容的一部分：两个项目的计划长得一样（同提交的两份克隆）时，换了项目也要重新看一遍
        Some(Popup::Push) => match app.wb.push_plan() {
            PlanState::Idle => format!("{:?}:idle", app.wb.active_project_id()),
            PlanState::Loading => format!("{:?}:loading", app.wb.active_project_id()),
            PlanState::Failed(e) => format!("{:?}:failed:{e}", app.wb.active_project_id()),
            PlanState::Ready(p) => format!("{:?}:ready:{p:?}", app.wb.active_project_id()),
        },
        _ => String::new(),
    }
}

/// 弹窗正文（去掉边框之后）至少要这么宽，才算能把确认内容显示出来；再窄就连一个中文字、一个按键提示都放不下。
const MIN_POPUP_INNER_W: u16 = 10;

/// 画弹窗；返回内容是否**完整**显示（没有弹窗也算完整）。
fn draw_popup(app: &mut App, f: &mut Frame, area: Rect) -> bool {
    let Some(p) = &app.popup else { return true };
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
                    if let Some(p) = &st.pending_confirm {
                        v.push(Line::from(Span::styled(
                            format!("{}  {}", app.t("设备请求加入：", "Device requests to join:"), p.fingerprint),
                            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                        )));
                        v.push(Line::from(app.t(
                            "确认框会自动弹出：y 允许，n 或 Esc 拒绝；60 秒内不决定按拒绝处理",
                            "A confirm prompt pops up: y allows, n or Esc rejects; no answer within 60 s counts as a rejection",
                        )));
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
            for w in &b.workspaces {
                let name = w.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                push(&mut v, i, name);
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
                        app.t("s 保存并关闭　y 放弃并关闭　Esc 取消", "s save & close  y discard & close  Esc cancel"),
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
        Popup::ConfirmDevice(fp) => (
            app.t("设备请求加入", "Device requests to join").into(),
            vec![
                Line::from(Span::styled(fp.clone(), Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD))),
                Line::from(app.t("一个新设备正在连接本宿主机。不是你的设备就拒绝；是你的一台就允许。", "A new device is connecting to this host. Reject if it isn't yours; allow if it is.")),
                Line::from(Span::styled(app.t("y 允许　n / Esc 拒绝　（60 秒内不决定按拒绝处理）", "y allow   n / Esc reject   (no answer within 60 s counts as a rejection)"), Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD))),
            ],
        ),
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
    // 先放宽到至少 30 列，再收进屏幕宽度（`clamp(30, 宽)` 在宽 < 30 时上下界颠倒会 panic）
    let w = ((lines.iter().map(|l| l.width()).max().unwrap_or(20) as u16).saturating_add(4))
        .max(30)
        .min(area.width.max(1));
    // 高度按自动换行之后的实际行数算：长目录、完整 UUID、窄终端都会让一行变成好几行
    let need = wrapped_rows(&lines, w.saturating_sub(2).max(1)).saturating_add(2);
    let h = need.min(area.height.max(1));
    let rect = centered(area, w, h);
    f.render_widget(Clear, rect);
    f.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }).block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!(" {title} ")),
        ),
        rect,
    );
    // 按真实的边框算正文区域（太窄时正文宽度是 0）
    let inner = Block::default().borders(Borders::ALL).inner(rect);
    need <= area.height && inner.width >= MIN_POPUP_INNER_W
}

/// `lines` 在 `width` 列宽里自动换行之后占几行：按真实的换行规则画到一块足够高的缓冲里再数，不自己估算。
fn wrapped_rows(lines: &[Line], width: u16) -> u16 {
    const MAX: u16 = 2000;
    let area = Rect::new(0, 0, width, MAX);
    let mut buf = ratatui::buffer::Buffer::empty(area);
    ratatui::widgets::Widget::render(
        Paragraph::new(lines.to_vec()).wrap(Wrap { trim: false }),
        area,
        &mut buf,
    );
    let last = (0..MAX)
        .rev()
        .find(|&y| (0..width).any(|x| buf[(x, y)].symbol() != " "))
        .map_or(0, |y| y + 1);
    last.max(lines.len().min(MAX as usize) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, Popup};
    use ratatui::{
        backend::TestBackend,
        crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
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
        (0..b.area.height)
            .map(|y| {
                (0..b.area.width)
                    .map(|x| b[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn render(app: &mut App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(app, f)).unwrap();
        app.frame_flushed(); // 和主循环一致：画完刷新之后这一帧才算“已经显示”
        text(&t)
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn app_in(dir: PathBuf, roots: Vec<String>) -> App {
        let reg = rd_host::projects::ProjectRegistry::new();
        for root in &roots {
            for p in rd_host::projects::scan(&[PathBuf::from(root)]) {
                let _ = reg.open(p.dir());
            }
        }
        let s = Settings {
            server: "ws://127.0.0.1:9/x".into(),
            projects: reg.saved(),
            ..Settings::default()
        };
        App::new(dir, s, false, notify())
    }

    #[cfg(unix)]
    #[test]
    fn the_folder_browser_offers_workspace_files() {
        let base = std::env::temp_dir().join(format!("rd-tui-ws-{}", std::process::id()));
        std::fs::create_dir_all(base.join("sub")).unwrap();
        std::fs::write(base.join("x.code-workspace"), "{}").unwrap();
        std::fs::write(base.join("notes.txt"), "").unwrap();
        let b = crate::app::DirBrowser::new(&base).unwrap();
        assert_eq!(b.workspaces.len(), 1);
        assert_eq!(b.len(), b.offset() + 2);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn switching_projects_follows_ai_session_and_new_session_starts_at_pane_size() {
        use rd_host::session::SpawnSpec;
        let root_a = tmp("proj-a");
        let root_b = tmp("proj-b");
        let reg = rd_host::projects::ProjectRegistry::new();
        let pa = reg.open(&root_a).unwrap();
        let pb = reg.open(&root_b).unwrap();
        let s = Settings {
            server: "ws://127.0.0.1:9/x".into(),
            projects: reg.saved(),
            ..Settings::default()
        };
        let mut app = App::new(tmp("cfg-proj"), s, false, notify());
        app.start(notify()).unwrap();
        let host = app.running.as_ref().unwrap().state.clone();
        for _ in 0..200 {
            if app.wb.selected().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // 项目 A 里已有一个 AI 会话并挂接着（用一个不会自己退出的进程占位）
        let (program, args) = if cfg!(windows) {
            (
                "cmd.exe".to_string(),
                vec!["/C".into(), "ping -n 60 127.0.0.1 > NUL".into()],
            )
        } else {
            ("sh".to_string(), vec!["-c".into(), "exec cat".into()])
        };
        let spec = SpawnSpec {
            program,
            args,
            cwd: Some(root_a.clone()),
            env: vec![],
            rows: 10,
            cols: 20,
        };
        let sess = host.mgr.create("claude", spec).unwrap();
        app.terms
            .bind_project(sess.id, pa.id.clone(), pa.name.clone(), root_a.clone());
        app.terms.attach(sess.id, &host);
        render(&mut app, 170, 40);
        assert_eq!(app.terms.active_id(), Some(sess.id));

        // 切到没有会话的项目 B：AI 栏不能再显示 A 的会话
        let bi = app.wb.project_index(&pb.id).unwrap();
        app.wb.select(Some(bi));
        render(&mut app, 170, 40);
        assert_eq!(
            app.terms.active_id(),
            None,
            "切到没有会话的项目后应摘下旧项目的 AI 会话"
        );

        // 切回项目 A：自动挂回它的会话
        let ai = app.wb.project_index(&pa.id).unwrap();
        app.wb.select(Some(ai));
        render(&mut app, 170, 40);
        assert_eq!(app.terms.active_id(), Some(sess.id));

        // 新建会话按终端栏实际行列启动，而不是默认的 30×100
        app.terms.tool = "shell".into();
        app.on_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL));
        app.on_key(key('t'));
        let new_id = app.terms.active_id().unwrap();
        assert_ne!(new_id, sess.id);
        let term_rect = app
            .rects
            .iter()
            .find(|(p, _)| *p == Pane::Terminal)
            .unwrap()
            .1;
        let inner = pane_block(&app, Pane::Terminal, String::new()).inner(term_rect);
        let cols = inner.width.saturating_sub(0);
        let rows = if inner.height >= 6 {
            inner.height - 1
        } else {
            inner.height
        };
        let info = host.mgr.get(new_id).unwrap().info();
        assert_eq!(
            (info.rows, info.cols),
            (rows, cols),
            "新会话直接按终端栏实际行列启动"
        );
        app.stop();
    }

    /// 同一个项目开了两个会话、正在看较早的那个：切到别的项目再切回来，AI 栏不能换成另一个会话。
    #[cfg(unix)]
    #[test]
    fn switching_back_to_a_project_keeps_the_session_you_were_viewing() {
        use rd_host::session::SpawnSpec;
        let root_a = tmp("two-a");
        let root_b = tmp("two-b");
        let reg = rd_host::projects::ProjectRegistry::new();
        let pa = reg.open(&root_a).unwrap();
        let pb = reg.open(&root_b).unwrap();
        let s = Settings {
            server: "ws://127.0.0.1:9/x".into(),
            projects: reg.saved(),
            ..Settings::default()
        };
        let mut app = App::new(tmp("cfg-two"), s, false, notify());
        app.start(notify()).unwrap();
        let host = app.running.as_ref().unwrap().state.clone();
        for _ in 0..200 {
            if app.wb.selected().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let mk = || {
            let spec = SpawnSpec {
                program: "sh".into(),
                args: vec!["-c".into(), "exec cat".into()],
                cwd: Some(root_a.clone()),
                env: vec![],
                rows: 10,
                cols: 20,
            };
            host.mgr.create("claude", spec).unwrap().id
        };
        let (older, newer) = (mk(), mk());
        for id in [older, newer] {
            app.terms
                .bind_project(id, pa.id.clone(), pa.name.clone(), root_a.clone());
        }
        app.terms.attach(older, &host);
        render(&mut app, 170, 40);
        assert_eq!(app.terms.active_id(), Some(older));

        let bi = app.wb.project_index(&pb.id).unwrap();
        app.wb.select(Some(bi));
        render(&mut app, 170, 40);
        assert_eq!(app.terms.active_id(), None);

        let ai = app.wb.project_index(&pa.id).unwrap();
        app.wb.select(Some(ai));
        render(&mut app, 170, 40);
        assert_eq!(
            app.terms.active_id(),
            Some(older),
            "切回项目后 AI 栏被换成了另一个会话"
        );
        app.stop();
    }

    #[test]
    fn pane_split_follows_the_terminal_width() {
        let body = Rect::new(0, 0, 160, 30);
        let wide = split_panes(
            body,
            Mode::Wide,
            &[Pane::Explorer, Pane::Viewer, Pane::Terminal],
        );
        assert_eq!(
            wide.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
            [Pane::Explorer, Pane::Viewer, Pane::Terminal]
        );
        assert_eq!(
            wide.iter().map(|(_, r)| r.width).sum::<u16>(),
            160,
            "三栏刚好铺满"
        );
        let two = split_panes(
            Rect::new(0, 0, 100, 30),
            Mode::Medium,
            &[Pane::Viewer, Pane::Terminal],
        );
        assert_eq!((two[0].1.width, two[1].1.width), (50, 50));
        let one = split_panes(Rect::new(0, 0, 60, 30), Mode::Narrow, &[Pane::Viewer]);
        assert_eq!(one, vec![(Pane::Viewer, Rect::new(0, 0, 60, 30))]);
    }

    #[test]
    fn layout_adapts_when_the_terminal_is_resized_and_never_panics() {
        let dir = tmp("adapt");
        let mut app = app_in(dir.join("cfg"), vec![dir.display().to_string()]);
        let wide = render(&mut app, 170, 40);
        assert!(
            wide.contains("Files") && wide.contains("View") && wide.contains("Terminal"),
            "宽终端三栏都在"
        );
        assert!(wide.contains("Keyboard shortcuts") && wide.contains("New session in project"));
        assert!(!wide.contains(" 1 Files "), "三栏时不需要栏切换条");

        app.focus = Pane::Terminal;
        let medium = render(&mut app, 90, 24);
        assert!(
            medium.contains("View") && medium.contains("Terminal") && medium.contains(" 1 Files "),
            "中等宽度显示相邻两栏并出现切换条"
        );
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
        assert!(
            chinese.contains("系统快捷键") && chinese.contains("保存/退出编辑"),
            "{chinese}"
        );
        app.cjk = false;
        app.on_key(key('1'));
        let narrow = render(&mut app, 60, 20);
        assert!(
            narrow.contains("Files") && app.rects[0].0 == Pane::Explorer,
            "按 1 切到文件栏"
        );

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
            assert!(std::process::Command::new("git")
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false"
                ])
                .args(args)
                .current_dir(&repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .status()
                .unwrap()
                .success());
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
        assert!(
            shown.contains("main.rs")
                && shown.contains("demo")
                && shown.contains("main")
                && shown.contains("±1"),
            "{shown}"
        );

        app.on_key(key('g')); // 切到源代码管理
        let git_view = render(&mut app, 170, 30);
        assert!(
            git_view.contains("Source Control") && git_view.contains("Changes 1"),
            "{git_view}"
        );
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
        assert!(
            diff.contains("+// changed") && app.focus == Pane::Viewer,
            "{diff}"
        );
        assert!(!diff.contains("Keyboard shortcuts"));
        app.on_key(key('w'));
        assert!(render(&mut app, 170, 30).contains("Keyboard shortcuts"));
    }

    #[test]
    fn the_viewer_colors_code_by_syntax_with_ansi_colors() {
        let root = tmp("hl");
        let repo = root.join("demo");
        std::fs::create_dir_all(&repo).unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(&repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .unwrap()
            .success());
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
                    colors = vec![
                        b[(col, y)].fg,
                        b[(col + 3, y)].fg,
                        b[(col + 20, y)].fg,
                        b[(col + 26, y)].fg,
                    ];
                }
            }
            if colors.first() == Some(&Color::LightBlue) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        // "fn" 关键字、"main" 函数名、"42" 数字、"// hi" 注释
        assert_eq!(
            colors,
            [
                Color::LightBlue,
                Color::LightYellow,
                Color::LightGreen,
                Color::DarkGray
            ],
            "{colors:?}"
        );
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
        assert!(std::process::Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(&repo)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .unwrap()
            .success());
        std::fs::write(repo.join("main.rs"), "fn main() {}\nlet n = 1;\n").unwrap();
        let mut app = app_in(tmp("cfg5"), vec![root.display().to_string()]);
        app.focus = Pane::Explorer;
        pump(&mut app, |a, s| {
            a.wb.selected().is_some() && s.contains("main.rs")
        });
        app.on_key(enter());
        pump(&mut app, |a, _| {
            a.wb.active_tab()
                .is_some_and(|t| t.hl.iter().any(|r| !r.is_empty()))
        });
        app.on_key(key('e'));
        assert!(app.editor.is_some());
        assert_eq!(
            fg_at(&mut app, "fn main", 0),
            Some(Color::LightBlue),
            "刚进入编辑，关键字就是有颜色的"
        );

        // 在第二行末尾输入注释：别的行的颜色立刻还在，新输入的注释稍后变灰
        app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.on_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        for c in " // note".chars() {
            app.on_key(key(c));
        }
        assert_eq!(
            fg_at(&mut app, "fn main", 0),
            Some(Color::LightBlue),
            "输入时其他行不闪成纯文本"
        );
        assert_eq!(
            fg_at(&mut app, "let n", 0),
            Some(Color::LightBlue),
            "同一行没改动的部分也保持着色"
        );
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
        assert_eq!(
            app.editor.as_ref().unwrap().to_text(),
            "fn main() {}\nlet n = 1; // note\n",
            "着色不改变缓冲内容"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_external_tools_popup_lists_them_asks_before_taking_over_and_surfaces_refusals() {
        use rd_core::proto::{ExternalInfo, ExternalStatus};
        let root = tmp("ext");
        let mut app = app_in(tmp("cfg6"), vec![root.display().to_string()]);
        app.start(notify()).unwrap();
        assert!(app.running.is_some());
        let mk =
            |pid: u32, tool: &str, sid: Option<&str>, confirmed: bool, status: ExternalStatus| {
                ExternalInfo {
                    pid,
                    started: 1,
                    tool: tool.into(),
                    cwd: "/Users/me/work/proj".into(),
                    session_id: sid.map(str::to_string),
                    confirmed,
                    status,
                    tty: format!("ttys{pid}"),
                }
            };
        // pid 不存在：即使确认了接管，宿主机重新发现时也找不到它，不会动任何真实进程
        app.terms.inject_externals(vec![
            mk(
                2_000_001,
                "claude",
                Some("aaaaaaaa-1111"),
                true,
                ExternalStatus::Idle,
            ),
            mk(2_000_002, "agy", None, false, ExternalStatus::Unknown),
            mk(
                2_000_003,
                "codex",
                Some("bbbbbbbb-2222"),
                false,
                ExternalStatus::Unknown,
            ),
        ]);
        app.focus = Pane::Terminal;
        app.on_key(key('E')); // 终端有焦点但还没有会话：命令键直接生效
        let s = render(&mut app, 170, 40);
        assert!(
            s.contains("AI tools in other terminals (3)")
                && s.contains("claude")
                && s.contains("agy")
                && s.contains("codex"),
            "{s}"
        );
        assert!(
            s.contains("ready") && s.contains("confirm") && s.contains("no "),
            "三种状态：可接管 / 需确认 / 不能接管\n{s}"
        );

        // agy 不能接管：只提示，不进入确认
        app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.on_key(enter());
        assert!(
            matches!(app.popup, Some(crate::app::Popup::External(1)))
                && app.message.as_deref().is_some_and(|m| m.contains("Can't")),
            "{:?}",
            app.message
        );

        // codex 是推测的：确认框里写明风险
        app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.on_key(enter());
        let s = render(&mut app, 170, 40);
        assert!(
            s.contains("Take over codex")
                && s.contains("codex resume bbbbbbbb-2222")
                && s.contains("inferred")
                && s.contains("idle")
                && s.contains("not carried over"),
            "{s}"
        );
        // 其他键：回到列表，不接管
        app.on_key(key('n'));
        assert!(
            matches!(app.popup, Some(crate::app::Popup::External(_))) && app.terms.taking.is_none()
        );

        // 选 claude（空闲、确认）→ y：交给宿主机，宿主机找不到这个 pid，报错显示出来，没有任何进程被结束
        app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        app.on_key(enter());
        let s = render(&mut app, 170, 40);
        assert!(
            s.contains("Take over claude")
                && s.contains("claude --resume aaaaaaaa-1111")
                && !s.contains("⚠"),
            "空闲且已确认时没有风险提示\n{s}"
        );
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
        assert!(
            err.as_deref().is_some_and(|e| e.starts_with("not found")),
            "{err:?}"
        );
        app.stop();
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn enter() -> KeyEvent {
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    }

    /// 这些测试要的是“有个能读键盘的 shell”，不是用户的登录 shell：个人 rc 文件里的东西（conda、nvm、
    /// 套一层终端代理的 shell 集成等）会让启动时快时慢，甚至永远不读输入。固定用 /bin/sh，且要在
    /// `app.start` 之前调用（内置工具表在那时读取 SHELL）。
    #[cfg(unix)]
    fn use_a_plain_shell() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| std::env::set_var("SHELL", "/bin/sh"));
    }

    /// 等新建的 shell 真的开始读键盘再往下走：交互式 shell 的启动要几百毫秒（读 rc 文件），启动期间敲进去的字
    /// 会被它自己清掉（终端设置时 TCSAFLUSH）。机器忙的时候这个窗口会变宽，直接敲键盘就会时灵时不灵，
    /// 所以先反复发一条探测命令，看到它的结果才算就绪。
    #[cfg(unix)]
    fn wait_until_the_shell_answers(app: &mut App) {
        for _ in 0..40 {
            for ch in "echo RDY_$((20+22))".chars() {
                app.on_key(key(ch));
            }
            app.on_key(enter());
            for _ in 0..20 {
                if render(app, 170, 40).contains("RDY_42") {
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
        panic!("shell 一直没有响应：{}", render(app, 170, 40));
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
            let o = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(
                o.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        git(&remote, &["init", "-q", "--bare", "-b", "main"]);
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "t"]);
        git(&repo, &["config", "user.email", "t@t"]);
        git(&repo, &["remote", "add", "origin", "../remote.git"]);
        std::fs::write(repo.join("a.txt"), "old\n").unwrap();
        std::fs::write(repo.join("b.txt"), "bee\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        git(&repo, &["push", "-q", "-u", "origin", "main"]);

        let mut app = app_in(tmp("cfg4"), vec![root.display().to_string()]);
        app.focus = Pane::Explorer;
        pump(&mut app, |a, s| {
            a.wb.selected().is_some() && s.contains("a.txt")
        });

        // 编辑：打开 a.txt，按 e，在开头输入 X
        app.on_key(enter());
        assert_eq!(app.focus, Pane::Viewer);
        pump(&mut app, |a, _| {
            a.wb.active_tab().is_some_and(|t| t.lines == ["old"])
        });
        app.on_key(key('e'));
        assert!(app.editor.is_some());
        app.on_key(key('X'));
        let s = pump(&mut app, |_, s| s.contains("Xold"));
        assert!(
            s.contains("Editing") || s.contains("编辑"),
            "页脚显示编辑提示"
        );

        // 有未保存的修改：不能切到别的文件（编辑时 'q'、'1' 都只是输入文字）
        app.on_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL));
        app.on_key(key('1'));
        assert_eq!(app.focus, Pane::Explorer);
        app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.on_key(enter());
        assert!(
            app.message
                .as_deref()
                .is_some_and(|m| m.contains("Unsaved")),
            "{:?}",
            app.message
        );
        assert_eq!(
            app.wb.active_tab().unwrap().rel,
            "a.txt",
            "仍停在被编辑的文件上"
        );
        app.on_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL));
        app.on_key(key('q'));
        assert!(
            matches!(app.popup, Some(crate::app::Popup::ConfirmQuit)) && !app.quit,
            "有未保存的修改时退出要确认"
        );
        render(&mut app, 100, 30); // 确认框画出来之后才接受按键
        app.on_key(key('n'));
        render(&mut app, 100, 30); // 弹窗是被按键关掉的：之后的按键要等重画之后才算

        // 保存
        app.focus = Pane::Viewer;
        app.on_key(ctrl('s'));
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "Xold\n"
        );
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
        pump(&mut app, |a, _| {
            matches!(a.popup, Some(crate::app::Popup::Commit(_))) && !a.wb.commit_base_pending()
        });
        for c in "edit a".chars() {
            app.on_key(key(c));
        }
        app.on_key(enter());
        pump(&mut app, |a, _| a.wb.commits_made == 1);
        assert_eq!(git(&repo, &["log", "-1", "--format=%s"]), "edit a");

        // 推送：先确认；Esc 取消时远端不变
        app.on_key(key('P'));
        let s = pump(&mut app, |_, s| s.contains("Confirm push"));
        assert!(
            s.contains("main  →  origin/main") && s.contains("edit a") && s.contains("1 commit"),
            "{s}"
        );
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.popup.is_none());
        assert_eq!(
            git(&remote, &["log", "-1", "--format=%s", "main"]),
            "init",
            "取消后远端没有变化"
        );
        app.on_key(key('P'));
        pump(&mut app, |_, s| s.contains("Confirm push"));
        app.on_key(key('y'));
        pump(&mut app, |a, _| {
            a.wb.busy_op().is_none()
                && git(&remote, &["log", "-1", "--format=%s", "main"]) == "edit a"
        });
        pump(&mut app, |a, _| {
            matches!(a.popup, Some(crate::app::Popup::Output(..)))
        });
        app.on_key(key('x')); // 任意键关闭推送输出
        assert!(app.popup.is_none());
        render(&mut app, 100, 30); // 弹窗是被按键关掉的：之后的按键要等重画之后才算

        // 没有要推送的提交时，计划里 ahead 为 0，不会出现“y 推送”
        app.on_key(key('P'));
        let s = pump(&mut app, |_, s| s.contains("Nothing to push"));
        assert!(!s.contains("y push"), "{s}");
        app.on_key(key('z'));
        assert!(app.popup.is_none());
    }

    /// R31-05（TUI 入口）：提交说明写到一半，另一个终端又暂存了别的文件：Enter 之后不产生提交，并明确告诉用户原因。
    #[test]
    fn a_commit_message_popup_commits_only_what_was_staged_when_it_was_opened() {
        let root = tmp("commit-bound");
        let repo = root.join("demo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let o = std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(
                o.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "t"]);
        git(&["config", "user.email", "t@t"]);
        std::fs::write(repo.join("a.txt"), "old\n").unwrap();
        std::fs::write(repo.join("b.txt"), "bee\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        std::fs::write(repo.join("a.txt"), "new a\n").unwrap();
        std::fs::write(repo.join("b.txt"), "new b\n").unwrap();

        let mut app = app_in(tmp("cfg-commit-bound"), vec![root.display().to_string()]);
        app.focus = Pane::Explorer;
        pump(&mut app, |a, s| {
            a.wb.selected().is_some() && s.contains("a.txt")
        });
        app.on_key(key('g'));
        pump(&mut app, |_, s| s.contains("Changes 2"));
        app.on_key(key(' ')); // 只暂存第一个
        pump(&mut app, |_, s| s.contains("Staged Changes 1"));
        app.on_key(key('c'));
        pump(&mut app, |a, _| {
            matches!(a.popup, Some(crate::app::Popup::Commit(_))) && !a.wb.commit_base_pending()
        });
        for c in "only a".chars() {
            app.on_key(key(c));
        }
        git(&["add", "b.txt"]); // 说明写到一半，另一个终端又暂存了 b.txt
        app.on_key(enter());
        pump(&mut app, |a, _| {
            a.wb.busy_op().is_none()
                && matches!(&a.popup, Some(crate::app::Popup::Output(_, false, o)) if o.contains("暂存区"))
        });
        assert_eq!(git(&["log", "--format=%s"]), "init", "不能产生提交");
        assert_eq!(app.wb.commits_made, 0);
    }

    #[cfg(unix)]
    #[test]
    fn exited_terminal_accepts_new_session_without_prefix() {
        use_a_plain_shell();
        let root = tmp("exit-project");
        std::fs::create_dir(root.join(".git")).unwrap();
        let mut app = app_in(tmp("exit-config"), vec![root.display().to_string()]);
        app.start(notify()).unwrap();
        pump(&mut app, |a, _| a.wb.selected().is_some());
        app.terms.tool = "shell".into();
        app.on_key(key('t'));
        let first = app.terms.active_id().unwrap();
        render(&mut app, 170, 40); // 按终端栏大小调整 PTY
        wait_until_the_shell_answers(&mut app);
        for c in "exit 0".chars() {
            app.on_key(key(c));
        }
        assert_eq!(
            app.terms.active_id(),
            Some(first),
            "运行中输入 t 仍交给 shell"
        );
        app.on_key(enter());
        pump(&mut app, |_, s| s.contains("Session ended, exit code 0"));
        // 再画一帧：退出事件可能恰好在同一帧里页脚画完之后才被终端面板取到，页脚会落后一帧，不是要测的内容
        let ended = render(&mut app, 170, 40);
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
        use_a_plain_shell();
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
        // 前面关掉的那个会话要等它真的结束才从管理器里移除（不是立刻），之后只剩新建的这一个
        for _ in 0..200 {
            if host.mgr.list().len() == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(
            host.mgr.list().len(),
            1,
            "会话在宿主机的 SessionManager 里，手机也能看到"
        );

        render(&mut app, 170, 40); // 按终端栏大小调整 PTY
        wait_until_the_shell_answers(&mut app);
        for ch in "echo RD_$((20+22))\r".chars() {
            app.on_key(if ch == '\r' {
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
            } else {
                key(ch)
            });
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

    /// 程序不读输入（raw 模式下前台跑 sleep）、队列满之后：页脚持续提示，Ctrl-C 清行后提示消失。
    /// 这里只验证 TUI **显示**的部分；“回车确实没有到达程序”由 `rd-host` 的 `session_lifecycle` 用文件落点证明。
    #[cfg(unix)]
    #[test]
    fn refused_input_is_called_out_in_the_footer_and_cleared_by_ctrl_c() {
        use_a_plain_shell();
        let root = tmp("refused");
        let mut app = app_in(tmp("cfg3"), vec![root.display().to_string()]);
        app.start(notify()).unwrap();
        if let Some(id) = app.terms.active_id() {
            let host = app.running.as_ref().unwrap().state.clone();
            app.terms.close(id, &host);
        }
        app.terms.tool = "shell".into();
        app.on_key(key('t'));
        let host = app.running.as_ref().unwrap().state.clone();
        let session = host
            .mgr
            .get(app.terms.active_id().expect("应当有活动会话"))
            .unwrap();
        render(&mut app, 170, 40);
        let before = render(&mut app, 170, 40);
        let refused_hint = |t: &str| t.contains("输入被拒绝过") || t.contains("input was refused");
        assert!(!refused_hint(&before), "没有拒绝过就不该有提示");
        wait_until_the_shell_answers(&mut app); // shell 真的在读键盘，下面的 stty / sleep 才会生效

        // 让 shell 停止读终端：先把终端设成 raw（否则内核会悄悄丢掉多余的字符，写入永远不会堵），
        // 再让前台跑一个不读输入的 sleep；字节堆满内核缓冲和宿主机的输入队列
        for ch in "stty raw -echo; sleep 4".chars() {
            app.on_key(key(ch));
        }
        app.on_key(enter());
        std::thread::sleep(Duration::from_millis(500));
        // 一次粘贴 200 KB：Linux 的 PTY 缓冲比 macOS 大得多，单字节敲几千次填不满；
        // 几次大块粘贴就能越过宿主机输入队列的字节上限（1 MiB）
        let big = "x".repeat(200_000);
        for _ in 0..20 {
            app.on_paste(&big);
            if session.input_refusal().is_some() {
                break;
            }
        }
        assert!(session.input_refusal().is_some(), "队列一直没有报满");
        let shown = render(&mut app, 170, 40);
        assert!(
            refused_hint(&shown) && shown.contains("Ctrl-C"),
            "页脚应当持续提示：{shown}"
        );

        // Enter 被拦下：提示还在
        app.on_key(enter());
        assert!(refused_hint(&render(&mut app, 170, 40)));
        assert!(session.input_refusal().is_some());

        // Ctrl-C 清行即视为处理：队列只剩零头空间时单个字节仍能入队（不必等 sleep 结束），入队成功就解除拒绝状态；
        // 队列还是满的就继续被拒绝，所以循环重试
        let mut cleared = false;
        for _ in 0..600 {
            app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
            if session.input_refusal().is_none() {
                cleared = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(cleared, "Ctrl-C 之后拒绝状态应当解除");
        assert!(!refused_hint(&render(&mut app, 170, 40)));
        app.stop();
    }

    /// 退出终端界面时界面不会再重绘，`stop` 要把告警作为返回值交出去，由 `main` 在退回主屏后打印。
    #[test]
    fn stopping_reports_unfinished_sessions_to_the_caller() {
        let app = app_in(tmp("leftover"), vec![]);
        assert!(app.leftover_warning(0).is_none());
        let w = app.leftover_warning(3).expect("有 3 个没能结束就要告警");
        assert!(w.contains('3'), "{w}");
        // 没有在运行的宿主机：什么也不报，也不把旧消息当告警
        let mut app = app;
        assert!(app.stop().is_none());
    }

    /// 退出时空闲检查与封闭创建入口是同一个原子动作。同一批事件里 `q` 之后的 `t`（新建会话）不能再建出会话
    /// （以前 `q` 只设了标志，`t` 照常创建，随后的收尾又把刚建的会话结束掉）；后台有在途创建时 `q` 要先确认。
    #[cfg(unix)]
    #[test]
    fn quitting_closes_the_door_so_the_next_key_in_the_same_batch_creates_nothing() {
        use_a_plain_shell();
        let mut app = app_in(tmp("quit-batch"), vec![]);
        app.start(notify()).unwrap();
        let host = app.running.as_ref().unwrap().state.clone();
        // 有在途创建：q 要弹确认，不能直接退出，也不能把创建入口关掉
        let permit = host.mgr.reserve(16).expect("许可");
        app.on_key(key('q'));
        assert!(
            !app.quit && matches!(app.popup, Some(Popup::ConfirmQuit)),
            "有在途创建时要先确认"
        );
        assert!(!host.mgr.is_closed());
        drop(permit);
        app.popup = None;
        // 空闲：q 直接退出，并且同一批里后面的 t 什么都创建不了
        app.on_key(key('q'));
        assert!(app.quit && host.mgr.is_closed());
        app.terms.tool = "shell".into();
        app.on_key(key('t'));
        assert!(
            host.mgr.list().is_empty(),
            "退出决定之后不能再创建会话：{:?}",
            host.mgr.list()
        );
        let (warning, _) = crate::finish(&mut app, Ok(()));
        assert!(warning.is_none());
    }

    /// 确认框还没画到屏幕上，用户看不到内容——同一批积压的按键（`q` 后面紧跟 `y`、敲 `query`、
    /// 粘贴、按住不放的重复）不能替他确认。画出来之后，按键才算数；“其他键取消”也要是真的。
    #[cfg(unix)]
    #[test]
    fn a_confirmation_that_was_never_drawn_ignores_the_keys_queued_behind_it() {
        use_a_plain_shell();
        let mut app = app_in(tmp("quit-undrawn"), vec![]);
        app.start(notify()).unwrap();
        let host = app.running.as_ref().unwrap().state.clone();
        let permit = host.mgr.reserve(16).expect("许可"); // 有在途创建：q 要先确认

        // 同一批 [q, y]：q 打开确认框，y 在框画出来之前到达
        app.on_key(key('q'));
        assert!(matches!(app.popup, Some(Popup::ConfirmQuit)));
        app.on_key(key('y'));
        assert!(
            !app.quit && matches!(app.popup, Some(Popup::ConfirmQuit)),
            "没画出来的确认框不接受 y"
        );
        // 敲 query：q 打开，u e r 不是取消键，y 确认——这批里 u e r y 全部作废
        for c in ['u', 'e', 'r', 'y'] {
            app.on_key(key(c));
        }
        assert!(!app.quit && matches!(app.popup, Some(Popup::ConfirmQuit)));
        // 画出来之后：按住不放的重复 y 不算确认
        render(&mut app, 100, 30);
        let mut repeat = key('y');
        repeat.kind = KeyEventKind::Repeat;
        app.on_key(repeat);
        assert!(!app.quit, "重复按键不能确认");
        // 提示写的是“其他键取消”：u 取消
        app.on_key(key('u'));
        assert!(app.popup.is_none() && !app.quit);
        render(&mut app, 100, 30); // 弹窗是被按键关掉的：之后的按键要等重画之后才算
                                   // 再来一次：画出来之后第一次按 y 才退出
        app.on_key(key('q'));
        render(&mut app, 100, 30);
        app.on_key(key('y'));
        assert!(app.quit);
        drop(permit);
        let _ = app.stop();
    }

    /// 新设备等宿主机确认时，TUI 要自己弹出确认框（以前只在状态页里显示一行字，没有任何按键能放行，
    /// 设备只能等 60 秒被拒）。确认框和别的确认框一样：画出来之前的按键不算；只有 y 放行，n / Esc 拒绝，其他键不动；
    /// 决定之后同一个请求不再弹出来。
    #[test]
    fn a_device_waiting_for_confirmation_pops_a_prompt_and_only_y_allows() {
        let mut app = app_in(tmp("confirm-device"), vec![]);
        app.start(notify()).unwrap();
        let host = app.running.as_ref().unwrap().state.clone();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let wait = |fp: &'static str| {
            let h = host.clone();
            rt.spawn(async move { h.wait_device_confirm(fp).await })
        };
        let until_pending = |some: bool| {
            let end = std::time::Instant::now() + Duration::from_secs(5);
            while host.status().pending_confirm.is_some() != some {
                assert!(std::time::Instant::now() < end, "等待确认请求状态超时");
                std::thread::sleep(Duration::from_millis(10));
            }
        };

        // 放行
        let first = wait("aaaa-bbbb");
        until_pending(true);
        app.poll_results();
        assert!(matches!(&app.popup, Some(Popup::ConfirmDevice(fp)) if fp == "aaaa-bbbb"));
        app.on_key(key('y')); // 还没画出来：不算
        assert!(
            matches!(app.popup, Some(Popup::ConfirmDevice(_))),
            "没画出来的确认框不接受 y"
        );
        let shown = render(&mut app, 100, 30);
        assert!(shown.contains("aaaa-bbbb"), "确认框要显示设备指纹：{shown}");
        app.on_key(key('x'));
        assert!(
            matches!(app.popup, Some(Popup::ConfirmDevice(_))),
            "其他键不动确认框"
        );
        app.on_key(key('y'));
        assert!(app.popup.is_none());
        assert!(rt.block_on(first).unwrap(), "y 应放行");
        until_pending(false);
        app.poll_results();
        assert!(app.popup.is_none(), "已决定的请求不再弹出");

        // 拒绝（Esc）
        let second = wait("cccc-dddd");
        until_pending(true);
        app.poll_results();
        render(&mut app, 100, 30);
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.popup.is_none());
        assert!(!rt.block_on(second).unwrap(), "Esc 应拒绝");
        until_pending(false);

        // 请求在界面决定之前就没了（别处放行或超时）：确认框跟着收起
        let third = wait("eeee-ffff");
        until_pending(true);
        app.poll_results();
        assert!(matches!(app.popup, Some(Popup::ConfirmDevice(_))));
        host.confirm_device("eeee-ffff", true);
        assert!(rt.block_on(third).unwrap());
        until_pending(false);
        app.poll_results();
        assert!(app.popup.is_none(), "请求没了确认框也要收起");
        let _ = app.stop();
    }

    /// 关闭有未保存修改的项目，丢稿提示还没画出来时，同批的第二个 `d`（或按键重复）不能放弃修改。
    #[test]
    fn closing_a_dirty_project_needs_a_drawn_prompt_and_one_real_keypress() {
        let base = tmp("dirty-undrawn");
        let p = base.join("one");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("a.txt"), "one\n").unwrap();
        let mut app = app_in(tmp("cfg-dirty"), vec![]);
        app.wb.open_dir(&p).unwrap();
        app.wb.open_file("a.txt");
        app.wb.begin_edit().unwrap();
        app.wb.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "changed\n".into();
        app.on_key(key('p'));
        app.on_key(key('d'));
        assert!(matches!(app.popup, Some(Popup::ConfirmCloseProject { .. })));
        app.on_key(key('y')); // 同一批里的第二个按键
        assert!(
            matches!(app.popup, Some(Popup::ConfirmCloseProject { .. }))
                && app.wb.projects().len() == 1,
            "提示没画出来，不能放弃修改"
        );
        render(&mut app, 100, 30);
        let mut repeat = key('y');
        repeat.kind = KeyEventKind::Repeat;
        app.on_key(repeat);
        assert_eq!(app.wb.projects().len(), 1, "按键重复不能放弃修改");
        // 长按 `d` 打开确认：普通终端里重复的 `d` 和第一次一模一样，它不能同时是放弃键
        app.on_key(key('d'));
        assert!(
            matches!(app.popup, Some(Popup::ConfirmCloseProject { .. }))
                && app.wb.projects().len() == 1,
            "重复的 d 不能放弃修改"
        );
        app.on_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
        assert_eq!(app.wb.projects().len(), 1, "Ctrl-Y 不是确认");
        app.on_key(key('y'));
        assert!(
            app.wb.projects().is_empty(),
            "看到提示之后的一次真实按键才放弃"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    /// 接管确认框里写着“会丢掉进行中的工作”之类的风险，还没画出来时同批的 `Enter、y` 不能接管。
    #[cfg(unix)]
    #[test]
    fn a_takeover_prompt_that_was_never_drawn_cannot_be_confirmed_by_the_same_batch() {
        use rd_core::proto::{ExternalInfo, ExternalStatus};
        let mut app = app_in(tmp("take-undrawn"), vec![]);
        app.start(notify()).unwrap();
        app.terms.inject_externals(vec![ExternalInfo {
            pid: 2_000_009,
            started: 1,
            tool: "claude".into(),
            cwd: "/x".into(),
            session_id: Some("aaaaaaaa-1111".into()),
            confirmed: true,
            status: ExternalStatus::Busy,
            tty: "ttys9".into(),
        }]);
        app.focus = Pane::Terminal;
        app.on_key(key('E'));
        app.on_key(enter());
        assert!(matches!(app.popup, Some(Popup::ConfirmTakeover(_))));
        app.on_key(key('y')); // 同一批里的 y：风险提示还没画出来
        assert!(
            matches!(app.popup, Some(Popup::ConfirmTakeover(_))) && app.terms.taking.is_none(),
            "没画出来的接管确认不能被同批的 y 确认"
        );
        render(&mut app, 170, 40);
        app.on_key(key('y'));
        assert!(
            app.popup.is_none() && app.terms.taking.is_some(),
            "画出来之后 y 正常接管"
        );
        let _ = app.stop();
    }

    fn risky_takeover() -> rd_core::proto::ExternalInfo {
        use rd_core::proto::ExternalStatus;
        rd_core::proto::ExternalInfo {
            pid: 2_000_011,
            started: 1,
            tool: "codex".into(),
            cwd: "/Users/someone/projects/a-very-long-directory-name/with/many/nested/components/and-more".into(),
            session_id: Some("0123abcd-4567-89ef-0123-456789abcdef".into()),
            confirmed: false,
            status: ExternalStatus::Busy,
            tty: "ttys011".into(),
        }
    }

    /// 确认键在框完整画出来**之前**就已经进了队列（哪怕下一批才被处理），用户当时看不到内容，不能确认；
    /// 画出来**之后**才采集到的按键才算数。
    #[cfg(unix)]
    #[test]
    fn a_key_captured_before_the_prompt_was_drawn_cannot_confirm_even_in_a_later_batch() {
        use_a_plain_shell();
        let mut app = app_in(tmp("stamp"), vec![]);
        app.start(notify()).unwrap();
        let host = app.running.as_ref().unwrap().state.clone();
        let permit = host.mgr.reserve(16).expect("许可");
        let press = |c| key(c);
        // t0：采集 q（此时 0 帧已显示）并处理，创建确认框；t3：用户按了 y，读线程也在这时采集（仍是 0 帧）
        app.on_key_at(press('q'), 0);
        assert!(matches!(app.popup, Some(Popup::ConfirmQuit)));
        // t4：确认框画出来、刷新到终端；t5：下一批才处理那个旧的 y
        render(&mut app, 100, 30);
        app.on_key_at(press('y'), 0);
        assert!(
            !app.quit && matches!(app.popup, Some(Popup::ConfirmQuit)),
            "框画出来之前采集的 y 不能确认"
        );
        // 画出来之后用户看着它按的 y 才算
        let shown = app.frames.load(std::sync::atomic::Ordering::SeqCst);
        app.on_key_at(press('y'), shown);
        assert!(app.quit);
        drop(permit);
        let _ = app.stop();
    }

    /// 窄终端里弹窗不能崩（以前 `clamp(30, 宽)` 在宽小于 30 时 panic，捕获后收尾把所有会话都结束了），
    /// 内容被挤掉（高度不够，或者长目录、完整 UUID 换行之后）时不能确认；放大之后可以。Esc 随时可以取消。
    #[cfg(unix)]
    #[test]
    fn a_prompt_that_does_not_fit_neither_crashes_nor_can_be_confirmed() {
        use_a_plain_shell();
        let mut app = app_in(tmp("tiny"), vec![]);
        app.start(notify()).unwrap();
        let host = app.running.as_ref().unwrap().state.clone();
        let permit = host.mgr.reserve(16).expect("许可");

        // 退出确认：20 列的终端也只是画不全，不 panic
        app.on_key(key('q'));
        for (w, h) in [(20, 6), (10, 3), (1, 1)] {
            render(&mut app, w, h);
            assert!(app.confirm_frame.is_none(), "{w}x{h} 放不下，不能确认");
            app.on_key(key('y'));
            assert!(!app.quit, "{w}x{h}：看不全的确认框不能确认");
        }
        render(&mut app, 100, 30);
        assert!(app.confirm_frame.is_some(), "放大之后完整显示");
        // 又缩小：重新不可确认
        render(&mut app, 20, 6);
        assert!(app.confirm_frame.is_none());
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.popup.is_none() && !app.quit, "Esc 随时可以取消");
        drop(permit);

        // 接管确认：长目录 + 完整 UUID + 风险提示，在 40×10 里换行之后放不下——高度只按行数算会误判成放得下
        app.popup = Some(Popup::ConfirmTakeover(risky_takeover()));
        render(&mut app, 40, 10);
        assert!(
            app.confirm_frame.is_none(),
            "换行之后放不下的接管确认不能确认"
        );
        render(&mut app, 100, 30);
        assert!(app.confirm_frame.is_some(), "宽敞的终端里完整显示");
        let s = render(&mut app, 100, 30);
        assert!(
            s.contains("0123abcd-4567-89ef-0123-456789abcdef") && s.contains("not carried over"),
            "风险与完整对象都显示出来\n{s}"
        );
        let _ = app.stop();
    }

    /// 用真实按键进入编辑：打开两个项目、在第一个项目里打开文件、`e` 进入编辑、敲字。
    /// 注意不直接改 `EditState.text`——真实键盘输入走的是 TUI 自己的编辑缓冲，两份内容的同步正是 R26-05 的缺陷所在。
    fn editing_with_real_keys(tag: &str) -> (App, PathBuf, PathBuf, PathBuf) {
        let base = tmp(tag);
        let (p1, p2) = (base.join("one"), base.join("two"));
        std::fs::create_dir_all(&p1).unwrap();
        std::fs::create_dir_all(&p2).unwrap();
        std::fs::write(p1.join("a.txt"), "hello\n").unwrap();
        let mut app = app_in(tmp(&format!("cfg-{tag}")), vec![]);
        app.wb.open_dir(&p2).unwrap();
        app.wb.open_dir(&p1).unwrap(); // 当前项目是 one，two 是另一个干净项目
        app.wb.open_file("a.txt");
        app.focus = Pane::Viewer;
        app.on_key(key('e'));
        assert!(app.editor.is_some(), "e 进入编辑");
        app.on_key(key('X'));
        assert!(app.editor.as_ref().unwrap().dirty);
        (app, base, p1, p2)
    }

    /// 键盘输入和粘贴只改了 TUI 自己的编辑缓冲，工作台的编辑状态没跟着变——
    /// 保存、脏项目判断、远程关闭的保护都看不到这些改动。
    #[test]
    fn typing_and_pasting_are_visible_to_the_workbench_as_unsaved_changes() {
        let (mut app, base, ..) = editing_with_real_keys("sync-real");
        let id = app.wb.active_project_id().unwrap().to_string();
        assert!(
            app.wb.project_has_unsaved(&id),
            "敲字之后工作台必须认为有未保存的修改"
        );
        app.wb.tick();
        assert!(
            app.wb.registry().try_remove(&id).is_err(),
            "远程客户端不能关掉这个有未保存修改的项目"
        );
        // 粘贴同样
        app.on_paste("pasted");
        assert!(
            app.wb
                .active_tab()
                .unwrap()
                .edit
                .as_ref()
                .unwrap()
                .text
                .contains("pasted"),
            "粘贴的内容进入工作台的编辑状态"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    /// 重新打开当前目录会清掉编辑缓冲——刚敲的字没保存、没确认就没了。有未保存修改时打开目录要被拦下。
    #[test]
    fn reopening_a_folder_does_not_throw_away_unsaved_typing() {
        let (mut app, base, p1, _p2) = editing_with_real_keys("reopen");
        app.on_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL));
        app.on_key(key('p'));
        app.on_key(key('a'));
        assert!(matches!(app.popup, Some(Popup::BrowseProject(_))));
        render(&mut app, 100, 30);
        app.on_key(enter()); // 选中当前目录（默认就是当前项目）
        assert!(
            app.editor.as_ref().is_some_and(|e| e.dirty),
            "未保存的编辑缓冲还在"
        );
        assert!(app.editor.as_ref().unwrap().to_text().contains('X'));
        assert_eq!(app.wb.project_dir(), Some(p1.canonicalize().unwrap()));
        assert!(
            app.message
                .as_deref()
                .is_some_and(|m| m.contains("Unsaved") || m.contains("未保存")),
            "{:?}",
            app.message
        );
        let _ = std::fs::remove_dir_all(base);
    }

    /// 只想关掉另一个干净的项目，不能把当前项目里没保存的修改一起丢掉。
    #[test]
    fn closing_another_clean_project_keeps_the_unsaved_edit_in_this_one() {
        let (mut app, base, p1, p2) = editing_with_real_keys("close-other");
        let a_id = app.wb.active_project_id().unwrap().to_string();
        app.on_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL));
        app.on_key(key('p'));
        // 选中另一个项目（two）并关闭
        let idx = app
            .wb
            .projects()
            .iter()
            .position(|p| {
                std::path::Path::new(&p.dir()).canonicalize().ok() == p2.canonicalize().ok()
            })
            .expect("two 在列表里");
        for _ in 0..app.wb.projects().len() {
            app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        }
        for _ in 0..idx {
            app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        app.on_key(key('d'));
        assert_eq!(app.wb.projects().len(), 1, "two 已关闭");
        assert_eq!(app.wb.active_project_id(), Some(a_id.as_str()));
        assert_eq!(app.wb.project_dir(), Some(p1.canonicalize().unwrap()));
        assert!(
            app.editor
                .as_ref()
                .is_some_and(|e| e.dirty && e.to_text().contains('X')),
            "当前项目的未保存修改还在"
        );
        assert!(app.wb.project_has_unsaved(&a_id));
        let _ = std::fs::remove_dir_all(base);
    }

    /// 编辑缓冲只属于它开始编辑的那个项目的那个文件。工作区在别处被换掉（这里用直接切换项目模拟）之后，
    /// 旧缓冲里的内容不能写进现在恰好也叫 a.txt 的另一个项目的文件。
    #[test]
    fn an_edit_buffer_never_writes_into_another_projects_file() {
        let (mut app, base, _p1, p2) = editing_with_real_keys("bound");
        std::fs::write(p2.join("a.txt"), "other\n").unwrap();
        let two = app
            .wb
            .projects()
            .iter()
            .position(|p| {
                std::path::Path::new(&p.dir()).canonicalize().ok() == p2.canonicalize().ok()
            })
            .unwrap();
        app.wb.select(Some(two)); // 工作台切到另一个项目，旧编辑缓冲还留在界面上
        app.wb.open_file("a.txt");
        app.wb.begin_edit().unwrap();
        let before = app
            .wb
            .active_tab()
            .unwrap()
            .edit
            .as_ref()
            .unwrap()
            .text
            .clone();
        assert_eq!(before, "other\n");
        app.on_key(key('Y')); // 旧缓冲里继续敲字
        assert_eq!(
            app.wb.active_tab().unwrap().edit.as_ref().unwrap().text,
            before,
            "旧缓冲的内容不能写进另一个项目的文件"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    /// 推送确认框“正在检查”（Loading）阶段画出来之后，计划才算出来（Ready）；
    /// 在 Loading 画面下采集的 `y`/Enter 用户没看到计划内容，不能执行推送。完整画出计划之后新采集的才算。
    #[test]
    fn a_push_key_captured_while_the_plan_was_still_loading_pushes_nothing() {
        let root = tmp("push-load");
        let (remote, repo) = (root.join("remote.git"), root.join("demo"));
        std::fs::create_dir_all(&remote).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let git = |dir: &std::path::Path, args: &[&str]| {
            let o = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(
                o.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        git(&remote, &["init", "-q", "--bare", "-b", "main"]);
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "t"]);
        git(&repo, &["config", "user.email", "t@t"]);
        git(&repo, &["remote", "add", "origin", "../remote.git"]);
        std::fs::write(repo.join("a.txt"), "old\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        git(&repo, &["push", "-q", "-u", "origin", "main"]);
        std::fs::write(repo.join("a.txt"), "new\n").unwrap();
        git(&repo, &["commit", "-qam", "second"]);

        let mut app = app_in(tmp("cfg-push-load"), vec![root.display().to_string()]);
        app.focus = Pane::Explorer;
        pump(&mut app, |a, s| {
            a.wb.selected().is_some() && s.contains("a.txt")
        });
        app.on_key(key('g')); // 源代码管理
        pump(&mut app, |_, s| {
            s.contains("Changes") || s.contains("Source")
        });
        // 推送确认框先画出“还没有计划”的样子（不依赖后台计算的快慢：计划要等下面的请求才开始算）；
        // 用户在这一帧之后按了 y，读线程采集到
        app.open_scoped(Popup::Push);
        render(&mut app, 100, 30);
        assert!(
            app.confirm_frame.is_some(),
            "没有计划的确认框本身是完整画出来的"
        );
        let captured = app.frames.load(std::sync::atomic::Ordering::SeqCst);
        // 计划随后算出来、画出来（用户第一次看到“要推送什么”）
        app.wb.request_push_plan();
        let s = pump(&mut app, |_, s| {
            s.contains("Confirm push") && s.contains("second")
        });
        assert!(s.contains("1 commit"), "{s}");
        // 下一批才消费那个旧的 y：没有推送
        app.on_key_at(key('y'), captured);
        assert!(
            matches!(app.popup, Some(Popup::Push)),
            "计划显示之前采集的 y 不能确认推送"
        );
        assert_eq!(
            git(&remote, &["log", "-1", "--format=%s", "main"]),
            "init",
            "远端没变"
        );
        // 看着计划按下的 y：恰好推送一次
        let shown = app.frames.load(std::sync::atomic::Ordering::SeqCst);
        app.on_key_at(key('y'), shown);
        pump(&mut app, |a, _| {
            a.wb.busy_op().is_none()
                && git(&remote, &["log", "-1", "--format=%s", "main"]) == "second"
        });
        let _ = std::fs::remove_dir_all(root);
    }

    /// 缩小终端的 Resize 与确认键在同一批里：Resize 要立即撤销确认资格，不能沿用缩小之前的；
    /// 窄到正文放不下关键内容（含双宽的中文）时同样不能确认。
    #[cfg(unix)]
    #[test]
    fn a_resize_in_the_same_batch_revokes_the_confirmation_and_a_sliver_of_a_popup_cannot_confirm()
    {
        use_a_plain_shell();
        let mut app = app_in(tmp("resize-batch"), vec![]);
        app.start(notify()).unwrap();
        let host = app.running.as_ref().unwrap().state.clone();
        let permit = host.mgr.reserve(16).expect("许可");
        app.on_key(key('q'));
        render(&mut app, 100, 30);
        assert!(app.confirm_frame.is_some());
        // 同一批：缩小终端的 Resize，然后 y（读线程采集时已显示的帧数没变）
        let shown = app.frames.load(std::sync::atomic::Ordering::SeqCst);
        app.on_resize();
        app.on_key_at(key('y'), shown);
        assert!(!app.quit, "Resize 之后、重新画出来之前，旧资格不能用");
        // 重新画出来之后看着按的才算
        render(&mut app, 100, 30);
        let shown = app.frames.load(std::sync::atomic::Ordering::SeqCst);
        app.on_key_at(key('y'), shown - 1); // 缩小期间采集的
        assert!(!app.quit);
        app.on_key_at(key('y'), shown);
        assert!(app.quit);
        drop(permit);
        let _ = app.stop();

        // 极窄：宽 2 / 3 / 9，高度再高，正文也放不下确认内容（英文与中文界面）
        for cjk in [false, true] {
            let mut app = app_in(tmp("sliver"), vec![]);
            app.cjk = cjk;
            app.popup = Some(Popup::ConfirmQuit);
            for w in [1u16, 2, 3, 9] {
                render(&mut app, w, 300);
                assert!(app.confirm_frame.is_none(), "宽 {w}（cjk={cjk}）不能确认");
            }
            render(&mut app, 60, 30);
            assert!(app.confirm_frame.is_some(), "够宽之后可以确认（cjk={cjk}）");
        }
    }

    /// 远程关掉一个“正在编辑、但还没改”的项目：以前允许（它没有脏稿），工作台清掉工作区，
    /// TUI 的编辑缓冲却还留着，继续接收输入；之后选另一个项目“保存并关闭”，这份缓冲被当成那个项目的修改，静默丢掉。
    /// 现在：正在编辑的项目（哪怕没改）远程关不掉；绕过保护被别处移除时，干净的旧缓冲随之退出；
    /// 缓冲属于哪个项目就只算那个项目的脏稿；保存不会写进别的文件。
    #[test]
    fn an_open_editor_keeps_its_project_from_being_closed_remotely_and_never_leaks_into_another() {
        let (mut app, base, _p1, p2) = editing_with_real_keys("orphan");
        let a_id = app.wb.active_project_id().unwrap().to_string();
        app.on_key(ctrl('s')); // 存盘：缓冲干净，编辑器仍开着
        assert!(app.editor.as_ref().is_some_and(|e| !e.dirty));
        app.wb.tick();
        assert!(
            app.wb.registry().try_remove(&a_id).is_err(),
            "正在编辑的项目（哪怕没改）不能被远程关掉"
        );

        // 保护被绕过（别处直接移除）：工作台切回另一个项目，这份干净的旧缓冲必须随之退出，不能继续接收输入
        app.wb.registry().remove(&a_id);
        app.wb.tick();
        app.validate_editor();
        assert!(app.editor.is_none(), "所属项目没了，干净的旧缓冲退出");
        app.focus = Pane::Viewer;
        app.on_key(key('Z'));
        assert!(
            app.editor.is_none()
                && !app
                    .wb
                    .project_has_unsaved(app.wb.active_project_id().unwrap_or("")),
            "之后的按键不会变成某个项目的脏稿"
        );

        // 缓冲还没退出的那一刻（脏稿、所属项目不是当前项目）：只算它自己的项目，保存也不会写进当前项目的文件
        let (mut app, base2, _p1, p2b) = editing_with_real_keys("orphan2");
        std::fs::write(p2b.join("a.txt"), "other\n").unwrap();
        let a_id = app.wb.active_project_id().unwrap().to_string();
        let two = app
            .wb
            .projects()
            .iter()
            .position(|p| {
                std::path::Path::new(&p.dir()).canonicalize().ok() == p2b.canonicalize().ok()
            })
            .unwrap();
        app.wb.select(Some(two));
        let b_id = app.wb.active_project_id().unwrap().to_string();
        assert!(
            !app.project_dirty(&b_id),
            "旧缓冲的脏稿不能算到当前项目头上"
        );
        assert!(app.project_dirty(&a_id), "它属于第一个项目");
        app.on_key(ctrl('s'));
        assert_eq!(
            std::fs::read_to_string(p2b.join("a.txt")).unwrap(),
            "other\n",
            "保存不能写进当前项目的文件"
        );
        assert!(
            app.message
                .as_deref()
                .is_some_and(|m| m.contains("不能保存") || m.contains("cannot save")),
            "要告诉用户为什么没保存：{:?}",
            app.message
        );
        let _ = (
            p2,
            std::fs::remove_dir_all(base),
            std::fs::remove_dir_all(base2),
        );
    }

    /// 缓冲成了孤儿（所属项目被别处关掉）后，弹窗里的“放弃 / 覆盖 / 重载”不能落到当前标签的别的文件上。
    #[test]
    fn popups_raised_by_an_orphaned_edit_never_act_on_the_file_now_in_front() {
        // 当前标签：另一个项目里的同名文件，有它自己未保存的修改
        let setup = |tag: &str| {
            let (mut app, base, _p1, p2) = editing_with_real_keys(tag);
            std::fs::write(p2.join("a.txt"), "other\n").unwrap();
            let two = app
                .wb
                .projects()
                .iter()
                .position(|p| {
                    std::path::Path::new(&p.dir()).canonicalize().ok() == p2.canonicalize().ok()
                })
                .unwrap();
            app.wb.select(Some(two));
            app.wb.open_file("a.txt");
            app.wb.begin_edit().expect("进入编辑");
            app.wb.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "p2-edit\n".into();
            assert!(app.editor.as_ref().is_some_and(|e| e.dirty), "旧缓冲还在");
            (app, base, p2)
        };
        let p2_edit = |app: &App| {
            app.wb
                .active_tab()
                .and_then(|t| t.edit.as_ref())
                .map(|e| e.text.clone())
        };

        // 放弃：只丢孤儿缓冲，另一个项目的未保存修改还在
        let (mut app, base, _p2) = setup("orphan-discard");
        app.popup = Some(Popup::ConfirmDiscard);
        render(&mut app, 100, 30);
        app.on_key(key('y'));
        assert!(app.editor.is_none(), "孤儿缓冲被放弃");
        assert_eq!(
            p2_edit(&app).as_deref(),
            Some("p2-edit\n"),
            "不能顺带丢掉当前项目文件的未保存修改"
        );

        // 覆盖：不能把当前项目的文件写掉
        let (mut app, base2, p2) = setup("orphan-overwrite");
        app.popup = Some(Popup::Conflict);
        render(&mut app, 100, 30);
        app.on_key(key('o'));
        assert_eq!(
            std::fs::read_to_string(p2.join("a.txt")).unwrap(),
            "other\n",
            "覆盖落到了别的文件上"
        );
        assert!(
            app.message
                .as_deref()
                .is_some_and(|m| m.contains("没有覆盖") || m.contains("nothing was overwritten")),
            "{:?}",
            app.message
        );

        // 重新载入：同样只放弃孤儿缓冲
        let (mut app, base3, _p2) = setup("orphan-reload");
        app.popup = Some(Popup::Conflict);
        render(&mut app, 100, 30);
        app.on_key(key('r'));
        assert!(app.editor.is_none());
        assert_eq!(
            p2_edit(&app).as_deref(),
            Some("p2-edit\n"),
            "重新载入丢掉了别的文件的修改"
        );

        // 对照：缓冲就属于当前标签时，放弃照常生效
        let (mut app, base4, ..) = editing_with_real_keys("owner-discard");
        app.popup = Some(Popup::ConfirmDiscard);
        render(&mut app, 100, 30);
        app.on_key(key('y'));
        assert!(app.editor.is_none());
        assert!(
            !app.wb
                .project_has_unsaved(app.wb.active_project_id().unwrap()),
            "自己的修改被放弃"
        );
        for b in [base, base2, base3, base4] {
            let _ = std::fs::remove_dir_all(b);
        }
    }

    /// 用普通终端解出来的前缀（Ctrl-5）走一遍：编辑时前缀 + `1` 切到文件栏，而不是把 `5` `1` 当正文敲进去。
    #[test]
    fn the_prefix_as_a_plain_terminal_delivers_it_switches_panes_instead_of_typing() {
        let (mut app, base, ..) = editing_with_real_keys("decoded-prefix");
        let typed = app.editor.as_ref().unwrap().to_text();
        app.on_key(KeyEvent::new(KeyCode::Char('5'), KeyModifiers::CONTROL));
        app.on_key(key('1'));
        assert_eq!(app.focus, Pane::Explorer, "前缀之后的 1 要执行命令");
        assert_eq!(
            app.editor.as_ref().unwrap().to_text(),
            typed,
            "前缀和命令键不能变成正文"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    /// 弹窗因项目变化关掉的那一刻，用户按的键是给它的，不能落到背后的普通命令上。
    /// 以前项目列表里的 `x`（关项目）在列表失效后变成普通命令 `x`：结束当前终端会话。
    #[cfg(unix)]
    #[test]
    fn a_key_meant_for_a_popup_that_just_closed_never_reaches_the_commands_behind_it() {
        use_a_plain_shell();
        let base = tmp("popup-stale-key");
        let (p1, p2) = (base.join("one"), base.join("two"));
        for d in [&p1, &p2] {
            std::fs::create_dir_all(d.join(".git")).unwrap();
        }
        let mut app = app_in(tmp("cfg-popup-stale-key"), vec![]);
        app.wb.open_dir(&p2).unwrap();
        app.wb.open_dir(&p1).unwrap();
        app.start(notify()).unwrap();
        pump(&mut app, |a, _| a.wb.selected().is_some());
        app.terms.tool = "shell".into();
        app.on_key(key('t'));
        let sid = app.terms.active_id().expect("有一个真实的活动会话");
        let host = app.running.as_ref().unwrap().state.clone();
        app.focus = Pane::Explorer;
        // 项目列表开着，手机把当前项目关了，然后用户按 x
        app.on_key(key('p'));
        assert!(matches!(app.popup, Some(Popup::Projects(_))));
        let active = app.wb.active_project_id().unwrap().to_string();
        app.wb.registry().remove(&active);
        app.wb.tick();
        app.on_key(key('x'));
        assert!(app.popup.is_none(), "失效的弹窗要关掉");
        assert!(
            app.message
                .as_deref()
                .is_some_and(|m| m.contains("项目已变化") || m.contains("project changed")),
            "{:?}",
            app.message
        );
        assert_eq!(
            app.terms.active_id(),
            Some(sid),
            "按键不能落到普通命令 x 上结束会话"
        );
        assert!(
            host.mgr.get(sid).is_some_and(|s| !s.is_settled()),
            "会话必须还活着"
        );
        // 粘贴同理：不能进编辑器 / 终端
        app.open_scoped(Popup::Commit("m".into()));
        let other = app.wb.active_project_id().unwrap().to_string();
        app.wb.registry().remove(&other);
        app.wb.tick();
        app.on_paste("pasted");
        assert!(app.popup.is_none());
        let _ = app.stop();
        let _ = std::fs::remove_dir_all(base);
    }

    /// 生产主循环里，弹窗是事件循环（`wb.tick()` 之后）主动关掉的，之前用户盯着弹窗按下的键随后才被消费。
    /// 只在 `on_key` 里校验的测试走不到这条路。
    #[cfg(unix)]
    #[test]
    fn a_key_captured_before_the_event_loop_closed_the_popup_is_dropped() {
        use_a_plain_shell();
        let base = tmp("popup-stale-loop");
        let (p1, p2) = (base.join("one"), base.join("two"));
        for d in [&p1, &p2] {
            std::fs::create_dir_all(d.join(".git")).unwrap();
        }
        let mut app = app_in(tmp("cfg-popup-stale-loop"), vec![]);
        app.wb.open_dir(&p2).unwrap();
        app.wb.open_dir(&p1).unwrap();
        app.start(notify()).unwrap();
        pump(&mut app, |a, _| a.wb.selected().is_some());
        app.terms.tool = "shell".into();
        app.on_key(key('t'));
        let sid = app.terms.active_id().expect("真实的活动会话");
        let host = app.running.as_ref().unwrap().state.clone();
        app.focus = Pane::Explorer;
        app.on_key(key('p'));
        render(&mut app, 170, 40);
        let shown = app.frames.load(std::sync::atomic::Ordering::SeqCst); // 用户看着项目列表时已显示的帧数
                                                                          // 事件循环：别处关了项目 → tick → 主动校验、关掉弹窗 → 重画
        let active = app.wb.active_project_id().unwrap().to_string();
        app.wb.registry().remove(&active);
        app.wb.tick();
        assert!(app.validate_popup(), "事件循环里校验关掉了项目列表");
        render(&mut app, 170, 40);
        // 用户在旧画面上按的 x 这时才被消费（采集值是旧的）：不能变成普通命令 x
        app.on_key_at(key('x'), shown);
        assert_eq!(app.terms.active_id(), Some(sid), "旧按键落到了普通命令上");
        assert!(
            host.mgr.get(sid).is_some_and(|s| !s.is_settled()),
            "会话必须还活着"
        );
        // 对照：看到新画面之后按的键照常工作
        let now = app.frames.load(std::sync::atomic::Ordering::SeqCst);
        app.on_key_at(key('s'), now);
        assert!(
            matches!(app.popup, Some(Popup::Status)),
            "新画面之后的键要生效"
        );
        let _ = app.stop();
        let _ = std::fs::remove_dir_all(base);
    }

    /// R31-10 / R31-11：弹窗被事件循环主动关掉之前采集的粘贴和鼠标也要丢弃；项目列表里不再用 `x` 关项目（它是“结束当前会话”）。
    #[cfg(unix)]
    #[test]
    fn stale_paste_and_mouse_are_dropped_and_x_in_the_project_list_closes_nothing() {
        use_a_plain_shell();
        // 真实接收端：终端里的 `cat` 把收到的字节写进文件
        let base = tmp("stale-paste");
        let (p1, p2) = (base.join("one"), base.join("two"));
        for d in [&p1, &p2] {
            std::fs::create_dir_all(d.join(".git")).unwrap();
        }
        let out = base.join("received.txt");
        let mut app = app_in(tmp("cfg-stale-paste"), vec![]);
        app.wb.open_dir(&p2).unwrap();
        app.wb.open_dir(&p1).unwrap();
        app.start(notify()).unwrap();
        pump(&mut app, |a, _| a.wb.selected().is_some());
        app.terms.tool = "shell".into();
        app.on_key(key('t'));
        render(&mut app, 170, 40);
        wait_until_the_shell_answers(&mut app);
        for c in format!("cat > {}", out.display()).chars() {
            app.on_key(key(c));
        }
        app.on_key(enter());
        std::thread::sleep(Duration::from_millis(300));
        app.focus = Pane::Terminal;
        app.open_scoped(Popup::Projects(0));
        render(&mut app, 170, 40);
        let shown = app.frames.load(std::sync::atomic::Ordering::SeqCst);
        let active = app.wb.active_project_id().unwrap().to_string();
        app.wb.registry().remove(&active);
        app.wb.tick();
        assert!(app.validate_popup(), "事件循环里校验关掉了弹窗");
        render(&mut app, 170, 40);
        app.on_paste_at("STALE\n", shown); // 用户盯着旧弹窗时采集的粘贴
        std::thread::sleep(Duration::from_millis(400));
        assert!(
            !std::fs::read_to_string(&out)
                .unwrap_or_default()
                .contains("STALE"),
            "旧粘贴落到了终端里"
        );
        // 对照：新画面之后的粘贴照常送达（否则上面的“没到”证明不了什么）
        let now = app.frames.load(std::sync::atomic::Ordering::SeqCst);
        app.on_paste_at("FRESH\n", now);
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < end
            && !std::fs::read_to_string(&out)
                .unwrap_or_default()
                .contains("FRESH")
        {
            render(&mut app, 170, 40);
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            std::fs::read_to_string(&out)
                .unwrap_or_default()
                .contains("FRESH"),
            "对照失败：新粘贴没有送达"
        );
        let _ = app.stop();
        let _ = std::fs::remove_dir_all(base);

        // 项目列表里的 x 什么都不关
        let base = tmp("x-in-projects");
        let (p1, p2) = (base.join("one"), base.join("two"));
        for d in [&p1, &p2] {
            std::fs::create_dir_all(d.join(".git")).unwrap();
        }
        let mut app = app_in(tmp("cfg-x-in-projects"), vec![]);
        app.wb.open_dir(&p2).unwrap();
        app.wb.open_dir(&p1).unwrap();
        app.on_key(key('p'));
        render(&mut app, 100, 30);
        app.on_key(key('x'));
        assert_eq!(app.wb.projects().len(), 2, "x 不再关闭项目");
        assert!(matches!(app.popup, Some(Popup::Projects(_))));
        app.on_key(key('d'));
        assert_eq!(app.wb.projects().len(), 1, "对照：d 仍然关闭项目");
        let _ = std::fs::remove_dir_all(base);
    }

    /// 普通终端里第二个前缀被解成 Ctrl-5：连按两次要把一个真正的 0x1d 发给程序。真实 shell：`cat` 把收到的写进文件。
    #[cfg(unix)]
    #[test]
    fn two_prefixes_as_a_plain_terminal_delivers_them_send_one_raw_control_byte() {
        use_a_plain_shell();
        let root = tmp("double-prefix");
        std::fs::create_dir(root.join(".git")).unwrap();
        let out = root.join("received.bin");
        let mut app = app_in(tmp("cfg-double-prefix"), vec![root.display().to_string()]);
        app.start(notify()).unwrap();
        pump(&mut app, |a, _| a.wb.selected().is_some());
        app.terms.tool = "shell".into();
        app.on_key(key('t'));
        render(&mut app, 170, 40);
        wait_until_the_shell_answers(&mut app);
        app.focus = Pane::Terminal;
        for c in format!("cat > {}", out.display()).chars() {
            app.on_key(key(c));
        }
        app.on_key(enter());
        std::thread::sleep(Duration::from_millis(300));
        // 普通终端里 0x1d 解成 Ctrl-5：连按两次
        app.on_key(KeyEvent::new(KeyCode::Char('5'), KeyModifiers::CONTROL));
        app.on_key(KeyEvent::new(KeyCode::Char('5'), KeyModifiers::CONTROL));
        app.on_key(enter());
        app.on_key(ctrl('d'));
        let end = std::time::Instant::now() + Duration::from_secs(5);
        let mut got = vec![];
        while std::time::Instant::now() < end {
            render(&mut app, 170, 40);
            got = std::fs::read(&out).unwrap_or_default();
            if got.contains(&0x1d) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(got.contains(&0x1d), "两个前缀没有发出一个 0x1d：{got:?}");
        assert_eq!(got.iter().filter(|b| **b == 0x1d).count(), 1, "恰好一个");
        let _ = app.stop();
        let _ = std::fs::remove_dir_all(root);
    }

    /// 任何弹窗被一个字符键关掉之后，同一次长按里已排在队列的重复键（普通终端里和第一次没区别）不能落到背后的普通命令上：
    /// 帮助页里长按 `q` 以前会变成“退出宿主机”的确认。
    #[test]
    fn a_held_key_that_closes_a_popup_does_not_repeat_into_the_command_behind_it() {
        let mut app = app_in(tmp("cfg-held-q"), vec![]);
        app.on_key(key('?'));
        assert!(matches!(app.popup, Some(Popup::Help)));
        render(&mut app, 100, 30);
        let shown = app.frames.load(std::sync::atomic::Ordering::SeqCst);
        app.on_key_at(key('q'), shown); // 关掉帮助
        assert!(app.popup.is_none());
        app.on_key_at(key('q'), shown); // 同一次长按里已经排在队列的重复键
        assert!(
            app.popup.is_none() && !app.quit,
            "重复的 q 落到了普通命令上（退出）：popup={} quit={}",
            app.popup.is_some(),
            app.quit
        );
        // 对照：重画之后的 q 才是新的一次按键
        render(&mut app, 100, 30);
        let now = app.frames.load(std::sync::atomic::Ordering::SeqCst);
        app.on_key_at(key('q'), now);
        assert!(
            app.popup.is_some() || app.quit,
            "对照失败：重画之后的 q 应当生效"
        );
    }

    /// 全矩阵：破坏性确认框（退出 / 放弃修改 / 关闭有改动的项目）× 所有可能的按键 × 所有修饰键。
    /// 真正“生效”的按键集合必须**恰好等于**文档写明的那几个；以前是每轮评审发现一个多余的键（Ctrl-Y、Alt-Y、长按 d……）再补一个。
    #[test]
    fn only_the_documented_keys_confirm_a_destructive_popup() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let fresh = |kind: &str| -> (App, Option<PathBuf>) {
            let tag = format!("matrix-{kind}-{}", N.fetch_add(1, Ordering::SeqCst));
            match kind {
                "quit" => {
                    let mut app = app_in(tmp(&tag), vec![]);
                    app.popup = Some(Popup::ConfirmQuit);
                    render(&mut app, 100, 30);
                    (app, None)
                }
                "discard" => {
                    let (mut app, base, ..) = editing_with_real_keys(&tag);
                    app.popup = Some(Popup::ConfirmDiscard);
                    render(&mut app, 100, 30);
                    (app, Some(base))
                }
                _ => {
                    let (mut app, base, ..) = editing_with_real_keys(&tag);
                    let id = app.wb.active_project_id().unwrap().to_string();
                    app.popup = Some(Popup::ConfirmCloseProject {
                        id,
                        name: "one".into(),
                    });
                    render(&mut app, 100, 30);
                    (app, Some(base))
                }
            }
        };
        // “生效”：不可逆的那一步真的发生了
        let acted = |kind: &str, app: &App, projects_before: usize| match kind {
            "quit" => app.quit,
            "discard" => app.editor.is_none(),
            _ => app.wb.projects().len() < projects_before,
        };
        let mut codes: Vec<KeyCode> = (0x20u8..0x7f).map(|b| KeyCode::Char(b as char)).collect();
        codes.extend([
            KeyCode::Enter,
            KeyCode::Tab,
            KeyCode::BackTab,
            KeyCode::Backspace,
            KeyCode::Delete,
            KeyCode::Esc,
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::PageUp,
            KeyCode::PageDown,
            KeyCode::Insert,
        ]);
        codes.extend((1..=12).map(KeyCode::F));
        let mods = [
            KeyModifiers::NONE,
            KeyModifiers::SHIFT,
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
            KeyModifiers::CONTROL | KeyModifiers::ALT,
            KeyModifiers::SUPER,
        ];
        for (kind, documented) in [("quit", "yY"), ("discard", "yY"), ("close", "sSyY")] {
            let (mut app, mut base) = fresh(kind);
            let mut before = app.wb.projects().len();
            let mut worked: Vec<(KeyCode, KeyModifiers)> = vec![];
            for code in &codes {
                for m in mods {
                    app.on_key(KeyEvent::new(*code, m));
                    if acted(kind, &app, before) {
                        worked.push((*code, m));
                        if let Some(b) = base.take() {
                            let _ = std::fs::remove_dir_all(b);
                        }
                        (app, base) = fresh(kind);
                        before = app.wb.projects().len();
                    } else if app.popup.is_none()
                        || !matches!(
                            app.popup,
                            Some(
                                Popup::ConfirmQuit
                                    | Popup::ConfirmDiscard
                                    | Popup::ConfirmCloseProject { .. }
                            )
                        )
                    {
                        // 取消了（没有生效）：换一个新的继续试下一个键
                        if let Some(b) = base.take() {
                            let _ = std::fs::remove_dir_all(b);
                        }
                        (app, base) = fresh(kind);
                        before = app.wb.projects().len();
                    }
                }
            }
            let mut expected: Vec<(KeyCode, KeyModifiers)> = documented
                .chars()
                .flat_map(|c| {
                    [KeyModifiers::NONE, KeyModifiers::SHIFT].map(|m| (KeyCode::Char(c), m))
                })
                .collect();
            expected.sort_by_key(|(c, m)| (format!("{c:?}"), m.bits()));
            worked.sort_by_key(|(c, m)| (format!("{c:?}"), m.bits()));
            assert_eq!(
                worked, expected,
                "{kind} 确认框：生效的按键集合与文档不一致"
            );
            if let Some(b) = base {
                let _ = std::fs::remove_dir_all(b);
            }
        }
    }

    /// 后台操作的结果不能顶掉正在输入的提交说明。
    #[test]
    fn a_background_result_never_replaces_a_popup_the_user_is_in() {
        let mut app = app_in(tmp("cfg-defer"), vec![]);
        app.popup = Some(Popup::Commit("half-typed message".into()));
        app.wb.last_op = Some(rd_workbench::workbench::OpResult {
            title: "push".into(),
            ok: false,
            output: "rejected".into(),
        });
        app.poll_results();
        assert!(
            matches!(&app.popup, Some(Popup::Commit(m)) if m == "half-typed message"),
            "输入到一半的提交说明被结果顶掉了"
        );
        assert!(app.message.is_some(), "要提示有结果");
        // 弹窗关掉之后结果补上
        app.popup = None;
        app.poll_results();
        assert!(
            matches!(&app.popup, Some(Popup::Output(_, false, o)) if o == "rejected"),
            "关掉之后要显示补上的结果"
        );
    }

    /// 提交说明、推送确认、项目列表都是在某个项目里打开的。手机把项目关掉后，它们不能继续作用在新的活动项目上
    /// （提交错仓、按下标关错项目、推送串仓）；但手机多开一个项目，不该让正在写的提交说明丢掉。
    #[test]
    fn project_scoped_popups_close_when_their_project_goes_away() {
        let base = tmp("popup-scope");
        let dirs: Vec<PathBuf> = ["one", "two", "three"]
            .iter()
            .map(|n| base.join(n))
            .collect();
        for d in &dirs {
            std::fs::create_dir_all(d).unwrap();
        }
        let ids = |app: &App| {
            app.wb
                .projects()
                .iter()
                .map(|p| p.id.clone())
                .collect::<Vec<_>>()
        };
        let mk = |tag: &str| {
            let mut app = app_in(tmp(&format!("cfg-{tag}")), vec![]);
            for d in dirs.iter().rev() {
                app.wb.open_dir(d).unwrap();
            }
            app.wb.tick();
            assert_eq!(app.wb.projects().len(), 3);
            app
        };

        // 提交说明：打开它的项目没了，按 Enter 不能把“fix A”提交到换上来的项目
        let mut app = mk("scope-commit");
        let a = app.wb.active_project_id().unwrap().to_string();
        app.open_scoped(Popup::Commit("fix A".into()));
        app.wb.registry().remove(&a);
        app.wb.tick();
        assert_ne!(app.wb.active_project_id(), Some(a.as_str()));
        app.on_key(enter());
        assert!(
            app.popup.is_none(),
            "别的项目里写的提交说明不能留着：{:?}",
            app.popup.is_some()
        );
        assert!(
            app.message
                .as_deref()
                .is_some_and(|m| m.contains("项目已变化") || m.contains("project changed")),
            "{:?}",
            app.message
        );

        // 项目列表：按下标选中，列表变了再按 d 不能关到别的项目
        let mut app = mk("scope-projects");
        let all = ids(&app);
        let (first, second, third) = (all[0].clone(), all[1].clone(), all[2].clone());
        app.open_scoped(Popup::Projects(1));
        app.wb.registry().remove(&first);
        app.wb.tick();
        app.on_key(key('d'));
        let left = ids(&app);
        assert!(
            left.contains(&second) && left.contains(&third),
            "按下标关错了项目：剩下 {left:?}"
        );

        // 推送确认：项目没了就关掉，并撤销推送计划
        let mut app = mk("scope-push");
        let a = app.wb.active_project_id().unwrap().to_string();
        app.wb.request_push_plan();
        assert!(
            !matches!(app.wb.push_plan(), rd_workbench::workbench::PlanState::Idle),
            "先有一个在途 / 已出的计划"
        );
        app.open_scoped(Popup::Push);
        app.wb.registry().remove(&a);
        app.wb.tick();
        app.validate_popup();
        assert!(app.popup.is_none(), "别的项目的推送确认不能留着");
        assert!(
            matches!(app.wb.push_plan(), rd_workbench::workbench::PlanState::Idle),
            "换了项目，旧项目的推送计划不能还留着"
        );

        // 对照：只是多开了一个项目，正在写的提交说明和推送确认保留
        let mut app = mk("scope-keep");
        app.open_scoped(Popup::Commit("keep me".into()));
        let extra = base.join("four");
        std::fs::create_dir_all(&extra).unwrap();
        app.wb.registry().open(&extra).unwrap();
        app.wb.tick();
        app.validate_popup();
        assert!(
            matches!(&app.popup, Some(Popup::Commit(m)) if m == "keep me"),
            "多开一个项目不该让提交说明丢掉"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    /// 事件循环出错（比如绘制失败）退出时也必须同步 shutdown 一次——只靠析构只会安排异步结束，
    /// 进程马上退出，忽略 SIGHUP 的程序就留成孤儿，还没有任何告警。`finish` 保留循环原来的错误。
    #[cfg(unix)]
    #[test]
    fn a_failed_event_loop_still_shuts_the_host_down_and_keeps_its_error() {
        use_a_plain_shell();
        let mut app = app_in(tmp("finish"), vec![]);
        app.start(notify()).unwrap();
        let host = app.running.as_ref().unwrap().state.clone();
        let spec = rd_host::session::SpawnSpec {
            program: "sh".into(),
            args: vec![
                "-c".into(),
                "trap '' HUP; echo UP; while :; do sleep 1; done".into(),
            ],
            cwd: None,
            env: vec![],
            rows: 24,
            cols: 80,
        };
        let s = host.mgr.create("hup-proof", spec).unwrap();
        // 等它装好忽略 SIGHUP 的处理再开始
        let mut att = s.attach(24, 80).unwrap();
        let mut seen = att.snapshot.clone();
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while !String::from_utf8_lossy(&seen).contains("UP") {
            assert!(std::time::Instant::now() < end, "程序没有就绪");
            match att.events.try_recv() {
                Ok(rd_host::session::SessionEvent::Output(b)) => seen.extend_from_slice(&b),
                _ => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        s.detach(att.sub_id);

        let (warning, result) = crate::finish(&mut app, Err(anyhow::anyhow!("draw failed")));
        assert_eq!(
            format!("{:#}", result.unwrap_err()),
            "draw failed",
            "循环原来的错误要保留"
        );
        assert!(warning.is_none(), "全部结束了：{warning:?}");
        assert!(app.running.is_none(), "宿主机要停掉");
        assert!(
            s.is_settled(),
            "忽略 SIGHUP 的程序也要在收尾里被结束，不能留成孤儿"
        );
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
        assert!(
            matches!(app.popup, Some(Popup::BrowseProject(_))),
            "a 打开目录浏览器"
        );
        app.on_key(key('t'));
        assert!(
            matches!(app.popup, Some(Popup::OpenProject(_))),
            "t 切换到路径输入"
        );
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
        render(&mut app, 100, 30); // 关闭之后的按键要等重画之后才算（见 stale_before）
        assert_eq!(app.wb.projects().len(), 1);
        assert_eq!(app.wb.project_dir(), Some(p2.canonicalize().unwrap()));
        assert_eq!(Settings::load(&cfg).unwrap().projects.len(), 1);

        // 关闭有未保存修改的项目：先确认，按 y 放弃并关闭
        std::fs::write(p2.join("a.txt"), "one\n").unwrap();
        app.wb.open_file("a.txt");
        app.wb.begin_edit().unwrap();
        app.wb.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "changed\n".into();
        app.on_key(key('p'));
        app.on_key(key('d'));
        assert!(matches!(app.popup, Some(Popup::ConfirmCloseProject { .. })));
        render(&mut app, 100, 30); // 用户看到丢稿提示之后再按 y
        app.on_key(key('y'));
        assert!(app.wb.projects().is_empty());
        assert!(app.wb.selected().is_none());
        assert_eq!(Settings::load(&cfg).unwrap().projects.len(), 0);

        let _ = std::fs::remove_dir_all(base);
    }

    /// 文件在磁盘上被改写：TUI 自己的缓冲要跟着换，否则下次保存把旧内容写回去。
    #[test]
    fn the_editor_and_tree_selection_follow_external_changes() {
        let base = tmp("follow-disk");
        let repo = base.join("p");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join("m.txt"), "one\n").unwrap();
        let mut app = app_in(base.join("cfg"), vec![repo.display().to_string()]);
        for _ in 0..200 {
            app.tick_workbench();
            if app.wb.selected().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        app.tree_rows();
        app.tree.select(Some(0));
        app.wb.open_file("m.txt");
        app.focus = Pane::Viewer;
        app.on_key(key('e'));
        assert!(app.editor.is_some());
        std::fs::write(repo.join("m.txt"), "from outside\n").unwrap();
        std::fs::write(repo.join("a.txt"), "").unwrap();
        // 等过一个轮询周期
        std::thread::sleep(std::time::Duration::from_millis(1100));
        app.tick_workbench();
        assert_eq!(app.editor.as_ref().unwrap().to_text(), "from outside\n");
        let rows = app.tree_rows();
        assert_eq!(rows[app.tree.selected().unwrap()].rel, "m.txt");
    }
}
