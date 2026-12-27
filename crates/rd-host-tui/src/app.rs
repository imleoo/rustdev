//! 控制台界面的状态与按键处理。绘制在 `ui.rs`。
//!
//! 键位：终端有焦点时所有按键都交给 AI 工具，只有前缀键 Ctrl-] 例外；
//! 前缀之后按一个键执行命令（`?` 查看全部）。焦点在文件或查看栏时直接按键即可。

use crate::{edit::TextBuffer, keys};
use ratatui::{
    crossterm::event::{
        KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    },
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

/// 终端里的目录浏览器：0 是“打开当前目录”，1 是上级目录，后面是子目录，最后是工作区文件。
pub struct DirBrowser {
    pub dir: PathBuf,
    pub dirs: Vec<PathBuf>,
    /// 本目录里的 `.code-workspace` 文件
    pub workspaces: Vec<PathBuf>,
    pub sel: usize,
}

impl DirBrowser {
    pub fn new(dir: &std::path::Path) -> Result<Self, String> {
        let dir = dir
            .canonicalize()
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        if !dir.is_dir() {
            return Err(format!("not a directory: {}", dir.display()));
        }
        let mut dirs = Vec::new();
        let mut workspaces = Vec::new();
        let rd = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                dirs.push(e.path());
            } else if rd_host::workspace::is_workspace_file(&e.path()) {
                workspaces.push(e.path());
            }
        }
        workspaces.sort();
        dirs.sort_by_key(|d| {
            d.file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        });
        Ok(Self {
            dir,
            dirs,
            workspaces,
            sel: 0,
        })
    }

    pub fn parent(&self) -> Option<PathBuf> {
        self.dir.parent().map(|p| p.to_path_buf())
    }

    pub fn offset(&self) -> usize {
        if self.parent().is_some() {
            2
        } else {
            1
        }
    }

    pub fn len(&self) -> usize {
        self.offset() + self.dirs.len() + self.workspaces.len()
    }
}

