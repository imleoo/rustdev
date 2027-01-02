use crate::{
    ai_panel, clone_dialog, file_dialog, fonts, panes, preview, quota, remote_ui, shell_panel,
    terminal, widgets,
};
use eframe::egui::{self, Color32, RichText};
use rd_core::account::format_device_code;
use rd_core::proto::{ExternalInfo, ExternalStatus};
fn workspace_dialog() -> rfd::AsyncFileDialog {
    rfd::AsyncFileDialog::new().add_filter("VS Code Workspace", &[rd_host::workspace::EXTENSION])
}

use rd_host::external::Resumable;
#[cfg(test)]
use rd_host::projects::SavedProject;
use rd_host::projects::{Project, ProjectRegistry};
use rd_host::status::{now_unix, AccountState, EventKind, HostStatus, LinkState};
use rd_workbench::{
    engine::Running,
    lang::Language,
    settings::{self, Settings, ThemeMode},
    terminals::{assess, Assess, Caveat, TermSlot, Terminals},
    workbench::SaveResult,
    workbench::{PathResolution, Side, Workbench},
    Notify,
};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{
        mpsc::{self, Receiver},
        Arc,
    },
    time::{Duration, Instant},
};

#[derive(Clone, PartialEq, Eq)]
enum Confirm {
    Stop,
    Quit,
    Leave,
    Restart,
    /// 宿主机离线时点“重试”：重试要重启整个宿主机，会结束正在运行的会话
    Retry,
    /// 安装新版本要退出并重启
    Update,
    KillSession {
        id: u64,
        name: String,
        other_attached: usize,
    },
    CloseProject {
        id: String,
        name: String,
        unsaved: bool,
        /// 项目里正在运行的终端会话数
        sessions: usize,
        /// 有未保存修改时用复选框表达“同时结束会话”
        end_sessions: bool,
    },
    /// 重开的项目有上次结束掉的 AI 对话：问要不要接回
    ResumeAi {
        project: String,
        name: String,
        count: usize,
    },
    /// 启用 agy 额度显示：会改 agy 的 settings.json，先说明再动
    EnableAgyQuota,
}

/// 旧版根目录配置的一次性导入：后台扫描旧 roots，结果出来后让用户勾选。
enum LegacyImport {
    Scanning(Receiver<Vec<Project>>),
    Ready(Vec<(PathBuf, bool)>),
}

/// 双击面板分隔线（靠中栏一侧的边缘 ±6 点）把面板宽度复位到默认值。
/// 状态键与 egui 内部一致：`parent_ui.scope_id().with(id_salt)`。
fn reset_panel_on_dblclick(
    ui: &egui::Ui,
    edge_x: f32,
    rect: &egui::Rect,
    id_salt: &str,
    default_w: f32,
) {
    let hit = ui.input(|i| {
        i.pointer
            .button_double_clicked(egui::PointerButton::Primary)
            && i.pointer.latest_pos().is_some_and(|p| {
                (p.x - edge_x).abs() <= 6.0 && p.y >= rect.top() && p.y <= rect.bottom()
            })
    });
    if !hit {
        return;
    }
    let panel_id = ui.scope_id().with(id_salt);
    if let Some(st) = egui::PanelState::load(ui.ctx(), panel_id) {
        let outer = egui::Rect::from_min_size(
            st.outer_rect.min,
            egui::vec2(default_w, st.outer_rect.height()),
        );
        ui.ctx()
            .data_mut(|d| d.insert_persisted(panel_id, egui::PanelState { outer_rect: outer }));
    }
}

/// 模态对话框开着、键盘焦点不在对话框里时要拿掉的输入：文字、粘贴、输入法、复制剪切、所有按键（含 Esc、Tab）。
/// Esc 另外记成标记交给对话框（见 `widgets::modal_escape_id`）；Tab 在对话框内的焦点移动由 egui 在帧首自己处理，不依赖这里的事件。
fn is_background_input(e: &egui::Event) -> bool {
    matches!(
        e,
        egui::Event::Text(_)
            | egui::Event::Paste(_)
            | egui::Event::Ime(_)
            | egui::Event::Copy
            | egui::Event::Cut
            | egui::Event::Key { .. }
    )
}

/// 对话框里的输入框有焦点时，仍要拦掉的按键：带 ⌘ / Ctrl 的、且不是文本编辑用的（全选、复制粘贴剪切、撤销重做、按词移动 / 删除）。
/// 这些是底层面板的业务快捷键（⌘S 保存、⌘F 查找、⌘W 关标签、⌘P 快速打开……），对话框开着时不该有人响应。
fn is_background_shortcut(e: &egui::Event) -> bool {
    match e {
        egui::Event::Key { key, modifiers, .. }
            if modifiers.command || modifiers.ctrl || modifiers.mac_cmd =>
        {
            use egui::Key::*;
            !matches!(
                key,
                A | C
                    | V
                    | X
                    | Z
                    | Y
                    | ArrowLeft
                    | ArrowRight
                    | ArrowUp
                    | ArrowDown
                    | Home
                    | End
                    | Backspace
                    | Delete
            )
        }
        _ => false,
    }
}

/// 键盘焦点是不是落在某个对话框（前景层）里的控件上：是的话，输入是给它的，不拦。
fn focus_is_in_a_dialog(ctx: &egui::Context) -> bool {
    ctx.memory(|m| m.focused())
        .and_then(|id| ctx.read_response(id))
        .is_some_and(|r| r.layer_id.order == egui::Order::Foreground)
}

/// 桌面端键盘焦点区域（独立于 Linux 控制台的 `rd_workbench::layout::Pane`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DesktopFocus {
    Explorer,
    Editor,
    BottomShell,
    RightAi,
}

/// 审查导航的后退栈条目：跳到别处看时记录从哪来的
enum NavOrigin {
    /// 从某个终端会话（右栏 AI 或底部 Shell）跳到了源码
    Terminal { session_id: u64, slot: TermSlot },
    /// 从 diff 标签跳到了源码
    Diff {
        project_id: Option<String>,
        rel: String,
        staged: bool,
        hunk: usize,
    },
}

impl DesktopFocus {
    pub(crate) fn is_terminal(self) -> bool {
        matches!(self, Self::BottomShell | Self::RightAi)
    }
}

/// 本帧生效的桌面布局（临时缩放折叠不修改用户的 `pref_*` 偏好）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct EffectiveLayout {
    pub(crate) show_left: bool,
    pub(crate) show_right: bool,
    pub(crate) show_bottom: bool,
    pub(crate) bottom_full_center: bool,
    pub(crate) compact: bool,
}

const ACTIVITY_BAR_W: f32 = 48.0;
const LEFT_MIN_W: f32 = 160.0;
const LEFT_DEFAULT_W: f32 = 200.0;
const RIGHT_MIN_W: f32 = 300.0;
const RIGHT_DEFAULT_W: f32 = 360.0;
const CENTER_MIN_W: f32 = 480.0;
const BOTTOM_DEFAULT_H: f32 = 220.0;

/// 侧栏能拖到多宽：不能把中栏挤到 `CENTER_MIN_W` 以下。`other` 是另一侧已占的宽度（活动栏 + 另一侧栏），
/// `cap` 是这一侧自己的上限；窗口太窄放不下时仍保证不小于自己的最小宽度。
fn side_panel_max(window_w: f32, other: f32, own_min: f32, cap: f32) -> f32 {
    (window_w - other - CENTER_MIN_W).max(own_min).min(cap)
}

pub(crate) fn compute_desktop_layout(
    width: f32,
    height: f32,
    pref_left: bool,
    pref_right: bool,
    pref_bottom: bool,
    bottom_max: bool,
    focus: DesktopFocus,
) -> EffectiveLayout {
    let min_three = ACTIVITY_BAR_W + LEFT_MIN_W + CENTER_MIN_W + RIGHT_MIN_W; // 984
    let min_two_right = CENTER_MIN_W + RIGHT_MIN_W; // 780
    let min_two_left = ACTIVITY_BAR_W + LEFT_MIN_W + CENTER_MIN_W; // 684

    let (show_left, show_right, compact) = if width >= min_three {
        (pref_left, pref_right, false)
    } else if width >= min_two_right {
        // 空间不够三栏时先收左栏；如果用户当前正聚焦左栏，保留左栏而临时收右栏
        if pref_left && pref_right {
            if focus == DesktopFocus::Explorer {
                (true, false, false)
            } else {
                (false, true, false)
            }
        } else {
            (pref_left, pref_right, false)
        }
    } else if width >= min_two_left {
        if focus == DesktopFocus::Explorer && pref_left {
            (true, false, true)
        } else {
            (false, false, true)
        }
    } else {
        (false, false, true)
    };

    let short_height = height < 520.0;
    let (show_bottom, bottom_full_center) = if !pref_bottom {
        (false, false)
    } else if short_height {
        if focus == DesktopFocus::BottomShell {
            (true, true)
        } else {
            (false, false)
        }
    } else {
        (true, bottom_max)
    };

    EffectiveLayout {
        show_left,
        show_right,
        show_bottom,
        bottom_full_center,
        compact,
    }
}

/// 系统文件对话框的用途；结果回来时按它处理。弹出时记下当时的项目，回来时换了项目就作废。
enum Picking {
    OpenFolder,
    ScanRoot,
    CloneParent,
    OpenFile { dir: PathBuf },
    SaveAs { dir: PathBuf, rel: String },
}

pub struct App {
    /// 正在打开着的系统对话框；同一时间只开一个
    picking: Option<(Picking, std::sync::mpsc::Receiver<Option<PathBuf>>)>,
    dir: PathBuf,
    /// 关项目时结束掉、还能接回的 AI 对话
    ended_ai: Vec<ended_ai::Ended>,
    /// 本次运行里选了“以后再说”的项目路径
    ended_ai_later: HashSet<String>,
    /// 认出一个会话里可接回的对话；测试里换成假的
    resumable_of: fn(&rd_host::HostState, &rd_host::session::Session) -> Vec<Resumable>,
    /// 已保存的、当前运行所用的配置
    saved: Settings,
    /// 设置面板里正在编辑的
    draft: Settings,
    /// 设置面板里添加“手机可发现根目录”的输入框
    root_input: String,
    /// 与宿主机进程共享的已打开项目注册表
    projects: Arc<ProjectRegistry>,
    /// 旧配置迁移状态
    legacy_import: Option<LegacyImport>,
    /// 终端里有多行粘贴在等确认（上一帧终端报告的）
    paste_pending: bool,
    running: Option<Running>,
    cjk: bool,
    /// 系统有没有可用的中文字体
    cjk_font: bool,
    /// (内容, 是否错误)
    message: Option<(String, bool)>,
    confirm: Option<Confirm>,
    allow_close: bool,
    wb: Workbench,
    terms: Terminals,
    side: Side,
    /// 当前键盘焦点所在的桌面区域
    focus: DesktopFocus,
    /// 上一次所在的焦点区域（用于底部 Shell / 右侧 AI 快捷键往返）
    prev_focus: DesktopFocus,
    /// 用户布局偏好（窗口临时缩窄/变矮时不修改）
    pref_left_open: bool,
    pref_right_open: bool,
    /// 需要用户处理的 AI 会话，每帧更新
    attention: std::collections::HashSet<u64>,
    /// 上一次布局里 AI 栏是否显示着：`logic` 里据此判断当前会话算不算“正看着”
    ai_panel_shown: bool,
    /// 发系统通知（标题、正文）。默认什么都不做，[`App::new`] 里换成真的，测试里换成记录器
    system_notify: SystemNotify,
    pref_bottom_open: bool,
    bottom_maximized: bool,
    show_host: bool,
    host_collapsed: bool,
    show_externals: bool,
    /// 正在重命名的会话 `(id, draft_name)`
    rename_session: Option<(u64, String)>,
    /// 快速打开 / 命令面板是否打开及当前输入
    quick_open: bool,
    /// 上次自动保存的时间（自动保存开启时每 2 秒一轮）
    last_auto_save: Option<Instant>,
    /// 审查导航后退栈：从终端或 diff 跳到别处时记录来源，⌘[（Windows/Linux Alt+←）返回
    nav_stack: Vec<NavOrigin>,
    /// 终端路径点击失败的提示与出现时间
    link_notice: Option<(String, Instant)>,
    /// 全局 Toast：（内容，是否错误，出现时间）。`message` 一有新内容就弹出，几秒后自动消失
    toast: Option<(String, bool, Instant)>,
    /// 快速打开 / 命令面板：当前选中的候选项、上次的输入（输入变了就回到第一项）、是不是刚打开（只在首帧聚焦输入框）
    quick_sel: usize,
    quick_last_query: String,
    quick_was_open: bool,
    quick_query: String,
    /// 项目全局内容搜索浮层（⇧⌘F / Ctrl+Shift+F）
    project_search_open: bool,
    project_search_query: String,
    project_search_sel: usize,
    project_search_last_query: String,
    project_search_was_open: bool,
    ui_state: panes::UiState,
    /// 远程项目的打开 / 另存为对话框
    file_dialog: Option<file_dialog::FileDialog>,
    /// 克隆仓库对话框；收到后台时仍保留，直到克隆结束
    clone_dialog: Option<clone_dialog::CloneDialog>,
    web_preview: preview::WebPreview,
    /// 正在确认要不要接管的外部进程
    takeover: Option<ExternalInfo>,
    /// 系统托盘图标：关窗后宿主机在后台继续运行，托盘是唯一入口
    tray: Option<crate::tray::Tray>,
    /// 已经处理过的“再次启动请求显示窗口”的次数（单实例唤醒）
    seen_show_requests: u64,
    /// 上一次设置的托盘提示文字（相同就不再调用系统接口）
    tooltip_cache: String,
    /// 各 AI 工具的订阅额度（后台读取）；测试里不启动，保持 `None`
    quotas: Option<quota::Quotas>,
    /// agy 状态栏桥接（设置里的“显示 agy 额度”开关）的当前状态
    agy_bridge: quota::AgyBridge,
    /// 窄窗口里侧栏单独占满窗口、没有图标栏，要在侧栏顶上放文字切换
    explorer_tabs_inline: bool,
    /// 最近一帧左、右栏的宽度：算另一侧最多能拖多宽时用（也供测试检查）
    panel_widths: (f32, f32),
    /// 账号下另一台宿主机的远程视图（顶部标签栏里的远程标签）
    remote_ui: remote_ui::RemoteUi,
    /// 检查新版本的结果（后台线程回传）；`None` 表示没有在查或还没结果
    update_check: Option<Receiver<crate::update::CheckResult>>,
    /// 这次检查是后台自动发起的：没有新版本或失败都不打扰
    update_quiet: bool,
    /// 上次自动检查的时间
    update_checked: Option<Instant>,
    /// 已下载、等用户点安装的新版本
    update_ready: Option<rd_update::app::Ready>,
    /// 正在安装（后台线程回传结果）
    update_install: Option<Receiver<Result<(), String>>>,
}

use crate::ai_panel::{ai_follow, AiFollow};
use crate::cli_icon;
use crate::ended_ai;

