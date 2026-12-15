//! 控制台界面的状态与按键处理。绘制在 `ui.rs`。
//!
//! 键位：终端有焦点时所有按键都交给 AI 工具，只有前缀键 Ctrl-] 例外；
//! 前缀之后按一个键执行命令（`?` 查看全部）。焦点在文件或查看栏时直接按键即可。

use crate::{edit::TextBuffer, keys};
use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind},
    layout::{Position, Rect},
    widgets::ListState,
};
use rd_core::proto::ExternalInfo;
use rd_host::{git::Change, projects::ProjectRegistry};
use rd_workbench::{
    engine::Running,
    layout::{self, Mode, Pane, TUI_BREAKPOINTS},
    settings::Settings,
    terminals::{assess, Assess, TermSlot, Terminals},
    workbench::{PlanState, SaveResult, Side, TreeRow, Workbench},
    Notify,
};
use std::path::PathBuf;

/// 终端里的目录浏览器：0 是“打开当前目录”，1 是上级目录，后面是子目录。
pub struct DirBrowser {
    pub dir: PathBuf,
    pub dirs: Vec<PathBuf>,
    pub sel: usize,
}

impl DirBrowser {
    pub fn new(dir: &std::path::Path) -> Result<Self, String> {
        let dir = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
        if !dir.is_dir() {
            return Err(format!("not a directory: {}", dir.display()));
        }
        let mut dirs = Vec::new();
        let rd = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                dirs.push(e.path());
            }
        }
        dirs.sort_by_key(|d| d.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default());
        Ok(Self { dir, dirs, sel: 0 })
    }

    pub fn parent(&self) -> Option<PathBuf> {
        self.dir.parent().map(|p| p.to_path_buf())
    }

    pub fn offset(&self) -> usize {
        if self.parent().is_some() { 2 } else { 1 }
    }

    pub fn len(&self) -> usize {
        self.offset() + self.dirs.len()
    }
}

pub enum Popup {
    Help,
    Status,
    Projects(usize),
    /// 打开项目目录：浏览文件系统选择目录
    BrowseProject(DirBrowser),
    /// 打开项目目录：输入路径或 ~ 开头的路径
    OpenProject(String),
    /// 关闭有未保存修改的项目：s 保存并关闭，d 放弃并关闭，Esc 取消
    ConfirmCloseProject { id: String, name: String },
    ConfirmQuit,
    /// 提交说明输入（Enter 提交，Alt-Enter 换行，Esc 取消）
    Commit(String),
    /// 推送确认：内容取自 `wb.push_plan()`
    Push,
    /// 保存时发现磁盘上的文件已被改动
    Conflict,
    /// 放弃未保存的修改？
    ConfirmDiscard,
    /// git 操作的原始输出（失败时，或推送完成）
    Output(String, bool, String),
    /// 别的终端里正在运行的 AI 工具（选中的下标）
    External(usize),
    /// 确认接管
    ConfirmTakeover(ExternalInfo),
}

pub enum GitItem {
    Header(String),
    Change(Change, bool),
}

pub struct App {
    pub dir: PathBuf,
    pub settings: Settings,
    pub running: Option<Running>,
    pub projects: std::sync::Arc<ProjectRegistry>,
    pub wb: Workbench,
    pub terms: Terminals,
    pub side: Side,
    pub focus: Pane,
    pub tree: ListState,
    pub git: ListState,
    pub scroll: (usize, usize),
    pub popup: Option<Popup>,
    /// 刚按过前缀键，下一个键是命令
    pub prefix: bool,
    pub message: Option<String>,
    pub quit: bool,
    pub cjk: bool,
    /// 上一次绘制的各栏位置，鼠标点击和滚轮用
    pub rects: Vec<(Pane, Rect)>,
    pub mode: Mode,
    /// 正在编辑的文件（对应当前标签页）
    pub editor: Option<TextBuffer>,
    /// 上次通知高亮时编辑缓冲的修改号
    live_rev: u64,
}