impl Popup {
    /// 确认类弹窗：退出、关闭有改动的项目、放弃修改、接管进程、推送、保存冲突。
    pub fn needs_sight(&self) -> bool {
        matches!(
            self,
            Popup::ConfirmQuit
                | Popup::ConfirmCloseProject { .. }
                | Popup::ConfirmDiscard
                | Popup::ConfirmTakeover(_)
                | Popup::Push
                | Popup::Conflict
                | Popup::ConfirmDevice(_)
        )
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
    /// 关闭有未保存修改的项目：s 保存并关闭，y 放弃并关闭，Esc 取消
    ConfirmCloseProject {
        id: String,
        name: String,
    },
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
    /// 新设备请求加入（设备指纹）：y 允许，n / Esc 拒绝。宿主机有待确认设备时自动弹出
    ConfirmDevice(String),
}

pub enum GitItem {
    Header(String),
    Change(Change, bool),
}

pub struct App {
    /// 已经完整送到屏幕上的帧数（主循环每画完并刷新一帧加一；读终端事件的线程用它给每个事件盖“采集时刻”的戳）。
    pub frames: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// 当前确认框第一次**完整**画到屏幕上的那一帧的编号。只有在这一帧**之后**才采集到的按键才能确认：
    /// 事件在框画出来之前就已经进了队列（哪怕是下一批才被处理），用户当时根本看不到内容。`None` = 还没完整画出来
    /// （没画过，或者终端太小、内容被挤掉了一部分）。
    pub confirm_frame: Option<u64>,
    /// 确认框画出来时的“内容签名”（推送计划从“正在检查”变成“可推送”之类）：内容变了，之前的确认资格作废，要重新画出来才算。
    pub confirm_sig: String,
    /// 带项目范围的弹窗（提交说明、推送确认、项目列表）打开时的 (活动项目, 项目列表)：之后任何一方变了，弹窗就不再对得上。
    popup_scope: Option<(Option<String>, Vec<String>)>,
    /// 采集时已显示帧数小于它的按键都是弹窗被**主动关掉之前**按下的（事件循环里的校验关的，不是这个按键触发的）：
    /// 用户按它时看的是那个弹窗，不能落到弹窗背后的普通命令上。
    stale_before: u64,
    deferred_output: Option<Popup>,
    /// 刚在确认框里决定过的设备指纹：宿主机状态清掉待确认项要晚几毫秒，期间不能把同一个请求再弹出来
    device_decided: Option<String>,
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
    /// 编辑缓冲对应的 `EditState::disk_generation`
    disk_generation: u64,
    /// 当前编辑缓冲属于哪个项目的哪个文件：缓冲的内容只允许同步给它自己的文件（项目被别处关了、切了标签之后，旧内容不能写进别的文件）。
    editing: Option<(String, String)>,
    /// 上一次按“切项目要跟着换 AI 会话”处理过的活动项目
    seen_project: Option<String>,
}

impl App {
    pub fn new(dir: PathBuf, mut settings: Settings, cjk: bool, notify: Notify) -> Self {
        let registry = ProjectRegistry::from_saved(&settings.projects);
        // 控制台界面没有导入对话框：旧版根目录配置在启动时扫描一次并全部导入
        if !settings.legacy_roots.is_empty() {
            let roots: Vec<PathBuf> = settings
                .legacy_roots
                .iter()
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
                .collect();
            for p in rd_host::projects::scan(&roots) {
                let _ = registry.open(p.dir());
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
            frames: Default::default(),
            confirm_frame: None,
            confirm_sig: String::new(),
            popup_scope: None,
            stale_before: 0,
            deferred_output: None,
            device_decided: None,
            prefix: false,
            message: None,
            quit: false,
            cjk,
            rects: vec![],
            mode: Mode::Wide,
            editor: None,
            live_rev: 0,
            disk_generation: 0,
            editing: None,
            seen_project: None,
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
        self.running = Some(Running::start(
            &self.dir,
            &self.settings,
            self.projects.clone(),
            move || notify(),
        )?);
        Ok(())
    }

    pub fn has_unsaved(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.dirty) || self.wb.has_unsaved()
    }

    pub fn busy(&self) -> bool {
        self.has_unsaved()
            || self
                .running
                .as_ref()
                .is_some_and(|r| r.running_sessions() > 0 || !r.status().devices.is_empty())
    }

    /// 停止宿主机。有会话没能结束时返回告警文字（同时放进 `message`）：退出终端界面时界面不会再重绘，
    /// 调用方要在退回主屏之后把它打印出来，否则用户看不到。
    pub fn stop(&mut self) -> Option<String> {
        self.terms.sync(None);
        let left = self.running.take()?.stop();
        let warning = self.leftover_warning(left);
        if warning.is_some() {
            self.message = warning.clone();
        }
        warning
    }

    pub fn leftover_warning(&self, left: usize) -> Option<String> {
        (left > 0).then(|| format!("{} {left} {}", self.t("宿主机已停止，但有", "Host stopped, but"), self.t("个会话没能结束，进程可能还在运行：请在系统里检查并手动结束", "session(s) could not be ended and may still be running: check and end them by hand")))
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

    /// 推进工作台。文件树会自动刷新、行号会挪动：按路径保住选中项，
    /// 免得随后的删除、改名落到别的条目上。
    pub fn tick_workbench(&mut self) {
        let selected = self.tree.selected();
        let keep = selected.and_then(|i| self.wb.tree_rows().get(i).map(|r| r.rel.clone()));
        self.wb.tick();
        if let Some(rel) = keep {
            if let Some(i) = self.wb.tree_rows().iter().position(|r| r.rel == rel) {
                self.tree.select(Some(i));
            }
        }
        self.validate_editor();
    }

    pub fn tree_rows(&mut self) -> Vec<TreeRow> {
        let rows = self.wb.tree_rows();
        clamp(&mut self.tree, rows.len());
        rows
    }

    pub fn git_items(&mut self) -> Vec<GitItem> {
        let (staged, unstaged) = self.wb.change_groups();
        let mut v = Vec::new();
        for (title, list, is_staged) in [
            (self.t("暂存的更改", "Staged Changes"), staged, true),
            (self.t("更改", "Changes"), unstaged, false),
        ] {
            if list.is_empty() {
                continue;
            }
            v.push(GitItem::Header(format!("{title} {}", list.len())));
            v.extend(list.into_iter().map(|c| GitItem::Change(c, is_staged)));
        }
        clamp(&mut self.git, v.len());
        if matches!(
            self.git.selected().and_then(|i| v.get(i)),
            Some(GitItem::Header(_))
        ) {
            move_sel(&mut self.git, &v, 1);
        }
        v
    }

    // ───────────── 输入 ─────────────

    // 已结束的会话仍挂接以便回看输出，但不能再接收输入。
    pub fn terminal_running(&self) -> bool {
        self.terms
            .active_id()
            .and_then(|id| self.running.as_ref()?.state.mgr.get(id))
            .is_some_and(|session| session.is_running())
    }

    /// 终端尺寸变了：确认框的布局要重算，之前“完整显示”的判断作废，等新尺寸下重新完整画出来才接受确认。
    pub fn on_resize(&mut self) {
        self.confirm_frame = None;
    }

    /// 丢弃在下一帧完整画出之前已排进队列的输入事件。
    fn drop_queued_input(&mut self) {
        self.stale_before = self.frames.load(std::sync::atomic::Ordering::SeqCst) + 1;
    }

    /// 一个主循环帧画完并刷新到终端之后调用。
    pub fn frame_flushed(&self) {
        self.frames
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// 同步调用的场景（测试、没有读线程）：按键就是“此刻”采集的。
    #[cfg(test)]
    pub fn on_key(&mut self, k: KeyEvent) {
        let now = self.frames.load(std::sync::atomic::Ordering::SeqCst);
        self.on_key_at(k, now);
    }

    /// `captured`：读终端事件的线程采集这个按键时已经完整显示的帧数。
    pub fn on_key_at(&mut self, k: KeyEvent, captured: u64) {
        if k.kind == KeyEventKind::Release {
            return;
        }
        // 弹窗是在别的项目里打开的（手机把项目关了、换了项目）：先关掉，**这次按键也一起丢掉**——
        // 用户按它的时候看的是那个弹窗，不能让它落到弹窗背后的普通命令上（比如项目列表里的 `x` 变成结束当前终端会话）
        if self.validate_popup() {
            return;
        }
        // 弹窗已经被事件循环主动关掉了（`validate_popup` 在 `wb.tick()` 之后调用）：关掉之前采集的按键一律丢弃
        if captured < self.stale_before {
            return;
        }
        let before = self.confirm_kind();
        if before.is_some() {
            // 带 Shift 以外任何修饰键（Ctrl / Alt / Super / Hyper / Meta）的组合都不是确认：`Ctrl-Y` `Super-Y` 不能当成 `y`（所有确认框一致，唯一的入口）
            if !(k.modifiers - KeyModifiers::SHIFT).is_empty() {
                return;
            }
            // 确认框要等“完整画出来之后才采集到的”按键：框出现之前或刚出现、还没画出来时就已经进了队列的按键
            // （同一批里、甚至下一批才被处理的）用户当时看不到内容，不能替他确认；按住不放的重复按键也不算。
            // Esc 永远可以取消。
            let armed = self.confirm_frame.is_some_and(|f| captured >= f);
            let cancel = k.code == KeyCode::Esc && k.kind == KeyEventKind::Press;
            if !cancel && (!armed || k.kind == KeyEventKind::Repeat) {
                return;
            }
        }
        let had_popup = self.popup.is_some();
        self.dispatch_key(k);
        // 弹窗是被这个按键关掉的：之前就已排在队列里的、同一次长按的重复键（普通终端里和第一次按键没有区别）
        // 不能落到弹窗背后的普通命令上（帮助页里长按 `q` 变成退出宿主机，输出页里的 `x` 变成结束当前会话）。
        // Esc / Enter 不算：它们没有对应的破坏性普通命令。
        if had_popup && self.popup.is_none() && matches!(k.code, KeyCode::Char(_)) {
            self.drop_queued_input();
        }
        let after = self.confirm_kind();
        if after.is_some() && after != before {
            self.confirm_frame = None; // 新出现的确认框：要等它完整画出来之后才接受确认
        }
    }

    /// 当前弹窗若是“按一下键就会做危险事”的确认框，返回它的种类。
    fn confirm_kind(&self) -> Option<std::mem::Discriminant<Popup>> {
        self.popup
            .as_ref()
            .filter(|p| p.needs_sight())
            .map(std::mem::discriminant)
    }

    fn dispatch_key(&mut self, k: KeyEvent) {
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

    #[cfg(test)]
    pub fn on_paste(&mut self, text: &str) {
        let now = self.frames.load(std::sync::atomic::Ordering::SeqCst);
        self.on_paste_at(text, now);
    }

    /// `captured`：读终端事件的线程采集这段粘贴时已经完整显示的帧数（和按键一样）。
    pub fn on_paste_at(&mut self, text: &str, captured: u64) {
        if self.validate_popup() || captured < self.stale_before {
            return; // 弹窗刚因项目变化关掉：这段粘贴是写给它的（或在它关掉之前采集的），不能落到背后的编辑器 / 终端
        }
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
            // 前缀键连按两次：普通终端里第二个前缀被解成 Ctrl-5，不能只认 Ctrl-]
            if keys::is_prefix(&k) && self.terminal_running() {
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
            'g' => {
                self.side = if self.side == Side::Files {
                    Side::Git
                } else {
                    Side::Files
                }
            }
            't' => self.new_session(),
            'o' => self.next_tool(),
            'n' => self.cycle_session(1),
            'N' => self.cycle_session(-1),
            'x' => self.close_session(),
            's' => self.popup = Some(Popup::Status),
            'p' => self.open_scoped(Popup::Projects(self.wb.selected().unwrap_or(0))),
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
        // 空闲检查与封闭创建入口是同一个原子动作：决定退出之后，同一批事件里后面的 `t`（新建会话）、
        // 后台的接管都拿不到许可，不会刚建出来就被收尾结束掉
        if self.busy() || !self.close_host_if_idle() {
            self.popup = Some(Popup::ConfirmQuit);
        } else {
            self.quit = true;
        }
    }

    fn close_host_if_idle(&self) -> bool {
        match &self.running {
            None => true,
            Some(r) => r.status().devices.is_empty() && r.state.mgr.close_if_idle(),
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
        let project = self
            .wb
            .active_project_id()
            .and_then(|id| self.wb.project_by_id(id))
            .map(|p| p.name.clone());
        self.terms
            .create_in(TermSlot::Ai, &host, cwd, project, project_id);
        self.message = self.terms.error.clone();
        if self.terms.error.is_none() {
            self.focus = Pane::Terminal;
        }
    }

    fn next_tool(&mut self) {
        let Some(host) = self.running.as_ref().map(|r| r.state.clone()) else {
            return;
        };
        let names = Terminals::tool_names(&host);
        if let Some(i) = names.iter().position(|n| *n == self.terms.tool) {
            self.terms.tool = names[(i + 1) % names.len()].clone();
        } else if let Some(n) = names.first() {
            self.terms.tool = n.clone();
        }
    }

    fn cycle_session(&mut self, d: i64) {
        let Some(host) = self.running.as_ref().map(|r| r.state.clone()) else {
            return;
        };
        let list = self.sessions_in_project(&host);
        if list.is_empty() {
            return;
        }
        let cur = self
            .terms
            .active_id()
            .and_then(|id| list.iter().position(|s| s.id == id))
            .unwrap_or(0) as i64;
        let next = (cur + d).rem_euclid(list.len() as i64) as usize;
        self.terms.attach(list[next].id, &host);
    }

    fn close_session(&mut self) {
        let (Some(host), Some(id)) = (
            self.running.as_ref().map(|r| r.state.clone()),
            self.terms.active_id(),
        ) else {
            return;
        };
        if let Some(e) = self.terms.close(id, &host) {
            self.message = Some(format!(
                "{}：{e}",
                self.t(
                    "结束会话失败，记录已保留",
                    "Failed to end the session; record kept"
                )
            ));
        }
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
    pub(crate) fn project_dirty(&self, id: &str) -> bool {
        // 编辑缓冲的脏稿只算它自己所属的那个项目（不是“当前项目”）：缓冲和工作区分家之后不能算到别的项目头上
        let editor_dirty = self.editing.as_ref().is_some_and(|(pid, _)| pid == id)
            && self.editor.as_ref().is_some_and(|e| e.dirty);
        editor_dirty || self.wb.project_has_unsaved(id)
    }

    fn open_project_path(&mut self, raw: &str) {
        // 打开目录会换掉（或重建）编辑缓冲：有未保存的修改先要处理，不能没保存、没确认就丢
        if !self.guard_unsaved() {
            return;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            self.message = Some(self.t("请输入项目目录路径", "Enter a folder path").into());
            return;
        }
        let mut path = PathBuf::from(trimmed);
        if trimmed == "~" || trimmed.starts_with("~/") {
            if let Some(home) = rd_host::home_dir() {
                path = if trimmed == "~" {
                    home
                } else {
                    home.join(&trimmed[2..])
                };
            }
        }
        match self.wb.open_dir(&path) {
            Ok(p) => {
                self.persist_projects();
                self.editor = None;
                self.editing = None;
                self.tree.select(Some(0));
                self.popup = None;
                self.message = Some(format!(
                    "{}：{}",
                    self.t("已打开项目", "Opened project"),
                    p.name
                ));
            }
            Err(e) => {
                self.message = Some(format!(
                    "{}：{}",
                    self.t("无法打开目录", "Cannot open folder"),
                    rd_workbench::lang::error(&e)
                ));
            }
        }
    }

    fn close_project_now(&mut self, id: &str) {
        let was_active = self.wb.active_project_id() == Some(id);
        let owns_editor = self.editing.as_ref().is_some_and(|(pid, _)| pid == id);
        if let Some(p) = self.wb.close_project(id) {
            self.persist_projects();
            if owns_editor {
                // 只有关的是编辑缓冲所属的项目才丢缓冲（调用方已经为它确认过）；关别的项目不能把这份没保存的修改带走
                self.editor = None;
                self.editing = None;
            }
            if was_active {
                self.tree.select(Some(0));
            }
            self.popup = None;
            self.message = Some(format!(
                "{}：{}",
                self.t("已关闭项目", "Closed project"),
                p.name
            ));
        }
    }

    fn open_project_browser(&mut self) {
        let start = self
            .wb
            .project_dir()
            .or_else(rd_host::home_dir)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        match DirBrowser::new(&start) {
            Ok(b) => self.popup = Some(Popup::BrowseProject(b)),
            Err(e) => {
                self.message = Some(format!(
                    "{}：{}",
                    self.t("无法读取目录", "Cannot read folder"),
                    rd_workbench::lang::render(&e.to_string())
                ))
            }
        }
    }

    fn browse_to(&mut self, dir: &std::path::Path) {
        match DirBrowser::new(dir) {
            Ok(b) => self.popup = Some(Popup::BrowseProject(b)),
            Err(e) => {
                self.message = Some(format!(
                    "{}：{}",
                    self.t("无法读取目录", "Cannot read folder"),
                    rd_workbench::lang::render(&e.to_string())
                ))
            }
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
                    KeyCode::Down | KeyCode::Char('j') => {
                        b.sel = (b.sel + 1).min(b.len().saturating_sub(1))
                    }
                    KeyCode::Enter => {
                        if b.sel == 0 {
                            choose = Some(b.dir.clone());
                        } else if parent.is_some() && b.sel == 1 {
                            nav = parent.clone();
                        } else if let Some(d) = b.dirs.get(b.sel - offset) {
                            nav = Some(d.clone());
                        } else {
                            choose = b.workspaces.get(b.sel - offset - b.dirs.len()).cloned();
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
                    KeyCode::Char('u' | 'U') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                        input.clear()
                    }
                    KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                        input.push(c)
                    }
                    _ => {}
                }
                return;
            }
            Some(Popup::ConfirmCloseProject { id, .. }) => {
                // 打开这个确认的是 `d` / `x`：放弃用不重叠的 `y`，长按 `d` 的重复（普通终端里和第一次按键没有区别）不能放弃修改；
                // Ctrl / Alt 组合不算（Ctrl-D 是“文件结束”，不是确认）
                if k.modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                {
                    return;
                }
                match k.code {
                    KeyCode::Char('s' | 'S') => {
                        let id = id.clone();
                        if self.wb.active_project_id() == Some(id.as_str()) {
                            self.sync_editor_text();
                        }
                        let failed = self.wb.save_project(&id);
                        if failed.is_empty() {
                            self.close_project_now(&id); // 当前项目的编辑缓冲由它清理；关别的项目不碰当前缓冲
                        } else {
                            let detail = failed
                                .into_iter()
                                .map(|(rel, e)| format!("{rel}: {e}"))
                                .collect::<Vec<_>>()
                                .join("; ");
                            self.message = Some(format!(
                                "{}：{detail}",
                                self.t("保存失败，项目未关闭", "Save failed; project not closed")
                            ));
                            self.popup = None;
                        }
                    }
                    KeyCode::Char('y' | 'Y') => {
                        let id = id.clone();
                        self.close_project_now(&id); // 当前项目的编辑缓冲由它清理；关别的项目不碰当前缓冲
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
                            self.message = Some(
                                self.t("提交说明不能为空", "The commit message is empty")
                                    .into(),
                            );
                        } else if self.wb.git_commit(m) {
                            self.popup = None;
                            self.message = None;
                        } else if self.wb.commit_base_pending() {
                            self.message = Some(
                                self.t(
                                    "正在读取暂存区，请再按一次 Enter",
                                    "Reading the index, press Enter again",
                                )
                                .into(),
                            );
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
                    KeyCode::Char('y' | 'Y') if can_push => {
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
                        // 弹窗开着时项目被别处关了：当前标签已经不是发生冲突的那个文件，覆盖会写进别的文件
                        if self.editor_targets_active_tab() {
                            self.sync_editor_text();
                            match self.wb.save_edit(true) {
                                SaveResult::Saved => self.after_saved(),
                                SaveResult::Conflict => {
                                    self.message = Some(
                                        self.t("仍然冲突，请重试", "Still conflicting, try again")
                                            .into(),
                                    )
                                }
                                SaveResult::Error(e) => self.message = Some(e),
                                // 只有远程项目会给出，终端界面只开本机项目
                                SaveResult::Pending => {}
                            }
                        } else {
                            self.message = Some(self.t("这份编辑所属的文件已不在当前工作区，没有覆盖任何文件（Esc 放弃）", "This edit's file is no longer in the workspace; nothing was overwritten (Esc discards)").into());
                        }
                        self.popup = None;
                    }
                    KeyCode::Char('r' | 'R') => {
                        self.discard_editor_and_its_edit();
                        self.popup = None;
                    }
                    KeyCode::Esc | KeyCode::Char('c' | 'n') => self.popup = None,
                    _ => {}
                }
                return;
            }
            Some(Popup::ConfirmDiscard) => {
                if matches!(k.code, KeyCode::Char('y' | 'Y')) {
                    self.discard_editor_and_its_edit();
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
                    KeyCode::Down | KeyCode::Char('j') => {
                        *sel = (*sel + 1).min(n.saturating_sub(1))
                    }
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
                    if let (Some(host), Assess::Takeable { caveats }) = (
                        self.running.as_ref().map(|r| r.state.clone()),
                        assess(&info),
                    ) {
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
        if let Some(Popup::ConfirmDevice(fp)) = &self.popup {
            // 只有 y 放行；n、Esc 拒绝；其他键不动它（不能让误触替用户放行或拒绝）
            let allow = match k.code {
                KeyCode::Char('y' | 'Y') => Some(true),
                KeyCode::Esc | KeyCode::Char('n' | 'N') => Some(false),
                _ => None,
            };
            if let Some(allow) = allow {
                let fp = fp.clone();
                if let Some(r) = &self.running {
                    r.state.confirm_device(&fp, allow);
                }
                self.device_decided = Some(fp);
                self.popup = None;
            }
            return;
        }
        match (&mut self.popup, k.code) {
            (Some(Popup::ConfirmQuit), KeyCode::Char('y' | 'Y')) => self.quit = true,
            (Some(Popup::ConfirmQuit), _) => self.popup = None, // 提示写的是“其他键取消”，就真的取消
            (Some(Popup::Projects(i)), KeyCode::Up | KeyCode::Char('k')) => {
                *i = i.saturating_sub(1)
            }
            (Some(Popup::Projects(i)), KeyCode::Down | KeyCode::Char('j')) => {
                *i = (*i + 1).min(n_projects.saturating_sub(1))
            }
            (Some(Popup::Projects(_)), KeyCode::Char('a' | 'A' | 'o' | 'O')) => {
                self.open_project_browser();
            }
            // 关闭项目：`d` / Delete。不再用 `x`——弹窗关掉之后，按住的 `x` 重复字节就是普通命令“结束当前会话”
            (Some(Popup::Projects(i)), KeyCode::Char('d' | 'D') | KeyCode::Delete) => {
                let i = *i;
                if let Some(p) = self.wb.projects().get(i).cloned() {
                    let id = p.id.clone();
                    if self.project_dirty(&id) {
                        self.popup = Some(Popup::ConfirmCloseProject { id, name: p.name });
                    } else {
                        self.close_project_now(&id);
                        self.drop_queued_input();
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
            (_, KeyCode::Esc | KeyCode::Char('q' | 'n' | 'N' | '?'))
            | (Some(Popup::Status | Popup::Help), KeyCode::Enter) => self.popup = None,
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
                let Some(row) = self.tree.selected().and_then(|i| rows.get(i)) else {
                    return;
                };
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
                    KeyCode::Left | KeyCode::Char('h') if row.is_dir && row.expanded => {
                        self.wb.toggle_dir(&row.rel)
                    }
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
                            let paths: Vec<String> = std::iter::once(c.path.clone())
                                .chain(c.orig.clone())
                                .collect();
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
                            self.message = Some(
                                self.t(
                                    "没有已暂存的更改：先用空格暂存",
                                    "Nothing staged: press Space on a file first",
                                )
                                .into(),
                            );
                        } else {
                            self.wb.begin_commit(); // 记下此刻的暂存内容 / 分支 / HEAD：提交只作用在用户看到的这一份
                            self.open_scoped(Popup::Commit(String::new()));
                        }
                    }
                    KeyCode::Char('P') => {
                        self.wb.request_push_plan();
                        self.open_scoped(Popup::Push);
                    }
                    _ => {}
                }
            }
        }
    }

    fn viewer_key(&mut self, k: KeyEvent) {
        let page = self
            .rects
            .iter()
            .find(|(p, _)| *p == Pane::Viewer)
            .map_or(10, |(_, r)| r.height.saturating_sub(4) as usize)
            .max(1);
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
            self.wb
                .set_active((self.wb.active() as i64 + d).rem_euclid(n) as usize);
            self.scroll = (0, 0);
        }
    }

    /// 要离开正在编辑的文件（打开别的文件、切项目、关标签页）前调用：没改动就直接退出编辑，有未保存的修改就拒绝并提示。
    fn guard_unsaved(&mut self) -> bool {
        match &self.editor {
            Some(e) if e.dirty => {
                self.message = Some(
                    self.t(
                        "有未保存的修改：Ctrl-S 保存，或 Esc 放弃",
                        "Unsaved changes: Ctrl-S to save, Esc to discard",
                    )
                    .into(),
                );
                false
            }
            Some(_) => {
                self.wb.end_edit_if_clean();
                self.editor = None;
                self.editing = None;
                true
            }
            None => true,
        }
    }

    fn begin_edit(&mut self) {
        match self.wb.begin_edit() {
            Ok(()) => {
                let text = self
                    .wb
                    .active_tab()
                    .and_then(|t| t.edit.as_ref())
                    .map(|e| e.text.clone())
                    .unwrap_or_default();
                let buf = TextBuffer::from_text(&text);
                self.live_rev = buf.rev;
                self.disk_generation = self
                    .wb
                    .active_tab()
                    .and_then(|t| t.edit.as_ref())
                    .map_or(0, |e| e.disk_generation());
                self.editing = self
                    .wb
                    .active_project_id()
                    .map(str::to_string)
                    .zip(self.wb.active_tab().map(|t| t.rel.clone()));
                self.editor = Some(buf);
                self.message = None;
            }
            Err(e) => self.message = Some(rd_workbench::lang::render(&e)),
        }
    }

    /// 把编辑缓冲写回工作台的编辑状态，保存要用。
    fn sync_editor_text(&mut self) {
        if !self.editor_targets_active_tab() {
            return;
        }
        if let (Some(buf), Some(edit)) = (
            &self.editor,
            self.wb.active_tab_mut().and_then(|t| t.edit.as_mut()),
        ) {
            edit.text = buf.to_text();
        }
    }

    /// 工作台变了（别处关了项目、切了项目）之后校验编辑缓冲的归属：它的项目和文件已经不是当前的了，
    /// 缓冲是干净的就退出；有未保存的内容就保留（不丢），提示它已经没有归属、不能保存，Esc 放弃。
    pub fn validate_editor(&mut self) {
        if self.editor.is_none() {
            return;
        }
        if self.editor_targets_active_tab() {
            self.follow_disk();
            return;
        }
        if self.editor.as_ref().is_some_and(|e| e.dirty) {
            if self.message.is_none() {
                self.message = Some(self.t("这份编辑所属的文件已不在当前工作区：内容还留着，但不能保存，Esc 放弃", "This edit's file is no longer in the workspace: content is kept but cannot be saved; Esc discards").into());
            }
        } else {
            self.editor = None;
            self.editing = None;
        }
    }

    /// 工作台把编辑缓冲换成了磁盘上的新内容：自己这份跟着换（光标留在原处），
    /// 否则下次保存会把旧内容写回去。
    fn follow_disk(&mut self) {
        let Some(old) = &self.editor else { return };
        match self.wb.active_tab().and_then(|t| t.edit.as_ref()) {
            Some(e) if e.disk_generation() != self.disk_generation => {
                self.disk_generation = e.disk_generation();
                let mut buf = TextBuffer::from_text(&e.text);
                buf.row = old.row.min(buf.lines.len() - 1);
                buf.col = old.col.min(buf.lines[buf.row].chars().count());
                buf.top = old.top;
                buf.left = old.left;
                self.live_rev = buf.rev;
                self.editor = Some(buf);
            }
            Some(_) => {}
            // 文件变得不能编辑了（工作台只在没有未保存修改时这么做）
            None => {
                self.editor = None;
                self.editing = None;
            }
        }
    }

    /// 打开一个带项目范围的弹窗，并记下此刻的活动项目和项目列表。
    pub(crate) fn open_scoped(&mut self, p: Popup) {
        self.popup_scope = Some((
            self.wb.active_project_id().map(str::to_string),
            self.wb.projects().iter().map(|p| p.id.clone()).collect(),
        ));
        self.popup = Some(p);
    }

    /// 提交说明、推送确认、项目列表只属于打开它们时的项目：活动项目变了（别处关了项目）就关掉并说明；
    /// 项目列表还要看列表本身有没有变——它按下标选项目，列表一变，下标指向的就是别的项目。
    /// 提交说明和推送确认不看列表变化：手机多开一个项目不该让正在写的提交说明丢掉。
    /// 返回是否关掉了一个弹窗（调用方据此丢掉这次输入）。
    pub fn validate_popup(&mut self) -> bool {
        let list_matters = matches!(self.popup, Some(Popup::Projects(_)));
        if !matches!(
            self.popup,
            Some(Popup::Commit(_) | Popup::Push | Popup::Projects(_))
        ) {
            return false;
        }
        let now_active = self.wb.active_project_id().map(str::to_string);
        let ok = self.popup_scope.as_ref().is_some_and(|(pid, ids)| {
            *pid == now_active
                && (!list_matters || ids.iter().eq(self.wb.projects().iter().map(|p| &p.id)))
        });
        if ok {
            return false;
        }
        self.popup = None;
        self.popup_scope = None;
        self.drop_queued_input();
        self.message = Some(
            self.t(
                "项目已变化，这个弹窗已关闭",
                "The project changed; the popup was closed",
            )
            .into(),
        );
        true
    }

    /// 放弃编辑缓冲。工作台里的编辑状态只在缓冲确实属于当前标签时才一起放弃：
    /// 缓冲成了孤儿（所属项目被别处关了）时，当前标签是别的文件，它自己的未保存修改不能被连带丢掉。
    fn discard_editor_and_its_edit(&mut self) {
        if self.editor_targets_active_tab() {
            self.wb.discard_edit();
        }
        self.editor = None;
        self.editing = None;
    }

    /// 编辑缓冲是不是属于当前项目的当前文件。
    fn editor_targets_active_tab(&self) -> bool {
        self.editing.as_ref().is_some_and(|(id, rel)| {
            self.wb.active_project_id() == Some(id.as_str())
                && self.wb.active_tab().is_some_and(|t| &t.rel == rel)
        })
    }

    fn after_saved(&mut self) {
        if let Some(e) = &mut self.editor {
            e.dirty = false;
        }
        self.message = Some(self.t("已保存", "Saved").into());
    }

    fn editor_key(&mut self, k: KeyEvent) {
        let page = self
            .rects
            .iter()
            .find(|(p, _)| *p == Pane::Viewer)
            .map_or(10, |(_, r)| r.height.saturating_sub(4) as usize)
            .max(1);
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && k.code == KeyCode::Char('s') {
            if !self.editor_targets_active_tab() {
                self.message = Some(self.t("这份编辑所属的文件已不在当前工作区，不能保存（Esc 放弃）", "This edit's file is no longer in the workspace; cannot save (Esc discards)").into());
                return;
            }
            self.sync_editor_text();
            match self.wb.save_edit(false) {
                SaveResult::Saved => self.after_saved(),
                SaveResult::Conflict => self.popup = Some(Popup::Conflict),
                SaveResult::Error(e) => self.message = Some(e),
                SaveResult::Pending => {}
            }
            return;
        }
        if k.code == KeyCode::Esc {
            if self.editor.as_ref().is_some_and(|e| e.dirty) {
                self.popup = Some(Popup::ConfirmDiscard);
            } else {
                self.wb.end_edit_if_clean();
                self.editor = None;
                self.editing = None;
            }
            return;
        }
        let Some(e) = &mut self.editor else { return };
        match k.code {
            KeyCode::Char(c) if !ctrl && !k.modifiers.contains(KeyModifiers::ALT) => {
                e.insert_char(c)
            }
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
        let (lines, text) = (buf.lines.clone(), buf.to_text());
        if !self.editor_targets_active_tab() {
            return;
        }
        if let Some(edit) = self.wb.active_tab_mut().and_then(|t| t.edit.as_mut()) {
            // 工作台的编辑状态是“有没有未保存修改”的唯一依据（保存、脏项目判断、远程关闭的保护都看它）：
            // 每次改动都同步，不能只在保存时才写回——否则键盘输入和粘贴对它都是不可见的
            edit.text = text;
            edit.live.on_change(lines);
        }
    }

    /// 当前项目可见的会话：属于活动项目的，加上来源不明的（手机等创建的），以及当前挂接的。
    pub fn sessions_in_project(
        &self,
        host: &rd_host::HostState,
    ) -> Vec<rd_host::session::SessionInfo> {
        let active = self.terms.active_id();
        let pid = self.wb.active_project_id();
        Terminals::sessions(host)
            .into_iter()
            .filter(|s| {
                let spid = self.terms.meta(s.id).and_then(|m| m.project_id.as_deref());
                spid.is_none() || spid == pid || active == Some(s.id)
            })
            .collect()
    }

    /// 每帧调用：接管完成后打开并切到对应项目；切项目时右侧 AI 栏跟着换（与桌面界面规则一致）。
    pub(crate) fn follow_project_session(&mut self) {
        // 接管完成的结果：恢复出的会话属于原进程工作目录，界面要打开/切到那个项目
        if let Some((sid, cwd, should_switch)) = self.terms.take_taken() {
            if !cwd.is_empty() {
                let dir = PathBuf::from(&cwd);
                if dir.is_dir() {
                    let opened = if should_switch {
                        self.wb.open_dir(&dir)
                    } else {
                        self.projects.open(&dir)
                    };
                    match opened {
                        Ok(proj) => {
                            self.terms
                                .bind_project(sid, proj.id.clone(), proj.name.clone(), dir);
                            self.persist_projects();
                            if should_switch
                                && self.wb.active_project_id() != Some(proj.id.as_str())
                            {
                                if let Some(i) = self.wb.project_index(&proj.id) {
                                    self.wb.select(Some(i));
                                }
                            }
                            if should_switch {
                                self.editor = None;
                                self.editing = None;
                                self.tree.select(Some(0));
                            }
                        }
                        Err(e) => {
                            self.message = Some(format!(
                                "接管成功，但打开项目目录失败：{}",
                                rd_workbench::lang::render(&e.to_string())
                            ))
                        }
                    }
                }
            }
        }
        let Some(host) = self.running.as_ref().map(|r| r.state.clone()) else {
            self.seen_project = self.wb.active_project_id().map(str::to_string);
            return;
        };
        let target = self.wb.active_project_id().map(str::to_string);
        if self.seen_project == target {
            return;
        }
        self.seen_project = target.clone();
        let project_of =
            |terms: &Terminals, id: u64| terms.meta(id).and_then(|m| m.project_id.clone());
        let current = self
            .terms
            .active_id()
            .map(|id| (id, project_of(&self.terms, id)));
        // 当前会话所属项目已经被别处关掉：继续留在终端里，不能在用户看着它的把会话摘掉
        if current
            .as_ref()
            .and_then(|(_, p)| p.as_deref())
            .is_some_and(|pid| self.wb.project_index(pid).is_none())
        {
            return;
        }
        let sessions: Vec<(u64, Option<String>)> = self
            .terms
            .sessions_for(&host, TermSlot::Ai)
            .iter()
            .map(|s| (s.id, project_of(&self.terms, s.id)))
            .collect();
        // 同桌面端 ai_follow：当前会话已属于目标项目就不动；目标项目有会话挂最新的；否则摘掉属于别的项目的会话；来源不明的会话不动
        let Some(target) = target else { return };
        if current
            .as_ref()
            .is_some_and(|(_, p)| p.as_deref() == Some(target.as_str()))
        {
            return;
        }
        // 目标项目有多个会话时，先挂回上次在那个项目里看的，它没了才挂最新的
        let remembered = self.terms.last_ai_in(&target).filter(|r| {
            sessions
                .iter()
                .any(|(id, p)| id == r && p.as_deref() == Some(target.as_str()))
        });
        if let Some(id) = remembered {
            self.terms.attach_in(TermSlot::Ai, id, &host);
            return;
        }
        if let Some(&(id, _)) = sessions
            .iter()
            .filter(|(_, p)| p.as_deref() == Some(target.as_str()))
            .max_by_key(|(id, _)| *id)
        {
            self.terms.attach_in(TermSlot::Ai, id, &host);
            return;
        }
        if matches!(current, Some((_, Some(_)))) {
            self.terms.detach_in(TermSlot::Ai);
        }
    }

    /// 每轮事件循环调用：git 操作出了结果就提示；失败时弹出 git 与钩子的原始输出。
    /// 宿主机有新设备等着确认就弹出确认框；请求没了（已决定、超时）就收起它。
    /// 别的弹窗开着时不去顶掉它，等它关了再弹（请求 60 秒超时）。
    fn sync_device_confirm(&mut self) {
        let pending = self
            .running
            .as_ref()
            .and_then(|r| r.status().pending_confirm)
            .map(|p| p.fingerprint);
        match (&self.popup, pending) {
            (_, None) => {
                self.device_decided = None;
                if matches!(self.popup, Some(Popup::ConfirmDevice(_))) {
                    self.popup = None;
                }
            }
            (None, Some(fp)) if self.device_decided.as_ref() != Some(&fp) => {
                self.message = None;
                self.popup = Some(Popup::ConfirmDevice(fp));
            }
            (Some(Popup::ConfirmDevice(cur)), Some(fp)) if *cur != fp => {
                // 换了一个待确认的设备（上一个已决定或超时）：重新计“完整看到”
                self.popup = Some(Popup::ConfirmDevice(fp));
                self.confirm_frame = None;
            }
            _ => {}
        }
    }

    pub fn poll_results(&mut self) {
        // 提交说明弹窗不在了（提交、Esc、项目变化关掉）：它记下的暂存状态作废，不能约束以后的提交
        if !matches!(self.popup, Some(Popup::Commit(_))) {
            self.wb.cancel_commit();
        }
        // 上一个结果因为当时有别的弹窗没能显示：弹窗关掉之后补上
        if self.popup.is_none() {
            if let Some(p) = self.deferred_output.take() {
                self.popup = Some(p);
            }
        }
        self.sync_device_confirm();
        let Some(r) = self.wb.last_op.take() else {
            return;
        };
        if !r.ok || r.title == "push" {
            let shown = Popup::Output(r.title, r.ok, r.output);
            // 用户正在输入提交说明、或面对一个确认框：结果不能把它顶掉（输入会丢、确认框会换成别的内容）。先记着，提示一句，弹窗关了再显示
            if self.popup.is_none() || matches!(self.popup, Some(Popup::Output(..))) {
                self.popup = Some(shown);
            } else {
                self.message = Some(self.t("后台操作有了结果，关闭当前弹窗后显示", "A background operation finished; the result shows once this popup is closed").into());
                self.deferred_output = Some(shown);
            }
        } else if r.title == "commit" {
            self.message = Some(self.t("✓ 已提交", "✓ Committed").into());
        }
    }

    pub fn on_mouse_at(&mut self, m: MouseEvent, captured: u64) {
        if self.validate_popup() || captured < self.stale_before || self.popup.is_some() {
            return;
        }
        let pos = Position::new(m.column, m.row);
        let Some(pane) = self
            .rects
            .iter()
            .find(|(_, r)| r.contains(pos))
            .map(|(p, _)| *p)
        else {
            return;
        };
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => self.focus = pane,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = m.kind == MouseEventKind::ScrollUp;
                match pane {
                    Pane::Viewer => {
                        self.scroll.0 = if up {
                            self.scroll.0.saturating_sub(3)
                        } else {
                            self.scroll.0 + 3
                        }
                    }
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