type SystemNotify = Box<dyn Fn(&str, &str)>;

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut app = Self::with_dir(&cc.egui_ctx, settings::dir());
        crate::sysnotify::init();
        app.system_notify = Box::new(crate::sysnotify::send);
        let ctx = cc.egui_ctx.clone();
        app.quotas = Some(quota::Quotas::spawn(
            Arc::new(move || ctx.request_repaint()),
            settings::dir(),
        ));
        app.agy_bridge =
            quota::agy_bridge_state(&quota::agy_settings_path(), &quota::agy_script_path());
        // 自启自愈：程序挪位置 / 重编译后，自启条目自动跟上当前 exe（已正确就不动）
        if app.saved.auto_launch {
            if let Ok(exe) = std::env::current_exe() {
                if !crate::autostart::is_enabled(&exe) {
                    let _ = crate::autostart::set(true);
                }
            }
        }
        // 托盘（主线程创建）：失败只告警——托盘不是引擎的一部分，无托盘时关窗回落到确认退出。
        {
            match crate::tray::build("RustDev") {
                Ok(t) => app.tray = Some(t),
                Err(e) => eprintln!("warning: tray icon unavailable: {e:#}"),
            }
            // 事件到来时立刻放入自有队列并请求重绘；layout 每帧 drain
            let ctx2 = cc.egui_ctx.clone();
            crate::tray::install_handlers(move || ctx2.request_repaint());
        }
        app
    }

    /// 用任意 egui 上下文和配置目录创建（测试里不开窗口也能跑界面）。
    pub fn with_dir(ctx: &egui::Context, dir: PathBuf) -> Self {
        let cjk_font = fonts::install_cjk(ctx);
        // 读配置时的报错也要按语言显示，语言还没读到，先按字体决定
        rd_workbench::lang::set_zh(cjk_font);
        let (saved, load_error) = match Settings::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Settings::default(), Some(format!("{e:#}"))),
        };
        crate::theme::install(ctx, saved.theme);
        let cjk = saved.language.use_zh(cjk_font);
        rd_workbench::lang::set_zh(cjk);
        let notify: Notify = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };
        let registry = ProjectRegistry::from_saved(&saved.projects);
        registry.set_discovery_roots(saved.effective_scan_roots());
        let wb = Workbench::new(registry.clone(), cjk, notify.clone());
        let show_host = saved.server.is_empty(); // 第一次使用：先去填服务器地址
        let mut app = Self {
            ended_ai: ended_ai::load(&dir),
            ended_ai_later: HashSet::new(),
            resumable_of: |host, session| host.external.resumable(&host.tools, session),
            dir,
            draft: saved.clone(),
            saved,
            root_input: String::new(),
            projects: registry,
            legacy_import: None,
            paste_pending: false,
            running: None,
            cjk,
            cjk_font,
            message: None,
            confirm: None,
            allow_close: false,
            wb,
            terms: Terminals::new(notify.clone()),
            remote_ui: remote_ui::RemoteUi::new(notify),
            update_check: None,
            update_quiet: false,
            update_checked: None,
            update_ready: None,
            update_install: None,
            side: Side::Files,
            focus: DesktopFocus::Editor,
            prev_focus: DesktopFocus::Editor,
            pref_left_open: true,
            pref_right_open: true,
            attention: Default::default(),
            ai_panel_shown: false,
            system_notify: Box::new(|_, _| {}),
            pref_bottom_open: false,
            bottom_maximized: false,
            show_host,
            host_collapsed: false,
            show_externals: false,
            rename_session: None,
            quick_open: false,
            last_auto_save: None,
            nav_stack: Vec::new(),
            link_notice: None,
            quick_query: String::new(),
            project_search_open: false,
            project_search_query: String::new(),
            project_search_sel: 0,
            project_search_last_query: String::new(),
            project_search_was_open: false,
            ui_state: panes::UiState::new(),
            file_dialog: None,
            clone_dialog: None,
            picking: None,
            web_preview: preview::WebPreview::default(),
            takeover: None,
            tray: None,
            seen_show_requests: 0,
            tooltip_cache: String::new(),
            quotas: None,
            toast: None,
            quick_sel: 0,
            quick_last_query: String::new(),
            quick_was_open: false,
            agy_bridge: quota::AgyBridge::Unavailable,
            explorer_tabs_inline: false,
            panel_widths: (0.0, 0.0),
        };
        app.start_legacy_import(ctx);
        match load_error {
            Some(e) => app.message = Some((e, true)),
            None if app.saved.auto_start => app.start(ctx),
            None => {}
        }
        app
    }

    fn t(&self, zh: &'static str, en: &'static str) -> &'static str {
        if self.cjk {
            zh
        } else {
            en
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        let mut s = self.saved.clone();
        if let Err(e) = s.validate() {
            self.message = Some((format!("{e:#}"), true));
            return;
        }
        let ctx = ctx.clone();
        match Running::start(&self.dir, &s, self.projects.clone(), move || {
            ctx.request_repaint()
        }) {
            Ok(r) => {
                r.state.set_ui_present(true);
                self.running = Some(r);
                self.message = None;
            }
            Err(e) => {
                self.message = Some((format!("{e:#}"), true));
                self.show_host = true;
            }
        }
    }

    /// 停止宿主机。有会话没能结束时返回告警（同时放进 `message`）：停止之后常常紧跟着重启
    /// （重试、保存并重启），重启成功会清掉 `message`，调用方要用 [`App::start_keeping`] 把告警留下。
    fn stop(&mut self) -> Option<(String, bool)> {
        let left = self.running.take()?.stop();
        let warning = self.leftover_warning(left);
        if let Some(w) = &warning {
            // 窗口关闭时界面不会再绘制：留一条能在终端里看到的记录
            eprintln!("warning: {} session(s) could not be ended and may still be running; check and end them by hand", left);
            self.message = Some(w.clone());
        }
        warning
    }

    /// 界面已经丢掉了宿主机：没能结束的会话的进程可能还留在系统里，必须让用户知道。
    fn leftover_warning(&self, left: usize) -> Option<(String, bool)> {
        (left > 0).then(|| (format!("{} {left} {}", self.t("宿主机已停止，但有", "Host stopped, but"), self.t("个会话没能结束，进程可能还在运行：请在系统里检查并手动结束", "session(s) could not be ended and may still be running: check and end them by hand")), true))
    }

    /// 启动，并保住前面停止时留下的告警：启动成功会清掉消息；启动失败则两条都显示。
    fn start_keeping(&mut self, ctx: &egui::Context, warning: Option<(String, bool)>) {
        self.start(ctx);
        if let Some(w) = warning {
            self.message = Some(match self.message.take() {
                Some(err) if err.1 => (format!("{}\n{}", w.0, err.0), true),
                _ => w,
            });
        }
    }

    /// 停止会影响正在用的人：有客户端连着或会话在跑。
    /// “重试”（宿主机连不上服务器时）：重试靠重启整个宿主机，会结束所有本地会话——
    /// 用户只是想恢复网络，正在跑的任务不能不经确认就被结束。有会话在跑或有设备连着就先确认。
    fn request_retry(&mut self, ctx: &egui::Context) {
        if self.close_host_if_idle() {
            self.retry_now(ctx);
        } else {
            self.confirm = Some(Confirm::Retry);
        }
    }

    /// 宿主机里没有任何东西会被打断才**原子地**封闭创建入口并返回 `true`（没有宿主机在运行也返回 `true`）。
    /// 先检查再关闭有空档：这之间新的创建、接管能取得许可，用户没确认任务就被打断了。设备连着也算在用。
    fn close_host_if_idle(&mut self) -> bool {
        match &self.running {
            None => true,
            Some(r) => r.status().devices.is_empty() && r.state.mgr.close_if_idle(),
        }
    }

    fn retry_now(&mut self, ctx: &egui::Context) {
        let warning = self.stop();
        self.start_keeping(ctx, warning);
    }

    fn busy(&self) -> bool {
        self.wb.has_unsaved()
            || self.remote_ui.has_unsaved()
            || self
                .running
                .as_ref()
                .is_some_and(|r| r.running_sessions() > 0 || !r.status().devices.is_empty())
    }

    fn ago(&self, at: u64) -> String {
        let d = now_unix().saturating_sub(at);
        match (d, self.cjk) {
            (0..=4, true) => "刚刚".into(),
            (0..=4, false) => "just now".into(),
            (5..=59, true) => format!("{d} 秒前"),
            (5..=59, false) => format!("{d}s ago"),
            (60..=3599, true) => format!("{} 分钟前", d / 60),
            (60..=3599, false) => format!("{}m ago", d / 60),
            (_, true) => format!("{} 小时前", d / 3600),
            (_, false) => format!("{}h ago", d / 3600),
        }
    }

    fn event_text(&self, k: &EventKind) -> String {
        let z = self.cjk;
        match k {
            EventKind::LinkUp => if z {
                "已连接服务器"
            } else {
                "Connected to server"
            }
            .into(),
            EventKind::LinkDown(e) => {
                if z {
                    format!("与服务器断开：{e}")
                } else {
                    format!("Disconnected: {e}")
                }
            }
            EventKind::CodeIssued => if z {
                "已生成新的设备码"
            } else {
                "New device code issued"
            }
            .into(),
            EventKind::Joined(c) => {
                if z {
                    format!("已加入账号 {c}")
                } else {
                    format!("Joined account {c}")
                }
            }
            EventKind::Left => if z {
                "已退出账号"
            } else {
                "Left the account"
            }
            .into(),
            EventKind::DeviceConnected { fingerprint } => {
                if z {
                    format!("设备连接：{fingerprint}")
                } else {
                    format!("Device connected: {fingerprint}")
                }
            }
            EventKind::DeviceDisconnected { fingerprint } => {
                if z {
                    format!("设备断开：{fingerprint}")
                } else {
                    format!("Device disconnected: {fingerprint}")
                }
            }
            EventKind::DeviceRejected { fingerprint } => {
                if z {
                    format!("拒绝了未授权的设备：{fingerprint}")
                } else {
                    format!("Rejected unauthorized device: {fingerprint}")
                }
            }
            EventKind::Error(e) => {
                if z {
                    format!("出错：{e}")
                } else {
                    format!("Error: {e}")
                }
            }
        }
    }

    fn link_summary(&self, status: Option<&HostStatus>) -> (Color32, String) {
        match status.map(|s| &s.link) {
            None => (panes::weak_color(), self.t("未运行", "Stopped").to_string()),
            Some(LinkState::Connecting) => (
                panes::warn_color(),
                self.t("正在连接…", "Connecting…").to_string(),
            ),
            Some(LinkState::Connected) => (
                Color32::from_rgb(60, 190, 100),
                self.t("已连接", "Connected").to_string(),
            ),
            Some(LinkState::Offline { retry_secs, .. }) => (
                Color32::from_rgb(220, 80, 70),
                if self.cjk {
                    format!("离线 ({retry_secs}s)")
                } else {
                    format!("Offline ({retry_secs}s)")
                },
            ),
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, status: Option<&HostStatus>) {
        let (color, link_text) = self.link_summary(status);
        let (
            l_code,
            l_copy,
            l_dev,
            l_start,
            l_retry,
            l_ai,
            l_term,
            l_side,
            t_right,
            t_bottom,
            t_left,
        ) = (
            self.t("设备码", "Code"),
            self.t("复制", "Copy"),
            self.t("设备", "Device"),
            self.t("启动", "Start"),
            self.t("重试", "Retry"),
            self.t("AI", "AI"),
            self.t("终端", "Term"),
            self.t("侧栏", "Side"),
            self.t("显示/隐藏右侧 AI 栏", "Toggle right AI panel"),
            self.t("显示/隐藏底部 Shell 终端", "Toggle bottom Shell panel"),
            self.t("显示/隐藏左侧栏", "Toggle left sidebar"),
        );
        let shortcut_hint = if cfg!(target_os = "macos") {
            "⌘P"
        } else {
            "Ctrl+P"
        };
        let search_label = self.t("搜索文件或运行命令", "Search files or run command");
        let is_running = self.running.is_some();
        let can_go_back = !self.nav_stack.is_empty();
        let (show_host, pref_r, pref_b, pref_l) = (
            self.show_host,
            self.pref_right_open,
            self.pref_bottom_open,
            self.pref_left_open,
        );
        let (
            mut open_quick,
            mut toggle_host,
            mut do_start,
            mut do_retry,
            mut toggle_r,
            mut toggle_b,
            mut toggle_l,
            mut go_back_req,
        ) = (false, false, false, false, false, false, false, false);

        egui::containers::Sides::new()
            .shrink_left()
            .height(36.0)
            .show(
                ui,
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if let Some(code) = status.and_then(|s| s.code.as_ref()) {
                        ui.label(RichText::new(l_code).small().color(panes::weak_color()));
                        ui.label(
                            RichText::new(format_device_code(&code.code))
                                .monospace()
                                .strong(),
                        );
                        if ui.small_button(l_copy).clicked() {
                            ui.ctx().copy_text(code.code.clone());
                        }
                    }
                    if widgets::search_button(
                        ui,
                        search_label,
                        shortcut_hint,
                        if can_go_back { 42.0 } else { 0.0 },
                    )
                    .clicked()
                    {
                        open_quick = true;
                    }
                    if can_go_back {
                        let back_hint = if cfg!(target_os = "macos") {
                            self.t("后退（⌘[）", "Back (⌘[)")
                        } else {
                            self.t("后退（Alt+←）", "Back (Alt+←)")
                        };
                        if ui.small_button("↩").on_hover_text(back_hint).clicked() {
                            go_back_req = true;
                        }
                    }
                },
                |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let offline_err = match status.map(|s| &s.link) {
                        Some(LinkState::Offline { error, .. }) => Some(error.as_str()),
                        _ => None,
                    };
                    if ui
                        .selectable_label(show_host, l_dev)
                        .on_hover_text(offline_err.unwrap_or(&link_text))
                        .clicked()
                    {
                        toggle_host = true;
                    }
                    if !is_running {
                        if ui.button(l_start).clicked() {
                            do_start = true;
                        }
                    } else if offline_err.is_some() && ui.button(l_retry).clicked() {
                        do_retry = true;
                    }
                    ui.label(RichText::new("●").color(color).size(10.0))
                        .on_hover_text(&link_text);
                    ui.separator();
                    if ui
                        .selectable_label(pref_r, l_ai)
                        .on_hover_text(t_right)
                        .clicked()
                    {
                        toggle_r = true;
                    }
                    if ui
                        .selectable_label(pref_b, l_term)
                        .on_hover_text(t_bottom)
                        .clicked()
                    {
                        toggle_b = true;
                    }
                    if ui
                        .selectable_label(pref_l, l_side)
                        .on_hover_text(t_left)
                        .clicked()
                    {
                        toggle_l = true;
                    }
                },
            );
        if open_quick {
            self.quick_open = true;
            self.quick_query.clear();
        }
        if go_back_req {
            self.go_back();
        }
        if toggle_host {
            self.show_host = !self.show_host;
        }
        if do_start {
            let ctx = ui.ctx().clone();
            self.start(&ctx);
        }
        if do_retry {
            let ctx = ui.ctx().clone();
            self.request_retry(&ctx);
        }
        if toggle_r {
            self.pref_right_open = !self.pref_right_open;
        }
        if toggle_b {
            self.pref_bottom_open = !self.pref_bottom_open;
            if !self.pref_bottom_open {
                self.bottom_maximized = false;
            }
        }
        if toggle_l {
            self.pref_left_open = !self.pref_left_open;
        }
    }

    fn account_panel(&mut self, ui: &mut egui::Ui, status: &HostStatus) {
        egui::Frame::NONE
            .fill(ui.visuals().panel_fill)
            .corner_radius(10)
            .inner_margin(14)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                match (&status.account, &status.code) {
                    (AccountState::Joined { contact }, _) => {
                        let account_label = self.t("已绑定账号", "Linked account");
                        egui::containers::Sides::new().shrink_left().show(
                            ui,
                            |ui| {
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 3.0;
                                    ui.label(
                                        RichText::new(account_label)
                                            .small()
                                            .color(ui.visuals().selection.stroke.color),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(contact).size(18.0).strong(),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(contact);
                                });
                            },
                            |ui| {
                                if ui.button(self.t("退出账号", "Leave account")).clicked() {
                                    self.confirm = Some(Confirm::Leave);
                                }
                            },
                        );
                        ui.label(
                            RichText::new(self.t(
                                "手机登录同一账号后，可在「我的宿主机」连接本机。",
                                "Sign in with this account on your phone to connect from My Hosts.",
                            ))
                            .small()
                            .color(panes::weak_color()),
                        );
                    }
                    (_, Some(code)) => {
                        ui.label(
                            RichText::new(self.t("设备码", "Device code"))
                                .small()
                                .color(panes::weak_color()),
                        );
                        ui.horizontal(|ui| {
                            let size = ((ui.available_width() - 70.0) / 8.0).clamp(16.0, 36.0);
                            ui.label(
                                RichText::new(format_device_code(&code.code))
                                    .monospace()
                                    .size(size)
                                    .strong(),
                            );
                            if ui.button(self.t("复制", "Copy")).clicked() {
                                ui.ctx().copy_text(code.code.clone());
                            }
                        });
                        let left = code.expires_unix.saturating_sub(now_unix());
                        ui.label(if self.cjk {
                            format!("{}:{:02} 后失效，之后会自动换新码", left / 60, left % 60)
                        } else {
                            format!(
                                "Expires in {}:{:02}, then a new code is issued",
                                left / 60,
                                left % 60
                            )
                        });
                        ui.label(self.t(
                            "在已登录的手机 App 里选择“添加宿主机”，输入上面的数字。",
                            "In the signed-in phone app choose “Add host” and enter these digits.",
                        ));
                        if ui.small_button(self.t("换一个新码", "New code")).clicked() {
                            if let Some(r) = &self.running {
                                r.state.new_code();
                            }
                        }
                    }
                    (AccountState::NotJoined, None) | (AccountState::Unknown, None) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                self.t("正在向服务器申请设备码…", "Requesting a device code…"),
                            );
                        });
                    }
                }
            });
    }

    fn devices_panel(&mut self, ui: &mut egui::Ui, status: &HostStatus) {
        // 新设备请求加入（0.2.0 #10）：宿主机侧确认再放行。不确认就不放行，60 秒超时自动拒绝。
        if let Some(p) = &status.pending_confirm {
            ui.group(|ui| {
                ui.label(
                    RichText::new(self.t("设备请求加入", "Device requests to join")).strong(),
                );
                ui.label(self.t(
                    "一个新设备正在连接本宿主机。不是你的设备就拒绝；是你的一台就允许。",
                    "A new device is connecting to this host. Reject if it isn't yours; allow if it is.",
                ));
                ui.add(
                    egui::Label::new(RichText::new(&p.fingerprint).monospace())
                        .wrap(),
                );
                ui.horizontal(|ui| {
                    if ui
                        .button(self.t("允许", "Allow"))
                        .on_hover_text(self.t(
                            "放行这个设备，它之后可以直接连接本宿主机。",
                            "Admit this device; it can connect to this host directly afterwards.",
                        ))
                        .clicked()
                    {
                        if let Some(r) = &self.running {
                            r.state.confirm_device(&p.fingerprint, true);
                        }
                    }
                    if ui
                        .button(self.t("拒绝", "Reject"))
                        .on_hover_text(self.t(
                            "关闭这个设备的连接。",
                            "Close this device's connection.",
                        ))
                        .clicked()
                    {
                        if let Some(r) = &self.running {
                            r.state.confirm_device(&p.fingerprint, false);
                        }
                    }
                });
            });
            ui.add_space(8.0);
        }
        let sessions = self.running.as_ref().map_or(0, |r| r.running_sessions());
        let stat_card = |ui: &mut egui::Ui, label: &str, value: usize| {
            egui::Frame::NONE
                .fill(ui.visuals().panel_fill)
                .corner_radius(10)
                .inner_margin(egui::Margin::symmetric(12, 9))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(
                            RichText::new(value.to_string())
                                .size(20.0)
                                .strong()
                                .color(ui.visuals().selection.stroke.color),
                        );
                        ui.label(RichText::new(label).small().color(panes::weak_color()));
                    });
                });
        };
        ui.columns(2, |cols| {
            stat_card(
                &mut cols[0],
                self.t("已连接设备", "Connected devices"),
                status.devices.len(),
            );
            stat_card(
                &mut cols[1],
                self.t("运行中会话", "Active sessions"),
                sessions,
            );
        });
        for d in &status.devices {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(&d.fingerprint).monospace()).truncate())
                    .on_hover_text(&d.fingerprint);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(self.ago(d.since_unix))
                            .small()
                            .color(panes::weak_color()),
                    );
                });
            });
        }
        if let Some(r) = &self.running {
            ui.label(
                RichText::new(self.t("可用工具", "Tools"))
                    .small()
                    .color(panes::weak_color()),
            );
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                for name in r.state.tools.names() {
                    egui::Frame::NONE
                        .fill(ui.visuals().faint_bg_color)
                        .corner_radius(9)
                        .inner_margin(egui::Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            // 限制不换行，否则横向流式布局会把窄标签（如 shell）逐字竖排
                            ui.add(
                                egui::Label::new(RichText::new(name).small())
                                    .wrap_mode(egui::TextWrapMode::Extend),
                            );
                        });
                }
            });
        }
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "{} {}",
                    self.t("当前版本", "Version"),
                    crate::update::CURRENT_VERSION
                ))
                .small()
                .color(panes::weak_color()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button(self.t("检查新版本", "Check for updates"))
                    .on_hover_text(self.t(
                        "查询新版本。安装包由中继提供并验签（自行构建的版本只查 GitHub 并提示），点“安装”后才会安装。",
                        "Looks for a new version. Signed packages come from the relay (self-built copies only ask GitHub and notify); nothing is installed until you choose to.",
                    ))
                    .clicked()
                {
                    self.check_update(ui.ctx());
                }
            });
        });
        if let Some(version) = self.update_ready.as_ref().map(|r| r.version.clone()) {
            let label = if self.cjk {
                format!("安装 {version} 并重启")
            } else {
                format!("Install {version} and restart")
            };
            let idle = self.update_install.is_none();
            if ui.add_enabled(idle, egui::Button::new(label)).clicked() {
                self.confirm = Some(Confirm::Update);
            }
        }
    }

    fn events_panel(&self, ui: &mut egui::Ui, status: &HostStatus) {
        egui::CollapsingHeader::new(RichText::new(self.t("近期活动", "Recent activity")).strong())
            .default_open(false)
            .show(ui, |ui| {
                if status.events.is_empty() {
                    ui.label(
                        RichText::new(self.t("暂无", "Nothing yet")).color(panes::weak_color()),
                    );
                }
                for e in status.events.iter().rev() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(self.ago(e.at_unix))
                                .small()
                                .color(panes::weak_color()),
                        );
                        ui.label(self.event_text(&e.kind));
                    });
                }
            });
    }

    fn settings_panel(&mut self, ui: &mut egui::Ui) {
        let title = self.t("设置", "Settings");
        egui::CollapsingHeader::new(RichText::new(title).strong()).default_open(self.running.is_none()).show(ui, |ui| {
            ui.visuals_mut().extreme_bg_color = ui.visuals().panel_fill;
            let (l_name, l_scan_home, l_scan_roots, l_server, l_pin, l_auto) = (
                self.t("设备名", "Device name"),
                self.t("手机端自动发现家目录下的 Git 项目", "Discover Git projects under home for phones"),
                self.t("手机端可发现的额外项目目录", "More folders for phone discovery"),
                self.t("服务器地址", "Server URL"),
                self.t("服务器指纹（留空则不校验）", "Server fingerprint (empty = don't pin)"),
                self.t("打开本程序时自动启动", "Start automatically when this app opens"),
            );
            ui.label(self.t("外观主题", "Appearance"));
            let mut picked_theme = None;
            ui.horizontal(|ui| {
                for (mode, zh, en) in [
                    (ThemeMode::System, "跟随系统", "System"),
                    (ThemeMode::Light, "浅色", "Light"),
                    (ThemeMode::Dark, "深色", "Dark"),
                ] {
                    if ui.selectable_label(self.saved.theme == mode, self.t(zh, en)).clicked() && self.saved.theme != mode {
                        picked_theme = Some(mode);
                    }
                }
            });
            if let Some(mode) = picked_theme {
                self.set_theme_mode(ui.ctx(), mode);
            }
            ui.add_space(4.0);
            ui.label("语言 / Language");
            let mut picked_language = None;
            ui.horizontal(|ui| {
                // 各用本语言写名字，切错了也认得出来
                for (language, label) in [(Language::Zh, "中文"), (Language::En, "English")] {
                    let usable = language == Language::En || self.cjk_font;
                    let selected = self.cjk == (language == Language::Zh);
                    if ui.add_enabled(usable, egui::Button::selectable(selected, if usable { label } else { "Chinese (no CJK font)" })).clicked() && !selected {
                        picked_language = Some(language);
                    }
                }
            });
            if let Some(language) = picked_language {
                self.set_language(language);
            }
            widgets::dialog_hint(ui, self.t("主题与语言即时保存", "Theme and language save automatically"));
            ui.separator();
            ui.label(l_name);
            ui.add(egui::TextEdit::singleline(&mut self.draft.device_name).desired_width(f32::INFINITY));
            ui.label(RichText::new(self.t(
                "左侧栏“项目”列表是桌面端显式打开的项目；下面是手机端能自动发现的 Git 项目范围，手机不受左侧栏限制。",
                "The Projects list on the left holds folders opened on this host; the settings below control Git projects discoverable by the phone, independent of that list.",
            )).small().color(panes::weak_color()));
            ui.checkbox(&mut self.draft.use_home_scan, l_scan_home);
            if self.draft.use_home_scan {
                if let Some(h) = settings::home() {
                    ui.label(RichText::new(h.display().to_string()).small().color(panes::weak_color()));
                }
            }
            ui.label(l_scan_roots);
            let mut remove = None;
            for (i, r) in self.draft.scan_roots.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui.small_button(self.t("移除", "Remove")).clicked() {
                        remove = Some(i);
                    }
                    ui.add(egui::Label::new(r).truncate()).on_hover_text(r);
                });
            }
            if let Some(i) = remove {
                self.draft.scan_roots.remove(i);
            }
            ui.horizontal_wrapped(|ui| {
                let width = (ui.available_width() - 150.0).max(100.0);
                ui.add(egui::TextEdit::singleline(&mut self.root_input).desired_width(width).hint_text("/path/to/projects"));
                if ui.button(self.t("添加", "Add")).clicked() && !self.root_input.trim().is_empty() {
                    self.draft.scan_roots.push(std::mem::take(&mut self.root_input));
                }
                if ui.button(self.t("选择…", "Browse…")).clicked() {
                    let dialog = rfd::AsyncFileDialog::new().pick_folder();
                    self.pick(ui.ctx(), Picking::ScanRoot, dialog);
                }
            });
            ui.checkbox(&mut self.draft.auto_start, l_auto);
            match self.agy_bridge {
                quota::AgyBridge::Unavailable => {}
                quota::AgyBridge::Custom => {
                    ui.label(RichText::new(self.t("agy 里已有自定义状态栏，为避免覆盖，没有提供“显示 agy 额度”", "agy already has a custom status line; not overriding it, so agy quota is unavailable")).small().color(panes::weak_color()));
                }
                state => {
                    let mut on = state == quota::AgyBridge::Enabled;
                    if ui.checkbox(&mut on, self.t("在底部状态栏显示 agy 额度", "Show agy quota in the status bar")).changed() {
                        self.toggle_agy_bridge(on);
                    }
                    ui.label(
                        RichText::new(self.t(
                            "会修改 agy 的 settings.json 里的 statusLine：agy 运行时把额度写到本机文件，不保存邮箱和项目路径；关闭时还原。",
                            "Edits statusLine in agy's settings.json: agy writes its quota to a local file while running (no email or paths); turning it off restores the original.",
                        ))
                        .small()
                        .color(panes::weak_color()),
                    );
                }
            }
            {
                let l_launch = self.t("开机时自动运行宿主机", "Launch the host at sign-in");
                ui.checkbox(&mut self.draft.auto_launch, l_launch);
            }
            ui.collapsing(self.t("高级", "Advanced"), |ui| {
                ui.label(l_server);
                ui.add(egui::TextEdit::singleline(&mut self.draft.server).desired_width(f32::INFINITY));
                ui.label(l_pin);
                ui.add(egui::TextEdit::singleline(&mut self.draft.pin).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace));
            });
            ui.add_space(6.0);
            let changed = self.draft != self.saved;
            if changed {
                widgets::dialog_hint(ui, self.t("有未保存的设置", "You have unsaved settings"));
            }
            ui.horizontal_wrapped(|ui| {
                let label = if self.running.is_some() { self.t("保存并重启", "Save & restart") } else { self.t("保存", "Save") };
                if ui.add_enabled(changed, egui::Button::new(label)).clicked() {
                    let mut d = self.draft.clone();
                    match d.validate() {
                        Err(e) => self.message = Some((format!("{e:#}"), true)),
                        Ok(()) => {
                            if self.running.is_some() && self.busy() {
                                self.confirm = Some(Confirm::Restart);
                            } else {
                                self.apply_draft(ui.ctx(), false);
                            }
                        }
                    }
                }
                if ui.add_enabled(changed, egui::Button::new(self.t("还原", "Revert"))).clicked() {
                    self.draft = self.saved.clone();
                }
            });
            ui.label(RichText::new(if self.cjk { format!("配置与密钥目录：{}", self.dir.display()) } else { format!("Config & key folder: {}", self.dir.display()) }).small().color(panes::weak_color()));
        });
    }

    /// 立即切换外观主题并写回配置；不触发宿主机重启，避免打断会话或手机连接。
    fn set_theme_mode(&mut self, ctx: &egui::Context, mode: ThemeMode) {
        self.saved.theme = mode;
        self.draft.theme = mode;
        crate::theme::apply_preference(ctx, mode);
        if let Err(e) = self.saved.save(&self.dir) {
            self.message = Some((format!("{e:#}"), true));
        }
    }

    /// 立即切换界面语言并写回配置；和主题一样不重启宿主机。
    fn set_language(&mut self, language: Language) {
        self.saved.language = language;
        self.draft.language = language;
        self.cjk = language.use_zh(self.cjk_font);
        rd_workbench::lang::set_zh(self.cjk);
        self.wb.set_cjk(self.cjk);
        if let Some(tray) = &self.tray {
            tray.retitle();
        }
        if let Err(e) = self.saved.save(&self.dir) {
            self.message = Some((format!("{e:#}"), true));
        }
    }

    /// 校验并保存草稿；正在运行就按新配置重启。`confirmed`：用户已经在确认框里同意结束正在运行的任务。
    /// 没确认时，要在**保存成功之后、真正停止之前**原子地确认空闲并封闭创建入口——保存要写磁盘，耗时没有上界，
    /// 开始时的“空闲”检查到这里早就过期了；保存失败则一直没有封闭，宿主机照常可用。
    fn apply_draft(&mut self, ctx: &egui::Context, confirmed: bool) {
        let mut d = self.draft.clone();
        if let Err(e) = d.validate() {
            self.message = Some((format!("{e:#}"), true));
            return;
        }
        if let Err(e) = d.save(&self.dir) {
            self.message = Some((format!("{e:#}"), true));
            return;
        }
        if self.running.is_some() && !confirmed && !self.close_host_if_idle() {
            // 保存期间有新的创建、接管：配置已经写好，重启要用户确认之后才做（确认后会再保存一次，内容相同）
            self.confirm = Some(Confirm::Restart);
            return;
        }
        // 开机自启：保存后同步写入 / 删除；失败只提示，不阻断配置保存
        {
            let was = self.saved.auto_launch;
            if d.auto_launch {
                if let Err(e) = crate::autostart::set(true) {
                    self.message = Some((
                        rd_workbench::tf!(
                            "开机自启设置失败：{e:#}",
                            "Failed to set launch at sign-in: {e:#}"
                        ),
                        true,
                    ));
                }
            } else if was {
                let _ = crate::autostart::set(false);
            }
        }
        let was_running = self.running.is_some();
        self.projects.set_discovery_roots(d.effective_scan_roots());
        let warning = self.stop();
        self.draft = d.clone();
        self.saved = d;
        if was_running {
            self.start_keeping(ctx, warning);
        }
        if self.message.as_ref().is_none_or(|m| !m.1) {
            self.message = Some((self.t("已保存", "Saved").to_string(), false));
        }
    }

    /// 从托盘或单实例唤醒请求还原窗口。
    fn show_window(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    /// 托盘菜单「退出宿主机」：有人用时（或有未保存的修改）先亮窗，复用现有确认框。
    fn quit_from_tray(&mut self, ctx: &egui::Context) {
        if self.busy() || !self.close_host_if_idle() {
            self.show_window(ctx);
            self.confirm = Some(Confirm::Quit);
        } else {
            self.stop();
            self.allow_close = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = self.confirm.clone() else {
            return;
        };
        let (title, body): (&str, String) = match &c {
            Confirm::Stop => (self.t("停止宿主机？", "Stop the host?"), self.t("有设备连着或会话在运行，停止会结束它们。", "Devices are connected or sessions are running; stopping ends them.").into()),
            Confirm::Retry => (self.t("重试并重启宿主机？", "Retry and restart the host?"), self.t("重试要重启宿主机，会结束正在运行的会话，已连接的设备需要重新连接。", "Retrying restarts the host: running sessions end and connected devices must reconnect.").into()),
            Confirm::Restart => (self.t("保存并重启？", "Save and restart?"), self.t("重启会结束正在运行的会话，已连接的设备需要重新连接。", "Restarting ends running sessions; connected devices must reconnect.").into()),
            Confirm::Quit => (
                self.t("退出并停止宿主机？", "Quit and stop the host?"),
                if self.wb.has_unsaved() || self.remote_ui.has_unsaved() {
                    self.t("关闭窗口会停止宿主机、结束所有会话，并丢掉未保存的修改。", "Closing the window stops the host, ends all sessions and loses unsaved edits.").into()
                } else {
                    self.t("关闭窗口会停止宿主机，并结束所有会话。", "Closing the window stops the host and ends all sessions.").into()
                },
            ),
            Confirm::Update => (
                self.t("安装并重启？", "Install and restart?"),
                if self.wb.has_unsaved() || self.remote_ui.has_unsaved() {
                    self.t("重启会结束正在运行的会话，并丢掉未保存的修改。", "Restarting ends running sessions and loses unsaved edits.").into()
                } else {
                    self.t("重启会结束正在运行的会话，已连接的设备需要重新连接。", "Restarting ends running sessions; connected devices must reconnect.").into()
                },
            ),
            Confirm::Leave => (self.t("退出账号？", "Leave the account?"), self.t("手机将不能再通过账号连接本机，直到用新的设备码重新加入。", "Phones can no longer reach this host through the account until it joins again with a new code.").into()),
            Confirm::KillSession { name, other_attached, .. } => (
                self.t("结束进程？", "End process?"),
                if *other_attached > 0 {
                    if self.cjk {
                        format!("确定结束会话「{name}」？当前还有 {other_attached} 个其他挂接正在使用该进程，结束后会立即断开。")
                    } else {
                        format!("End session \"{name}\"? {other_attached} other attachment(s) are currently using it and will be disconnected.")
                    }
                } else if self.cjk {
                    format!("确定结束会话「{name}」？后台进程将被终止。如果只是暂时隐藏，可以选择“分离”。")
                } else {
                    format!("End session \"{name}\"? The background process will be terminated. Use Detach to keep it running.")
                },
            ),
            Confirm::EnableAgyQuota => (
                self.t("启用 agy 额度显示？", "Show agy quota?"),
                if self.cjk {
                    format!("会修改 agy 的设置文件：\n{}\n只改其中的 statusLine 一项（原值会备份），并放一个小脚本。agy 运行时把额度写到本机文件，不保存邮箱和项目路径。\n可随时在“设备 → 设置”里关闭，关闭时会还原。", quota::agy_settings_path().display())
                } else {
                    format!("This edits agy's settings file:\n{}\nOnly statusLine changes (the old value is backed up) and a small script is added. agy writes its quota to a local file while running (no email or paths). Turn it off any time in Device → Settings; that restores the original.", quota::agy_settings_path().display())
                },
            ),
            Confirm::CloseProject { name, unsaved, sessions, .. } => (
                self.t("关闭项目？", "Close project?"),
                match (self.cjk, *unsaved, *sessions) {
                    (true, true, 0) => format!("项目「{name}」有未保存的修改。"),
                    (false, true, 0) => format!("Project \"{name}\" has unsaved changes."),
                    (true, true, n) => format!("项目「{name}」有未保存的修改，还有 {n} 个运行中的终端会话。"),
                    (false, true, n) => format!("Project \"{name}\" has unsaved changes and {n} running terminal session(s)."),
                    (true, false, n) => format!("项目「{name}」还有 {n} 个运行中的终端会话。只关闭项目时它们继续运行，重新打开项目即可看到。"),
                    (false, false, n) => format!("Project \"{name}\" has {n} running terminal session(s). If you only close the project they keep running and show up when you reopen it."),
                } + if *sessions == 0 {
                    ""
                } else {
                    self.t(
                        "\n结束后，claude / codex / codebuddy 的对话可在重开项目时接回；普通终端和 agy 不能。",
                        "\nEnded claude / codex / codebuddy conversations can be resumed when you reopen the project; plain terminals and agy cannot.",
                    )
                },
            ),
            Confirm::ResumeAi { name, count, .. } => (
                self.t("接回 AI 对话？", "Resume AI conversations?"),
                if self.cjk {
                    format!("上次关闭项目「{name}」时结束了 {count} 个 AI 对话。")
                } else {
                    format!("{count} AI conversation(s) were ended when project \"{name}\" was closed.")
                },
            ),
        };
        let mut action: Option<u8> = None; // 0 取消，1 确定/放弃并关闭，2 保存并关闭
        let mut end_checked = None;
        widgets::dialog(ctx, "confirm", title, 420.0, |ui| {
            ui.label(body);
            if let Confirm::CloseProject {
                unsaved: true,
                sessions: 1..,
                end_sessions,
                ..
            } = &c
            {
                let mut checked = *end_sessions;
                let label = self.t("同时结束这些会话", "Also end these sessions");
                if ui.checkbox(&mut checked, label).changed() {
                    end_checked = Some(checked);
                }
            }
            widgets::dialog_actions(ui, |ui| {
                // 先加的在最右边：主要操作在前，取消在最后
                if matches!(c, Confirm::CloseProject { unsaved: true, .. }) {
                    if widgets::primary_button(ui, self.t("保存并关闭", "Save & Close")).clicked()
                    {
                        action = Some(2);
                    }
                    if widgets::danger_button(ui, self.t("放弃并关闭", "Discard & Close")).clicked()
                    {
                        action = Some(1);
                    }
                } else if matches!(c, Confirm::CloseProject { .. }) {
                    if widgets::primary_button(ui, self.t("只关闭项目", "Close project only"))
                        .clicked()
                    {
                        action = Some(1);
                    }
                    if widgets::danger_button(ui, self.t("结束会话并关闭", "End sessions & close"))
                        .clicked()
                    {
                        action = Some(3);
                    }
                } else if matches!(c, Confirm::ResumeAi { .. }) {
                    if widgets::primary_button(ui, self.t("接回对话", "Resume")).clicked() {
                        action = Some(1);
                    }
                    if widgets::danger_button(ui, self.t("丢弃记录", "Forget them")).clicked() {
                        action = Some(3);
                    }
                } else if matches!(c, Confirm::EnableAgyQuota) {
                    if widgets::primary_button(ui, self.t("启用", "Enable")).clicked() {
                        action = Some(1);
                    }
                } else if widgets::danger_button(ui, self.t("确定", "OK")).clicked() {
                    action = Some(1);
                }
                let cancel = if matches!(c, Confirm::ResumeAi { .. }) {
                    self.t("以后再说", "Later")
                } else {
                    self.t("取消", "Cancel")
                };
                if widgets::secondary_button(ui, cancel).clicked() {
                    action = Some(0);
                }
            });
        });
        if action.is_none() && widgets::escape_pressed(ctx) {
            action = Some(0);
        }
        if let (Some(checked), Some(Confirm::CloseProject { end_sessions, .. })) =
            (end_checked, self.confirm.as_mut())
        {
            *end_sessions = checked;
        }
        match action {
            Some(2) => {
                if let Confirm::CloseProject {
                    id, end_sessions, ..
                } = &c
                {
                    let failed = self.wb.save_project(id);
                    if failed.is_empty() {
                        self.confirm = None;
                        self.finish_close_project(id, *end_sessions);
                    } else {
                        let detail = failed
                            .into_iter()
                            .map(|(rel, e)| format!("{rel}: {e}"))
                            .collect::<Vec<_>>()
                            .join("; ");
                        self.message = Some((
                            format!(
                                "{}：{detail}",
                                self.t("保存失败，项目未关闭", "Save failed; project not closed")
                            ),
                            true,
                        ));
                    }
                }
            }
            Some(1) => {
                self.confirm = None;
                match c {
                    Confirm::Stop => {
                        self.stop();
                    }
                    Confirm::Restart => self.apply_draft(ctx, true),
                    Confirm::Retry => self.retry_now(ctx),
                    Confirm::Update => self.install_update(ctx),
                    Confirm::Quit => {
                        self.stop();
                        self.allow_close = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    Confirm::Leave => {
                        if let Some(r) = &self.running {
                            r.state.leave_account();
                        }
                    }
                    Confirm::KillSession { id, .. } => {
                        if let Some(host) = self.running.as_ref().map(|r| r.state.clone()) {
                            if let Some(e) = self.terms.close(id, &host) {
                                self.message = Some((
                                    rd_workbench::tf!(
                                        "结束会话失败，记录已保留：{e}",
                                        "Failed to end the session, record kept: {e}"
                                    ),
                                    true,
                                ));
                            }
                        }
                    }
                    Confirm::CloseProject {
                        id, end_sessions, ..
                    } => self.finish_close_project(&id, end_sessions),
                    Confirm::ResumeAi { project, .. } => self.resume_ended_ai(&project),
                    Confirm::EnableAgyQuota => self.toggle_agy_bridge(true),
                }
            }
            Some(3) => {
                self.confirm = None;
                match &c {
                    Confirm::CloseProject { id, .. } => self.finish_close_project(id, true),
                    Confirm::ResumeAi { project, .. } => self.forget_ended_ai(project),
                    _ => {}
                }
            }
            Some(0) | None => {
                if action == Some(0) {
                    if let Confirm::ResumeAi { project, .. } = &c {
                        self.ended_ai_later.insert(project.clone());
                    }
                    self.confirm = None;
                }
            }
            Some(_) => {}
        }
    }

    fn rename_dialog(&mut self, ctx: &egui::Context) {
        let Some((id, mut draft)) = self.rename_session.clone() else {
            return;
        };
        let mut done = None;
        widgets::dialog(
            ctx,
            "rename_session",
            self.t("重命名会话", "Rename session"),
            340.0,
            |ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut draft)
                        .desired_width(f32::INFINITY)
                        .hint_text(self.t("留空恢复默认名称", "Leave empty for default")),
                );
                if ui.memory(|m| m.focused().is_none()) {
                    resp.request_focus();
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    done = Some(true);
                }
                widgets::dialog_actions(ui, |ui| {
                    if widgets::primary_button(ui, self.t("确定", "OK")).clicked() {
                        done = Some(true);
                    }
                    if widgets::secondary_button(ui, self.t("取消", "Cancel")).clicked() {
                        done = Some(false);
                    }
                });
            },
        );
        if done.is_none() && widgets::escape_pressed(ctx) {
            done = Some(false);
        }
        match done {
            Some(true) => {
                self.terms.rename(id, draft);
                self.rename_session = None;
            }
            Some(false) => self.rename_session = None,
            None => self.rename_session = Some((id, draft)),
        }
    }
}