impl App {
    pub fn new(dir: PathBuf, mut settings: Settings, cjk: bool, notify: Notify) -> Self {
        let registry = ProjectRegistry::from_saved(&settings.projects);
        // 控制台界面没有导入对话框：旧版根目录配置在启动时扫描一次并全部导入
        if !settings.legacy_roots.is_empty() {
            let roots: Vec<PathBuf> = settings.legacy_roots.iter().map(PathBuf::from).filter(|p| p.is_dir()).collect();
            for p in rd_host::projects::scan(&roots) {
                let _ = registry.open(&p.dir);
            }
            settings.projects = registry.saved();
            settings.legacy_roots.clear();
            let _ = settings.save(&dir);
        }
        registry.set_discovery_roots(settings.effective_scan_roots());
        let wb = Workbench::new(registry.clone(), cjk, notify.clone());
        Self {
            dir,
            settings,
            running: None,
            projects: registry,
            wb,
            terms: Terminals::new(notify),
            side: Side::Files,
            focus: Pane::Terminal,
            tree: ListState::default().with_selected(Some(0)),
            git: ListState::default().with_selected(Some(0)),
            scroll: (0, 0),
            popup: None,
            prefix: false,
            message: None,
            quit: false,
            cjk,
            rects: vec![],
            mode: Mode::Wide,
            editor: None,
            live_rev: 0,
        }
    }