impl App {
    fn set_focus(&mut self, next: DesktopFocus) {
        if self.focus != next {
            self.prev_focus = self.focus;
            self.focus = next;
        }
    }

    fn toggle_bottom_shell(&mut self) {
        if self.focus == DesktopFocus::BottomShell && self.pref_bottom_open {
            let back = if self.prev_focus != DesktopFocus::BottomShell {
                self.prev_focus
            } else {
                DesktopFocus::Editor
            };
            self.set_focus(back);
        } else {
            self.pref_bottom_open = true;
            self.set_focus(DesktopFocus::BottomShell);
        }
    }

    fn toggle_right_ai(&mut self) {
        if self.focus == DesktopFocus::RightAi && self.pref_right_open {
            let back = if self.prev_focus != DesktopFocus::RightAi {
                self.prev_focus
            } else {
                DesktopFocus::Editor
            };
            self.set_focus(back);
        } else {
            self.pref_right_open = true;
            self.set_focus(DesktopFocus::RightAi);
        }
    }

    fn focus_name(&self, f: DesktopFocus) -> &'static str {
        match f {
            DesktopFocus::Explorer => self.t("文件", "Files"),
            DesktopFocus::Editor => self.t("代码", "Editor"),
            DesktopFocus::BottomShell => self.t("终端", "Shell"),
            DesktopFocus::RightAi => self.t("AI", "AI"),
        }
    }

    /// 模态对话框开着时的输入路由（见 `is_background_input`）：键盘焦点不在对话框的控件上就整体拿掉；
    /// 在（对话框里的输入框）就只拿掉**业务快捷键**（⌘S 保存、⌘F 查找、⌘W 关标签……），输入框要用的编辑键保留。
    /// 否则底层的编辑器、远程 Markdown、终端会自己读这些快捷键：对话框开着，底下的文件被保存。
    fn route_modal_input(&self, ctx: &egui::Context) {
        if !self.any_modal_open() {
            return;
        }
        let in_dialog = focus_is_in_a_dialog(ctx);
        let mut escape = false;
        ctx.input_mut(|i| {
            if in_dialog {
                i.events.retain(|e| !is_background_shortcut(e));
            } else {
                escape = i.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::Key {
                            key: egui::Key::Escape,
                            pressed: true,
                            ..
                        }
                    )
                });
                i.events.retain(|e| !is_background_input(e));
            }
        });
        if escape {
            ctx.data_mut(|d| d.insert_temp(widgets::modal_escape_id(), true));
        }
    }

    /// 有没有任何模态对话框开着（应用级、面板级、推送确认、旧目录导入、远程连接 / 登录 / 接管 / 目录选择）。
    /// **这是“什么算模态”的唯一定义**：输入过滤（`route_modal_input`）和快捷键分派（`handle_shortcuts`）都只问它；
    /// 新增对话框只需要在这里登记，并在测试 `no_business_shortcut_reaches_the_workbench_under_any_modal` 的清单里加一行。
    fn any_modal_open(&self) -> bool {
        self.paste_pending
            || self.confirm.is_some()
            || self.takeover.is_some()
            || self.rename_session.is_some()
            || self.quick_open
            || self.project_search_open
            || self.view_ref().1.has_dialog()
            || !matches!(
                self.view_ref().0.push_plan(),
                rd_workbench::workbench::PlanState::Idle
            )
            || matches!(self.legacy_import, Some(LegacyImport::Ready(_)))
            || self.remote_ui.has_dialog()
            || self.file_dialog.is_some()
            || self.clone_dialog_visible()
            || self.show_host
    }

    /// 桌面端统一键盘分派：浮层/弹窗 → 焦点保护 → 工作台快捷键。
    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let has_modal = self.confirm.is_some()
            || self.takeover.is_some()
            || self.rename_session.is_some()
            || self.quick_open
            || self.project_search_open;
        if has_modal {
            // Esc 可能被帧首的模态过滤换成了标记；一次 Esc 只取消一层，处理完把标记清掉，免得面板里的对话框也跟着关
            let esc = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                || ctx
                    .data(|d| d.get_temp::<bool>(widgets::modal_escape_id()))
                    .unwrap_or(false);
            if esc {
                ctx.data_mut(|d| d.insert_temp(widgets::modal_escape_id(), false));
                if self.confirm.is_some() {
                    self.confirm = None;
                } else if self.takeover.is_some() {
                    self.takeover = None;
                } else if self.rename_session.is_some() {
                    self.rename_session = None;
                } else if self.quick_open {
                    self.quick_open = false;
                } else if self.project_search_open {
                    self.project_search_open = false;
                }
            }
            return;
        }
        // 面板里的对话框（放弃修改、保存冲突、推送确认）开着：快捷键不能作用到它底下的标签（⌘W 会让对话框里的下标指向别的标签）。
        // Esc 不在这里消费，对话框自己处理。
        if self.any_modal_open() {
            return;
        }

        let mac = cfg!(target_os = "macos");
        let in_term = self.focus.is_terminal();

        // 1. 底部 Shell 往返：macOS Control+` / Windows&Linux Ctrl+`（终端聚焦时也生效）
        let ctrl_backtick = egui::Modifiers {
            ctrl: true,
            ..egui::Modifiers::NONE
        };
        if ctx.input_mut(|i| i.consume_key(ctrl_backtick, egui::Key::Backtick)) {
            self.toggle_bottom_shell();
            return;
        }

        // 2. 右侧 AI 往返：macOS ⌘⌥I / Windows&Linux Ctrl+Alt+I（终端聚焦时也生效）
        let ai_mod = egui::Modifiers {
            command: true,
            alt: true,
            ..egui::Modifiers::NONE
        };
        if ctx.input_mut(|i| i.consume_key(ai_mod, egui::Key::I)) {
            self.toggle_right_ai();
            return;
        }

        // Windows/Linux 终端聚焦时，把 Ctrl+P/B/W/S 留给 CLI（不劫持）
        let allow_cmd_in_term = mac;
        if in_term && !allow_cmd_in_term {
            return;
        }

        // 3. ⌘B / Ctrl+B：显示或隐藏左侧栏
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::B)) {
            self.pref_left_open = !self.pref_left_open;
            return;
        }

        // 4. ⇧⌘P / Ctrl+Shift+P：命令面板
        let cmd_shift = egui::Modifiers {
            command: true,
            shift: true,
            ..egui::Modifiers::NONE
        };
        if ctx.input_mut(|i| i.consume_key(cmd_shift, egui::Key::P)) {
            self.quick_open = true;
            self.quick_query = "> ".into();
            return;
        }

        // 5. ⌘P / Ctrl+P：快速打开
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::P)) {
            self.quick_open = true;
            self.quick_query.clear();
            return;
        }

        // 5b. ⇧⌘F / Ctrl+Shift+F：项目全局内容搜索（仅非终端聚焦，Windows 终端聚焦留给终端查找）
        if !in_term && ctx.input_mut(|i| i.consume_key(cmd_shift, egui::Key::F)) {
            self.project_search_open = true;
            return;
        }

        // 以下快捷键仅在非终端聚焦时对编辑区生效
        if in_term {
            return;
        }

        // 6. 编辑区 F1：命令面板
        if self.focus == DesktopFocus::Editor
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F1))
        {
            self.quick_open = true;
            self.quick_query = "> ".into();
            return;
        }

        // 7. ⌘S / Ctrl+S：保存当前编辑文件
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) {
            // 只有当前标签在编辑时才保存；结果（冲突对话框 / 失败原因）和工具栏的保存按钮走同一条路
            let (wb, st) = self.view();
            if wb.active_tab().is_some_and(|t| t.edit.is_some()) {
                panes::save_active_edit(wb, st);
            }
            return;
        }

        // 8. ⌘[（Windows/Linux Alt+←）：后退到跳转来源（终端会话或 diff 位置）
        let go_back = if cfg!(target_os = "macos") {
            ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::OpenBracket))
        } else {
            ctx.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowLeft))
        };
        if go_back && !self.remote_ui.is_active() && !self.nav_stack.is_empty() {
            self.go_back();
            return;
        }

        // 9. ⌘W / Ctrl+W：关闭当前标签（脏文件走保护）
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::W)) {
            let wb = self.view().0;
            let idx = wb.active();
            let dirty = wb
                .active_tab()
                .and_then(|t| t.edit.as_ref())
                .is_some_and(|e| e.dirty());
            if !dirty && !wb.tabs().is_empty() {
                wb.close_tab(idx);
            }
        }
    }

    /// 连接远程宿主机用的配置：与内嵌宿主机用同一个 server，但密钥、设备名都是桌面客户端自己的。
    fn remote_cfg(&self) -> rd_workbench::remote::ClientCfg {
        rd_workbench::remote::ClientCfg {
            server: self.saved.server.clone(),
            pin: self.saved.pin_bytes(),
            key_path: self.dir.join(rd_workbench::remote::CLIENT_KEY_FILE),
            device_name: rd_workbench::remote::client_device_name(&self.saved.device_name),
        }
    }

    /// 当前画的是哪个工作区：远程标签激活时是它的工作台和界面状态，否则是本机的。
    fn view(&mut self) -> (&mut Workbench, &mut panes::UiState) {
        match self.remote_ui.view_mut() {
            Some(v) => v,
            None => (&mut self.wb, &mut self.ui_state),
        }
    }

    fn view_ref(&self) -> (&Workbench, &panes::UiState) {
        self.remote_ui.view().unwrap_or((&self.wb, &self.ui_state))
    }

    fn current_project_name(&self) -> Option<String> {
        self.wb
            .project_dir()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
    }

    /// 右侧 AI 栏：单行标题 + 单行横向滚动会话条 + 完整交互终端（会话增加不挤占正文高度）。
    fn ai_pane(&mut self, ui: &mut egui::Ui) {
        let is_focused = self.focus == DesktopFocus::RightAi;
        let terminal_font = egui::FontId::monospace(14.0);
        let Some(host) = self.running.as_ref().map(|r| r.state.clone()) else {
            ui.label(
                RichText::new(self.t(
                    "宿主机未运行。点顶栏“启动”后即可创建 AI 会话。",
                    "Host is stopped. Press Start to open AI sessions.",
                ))
                .color(panes::weak_color()),
            );
            return;
        };
        self.terms.ensure_tool(&host);
        let ai_names = Terminals::ai_tool_names(&host);
        let all_names = Terminals::tool_names(&host);
        let choices = if ai_names.is_empty() {
            &all_names
        } else {
            &ai_names
        };
        if !choices.contains(&self.terms.tool) {
            if let Some(first) = choices.first() {
                self.terms.tool = first.clone();
            }
        }
        let cwd = self.wb.project_dir();
        let proj = self.current_project_name();
        let project_id = self.wb.active_project_id().map(str::to_string);
        let ext_count = self.terms.externals().len();

        // 当前项目的会话（加上来源不明的）：一个会话一个顶部标签。顶行的外观在 ai_panel，和远程主机视图共用
        let sessions = self.terms.sessions_for(&host, TermSlot::Ai);
        let active = self.terms.active_id_in(TermSlot::Ai);
        let tabs: Vec<ai_panel::AiTab> = sessions
            .iter()
            .filter(|s| {
                let pid = self.terms.meta(s.id).and_then(|m| m.project_id.as_deref());
                pid.is_none() || pid == project_id.as_deref() || active == Some(s.id)
            })
            .map(|s| {
                let local = usize::from(self.terms.slot_of_active(s.id).is_some());
                let other = s.attached.saturating_sub(local);
                let name = self.terms.display_name(s);
                let badge = if other > 0 {
                    format!(" +{other}")
                } else {
                    String::new()
                };
                let proj_tag = self
                    .terms
                    .meta(s.id)
                    .and_then(|m| m.project.as_deref())
                    .map(|p| format!(" [{p}]"))
                    .unwrap_or_default();
                let custom = self
                    .terms
                    .meta(s.id)
                    .and_then(|m| m.custom_name.clone())
                    .unwrap_or_default();
                let attention = self.attention.contains(&s.id);
                let wait = if attention {
                    self.t(" · 需要处理", " · needs you")
                } else {
                    ""
                };
                ai_panel::AiTab {
                    id: s.id,
                    title: format!("{name}{badge}"),
                    tooltip: format!("{name}{proj_tag}{wait}"),
                    running: s.running,
                    attention,
                    name,
                    custom,
                    other,
                }
            })
            .collect();
        let new_tip = self.t(
            "在当前项目新建 AI 会话",
            "New AI session in current project",
        );
        let ext_lbl = if self.cjk {
            format!("接管 {ext_count}")
        } else {
            format!("Take over {ext_count}")
        };
        let taking_any = self.terms.taking.is_some();
        let show_ext = self.show_externals;
        let mut tool = self.terms.tool.clone();
        let mut toggle_ext = false;
        let header = ai_panel::AiHeader {
            tabs: &tabs,
            active,
            tools: choices,
            new_tip,
            id_salt: "ai",
            cjk: self.cjk,
            local_actions: true,
        };
        let ev = ai_panel::header(ui, &header, &mut tool, |ui| {
            if (ext_count > 0 || taking_any)
                && ui
                    .selectable_label(show_ext, RichText::new(&ext_lbl).small())
                    .clicked()
            {
                toggle_ext = true;
            }
        });
        // 标题条已经占掉高度：新建/接管用的初始行列从标题条以下的实际终端区域算
        if let Some((r, c)) = terminal::available_grid(ui, &terminal_font) {
            self.terms.set_initial_size(TermSlot::Ai, r, c);
        }
        self.terms.tool = tool;
        if ev.focus {
            self.set_focus(DesktopFocus::RightAi);
        }
        if toggle_ext {
            self.show_externals = !self.show_externals;
        }
        if ev.create {
            self.terms.create_in(
                TermSlot::Ai,
                &host,
                cwd.clone(),
                proj.clone(),
                project_id.clone(),
            );
            self.set_focus(DesktopFocus::RightAi);
        }
        if let Some(id) = ev.pick {
            self.switch_to_session_project(id);
            let slot = self.terms.attach_in(TermSlot::Ai, id, &host);
            self.set_focus(if slot == TermSlot::Shell {
                DesktopFocus::BottomShell
            } else {
                DesktopFocus::RightAi
            });
        }
        if ev.detach {
            self.terms.detach_in(TermSlot::Ai);
        }
        if ev.fit {
            if let Some(t) = self.terms.active_in(TermSlot::Ai) {
                t.force_fit();
            }
        }
        if let Some(r) = ev.rename {
            self.rename_session = Some(r);
        }
        if let Some((id, name, other_attached)) = ev.kill {
            let is_running = tabs.iter().find(|t| t.id == id).is_some_and(|t| t.running);
            if is_running {
                self.confirm = Some(Confirm::KillSession {
                    id,
                    name,
                    other_attached,
                });
            } else if let Some(e) = self.terms.close(id, &host) {
                self.message = Some((
                    rd_workbench::tf!(
                        "关闭会话失败，记录已保留：{e}",
                        "Failed to close the session, record kept: {e}"
                    ),
                    true,
                ));
            }
        }

        if let Some(e) = &self.terms.error {
            ui.label(
                RichText::new(e)
                    .small()
                    .color(panes::tone_color(rd_workbench::workbench::Tone::Conflict)),
            );
        }
        if self.show_externals || self.terms.taking.is_some() {
            self.external_section(ui);
        }
        ui.separator();

        let font = terminal_font;
        match self.terms.active_in(TermSlot::Ai) {
            Some(t) => {
                let sid = t.session_id();
                let out = terminal::show(t, ui, &font, is_focused);
                if out.clicked {
                    self.set_focus(DesktopFocus::RightAi);
                }
                if let Some(hit) = out.open_path {
                    self.open_terminal_path(sid, TermSlot::Ai, hit);
                }
            }
            None => {
                if ai_panel::empty_state(ui, self.cjk, proj.as_deref(), new_tip, true, None) {
                    self.terms
                        .create_in(TermSlot::Ai, &host, cwd, proj, project_id);
                    self.set_focus(DesktopFocus::RightAi);
                }
                if ext_count > 0 && !self.show_externals {
                    ui.vertical_centered(|ui| {
                        ui.add_space(8.0);
                        let lbl = if self.cjk {
                            format!("接管外部会话 ({ext_count})")
                        } else {
                            format!("Take over session ({ext_count})")
                        };
                        if widgets::secondary_button(ui, &lbl).clicked() {
                            self.show_externals = true;
                        }
                    });
                }
            }
        }
    }

    /// 中栏底部独立 Shell 终端：单行标签栏（32 点）+ 交互终端，最大化只占中栏，不影响左右栏。
    fn bottom_shell_pane(&mut self, ui: &mut egui::Ui) {
        let is_focused = self.focus == DesktopFocus::BottomShell;
        if self.remote_ui.is_active() {
            let out = self
                .remote_ui
                .shell_pane(ui, is_focused, self.bottom_maximized);
            if out.focus {
                self.set_focus(DesktopFocus::BottomShell);
            }
            if out.hide {
                self.hide_bottom();
            }
            if out.toggle_max {
                self.bottom_maximized = !self.bottom_maximized;
            }
            return;
        }
        let terminal_font = egui::FontId::monospace(14.0);
        let host = self.running.as_ref().map(|r| r.state.clone());
        let cwd = self.wb.project_dir();
        let proj = self.current_project_name();
        let project_id = self.wb.active_project_id().map(str::to_string);

        // 只列当前项目的终端；来源不明（手机创建）或项目页签已关掉的会话在哪都列出，免得够不着
        let mut sessions = host
            .as_ref()
            .map(|h| self.terms.sessions_for(h, TermSlot::Shell))
            .unwrap_or_default();
        sessions.retain(|s| {
            let owner = self.terms.meta(s.id).and_then(|m| m.project_id.as_deref());
            owner.is_none_or(|p| {
                project_id.as_deref().is_none_or(|now| now == p)
                    || self.wb.project_index(p).is_none()
            })
        });
        let active = self.terms.active_id_in(TermSlot::Shell);
        let tab_items: Vec<shell_panel::ShellTab> = sessions
            .iter()
            .map(|s| {
                let dot = if s.running { "●" } else { "○" };
                let name = self.terms.display_name(s);
                let proj_tag = self
                    .terms
                    .meta(s.id)
                    .filter(|m| m.project_id != project_id)
                    .and_then(|m| m.project.as_deref())
                    .map(|p| format!(" [{p}]"))
                    .unwrap_or_default();
                let custom = self
                    .terms
                    .meta(s.id)
                    .and_then(|m| m.custom_name.clone())
                    .unwrap_or_default();
                let local = usize::from(self.terms.slot_of_active(s.id).is_some());
                let other = s.attached.saturating_sub(local);
                shell_panel::ShellTab {
                    id: s.id,
                    label: format!("{dot} {name}{proj_tag}"),
                    name,
                    custom,
                    other,
                    running: s.running,
                }
            })
            .collect();
        let ev = shell_panel::header(
            ui,
            &shell_panel::ShellHeader {
                tabs: &tab_items,
                active,
                focused: is_focused,
                maximized: self.bottom_maximized,
                can_create: host.is_some(),
                can_rename: true,
                cjk: self.cjk,
            },
        );
        if let Some((r, c)) = terminal::available_grid(ui, &terminal_font) {
            self.terms.set_initial_size(TermSlot::Shell, r, c);
        }

        if ev.focus {
            self.set_focus(DesktopFocus::BottomShell);
        }
        if ev.hide {
            self.hide_bottom();
        }
        if ev.toggle_max {
            self.bottom_maximized = !self.bottom_maximized;
        }

        if let Some(h) = &host {
            if ev.create {
                self.terms.create_in(
                    TermSlot::Shell,
                    h,
                    cwd.clone(),
                    proj.clone(),
                    project_id.clone(),
                );
                self.set_focus(DesktopFocus::BottomShell);
            }
            if let Some(id) = ev.pick {
                self.switch_to_session_project(id);
                let slot = self.terms.attach_in(TermSlot::Shell, id, h);
                self.set_focus(if slot == TermSlot::Ai {
                    DesktopFocus::RightAi
                } else {
                    DesktopFocus::BottomShell
                });
            }
        }
        if ev.detach {
            self.terms.detach_in(TermSlot::Shell);
        }
        if ev.fit {
            if let Some(t) = self.terms.active_in(TermSlot::Shell) {
                t.force_fit();
            }
        }
        if let Some((id, cur)) = ev.rename {
            self.rename_session = Some((id, cur));
        }
        if let Some((id, name, other_attached)) = ev.kill {
            // 进程已经退出的直接移除，没什么可确认的
            if tab_items.iter().any(|t| t.id == id && t.running) {
                self.confirm = Some(Confirm::KillSession {
                    id,
                    name,
                    other_attached,
                });
            } else if let Some(h) = &host {
                if let Some(e) = self.terms.close(id, h) {
                    self.message = Some((e, true));
                }
            }
        }

        let font = terminal_font;
        match (host, self.terms.active_in(TermSlot::Shell)) {
            (_, Some(t)) => {
                let sid = t.session_id();
                let out = terminal::show(t, ui, &font, is_focused);
                if out.clicked {
                    self.set_focus(DesktopFocus::BottomShell);
                }
                if let Some(hit) = out.open_path {
                    self.open_terminal_path(sid, TermSlot::Shell, hit);
                }
            }
            (Some(h), None) => {
                if shell_panel::empty_state(ui, self.cjk) {
                    self.terms
                        .create_in(TermSlot::Shell, &h, cwd, proj, project_id);
                    self.set_focus(DesktopFocus::BottomShell);
                }
            }
            (None, None) => {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        RichText::new(self.t(
                            "宿主机未运行，启动后可在此打开 Shell 终端",
                            "Host is stopped; start it to open a Shell terminal",
                        ))
                        .color(panes::weak_color()),
                    );
                });
            }
        }
    }

    fn hide_bottom(&mut self) {
        self.pref_bottom_open = false;
        self.bottom_maximized = false;
        if self.focus == DesktopFocus::BottomShell {
            self.set_focus(DesktopFocus::Editor);
        }
    }

    /// 从终端点击路径跳转源码（按当前项目安全校验，越界路径不自动打开）。
    /// ⌘/Ctrl+点击终端里的路径：唯一命中直接开到对应行；只能按文件名猜时交给快速打开选；
    /// 项目外或不存在的路径不打开，用浮条说明原因。跳转前把来源会话压入后退栈。
    fn open_terminal_path(&mut self, session_id: u64, slot: TermSlot, hit: terminal::PathHit) {
        let meta = self.terms.meta(session_id);
        let cwd = meta.and_then(|m| m.cwd.clone());
        let project_id = meta.and_then(|m| m.project_id.clone());
        if let Some(pid) = project_id {
            if self.wb.active_project_id() != Some(pid.as_str()) {
                match self.wb.project_index(&pid) {
                    Some(i) => {
                        self.wb.select(Some(i));
                        self.on_project_switched();
                    }
                    None => {
                        let msg = format!(
                            "{}：{}",
                            self.t("会话所属项目已关闭", "The session's project is closed"),
                            hit.path
                        );
                        self.link_notice = Some((msg, Instant::now()));
                        return;
                    }
                }
            }
        }
        let found = self.wb.resolve_terminal_path(cwd.as_deref(), &hit.path);
        self.follow_path(found, hit.path, hit.line, Some((session_id, slot)));
    }

    /// 按解析结果打开当前项目（本机或远程）里的文件；`origin` 是来源终端，本机会话用它回跳。
    fn follow_path(
        &mut self,
        found: PathResolution,
        raw: String,
        line: Option<usize>,
        origin: Option<(u64, TermSlot)>,
    ) {
        match found {
            PathResolution::Open(rel) => {
                if let Some((session_id, slot)) = origin {
                    self.nav_stack
                        .push(NavOrigin::Terminal { session_id, slot });
                }
                let wb = self.view().0;
                match line {
                    Some(ln) => wb.open_file_at(&rel, ln, false),
                    None => wb.open_file(&rel),
                }
                self.set_focus(DesktopFocus::Editor);
            }
            PathResolution::Candidates(_) => {
                self.quick_open = true;
                self.quick_query = match line {
                    Some(ln) => format!("{raw}:{ln}"),
                    None => raw,
                };
            }
            PathResolution::NotFound => {
                let msg = format!(
                    "{}：{raw}",
                    self.t("当前项目里没有这个文件", "Not found in this project")
                );
                self.link_notice = Some((msg, Instant::now()));
            }
            PathResolution::Outside => {
                let msg = format!(
                    "{}：{raw}",
                    self.t(
                        "路径在项目目录之外，未打开",
                        "Path is outside the project, not opened"
                    )
                );
                self.link_notice = Some((msg, Instant::now()));
            }
        }
    }

    /// 远程终端里点中的路径，以及等文件清单刷新后的结果。
    fn remote_path_clicks(&mut self) {
        if let Some((sid, _, hit)) = self.remote_ui.take_path_hit() {
            let cwd = self.remote_ui.session_cwd(sid);
            let found = self
                .remote_ui
                .view_mut()
                .and_then(|(wb, _)| wb.click_terminal_path(&cwd, &hit.path, hit.line));
            if let Some(found) = found {
                self.follow_path(found, hit.path, hit.line, None);
            }
        }
        let later = self
            .remote_ui
            .view_mut()
            .and_then(|(wb, _)| wb.take_resolved_path());
        if let Some((found, raw, line)) = later {
            self.follow_path(found, raw, line, None);
        }
    }

    /// 返回上一个跳转来源：终端会话回到原槽位并聚焦，diff 重新打开原标签并恢复改动块位置。
    fn go_back(&mut self) {
        let Some(origin) = self.nav_stack.pop() else {
            return;
        };
        match origin {
            NavOrigin::Terminal { session_id, slot } => {
                if let Some(host) = self.running.as_ref().map(|r| r.state.clone()) {
                    self.switch_to_session_project(session_id);
                    let s = self.terms.attach_in(slot, session_id, &host);
                    self.set_focus(if s == TermSlot::Shell {
                        DesktopFocus::BottomShell
                    } else {
                        DesktopFocus::RightAi
                    });
                }
            }
            NavOrigin::Diff {
                project_id,
                rel,
                staged,
                hunk,
            } => {
                if let Some(pid) = project_id {
                    if self.wb.active_project_id() != Some(pid.as_str()) {
                        if let Some(i) = self.wb.project_index(&pid) {
                            self.wb.select(Some(i));
                            self.on_project_switched();
                        }
                    }
                }
                self.wb.open_diff(&rel, staged);
                self.ui_state.diff_hunk = hunk;
                self.set_focus(DesktopFocus::Editor);
            }
        }
    }

    /// 「打开文件…」：系统文件对话框，从当前项目目录起；选中的文件必须在项目内（越界提示，不自动打开）。
    fn open_file_dialog(&mut self, ctx: &egui::Context) {
        // 系统文件对话框看不到远程磁盘：用应用内对话框浏览对端项目目录
        if let Some((wb, _)) = self.remote_ui.view() {
            self.file_dialog = Some(file_dialog::FileDialog::open(wb));
            return;
        }
        let Some(dir) = self.wb.project_dir().map(|d| d.to_path_buf()) else {
            self.message = Some((
                self.t("先选择一个项目再打开文件", "Select a project first")
                    .into(),
                true,
            ));
            return;
        };
        let dialog = rfd::AsyncFileDialog::new().set_directory(&dir).pick_file();
        self.pick(ctx, Picking::OpenFile { dir }, dialog);
    }

    /// 全局 Toast：打开文件失败、保存报错、替换了几处……之前只写进 `message`，而它只在“设备”浮窗里才渲染，用户看不到。
    /// 出现几秒后自动消失（错误停得久一点），也能手动点 ×。
    fn show_toast(&mut self, ctx: &egui::Context) {
        match (&self.message, &self.toast) {
            (Some((m, e)), Some((tm, te, _))) if m == tm && e == te => {}
            (Some((m, e)), _) => self.toast = Some((m.clone(), *e, Instant::now())),
            (None, _) => self.toast = None,
        }
        let Some((text, is_err, at)) = self.toast.clone() else {
            return;
        };
        let life = Duration::from_secs(if is_err { 7 } else { 3 });
        if at.elapsed() >= life {
            // 清掉 message：同样的提示再出现时才会重新弹
            self.toast = None;
            self.message = None;
            return;
        }
        ctx.request_repaint_after(life - at.elapsed());
        let mut close = false;
        egui::Area::new(egui::Id::unique("global_toast"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -36.0])
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    let max_w = (ctx.content_rect().width() - 32.0).clamp(200.0, 520.0);
                    ui.set_max_width(max_w);
                    ui.horizontal(|ui| {
                        let color = if is_err {
                            panes::tone_color(rd_workbench::workbench::Tone::Conflict)
                        } else {
                            panes::tone_color(rd_workbench::workbench::Tone::Added)
                        };
                        ui.label(RichText::new("●").small().color(color));
                        ui.add(egui::Label::new(RichText::new(&text)).wrap());
                        if ui.small_button("×").clicked() {
                            close = true;
                        }
                    });
                });
            });
        if close {
            self.toast = None;
            self.message = None;
        }
    }

    /// 检查新版本：后台线程读 GitHub Release 的最新 tag，结果经 channel 回传，
    /// 主循环 poll 到后提示。请求会暴露 IP 给 GitHub，隐私文案里要写明。
    fn check_update(&mut self, ctx: &egui::Context) {
        if self.update_check.is_some() {
            self.update_quiet = false; // 后台正在查：结果改为要告诉用户
            return;
        }
        self.update_quiet = false;
        self.spawn_update_check(ctx);
        self.message = Some((
            rd_workbench::tf!(
                "正在检查新版本…（当前 {}）",
                "Checking for updates… (current {})",
                crate::update::CURRENT_VERSION
            ),
            false,
        ));
    }

    fn spawn_update_check(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let result = crate::update::check_latest();
            let _ = tx.send(result);
            ctx2.request_repaint();
        });
        self.update_check = Some(rx);
    }

    /// 启动时和之后每 6 小时在后台查一次并下载；只对带更新源构建的版本生效。
    fn auto_check_update(&mut self, ctx: &egui::Context) {
        const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
        let due = self.update_checked.is_none_or(|t| t.elapsed() >= EVERY);
        if !due || self.update_check.is_some() || self.update_install.is_some() {
            return;
        }
        self.update_checked = Some(Instant::now());
        if !cfg!(test) && rd_update::app::built_in().is_some() {
            self.update_quiet = true;
            self.spawn_update_check(ctx);
        }
    }

    fn install_update(&mut self, ctx: &egui::Context) {
        let Some(ready) = self.update_ready.clone() else {
            return;
        };
        if self.update_install.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let result = ready.install(false).map_err(|e| format!("{e:#}"));
            let _ = tx.send(result);
            ctx2.request_repaint();
        });
        self.update_install = Some(rx);
        self.message = Some((
            self.t("正在安装新版本…", "Installing the update…").into(),
            false,
        ));
    }

    /// 装好后停掉宿主机、关窗口；新版本在事件循环退出后启动。
    fn poll_update_install(&mut self, ctx: &egui::Context) {
        let Some(done) = self
            .update_install
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
        else {
            return;
        };
        self.update_install = None;
        match done {
            Ok(()) => {
                if let (Some(ready), Ok(mut next)) =
                    (&self.update_ready, crate::update::RELAUNCH.lock())
                {
                    *next = ready.kind.relaunch();
                }
                self.stop();
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => {
                self.message = Some((
                    rd_workbench::tf!("安装新版本失败：{e}", "Failed to install the update: {e}"),
                    true,
                ));
            }
        }
    }

    fn poll_update_check(&mut self) {
        let done = match &self.update_check {
            Some(rx) => match rx.try_recv() {
                Ok(r) => Some(r),
                Err(mpsc::TryRecvError::Disconnected) => Some(crate::update::CheckResult::Failed(
                    rd_workbench::lang::t(
                        "检查线程意外结束",
                        "The update check thread stopped unexpectedly",
                    )
                    .into(),
                )),
                Err(mpsc::TryRecvError::Empty) => None,
            },
            None => None,
        };
        if let Some(result) = done {
            self.update_check = None;
            let quiet = std::mem::take(&mut self.update_quiet);
            match result {
                crate::update::CheckResult::UpToDate | crate::update::CheckResult::Failed(_)
                    if quiet => {}
                crate::update::CheckResult::Ready(ready) => {
                    self.message = Some((
                        rd_workbench::tf!(
                            "新版本 {} 已下载，在“设备”页底部点“安装并重启”",
                            "Version {} downloaded. Install it from the bottom of the Device page",
                            ready.version
                        ),
                        false,
                    ));
                    self.update_ready = Some(ready);
                }
                crate::update::CheckResult::UpToDate => {
                    self.message = Some((
                        rd_workbench::tf!(
                            "已是最新版本（{}）",
                            "Up to date ({})",
                            crate::update::CURRENT_VERSION
                        ),
                        false,
                    ));
                }
                crate::update::CheckResult::Available { tag, url } => {
                    self.message = Some((
                        rd_workbench::tf!(
                            "有新版本 {tag}（当前 {}），下载地址：{url}",
                            "New version {tag} (current {}): {url}",
                            crate::update::CURRENT_VERSION
                        ),
                        false,
                    ));
                }
                crate::update::CheckResult::Failed(e) => {
                    self.message = Some((
                        rd_workbench::tf!("检查新版本失败：{e}", "Update check failed: {e}"),
                        true,
                    ));
                }
            }
        }
    }

    fn toggle_agy_bridge(&mut self, on: bool) {
        let (settings_path, script, backup) = (
            quota::agy_settings_path(),
            quota::agy_script_path(),
            quota::agy_backup_path(&settings::dir()),
        );
        let result = if on {
            std::env::current_exe()
                .map_err(|e| quota::Text::from(e.to_string()))
                .and_then(|exe| quota::agy_bridge_enable(&settings_path, &script, &exe, &backup))
        } else {
            quota::agy_bridge_disable(&settings_path, &script, &backup)
        };
        self.agy_bridge = quota::agy_bridge_state(&settings_path, &script);
        self.message = Some(match result {
            Ok(()) if on => (
                self.t(
                    "已启用 agy 额度显示：打开一次 agy 会话后出现在状态栏",
                    "agy quota enabled: it appears after you open an agy session",
                )
                .to_string(),
                false,
            ),
            Ok(()) => (
                self.t(
                    "已关闭 agy 额度显示，agy 设置已还原",
                    "agy quota disabled; agy settings restored",
                )
                .to_string(),
                false,
            ),
            Err(e) => (e.pick(self.cjk).to_string(), true),
        });
    }

    /// 系统对话框一律走异步接口：同步的 `runModal` 会在界面事件回调里再开一层事件循环，
    /// macOS 上对话框里一拖动，鼠标事件重入 winit 就直接 abort。
    fn pick(
        &mut self,
        ctx: &egui::Context,
        purpose: Picking,
        dialog: impl std::future::Future<Output = Option<rfd::FileHandle>> + Send + 'static,
    ) {
        if self.picking.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let picked = tokio::runtime::Builder::new_current_thread()
                .build()
                .ok()
                .and_then(|rt| rt.block_on(dialog));
            let _ = tx.send(picked.map(|f| f.path().to_path_buf()));
            ctx.request_repaint();
        });
        self.picking = Some((purpose, rx));
    }

    fn poll_picking(&mut self) {
        let Some((_, rx)) = &self.picking else {
            return;
        };
        let picked = match rx.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            r => r.ok().flatten(),
        };
        if let (Some((purpose, _)), Some(p)) = (self.picking.take(), picked) {
            self.picked(purpose, p);
        }
    }

    fn picked(&mut self, purpose: Picking, p: PathBuf) {
        match purpose {
            Picking::OpenFolder => self.open_picked_folder(p),
            Picking::ScanRoot => self.draft.scan_roots.push(p.display().to_string()),
            Picking::CloneParent => {
                if let Some(d) = &mut self.clone_dialog {
                    d.set_parent(p.display().to_string());
                }
            }
            Picking::OpenFile { dir } => self.open_picked_file(&dir, p),
            Picking::SaveAs { dir, rel } => self.save_as_picked(&dir, &rel, p),
        }
    }

    /// 「打开目录…」：显式打开一个项目目录（不要求是 Git 仓库），立即对宿主机和手机生效。
    fn open_folder_dialog(&mut self, ctx: &egui::Context) {
        // macOS 的对话框能同时选文件夹和工作区文件；别的系统走单独的“打开工作区文件”
        #[cfg(target_os = "macos")]
        let dialog = workspace_dialog().pick_file_or_folder();
        #[cfg(not(target_os = "macos"))]
        let dialog = rfd::AsyncFileDialog::new().pick_folder();
        self.pick(ctx, Picking::OpenFolder, dialog);
    }

    fn open_workspace_dialog(&mut self, ctx: &egui::Context) {
        let dialog = workspace_dialog().pick_file();
        self.pick(ctx, Picking::OpenFolder, dialog);
    }

    /// 「克隆仓库…」：默认放在当前项目旁边。已经有一个在后台时，重新显示它。
    fn open_clone_dialog(&mut self) {
        if let Some(d) = &mut self.clone_dialog {
            d.hidden = false;
            return;
        }
        if self.remote_ui.is_active() {
            self.open_remote_clone_dialog();
            return;
        }
        let parent = self
            .wb
            .project_dir()
            .and_then(|d| d.parent().map(PathBuf::from))
            .or_else(|| {
                std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                    .map(PathBuf::from)
            })
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        self.clone_dialog = Some(clone_dialog::CloneDialog::new(parent));
    }

    /// 远程标签上的「克隆仓库…」：克隆到那台宿主机，不动本机。
    fn open_remote_clone_dialog(&mut self) {
        let Some(host) = self
            .remote_ui
            .host_mut()
            .filter(|h| h.status == rd_workbench::remote::Status::Ready)
        else {
            let msg = self.t("远程宿主机还没连上", "The remote host is not connected");
            self.message = Some((msg.into(), true));
            return;
        };
        if !host.supports_clone() {
            let msg = self.t(
                "远程宿主机版本太旧，不支持克隆，请升级",
                "The remote host is too old to clone; upgrade it",
            );
            self.message = Some((msg.into(), true));
            return;
        }
        host.browse = None;
        host.browse_dir("", false);
        self.clone_dialog = Some(clone_dialog::CloneDialog::new_remote(
            clone_dialog::RemoteTarget {
                host_id: host.entry.id.clone(),
                host_name: host.entry.name.clone(),
            },
        ));
    }

    fn poll_clone(&mut self) {
        let Some(dialog) = &mut self.clone_dialog else {
            return;
        };
        let Some(result) = dialog.poll() else {
            return;
        };
        let hidden = dialog.hidden;
        let remote = dialog.remote.is_some();
        match result {
            // 远程：仓库在对端，本机项目列表不能动
            Ok(repo) if remote => {
                self.clone_dialog = None;
                match self.remote_ui.host_mut() {
                    // 和「打开远程目录」一样：项目列表到了就新开标签
                    Some(host) if !hidden => host.opened = Some(repo.project),
                    _ => {
                        self.message = Some((
                            format!("{}：{}", self.t("克隆完成", "Cloned"), repo.path),
                            false,
                        ))
                    }
                }
            }
            Ok(repo) if !hidden => {
                self.clone_dialog = None;
                self.open_picked_folder(PathBuf::from(repo.path));
            }
            // 在后台完成：只加进项目列表，不打断手头的工作
            Ok(repo) => {
                self.clone_dialog = None;
                self.message = Some(match self.projects.open(std::path::Path::new(&repo.path)) {
                    Ok(p) => {
                        self.persist_projects();
                        (
                            format!("{}：{}", self.t("克隆完成", "Cloned"), p.name),
                            false,
                        )
                    }
                    Err(e) => (format!("{e:#}"), true),
                });
            }
            // 对话框开着时原因显示在里面；在后台失败的用提示告知
            Err(e) if hidden => {
                self.clone_dialog = None;
                self.message = Some((e, true));
            }
            Err(_) => {}
        }
    }

    fn clone_window(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.clone_dialog.as_mut().filter(|d| !d.hidden) else {
            return;
        };
        // 远程请求只发给发起时的那台宿主机
        let mut host = dialog.remote.as_ref().and_then(|r| {
            self.remote_ui
                .host_mut()
                .filter(|h| h.entry.id == r.host_id)
        });
        dialog.listing = host.as_ref().and_then(|h| h.browse.clone());
        let lost = || {
            rd_workbench::lang::t(
                "已经不在和这台宿主机的连接上，请重新打开克隆",
                "No longer connected to this host; open Clone again",
            )
            .to_string()
        };
        match dialog.show(ctx) {
            clone_dialog::CloneAction::None => {}
            clone_dialog::CloneAction::Start => match (host.as_mut(), dialog.request()) {
                (Some(h), Some((source, parent))) => {
                    dialog.set_clone_job(h.clone_repo(&source, &parent))
                }
                (None, _) => dialog.fail(lost()),
                _ => {}
            },
            clone_dialog::CloneAction::FetchRepos => match host.as_mut() {
                Some(h) => dialog.set_repos_job(h.github_repos()),
                None => dialog.fail(lost()),
            },
            clone_dialog::CloneAction::BrowseRemote(path) => match host.as_ref() {
                Some(h) => h.browse_dir(&path, false),
                None => dialog.fail(lost()),
            },
            clone_dialog::CloneAction::Close => self.clone_dialog = None,
            clone_dialog::CloneAction::Browse => {
                let dialog = rfd::AsyncFileDialog::new().pick_folder();
                self.pick(ctx, Picking::CloneParent, dialog);
            }
        }
    }

    fn clone_dialog_visible(&self) -> bool {
        self.clone_dialog.as_ref().is_some_and(|d| !d.hidden)
    }

    fn open_picked_file(&mut self, dir: &std::path::Path, p: PathBuf) {
        // 对话框开着的时候项目被换走了（手机关了它）：选的是另一个项目里的文件
        if self.wb.project_dir().as_deref() != Some(dir) {
            return;
        }
        match self.wb.roots().and_then(|r| r.virtual_of(&p)) {
            Some(rel) => self.wb.open_file(&rel),
            None => {
                let msg = format!(
                    "{}：{}",
                    self.t(
                        "文件在当前项目之外，未打开",
                        "File is outside the project, not opened"
                    ),
                    p.display()
                );
                self.message = Some((msg, true));
            }
        }
    }

    fn open_picked_folder(&mut self, p: PathBuf) {
        match self.wb.open_dir(&p) {
            Ok(proj) => {
                self.persist_projects();
                self.on_project_switched();
                self.message = Some((
                    format!("{}：{}", self.t("已打开项目", "Opened project"), proj.name),
                    false,
                ));
            }
            Err(e) => {
                let msg = format!("{}：{}", self.t("无法打开目录", "Cannot open folder"), e);
                self.message = Some((msg, true));
            }
        }
    }

    /// 项目列表变化后写回 host.toml（桌面界面与手机共用同一份已打开列表）。
    fn persist_projects(&mut self) {
        let projects = self.wb.saved_projects();
        if projects == self.saved.projects && projects == self.draft.projects {
            return;
        }
        self.saved.projects = projects.clone();
        self.draft.projects = projects;
        if let Err(e) = self.saved.save(&self.dir) {
            self.message = Some((format!("{e:#}"), true));
        }
    }

    /// 切换或关闭项目后清掉只属于原项目的瞬态状态。
    /// 活动项目和上次看到的不一样就做切换善后，并记下新的。`tick` 之后、点项目标签之后、帧末都调一次，
    /// 这样同一帧里后画的面板不会带着旧项目的草稿、确认框作用到新项目上。
    fn note_project_switch(&mut self, seen: &mut Option<String>) {
        let now = self.wb.active_project_id().map(str::to_string);
        if *seen != now {
            *seen = now;
            self.on_project_switched();
        }
    }

    /// 别处启动的会话按工作目录归到本机的项目下。
    fn adopt_sessions(&mut self) {
        if let Some(r) = &self.running {
            self.terms.adopt(&r.state, self.wb.projects());
        }
    }

    fn on_project_switched(&mut self) {
        self.adopt_sessions();
        self.follow_project_in_pane(TermSlot::Ai);
        self.follow_project_in_pane(TermSlot::Shell);
        self.ui_state.on_project_switch();
        self.quick_open = false;
        self.quick_query.clear();
        self.project_search_open = false;
        self.link_notice = None;
    }

    /// 切换项目后，右侧 AI 栏和底部终端跟着换：该项目已有会话就挂到最后看的一个，没有就回到该项目的空状态
    /// （原会话仍在后台）。
    fn follow_project_in_pane(&mut self, slot: TermSlot) {
        let Some(host) = self.running.as_ref().map(|r| r.state.clone()) else {
            return;
        };
        let target = self.wb.active_project_id().map(str::to_string);
        let project_of = |terms: &rd_workbench::terminals::Terminals, id: u64| {
            terms.meta(id).and_then(|m| m.project_id.clone())
        };
        let current = self
            .terms
            .active_id_in(slot)
            .map(|id| (id, project_of(&self.terms, id)));
        let sessions: Vec<(u64, Option<String>)> = self
            .terms
            .sessions_for(&host, slot)
            .iter()
            .map(|s| (s.id, project_of(&self.terms, s.id)))
            .collect();
        let cur_ref = current.as_ref().map(|(id, p)| (*id, p.as_deref()));
        let session_refs: Vec<(u64, Option<&str>)> =
            sessions.iter().map(|(id, p)| (*id, p.as_deref())).collect();
        let remembered = target.as_deref().and_then(|t| self.terms.last_in(slot, t));
        match ai_follow(cur_ref, &session_refs, target.as_deref(), remembered) {
            AiFollow::Keep => {}
            AiFollow::Attach(id) => {
                self.terms.attach_in(slot, id, &host);
            }
            AiFollow::Detach => self.terms.detach_in(slot),
        }
    }

    /// 把界面的打开项目切到会话所属项目：点会话标签或后退回终端时，
    /// 避免打开的编辑器/文件树还停在别的项目，和 AI 会话所在项目对不上。
    fn switch_to_session_project(&mut self, session_id: u64) -> bool {
        let Some(pid) = self
            .terms
            .meta(session_id)
            .and_then(|m| m.project_id.clone())
        else {
            return false;
        };
        if self.wb.active_project_id() == Some(pid.as_str()) {
            return false;
        }
        let Some(i) = self.wb.project_index(&pid) else {
            return false;
        };
        self.wb.select(Some(i));
        self.on_project_switched();
        true
    }

    fn request_close_project(&mut self, id: &str) {
        let Some(p) = self.wb.project_by_id(id).cloned() else {
            return;
        };
        // 别处刚启动的会话也要算进来
        self.adopt_sessions();
        let unsaved = self.wb.project_has_unsaved(id);
        let sessions = self.running_sessions_in(id).len();
        if unsaved || sessions > 0 {
            self.confirm = Some(Confirm::CloseProject {
                id: id.to_string(),
                name: p.name,
                unsaved,
                sessions,
                end_sessions: false,
            });
        } else {
            self.do_close_project(id);
        }
    }

    /// 归属该项目、还在运行的终端会话（AI 与 Shell）。
    fn running_sessions_in(&self, project: &str) -> Vec<u64> {
        let Some(r) = &self.running else {
            return Vec::new();
        };
        r.state
            .mgr
            .list()
            .into_iter()
            .filter(|s| {
                s.running
                    && self
                        .terms
                        .meta(s.id)
                        .is_some_and(|m| m.project_id.as_deref() == Some(project))
            })
            .map(|s| s.id)
            .collect()
    }

    fn finish_close_project(&mut self, id: &str, end_sessions: bool) {
        let ending = if end_sessions {
            self.running_sessions_in(id)
        } else {
            Vec::new()
        };
        let path = self.project_path(id);
        let mut failed = None;
        let mut ended = Vec::new();
        if let Some(host) = self.running.as_ref().map(|r| r.state.clone()) {
            for session in ending {
                // 进程一结束就认不出来了，先记下来
                let found = host
                    .mgr
                    .get(session)
                    .map(|s| (self.resumable_of)(&host, &s))
                    .unwrap_or_default();
                match self.terms.close(session, &host) {
                    Some(e) => failed = Some(e),
                    None => ended.extend(found),
                }
            }
        }
        if let Some(path) = path {
            self.ended_ai_later.remove(&path);
            self.ended_ai
                .extend(ended.into_iter().map(|conversation| ended_ai::Ended {
                    project: path.clone(),
                    conversation,
                }));
            self.save_ended_ai();
        }
        self.do_close_project(id);
        if let Some(e) = failed {
            self.message = Some((
                rd_workbench::tf!(
                    "结束会话失败，记录已保留：{e}",
                    "Failed to end the session, record kept: {e}"
                ),
                true,
            ));
        }
    }

    fn project_path(&self, id: &str) -> Option<String> {
        self.wb
            .saved_projects()
            .into_iter()
            .find(|p| p.id == id)
            .map(|p| p.path)
    }

    fn save_ended_ai(&mut self) {
        if let Err(e) = ended_ai::save(&self.dir, &self.ended_ai) {
            self.message = Some((format!("{e:#}"), true));
        }
    }

    /// 当前项目有上次结束掉的对话就问一次。宿主机没在运行时接不回来，等它起来再问。
    fn offer_ended_ai(&mut self) {
        if self.confirm.is_some() || self.running.is_none() || self.ended_ai.is_empty() {
            return;
        }
        let Some(p) = self
            .wb
            .active_project_id()
            .and_then(|id| self.wb.project_by_id(id))
        else {
            return;
        };
        let (id, name) = (p.id.clone(), p.name.clone());
        let Some(project) = self.project_path(&id) else {
            return;
        };
        let count = self
            .ended_ai
            .iter()
            .filter(|e| e.project == project)
            .count();
        if count > 0 && !self.ended_ai_later.contains(&project) {
            self.confirm = Some(Confirm::ResumeAi {
                project,
                name,
                count,
            });
        }
    }

    fn forget_ended_ai(&mut self, project: &str) {
        self.ended_ai.retain(|e| e.project != project);
        self.save_ended_ai();
    }

    /// 接回这个项目结束掉的对话；接不起来的留着记录，并说明原因。
    fn resume_ended_ai(&mut self, project: &str) {
        let Some(host) = self.running.as_ref().map(|r| r.state.clone()) else {
            return;
        };
        let Some(p) = self
            .wb
            .saved_projects()
            .into_iter()
            .find(|p| p.path == project)
            .and_then(|p| self.wb.project_by_id(&p.id).cloned())
        else {
            return;
        };
        let (mut kept, mut failed, mut last) = (Vec::new(), None, None);
        for e in std::mem::take(&mut self.ended_ai) {
            if e.project != project {
                kept.push(e);
                continue;
            }
            match host
                .external
                .resume(&host.mgr, &host.tools, &e.conversation, 30, 100)
            {
                Ok(s) => {
                    self.terms.bind_project(
                        s.id,
                        p.id.clone(),
                        p.name.clone(),
                        PathBuf::from(&e.conversation.cwd),
                    );
                    last = Some(s.id);
                }
                Err(why) => {
                    failed = Some(why);
                    kept.push(e);
                }
            }
        }
        self.ended_ai = kept;
        self.save_ended_ai();
        if let Some(id) = last {
            self.terms.attach_in(TermSlot::Ai, id, &host);
        }
        if let Some(why) = failed {
            self.ended_ai_later.insert(project.to_string());
            self.message = Some((
                format!(
                    "{}：{why}",
                    self.t("接回失败，记录已保留", "Could not resume; record kept")
                ),
                true,
            ));
        }
    }

    fn do_close_project(&mut self, id: &str) {
        if let Some(p) = self.wb.close_project(id) {
            self.persist_projects();
            self.on_project_switched();
            self.message = Some((
                format!("{}：{}", self.t("已关闭项目", "Closed project"), p.name),
                false,
            ));
        }
    }

    fn start_legacy_import(&mut self, ctx: &egui::Context) {
        if self.saved.legacy_roots.is_empty() {
            return;
        }
        let roots: Vec<PathBuf> = self
            .saved
            .legacy_roots
            .iter()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .collect();
        if roots.is_empty() {
            self.finish_legacy_import();
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let found = rd_host::projects::scan(&roots);
            let _ = tx.send(found);
            ctx.request_repaint();
        });
        self.legacy_import = Some(LegacyImport::Scanning(rx));
    }

    fn finish_legacy_import(&mut self) {
        self.saved.legacy_roots.clear();
        self.draft.legacy_roots.clear();
        if let Err(e) = self.saved.save(&self.dir) {
            self.message = Some((format!("{e:#}"), true));
        }
    }

    fn poll_legacy_import(&mut self) {
        let done = match &self.legacy_import {
            Some(LegacyImport::Scanning(rx)) => match rx.try_recv() {
                Ok(list) => Some(list),
                Err(mpsc::TryRecvError::Disconnected) => Some(vec![]),
                Err(mpsc::TryRecvError::Empty) => None,
            },
            _ => None,
        };
        if let Some(list) = done {
            let mut dirs: Vec<PathBuf> = Vec::new();
            for p in list {
                if !dirs.iter().any(|d| d == p.dir()) {
                    dirs.push(p.dir().to_path_buf());
                }
            }
            self.legacy_import = Some(LegacyImport::Ready(
                dirs.into_iter().map(|d| (d, true)).collect(),
            ));
        }
    }

    fn legacy_import_window(&mut self, ctx: &egui::Context) {
        let Some(state) = self.legacy_import.take() else {
            return;
        };
        let mut action: Option<(bool, Vec<PathBuf>)> = None;
        match state {
            LegacyImport::Scanning(rx) => {
                let title = self.t("导入旧项目目录", "Import Legacy Project Folders");
                let body = self.t(
                    "正在查找旧配置目录下的项目…",
                    "Looking for projects in the legacy root folders…",
                );
                widgets::dialog(ctx, "legacy_scan", title, 380.0, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(body);
                    });
                });
                self.legacy_import = Some(LegacyImport::Scanning(rx));
            }
            LegacyImport::Ready(mut items) => {
                let title = self.t("导入旧项目目录", "Import Legacy Project Folders");
                let intro = self.t(
                    "检测到旧版的项目根目录配置。选择要保留的项目（只导入所选目录，之后在左侧栏管理）：",
                    "Legacy project root settings detected. Choose the projects to keep (only selected folders are imported):",
                );
                let none = self.t("未发现项目", "No projects found");
                let import_lbl = self.t("导入所选", "Import Selected");
                let skip_lbl = self.t("跳过", "Skip");
                widgets::dialog(ctx, "legacy_ready", title, 480.0, |ui| {
                    ui.label(intro);
                    if items.is_empty() {
                        ui.label(RichText::new(none).color(panes::weak_color()));
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("legacy_import_list")
                            .max_height(260.0)
                            .show(ui, |ui| {
                                for (path, checked) in items.iter_mut() {
                                    let label = path.display().to_string();
                                    ui.checkbox(checked, label);
                                }
                            });
                    }
                    widgets::dialog_actions(ui, |ui| {
                        let can_import = items.iter().any(|(_, checked)| *checked);
                        ui.add_enabled_ui(can_import, |ui| {
                            if widgets::primary_button(ui, import_lbl).clicked() {
                                let selected: Vec<PathBuf> = items
                                    .iter()
                                    .filter(|(_, c)| *c)
                                    .map(|(p, _)| p.clone())
                                    .collect();
                                action = Some((true, selected));
                            }
                        });
                        if widgets::secondary_button(ui, skip_lbl).clicked() {
                            action = Some((false, vec![]));
                        }
                    });
                });
                if action.is_none() && widgets::escape_pressed(ctx) {
                    action = Some((false, vec![]));
                }
                if action.is_none() {
                    self.legacy_import = Some(LegacyImport::Ready(items));
                }
            }
        }
        match action {
            Some((true, dirs)) => {
                let mut first_id: Option<String> = None;
                for d in dirs {
                    if let Ok(p) = self.wb.open_dir(&d) {
                        if first_id.is_none() {
                            first_id = Some(p.id);
                        }
                    }
                }
                if let Some(id) = first_id {
                    if let Some(i) = self.wb.project_index(&id) {
                        self.wb.select(Some(i));
                    }
                }
                self.persist_projects();
                self.on_project_switched();
                self.finish_legacy_import();
                self.legacy_import = None;
            }
            Some((false, _)) => {
                self.finish_legacy_import();
                self.legacy_import = None;
                self.message = Some((
                    self.t("已跳过旧项目导入", "Skipped legacy project import")
                        .to_string(),
                    false,
                ));
            }
            None => {}
        }
    }

    /// 「另存为…」：把当前编辑缓冲存成项目内的另一个文件；成功后标签改指向新文件。
    fn save_as_dialog(&mut self, ctx: &egui::Context) {
        if let Some((wb, _)) = self.remote_ui.view() {
            match wb.active_tab().filter(|t| t.edit.is_some()) {
                Some(t) => self.file_dialog = Some(file_dialog::FileDialog::save_as(wb, &t.rel)),
                None => {
                    self.message = Some((
                        self.t("当前没有在编辑的文件", "No file is being edited")
                            .into(),
                        true,
                    ))
                }
            }
            return;
        }
        let Some(dir) = self.wb.project_dir().map(|d| d.to_path_buf()) else {
            self.message = Some((
                self.t("先选择一个项目再另存为", "Select a project first")
                    .into(),
                true,
            ));
            return;
        };
        let current = self.wb.active_tab().and_then(|t| t.edit.as_ref()).map(|_| {
            let rel = self.wb.active_tab().unwrap().rel.clone();
            rel.rsplit('/').next().unwrap_or(&rel).to_string()
        });
        let Some(current) = current else {
            self.message = Some((
                self.t("当前没有在编辑的文件", "No file is being edited")
                    .into(),
                true,
            ));
            return;
        };
        let dialog = rfd::AsyncFileDialog::new()
            .set_directory(&dir)
            .set_file_name(&current)
            .save_file();
        let Some(rel) = self.wb.active_tab().map(|t| t.rel.clone()) else {
            return;
        };
        self.pick(ctx, Picking::SaveAs { dir, rel }, dialog);
    }

    fn save_as_picked(&mut self, dir: &std::path::Path, source: &str, p: PathBuf) {
        // 对话框开着时换了项目或换了标签：要另存的已经不是那个文件
        if self.wb.project_dir().as_deref() != Some(dir)
            || self.wb.active_tab().map(|t| t.rel.as_str()) != Some(source)
        {
            let msg = self.t(
                "当前文件已切换，没有另存",
                "The active file changed; nothing was saved",
            );
            self.message = Some((msg.into(), true));
            return;
        }
        let Some(rel) = self.wb.roots().and_then(|r| r.virtual_of(&p)) else {
            let msg = format!(
                "{}：{}",
                self.t(
                    "目标在当前项目之外，未保存",
                    "Target is outside the project, not saved"
                ),
                p.display()
            );
            self.message = Some((msg, true));
            return;
        };
        match self.wb.save_edit_as(&rel) {
            SaveResult::Saved => {
                self.message = Some((format!("{} {rel}", self.t("已另存为", "Saved as")), false))
            }
            SaveResult::Conflict => {
                self.message = Some((
                    self.t(
                        "目标文件在磁盘上已被改动，另存为失败",
                        "Target changed on disk; save-as failed",
                    )
                    .into(),
                    true,
                ))
            }
            SaveResult::Error(e) => self.message = Some((e, true)),
            SaveResult::Pending => {}
        }
    }

    fn remote_file_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.file_dialog.take() else {
            return;
        };
        let Some((wb, _)) = self.remote_ui.view_mut() else {
            return;
        };
        let mut chosen = None;
        let close = dialog.show(ctx, wb, &mut chosen);
        match chosen {
            Some(file_dialog::FileChoice::Open(rel)) => wb.open_file(&rel),
            // 对话框开着时换了标签：要另存的已经不是那个文件
            Some(file_dialog::FileChoice::Save(source, rel))
                if wb.active_tab().is_some_and(|t| t.rel == source) =>
            {
                if let SaveResult::Error(e) = wb.save_edit_as(&rel) {
                    self.message = Some((e, true));
                }
            }
            _ => {}
        }
        if !close {
            self.file_dialog = Some(dialog);
        }
    }

    /// 切换自动保存并立即写盘保存设置。
    fn toggle_auto_save(&mut self) {
        self.saved.auto_save = !self.saved.auto_save;
        let on = self.saved.auto_save;
        match self.saved.save(&settings::dir()) {
            Ok(()) => {
                self.message = Some((
                    if on {
                        self.t("自动保存：开", "Auto save: on").into()
                    } else {
                        self.t("自动保存：关", "Auto save: off").into()
                    },
                    false,
                ))
            }
            Err(e) => self.message = Some((format!("{e:#}"), true)),
        }
    }

    /// 终端路径点击失败时的短暂提示，3 秒后消失。
    fn link_notice_overlay(&mut self, ctx: &egui::Context) {
        let Some((msg, at)) = self.link_notice.as_ref() else {
            return;
        };
        if at.elapsed() >= Duration::from_secs(3) {
            self.link_notice = None;
            return;
        }
        egui::Area::new(egui::Id::NULL.with("link_notice"))
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -40.0])
            .interactable(false)
            .order(egui::Order::Tooltip)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label(msg.as_str());
                });
            });
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    /// 项目全局内容搜索浮层（⇧⌘F / Ctrl+Shift+F）。
    fn project_search_window(&mut self, ctx: &egui::Context) {
        if !self.project_search_open {
            self.project_search_was_open = false;
            return;
        }
        let first_frame = !self.project_search_was_open;
        self.project_search_was_open = true;
        let mut close = false;
        let title = self.t("项目内容搜索", "Search in Project");
        let hint = self.t(
            "输入关键字搜索当前项目源码…",
            "Search text across project files…",
        );
        let no_hit = self.t("没有匹配结果", "No matches found");
        let query = self.project_search_query.clone();
        let hits = self.view().0.search_in_project(&query, 150);
        if first_frame || self.project_search_query != self.project_search_last_query {
            self.project_search_last_query = self.project_search_query.clone();
            self.project_search_sel = 0;
        }
        self.project_search_sel = self.project_search_sel.min(hits.len().saturating_sub(1));
        let (down, up, enter) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            )
        });
        if !hits.is_empty() {
            if down {
                self.project_search_sel = (self.project_search_sel + 1) % hits.len();
            }
            if up {
                self.project_search_sel = (self.project_search_sel + hits.len() - 1) % hits.len();
            }
        }
        let moved = down || up;
        let sel = self.project_search_sel;
        let mut chosen: Option<(String, usize)> = None;
        let (_, outside) = widgets::dialog_overlay(
            ctx,
            "project_search",
            Some(title),
            580.0,
            egui::Align2::CENTER_TOP,
            [0.0, 56.0],
            |ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.project_search_query)
                        .desired_width(f32::INFINITY)
                        .hint_text(hint),
                );
                if first_frame {
                    resp.request_focus();
                }
                if enter {
                    if let Some(h) = hits.get(sel) {
                        chosen = Some((h.rel.clone(), h.line));
                    }
                }
                egui::ScrollArea::vertical()
                    .max_height(360.0)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        if hits.is_empty() && self.project_search_query.trim().is_empty() {
                            ui.label(
                                RichText::new(self.t(
                                    "输入关键字后按 ↑/↓ 选择，Enter 跳转到对应行",
                                    "Type to search, then ↑/↓ to select and Enter to jump",
                                ))
                                .small()
                                .color(panes::weak_color()),
                            );
                        }
                        for (i, h) in hits.iter().enumerate() {
                            let label = format!("{}:{}   {}", h.rel, h.line, h.text);
                            let row = ui.add_sized(
                                [ui.available_width(), 26.0],
                                egui::Button::selectable(
                                    i == sel,
                                    RichText::new(label).monospace().small(),
                                )
                                .corner_radius(6)
                                .wrap_mode(egui::TextWrapMode::Truncate),
                            );
                            if moved && i == sel {
                                row.scroll_to_me(Some(egui::Align::Center));
                            }
                            if row.clicked() {
                                chosen = Some((h.rel.clone(), h.line));
                            }
                        }
                        if hits.is_empty() && !self.project_search_query.trim().is_empty() {
                            ui.label(RichText::new(no_hit).small().color(panes::weak_color()));
                        }
                    });
            },
        );
        if let Some((rel, line)) = chosen {
            self.view().0.open_file_at(&rel, line, false);
            self.set_focus(DesktopFocus::Editor);
            close = true;
        }
        if close || outside {
            self.project_search_open = false;
        }
    }

    /// 快速打开 / 命令面板浮层（输入 `>` 切换命令模式）。
    /// 命令面板里的命令：（中文，英文，编号）。
    const PALETTE: [(&'static str, &'static str, u8); 12] = [
        ("显示/隐藏左侧栏", "Toggle Left Sidebar", 1),
        ("显示/隐藏底部 Shell 终端", "Toggle Bottom Shell", 2),
        ("显示/隐藏右侧 AI 栏", "Toggle Right AI Panel", 3),
        ("在当前项目新建终端", "New Shell in Current Project", 4),
        (
            "在当前项目新建 AI 会话",
            "New AI Session in Current Project",
            5,
        ),
        ("打开宿主机与设备设置", "Open Host & Device Settings", 6),
        ("打开文件…", "Open File…", 7),
        ("打开文件夹…", "Open Folder…", 8),
        ("打开工作区文件…", "Open Workspace File…", 11),
        ("克隆仓库…", "Clone Repository…", 12),
        ("另存为…", "Save As…", 9),
        ("切换自动保存", "Toggle Auto Save", 10),
    ];

    fn run_palette_command(&mut self, ctx: &egui::Context, id: u8) {
        let remote = self.remote_ui.is_active();
        let unavailable = match id {
            5 if remote => Some(self.t(
                "请在远程 AI 面板管理会话",
                "Use the remote AI panel to manage sessions",
            )),
            4 | 5 if !remote && self.running.is_none() => {
                Some(self.t("请先启动宿主机", "Start the host first"))
            }
            9 if self.view_ref().0.active_tab().is_none() => {
                Some(self.t("请先打开要另存的文件", "Open a file before using Save As"))
            }
            _ => None,
        };
        if let Some(message) = unavailable {
            self.message = Some((message.into(), true));
            return;
        }
        match id {
            1 => self.pref_left_open = !self.pref_left_open,
            2 => self.toggle_bottom_shell(),
            3 => self.toggle_right_ai(),
            4 if self.remote_ui.is_active() => {
                self.pref_bottom_open = true;
                self.remote_ui.new_shell();
                self.set_focus(DesktopFocus::BottomShell);
            }
            4 => {
                if let Some(h) = self.running.as_ref().map(|r| r.state.clone()) {
                    let (cwd, proj, pid) = (
                        self.wb.project_dir(),
                        self.current_project_name(),
                        self.wb.active_project_id().map(str::to_string),
                    );
                    self.pref_bottom_open = true;
                    self.terms.create_in(TermSlot::Shell, &h, cwd, proj, pid);
                    self.set_focus(DesktopFocus::BottomShell);
                }
            }
            5 => {
                if let Some(h) = self.running.as_ref().map(|r| r.state.clone()) {
                    let (cwd, proj, pid) = (
                        self.wb.project_dir(),
                        self.current_project_name(),
                        self.wb.active_project_id().map(str::to_string),
                    );
                    self.pref_right_open = true;
                    self.terms.create_in(TermSlot::Ai, &h, cwd, proj, pid);
                    self.set_focus(DesktopFocus::RightAi);
                }
            }
            6 => self.show_host = true,
            7 => self.open_file_dialog(ctx),
            8 => self.open_folder_dialog(ctx),
            11 => self.open_workspace_dialog(ctx),
            12 => self.open_clone_dialog(),
            9 => self.save_as_dialog(ctx),
            10 => self.toggle_auto_save(),
            _ => {}
        }
    }

    fn open_quick_hit(&mut self, rel: &str, goto_line: Option<usize>) {
        if let Some(ln) = goto_line {
            self.view().0.open_file_at(rel, ln, false);
        } else {
            self.view().0.open_file(rel);
        }
        self.set_focus(DesktopFocus::Editor);
    }

    /// ⌘P：快速打开 / 命令面板。↑↓ 选择，回车执行，Esc 关闭；只在刚打开时把焦点给输入框（之后 Tab 能正常移动）。
    fn quick_open_window(&mut self, ctx: &egui::Context) {
        if !self.quick_open {
            self.quick_was_open = false;
            return;
        }
        let first_frame = !self.quick_was_open;
        self.quick_was_open = true;
        let mut close = false;
        let is_cmd = self.quick_query.trim_start().starts_with('>');
        let q = self
            .quick_query
            .trim_start()
            .trim_start_matches('>')
            .trim()
            .to_lowercase();
        let title = if is_cmd {
            self.t("命令面板", "Command Palette")
        } else {
            self.t("快速打开", "Quick Open")
        };
        let has_project = self.view_ref().0.active_project_id().is_some();
        let hint = if is_cmd {
            self.t("搜索命令", "Search commands")
        } else {
            self.t("文件名或 文件名:行号", "File name or file:line")
        };
        // 候选项：命令面板列命令，否则模糊搜索全项目文件（支持 `path:line` 跳转）
        let cmd_items: Vec<(&'static str, u8)> = if is_cmd {
            Self::PALETTE
                .iter()
                .filter(|(zh, en, _)| {
                    q.is_empty() || zh.to_lowercase().contains(&q) || en.to_lowercase().contains(&q)
                })
                .map(|(zh, en, id)| (if self.cjk { *zh } else { *en }, *id))
                .collect()
        } else {
            vec![]
        };
        let (matches, goto_line) = if is_cmd {
            (vec![], None)
        } else {
            self.view_ref().0.search_files(&self.quick_query, 30)
        };
        let count = if is_cmd {
            cmd_items.len()
        } else {
            matches.len()
        };
        if first_frame || self.quick_query != self.quick_last_query {
            self.quick_last_query = self.quick_query.clone();
            self.quick_sel = 0;
        }
        self.quick_sel = self.quick_sel.min(count.saturating_sub(1));
        let (down, up, enter) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            )
        });
        if count > 0 {
            if down {
                self.quick_sel = (self.quick_sel + 1) % count;
            }
            if up {
                self.quick_sel = (self.quick_sel + count - 1) % count;
            }
        }
        let moved = down || up;
        let sel = self.quick_sel;
        let mut chosen: Option<usize> = enter.then_some(sel).filter(|_| count > 0);
        let mut mode_changed = false;
        let (_, outside) = widgets::dialog_overlay(
            ctx,
            "quick_open",
            Some(title),
            520.0,
            egui::Align2::CENTER_TOP,
            [0.0, ctx.content_rect().height().min(560.0) / 10.0],
            |ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.quick_query)
                        .desired_width(f32::INFINITY)
                        .hint_text(hint),
                );
                if first_frame {
                    resp.request_focus();
                }
                if resp.changed() {
                    chosen = None;
                    ctx.request_repaint();
                }
                let list_row = |ui: &mut egui::Ui, selected: bool, text: &str| {
                    ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                        ui.add(
                            egui::Button::selectable(selected, text)
                                .corner_radius(6)
                                .min_size(egui::vec2(ui.available_width(), 28.0))
                                .wrap_mode(egui::TextWrapMode::Truncate),
                        )
                    })
                    .inner
                };
                egui::ScrollArea::vertical()
                    .max_height((ctx.content_rect().height() - 220.0).clamp(64.0, 332.0))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        if is_cmd {
                            for (i, (label, _)) in cmd_items.iter().enumerate() {
                                let r = list_row(ui, i == sel, label);
                                if moved && i == sel {
                                    r.scroll_to_me(None);
                                }
                                if r.clicked() {
                                    chosen = Some(i);
                                }
                            }
                            if cmd_items.is_empty() {
                                ui.label(
                                    RichText::new(self.t("没有匹配的命令", "No matching commands"))
                                        .small()
                                        .color(panes::weak_color()),
                                );
                            }
                        } else {
                            for (i, rel) in matches.iter().enumerate() {
                                let base = rel.rsplit('/').next().unwrap_or(rel);
                                let label = if let Some(ln) = goto_line {
                                    format!("{base}:{ln}   ({rel})")
                                } else if base != rel {
                                    format!("{base}   ({rel})")
                                } else {
                                    rel.clone()
                                };
                                let r = list_row(ui, i == sel, &label);
                                if moved && i == sel {
                                    r.scroll_to_me(None);
                                }
                                if r.clicked() {
                                    chosen = Some(i);
                                }
                            }
                            if matches.is_empty() {
                                let message = if !has_project {
                                    self.t(
                                        "打开项目后即可搜索文件",
                                        "Open a project to search its files",
                                    )
                                } else if q.is_empty() {
                                    self.t(
                                        "当前没有可搜索的文件",
                                        "No searchable files in the current project",
                                    )
                                } else {
                                    self.t("没有匹配的文件", "No matching files")
                                };
                                widgets::dialog_hint(ui, message);
                            }
                        }
                    });
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    let switch = if is_cmd {
                        self.t("搜索文件", "Search files")
                    } else {
                        self.t("运行命令", "Run a command")
                    };
                    if ui.button(switch).clicked() {
                        self.quick_query = if is_cmd { String::new() } else { ">".into() };
                        mode_changed = true;
                    }
                    if !q.is_empty() && ui.button(self.t("清空搜索", "Clear search")).clicked()
                    {
                        self.quick_query = if is_cmd { ">".into() } else { String::new() };
                        mode_changed = true;
                    }
                    if count > 0 {
                        widgets::dialog_hint(
                            ui,
                            self.t("↑ ↓ 选择 · 回车确认", "↑ ↓ Move · Enter to confirm"),
                        );
                    }
                });
                if mode_changed {
                    chosen = None;
                    resp.request_focus();
                    ctx.request_repaint();
                }
            },
        );
        if let Some(i) = chosen {
            if is_cmd {
                if let Some((_, id)) = cmd_items.get(i) {
                    self.run_palette_command(ctx, *id);
                    close = true;
                }
            } else if let Some(rel) = matches.get(i) {
                self.open_quick_hit(rel, goto_line);
                close = true;
            }
        }
        if close || outside {
            self.quick_open = false;
            self.quick_was_open = false;
        }
    }

    /// 别的终端里正在运行的 claude / codex / codebuddy / agy：列出来，能接管的可以接过来继续同一个对话。
    fn external_section(&mut self, ui: &mut egui::Ui) {
        if let Some(t) = &self.terms.taking {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(
                    RichText::new(if self.cjk {
                        format!("正在接管 {t}…（等原进程退出）")
                    } else {
                        format!("Taking over {t}… (waiting for it to exit)")
                    })
                    .small(),
                );
            });
        }
        let list = self.terms.externals().to_vec();
        if list.is_empty() {
            return;
        }
        let title = format!(
            "{} ({})",
            self.t("本机其他终端里的 AI 工具", "AI tools in other terminals"),
            list.len()
        );
        egui::CollapsingHeader::new(title).default_open(true).show(ui, |ui| {
            for e in &list {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&e.tool).strong());
                    let (status, color) = match e.status {
                        ExternalStatus::Idle => (self.t("空闲", "idle"), Color32::from_rgb(60, 190, 100)),
                        ExternalStatus::Busy => (self.t("忙", "busy"), panes::warn_color()),
                        ExternalStatus::Unknown => (self.t("状态未知", "status unknown"), panes::weak_color()),
                    };
                    ui.label(RichText::new(status).small().color(color));
                    let short = e.cwd.rsplit('/').take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("/");
                    ui.add(egui::Label::new(RichText::new(short).small().color(panes::weak_color())).truncate()).on_hover_text(format!("pid {} · {} · {}", e.pid, e.tty, e.cwd));
                    match assess(e) {
                        Assess::Takeable { .. } => {
                            if ui.small_button(self.t("接管…", "Take over…")).on_hover_text(self.t("结束那个终端里的进程，在这里继续同一个对话", "End the process in that terminal and continue the same conversation here")).clicked() {
                                self.takeover = Some(e.clone());
                            }
                        }
                        Assess::Unavailable { no_mapping } => {
                            let why = match (no_mapping, self.cjk) {
                                (true, true) => "无法接管：这个工具没有可靠的进程到会话映射",
                                (true, false) => "Can't take over: no reliable process-to-conversation mapping for this tool",
                                (false, true) => "无法接管：还没有保存的会话（刚打开，还没说过话）",
                                (false, false) => "Can't take over: no saved conversation yet",
                            };
                            ui.label(RichText::new(self.t("无法接管", "can't take over")).small().color(panes::weak_color())).on_hover_text(why);
                        }
                    }
                });
            }
        });
    }

    fn caveat_text(&self, c: Caveat, e: &ExternalInfo) -> String {
        let id8: String = e
            .session_id
            .as_deref()
            .unwrap_or("")
            .chars()
            .take(8)
            .collect();
        match (c, self.cjk) {
            (Caveat::Busy, true) => "原进程正在工作，现在结束会丢掉进行中的内容。".into(),
            (Caveat::Busy, false) => "The process is working; ending it now loses what it is doing.".into(),
            (Caveat::StatusUnknown, true) => "无法判断原进程是否空闲，结束它可能丢掉进行中的内容。".into(),
            (Caveat::StatusUnknown, false) => "Can't tell whether the process is idle; ending it may lose work in progress.".into(),
            (Caveat::Inferred, true) => format!("会话是按目录和启动时间推测的（{id8}…），可能不是你正在用的那个。"),
            (Caveat::Inferred, false) => format!("The conversation is inferred from directory and start time ({id8}…) and may not be the one you are using."),
        }
    }

    fn takeover_dialog(&mut self, ctx: &egui::Context) {
        let Some(info) = self.takeover.clone() else {
            return;
        };
        let Assess::Takeable { caveats } = assess(&info) else {
            self.takeover = None;
            return;
        };
        let id = info.session_id.clone().unwrap_or_default();
        let cmd = if info.tool == "codex" {
            format!("{} resume {id}", info.tool)
        } else {
            format!("{} --resume {id}", info.tool)
        };
        let mut decision = None;
        let title = if self.cjk {
            format!("接管 {}", info.tool)
        } else {
            format!("Take over {}", info.tool)
        };
        widgets::dialog(ctx, "takeover", &title, 460.0, |ui| {
            ui.label(
                RichText::new(format!("pid {} · {} · {}", info.pid, info.tty, info.cwd))
                    .small()
                    .color(panes::weak_color()),
            );
            ui.label(if self.cjk { format!("会结束那个终端里的进程，并在这里用 `{cmd}` 继续同一个对话。只延续对话，不延续屏幕和进行中的工具调用；手机端也能看到并一起操作。") } else { format!("This ends the process in that terminal and continues the same conversation here with `{cmd}`. Only the conversation continues, not the screen or in-flight tool calls; the phone can see and use it too.") });
            for c in &caveats {
                ui.label(
                    RichText::new(format!("⚠ {}", self.caveat_text(*c, &info)))
                        .color(panes::warn_color()),
                );
            }
            ui.label(RichText::new(self.t("原来的启动参数（例如 --dangerously-skip-permissions）不会带过来，接管后按这里登记的工具参数启动。", "Original launch flags (e.g. --dangerously-skip-permissions) are not carried over; the tool starts with the arguments registered here.")).small().color(panes::weak_color()));
            widgets::dialog_actions(ui, |ui| {
                let label = self.t("接管并结束原进程", "Take over and end the original");
                let clicked = if caveats.is_empty() {
                    widgets::primary_button(ui, label)
                } else {
                    widgets::danger_button(ui, label)
                }
                .clicked();
                if clicked {
                    decision = Some(true);
                }
                if widgets::secondary_button(ui, self.t("取消", "Cancel")).clicked() {
                    decision = Some(false);
                }
            });
        });
        if decision.is_none() && widgets::escape_pressed(ctx) {
            decision = Some(false);
        }
        match decision {
            Some(true) => {
                if let Some(host) = self.running.as_ref().map(|r| r.state.clone()) {
                    // 有风险时用户已经在上面看过并点了确认，才带 force
                    self.terms.take_over(&host, &info, !caveats.is_empty());
                }
                self.takeover = None;
            }
            Some(false) => self.takeover = None,
            None => {}
        }
    }

    fn host_window(&mut self, ctx: &egui::Context, status: Option<&HostStatus>) {
        if !self.show_host {
            return;
        }
        let screen = ctx.content_rect();
        let max_w = (screen.width() - 52.0).max(240.0);
        let width = 468.0_f32.min(max_w);
        let style = ctx.global_style();
        let frame = egui::Frame::window(&style)
            .fill(style.visuals.window_fill)
            .inner_margin(18)
            .corner_radius(14);
        let title = self.t("宿主机", "Host");
        let (color, link) = self.link_summary(status);
        let confirm_pending = status.is_some_and(|s| s.pending_confirm.is_some());
        let outside = widgets::scrim(ctx);
        let frame =
            frame.shadow(crate::theme::Palette::for_mode(style.visuals.dark_mode).dialog_shadow);
        egui::Window::new(title)
            .title_bar(false)
            .order(egui::Order::Foreground)
            .frame(frame)
            .default_pos(screen.center() - egui::vec2(width / 2.0, 210.0))
            .default_width(width)
            .max_width(max_w)
            .max_height((screen.height() - 52.0).max(240.0))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                ui.spacing_mut().interact_size.y = 28.0;
                egui::containers::Sides::new().shrink_left().show(
                    ui,
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.heading(title);
                        ui.label(RichText::new("●").size(11.0).color(color));
                        ui.label(RichText::new(link).small().color(panes::weak_color()));
                    },
                    |ui| {
                        let win_btn = |ui: &mut egui::Ui, text: &str| {
                            ui.add(
                                egui::Button::new(
                                    RichText::new(text).size(18.0).color(panes::weak_color()),
                                )
                                .frame(false)
                                .min_size(egui::vec2(26.0, 26.0)),
                            )
                        };
                        if win_btn(ui, "×")
                            .on_hover_text(self.t("关闭", "Close"))
                            .clicked()
                        {
                            self.show_host = false;
                            self.host_collapsed = false;
                        }
                        let (icon, tip) = if self.host_collapsed {
                            ("+", self.t("展开", "Expand"))
                        } else {
                            ("−", self.t("折叠", "Collapse"))
                        };
                        if win_btn(ui, icon).on_hover_text(tip).clicked() {
                            self.host_collapsed = !self.host_collapsed;
                        }
                    },
                );
                // 有设备等着确认时不能把确认框收起来：60 秒不决定就自动拒绝
                let confirm_pending = status.is_some_and(|s| s.pending_confirm.is_some());
                if self.host_collapsed && !confirm_pending {
                    return;
                }
                let height =
                    (screen.height() - if status.is_some() { 166.0 } else { 116.0 }).max(100.0);
                egui::ScrollArea::vertical()
                    .max_height(height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        if let Some((m, is_err)) = &self.message {
                            ui.label(RichText::new(m).color(if *is_err {
                                panes::tone_color(rd_workbench::workbench::Tone::Conflict)
                            } else {
                                panes::tone_color(rd_workbench::workbench::Tone::Added)
                            }));
                        }
                        if let Some(st) = status {
                            if st.link == LinkState::Connected {
                                self.account_panel(ui, st);
                                ui.add_space(4.0);
                            }
                            self.devices_panel(ui, st);
                            ui.separator();
                            self.events_panel(ui, st);
                        } else {
                            ui.label(self.t(
                                "在顶栏启动宿主机后，手机即可连接。",
                                "Press Start in the toolbar to allow phone connections.",
                            ));
                        }
                        ui.separator();
                        self.settings_panel(ui);
                    });
                if status.is_some() {
                    ui.separator();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let danger = if ui.visuals().dark_mode {
                            Color32::from_rgb(255, 148, 142)
                        } else {
                            Color32::from_rgb(180, 52, 52)
                        };
                        if ui
                            .button(RichText::new(self.t("停止宿主机", "Stop host")).color(danger))
                            .clicked()
                        {
                            // 先看未保存的修改，再原子地“确认空闲并封闭创建入口”（不能先检查、再关）
                            if self.busy() || !self.close_host_if_idle() {
                                self.confirm = Some(Confirm::Stop);
                            } else {
                                self.stop();
                            }
                        }
                    });
                }
            });
        if !confirm_pending && (outside || widgets::escape_pressed(ctx)) {
            self.show_host = false;
            self.host_collapsed = false;
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_tray(ctx);
        self.auto_check_update(ctx);
        self.poll_update_check();
        self.poll_update_install(ctx);
        // 看得见时这些在 `layout` 里做；隐藏时没有 ui 帧，手机端打开 / 关闭的项目照样要写回配置
        if ctx.input(|i| i.viewport().visible()) == Some(false) {
            let mut active_seen = self.wb.active_project_id().map(str::to_string);
            self.wb.tick();
            self.poll_clone();
            self.persist_projects();
            self.note_project_switch(&mut active_seen);
        }
        // 窗口隐藏时没有 ui 帧，正是最需要系统通知的时候
        self.remote_ui.pump();
        self.update_attention(ctx);
        // 唤醒请求没有事件通知，隐藏时靠这个定时轮询
        ctx.request_repaint_after(Duration::from_secs(1));
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.layout(ui, Some(frame));
    }
}

impl App {
    /// 托盘事件、单实例唤醒和托盘提示。必须从 `App::logic` 走：窗口隐藏时 eframe 不调用 `App::ui`。
    fn poll_tray(&mut self, ctx: &egui::Context) {
        let status = self.running.as_ref().map(|r| r.status());
        // 第二次启动的进程经本地 IPC 请求显示窗口
        if let Some(st) = &status {
            if st.show_requests != self.seen_show_requests {
                self.seen_show_requests = st.show_requests;
                self.show_window(ctx);
            }
        }
        for ev in crate::tray::take_events() {
            match ev {
                // 托盘单击 / 双击 = 打开界面
                crate::tray::TrayEvent::Icon(ev) => {
                    if crate::tray::is_open_click(&ev) {
                        self.show_window(ctx);
                    }
                }
                // 托盘菜单
                crate::tray::TrayEvent::Menu(ev) => {
                    let action = self.tray.as_ref().and_then(|t| t.action_for(&ev));
                    match action {
                        Some(crate::tray::TrayAction::Show) => self.show_window(ctx),
                        Some(crate::tray::TrayAction::Quit) => self.quit_from_tray(ctx),
                        None => {}
                    }
                }
            }
        }
        // tooltip 随状态更新；与缓存相同就不动
        let tip = match status.as_ref().map(|s| &s.link) {
            None => rd_workbench::lang::t("RustDev 宿主机：未运行", "RustDev: not running"),
            Some(LinkState::Connecting) => {
                rd_workbench::lang::t("RustDev 宿主机：正在连接…", "RustDev: connecting…")
            }
            Some(LinkState::Connected) => rd_workbench::lang::t(
                "RustDev 宿主机：已连接，后台运行中",
                "RustDev: connected, running in background",
            ),
            Some(LinkState::Offline { .. }) => rd_workbench::lang::t(
                "RustDev 宿主机：离线，后台运行中",
                "RustDev: offline, running in background",
            ),
        };
        if self.tooltip_cache != tip {
            if let Some(t) = &self.tray {
                if t.set_tooltip(tip).is_ok() {
                    self.tooltip_cache = tip.to_string();
                }
            }
        }
    }