    pub fn t(&self, zh: &'static str, en: &'static str) -> &'static str {
        if self.cjk {
            zh
        } else {
            en
        }
    }

    pub fn start(&mut self, notify: Notify) -> anyhow::Result<()> {
        self.running = Some(Running::start(&self.dir, &self.settings, self.projects.clone(), move || notify())?);
        Ok(())
    }

    pub fn has_unsaved(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.dirty) || self.wb.has_unsaved()
    }

    pub fn busy(&self) -> bool {
        self.has_unsaved() || self.running.as_ref().is_some_and(|r| r.running_sessions() > 0 || !r.status().devices.is_empty())
    }

    pub fn stop(&mut self) {
        self.terms.sync(None);
        if let Some(r) = self.running.take() {
            r.stop();
        }
    }

    /// 窗口大小变了或每次绘制前：重新决定显示哪几栏。
    pub fn relayout(&mut self, width: u16) -> Vec<Pane> {
        self.mode = layout::mode(width as f32, TUI_BREAKPOINTS);
        let shown = layout::visible(self.mode, self.focus);
        if !shown.contains(&self.focus) {
            self.focus = shown[0];
        }
        shown
    }

    pub fn tree_rows(&mut self) -> Vec<TreeRow> {
        let rows = self.wb.tree_rows();
        clamp(&mut self.tree, rows.len());
        rows
    }

    pub fn git_items(&mut self) -> Vec<GitItem> {
        let (staged, unstaged) = self.wb.change_groups();
        let mut v = Vec::new();
        for (title, list, is_staged) in [(self.t("暂存的更改", "Staged Changes"), staged, true), (self.t("更改", "Changes"), unstaged, false)] {
            if list.is_empty() {
                continue;
            }
            v.push(GitItem::Header(format!("{title} {}", list.len())));
            v.extend(list.into_iter().map(|c| GitItem::Change(c, is_staged)));
        }
        clamp(&mut self.git, v.len());
        if matches!(self.git.selected().and_then(|i| v.get(i)), Some(GitItem::Header(_))) {
            move_sel(&mut self.git, &v, 1);
        }
        v
    }

    // ───────────── 输入 ─────────────

    // 已结束的会话仍挂接以便回看输出，但不能再接收输入。
    pub fn terminal_running(&self) -> bool {
        self.terms.active_id()
            .and_then(|id| self.running.as_ref()?.state.mgr.get(id))
            .is_some_and(|session| session.is_running())
    }

    pub fn on_key(&mut self, k: KeyEvent) {
        if k.kind == KeyEventKind::Release {
            return;
        }
        if self.popup.is_some() {
            self.popup_key(k);
            return;
        }
        if self.prefix {
            self.prefix = false;
            self.command(k);
            return;
        }
        if self.focus == Pane::Viewer && self.editor.is_some() {
            if keys::is_prefix(&k) {
                self.prefix = true;
            } else {
                self.editor_key(k);
            }
            return;
        }
        if keys::is_prefix(&k) {
            self.prefix = true;
            return;
        }
        if self.focus == Pane::Terminal && self.terminal_running() {
            if let Some(t) = self.terms.active() {
                if let Some(b) = keys::key_bytes(&k, t.application_cursor()) {
                    t.send(&b);
                }
            }
            return;
        }
        if self.command(k) {
            return;
        }
        match self.focus {
            Pane::Explorer => self.explorer_key(k),
            Pane::Viewer => self.viewer_key(k),
            Pane::Terminal => {}
        }
    }

    pub fn on_paste(&mut self, text: &str) {
        if let Some(Popup::Commit(m)) = &mut self.popup {
            m.push_str(&text.replace("\r\n", "\n").replace('\r', "\n"));
        } else if let Some(Popup::OpenProject(path)) = &mut self.popup {
            path.push_str(&text.replace(['\r', '\n'], ""));
        } else if self.popup.is_none() && self.focus == Pane::Viewer {
            if let Some(e) = &mut self.editor {
                e.insert_str(text);
            }
            self.sync_live();
        } else if self.popup.is_none() && self.focus == Pane::Terminal && self.terminal_running() {
            if let Some(t) = self.terms.active() {
                t.paste(text);
            }
        }
    }

    /// 全局命令。前缀之后，或焦点不在终端时直接按。返回是否处理了。
    fn command(&mut self, k: KeyEvent) -> bool {
        let KeyCode::Char(c) = k.code else {
            return match k.code {
                KeyCode::Tab => {
                    self.focus = self.focus.next();
                    true
                }
                KeyCode::BackTab => {
                    self.focus = self.focus.prev();
                    true
                }
                _ => false,
            };
        };
        if k.modifiers.contains(KeyModifiers::CONTROL) {
            if c == ']' && self.terminal_running() {
                if let Some(t) = self.terms.active() {
                    t.send(&[0x1d]); // 前缀键连按两次：发送一个真正的 Ctrl-]
                }
                return true;
            }
            return false;
        }
        match c {
            '1' => self.focus = Pane::Explorer,
            '2' => self.focus = Pane::Viewer,
            '3' => self.focus = Pane::Terminal,
            'g' => self.side = if self.side == Side::Files { Side::Git } else { Side::Files },
            't' => self.new_session(),
            'o' => self.next_tool(),
            'n' => self.cycle_session(1),
            'N' => self.cycle_session(-1),
            'x' => self.close_session(),
            's' => self.popup = Some(Popup::Status),
            'p' => self.popup = Some(Popup::Projects(self.wb.selected().unwrap_or(0))),
            'E' => self.popup = Some(Popup::External(0)),
            'r' => {
                self.wb.rescan();
                self.wb.refresh_git();
            }
            '?' => self.popup = Some(Popup::Help),
            'q' => self.request_quit(),
            _ => return false,
        }
        true
    }

    fn request_quit(&mut self) {
        if self.busy() {
            self.popup = Some(Popup::ConfirmQuit);
        } else {
            self.quit = true;
        }
    }

    fn new_session(&mut self) {
        let Some(host) = self.running.as_ref().map(|r| r.state.clone()) else {
            self.message = Some(self.t("宿主机没有运行", "The host is not running").into());
            return;
        };
        self.terms.ensure_tool(&host);
        let cwd = self.wb.project_dir();
        let project_id = self.wb.active_project_id().map(str::to_string);
        let project = self.wb.active_project_id().and_then(|id| self.wb.project_by_id(id)).map(|p| p.name.clone());
        self.terms.create_in(TermSlot::Ai, &host, cwd, project, project_id);
        self.message = self.terms.error.clone();
        if self.terms.error.is_none() {
            self.focus = Pane::Terminal;
        }
    }

    fn next_tool(&mut self) {
        let Some(host) = self.running.as_ref().map(|r| r.state.clone()) else { return };
        let names = Terminals::tool_names(&host);
        if let Some(i) = names.iter().position(|n| *n == self.terms.tool) {
            self.terms.tool = names[(i + 1) % names.len()].clone();
        } else if let Some(n) = names.first() {
            self.terms.tool = n.clone();
        }
    }

    fn cycle_session(&mut self, d: i64) {
        let Some(host) = self.running.as_ref().map(|r| r.state.clone()) else { return };
        let list = Terminals::sessions(&host);
        if list.is_empty() {
            return;
        }
        let cur = self.terms.active_id().and_then(|id| list.iter().position(|s| s.id == id)).unwrap_or(0) as i64;
        let next = (cur + d).rem_euclid(list.len() as i64) as usize;
        self.terms.attach(list[next].id, &host);
    }

    fn close_session(&mut self) {
        let (Some(host), Some(id)) = (self.running.as_ref().map(|r| r.state.clone()), self.terms.active_id()) else { return };
        self.terms.close(id, &host);
    }

    fn persist_projects(&mut self) {
        let projects = self.wb.saved_projects();
        if self.settings.projects != projects {
            self.settings.projects = projects;
            if let Err(e) = self.settings.save(&self.dir) {
                self.message = Some(format!("{e:#}"));
            }
        }
    }

    /// 项目在 TUI 里的未保存判断：当前编辑器缓冲里的改动还没同步进工作台时也要算上。
    fn project_dirty(&self, id: &str) -> bool {
        let editor_dirty = self.wb.active_project_id() == Some(id) && self.editor.as_ref().is_some_and(|e| e.dirty);
        editor_dirty || self.wb.project_has_unsaved(id)
    }

    fn open_project_path(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            self.message = Some(self.t("请输入项目目录路径", "Enter a folder path").into());
            return;
        }
        let mut path = PathBuf::from(trimmed);
        if trimmed == "~" || trimmed.starts_with("~/") {
            if let Some(home) = rd_host::home_dir() {
                path = if trimmed == "~" { home } else { home.join(&trimmed[2..]) };
            }
        }
        match self.wb.open_dir(&path) {
            Ok(p) => {
                self.persist_projects();
                self.editor = None;
                self.tree.select(Some(0));
                self.popup = None;
                self.message = Some(format!("{}：{}", self.t("已打开项目", "Opened project"), p.name));
            }
            Err(e) => {
                self.message = Some(format!("{}：{e:#}", self.t("无法打开目录", "Cannot open folder")));
            }
        }
    }

    fn close_project_now(&mut self, id: &str) {
        if let Some(p) = self.wb.close_project(id) {
            self.persist_projects();
            self.editor = None;
            self.tree.select(Some(0));
            self.popup = None;
            self.message = Some(format!("{}：{}", self.t("已关闭项目", "Closed project"), p.name));
        }
    }

    fn open_project_browser(&mut self) {
        let start = self
            .wb
            .project_dir()
            .or_else(|| rd_host::home_dir())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        match DirBrowser::new(&start) {
            Ok(b) => self.popup = Some(Popup::BrowseProject(b)),
            Err(e) => self.message = Some(format!("{}：{e}", self.t("无法读取目录", "Cannot read folder"))),
        }
    }

    fn browse_to(&mut self, dir: &std::path::Path) {
        match DirBrowser::new(dir) {
            Ok(b) => self.popup = Some(Popup::BrowseProject(b)),
            Err(e) => self.message = Some(format!("{}：{e}", self.t("无法读取目录", "Cannot read folder"))),
        }
    }

    fn popup_key(&mut self, k: KeyEvent) {
        match &mut self.popup {
            Some(Popup::BrowseProject(b)) => {
                let mut choose: Option<PathBuf> = None;
                let mut nav: Option<PathBuf> = None;
                let mut typed: Option<String> = None;
                let offset = b.offset();
                let parent = b.parent();
                match k.code {
                    KeyCode::Up | KeyCode::Char('k') => b.sel = b.sel.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => b.sel = (b.sel + 1).min(b.len().saturating_sub(1)),
                    KeyCode::Enter => {
                        if b.sel == 0 {
                            choose = Some(b.dir.clone());
                        } else if parent.is_some() && b.sel == 1 {
                            nav = parent.clone();
                        } else if let Some(d) = b.dirs.get(b.sel - offset) {
                            nav = Some(d.clone());
                        }
                    }
                    KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => {
                        if let Some(p) = parent {
                            nav = Some(p);
                        }
                    }
                    KeyCode::Char('t' | '/') => typed = Some(b.dir.display().to_string()),
                    KeyCode::Esc | KeyCode::Char('q') => self.popup = None,
                    _ => {}
                }
                if let Some(dir) = choose {
                    self.open_project_path(&dir.to_string_lossy());
                } else if let Some(dir) = nav {
                    self.browse_to(&dir);
                } else if let Some(path) = typed {
                    self.popup = Some(Popup::OpenProject(path));
                }
                return;
            }
            Some(Popup::OpenProject(input)) => {
                match k.code {
                    KeyCode::Esc => self.popup = None,
                    KeyCode::Enter => {
                        let raw = input.clone();
                        self.open_project_path(&raw);
                    }
                    KeyCode::Backspace => {
                        input.pop();
                    }
                    KeyCode::Char('u' | 'U') if k.modifiers.contains(KeyModifiers::CONTROL) => input.clear(),
                    KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => input.push(c),
                    _ => {}
                }
                return;
            }
            Some(Popup::ConfirmCloseProject { id, .. }) => {
                match k.code {
                    KeyCode::Char('s' | 'S') => {
                        let id = id.clone();
                        if self.wb.active_project_id() == Some(id.as_str()) {
                            self.sync_editor_text();
                        }
                        let failed = self.wb.save_project(&id);
                        if failed.is_empty() {
                            self.editor = None;
                            self.close_project_now(&id);
                        } else {
                            let detail = failed.into_iter().map(|(rel, e)| format!("{rel}: {e}")).collect::<Vec<_>>().join("; ");
                            self.message = Some(format!("{}：{detail}", self.t("保存失败，项目未关闭", "Save failed; project not closed")));
                            self.popup = None;
                        }
                    }
                    KeyCode::Char('d' | 'D') => {
                        let id = id.clone();
                        self.editor = None;
                        self.close_project_now(&id);
                    }
                    KeyCode::Esc | KeyCode::Char('n' | 'N' | 'c' | 'C') => self.popup = None,
                    _ => {}
                }
                return;
            }
            Some(Popup::Commit(msg)) => {
                match k.code {
                    KeyCode::Esc => self.popup = None,
                    KeyCode::Enter if k.modifiers.contains(KeyModifiers::ALT) => msg.push('\n'),
                    KeyCode::Enter => {
                        let m = msg.clone();
                        if m.trim().is_empty() {
                            self.message = Some(self.t("提交说明不能为空", "The commit message is empty").into());
                        } else if self.wb.git_commit(m) {
                            self.popup = None;
                            self.message = None;
                        }
                    }
                    KeyCode::Backspace => {
                        msg.pop();
                    }
                    KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => msg.push(c),
                    _ => {}
                }
                return;
            }
            Some(Popup::Push) => {
                let can_push = matches!(self.wb.push_plan(), PlanState::Ready(p) if p.ahead > 0 || p.new_upstream);
                let waiting = matches!(self.wb.push_plan(), PlanState::Loading) || can_push;
                match k.code {
                    KeyCode::Char('y' | 'Y') | KeyCode::Enter if can_push => {
                        self.wb.confirm_push();
                        self.popup = None;
                    }
                    KeyCode::Esc | KeyCode::Char('n' | 'N' | 'q') => {
                        self.wb.dismiss_push_plan();
                        self.popup = None;
                    }
                    // 查询失败或没有要推送的内容：按任意键关闭
                    _ if !waiting => {
                        self.wb.dismiss_push_plan();
                        self.popup = None;
                    }
                    _ => {}
                }
                return;
            }
            Some(Popup::Conflict) => {
                match k.code {
                    KeyCode::Char('o' | 'O') => {
                        self.sync_editor_text();
                        match self.wb.save_edit(true) {
                            SaveResult::Saved => self.after_saved(),
                            SaveResult::Conflict => self.message = Some(self.t("仍然冲突，请重试", "Still conflicting, try again").into()),
                            SaveResult::Error(e) => self.message = Some(e),
                        }
                        self.popup = None;
                    }
                    KeyCode::Char('r' | 'R') => {
                        self.wb.discard_edit();
                        self.editor = None;
                        self.popup = None;
                    }
                    KeyCode::Esc | KeyCode::Char('c' | 'n') => self.popup = None,
                    _ => {}
                }
                return;
            }
            Some(Popup::ConfirmDiscard) => {
                if matches!(k.code, KeyCode::Char('y' | 'Y')) {
                    self.wb.discard_edit();
                    self.editor = None;
                }
                self.popup = None;
                return;
            }
            Some(Popup::Output(..)) => {
                self.popup = None;
                return;
            }
            Some(Popup::External(sel)) => {
                let n = self.terms.externals().len();
                match k.code {
                    KeyCode::Up | KeyCode::Char('k') => *sel = sel.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1).min(n.saturating_sub(1)),
                    KeyCode::Enter => {
                        let info = self.terms.externals().get(*sel).cloned();
                        match info.map(|i| (assess(&i), i)) {
                            Some((Assess::Takeable { .. }, i)) => self.popup = Some(Popup::ConfirmTakeover(i)),
                            Some((Assess::Unavailable { .. }, _)) => self.message = Some(self.t("这个进程不能接管（没有可靠的会话映射，或还没有保存的会话）", "Can't take this one over (no reliable conversation mapping, or no saved conversation yet)").into()),
                            None => {}
                        }
                    }
                    KeyCode::Esc | KeyCode::Char('q' | 'E') => self.popup = None,
                    _ => {}
                }
                return;
            }
            Some(Popup::ConfirmTakeover(info)) => {
                if matches!(k.code, KeyCode::Char('y' | 'Y')) {
                    let info = info.clone();
                    if let (Some(host), Assess::Takeable { caveats }) = (self.running.as_ref().map(|r| r.state.clone()), assess(&info)) {
                        // 有风险时用户已经在弹窗里看过并按了 y，才带 force
                        self.terms.take_over(&host, &info, !caveats.is_empty());
                        self.focus = Pane::Terminal;
                    }
                    self.popup = None;
                } else {
                    self.popup = Some(Popup::External(0));
                }
                return;
            }
            _ => {}
        }
        let n_projects = self.wb.projects().len();
        match (&mut self.popup, k.code) {
            (Some(Popup::ConfirmQuit), KeyCode::Char('y' | 'Y')) => self.quit = true,
            (Some(Popup::Projects(i)), KeyCode::Up | KeyCode::Char('k')) => *i = i.saturating_sub(1),
            (Some(Popup::Projects(i)), KeyCode::Down | KeyCode::Char('j')) => *i = (*i + 1).min(n_projects.saturating_sub(1)),
            (Some(Popup::Projects(_)), KeyCode::Char('a' | 'A' | 'o' | 'O')) => {
                self.open_project_browser();
            }
            (Some(Popup::Projects(i)), KeyCode::Char('d' | 'D' | 'x')) => {
                let i = *i;
                if let Some(p) = self.wb.projects().get(i).cloned() {
                    let id = p.id.clone();
                    if self.project_dirty(&id) {
                        self.popup = Some(Popup::ConfirmCloseProject { id, name: p.name });
                    } else {
                        self.close_project_now(&id);
                    }
                }
            }
            (Some(Popup::Projects(i)), KeyCode::Enter) => {
                let i = *i;
                self.popup = None;
                if self.guard_unsaved() {
                    self.wb.select(Some(i));
                    self.tree.select(Some(0));
                }
            }
            (_, KeyCode::Esc | KeyCode::Char('q' | 'n' | 'N' | '?')) | (Some(Popup::Status | Popup::Help), KeyCode::Enter) => self.popup = None,
            _ => {}
        }
    }

    fn explorer_key(&mut self, k: KeyEvent) {
        let delta = match k.code {
            KeyCode::Up | KeyCode::Char('k') => -1,
            KeyCode::Down | KeyCode::Char('j') => 1,
            KeyCode::PageUp => -10,
            KeyCode::PageDown => 10,
            _ => 0,
        };
        match self.side {
            Side::Files => {
                let rows = self.tree_rows();
                if delta != 0 {
                    move_by(&mut self.tree, rows.len(), delta);
                    return;
                }
                let Some(row) = self.tree.selected().and_then(|i| rows.get(i)) else { return };
                match k.code {
                    KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') | KeyCode::Char(' ') => {
                        if row.is_dir {
                            self.wb.toggle_dir(&row.rel);
                        } else if self.guard_unsaved() {
                            self.wb.open_file(&row.rel);
                            self.scroll = (0, 0);
                            self.focus = Pane::Viewer;
                        }
                    }
                    KeyCode::Left | KeyCode::Char('h') if row.is_dir && row.expanded => self.wb.toggle_dir(&row.rel),
                    _ => {}
                }
            }
            Side::Git => {
                let items = self.git_items();
                if delta != 0 {
                    move_sel(&mut self.git, &items, delta.signum());
                    return;
                }
                let sel = self.git.selected().and_then(|i| items.get(i));
                match k.code {
                    KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                        if let Some(GitItem::Change(c, staged)) = sel {
                            if self.guard_unsaved() {
                                self.wb.open_change(c, *staged);
                                self.scroll = (0, 0);
                                self.focus = Pane::Viewer;
                            }
                        }
                    }
                    // 空格：已暂存的取消暂存，未暂存的暂存
                    KeyCode::Char(' ') => {
                        if let Some(GitItem::Change(c, staged)) = sel {
                            let paths: Vec<String> = std::iter::once(c.path.clone()).chain(c.orig.clone()).collect();
                            if *staged {
                                self.wb.git_unstage(paths);
                            } else {
                                self.wb.git_stage(paths);
                            }
                        }
                    }
                    KeyCode::Char('a') => {
                        self.wb.git_stage_all();
                    }
                    KeyCode::Char('u') => {
                        self.wb.git_unstage_all();
                    }
                    KeyCode::Char('c') => {
                        if self.wb.change_groups().0.is_empty() {
                            self.message = Some(self.t("没有已暂存的更改：先用空格暂存", "Nothing staged: press Space on a file first").into());
                        } else {
                            self.popup = Some(Popup::Commit(String::new()));
                        }
                    }
                    KeyCode::Char('P') => {
                        self.wb.request_push_plan();
                        self.popup = Some(Popup::Push);
                    }
                    _ => {}
                }
            }
        }
    }

    fn viewer_key(&mut self, k: KeyEvent) {
        let page = self.rects.iter().find(|(p, _)| *p == Pane::Viewer).map_or(10, |(_, r)| r.height.saturating_sub(4) as usize).max(1);
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => self.scroll.0 = self.scroll.0.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll.0 += 1,
            KeyCode::PageUp => self.scroll.0 = self.scroll.0.saturating_sub(page),
            KeyCode::PageDown | KeyCode::Char(' ') => self.scroll.0 += page,
            KeyCode::Home | KeyCode::Char('g') => self.scroll = (0, 0),
            KeyCode::End | KeyCode::Char('G') => self.scroll.0 = usize::MAX / 2,
            KeyCode::Left | KeyCode::Char('h') => self.scroll.1 = self.scroll.1.saturating_sub(8),
            KeyCode::Right | KeyCode::Char('l') => self.scroll.1 += 8,
            KeyCode::Char('e') => self.begin_edit(),
            KeyCode::Char('[') => self.switch_tab(-1),
            KeyCode::Char(']') => self.switch_tab(1),
            KeyCode::Char('w') => {
                if !self.guard_unsaved() {
                    return;
                }
                self.wb.close_tab(self.wb.active());
                self.scroll = (0, 0);
            }
            _ => {}
        }
    }

    fn switch_tab(&mut self, d: i64) {
        if !self.guard_unsaved() {
            return;
        }
        let n = self.wb.tabs().len() as i64;
        if n > 0 {
            self.wb.set_active((self.wb.active() as i64 + d).rem_euclid(n) as usize);
            self.scroll = (0, 0);
        }
    }

    /// 要离开正在编辑的文件（打开别的文件、切项目、关标签页）前调用：没改动就直接退出编辑，有未保存的修改就拒绝并提示。
    fn guard_unsaved(&mut self) -> bool {
        match &self.editor {
            Some(e) if e.dirty => {
                self.message = Some(self.t("有未保存的修改：Ctrl-S 保存，或 Esc 放弃", "Unsaved changes: Ctrl-S to save, Esc to discard").into());
                false
            }
            Some(_) => {
                self.wb.end_edit_if_clean();
                self.editor = None;
                true
            }
            None => true,
        }
    }

    fn begin_edit(&mut self) {
        match self.wb.begin_edit() {
            Ok(()) => {
                let text = self.wb.active_tab().and_then(|t| t.edit.as_ref()).map(|e| e.text.clone()).unwrap_or_default();
                let buf = TextBuffer::from_text(&text);
                self.live_rev = buf.rev;
                self.editor = Some(buf);
                self.message = None;
            }
            Err(e) => self.message = Some(e),
        }
    }

    /// 把编辑缓冲写回工作台的编辑状态，保存要用。
    fn sync_editor_text(&mut self) {
        if let (Some(buf), Some(edit)) = (&self.editor, self.wb.active_tab_mut().and_then(|t| t.edit.as_mut())) {
            edit.text = buf.to_text();
        }
    }

    fn after_saved(&mut self) {
        if let Some(e) = &mut self.editor {
            e.dirty = false;
        }
        self.message = Some(self.t("已保存", "Saved").into());
    }

    fn editor_key(&mut self, k: KeyEvent) {
        let page = self.rects.iter().find(|(p, _)| *p == Pane::Viewer).map_or(10, |(_, r)| r.height.saturating_sub(4) as usize).max(1);
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && k.code == KeyCode::Char('s') {
            self.sync_editor_text();
            match self.wb.save_edit(false) {
                SaveResult::Saved => self.after_saved(),
                SaveResult::Conflict => self.popup = Some(Popup::Conflict),
                SaveResult::Error(e) => self.message = Some(e),
            }
            return;
        }
        if k.code == KeyCode::Esc {
            if self.editor.as_ref().is_some_and(|e| e.dirty) {
                self.popup = Some(Popup::ConfirmDiscard);
            } else {
                self.wb.end_edit_if_clean();
                self.editor = None;
            }
            return;
        }
        let Some(e) = &mut self.editor else { return };
        match k.code {
            KeyCode::Char(c) if !ctrl && !k.modifiers.contains(KeyModifiers::ALT) => e.insert_char(c),
            KeyCode::Enter => e.enter(),
            KeyCode::Tab => e.insert_str("    "),
            KeyCode::Backspace => e.backspace(),
            KeyCode::Delete => e.delete(),
            KeyCode::Left => e.left(),
            KeyCode::Right => e.right(),
            KeyCode::Up => e.up(1),
            KeyCode::Down => e.down(1),
            KeyCode::PageUp => e.up(page),
            KeyCode::PageDown => e.down(page),
            KeyCode::Home => e.home(),
            KeyCode::End => e.end(),
            _ => {}
        }
        self.sync_live();
    }

    /// 缓冲内容变了就让后台重新高亮（没变的行沿用旧颜色）。
    fn sync_live(&mut self) {
        let Some(buf) = &self.editor else { return };
        if buf.rev == self.live_rev {
            return;
        }
        self.live_rev = buf.rev;
        let lines = buf.lines.clone();
        if let Some(edit) = self.wb.active_tab_mut().and_then(|t| t.edit.as_mut()) {
            edit.live.on_change(lines);
        }
    }

    /// 每轮事件循环调用：git 操作出了结果就提示；失败时弹出 git 与钩子的原始输出。
    pub fn poll_results(&mut self) {
        let Some(r) = self.wb.last_op.take() else { return };
        if !r.ok || r.title == "push" {
            self.popup = Some(Popup::Output(r.title, r.ok, r.output));
        } else if r.title == "commit" {
            self.message = Some(self.t("✓ 已提交", "✓ Committed").into());
        }
    }

    pub fn on_mouse(&mut self, m: MouseEvent) {
        if self.popup.is_some() {
            return;
        }
        let pos = Position::new(m.column, m.row);
        let Some(pane) = self.rects.iter().find(|(_, r)| r.contains(pos)).map(|(p, _)| *p) else { return };
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => self.focus = pane,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = m.kind == MouseEventKind::ScrollUp;
                match pane {
                    Pane::Viewer => self.scroll.0 = if up { self.scroll.0.saturating_sub(3) } else { self.scroll.0 + 3 },
                    Pane::Terminal => {
                        if let Some(t) = self.terms.active() {
                            t.scroll(if up { 3 } else { -3 });
                        }
                    }
                    Pane::Explorer => match self.side {
                        Side::Files => {
                            let n = self.tree_rows().len();
                            move_by(&mut self.tree, n, if up { -3 } else { 3 });
                        }
                        Side::Git => {
                            let items = self.git_items();
                            move_sel(&mut self.git, &items, if up { -1 } else { 1 });
                        }
                    },
                }
            }
            _ => {}
        }
    }
}

fn clamp(state: &mut ListState, len: usize) {
    let sel = state.selected().unwrap_or(0).min(len.saturating_sub(1));
    state.select(if len == 0 { None } else { Some(sel) });
}

fn move_by(state: &mut ListState, len: usize, delta: i64) {
    if len > 0 {
        let cur = state.selected().unwrap_or(0) as i64;
        state.select(Some((cur + delta).clamp(0, len as i64 - 1) as usize));
    }
}

/// 在 Git 列表里移动，跳过分组标题。
fn move_sel(state: &mut ListState, items: &[GitItem], step: i64) {
    let mut i = state.selected().unwrap_or(0) as i64;
    loop {
        let next = i + step;
        if next < 0 || next >= items.len() as i64 {
            return;
        }
        i = next;
        if matches!(items[i as usize], GitItem::Change(..)) {
            state.select(Some(i as usize));
            return;
        }
    }
}