    /// 哪些 AI 会话需要处理。窗口在前台且 AI 栏里正显示着的那个算看过；
    /// 窗口不在前台时，新出现的每一个弹一条系统通知。
    fn update_attention(&mut self, ctx: &egui::Context) {
        let in_front = ctx.input(|i| {
            let v = i.viewport();
            i.focused && v.visible() != Some(false) && v.minimized != Some(true)
        });
        let watching = in_front && !self.remote_ui.is_active() && self.ai_panel_shown;
        let watching = self.terms.active_id_in(TermSlot::Ai).filter(|_| watching);
        let now = match self.running.as_ref() {
            Some(r) => self.terms.attention(&r.state, watching),
            None => Default::default(),
        };
        if !in_front && !now.is_subset(&self.attention) {
            if let Some(r) = self.running.as_ref() {
                for s in self.terms.sessions_for(&r.state, TermSlot::Ai) {
                    if !now.contains(&s.id) || self.attention.contains(&s.id) {
                        continue;
                    }
                    let name = self.terms.display_name(&s);
                    let project = self.terms.meta(s.id).and_then(|m| m.project.clone());
                    let body = match project {
                        Some(p) => format!("{name} [{p}]"),
                        None => name,
                    };
                    (self.system_notify)(self.t("AI 会话需要处理", "AI session needs you"), &body);
                }
            }
        }
        self.attention = now;
        for body in self.remote_ui.take_waiting(in_front && self.ai_panel_shown) {
            if !in_front {
                (self.system_notify)(self.t("AI 会话需要处理", "AI session needs you"), &body);
            }
        }
        self.ui_state.attention_projects = self
            .attention
            .iter()
            .filter_map(|id| self.terms.meta(*id)?.project_id.clone())
            .collect();
    }

    /// 各项目标签要显示的 AI 工具（规则见 [`cli_icon::pick`]）。宿主机没运行时都不显示。
    fn update_project_cli(&mut self) {
        let mut out = std::collections::HashMap::new();
        if let Some(r) = self.running.as_ref() {
            let list = self.terms.sessions_for(&r.state, TermSlot::Ai);
            let sessions: Vec<cli_icon::Session> = list
                .iter()
                .map(|s| cli_icon::Session {
                    id: s.id,
                    project: self.terms.meta(s.id).and_then(|m| m.project_id.as_deref()),
                    tool: &s.name,
                    running: s.running,
                })
                .collect();
            for (i, p) in self.wb.projects().iter().enumerate() {
                let attached = (self.wb.selected() == Some(i))
                    .then(|| self.terms.active_id_in(TermSlot::Ai))
                    .flatten();
                let remembered = self.terms.last_in(TermSlot::Ai, &p.id);
                if let Some(tool) = cli_icon::pick(&sessions, &p.id, attached, remembered) {
                    out.insert(p.id.clone(), tool.to_string());
                }
            }
        }
        self.ui_state.project_cli = out;
    }

    fn layout(&mut self, ui: &mut egui::Ui, frame: Option<&eframe::Frame>) {
        #[cfg(target_os = "linux")]
        crate::preview::pump_gtk();
        let ctx = ui.ctx().clone();
        self.poll_picking();
        self.poll_clone();
        crate::theme::poll_system_theme(&ctx, self.saved.theme);
        panes::set_dark(ui.visuals().dark_mode);
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            if self.tray.is_some() {
                // 有系统托盘：关窗 = 隐藏到后台，引擎继续跑，托盘图标是唯一入口
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            } else {
                // 托盘不可用（或测试环境）：关窗口会停掉宿主机；有人在用时先确认
                if self.busy() || !self.close_host_if_idle() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    self.confirm = Some(Confirm::Quit);
                } else {
                    self.stop();
                }
            }
        }
        // 倒计时、会话数没有事件通知，每秒刷新一次
        // 编辑缓冲的高亮还在重算时刷新得快一点，颜色尽快出现
        ctx.request_repaint_after(if self.web_preview.wants_continuous_tick() {
            Duration::from_millis(33)
        } else if self.view_ref().0.wants_fast_tick() || self.web_preview.wants_fast_tick() {
            Duration::from_millis(150)
        } else {
            Duration::from_secs(1)
        });
        // 活动项目要在 tick 之前取：tick 会把别处（手机）关掉的活动项目换成另一个，
        // 取在后面就看不出这次切换，“切换项目要清掉的状态”（确认框、查找、预览请求…）就留到新项目上了
        let mut active_seen = self.wb.active_project_id().map(str::to_string);
        self.wb.tick();
        // 远程项目的工作台是后建的，语言在这里跟上
        let cjk = self.cjk;
        self.view().0.set_cjk(cjk);
        // 手机或别的桌面端在这台宿主机上打开 / 关闭了项目：写回配置，重启后还在
        self.persist_projects();
        self.poll_legacy_import();
        self.poll_update_check();
        self.terms.sync(self.running.as_ref().map(|r| &*r.state));
        self.adopt_sessions();
        // 远程关了活动项目、tick 里换了项目：下面整帧都不能再带着旧项目的瞬态状态
        self.note_project_switch(&mut active_seen);

        let status = self.running.as_ref().map(|r| r.status());
        self.remote_ui.set_cfg(self.remote_cfg());
        self.remote_ui.pump();
        self.remote_ui.update(&ctx);
        for n in self.remote_ui.take_notices() {
            self.message = Some(n);
        }
        // 任何模态对话框开着、而键盘焦点不在对话框里的控件上：键盘输入在任何面板读到之前就整体拿掉（Esc 换成标记）。
        // 否则终端会在“没有焦点控件”时自己抢焦点，敲的字、回车、Tab、Esc、粘贴、输入法提交都进了对话框底下的会话或编辑器。
        // 带输入框的对话框（打开时输入框拿到焦点）不受影响。
        ctx.data_mut(|d| d.insert_temp(widgets::modal_escape_id(), false));
        // 终端上一帧报告“有多行粘贴在等确认”：它和别的对话框一样是模态
        self.paste_pending = ctx
            .data_mut(|d| d.remove_temp::<bool>(widgets::paste_pending_id()))
            .unwrap_or(false);
        self.route_modal_input(&ctx);
        // 快捷键作用在当前显示的工作区上，本机和远程一样
        self.handle_shortcuts(&ctx);
        // 刚由这一帧的快捷键打开的对话框，对同一帧里剩下的输入也要生效
        self.route_modal_input(&ctx);
        let rect = ctx.content_rect();
        let (width, height) = (rect.width(), rect.height());
        let eff = compute_desktop_layout(
            width,
            height,
            self.pref_left_open,
            self.pref_right_open,
            self.pref_bottom_open,
            self.bottom_maximized,
            self.focus,
        );

        self.ai_panel_shown =
            eff.show_right || (eff.compact && self.focus == DesktopFocus::RightAi);
        self.update_attention(&ctx);

        self.update_project_cli();
        egui::Panel::top("project_tabs")
            .frame(egui::Frame::NONE.fill(widgets::project_strip_fill(ui.visuals())))
            .show(ui, |ui| {
                panes::project_tabs(&mut self.wb, &mut self.ui_state, &mut self.remote_ui, ui);
            });
        // 点项目标签切换发生在这里：马上清掉旧项目的瞬态状态，下面的文件树、编辑器整帧都不能再带着它
        self.note_project_switch(&mut active_seen);
        egui::Panel::top("top")
            .frame(
                egui::Frame::NONE
                    .fill(ui.visuals().extreme_bg_color)
                    .inner_margin(egui::Margin::symmetric(12, 3)),
            )
            .show(ui, |ui| {
                self.header(ui, status.as_ref());
                if eff.compact {
                    ui.horizontal(|ui| {
                        for f in [
                            DesktopFocus::Explorer,
                            DesktopFocus::Editor,
                            DesktopFocus::BottomShell,
                            DesktopFocus::RightAi,
                        ] {
                            if ui
                                .selectable_label(self.focus == f, self.focus_name(f))
                                .clicked()
                            {
                                self.set_focus(f);
                            }
                        }
                    });
                }
            });
        let host_arc = self.running.as_ref().map(|r| r.state.clone());
        let right_visible = eff.show_right || (eff.compact && self.focus == DesktopFocus::RightAi);
        if let Some(why) = self.terms.poll(host_arc.as_ref(), right_visible) {
            self.message = Some((why, true));
        }
        // 接管成功后：关联对应项目页签；若项目尚未打开则自动打开该目录
        if let Some((sid, cwd, should_switch)) = self.terms.take_taken() {
            if !cwd.is_empty() {
                let dir = std::path::PathBuf::from(&cwd);
                if dir.is_dir() {
                    let prev_project = self.wb.active_project_id().map(str::to_string);
                    match if should_switch {
                        self.wb.open_dir(&dir)
                    } else {
                        self.projects.open(&dir)
                    } {
                        Ok(proj) => {
                            self.terms
                                .bind_project(sid, proj.id.clone(), proj.name.clone(), dir);
                            self.persist_projects();
                            if should_switch && prev_project.as_deref() != Some(proj.id.as_str()) {
                                self.on_project_switched();
                            }
                        }
                        Err(e) => {
                            self.message = Some((
                                rd_workbench::tf!(
                                    "接管成功，但打开项目目录失败：{e}",
                                    "Taken over, but opening the project folder failed: {e}"
                                ),
                                true,
                            ));
                        }
                    }
                }
            }
        }
        self.explorer_tabs_inline = eff.compact && !eff.show_left;

        // 底部状态栏（高 22 点，固定中性背景色，不随连接状态变色）
        let (link_dot, link_label) = self.link_summary(status.as_ref());
        let other_attached = host_arc
            .as_ref()
            .map_or(0, |h| self.terms.external_attachments(h));
        let status_bg = panes::status_palette(ui.visuals().dark_mode).bg;
        let quotas = self
            .quotas
            .as_ref()
            .map(|q| q.snapshot())
            .unwrap_or_default();
        let mut status_act = None;
        egui::Panel::bottom("status")
            .exact_size(22.0)
            .resizable(false)
            .frame(
                egui::Frame::NONE
                    .fill(status_bg)
                    .inner_margin(egui::Margin::symmetric(8, 0)),
            )
            .show(ui, |ui| {
                status_act = panes::status_bar(
                    self.remote_ui.view().map_or(&self.wb, |v| v.0),
                    ui,
                    link_dot,
                    &link_label,
                    other_attached,
                    &quotas,
                    self.agy_bridge,
                );
            });
        match status_act {
            Some(panes::StatusAction::OpenGit) => {
                self.side = Side::Git;
                self.pref_left_open = true;
                self.set_focus(DesktopFocus::Explorer);
            }
            Some(panes::StatusAction::OpenHost) => {
                self.show_host = true;
            }
            Some(panes::StatusAction::EnableAgyQuota) => {
                self.confirm = Some(Confirm::EnableAgyQuota)
            }
            None => {}
        }

        // 远程标签还没连上或没有项目：整块显示状态页，不画三栏（更不能画本机的）
        let remote_on = self.remote_ui.is_active();
        let blocked = remote_on && self.remote_ui.blocking_page(ui);
        let remote_on = self.remote_ui.is_active();

        // 左栏贯穿工作区全高：44 点活动栏 + 默认 200 点侧栏
        if eff.show_left && !blocked {
            let bar_fill = ui.visuals().extreme_bg_color;
            let mut activity_act = panes::ActivityAction::None;
            egui::Panel::left("activity")
                .exact_size(ACTIVITY_BAR_W)
                .resizable(false)
                .frame(egui::Frame::NONE.fill(bar_fill))
                .show(ui, |ui| {
                    let wb = self.remote_ui.view().map_or(&self.wb, |v| v.0);
                    activity_act = panes::activity_bar(wb, remote_on, &mut self.side, ui);
                });
            match activity_act {
                panes::ActivityAction::Clone => self.open_clone_dialog(),
                panes::ActivityAction::Settings => self.show_host = true,
                panes::ActivityAction::None => {}
            }
            let right_w = if eff.show_right {
                if self.panel_widths.1 > 0.0 {
                    self.panel_widths.1
                } else {
                    RIGHT_DEFAULT_W
                }
            } else {
                0.0
            };
            let max_left = side_panel_max(
                width,
                ACTIVITY_BAR_W + right_w,
                LEFT_MIN_W,
                (width * 0.30).clamp(LEFT_DEFAULT_W, 360.0),
            );
            let r = egui::Panel::left("explorer")
                .resizable(true)
                .default_size(LEFT_DEFAULT_W)
                .size_range(LEFT_MIN_W..=max_left)
                .show(ui, |ui| {
                    self.remote_ui.explorer_header(ui);
                    let (wb, st) = match self.remote_ui.view_mut() {
                        Some(v) => v,
                        None => (&mut self.wb, &mut self.ui_state),
                    };
                    panes::explorer(wb, &mut self.side, st, ui, false);
                });
            reset_panel_on_dblclick(
                ui,
                r.response.rect.right(),
                &r.response.rect,
                "explorer",
                LEFT_DEFAULT_W,
            );
            self.panel_widths.0 = r.response.rect.width();
        }

        // 右侧 AI 栏贯穿工作区全高：默认 360 点
        if eff.show_right && remote_on && !blocked {
            let focused = self.focus == DesktopFocus::RightAi;
            if self.remote_ui.right_panel(ui, focused) {
                self.set_focus(DesktopFocus::RightAi);
            }
        } else if eff.show_right && !remote_on {
            let left_total = if eff.show_left {
                ACTIVITY_BAR_W
                    + if self.panel_widths.0 > 0.0 {
                        self.panel_widths.0
                    } else {
                        LEFT_DEFAULT_W
                    }
            } else {
                0.0
            };
            let max_right = side_panel_max(
                width,
                left_total,
                RIGHT_MIN_W,
                (width * 0.48).clamp(RIGHT_DEFAULT_W, 600.0),
            );
            let r = egui::Panel::right("terminal")
                .resizable(true)
                .default_size(RIGHT_DEFAULT_W)
                .size_range(RIGHT_MIN_W..=max_right)
                .show(ui, |ui| {
                    self.ai_pane(ui);
                });
            reset_panel_on_dblclick(
                ui,
                r.response.rect.left(),
                &r.response.rect,
                "terminal",
                RIGHT_DEFAULT_W,
            );
            self.panel_widths.1 = r.response.rect.width();
        }

        // 自动保存：每 2 秒把所有脏文件静默写回；冲突或失败不弹窗（手动 ⌘S 再提示）
        if self.saved.auto_save
            && self
                .last_auto_save
                .map(|t| t.elapsed() >= Duration::from_secs(2))
                .unwrap_or(true)
        {
            self.last_auto_save = Some(Instant::now());
            let _ = self.wb.save_all();
            self.remote_ui.save_all();
        }

        self.ui_state.preview_req = None;
        self.view().1.preview_req = None;
        // 中栏：窄窗口按焦点切单栏；常规窗口上方代码/diff + 下方独立 Shell 终端（只有本机项目有）
        if !blocked {
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::NONE
                        .fill(ui.visuals().extreme_bg_color)
                        .inner_margin(8),
                )
                .show(ui, |ui| {
                    let single = eff.compact && !eff.show_left && !eff.show_right;
                    match self.focus {
                        DesktopFocus::Explorer if single => {
                            self.remote_ui.explorer_header(ui);
                            let (wb, st) = match self.remote_ui.view_mut() {
                                Some(v) => v,
                                None => (&mut self.wb, &mut self.ui_state),
                            };
                            panes::explorer(wb, &mut self.side, st, ui, true);
                            return;
                        }
                        DesktopFocus::RightAi if single => {
                            if remote_on {
                                self.remote_ui.ai_contents(ui, true);
                            } else {
                                self.ai_pane(ui);
                            }
                            return;
                        }
                        DesktopFocus::BottomShell if single => {
                            self.bottom_shell_pane(ui);
                            return;
                        }
                        _ => {}
                    }
                    if !single && eff.show_bottom {
                        if eff.bottom_full_center {
                            self.bottom_shell_pane(ui);
                            return;
                        }
                        let max_bottom = (ui.available_height() * 0.7).max(140.0);
                        egui::Panel::bottom("bottom_shell")
                            .resizable(true)
                            .default_size(BOTTOM_DEFAULT_H.min(max_bottom))
                            .size_range(100.0..=max_bottom)
                            .show(ui, |ui| {
                                self.bottom_shell_pane(ui);
                            });
                    }
                    let (wb, st) = self.view();
                    panes::viewer(wb, st, ui);
                });
        }

        self.note_project_switch(&mut active_seen);
        if self.ui_state.open_folder_requested {
            self.ui_state.open_folder_requested = false;
            self.open_folder_dialog(&ctx);
        }
        self.clone_window(&ctx);
        if let Some(id) = self.ui_state.close_project_requested.take() {
            self.request_close_project(&id);
        }

        self.remote_path_clicks();
        self.quick_open_window(&ctx);
        self.link_notice_overlay(&ctx);
        self.project_search_window(&ctx);
        self.host_window(&ctx, status.as_ref());
        self.legacy_import_window(&ctx);
        let (wb, st) = self.view();
        panes::dialogs(wb, &ctx, st);
        self.rename_dialog(&ctx);
        self.takeover_dialog(&ctx);
        self.remote_ui.dialog(&ctx);
        self.remote_ui.overlays(&ctx);
        self.remote_file_dialog(&ctx);
        self.offer_ended_ai();
        self.confirm_dialog(&ctx);
        if let Some(n) = self.view().1.notice.take() {
            self.message = Some(n);
        }
        self.show_toast(&ctx);

        // diff「打开源码」产生的跳转：来源进后退栈
        // 后退只在本机工作区里走
        let nav = self.view().1.nav_push.take();
        if let Some(p) = nav.filter(|_| !remote_on) {
            self.nav_stack.push(NavOrigin::Diff {
                project_id: self.wb.active_project_id().map(str::to_string),
                rel: p.rel,
                staged: p.staged,
                hunk: p.hunk,
            });
        }

        // 同步原生子 WebView 预览（有浮层或弹窗时自动隐藏，避免遮挡 egui 浮层）
        let occluded = self.show_host
            || self.quick_open
            || self.project_search_open
            || self.confirm.is_some()
            || self.takeover.is_some()
            || self.remote_ui.has_dialog()
            || self.rename_session.is_some()
            || self.legacy_import.is_some()
            || self.file_dialog.is_some()
            || self.clone_dialog_visible()
            || self.view_ref().1.has_dialog()
            || self
                .view_ref()
                .1
                .preview_req
                .as_ref()
                .is_some_and(|req| preview::overlay_intersects(&ctx, req.rect))
            || !matches!(
                self.view_ref().0.push_plan(),
                rd_workbench::workbench::PlanState::Idle
            );
        let preview_req = self
            .remote_ui
            .view()
            .map_or(&self.ui_state, |v| v.1)
            .preview_req
            .as_ref();
        self.web_preview.sync(frame, preview_req, occluded);
        if let Some(err) = self.web_preview.init_error.take() {
            self.message = Some((err, true));
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // 进程退出前显式移除托盘图标，防止残影
        if let Some(t) = self.tray.as_mut() {
            t.hide();
        }
    }
}

// 这些测试构造完整的 App：Windows 上那会创建系统托盘图标，CI 里没有可靠的桌面会话，所以只在 Unix 上跑
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// 窗口隐藏期间手机端打开的项目也要写回配置，否则进程一退出记录就丢了。
    #[test]
    fn hidden_window_still_persists_projects() {
        let dir =
            std::env::temp_dir().join(format!("rd-gui-{}-hidden-persist", std::process::id()));
        let project = dir.join("opened-by-phone");
        std::fs::create_dir_all(&project).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_dir(&ctx, dir.clone());
        app.projects.open(&project).unwrap();
        let mut input = egui::RawInput::default();
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .occluded = Some(true);
        let _ = ctx.run_logic(&input, |ctx| {
            eframe::App::logic(&mut app, ctx, &mut eframe::Frame::_new_kittest());
        });
        let saved = settings::Settings::load(&dir).unwrap();
        assert!(
            saved
                .projects
                .iter()
                .any(|p| p.path.ends_with("opened-by-phone")),
            "隐藏状态下打开的项目要落盘"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 窗口隐藏时会话干完活：发一条系统通知，且只发一条。
    #[cfg(unix)]
    #[test]
    fn hidden_window_notifies_once_when_a_session_needs_attention() {
        let dir = std::env::temp_dir().join(format!("rd-gui-{}-sysnotify", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        settings::Settings {
            server: "ws://127.0.0.1:9/ws".into(),
            auto_start: false,
            ..settings::Settings::default()
        }
        .save(&dir)
        .unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_dir(&ctx, dir.clone());
        let sent = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = sent.clone();
        app.system_notify = Box::new(move |_, body| log.borrow_mut().push(body.to_string()));
        app.start(&ctx);
        let host = app.running.as_ref().expect("宿主机要启动").state.clone();
        let spec = rd_host::session::SpawnSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "i=0; while [ $i -lt 8 ]; do echo working; i=$((i+1)); sleep 0.5; done; sleep 30"
                    .into(),
            ],
            cwd: None,
            env: Vec::new(),
            rows: 24,
            cols: 80,
        };
        let id = host.mgr.create("worker", spec).unwrap().id;
        let mut input = egui::RawInput {
            focused: false,
            ..Default::default()
        };
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .occluded = Some(true);
        let tick = |app: &mut App| {
            let _ = ctx.run_logic(&input, |ctx| {
                eframe::App::logic(app, ctx, &mut eframe::Frame::_new_kittest());
            });
            std::thread::sleep(Duration::from_millis(100));
        };
        for _ in 0..200 {
            tick(&mut app);
            if !sent.borrow().is_empty() {
                break;
            }
        }
        for _ in 0..10 {
            tick(&mut app);
        }
        assert_eq!(sent.borrow().len(), 1, "{:?}", sent.borrow());
        assert!(
            sent.borrow()[0].starts_with("worker#"),
            "{:?}",
            sent.borrow()
        );
        let _ = host.mgr.get(id).unwrap().kill();
        app.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 窗口隐藏后 eframe 只调 `logic`：点托盘“打开界面”必须在这条路径上生效。
    #[test]
    fn tray_click_shows_window_while_hidden() {
        let dir = std::env::temp_dir().join(format!("rd-gui-{}-tray-hidden", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_dir(&ctx, dir.clone());
        crate::tray::push_event(crate::tray::TrayEvent::Icon(
            tray_icon::TrayIconEvent::DoubleClick {
                id: tray_icon::TrayIconId::new("t"),
                position: Default::default(),
                rect: Default::default(),
                button: tray_icon::MouseButton::Left,
            },
        ));
        let out = ctx.run_logic(&egui::RawInput::default(), |ctx| {
            eframe::App::logic(&mut app, ctx, &mut eframe::Frame::_new_kittest());
        });
        let shown = out
            .viewport_commands
            .get(&egui::ViewportId::ROOT)
            .is_some_and(|c| c.contains(&egui::ViewportCommand::Visible(true)));
        assert!(shown, "隐藏状态下收到托盘点击要显示窗口");
        let _ = std::fs::remove_dir_all(dir);
    }

    fn frame(ctx: &egui::Context, app: &mut App, w: f32, h: f32) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w, h),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.layout(ui, None));
        out.textures_delta.clear(); // 没有真正的渲染器，纹理增量不会被应用
    }

    fn frame_with_keys(ctx: &egui::Context, app: &mut App, keys: &[(egui::Key, egui::Modifiers)]) {
        let events = keys
            .iter()
            .map(|(key, modifiers)| egui::Event::Key {
                key: *key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: *modifiers,
            })
            .collect();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.layout(ui, None));
        out.textures_delta.clear();
    }

    fn app_with_a_project(tag: &str) -> (egui::Context, App) {
        let root = std::env::temp_dir().join(format!("rd-gui-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("some-fairly-long-project-name");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(
            repo.join("a-file-with-a-rather-long-name-to-widen-the-tree.rs"),
            "fn main() {}\n",
        )
        .unwrap();
        let cfg = root.join("cfg");
        settings::Settings {
            server: "ws://127.0.0.1:9/x".into(),
            projects: vec![SavedProject {
                id: "test-project".into(),
                path: repo.display().to_string(),
            }],
            auto_start: false,
            ..settings::Settings::default()
        }
        .save(&cfg)
        .unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_dir(&ctx, cfg);
        app.show_host = false;
        // 让后台扫描出结果
        for _ in 0..200 {
            frame(&ctx, &mut app, 1400.0, 900.0);
            if app.wb.selected().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(app.wb.selected().is_some(), "没有打开项目");
        (ctx, app)
    }

    /// ⇧⌥F 用本机的 rustfmt 格式化编辑缓冲：不落盘，macOS 上随组合键打出的字符也不能进正文。
    #[test]
    fn the_format_shortcut_formats_the_buffer_without_saving() {
        let (ctx, mut app) = app_with_a_project("format-key");
        let file = "a-file-with-a-rather-long-name-to-widen-the-tree.rs";
        app.wb.open_file(file);
        frame(&ctx, &mut app, 1400.0, 900.0);
        app.wb.begin_edit().expect("进入编辑");
        app.wb.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "fn  mine( ) {}\n".into();
        let path = app.wb.project_dir().unwrap().join(file);
        let on_disk = std::fs::read_to_string(&path).unwrap();
        frame(&ctx, &mut app, 1400.0, 900.0);
        let editor = app.ui_state.editor.expect("编辑框已显示");
        ctx.memory_mut(|m| m.request_focus(editor));
        frame(&ctx, &mut app, 1400.0, 900.0);

        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            events: vec![
                egui::Event::Key {
                    key: egui::Key::F,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::SHIFT | egui::Modifiers::ALT,
                },
                egui::Event::Text("Ï".into()),
            ],
            ..Default::default()
        };
        ctx.run_ui(input, |ui| app.layout(ui, None))
            .textures_delta
            .clear();
        let buffer = |app: &App| {
            let t = app.wb.active_tab().unwrap();
            t.edit.as_ref().unwrap().text.clone()
        };
        for _ in 0..500 {
            app.wb.tick();
            frame(&ctx, &mut app, 1400.0, 900.0);
            if !app.wb.formatting() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(buffer(&app), "fn mine() {}\n", "{:?}", app.ui_state.msg);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), on_disk);

        app.stop();
    }

    /// ⌘S 以前在快捷键分派里被消费、结果被丢掉：磁盘上的文件被改过时没有冲突对话框，也没有任何提示。
    #[test]
    fn the_save_shortcut_reports_conflicts_and_is_blocked_by_open_dialogs() {
        let (ctx, mut app) = app_with_a_project("save-key");
        let file = "a-file-with-a-rather-long-name-to-widen-the-tree.rs";
        app.wb.open_file(file);
        frame(&ctx, &mut app, 1400.0, 900.0);
        app.wb.begin_edit().expect("进入编辑");
        app.wb.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "fn mine() {}\n".into();
        // 编辑期间磁盘上的文件被别人（AI）改了
        let path = app.wb.project_dir().unwrap().join(file);
        std::fs::write(&path, "fn theirs_and_longer() { /* changed on disk */ }\n").unwrap();
        frame_with_keys(&ctx, &mut app, &[(egui::Key::S, egui::Modifiers::COMMAND)]);
        assert!(
            app.ui_state.has_conflict(),
            "⌘S 遇到磁盘冲突要弹出冲突对话框，不能静默吞掉"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "fn theirs_and_longer() { /* changed on disk */ }\n",
            "冲突时不能覆盖磁盘上的内容"
        );

        app.stop();
    }

    /// 对话框开着时，文字、粘贴、输入法、按键不能穿到底层；Esc 仍能取消。
    #[test]
    fn keyboard_input_does_not_reach_what_is_under_a_dialog() {
        let (ctx, mut app) = app_with_a_project("modal-input");
        let events = || {
            vec![
                egui::Event::Text("typed".into()),
                egui::Event::Paste("pasted".into()),
                egui::Event::Ime(egui::ImeEvent::Commit("ime".into())),
                egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Key {
                    key: egui::Key::Tab,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        // 看面板读到的时候还剩哪些事件
        let remaining = |ctx: &egui::Context, app: &mut App| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1400.0, 900.0),
                )),
                events: events(),
                ..Default::default()
            };
            let mut seen = vec![];
            let mut out = ctx.run_ui(input, |ui| {
                app.layout(ui, None);
                seen = ui.input(|i| i.events.clone());
            });
            out.textures_delta.clear();
            seen
        };
        // 对照：没有对话框，事件原样留给面板
        assert_eq!(
            remaining(&ctx, &mut app).len(),
            6,
            "没有对话框时不该拦任何事件"
        );
        // 有对话框：一个都不剩（Tab、Esc 也一样：终端会把它们发成 0x09 / 0x1b，编辑器会当缩进）
        app.ui_state
            .arm_delete_confirm("x", app.wb.active_project_id());
        let left = remaining(&ctx, &mut app);
        assert!(left.is_empty(), "对话框开着，键盘输入穿到了底下：{left:?}");
        assert!(app.ui_state.has_dialog(), "对话框不能被这些输入关掉");
        // Esc 照样能取消
        frame_with_keys(
            &ctx,
            &mut app,
            &[(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        assert!(!app.ui_state.has_dialog(), "Esc 要能取消对话框");
        app.stop();
    }

    /// 真实接收端。编辑器拿到焦点、能收字；有对话框时同样的输入（含 Tab、Esc、粘贴、输入法）不改编辑缓冲，Esc 仍取消对话框。
    #[test]
    fn a_focused_editor_under_a_dialog_receives_nothing() {
        let (ctx, mut app) = app_with_a_project("editor-receiver");
        let file = "a-file-with-a-rather-long-name-to-widen-the-tree.rs";
        app.wb.open_file(file);
        for _ in 0..3 {
            frame(&ctx, &mut app, 1400.0, 900.0);
        }
        app.wb.begin_edit().expect("进入编辑");
        for _ in 0..4 {
            frame(&ctx, &mut app, 1400.0, 900.0);
        }
        let text = |app: &App| {
            app.wb
                .active_tab()
                .unwrap()
                .edit
                .as_ref()
                .unwrap()
                .text
                .clone()
        };
        let send = |ctx: &egui::Context, app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1400.0, 900.0),
                )),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.layout(ui, None));
            out.textures_delta.clear();
        };
        // 点一下编辑区让它拿到焦点（编辑区在中栏）
        let click = egui::Pos2::new(700.0, 400.0);
        send(
            &ctx,
            &mut app,
            vec![
                egui::Event::PointerMoved(click),
                egui::Event::PointerButton {
                    pos: click,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: click,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        for _ in 0..2 {
            frame(&ctx, &mut app, 1400.0, 900.0);
        }
        let before = text(&app);
        // 对照：没有对话框，敲字进编辑器（否则下面的“没收到”什么也证明不了）
        send(&ctx, &mut app, vec![egui::Event::Text("QQ".into())]);
        assert_ne!(
            text(&app),
            before,
            "对照失败：编辑器没拿到焦点，没法证明对话框拦住了输入"
        );
        let typed = text(&app);

        app.ui_state
            .arm_delete_confirm("x", app.wb.active_project_id());
        for _ in 0..2 {
            frame(&ctx, &mut app, 1400.0, 900.0);
        }
        let k = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        send(
            &ctx,
            &mut app,
            vec![
                egui::Event::Text("ZZ".into()),
                egui::Event::Paste("PP".into()),
                egui::Event::Ime(egui::ImeEvent::Commit("II".into())),
                k(egui::Key::Tab),
                k(egui::Key::Enter),
                k(egui::Key::Backspace),
            ],
        );
        assert_eq!(text(&app), typed, "对话框开着，编辑缓冲不能变");
        assert!(app.ui_state.has_dialog());
        // Esc 取消对话框，且这个 Esc 不进编辑器
        send(&ctx, &mut app, vec![k(egui::Key::Escape)]);
        assert!(!app.ui_state.has_dialog(), "Esc 要能取消对话框");
        assert_eq!(text(&app), typed);
        app.stop();
    }

    /// 带输入框的对话框有焦点时，底层业务快捷键（⌘S）不响应，输入框编辑键保留。
    #[test]
    fn business_shortcuts_do_not_reach_the_editor_while_a_text_dialog_has_the_focus() {
        let (ctx, mut app) = app_with_a_project("text-dialog-keys");
        let file = "a-file-with-a-rather-long-name-to-widen-the-tree.rs";
        app.wb.open_file(file);
        for _ in 0..3 {
            frame(&ctx, &mut app, 1400.0, 900.0);
        }
        app.wb.begin_edit().expect("进入编辑");
        app.wb.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "fn dirty() {}\n".into();
        let path = app.wb.project_dir().unwrap().join(file);
        let on_disk = std::fs::read_to_string(&path).unwrap();
        // 快速打开（带输入框的对话框）：输入框拿到焦点
        app.quick_open = true;
        for _ in 0..4 {
            frame(&ctx, &mut app, 1400.0, 900.0);
        }
        assert!(
            focus_is_in_a_dialog(&ctx),
            "快速打开的输入框要拿着焦点：{:?}",
            ctx.memory(|m| m.focused())
        );
        let keys = |list: Vec<(egui::Key, egui::Modifiers)>| {
            list.into_iter()
                .map(|(key, modifiers)| egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                })
                .collect::<Vec<_>>()
        };
        let remaining = |ctx: &egui::Context, app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1400.0, 900.0),
                )),
                events,
                ..Default::default()
            };
            let mut seen = vec![];
            let mut out = ctx.run_ui(input, |ui| {
                app.layout(ui, None);
                seen = ui.input(|i| i.events.clone());
            });
            out.textures_delta.clear();
            seen
        };
        let cmd = egui::Modifiers::COMMAND;
        let left = remaining(
            &ctx,
            &mut app,
            keys(vec![
                (egui::Key::S, cmd),
                (egui::Key::W, cmd),
                (egui::Key::F, cmd),
                (egui::Key::P, cmd),
            ]),
        );
        assert!(left.is_empty(), "业务快捷键穿到了底下：{left:?}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            on_disk,
            "⌘S 在对话框开着时把底层文件保存了"
        );
        // 输入框要用的编辑键 / 普通按键保留
        let kept = remaining(
            &ctx,
            &mut app,
            keys(vec![
                (egui::Key::A, cmd),
                (egui::Key::Z, cmd),
                (egui::Key::Backspace, cmd),
                (egui::Key::A, egui::Modifiers::NONE),
            ]),
        );
        assert_eq!(kept.len(), 4, "输入框的编辑键被误拦了：{kept:?}");
        app.stop();
    }

    /// 用本机临时仓库走完「克隆仓库…」；返回克隆出来的目录。
    fn clone_from_local_repo(ctx: &egui::Context, app: &mut App, hidden: bool) -> PathBuf {
        let base = app
            .wb
            .project_dir()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let origin = base.join("origin-repo");
        std::fs::create_dir_all(&origin).unwrap();
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .args(args)
                .current_dir(&origin)
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "i",
        ]);
        let into = base.join("into");
        std::fs::create_dir_all(&into).unwrap();

        app.run_palette_command(ctx, 12);
        let d = app
            .clone_dialog
            .as_mut()
            .expect("命令面板应当打开克隆对话框");
        let path = origin.display().to_string().replace('\\', "/");
        d.source = format!("file:///{}", path.trim_start_matches('/'));
        d.parent = into.display().to_string();
        d.start(ctx);
        d.hidden = hidden;
        let deadline = Instant::now() + Duration::from_secs(30);
        while app.clone_dialog.is_some() {
            assert!(Instant::now() < deadline, "克隆没有结束");
            std::thread::sleep(Duration::from_millis(20));
            app.poll_clone();
        }
        into.join("origin-repo")
    }

    #[test]
    fn cloning_a_repository_opens_it_as_a_project() {
        let (ctx, mut app) = app_with_a_project("clone-open");
        let target = clone_from_local_repo(&ctx, &mut app, false);
        assert!(target.join(".git").is_dir(), "没有克隆出仓库");
        assert_eq!(
            app.wb.project_dir().unwrap().canonicalize().unwrap(),
            target.canonicalize().unwrap()
        );
        assert_eq!(app.saved.projects.len(), 2, "要写回 host.toml");
        app.stop();
    }

    #[test]
    fn a_background_clone_is_added_without_switching_projects() {
        let (ctx, mut app) = app_with_a_project("clone-hidden");
        let before = app.wb.project_dir();
        let target = clone_from_local_repo(&ctx, &mut app, true);
        assert!(target.join(".git").is_dir());
        assert_eq!(app.wb.project_dir(), before);
        assert_eq!(app.saved.projects.len(), 2);
        app.stop();
    }

    /// 全矩阵：每一种模态 × 每一个业务快捷键 / 文本输入，底下的工作台（磁盘文件、标签、面板开关、焦点、命令面板）一律不变。
    /// 以前每轮评审点一个入口、我补一个入口；这个测试把“什么算模态”和“什么算业务输入”都列全，新增一种对话框必须在 `modals` 里加一行。
    #[test]
    fn no_business_shortcut_reaches_the_workbench_under_any_modal() {
        let file = "a-file-with-a-rather-long-name-to-widen-the-tree.rs";
        type Setup = fn(&egui::Context, &mut App);
        let modals: Vec<(&str, Setup)> = vec![
            ("应用确认框", |_, a| a.confirm = Some(Confirm::Stop)),
            ("重命名会话", |_, a| {
                a.rename_session = Some((1, "x".into()))
            }),
            ("快速打开", |_, a| a.quick_open = true),
            ("全局搜索", |_, a| a.project_search_open = true),
            ("粘贴确认", |_, _| {}), // 每帧由下面的循环置位
            ("面板里的放弃修改确认", |_, a| {
                a.ui_state.arm_delete_confirm("x", a.wb.active_project_id())
            }),
            ("克隆仓库", |_, a| a.open_clone_dialog()),
            ("宿主机面板", |_, a| a.show_host = true),
            ("接管确认", |_, a| {
                a.takeover = Some(rd_core::proto::ExternalInfo {
                    pid: 1,
                    started: 1,
                    tool: "claude".into(),
                    cwd: "/".into(),
                    session_id: Some("s".into()),
                    confirmed: true,
                    status: rd_core::proto::ExternalStatus::Idle,
                    tty: "ttys001".into(),
                })
            }),
            ("远程目录选择器", |_, a| {
                a.remote_ui.set_cfg(a.remote_cfg());
                a.remote_ui.open_picker();
            }),
        ];
        let cmd = egui::Modifiers::COMMAND;
        let cmd_shift = egui::Modifiers {
            command: true,
            shift: true,
            ..egui::Modifiers::NONE
        };
        let ctrl = egui::Modifiers {
            ctrl: true,
            ..egui::Modifiers::NONE
        };
        let cmd_alt = egui::Modifiers {
            command: true,
            alt: true,
            ..egui::Modifiers::NONE
        };
        let key = |k: egui::Key, m: egui::Modifiers| egui::Event::Key {
            key: k,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: m,
        };
        let inputs: Vec<(&str, Vec<egui::Event>)> = vec![
            ("⌘S", vec![key(egui::Key::S, cmd)]),
            ("⌘W", vec![key(egui::Key::W, cmd)]),
            ("⌘B", vec![key(egui::Key::B, cmd)]),
            ("⌘P", vec![key(egui::Key::P, cmd)]),
            ("⇧⌘P", vec![key(egui::Key::P, cmd_shift)]),
            ("⇧⌘F", vec![key(egui::Key::F, cmd_shift)]),
            ("F1", vec![key(egui::Key::F1, egui::Modifiers::NONE)]),
            ("Ctrl+`", vec![key(egui::Key::Backtick, ctrl)]),
            ("⌘⌥I", vec![key(egui::Key::I, cmd_alt)]),
            ("文字", vec![egui::Event::Text("zz".into())]),
            ("粘贴", vec![egui::Event::Paste("pp".into())]),
            (
                "输入法",
                vec![egui::Event::Ime(egui::ImeEvent::Commit("ii".into()))],
            ),
            ("回车", vec![key(egui::Key::Enter, egui::Modifiers::NONE)]),
        ];
        let setup_app = |tag: &str| {
            let (ctx, mut app) = app_with_a_project(tag);
            app.wb.open_file(file);
            for _ in 0..3 {
                frame(&ctx, &mut app, 1400.0, 900.0);
            }
            app.wb.begin_edit().expect("进入编辑");
            app.wb.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "fn dirty() {}\n".into();
            (ctx, app)
        };
        let run =
            |ctx: &egui::Context, app: &mut App, events: Vec<egui::Event>, paste_flag: bool| {
                if paste_flag {
                    ctx.data_mut(|d| d.insert_temp(widgets::paste_pending_id(), true));
                }
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| app.layout(ui, None));
                out.textures_delta.clear();
            };
        let snapshot = |app: &App| {
            let disk = std::fs::read_to_string(app.wb.project_dir().unwrap().join(file)).unwrap();
            let edit = app
                .wb
                .active_tab()
                .and_then(|t| t.edit.as_ref().map(|e| e.text.clone()));
            format!("磁盘={disk:?} 编辑缓冲={edit:?} 标签数={} 左栏={} 右栏={} 底栏={} 焦点={:?} 快速打开={} 查询={:?} 全局搜索={}", app.wb.tabs().len(), app.pref_left_open, app.pref_right_open, app.pref_bottom_open, app.focus, app.quick_open, app.quick_query, app.project_search_open)
        };

        // 对照：没有模态时，这批输入确实会改变工作台（否则下面的“没变”什么也证明不了）
        let (ctx, mut app) = setup_app("matrix-control");
        let mut changed = vec![];
        for (name, events) in &inputs {
            let before = snapshot(&app);
            run(&ctx, &mut app, events.clone(), false);
            if snapshot(&app) != before {
                changed.push(*name);
            }
        }
        assert!(
            changed.contains(&"⌘S") && changed.contains(&"⌘B") && changed.contains(&"⌘P"),
            "对照失败：没有模态时这些输入应当生效，实际只有 {changed:?}"
        );
        app.stop();

        for (i, (modal, setup)) in modals.iter().enumerate() {
            let (ctx, mut app) = setup_app(&format!("matrix-{i}"));
            let paste = *modal == "粘贴确认";
            setup(&ctx, &mut app);
            for _ in 0..4 {
                run(&ctx, &mut app, vec![], paste);
            }
            assert!(app.any_modal_open(), "{modal}：没有被算作模态");
            let before = snapshot(&app);
            // 带输入框的对话框自己要用文字、粘贴、输入法和回车：那是它的输入，不算穿透
            let own_input = [
                "快速打开",
                "全局搜索",
                "重命名会话",
                "远程目录选择器",
                "克隆仓库",
            ]
            .contains(modal);
            for (name, events) in &inputs {
                if own_input && ["文字", "粘贴", "输入法", "回车"].contains(name) {
                    continue;
                }
                run(&ctx, &mut app, events.clone(), paste);
                assert_eq!(
                    snapshot(&app),
                    before,
                    "{modal} 开着时，{name} 穿到了底下的工作台"
                );
            }
            app.stop();
        }
    }

    #[test]
    fn escape_closes_the_host_panel() {
        let (ctx, mut app) = app_with_a_project("host-panel-esc");
        app.show_host = true;
        for _ in 0..4 {
            frame(&ctx, &mut app, 1400.0, 900.0);
        }
        press(&ctx, &mut app, egui::Key::Escape);
        assert!(!app.show_host);
        app.stop();
    }

    /// R29-02 的实测：按钮型对话框开着时，点在遮罩下面的项目标签上不能切换项目。
    #[test]
    fn a_click_on_a_project_tab_under_a_dialog_does_not_switch_projects() {
        let (ctx, mut app) = app_with_a_project("click-through");
        let other =
            std::env::temp_dir().join(format!("rd-gui-{}-click-through-other", std::process::id()));
        std::fs::create_dir_all(other.join(".git")).unwrap();
        app.wb.registry().open(&other).expect("再开一个项目");
        for _ in 0..10 {
            frame(&ctx, &mut app, 1400.0, 900.0);
        }
        let first = app.wb.active_project_id().map(str::to_string);
        let _ = crate::widgets::probe::take();
        frame(&ctx, &mut app, 1400.0, 900.0);
        let rows = crate::widgets::probe::take();
        assert!(rows.len() >= 2, "应画出两个项目标签：{rows:?}");
        let target = rows[1].center();
        app.ui_state.arm_delete_confirm("x", first.as_deref());
        for _ in 0..3 {
            frame(&ctx, &mut app, 1400.0, 900.0);
        }
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            ..Default::default()
        };
        input.events.push(egui::Event::PointerMoved(target));
        for pressed in [true, false] {
            input.events.push(egui::Event::PointerButton {
                pos: target,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let mut out = ctx.run_ui(input, |ui| app.layout(ui, None));
        out.textures_delta.clear();
        frame(&ctx, &mut app, 1400.0, 900.0);
        assert_eq!(
            app.wb.active_project_id().map(str::to_string),
            first,
            "对话框开着，点遮罩下面的项目标签不该切换项目"
        );
        // 对照：同一个点击在没有对话框时确实能切换（否则上面的断言什么也证明不了）
        app.ui_state.on_project_switch();
        assert!(!app.ui_state.has_dialog());
        for _ in 0..3 {
            frame(&ctx, &mut app, 1400.0, 900.0);
        }
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            ..Default::default()
        };
        input.events.push(egui::Event::PointerMoved(target));
        for pressed in [true, false] {
            input.events.push(egui::Event::PointerButton {
                pos: target,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let mut out = ctx.run_ui(input, |ui| app.layout(ui, None));
        out.textures_delta.clear();
        frame(&ctx, &mut app, 1400.0, 900.0);
        assert_ne!(
            app.wb.active_project_id().map(str::to_string),
            first,
            "对照失败：没有对话框时这个点击应当切换项目"
        );
        app.stop();
        let _ = std::fs::remove_dir_all(other);
    }

    /// 手机把桌面端的活动项目关掉，换项目发生在 `tick()` 里。以前“切换前的项目”在 tick 之后才取，
    /// 看不出这次切换，旧项目的确认框留到了新项目上。
    #[test]
    fn a_project_closed_from_elsewhere_clears_the_state_that_belonged_to_it() {
        let (ctx, mut app) = app_with_a_project("remote-close");
        let first = app
            .wb
            .active_project_id()
            .map(str::to_string)
            .expect("活动项目");
        let other =
            std::env::temp_dir().join(format!("rd-gui-{}-remote-close-other", std::process::id()));
        std::fs::create_dir_all(other.join(".git")).unwrap();
        std::fs::write(other.join("same-name.txt"), "x").unwrap();
        let reg = app.wb.registry();
        reg.open(&other).expect("再开一个项目");
        for _ in 0..20 {
            frame(&ctx, &mut app, 1400.0, 900.0);
        }
        assert_eq!(
            app.wb.active_project_id(),
            Some(first.as_str()),
            "仍停在第一个项目"
        );

        app.ui_state
            .arm_delete_confirm("same-name.txt", Some(&first));
        assert!(app.ui_state.has_confirm());
        // 手机远程关掉当前活动项目：tick 里换成剩下的项目
        reg.try_remove(&first).expect("远程关闭");
        frame(&ctx, &mut app, 1400.0, 900.0);
        assert_ne!(
            app.wb.active_project_id(),
            Some(first.as_str()),
            "活动项目应该已经换走"
        );
        assert!(!app.ui_state.has_confirm(), "旧项目的确认框留到了新项目上");
        assert!(other.join("same-name.txt").exists());
        app.stop();
        let _ = std::fs::remove_dir_all(other);
    }

    #[test]
    fn messages_show_as_a_global_toast_that_expires_and_can_be_dismissed() {
        let (ctx, mut app) = app_with_a_project("toast");
        assert!(!app.show_host);
        // 设备浮窗没开也要弹出（之前只有浮窗里才渲染，用户看不到）
        app.message = Some(("打开失败".into(), true));
        frame(&ctx, &mut app, 1400.0, 900.0);
        assert_eq!(
            app.toast.as_ref().map(|t| (t.0.as_str(), t.1)),
            Some(("打开失败", true))
        );
        // 界面其他地方（如查找替换）通过 ui_state.notice 递来的提示也会弹
        app.ui_state.notice = Some(("已替换 2 处".into(), false));
        frame(&ctx, &mut app, 1400.0, 900.0);
        assert_eq!(
            app.toast.as_ref().map(|t| t.0.as_str()),
            Some("已替换 2 处")
        );
        // 超时后自动消失，并清掉 message，同样的提示再出现时能重新弹
        app.toast.as_mut().unwrap().2 = Instant::now() - Duration::from_secs(30);
        frame(&ctx, &mut app, 1400.0, 900.0);
        assert!(app.toast.is_none() && app.message.is_none());
        app.message = Some(("已替换 2 处".into(), false));
        frame(&ctx, &mut app, 1400.0, 900.0);
        assert!(app.toast.is_some(), "同样的提示再来一次要重新弹");
    }

    fn press(ctx: &egui::Context, app: &mut App, key: egui::Key) {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            ..Default::default()
        };
        input.events.push(egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut out = ctx.run_ui(input, |ui| app.layout(ui, None));
        out.textures_delta.clear();
    }

    #[test]
    fn quick_open_arrow_keys_select_and_enter_runs_the_command() {
        let (ctx, mut app) = app_with_a_project("palette");
        assert_ne!(app.focus, DesktopFocus::RightAi);
        app.quick_open = true;
        app.quick_query = ">".into();
        frame(&ctx, &mut app, 1400.0, 900.0);
        assert_eq!(app.quick_sel, 0);
        // ↓ ↓ 选到第三条“显示/隐藏右侧 AI 栏”，回车执行并关闭面板
        press(&ctx, &mut app, egui::Key::ArrowDown);
        press(&ctx, &mut app, egui::Key::ArrowDown);
        assert_eq!(app.quick_sel, 2);
        press(&ctx, &mut app, egui::Key::ArrowUp);
        press(&ctx, &mut app, egui::Key::ArrowDown);
        assert_eq!(app.quick_sel, 2, "↑ 再 ↓ 回到原处");
        press(&ctx, &mut app, egui::Key::Enter);
        assert!(!app.quick_open, "回车执行后面板关闭");
        assert_eq!(
            app.focus,
            DesktopFocus::RightAi,
            "第三条命令是“右侧 AI 栏”：焦点切到 AI 栏"
        );
        // 输入变了回到第一项；到头再 ↑ 绕到最后一项
        app.quick_open = true;
        app.quick_query = ">".into();
        frame(&ctx, &mut app, 1400.0, 900.0);
        press(&ctx, &mut app, egui::Key::ArrowUp);
        assert_eq!(app.quick_sel, App::PALETTE.len() - 1);
        app.quick_query = "> sidebar".into();
        frame(&ctx, &mut app, 1400.0, 900.0);
        assert_eq!(app.quick_sel, 0, "输入变了回到第一项");
    }

    #[test]
    fn remote_save_dialog_enter_rejects_an_existing_name_and_accepts_a_new_name() {
        let (ctx, mut app) = app_with_a_project("remote-save-dialog");
        let source = "a-file-with-a-rather-long-name-to-widen-the-tree.rs";
        let mut dialog = file_dialog::FileDialog::save_as(&app.wb, source);
        let mut draw = |events| {
            let mut choice = None;
            let mut closed = false;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(320.0, 360.0),
                    )),
                    events,
                    ..Default::default()
                },
                |_| closed = dialog.show(&ctx, &mut app.wb, &mut choice),
            );
            out.textures_delta.clear();
            (closed, choice)
        };
        let enter = || egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        draw(vec![]);
        draw(vec![]);
        assert_eq!(draw(vec![enter()]), (false, None));
        let select_all = egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        draw(vec![select_all, egui::Event::Text("new.rs".into())]);
        assert_eq!(
            draw(vec![enter()]),
            (
                true,
                Some(file_dialog::FileChoice::Save(
                    source.into(),
                    "new.rs".into()
                ))
            )
        );
    }

    #[test]
    fn side_panels_never_squeeze_the_center_below_its_minimum() {
        assert_eq!(
            side_panel_max(990.0, 48.0 + 360.0, LEFT_MIN_W, 300.0),
            160.0,
            "另一侧很宽时收到自己的最小宽度"
        );
        assert_eq!(
            side_panel_max(1600.0, 48.0 + 200.0, RIGHT_MIN_W, 600.0),
            600.0,
            "宽窗口不超过自己的上限"
        );
        assert_eq!(
            side_panel_max(1100.0, 48.0 + 200.0, RIGHT_MIN_W, 600.0),
            372.0,
            "1100 - 248 - 480"
        );
        let (ctx, mut app) = app_with_a_project("center-min");
        // 刚好够三栏的窄窗口：来回多画几帧让两侧栏互相收敛
        for w in [990.0_f32, 1010.0, 1100.0] {
            for _ in 0..6 {
                frame(&ctx, &mut app, w, 800.0);
            }
            let (l, r) = app.panel_widths;
            if l > 0.0 && r > 0.0 {
                let center = w - ACTIVITY_BAR_W - l - r;
                assert!(
                    center >= CENTER_MIN_W - 1.0,
                    "窗口 {w}：左 {l} 右 {r} 中栏只剩 {center}"
                );
            }
        }
    }

    // 会启动真实宿主机、开 shell 会话并扫描本机进程
    #[test]
    fn side_panels_do_not_creep_wider_as_the_window_grows() {
        let (ctx, mut app) = app_with_a_project("grow");
        // 宿主机运行、有一个终端会话，两个视图都走一遍
        app.start(&ctx);
        assert!(app.running.is_some(), "{:?}", app.message);
        let host = app.running.as_ref().unwrap().state.clone();
        app.terms.tool = "shell".into();
        app.terms.create(&host, app.wb.project_dir());
        // 等外部进程列表扫描完（这台机器上有真实的 claude / codex 等进程时，右栏会多出一段列表，也要参与宽度检查）
        for _ in 0..100 {
            frame(&ctx, &mut app, 1400.0, 900.0);
            if !app.terms.externals().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        println!("外部进程 {} 个", app.terms.externals().len());
        for side in [Side::Files, Side::Git] {
            app.side = side;
            let mut seen = vec![];
            // 模拟拖动窗口：每帧宽 5 个点，连续重绘（真实使用时拖动窗口就是这样）
            for w in (1100..=2600).step_by(5) {
                frame(&ctx, &mut app, w as f32, 1000.0);
                if w % 100 == 0 {
                    seen.push((
                        w,
                        app.panel_widths.0.round() as i32,
                        app.panel_widths.1.round() as i32,
                    ));
                }
            }
            let max_left = seen.iter().map(|s| s.1).max().unwrap();
            let max_right = seen.iter().map(|s| s.2).max().unwrap();
            assert!(max_left <= 340, "{side:?}：左栏被撑宽了 {seen:?}");
            assert!(max_right <= 740, "{side:?}：右栏被撑宽了 {seen:?}");
            // 窗口变小再变大，宽度也不会累积
            for w in [1100.0, 2400.0, 1200.0, 2600.0] {
                for _ in 0..6 {
                    frame(&ctx, &mut app, w, 1000.0);
                }
            }
            assert!(
                app.panel_widths.0 <= 340.0,
                "{side:?}：来回缩放后左栏宽度 {}",
                app.panel_widths.0
            );
        }
        app.stop();
    }

    /// “保存并重启”也要用原子封闭：保存要写磁盘，耗时没有上界，开始时的空闲检查到停止时早已过期。
    /// 保存之后发现有新的创建许可就要确认；保存失败时宿主机一直没有被封闭，照常可用。
    #[test]
    fn save_and_restart_asks_when_a_task_appeared_and_leaves_the_host_usable_when_saving_fails() {
        let (ctx, mut app) = app_with_a_project("save-restart");
        app.start(&ctx);
        let host = app.running.as_ref().unwrap().state.clone();

        // 保存期间有新的创建（持有许可）：保存成功之后、停止之前要确认，宿主机没被封闭
        let permit = host.mgr.reserve(16).expect("许可");
        app.apply_draft(&ctx, false);
        assert!(
            matches!(app.confirm, Some(Confirm::Restart)),
            "保存之后发现有在途创建：要先确认"
        );
        assert!(!host.mgr.is_closed(), "要确认的时候不能已经封闭");
        app.confirm = None;
        drop(permit);

        // 保存失败：宿主机一直没有被封闭
        let not_a_dir =
            std::env::temp_dir().join(format!("rd-gui-{}-not-a-dir", std::process::id()));
        std::fs::write(&not_a_dir, "x").unwrap();
        let real_dir = std::mem::replace(&mut app.dir, not_a_dir.clone());
        app.apply_draft(&ctx, false);
        assert!(
            app.message.as_ref().is_some_and(|m| m.1),
            "保存失败要报错：{:?}",
            app.message
        );
        assert!(
            !host.mgr.is_closed() && host.mgr.reserve(16).is_ok(),
            "保存失败之后宿主机仍然可用"
        );
        app.dir = real_dir;
        let _ = std::fs::remove_file(&not_a_dir);

        // 空闲且保存成功：直接重启，不问
        app.apply_draft(&ctx, false);
        assert!(
            app.confirm.is_none() && app.running.is_some(),
            "{:?}",
            app.message
        );
        app.stop();
    }

    /// 非 Windows 的关窗口走同一个原子封闭（Windows 是“隐藏到后台”）；托盘退出同理。这里验证共用的判断。
    #[test]
    fn closing_asks_instead_of_stopping_when_a_task_holds_a_permit() {
        let (ctx, mut app) = app_with_a_project("close-window");
        app.start(&ctx);
        let host = app.running.as_ref().unwrap().state.clone();
        let permit = host.mgr.reserve(16).expect("许可");
        assert!(!app.close_host_if_idle(), "有在途创建：不能封闭");
        assert!(!host.mgr.is_closed());
        drop(permit);
        assert!(app.close_host_if_idle(), "空闲：封闭");
        assert!(host.mgr.is_closed());
        app.stop();
        let _ = ctx;
    }

    /// 宿主机连不上服务器时的“重试”靠重启整个宿主机，会结束本机所有会话。
    /// 有会话在跑就必须先确认，确认之前宿主机和它的会话原样不动；没有会话则直接重试。
    #[test]
    fn retry_does_not_end_running_sessions_without_asking() {
        let (ctx, mut app) = app_with_a_project("retry-confirm");
        app.start(&ctx);
        assert!(app.running.is_some(), "{:?}", app.message);
        // 没有会话、没有设备：直接重试，不弹确认
        app.request_retry(&ctx);
        assert!(app.confirm.is_none() && app.running.is_some());
        assert!(
            !app.running.as_ref().unwrap().state.mgr.is_closed(),
            "重试之后是一个全新的宿主机"
        );

        // 已经拿到创建许可、还没建成的会话（接管结束了原进程、新会话还没登记）也算在用，重试要先确认
        let host0 = app.running.as_ref().unwrap().state.clone();
        let permit = host0.mgr.reserve(16).expect("许可");
        app.request_retry(&ctx);
        assert!(
            matches!(app.confirm, Some(Confirm::Retry)),
            "有在途的创建（接管）时重试必须先确认"
        );
        assert!(!host0.mgr.is_closed(), "要确认的时候不能已经把创建入口关掉");
        app.confirm = None;
        drop(permit);

        let host = app.running.as_ref().unwrap().state.clone();
        let spec = rd_host::session::SpawnSpec {
            program: "sh".into(),
            args: vec!["-c".into(), "exec cat".into()],
            cwd: None,
            env: vec![],
            rows: 24,
            cols: 80,
        };
        let session = host.mgr.create("cat", spec).unwrap();
        let id = session.id;
        app.request_retry(&ctx);
        assert!(
            matches!(app.confirm, Some(Confirm::Retry)),
            "有会话在运行：先确认"
        );
        assert!(
            session.is_running() && app.running.is_some(),
            "确认之前什么都不能被结束"
        );
        assert!(app.running.as_ref().unwrap().state.mgr.get(id).is_some());

        // 确认之后才真的重启：旧会话被结束
        app.retry_now(&ctx);
        assert!(app.running.is_some(), "{:?}", app.message);
        for _ in 0..200 {
            if !session.is_running() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(!session.is_running(), "确认重试之后旧会话要被结束");
        app.stop();
    }

    /// 停止之后紧跟着重启（重试、保存并重启）时，“有会话没能结束”的告警不能被重启成功清掉的消息吞掉。
    #[test]
    fn a_warning_about_unfinished_sessions_survives_the_restart_that_follows() {
        let (ctx, mut app) = app_with_a_project("keepwarn");
        assert!(app.leftover_warning(0).is_none(), "全部结束就没有告警");
        let warning = app.leftover_warning(2).expect("有 2 个没能结束就要告警");
        assert!(warning.1 && warning.0.contains('2'), "{warning:?}");

        app.start_keeping(&ctx, Some(warning.clone()));
        assert!(app.running.is_some(), "{:?}", app.message);
        assert_eq!(app.message, Some(warning.clone()), "重启成功后告警还在");

        // 没有告警时，重启成功照常清掉旧消息
        app.stop();
        app.message = Some(("旧消息".into(), true));
        app.start_keeping(&ctx, None);
        assert!(
            app.running.is_some() && app.message.is_none(),
            "{:?}",
            app.message
        );

        // 重启失败：告警和失败原因都要看到
        app.stop();
        app.saved.server = String::new();
        app.start_keeping(&ctx, Some(warning.clone()));
        assert!(app.running.is_none());
        let shown = app.message.clone().expect("应当有消息").0;
        assert!(
            shown.contains(&warning.0) && shown.lines().count() >= 2,
            "{shown}"
        );
    }

    #[test]
    fn the_whole_window_lays_out_in_every_mode_with_a_file_open_viewing_and_editing() {
        let (ctx, mut app) = app_with_a_project("modes");
        app.wb
            .open_file("a-file-with-a-rather-long-name-to-widen-the-tree.rs");
        for _ in 0..50 {
            frame(&ctx, &mut app, 1400.0, 900.0);
            app.wb.tick();
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = crate::widgets::probe::take();
        for editing in [false, true] {
            if editing {
                assert!(app.wb.begin_edit().is_ok());
            }
            for side in [Side::Files, Side::Git] {
                app.side = side;
                for (w, h) in [
                    (320.0, 400.0),
                    (500.0, 700.0),
                    (800.0, 600.0),
                    (1000.0, 800.0),
                    (1280.0, 800.0),
                    (2400.0, 1300.0),
                ] {
                    for focus in [
                        DesktopFocus::Explorer,
                        DesktopFocus::Editor,
                        DesktopFocus::BottomShell,
                        DesktopFocus::RightAi,
                    ] {
                        app.focus = focus;
                        for _ in 0..3 {
                            let _ = crate::widgets::probe::take();
                            frame(&ctx, &mut app, w, h);
                        }
                        // 任何形态下，画出来的行都不能跑到窗口外面去
                        let rows = crate::widgets::probe::take();
                        assert!(
                            rows.iter()
                                .all(|r| r.bottom() <= h + 1.0 && r.right() <= w + 1.0),
                            "{w}x{h} {side:?} {focus:?}：有行画到窗口外 {:?}",
                            rows.iter()
                                .find(|r| r.bottom() > h + 1.0 || r.right() > w + 1.0)
                        );
                    }
                }
            }
        }
        // 宽窗口：图标栏 + 侧栏 + 中间（含底部 Shell）+ 右侧 AI 栏，左栏、右栏宽度都在合理范围内
        app.focus = DesktopFocus::RightAi;
        for _ in 0..4 {
            frame(&ctx, &mut app, 1600.0, 900.0);
        }
        assert!(
            app.panel_widths.0 >= LEFT_MIN_W && app.panel_widths.0 <= 380.0,
            "{:?}",
            app.panel_widths
        );
        assert!(
            app.panel_widths.1 >= RIGHT_MIN_W && app.panel_widths.1 <= 620.0,
            "{:?}",
            app.panel_widths
        );
    }

    #[test]
    fn desktop_layout_preserves_user_preferences_across_resize_and_toggles() {
        // 1280x800 默认三栏 + 底部终端同时可见
        let l =
            compute_desktop_layout(1280.0, 800.0, true, true, true, false, DesktopFocus::Editor);
        assert_eq!(
            l,
            EffectiveLayout {
                show_left: true,
                show_right: true,
                show_bottom: true,
                bottom_full_center: false,
                compact: false
            }
        );

        // 缩窄到 860：先临时收左栏，保留中栏 + 右栏
        let mid =
            compute_desktop_layout(860.0, 800.0, true, true, true, false, DesktopFocus::Editor);
        assert!(!mid.show_left && mid.show_right && !mid.compact);

        // 高度不足 520：焦点不在 Shell 时临时收起底部终端；焦点在 Shell 时临时占满中栏
        let short_ed =
            compute_desktop_layout(1280.0, 480.0, true, true, true, false, DesktopFocus::Editor);
        assert!(!short_ed.show_bottom);
        let short_sh = compute_desktop_layout(
            1280.0,
            480.0,
            true,
            true,
            true,
            false,
            DesktopFocus::BottomShell,
        );
        assert!(short_sh.show_bottom && short_sh.bottom_full_center);
    }

    #[test]
    fn focus_round_trip_shortcuts_restore_previous_pane() {
        let (_ctx, mut app) = app_with_a_project("focus");
        app.focus = DesktopFocus::Editor;
        app.toggle_bottom_shell();
        assert_eq!(app.focus, DesktopFocus::BottomShell);
        app.toggle_bottom_shell();
        assert_eq!(app.focus, DesktopFocus::Editor);
        app.toggle_right_ai();
        assert_eq!(app.focus, DesktopFocus::RightAi);
        app.toggle_right_ai();
        assert_eq!(app.focus, DesktopFocus::Editor);
    }

    // 会启动真实宿主机并开 shell 会话
    #[test]
    fn bottom_shell_follows_the_active_project() {
        let (ctx, mut app) = app_with_a_project("shell-follow");
        let first = app.wb.active_project_id().unwrap().to_string();
        app.start(&ctx);
        let host = app.running.as_ref().expect("宿主机没起来").state.clone();
        let new_shell = |app: &mut App| {
            let (cwd, pid) = (
                app.wb.project_dir(),
                app.wb.active_project_id().map(str::to_string),
            );
            app.terms
                .create_in(TermSlot::Shell, &host, cwd, None, pid)
                .expect("开不出 shell")
        };
        let in_first = new_shell(&mut app);

        let other_dir =
            std::env::temp_dir().join(format!("rd-gui-{}-shell-follow-other", std::process::id()));
        let _ = std::fs::remove_dir_all(&other_dir);
        std::fs::create_dir_all(&other_dir).unwrap();
        let mut seen = Some(first.clone());
        let other = app.wb.open_dir(&other_dir).unwrap().id;
        app.note_project_switch(&mut seen);
        assert_eq!(
            app.terms.active_id_in(TermSlot::Shell),
            None,
            "新项目没有终端时不能还挂着别的项目的"
        );
        let in_other = new_shell(&mut app);

        app.wb.select(Some(app.wb.project_index(&first).unwrap()));
        app.note_project_switch(&mut seen);
        assert_eq!(app.terms.active_id_in(TermSlot::Shell), Some(in_first));
        app.wb.select(Some(app.wb.project_index(&other).unwrap()));
        app.note_project_switch(&mut seen);
        assert_eq!(app.terms.active_id_in(TermSlot::Shell), Some(in_other));
        app.stop();
        let _ = std::fs::remove_dir_all(&other_dir);
    }

    #[test]
    fn switching_to_a_session_selects_its_project() {
        let (_ctx, mut app) = app_with_a_project("session-project");
        let first = app.wb.active_project_id().unwrap().to_string();
        let other_dir = std::env::temp_dir().join(format!(
            "rd-gui-{}-session-project-other",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&other_dir);
        std::fs::create_dir_all(&other_dir).unwrap();
        let other = app.wb.open_dir(&other_dir).unwrap();
        app.terms.bind_project(
            9001,
            other.id.clone(),
            other.name.clone(),
            other_dir.clone(),
        );
        assert_eq!(app.wb.active_project_id(), Some(other.id.as_str()));
        app.wb.select(Some(app.wb.project_index(&first).unwrap()));
        assert!(
            app.switch_to_session_project(9001),
            "会话属于另一个项目时切过去"
        );
        assert_eq!(app.wb.active_project_id(), Some(other.id.as_str()));
        assert!(
            !app.switch_to_session_project(9001),
            "已经在目标项目就不重复切换"
        );
        assert!(!app.switch_to_session_project(12345), "未知会话不动项目");
        let _ = std::fs::remove_dir_all(&other_dir);
    }

    #[test]
    fn ai_pane_follows_the_active_project() {
        // 当前会话已属于目标项目：不动
        assert_eq!(
            ai_follow(
                Some((3, Some("a"))),
                &[(3, Some("a")), (5, Some("b"))],
                Some("a"),
                None
            ),
            AiFollow::Keep
        );
        // 目标项目有会话、没有记录：挂最新的那个
        assert_eq!(
            ai_follow(
                Some((3, Some("a"))),
                &[(3, Some("a")), (5, Some("b")), (7, Some("b"))],
                Some("b"),
                None
            ),
            AiFollow::Attach(7)
        );
        // 目标项目没有会话，当前会话属于别的项目：摘下来
        assert_eq!(
            ai_follow(Some((3, Some("a"))), &[(3, Some("a"))], Some("b"), None),
            AiFollow::Detach
        );
        // 来源不明的会话（手机创建）保持不动；没有当前会话时也不用摘
        assert_eq!(
            ai_follow(Some((9, None)), &[(9, None)], Some("b"), None),
            AiFollow::Keep
        );
        assert_eq!(
            ai_follow(None, &[(3, Some("a"))], Some("b"), None),
            AiFollow::Keep
        );
        // 没有选中项目（全部关闭）：不动
        assert_eq!(
            ai_follow(Some((3, Some("a"))), &[(3, Some("a"))], None, None),
            AiFollow::Keep
        );
        // 当前是来源不明的会话，但目标项目有自己的会话：切过去
        assert_eq!(
            ai_follow(
                Some((9, None)),
                &[(9, None), (4, Some("b"))],
                Some("b"),
                None
            ),
            AiFollow::Attach(4)
        );
    }

    #[test]
    fn ai_pane_returns_to_the_session_last_viewed_in_the_project() {
        let sessions = [(3, Some("a")), (7, Some("a")), (5, Some("b"))];
        // 项目 a 有两个会话，上次看的是较早的 3：切回时挂 3，不是最新的 7
        assert_eq!(
            ai_follow(Some((5, Some("b"))), &sessions, Some("a"), Some(3)),
            AiFollow::Attach(3)
        );
        // 记录的会话已经没了：退回到最新的
        assert_eq!(
            ai_follow(Some((5, Some("b"))), &sessions, Some("a"), Some(99)),
            AiFollow::Attach(7)
        );
        // 记录的会话属于别的项目（不该发生）：不信它
        assert_eq!(
            ai_follow(Some((3, Some("a"))), &sessions, Some("b"), Some(7)),
            AiFollow::Attach(5)
        );
    }

    /// 别处启动的会话（手机、`rd-host run`）：打开它所在目录的项目时挂上，Shell 仍归底部面板。
    #[test]
    fn opening_a_project_attaches_sessions_started_elsewhere_in_its_folder() {
        let (ctx, mut app) = app_with_a_project("adopt");
        app.start(&ctx);
        let host = app.running.as_ref().unwrap().state.clone();
        let first = app.wb.project_dir().unwrap();
        let other = first.parent().unwrap().join("other");
        std::fs::create_dir_all(other.join(".git")).unwrap();
        let other = other.canonicalize().unwrap();
        let mk = |name: &str| {
            let spec = rd_host::session::SpawnSpec {
                program: "sh".into(),
                args: vec!["-c".into(), "exec cat".into()],
                cwd: Some(other.clone()),
                env: vec![],
                rows: 24,
                cols: 80,
            };
            host.mgr.create(name, spec).unwrap().id
        };
        let (ai, shell) = (mk("claude"), mk("sh"));

        app.wb.open_dir(&other).unwrap();
        app.on_project_switched();
        assert_eq!(app.terms.active_id_in(TermSlot::Ai), Some(ai));
        assert_eq!(app.terms.active_id_in(TermSlot::Shell), Some(shell));

        app.wb
            .select(Some(app.wb.project_index("test-project").unwrap()));
        app.on_project_switched();
        assert_eq!(app.terms.active_id_in(TermSlot::Ai), None);
        app.stop();
    }

    #[test]
    fn reopening_a_closed_project_brings_its_sessions_back() {
        let (ctx, mut app) = app_with_a_project("reopen");
        app.start(&ctx);
        let host = app.running.as_ref().unwrap().state.clone();
        let first = app.wb.project_dir().unwrap();
        let other = first.parent().unwrap().join("other");
        std::fs::create_dir_all(other.join(".git")).unwrap();
        let other = other.canonicalize().unwrap();
        let spec = rd_host::session::SpawnSpec {
            program: "sh".into(),
            args: vec!["-c".into(), "exec cat".into()],
            cwd: Some(other.clone()),
            env: vec![],
            rows: 24,
            cols: 80,
        };
        let ai = host.mgr.create("claude", spec).unwrap().id;
        let old = app.wb.open_dir(&other).unwrap();
        app.on_project_switched();
        assert_eq!(app.terms.active_id_in(TermSlot::Ai), Some(ai));

        app.do_close_project(&old.id);
        let new = app.wb.open_dir(&other).unwrap();
        app.on_project_switched();
        assert_ne!(new.id, old.id);
        assert_eq!(app.terms.active_id_in(TermSlot::Ai), Some(ai));
        app.stop();
    }

    #[test]
    fn closing_a_project_with_running_sessions_asks_before_ending_them() {
        for end in [false, true] {
            let (ctx, mut app) = app_with_a_project(if end { "close-end" } else { "close-keep" });
            app.start(&ctx);
            let host = app.running.as_ref().unwrap().state.clone();
            let spec = rd_host::session::SpawnSpec {
                program: "sh".into(),
                args: vec!["-c".into(), "exec cat".into()],
                cwd: app.wb.project_dir(),
                env: vec![],
                rows: 24,
                cols: 80,
            };
            let ai = host.mgr.create("claude", spec).unwrap().id;
            let running = |id| host.mgr.list().iter().any(|s| s.id == id && s.running);

            app.request_close_project("test-project");
            assert!(matches!(
                app.confirm,
                Some(Confirm::CloseProject {
                    sessions: 1,
                    unsaved: false,
                    ..
                })
            ));
            assert!(
                app.wb.project_index("test-project").is_some(),
                "确认之前不关闭"
            );
            frame(&ctx, &mut app, 1400.0, 900.0);

            app.confirm = None;
            app.finish_close_project("test-project", end);
            assert!(app.wb.project_index("test-project").is_none());
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while end && running(ai) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(running(ai), !end);
            app.stop();
        }
    }

    #[test]
    fn conversations_ended_with_a_project_are_offered_when_it_is_reopened() {
        let (ctx, mut app) = app_with_a_project("resume-offer");
        app.start(&ctx);
        app.resumable_of = |_, s| {
            vec![Resumable {
                tool: "claude".into(),
                session_id: format!("conv-{}", s.id),
                cwd: "/nowhere".into(),
            }]
        };
        let host = app.running.as_ref().unwrap().state.clone();
        let dir = app.wb.project_dir().unwrap();
        let spec = rd_host::session::SpawnSpec {
            program: "sh".into(),
            args: vec!["-c".into(), "exec cat".into()],
            cwd: Some(dir.clone()),
            env: vec![],
            rows: 24,
            cols: 80,
        };
        let ai = host.mgr.create("claude", spec).unwrap().id;
        app.adopt_sessions();

        app.finish_close_project("test-project", true);
        let saved = ended_ai::load(&app.dir);
        assert_eq!(saved.len(), 1, "记录要落盘，重启后还在");
        assert_eq!(saved[0].conversation.session_id, format!("conv-{ai}"));
        frame(&ctx, &mut app, 1400.0, 900.0);
        assert!(app.confirm.is_none(), "项目还关着，不问");

        app.wb.open_dir(&dir).unwrap();
        app.on_project_switched();
        frame(&ctx, &mut app, 1400.0, 900.0);
        assert!(matches!(
            app.confirm,
            Some(Confirm::ResumeAi { count: 1, .. })
        ));

        // 接不回来（目录不存在）时记录保留，并且本次不再反复弹
        let project = saved[0].project.clone();
        app.confirm = None;
        app.resume_ended_ai(&project);
        assert_eq!(ended_ai::load(&app.dir), saved);
        assert!(app.message.as_ref().is_some_and(|(_, error)| *error));
        frame(&ctx, &mut app, 1400.0, 900.0);
        assert!(app.confirm.is_none());

        app.forget_ended_ai(&project);
        assert!(ended_ai::load(&app.dir).is_empty());
        app.stop();
    }

    /// 同一个项目开了两个会话、正在看较早的那个：打开新项目再切回来，AI 栏不能换成另一个会话。
    #[test]
    fn reopening_a_project_keeps_the_session_you_were_viewing() {
        let root = std::env::temp_dir().join(format!("rd-gui-{}-two-sessions", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (a, b) = (root.join("a"), root.join("b"));
        std::fs::create_dir_all(a.join(".git")).unwrap();
        std::fs::create_dir_all(b.join(".git")).unwrap();
        let cfg = root.join("cfg");
        settings::Settings {
            server: "ws://127.0.0.1:9/x".into(),
            projects: vec![SavedProject {
                id: "pa".into(),
                path: a.display().to_string(),
            }],
            auto_start: false,
            ..settings::Settings::default()
        }
        .save(&cfg)
        .unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_dir(&ctx, cfg);
        app.show_host = false;
        for _ in 0..200 {
            frame(&ctx, &mut app, 1400.0, 900.0);
            if app.wb.selected().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        app.start(&ctx);
        let host = app.running.as_ref().unwrap().state.clone();
        let mk = |name: &str| {
            let spec = rd_host::session::SpawnSpec {
                program: "sh".into(),
                args: vec!["-c".into(), "exec cat".into()],
                cwd: None,
                env: vec![],
                rows: 24,
                cols: 80,
            };
            host.mgr.create(name, spec).unwrap().id
        };
        let (older, newer) = (mk("claude"), mk("claude"));
        for id in [older, newer] {
            app.terms
                .bind_project(id, "pa".into(), "a".into(), a.clone());
        }
        app.terms.attach_in(TermSlot::Ai, older, &host);
        assert_eq!(app.terms.active_id_in(TermSlot::Ai), Some(older));

        // 打开没有会话的新项目：AI 栏摘下旧项目的会话
        app.wb.open_dir(&b).unwrap();
        app.on_project_switched();
        assert_eq!(app.terms.active_id_in(TermSlot::Ai), None);

        // 切回原项目：挂回离开前看的那个，而不是项目里最新的
        app.wb.select(Some(app.wb.project_index("pa").unwrap()));
        app.on_project_switched();
        assert_eq!(
            app.terms.active_id_in(TermSlot::Ai),
            Some(older),
            "切回项目后 AI 栏被换成了另一个会话"
        );
        app.stop();
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(all(test, unix))]
#[path = "remote_tests.rs"]
mod remote_tests;
