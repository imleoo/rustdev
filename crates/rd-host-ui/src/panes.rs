//! 桌面界面的面板绘制：文件树、源代码管理、文件与 diff 查看。状态和行为在 `rd_workbench::workbench`。

pub use crate::tree_view::{TreeEdit, TreeEditKind};
use crate::{
    find_bar,
    git_view::{self, GitAction, PushInfo, PushState},
    tree_view::{self, TreeAction},
};
use crate::{
    preview::{self, DocViewMode},
    widgets::{self, TabSpec},
};
use eframe::egui::{self, Color32, RichText};
use rd_workbench::{
    highlight::{segments, Class},
    workbench::{FormatOutcome, PlanState, SaveResult, Side, TabKind, Tone, Workbench},
};
use std::collections::HashMap;

/// 界面自己的状态：提交说明输入框、各种确认对话框、文件内查找替换与文档预览模式。
#[derive(Default)]
pub struct UiState {
    pub commit_msg: String,
    commits_seen: u64,
    /// 有 AI 会话需要处理的项目 id
    pub attention_projects: std::collections::HashSet<String>,
    /// 项目 id → 标签上要显示的 AI 工具名
    pub project_cli: std::collections::HashMap<String, String>,
    /// 源代码管理里的分支列表是否展开
    branches_open: bool,
    confirm: Option<Confirm>,
    /// 保存冲突：(发起时的项目 id, 文件相对路径)。“覆盖 / 重新载入”只对这个文件生效，不是“当前标签”。
    conflict: Option<(Option<String>, String)>,
    /// 提示（内容，是否错误）
    pub msg: Option<(String, bool)>,
    /// 源代码管理里“暂存的更改 / 更改”两组是否折叠
    collapsed: [bool; 2],
    /// 文件内查找与替换
    pub find: find_bar::Find,
    /// 上一帧画出来的编辑框（单栏与分栏视图的 id 不同），查找从它读光标
    pub(crate) editor: Option<egui::Id>,
    /// Markdown / HTML 每个文件记住的视图模式（源码 / 预览 / 分栏）
    doc_views: HashMap<String, DocViewMode>,
    /// 分栏视图里源码占的比例（0 表示还没拖过，用默认 0.5）
    pub split_ratio: f32,
    /// 编辑器自动换行开关
    pub wrap_lines: bool,
    /// Diff 当前选中的改动块序号
    pub diff_hunk: usize,
    /// 从 diff「打开源码」时记录来源（文件、是否暂存、改动块序号），由 App 压入后退栈
    pub nav_push: Option<NavPush>,
    /// 文件树内联编辑草稿：新建文件 / 新建文件夹 / 重命名
    pub tree_edit: Option<TreeEdit>,
    /// 刚打开的草稿输入框要抢焦点（只抢一次）
    pub tree_edit_focus: bool,
    /// 本帧中栏文档预览区域的原生 WebView 请求
    pub preview_req: Option<preview::PreviewRequest>,
    /// 侧栏项目列表请求打开目录 / 关闭项目
    pub open_folder_requested: bool,
    pub close_project_requested: Option<String>,
    /// 要显示给用户的一条提示（由 App 取走，显示成全局 Toast）：（内容，是否错误）
    pub notice: Option<(String, bool)>,
}

/// 一次跳转的来源，供「后退」恢复
pub struct NavPush {
    pub rel: String,
    pub staged: bool,
    pub hunk: usize,
}

impl UiState {
    /// 应用启动时的初始状态：编辑器默认自动换行。
    pub fn new() -> Self {
        Self {
            wrap_lines: true,
            ..Self::default()
        }
    }

    pub fn has_dialog(&self) -> bool {
        self.confirm.is_some() || self.conflict.is_some()
    }

    /// 切换到另一个项目后清掉只属于原项目的瞬态界面状态（不重置用户的编辑偏好）。
    /// 测试用：把“删除文件”确认摆成某个项目发起的样子。
    #[cfg(test)]
    pub(crate) fn arm_delete_confirm(&mut self, rel: &str, pid: Option<&str>) {
        self.confirm = Some(Confirm::DeleteEntry {
            rel: rel.into(),
            name: rel.into(),
            pid: pid.map(str::to_string),
            ident: None,
        });
    }

    #[cfg(test)]
    pub(crate) fn has_conflict(&self) -> bool {
        self.conflict.is_some()
    }

    #[cfg(test)]
    pub(crate) fn has_confirm(&self) -> bool {
        self.confirm.is_some()
    }

    pub fn on_project_switch(&mut self) {
        self.commit_msg.clear();
        self.commits_seen = 0;
        self.confirm = None;
        self.conflict = None;
        self.msg = None;
        self.find.open = false;
        self.doc_views.clear();
        self.diff_hunk = 0;
        self.nav_push = None;
        self.tree_edit = None;
        self.preview_req = None;
    }
}

#[derive(Clone)]
enum Confirm {
    /// 关闭标签：下标只在发起确认的那个项目里有意义，所以带上项目 id
    CloseTab {
        rel: String,
        kind: TabKind,
        pid: Option<String>,
    },
    /// 删除文件树里的文件/文件夹（rel，显示名）；rel 同样只属于发起确认的项目。
    /// `ident` 是打开确认时这个路径上的对象：执行时路径上已经是别的对象（改名走旧的、原位置新建同名的）就拒绝。
    DeleteEntry {
        rel: String,
        name: String,
        pid: Option<String>,
        ident: Option<rd_host::files::EntryId>,
    },
}

impl Confirm {
    /// 这个确认是在哪个项目里发起的；None 表示与项目无关。
    fn owner(&self) -> Option<&Option<String>> {
        match self {
            Confirm::CloseTab { pid, .. } | Confirm::DeleteEntry { pid, .. } => Some(pid),
        }
    }
}

/// 保存当前正在编辑的文件，并把结果交给用户：成功提示、冲突弹出对话框、失败给原因。
/// 工具栏按钮和 ⌘S 快捷键都走这里，不能有一条路径把结果吞掉。
pub fn save_active_edit(wb: &mut Workbench, st: &mut UiState) {
    let target = (
        wb.active_project_id().map(str::to_string),
        wb.active_tab().map(|t| t.rel.clone()).unwrap_or_default(),
    );
    match wb.save_edit(false) {
        SaveResult::Saved => st.msg = Some((wb.t("已保存", "Saved").into(), false)),
        SaveResult::Conflict => st.conflict = Some(target),
        SaveResult::Error(e) => st.msg = Some((e, true)),
        // 远程：结果稍后到，成功和冲突由工作台通知
        SaveResult::Pending => {}
    }
}

/// 编辑框有焦点时消费 ⇧⌥F。macOS 上这个组合同时会打出一个字符，一并丢掉，免得插进正文。
fn consume_format_key(ui: &egui::Ui, editor: Option<egui::Id>) -> bool {
    if !editor.is_some_and(|id| ui.memory(|m| m.has_focus(id))) {
        return false;
    }
    ui.input_mut(|i| {
        let hit = i.consume_key(egui::Modifiers::SHIFT | egui::Modifiers::ALT, egui::Key::F);
        if hit {
            i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
        }
        hit
    })
}

/// 格式化有结果了：提示用户，并把光标挪到格式化后的同一处。
fn show_format_outcome(ctx: &egui::Context, wb: &mut Workbench, st: &mut UiState) {
    let Some(outcome) = wb.take_format_outcome() else {
        return;
    };
    st.msg = Some(match outcome {
        FormatOutcome::Failed(e) => (e, true),
        FormatOutcome::Unchanged => (wb.t("格式无需改动", "Already formatted").into(), false),
        FormatOutcome::Applied { rel, before } => {
            let after = wb
                .active_tab()
                .filter(|t| t.rel == rel)
                .and_then(|t| t.edit.as_ref());
            if let (Some(id), Some(edit)) = (st.editor, after) {
                if let Some((lo, hi)) = char_range_at(ctx, id) {
                    let map = |at| rd_workbench::editing::map_cursor(&before, &edit.text, at);
                    set_char_range(ctx, id, map(lo), map(hi));
                }
            }
            (
                wb.t("已格式化（未保存）", "Formatted (not saved)").into(),
                false,
            )
        }
    });
}

/// 冲突对话框的决定：1 重新载入、2 覆盖、0 取消。对话框开着时活动项目或活动标签被换走，
/// 当前文件就不是发生冲突的那个了，覆盖或重载会落到别的文件上，一律取消并告诉用户。
fn run_conflict_decision(
    wb: &mut Workbench,
    st: &mut UiState,
    target: &(Option<String>, String),
    decision: u8,
) {
    let same = target.0.as_deref() == wb.active_project_id()
        && wb
            .active_tab()
            .is_some_and(|t| t.rel == target.1 && t.kind == TabKind::File);
    st.conflict = None;
    match decision {
        _ if decision != 0 && !same => {
            st.msg = Some((
                wb.t(
                    "当前文件已不是发生冲突的那个，这次操作已取消",
                    "The active file is no longer the conflicting one; the action was cancelled",
                )
                .to_string(),
                true,
            ));
        }
        1 => wb.discard_edit(),
        2 => match wb.save_edit(true) {
            SaveResult::Saved => {
                st.msg = Some((
                    wb.t("已覆盖保存", "Saved (overwrote the disk version)")
                        .into(),
                    false,
                ))
            }
            SaveResult::Conflict => {
                st.msg = Some((
                    wb.t("仍然冲突，请重试", "Still conflicting, try again")
                        .into(),
                    true,
                ))
            }
            SaveResult::Error(e) => st.msg = Some((e, true)),
            SaveResult::Pending => {}
        },
        _ => {}
    }
}

/// 执行用户在确认框里点下的“确认”。确认是在某个项目里发起的，现在的活动项目不是它时（别处把项目关了、
/// 活动项目被换走）下标和相对路径指向的已经是另一个项目的东西，一律不执行，只告诉用户。
fn run_confirmed(wb: &mut Workbench, st: &mut UiState, c: Confirm) {
    if let Some(pid) = c.owner() {
        if pid.as_deref() != wb.active_project_id() {
            st.msg = Some((
                wb.t(
                    "项目已切换，这次操作已取消",
                    "The project changed; the action was cancelled",
                )
                .to_string(),
                true,
            ));
            return;
        }
    }
    match c {
        Confirm::CloseTab { rel, kind, .. } => {
            // 对话框开着的这段时间标签可能已经变了（下标挪位、被关掉）：按标签自己找，找不到就算了
            match wb
                .tabs()
                .iter()
                .position(|t| t.rel == rel && t.kind == kind)
            {
                Some(i) => wb.close_tab(i),
                None => {
                    st.msg = Some((
                        wb.t("这个标签已经不在了", "That tab is already gone")
                            .to_string(),
                        true,
                    ))
                }
            }
        }
        Confirm::DeleteEntry { rel, ident, .. } => {
            // 打开确认时读不到身份（或根本没记）就不删：宁可让用户重新点一次，也不对没确认过的东西动手
            let result = match ident.as_ref() {
                Some(id) => wb.delete_entry(&rel, Some(id)),
                // 远程项目的身份存在工作台里，删除时由它核对
                None if wb.is_remote() => wb.delete_entry(&rel, None),
                None => Err(wb
                    .t(
                        "没能记下要删除的对象，请重新点删除",
                        "Could not record what to delete; click Delete again",
                    )
                    .to_string()),
            };
            if let Err(e) = result {
                st.msg = Some((e, true));
            }
        }
    }
}

static DARK_THEME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 每帧开头由 App 设置当前是不是深色主题；语义色据此取深色或浅色那一套，不用到处传参数。
pub fn set_dark(dark: bool) {
    DARK_THEME.store(dark, std::sync::atomic::Ordering::Relaxed);
}

fn is_dark() -> bool {
    DARK_THEME.load(std::sync::atomic::Ordering::Relaxed)
}

/// 次要文字（说明、占位、行号）：深浅主题各一个，正文对比度都在 4.5:1 以上。
pub fn weak_color() -> Color32 {
    weak_rgb(is_dark())
}

fn weak_rgb(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(148, 163, 184)
    } else {
        Color32::from_rgb(88, 103, 128)
    }
}

/// 警告色（忙、连接中、需要注意）：浅底上用深琥珀色，深底上用亮黄。
pub fn warn_color() -> Color32 {
    warn_rgb(is_dark())
}

fn warn_rgb(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(251, 191, 36)
    } else {
        Color32::from_rgb(180, 83, 9)
    }
}

/// Git 状态与成败的语义色。深色主题沿用原来的亮色；浅色主题用深一档的颜色，在 #F6F8FC 侧栏上对比度 ≥ 4.5:1。
pub(crate) fn tone_color(t: Tone) -> Color32 {
    tone_rgb(t, is_dark())
}

fn tone_rgb(t: Tone, dark: bool) -> Color32 {
    let c = |d: (u8, u8, u8), l: (u8, u8, u8)| {
        let (r, g, b) = if dark { d } else { l };
        Color32::from_rgb(r, g, b)
    };
    match t {
        Tone::Added => c((115, 201, 144), (21, 128, 61)),
        Tone::Deleted => c((220, 90, 70), (185, 28, 28)),
        Tone::Renamed => c((90, 160, 230), (37, 99, 235)),
        Tone::Conflict => c((230, 100, 90), (200, 30, 30)),
        Tone::Modified => c((226, 192, 141), (180, 83, 9)),
    }
}

/// 底部状态栏的配色：跟随明暗主题（浅色主题不再硬配一条深蓝底）。
pub struct StatusPalette {
    pub bg: Color32,
    pub fg: Color32,
    pub muted: Color32,
}

pub fn status_palette(dark: bool) -> StatusPalette {
    if dark {
        StatusPalette {
            bg: Color32::from_rgb(26, 34, 48),
            fg: Color32::from_rgb(197, 208, 227),
            muted: Color32::from_rgb(148, 163, 184),
        }
    } else {
        StatusPalette {
            bg: Color32::from_rgb(237, 241, 247),
            fg: Color32::from_rgb(59, 72, 94),
            muted: Color32::from_rgb(84, 99, 124),
        }
    }
}

/// 语法高亮的颜色：深色与浅色主题各一套（接近 VS Code 的 Dark+ 与 Light+）。
fn class_color(c: Class, dark: bool) -> Option<Color32> {
    let rgb = |d: (u8, u8, u8), l: (u8, u8, u8)| {
        let (r, g, b) = if dark { d } else { l };
        Some(Color32::from_rgb(r, g, b))
    };
    match c {
        Class::Plain | Class::Operator => None,
        Class::Keyword => rgb((86, 156, 214), (100, 69, 184)),
        Class::String => rgb((206, 145, 120), (168, 63, 51)),
        Class::Comment => rgb((106, 153, 85), (82, 119, 103)),
        Class::Number => rgb((181, 206, 168), (9, 134, 88)),
        Class::Constant => rgb((79, 193, 255), (0, 112, 193)),
        Class::Type => rgb((78, 201, 176), (20, 103, 153)),
        Class::Variable => rgb((156, 220, 254), (0, 16, 128)),
        Class::Function => rgb((220, 220, 170), (121, 94, 38)),
        Class::Heading => rgb((86, 156, 214), (100, 69, 184)),
    }
}

/// 超过这个大小的编辑缓冲不逐段着色（每帧重新排版太慢），按纯文本显示。
const MAX_COLORED_EDIT_BYTES: usize = 300_000;

const EDITOR_LINE_SPACING: f32 = 1.4;

/// 把编辑缓冲按每行的高亮段排成带颜色的文字。`text` 与 `runs` 按 `\n` 分行对应；对不上的偏移 `segments` 会忽略。
fn highlight_job(
    text: &str,
    runs: &[Vec<rd_workbench::highlight::Run>],
    font: &egui::FontId,
    dark: bool,
    base: Color32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let fmt = |color: Color32| egui::TextFormat {
        font_id: font.clone(),
        line_height: Some(font.size * EDITOR_LINE_SPACING),
        color,
        ..Default::default()
    };
    if text.len() > MAX_COLORED_EDIT_BYTES {
        job.append(text, 0.0, fmt(base));
        return job;
    }
    let mut lines = text.split('\n').enumerate().peekable();
    while let Some((i, line)) = lines.next() {
        for (class, seg) in segments(line, runs.get(i).map_or(&[][..], |r| r.as_slice())) {
            if !seg.is_empty() {
                job.append(seg, 0.0, fmt(class_color(class, dark).unwrap_or(base)));
            }
        }
        if lines.peek().is_some() {
            job.append("\n", 0.0, fmt(base));
        }
    }
    job
}

/// 活动栏点击动作。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActivityAction {
    None,
    Clone,
    Settings,
}

/// 最左边的图标栏：资源管理器、源代码管理（带改动数角标）、克隆仓库，底部放设置入口。
pub fn activity_bar(
    wb: &Workbench,
    remote: bool,
    side: &mut Side,
    ui: &mut egui::Ui,
) -> ActivityAction {
    let mut act = ActivityAction::None;
    ui.spacing_mut().item_spacing.y = 0.0;
    ui.add_space(4.0);
    if widgets::activity_button(
        ui,
        *side == Side::Files,
        0,
        wb.t("资源管理器", "Explorer"),
        widgets::paint_files_icon,
    )
    .clicked()
    {
        *side = Side::Files;
    }
    if widgets::activity_button(
        ui,
        false,
        0,
        if remote {
            wb.t(
                "克隆仓库到远程宿主机…",
                "Clone repository to the remote host…",
            )
        } else {
            wb.t("克隆仓库到本机…", "Clone repository…")
        },
        widgets::paint_clone_icon,
    )
    .clicked()
    {
        act = ActivityAction::Clone;
    }
    if widgets::activity_button(
        ui,
        *side == Side::Git,
        wb.change_count(),
        wb.t("源代码管理", "Source Control"),
        |p, c, col| widgets::paint_branch_icon(p, c, 20.0, col),
    )
    .clicked()
    {
        *side = Side::Git;
    }
    if ui
        .with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
            widgets::activity_button(
                ui,
                false,
                0,
                wb.t("宿主机与设置", "Host & Settings"),
                widgets::paint_settings,
            )
            .clicked()
        })
        .inner
    {
        act = ActivityAction::Settings;
    }
    act
}

/// 侧栏：资源管理器 / 源代码管理。`tabs_inline`：窄窗口里侧栏单独占满窗口，没有图标栏，就在顶上放文字切换。
pub fn explorer(
    wb: &mut Workbench,
    side: &mut Side,
    st: &mut UiState,
    ui: &mut egui::Ui,
    tabs_inline: bool,
) {
    if tabs_inline {
        ui.horizontal(|ui| {
            let git_label = if wb.change_count() == 0 {
                wb.t("源代码管理", "Source Control").to_string()
            } else {
                format!(
                    "{} {}",
                    wb.t("源代码管理", "Source Control"),
                    wb.change_count()
                )
            };
            ui.selectable_value(side, Side::Files, wb.t("文件", "Files"));
            ui.selectable_value(side, Side::Git, git_label);
        });
        ui.separator();
    }
    // 标题行：左边标题，右边刷新（用 Sides：右边先放，左边占剩下的宽度，只占一行高）
    let title = match *side {
        Side::Files => wb.t("资源管理器", "Explorer"),
        Side::Git => wb.t("源代码管理", "Source Control"),
    };
    let mut refresh = false;
    let mut new_entry: Option<TreeEditKind> = None;
    egui::containers::Sides::new().shrink_left().show(
        ui,
        |ui| {
            ui.add(egui::Label::new(RichText::new(title.to_uppercase()).strong()).truncate());
        },
        |ui| {
            refresh = ui
                .small_button("⟳")
                .on_hover_text(wb.t("刷新", "Refresh"))
                .clicked();
            if *side == Side::Files {
                // VS Code 资源管理器同款：一个 ＋ 菜单，窄面板也放得下
                ui.menu_button("＋", |ui| {
                    if ui.button(wb.t("新建文件", "New File…")).clicked() {
                        new_entry = Some(TreeEditKind::NewFile);
                        ui.close();
                    }
                    if ui.button(wb.t("新建文件夹", "New Folder…")).clicked() {
                        new_entry = Some(TreeEditKind::NewDir);
                        ui.close();
                    }
                })
                .response
                .on_hover_text(wb.t(
                    "在项目根新建文件或文件夹",
                    "New file or folder in project root",
                ));
            }
        },
    );
    if let Some(kind) = new_entry {
        st.tree_edit = Some(TreeEdit {
            kind,
            rel: String::new(),
            draft: String::new(),
            pid: wb.active_project_id().map(str::to_string),
        });
        st.tree_edit_focus = true;
    }
    if refresh {
        match *side {
            Side::Files => wb.rescan(),
            Side::Git => wb.refresh_git(),
        }
    }
    if wb.selected().is_none() {
        return;
    }
    match *side {
        Side::Files => tree(wb, st, ui),
        Side::Git => git_panel(wb, st, ui),
    }
}

/// 分栏视图：左边源码宽 `left_w`（相对宽度）。`split_left_right_at_x` 要的是绝对 x 坐标，
/// 直接传宽度会让左栏被截掉 `avail.left()` 那么多（侧栏在左边时差几百点）。
fn split_view_rects(avail: egui::Rect, left_w: f32) -> (egui::Rect, egui::Rect) {
    avail.split_left_right_at_x(avail.left() + left_w)
}

/// 窗口顶部的标签栏：本机项目在前，远程宿主机在后。点击切换，× 或中键关闭，＋ 打开目录，显示器图标连接远程宿主机。
/// 远程标签激活时，本机项目标签都不显示为激活。
pub fn project_tabs(
    wb: &mut Workbench,
    st: &mut UiState,
    remote: &mut crate::remote_ui::RemoteUi,
    ui: &mut egui::Ui,
) {
    let remote_on = remote.is_active();
    let rows: Vec<(String, String, bool, bool, bool, String)> = wb
        .projects()
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let id = p.id.clone();
            let tip = if p.missing() {
                rd_workbench::tf!(
                    "{}（目录不存在）",
                    "{} (folder not found)",
                    p.source.display()
                )
            } else if p.roots.is_workspace() {
                // 工作区文件可以指向任何目录：打开后要能看到它实际指向哪里
                p.roots
                    .all()
                    .iter()
                    .fold(p.source.display().to_string(), |t, r| {
                        format!("{t}\n  {}: {}", r.name, r.dir.display())
                    })
            } else {
                p.source.display().to_string()
            };
            let tip = match st.project_cli.get(&id) {
                Some(tool) => format!("{tip}\nAI: {tool}"),
                None => tip,
            };
            (
                id.clone(),
                p.name.clone(),
                p.missing(),
                wb.selected() == Some(i) && !remote_on,
                wb.project_has_unsaved(&id),
                tip,
            )
        })
        .collect();
    let mut strip = remote.strip();
    for t in &mut strip {
        if let Some(tool) = &t.cli {
            t.tooltip = format!("{}\nAI: {tool}", t.tooltip);
        }
    }
    let mut specs: Vec<widgets::ProjectTab> = rows
        .iter()
        .map(
            |(id, name, missing, selected, dirty, tip)| widgets::ProjectTab {
                title: name,
                tooltip: tip,
                active: *selected,
                dirty: *dirty,
                missing: *missing,
                remote: false,
                attention: st.attention_projects.contains(id),
                cli: st.project_cli.get(id).map(String::as_str),
            },
        )
        .collect();
    specs.extend(strip.iter().map(|t| widgets::ProjectTab {
        title: &t.title,
        tooltip: &t.tooltip,
        active: t.active,
        dirty: t.dirty,
        missing: false,
        remote: true,
        attention: t.attention,
        cli: t.cli.as_deref(),
    }));
    let out = widgets::project_tabs(
        ui,
        &specs,
        wb.t("打开目录…", "Open Folder…"),
        wb.t("打开目录…", "Open Folder…"),
        wb.t("连接远程宿主机…", "Connect to a remote host…"),
    );
    let local = rows.len();
    if let Some(i) = out.activate {
        if i < local {
            // 从远程切回本机：远程连接留在后台，再选中这个项目
            if remote_on {
                remote.background();
                wb.select(Some(i));
            } else if wb.selected() != Some(i) {
                wb.select(Some(i));
            }
        } else {
            remote.activate(i - local);
        }
    }
    if let Some(i) = out.close {
        if i < local {
            st.close_project_requested = Some(rows[i].0.clone());
        } else {
            remote.close_tab(i - local);
        }
    }
    if out.new {
        st.open_folder_requested = true;
    }
    if out.new_remote {
        remote.open_picker();
    }
}

/// 本机项目的文件树：画法在 [`crate::tree_view`]，这里接到 `Workbench` 上。
fn tree(wb: &mut Workbench, st: &mut UiState, ui: &mut egui::Ui) {
    let active = wb
        .active_tab()
        .filter(|t| t.kind == TabKind::File)
        .map(|t| t.rel.clone());
    let pid = wb.active_project_id().map(str::to_string);
    let root = wb.root_display();
    let rows = wb.tree_rows();
    let folders = wb.roots().filter(|r| r.is_workspace()).cloned();
    let actions = tree_view::show(
        ui,
        "tree",
        &tree_view::Tree {
            rows: &rows,
            selected: active.as_deref(),
            pid: pid.as_deref(),
            root: root.as_deref(),
            folders: folders.as_ref(),
            cjk: wb.cjk(),
            local: !wb.is_remote(),
        },
        &mut st.tree_edit,
        &mut st.tree_edit_focus,
    );
    for a in actions {
        match a {
            TreeAction::Toggle(rel) => wb.toggle_dir(&rel),
            TreeAction::Expand(rel) => wb.expand_dir(&rel),
            TreeAction::Open { rel, pinned: true } => wb.open_file(&rel),
            TreeAction::Open { rel, pinned: false } => wb.open_file_preview(&rel),
            TreeAction::Commit(edit, name) => apply_tree_edit(wb, st, edit, name),
            TreeAction::Reveal(rel) => {
                // `absolute` 是逐段拼的：Windows 的 explorer 不认正斜杠
                let Some(path) = wb.roots().and_then(|r| r.absolute(&rel)) else {
                    continue;
                };
                if let Err(e) = crate::reveal::reveal(&rd_host::simplified_path(path)) {
                    st.notice = Some((format!("{rel}: {e}"), true));
                }
            }
            TreeAction::Delete { rel, name } => {
                st.confirm = Some(Confirm::DeleteEntry {
                    ident: wb.entry_identity(&rel).ok(),
                    rel,
                    name,
                    pid: wb.active_project_id().map(str::to_string),
                });
            }
        }
    }
}

/// 提交树里的名字编辑；失败时保留草稿让用户改，错误走浮条提示。
fn apply_tree_edit(wb: &mut Workbench, st: &mut UiState, edit: TreeEdit, name: String) {
    if edit.pid.as_deref() != wb.active_project_id() {
        // 输入名字时活动项目被换走（点了别的项目标签、手机关了这个项目）：rel 指向的是另一个项目的东西
        st.msg = Some((
            wb.t(
                "项目已切换，这次新建 / 重命名已取消",
                "The project changed; the create / rename was cancelled",
            )
            .to_string(),
            true,
        ));
        return;
    }
    let name = name.trim().to_string();
    if name.is_empty() {
        return; // 空名字等于取消
    }
    let res = match edit.kind {
        TreeEditKind::NewFile => wb.create_file(&edit.rel, &name).map(|rel| {
            wb.open_file(&rel);
        }),
        TreeEditKind::NewDir => wb.create_dir(&edit.rel, &name).map(|rel| {
            wb.expand_dir(&rel);
        }),
        TreeEditKind::Rename => wb.rename_entry(&edit.rel, &name).map(|_| ()),
    };
    if let Err(e) = res {
        st.tree_edit = Some(edit); // 保留草稿，改名重试
        st.msg = Some((e, true));
    }
}

/// 本机项目的源代码管理：画法在 [`crate::git_view`]。
fn git_panel(wb: &mut Workbench, st: &mut UiState, ui: &mut egui::Ui) {
    if wb.commits_made != st.commits_seen {
        st.commits_seen = wb.commits_made;
        st.commit_msg.clear(); // 上一次提交成功了：清空说明
    }
    if wb.roots().is_some_and(|r| r.is_workspace()) {
        let name = wb
            .roots()
            .map(|r| r.primary().name.clone())
            .unwrap_or_default();
        ui.weak(format!(
            "{}{name}",
            wb.t("仅显示第一个文件夹：", "First folder only: ")
        ));
    }
    // 每帧同步：切换项目后新项目的工作区也要知道列表是不是开着
    wb.show_branches(st.branches_open);
    let (staged, unstaged) = wb.change_groups();
    let selected = wb.active_tab().map(|t| {
        let staged = match t.kind {
            TabKind::Diff { staged } => Some(staged),
            TabKind::File => None,
        };
        (t.rel.clone(), staged)
    });
    let all_changes = wb
        .active_tab()
        .is_some_and(|t| t.rel.is_empty() && matches!(t.kind, TabKind::Diff { .. }));
    let actions = git_view::show(
        ui,
        &git_view::Git {
            staged: &staged,
            unstaged: &unstaged,
            error: wb.git_error(),
            // 只有确实不是 Git 仓库（取不到分支、取改动也失败、没有任何改动）才不显示面板；
            // 分支名取不到但改动列表是有的（例如状态还没刷新），照常显示，不能把改动藏起来
            not_a_repo: wb.branch().is_none() && wb.git_error().is_some() && wb.change_count() == 0,
            busy: wb.busy_op(),
            last_op: wb.last_op.as_ref(),
            message: st.msg.as_ref(),
            selected: selected.as_ref().map(|(r, s)| (r.as_str(), *s)),
            all_changes: Some(all_changes),
            cjk: wb.cjk(),
            branches: wb.branches().map(|list| git_view::Branches {
                current: wb.branch(),
                open: st.branches_open,
                list,
            }),
        },
        &mut st.commit_msg,
        &mut st.collapsed,
    );
    for a in actions {
        match a {
            GitAction::Open(c, staged) => wb.open_change(&c, staged),
            GitAction::OpenAll => wb.open_all_diff(),
            GitAction::Stage(p) => {
                wb.git_stage(p);
            }
            GitAction::Unstage(p) => {
                wb.git_unstage(p);
            }
            GitAction::StageAll => {
                wb.git_stage_all();
            }
            GitAction::UnstageAll => {
                wb.git_unstage_all();
            }
            GitAction::Commit => {
                wb.clear_last_op();
                wb.git_commit(st.commit_msg.clone());
            }
            GitAction::Push => {
                wb.clear_last_op();
                wb.request_push_plan();
            }
            GitAction::ClearOp => wb.clear_last_op(),
            GitAction::ToggleBranches => st.branches_open = !st.branches_open,
        }
    }
}

/// 状态栏点击动作。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StatusAction {
    OpenGit,
    OpenHost,
    EnableAgyQuota,
}

/// 底部状态栏：左侧分支、改动数、正在跑的 Git 操作；右侧连接状态、其他挂接数、当前文件行列/编码/语言。
/// 背景色固定，连接变化只以文字和圆点表达，不改变整条背景色。
pub fn status_bar(
    wb: &Workbench,
    ui: &mut egui::Ui,
    link_dot: Color32,
    link_label: &str,
    other_attached: usize,
    quotas: &[crate::quota::ToolQuota],
    agy_bridge: crate::quota::AgyBridge,
) -> Option<StatusAction> {
    ui.spacing_mut().interact_size.y = 22.0;
    let StatusPalette { fg, muted, .. } = status_palette(ui.visuals().dark_mode);
    let small = |t: String, c: Color32| RichText::new(t).small().color(c);
    let (changes, busy) = (wb.change_count(), wb.busy_op().map(str::to_string));
    let mut right: Vec<String> = vec![];
    if let Some(t) = wb.active_tab() {
        if let Some(e) = &t.edit {
            right.push(if e.dirty() {
                wb.t("● 未保存", "● Unsaved").into()
            } else {
                wb.t("编辑中", "Editing").into()
            });
        }
        if t.kind == TabKind::File {
            right.push(if wb.cjk {
                format!("{} 行", t.lines.len())
            } else {
                format!("{} lines", t.lines.len())
            });
            if let Some(eol) = t.eol() {
                right.push(eol.into());
                right.push("UTF-8".into());
            }
            if let Some(l) = rd_workbench::highlight::language_name(&t.rel) {
                right.push(l.into());
            }
        } else {
            right.push("Diff".into());
        }
    }
    let (mut left_act, mut right_act) = (None, None);
    egui::containers::Sides::new().shrink_left().height(22.0).show(
        ui,
        |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if let Some(b) = wb.branch() {
                let (r, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                widgets::paint_branch_icon(&ui.painter_at(r), r.center(), 14.0, fg);
                if ui.add(egui::Label::new(small(b.to_string(), fg)).truncate().sense(egui::Sense::click())).clicked() {
                    left_act = Some(StatusAction::OpenGit);
                }
            }
            if changes > 0 {
                if wb.branch().is_some() {
                    ui.label(small("·".into(), muted));
                }
                let text = if wb.cjk { format!("{changes} 项改动") } else { format!("{changes} changes") };
                if ui.add(egui::Label::new(small(text, fg)).sense(egui::Sense::click())).clicked() {
                    left_act = Some(StatusAction::OpenGit);
                }
            }
            if let Some(b) = &busy {
                ui.add(egui::Spinner::new().size(11.0).color(fg));
                ui.label(small(b.clone(), muted));
            }
            // 各 AI 工具的订阅额度：宽屏逐个展开，窄屏或打开文件导致空间偏紧时折叠为汇总胶囊；悬停看详情
            ui.spacing_mut().item_spacing.x = 10.0;
            let now = crate::quota::now_secs();
            let displays: Vec<_> = quotas
                .iter()
                .filter_map(|q| crate::quota::display(q, now, wb.cjk))
                .collect();
            let compact = ui.ctx().content_rect().width() < 1180.0 && displays.len() > 1;
            if compact {
                let mut peak_fill: Option<f32> = None;
                let mut peak_level: u8 = 0;
                let mut any_stale = false;
                let mut tip_lines = Vec::new();
                for d in &displays {
                    any_stale |= d.stale;
                    let summary = d
                        .segments
                        .iter()
                        .map(|s| format!("{} {}", s.label, s.value))
                        .collect::<Vec<_>>()
                        .join(" · ");
                    tip_lines.push(format!("{}: {summary}", d.name));
                    for s in &d.segments {
                        peak_level = peak_level.max(s.level);
                        if let Some(f) = s.fill {
                            peak_fill = Some(peak_fill.map_or(f, |p| p.max(f)));
                        }
                    }
                }
                let val = peak_fill
                    .map(|f| format!("{}%", (f * 100.0).round() as u32))
                    .unwrap_or_else(|| format!("{}", displays.len()));
                let seg = [widgets::ChipSegment {
                    label: "",
                    value: &val,
                    fill: peak_fill,
                    level: peak_level,
                }];
                widgets::quota_group(
                    ui,
                    wb.t("额度", "Quota"),
                    &seg,
                    muted,
                    muted,
                    fg,
                    any_stale.then(warn_color),
                )
                .on_hover_text(tip_lines.join("\n"));
            } else {
                for d in &displays {
                    let segs: Vec<widgets::ChipSegment> = d
                        .segments
                        .iter()
                        .map(|s| widgets::ChipSegment {
                            label: &s.label,
                            value: &s.value,
                            fill: s.fill,
                            level: s.level,
                        })
                        .collect();
                    widgets::quota_group(
                        ui,
                        &d.name,
                        &segs,
                        muted,
                        muted,
                        fg,
                        d.stale.then(warn_color),
                    )
                    .on_hover_text(&d.tooltip);
                }
            }
            // agy 装了但还没启用额度显示：给一个一键启用的入口
            if agy_bridge == crate::quota::AgyBridge::Disabled {
                let tip = wb.t(
                    "点击启用 agy 额度显示：会修改 agy 的 settings.json 里的 statusLine，agy 运行时把额度写到本机文件（不保存邮箱和项目路径）；可在“设备 → 设置”里关闭并还原。",
                    "Click to show agy quota: edits statusLine in agy's settings.json so agy writes its quota to a local file (no email or paths). Turn off in Device → Settings.",
                );
                let seg = [widgets::ChipSegment { label: "", value: wb.t("点击启用", "enable"), fill: None, level: 0 }];
                if widgets::quota_group(ui, "agy", &seg, muted, muted, fg, None).on_hover_text(tip).interact(egui::Sense::click()).clicked() {
                    left_act = Some(StatusAction::EnableAgyQuota);
                }
            }
        },
        |ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            ui.add_space(6.0);
            // 从右往左放：最右侧是文件信息，左侧是其他挂接数和连接状态
            for t in right.iter().rev() {
                ui.label(small(t.clone(), muted));
            }
            if other_attached > 0 {
                let text = if wb.cjk { format!("其他挂接 {other_attached}") } else { format!("{other_attached} other attached") };
                if ui.add(egui::Label::new(small(text, fg)).sense(egui::Sense::click())).clicked() {
                    right_act = Some(StatusAction::OpenHost);
                }
            }
            let conn = ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new("●").small().color(link_dot));
                ui.add(egui::Label::new(small(link_label.to_string(), fg)).sense(egui::Sense::click()))
            });
            if conn.inner.clicked() {
                right_act = Some(StatusAction::OpenHost);
            }
        },
    );
    left_act.or(right_act)
}

/// 中间：打开的文件与 diff 标签页；文件可以编辑并保存。
pub fn viewer(wb: &mut Workbench, st: &mut UiState, ui: &mut egui::Ui) {
    st.preview_req = None;
    if wb.tabs().is_empty() {
        let mac = cfg!(target_os = "macos");
        ui.vertical_centered(|ui| {
            let space = ui.available_height();
            ui.add_space((space - 120.0).max(0.0) * 0.42);
            ui.label(
                RichText::new(wb.t("尚未打开文件", "No file open"))
                    .size(16.0)
                    .color(ui.visuals().text_color().gamma_multiply(0.8)),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(wb.t(
                    "在资源管理器里选一个文件，或在“源代码管理”里点改动的文件查看差异",
                    "Pick a file in the Explorer, or click a changed file in Source Control to see its diff",
                ))
                .small()
                .color(weak_color()),
            );
            ui.add_space(16.0);
            let shortcuts = [
                (
                    if mac { "⌘P" } else { "Ctrl+P" },
                    wb.t("快速打开 / 命令", "Quick Open / Commands"),
                ),
                (
                    if mac { "⇧⌘F" } else { "Ctrl+Shift+F" },
                    wb.t("搜索项目内容", "Search in Project"),
                ),
                (
                    if mac { "⌃`" } else { "Ctrl+`" },
                    wb.t("切换底部终端", "Toggle Terminal"),
                ),
            ];
            let chip_bg = ui.visuals().faint_bg_color;
            let chip_border = ui.visuals().widgets.noninteractive.bg_stroke;
            for (key, desc) in shortcuts {
                ui.horizontal(|ui| {
                    let row_w = 216.0;
                    let pad = ((ui.available_width() - row_w) * 0.5).max(0.0);
                    ui.add_space(pad);
                    egui::Frame::new()
                        .fill(chip_bg)
                        .stroke(chip_border)
                        .corner_radius(5)
                        .inner_margin(egui::Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.allocate_ui_with_layout(
                                egui::vec2(56.0, 18.0),
                                egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                                |ui| {
                                    ui.label(
                                        RichText::new(key).monospace().small().color(weak_color()),
                                    );
                                },
                            );
                        });
                    ui.add_space(10.0);
                    ui.label(RichText::new(desc).small().color(weak_color()));
                });
                ui.add_space(4.0);
            }
        });
        return;
    }
    // 标签页：激活的有顶部强调线，未保存的显示圆点，关闭按钮悬停时出现
    let titles: Vec<String> = wb
        .tabs()
        .iter()
        .map(|t| {
            if t.preview {
                format!("· {}", t.title())
            } else {
                t.title()
            }
        })
        .collect();
    let specs: Vec<TabSpec> = wb
        .tabs()
        .iter()
        .enumerate()
        .map(|(i, t)| TabSpec {
            title: &titles[i],
            tooltip: &t.rel,
            active: wb.active() == i,
            dirty: t.edit.as_ref().is_some_and(|e| e.dirty()),
        })
        .collect();
    let out = widgets::tabs(ui, &specs);
    if let Some(i) = out.activate {
        if wb.active() == i {
            wb.pin_tab(i);
        } else {
            wb.set_active(i);
        }
    }
    if let Some(i) = out.close {
        if wb.tabs()[i].edit.as_ref().is_some_and(|e| e.dirty()) {
            let (rel, kind) = (wb.tabs()[i].rel.clone(), wb.tabs()[i].kind);
            st.confirm = Some(Confirm::CloseTab {
                rel,
                kind,
                pid: wb.active_project_id().map(str::to_string),
            });
        } else {
            wb.close_tab(i);
        }
    }

    // 可编辑文件打开即进入直接编辑模式（无需先点“编辑”按钮）
    if wb
        .active_tab()
        .is_some_and(|t| t.kind == TabKind::File && t.editable() && t.edit.is_none())
    {
        let _ = wb.begin_edit();
    }

    // ⌘F / Ctrl+F 查找，⌥⌘F / Ctrl+H 连同替换一起打开。带修饰键的先认：consume_key 会忽略多按的 Alt
    let replace_key = if cfg!(target_os = "macos") {
        (
            egui::Modifiers::COMMAND | egui::Modifiers::ALT,
            egui::Key::F,
        )
    } else {
        (egui::Modifiers::COMMAND, egui::Key::H)
    };
    let open_replace = ui.input_mut(|i| i.consume_key(replace_key.0, replace_key.1));
    if open_replace || ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
        let selected = wb.active_tab().and_then(|t| {
            let (lo, hi) = char_range_at(ui.ctx(), st.editor?)?;
            let text = &t.edit.as_ref()?.text;
            Some(text.chars().skip(lo).take(hi - lo).collect::<String>())
        });
        st.find.show_with(selected.as_deref(), open_replace);
    }

    // 面包屑与工具栏：文档视图切换（Markdown/HTML）、Diff 改动块跳转、查找、换行、在 VS Code 中打开、保存
    let save_key = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
    let format_key = consume_format_key(ui, st.editor);
    let mut open_source_at: Option<(String, usize)> = None;
    let mut doc_kind_cur = None;
    let mut view_mode = DocViewMode::Source;

    if let Some(t) = wb.active_tab() {
        let (editing, dirty, changed) = (
            t.edit.is_some(),
            t.edit.as_ref().is_some_and(|e| e.dirty()),
            t.edit.as_ref().is_some_and(|e| e.changed_on_disk),
        );
        let is_diff = matches!(t.kind, TabKind::Diff { .. });
        let rel = t.rel.clone();
        doc_kind_cur = (t.kind == TabKind::File)
            .then(|| preview::doc_kind(&rel))
            .flatten();
        // 纯文本写成的 PDF 能通过 UTF-8 检查，但它仍然只该预览
        let is_binary_media = doc_kind_cur
            .is_some_and(|k| k == preview::DocKind::Pdf || (k.is_media() && !t.editable()));
        let has_view_toggle =
            doc_kind_cur.is_some_and(|k| !is_binary_media && (k.is_media() || t.note.is_none()));
        if let Some(dk) = doc_kind_cur {
            if is_binary_media {
                view_mode = DocViewMode::Preview;
            } else {
                let default_mode = if dk.is_media() {
                    DocViewMode::Preview
                } else {
                    DocViewMode::Source
                };
                view_mode = *st.doc_views.get(&rel).unwrap_or(&default_mode);
            }
        }
        let hunks: Vec<(usize, usize)> = if is_diff {
            t.lines
                .iter()
                .enumerate()
                .filter_map(|(idx, l)| parse_hunk_new_line(l).map(|ln| (idx, ln)))
                .collect()
        } else {
            vec![]
        };

        let (
            mut save,
            mut toggle_find,
            mut toggle_wrap,
            mut next_view,
            mut hunk_delta,
            mut jump_src,
        ) = (save_key && editing, false, false, None, 0i32, false);
        let mut format = format_key && editing;
        let can_format = editing && !is_diff && rd_host::format::supports(&rel);
        let formatting = wb.formatting();
        let l_format = if formatting {
            wb.t("格式化中…", "Formatting…")
        } else {
            wb.t("格式化", "Format")
        };
        let (l_save, l_find, l_wrap, l_src, l_prev, l_split, l_open_src) = (
            wb.t("保存", "Save"),
            wb.t("查找", "Find"),
            wb.t("换行", "Wrap"),
            wb.t("源码", "Source"),
            wb.t("预览", "Preview"),
            wb.t("分栏", "Split"),
            wb.t("打开源码", "Open Source"),
        );
        let wrap_on = st.wrap_lines;
        let find_on = st.find.open;
        let hunk_count = hunks.len();

        egui::containers::Sides::new().shrink_left().show(
            ui,
            |ui| widgets::breadcrumb(ui, &rel),
            |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if editing {
                    save |= ui
                        .add_enabled(dirty, egui::Button::new(RichText::new(l_save).small()))
                        .on_hover_text("Ctrl/Cmd+S")
                        .clicked();
                }
                if can_format {
                    format |= ui
                        .add_enabled(
                            !formatting,
                            egui::Button::new(RichText::new(l_format).small()),
                        )
                        .on_hover_text("Shift+Alt/Option+F")
                        .clicked();
                }
                if editing {
                    if ui
                        .selectable_label(wrap_on, RichText::new(l_wrap).small())
                        .clicked()
                    {
                        toggle_wrap = true;
                    }
                    if ui
                        .selectable_label(find_on, RichText::new(l_find).small())
                        .clicked()
                    {
                        toggle_find = true;
                    }
                }
                if has_view_toggle {
                    if ui
                        .selectable_label(
                            view_mode == DocViewMode::Split,
                            RichText::new(l_split).small(),
                        )
                        .clicked()
                    {
                        next_view = Some(DocViewMode::Split);
                    }
                    if ui
                        .selectable_label(
                            view_mode == DocViewMode::Preview,
                            RichText::new(l_prev).small(),
                        )
                        .clicked()
                    {
                        next_view = Some(DocViewMode::Preview);
                    }
                    if ui
                        .selectable_label(
                            view_mode == DocViewMode::Source,
                            RichText::new(l_src).small(),
                        )
                        .clicked()
                    {
                        next_view = Some(DocViewMode::Source);
                    }
                }
                if is_diff {
                    if ui.small_button(l_open_src).clicked() {
                        jump_src = true;
                    }
                    if hunk_count > 0 {
                        if ui
                            .small_button("↓")
                            .on_hover_text(wb.t("下一处改动块", "Next hunk"))
                            .clicked()
                        {
                            hunk_delta = 1;
                        }
                        if ui
                            .small_button("↑")
                            .on_hover_text(wb.t("上一处改动块", "Prev hunk"))
                            .clicked()
                        {
                            hunk_delta = -1;
                        }
                    }
                }
            },
        );

        if toggle_find {
            if st.find.open {
                st.find.open = false;
            } else {
                st.find.show_with(None, false);
            }
        }
        if toggle_wrap {
            st.wrap_lines = !st.wrap_lines;
        }
        if let Some(m) = next_view {
            st.doc_views.insert(rel.clone(), m);
            view_mode = m;
        }
        if hunk_delta != 0 && !hunks.is_empty() {
            let n = hunks.len() as i32;
            st.diff_hunk = ((st.diff_hunk as i32 + hunk_delta).rem_euclid(n)) as usize;
        }
        if jump_src {
            let ln = hunks
                .get(st.diff_hunk.min(hunks.len().saturating_sub(1)))
                .map(|h| h.1)
                .unwrap_or(1);
            let staged = matches!(
                wb.active_tab().map(|t| t.kind),
                Some(TabKind::Diff { staged: true })
            );
            st.nav_push = Some(NavPush {
                rel: rel.clone(),
                staged,
                hunk: st.diff_hunk,
            });
            open_source_at = Some((rel.clone(), ln));
        }
        if changed {
            ui.add(egui::Label::new(RichText::new(wb.t("⚠ 文件在磁盘上已被改动（可能是 AI 正在写），保存时会提示冲突", "⚠ The file changed on disk (maybe the AI is writing it); saving will report a conflict")).small().color(tone_color(Tone::Modified))).wrap());
        }
        if save {
            save_active_edit(wb, st);
        }
        if format {
            st.msg = None;
            wb.start_format();
        }
    }

    if let Some((rel, ln)) = open_source_at {
        wb.open_file_at(&rel, ln, false);
    }
    show_format_outcome(ui.ctx(), wb, st);
    if let Some((m, err)) = &st.msg {
        ui.add(
            egui::Label::new(RichText::new(m).small().color(if *err {
                tone_color(Tone::Conflict)
            } else {
                tone_color(Tone::Added)
            }))
            .wrap(),
        );
    }

    // 文件内查找替换条
    if st.find.open {
        find_in_editor(wb, st, ui);
    }

    let active = wb.active();
    // 远程项目：图片、PDF 先下载到缓存，预览从缓存读
    if let Some(dk) = doc_kind_cur.filter(|_| wb.is_remote() && view_mode != DocViewMode::Source) {
        let wanted: Vec<String> = wb
            .active_tab()
            .map(|t| {
                if dk == preview::DocKind::Pdf || (dk.is_media() && !t.editable()) {
                    vec![t.rel.clone()]
                } else {
                    let text = t
                        .edit
                        .as_ref()
                        .map(|e| e.text.clone())
                        .unwrap_or_else(|| t.lines.join("\n"));
                    preview::referenced_assets(&t.rel, &text)
                }
            })
            .unwrap_or_default();
        for rel in wanted {
            wb.want_asset(&rel);
        }
    }
    let (project_dir, doc_rel) = wb.preview_doc(wb.active_tab().map_or("", |t| t.rel.as_str()));
    let assets = wb.asset_version();
    let cjk = wb.cjk;
    let wrap_lines = st.wrap_lines;

    // 文档预览 / 分栏模式（Markdown & HTML）：中栏宽度 < 640 时分栏自动退化为预览单视图
    if let Some(dk) = doc_kind_cur {
        let effective_mode = if view_mode == DocViewMode::Split && ui.available_width() < 640.0 {
            DocViewMode::Preview
        } else {
            view_mode
        };
        if effective_mode == DocViewMode::Preview {
            let buf = wb
                .active_tab()
                .map(|t| {
                    t.edit
                        .as_ref()
                        .map(|e| e.text.clone())
                        .unwrap_or_else(|| t.lines.join("\n"))
                })
                .unwrap_or_default();
            let mut req = preview::reserve_pane(ui, dk, &buf, project_dir, &doc_rel, cjk);
            req.assets = assets;
            st.preview_req = Some(req);
            return;
        }
        if effective_mode == DocViewMode::Split {
            let (dark, base) = (ui.visuals().dark_mode, ui.visuals().text_color());
            let font = egui::TextStyle::Monospace.resolve(ui.style());
            let rel = wb.active_tab().map(|t| t.rel.clone()).unwrap_or_default();
            let restore = wb.active_tab_mut().and_then(|t| t.restore_view.take());
            let avail = ui.available_rect_before_wrap();
            let total_w = avail.width();
            let ratio = if st.split_ratio > 0.01 {
                st.split_ratio
            } else {
                0.5
            };
            let left_w = (ratio * total_w).clamp(160.0, (total_w - 160.0).max(160.0));
            let (left_rect, right_rect) = split_view_rects(avail, left_w);
            let mut pinned = false;
            let mut view = None;
            // 左：源码
            if let Some(edit) = wb.active_tab_mut().and_then(|t| t.edit.as_mut()) {
                let mut left_ui = ui.new_child(egui::UiBuilder::new().max_rect(left_rect));
                let (changed, cursor, scroll) = code_editor_with_gutter(
                    &mut left_ui,
                    edit,
                    {
                        let id = egui::Id::unique(("edit_split", rel.as_str()));
                        st.editor = Some(id);
                        id
                    },
                    &font,
                    dark,
                    base,
                    wrap_lines,
                    None,
                    restore,
                    st.find.marks(),
                );
                if changed {
                    pinned = true;
                }
                view = Some((cursor, scroll));
            }
            // 中：可拖动的分隔条；窗口变宽回来后按记住的比例恢复分栏
            let sep_rect = egui::Rect::from_min_max(
                egui::pos2(right_rect.left() - 5.0, avail.top()),
                egui::pos2(right_rect.left() + 5.0, avail.bottom()),
            );
            let sep = ui.allocate_rect(sep_rect, egui::Sense::drag());
            if sep.dragged() {
                if let Some(p) = sep.interact_pointer_pos() {
                    st.split_ratio = ((p.x - avail.left()) / total_w).clamp(0.15, 0.85);
                }
            }
            if sep.hovered() || sep.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            let sep_color = if dark {
                Color32::from_rgb(46, 50, 58)
            } else {
                Color32::from_rgb(218, 222, 228)
            };
            ui.painter().line_segment(
                [
                    egui::pos2(right_rect.left(), avail.top()),
                    egui::pos2(right_rect.left(), avail.bottom()),
                ],
                egui::Stroke::new(1.0, sep_color),
            );
            // 右：实时预览
            let buf = wb
                .active_tab()
                .and_then(|t| t.edit.as_ref())
                .map(|e| e.text.clone())
                .unwrap_or_default();
            let mut right_ui = ui.new_child(egui::UiBuilder::new().max_rect(right_rect));
            let mut req =
                preview::reserve_pane(&mut right_ui, dk, &buf, project_dir.clone(), &doc_rel, cjk);
            req.assets = assets;
            let req = Some(req);
            if let Some((cursor, scroll)) = view {
                wb.note_view(&rel, cursor, scroll);
            }
            st.preview_req = req;
            if pinned {
                wb.pin_tab(active);
            }
            return;
        }
    }

    // 编辑中：带左侧 VS Code 风格行号槽的多行代码编辑器，按语法实时着色
    let (dark, base) = (ui.visuals().dark_mode, ui.visuals().text_color());
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let mut pinned = false;
    if let Some(tab) = wb.active_tab_mut() {
        let goto = tab.goto_line.take();
        let rel = tab.rel.clone();
        let restore = tab.restore_view.take();
        if let Some(edit) = tab.edit.as_mut() {
            let (changed, cursor, scroll) = code_editor_with_gutter(
                ui,
                edit,
                {
                    let id = egui::Id::unique(("edit", rel.as_str()));
                    st.editor = Some(id);
                    id
                },
                &font,
                dark,
                base,
                wrap_lines,
                goto,
                restore,
                st.find.marks(),
            );
            if changed {
                pinned = true;
            }
            if pinned {
                wb.pin_tab(active);
            }
            wb.note_view(&rel, cursor, scroll);
            return;
        }
    }
    let Some(tab) = wb.active_tab() else { return };
    if let Some(n) = &tab.note {
        ui.label(RichText::new(n).small().color(tone_color(Tone::Modified)));
    }
    let is_diff = matches!(tab.kind, TabKind::Diff { .. });
    lines_view(ui, ("view", active), &tab.lines, &tab.hl, is_diff);
}

fn find_in_editor(wb: &mut Workbench, st: &mut UiState, ui: &mut egui::Ui) {
    let (cjk, active) = (wb.cjk, wb.active());
    let Some(id) = st.editor else { return };
    let Some(edit) = wb.active_tab().and_then(|t| t.edit.as_ref()) else {
        return;
    };
    let cursor = char_range_at(ui.ctx(), id).map_or(0, |(lo, _)| {
        edit.text
            .char_indices()
            .nth(lo)
            .map_or(edit.text.len(), |(i, _)| i)
    });
    match st.find.show(ui, &edit.text, cursor, cjk) {
        Some(find_bar::FindAction::Close(current)) => {
            // 关掉后回到编辑器，停在刚才看的那一处
            if let Some(m) = current {
                let lo = edit.text[..m.start].chars().count();
                let hi = lo + edit.text[m].chars().count();
                set_char_range(ui.ctx(), id, lo, hi);
            }
            ui.memory_mut(|m| m.request_focus(id));
        }
        Some(find_bar::FindAction::Replace(ranges, with)) => {
            let Some(edit) = wb.active_tab_mut().and_then(|t| t.edit.as_mut()) else {
                return;
            };
            let resume_at = ranges.first().map_or(0, |r| r.start + with.len());
            let replaced = edit.replace_ranges(&ranges, &with);
            edit.live
                .on_change(edit.text.split('\n').map(str::to_string).collect());
            st.find.after_replace(&edit.text, resume_at);
            st.notice = Some((
                if cjk {
                    format!("已替换 {replaced} 处（⌘Z 可撤销）")
                } else {
                    format!("Replaced {replaced} (⌘Z to undo)")
                },
                false,
            ));
            wb.pin_tab(active);
        }
        None => {}
    }
}

/// 只读的逐行代码 / diff 视图：行号 + 语法着色；diff 按 `+` `-` `@@` 上底色。本机标签与远程宿主机共用。
pub fn lines_view(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    lines: &[String],
    hl: &[Vec<rd_workbench::highlight::Run>],
    is_diff: bool,
) {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let row_h = ui.text_style_height(&egui::TextStyle::Monospace);
    let digits = lines.len().to_string().len().max(3);
    let (dark, base) = (ui.visuals().dark_mode, ui.visuals().text_color());
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::both()
        .auto_shrink(false)
        .id_salt(id_salt)
        .show_rows(ui, row_h, lines.len(), |ui, range| {
            for i in range {
                let line = lines[i].as_str();
                let runs = hl.get(i).map_or(&[][..], |r| r.as_slice());
                let mut job = egui::text::LayoutJob::default();
                job.wrap.max_width = f32::INFINITY;
                let mut put = |text: &str, color: Color32, bg: Color32| {
                    job.append(
                        text,
                        0.0,
                        egui::TextFormat {
                            font_id: font.clone(),
                            color,
                            background: bg,
                            ..Default::default()
                        },
                    );
                };
                if is_diff {
                    let meta = line.starts_with("+++")
                        || line.starts_with("---")
                        || line.starts_with("diff ")
                        || line.starts_with("index ");
                    if meta {
                        put(line, weak_color(), Color32::TRANSPARENT);
                    } else if line.starts_with("@@") {
                        let hunk =
                            crate::theme::Palette::for_mode(ui.visuals().dark_mode).selection_fg;
                        put(line, hunk, Color32::TRANSPARENT);
                    } else {
                        let (mark_color, bg) = if line.starts_with('+') {
                            (
                                tone_color(Tone::Added),
                                Color32::from_rgba_unmultiplied(60, 160, 90, 28),
                            )
                        } else if line.starts_with('-') {
                            (
                                tone_color(Tone::Conflict),
                                Color32::from_rgba_unmultiplied(220, 80, 70, 28),
                            )
                        } else {
                            (base, Color32::TRANSPARENT)
                        };
                        let (mark, body) =
                            line.split_at(line.chars().next().map_or(0, char::len_utf8));
                        put(mark, mark_color, bg);
                        // 高亮段的偏移是相对整行的，第一列已经单独画了
                        for (class, text) in
                            segments(line, runs).into_iter().filter_map(|(c, t)| {
                                let start = t.as_ptr() as usize - line.as_ptr() as usize;
                                (start >= mark.len()).then_some((c, t)).or_else(|| {
                                    (start + t.len() > mark.len())
                                        .then(|| (c, &body[..(start + t.len() - mark.len())]))
                                })
                            })
                        {
                            put(text, class_color(class, dark).unwrap_or(base), bg);
                        }
                    }
                } else {
                    put(
                        &format!("{:>w$}  ", i + 1, w = digits),
                        weak_color(),
                        Color32::TRANSPARENT,
                    );
                    for (class, text) in segments(line, runs) {
                        put(
                            text,
                            class_color(class, dark).unwrap_or(base),
                            Color32::TRANSPARENT,
                        );
                    }
                }
                ui.add(egui::Label::new(job).wrap_mode(egui::TextWrapMode::Extend));
            }
        });
}

/// 编辑框 `id` 有焦点时，按 VS Code 的方式处理 Tab / Shift+Tab / 回车并改写 `text` 与光标，返回是否改了。
/// 必须在该 `TextEdit` 显示之前调用才能抢先消费按键；输入法组合期间不拦截，免得 Enter 确认候选词时多出一个换行。
fn apply_indent_keys(ui: &egui::Ui, id: egui::Id, text: &mut String) -> bool {
    if !ui.memory(|m| m.has_focus(id))
        || ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))))
    {
        return false;
    }
    let (shift_tab, tab, enter) = ui.input_mut(|i| {
        (
            i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab),
            i.consume_key(egui::Modifiers::NONE, egui::Key::Tab),
            i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
        )
    });
    if !(shift_tab || tab || enter) {
        return false;
    }
    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    let (lo, hi) = char_range_at(ui.ctx(), id).unwrap_or_else(|| {
        let n = text.chars().count();
        (n, n)
    });
    let unit = rd_workbench::editing::indent_unit(text);
    let res = if enter {
        rd_workbench::editing::enter_key(text, &unit, lo, hi)
    } else {
        rd_workbench::editing::tab_key(text, &unit, lo, hi, shift_tab)
    };
    *text = res.text;
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(res.start),
            egui::text::CCursor::new(res.end),
        )));
    state.store(ui.ctx(), id);
    true
}

/// 取 `id` 对应编辑框的光标区间（字符下标，已排序）；没有焦点记录时返回 `None`。
fn char_range_at(ctx: &egui::Context, id: egui::Id) -> Option<(usize, usize)> {
    let state = egui::TextEdit::load_state(ctx, id)?;
    state.cursor.char_range().map(|r| {
        let [a, b] = r.sorted_cursors();
        (usize::from(a.index), usize::from(b.index))
    })
}

fn set_char_range(ctx: &egui::Context, id: egui::Id, lo: usize, hi: usize) {
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(lo),
            egui::text::CCursor::new(hi),
        )));
    state.store(ctx, id);
}

/// 编辑框 `id` 有焦点时消费 ⌘Z / ⇧⌘Z / ⌘Y（Windows 的 Ctrl 同理）：执行撤销/重做并恢复当时的光标。
/// 必须在该 `TextEdit` 显示之前调用，抢在 egui 内建撤销之前消费按键；输入法组合期间不拦截。
fn apply_undo_keys(
    ui: &egui::Ui,
    id: egui::Id,
    edit: &mut rd_workbench::workbench::EditState,
) -> bool {
    if !ui.memory(|m| m.has_focus(id))
        || ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))))
    {
        return false;
    }
    let (redo, undo) = ui.input_mut(|i| {
        (
            i.consume_key(
                egui::Modifiers::SHIFT | egui::Modifiers::COMMAND,
                egui::Key::Z,
            ) || i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y),
            i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z),
        )
    });
    if !(undo || redo) {
        return false;
    }
    let cursor = char_range_at(ui.ctx(), id);
    let at = if undo {
        edit.undo(cursor)
    } else {
        edit.redo(cursor)
    };
    if let Some((_, Some((lo, hi)))) = at {
        set_char_range(ui.ctx(), id, lo, hi);
    }
    true
}

/// 带左侧 VS Code 风格行号槽（Gutter）的代码编辑器。
/// 使用 `TextEditOutput.galley.rows` 的真实行 y 坐标绘制行号，自动换行时也严丝合缝，并高亮当前光标行号。
/// `view_id` 按文件身份生成（光标与滚动跟随文件而不是标签序号）；`restore_view` 是切换项目后要恢复的阅读位置，用一次就丢弃。
/// 返回（内容是否变化，当前光标区间，纵向滚动偏移）供调用方回报阅读位置。
#[allow(clippy::too_many_arguments)]
pub(crate) fn code_editor_with_gutter(
    ui: &mut egui::Ui,
    edit: &mut rd_workbench::workbench::EditState,
    view_id: egui::Id,
    font: &egui::FontId,
    dark: bool,
    base: Color32,
    wrap_lines: bool,
    goto_line: Option<usize>,
    restore_view: Option<(Option<(usize, usize)>, f32)>,
    marks: Option<find_bar::Marks>,
) -> (bool, Option<(usize, usize)>, f32) {
    let runs = edit.live.runs();
    let row_h = font.size * EDITOR_LINE_SPACING;
    let digit_w = ui.fonts_mut(|f| f.glyph_width(font, '8')).max(7.0);
    let total_lines = edit.text.bytes().filter(|&b| b == b'\n').count() + 1;
    let digits = total_lines.to_string().len().max(3);
    let gutter_w = (digits as f32) * digit_w + 20.0;

    let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap: f32| {
        let mut job = highlight_job(text.as_str(), &runs, font, dark, base);
        if let Some(m) = &marks {
            m.paint(&mut job, dark);
        }
        if wrap_lines {
            job.wrap.max_width = wrap;
        }
        ui.fonts_mut(|f| f.layout_job(job))
    };

    let before_text = edit.text.clone();
    let mut before_cursor = None;
    let mut sa = egui::ScrollArea::both().auto_shrink(false).id_salt(view_id);
    if let Some(ln) = goto_line {
        sa = sa.vertical_scroll_offset((ln.saturating_sub(3) as f32) * row_h);
    } else if let Some((_, y)) = restore_view {
        sa = sa.vertical_scroll_offset(y);
    }

    let sa_out = sa.show(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            // 先按最小高度占位行号槽，待 TextEdit 排版完后用真实行坐标把行号画进去
            let (gutter_stub, _) =
                ui.allocate_exact_size(egui::vec2(gutter_w, row_h), egui::Sense::hover());
            ui.add_space(6.0);

            // Tab / Shift+Tab / 回车按 VS Code 的方式缩进，⌘Z / ⇧⌘Z / ⌘Y 撤销重做。必须在 TextEdit 之前消费按键；
            // 输入法组合期间不拦截，免得 Enter 确认候选词时又多出一个换行。
            let te_id = view_id;
            // 切换项目后恢复阅读位置：先还原光标再显示编辑框
            if let Some((Some((lo, hi)), _)) = restore_view {
                set_char_range(ui.ctx(), te_id, lo, hi);
            }
            before_cursor = char_range_at(ui.ctx(), te_id);
            let undo_edit = apply_undo_keys(ui, te_id, edit);
            let key_edit = apply_indent_keys(ui, te_id, &mut edit.text);

            let output = egui::TextEdit::multiline(&mut edit.text)
                .id(te_id)
                .font(egui::TextStyle::Monospace)
                .code_editor()
                .frame(egui::Frame::NONE)
                .lock_focus(true)
                .layouter(&mut layouter)
                .desired_width(f32::INFINITY)
                .desired_rows(30)
                .show(ui);

            if let Some(m) = marks.as_ref().filter(|m| m.reveal) {
                if let Some(at) = m.current_char(&edit.text) {
                    let rect = output
                        .galley
                        .pos_from_cursor(egui::text::CCursor::new(at))
                        .translate(output.galley_pos.to_vec2());
                    ui.scroll_to_rect(rect, Some(egui::Align::Center));
                }
            }

            // 计算当前光标所在的 1-based 逻辑行号（用于高亮当前行号）
            let active_line = output.cursor_range.map(|cr| {
                let char_idx: usize = cr.primary.index.into();
                edit.text
                    .chars()
                    .take(char_idx)
                    .filter(|&c| c == '\n')
                    .count()
                    + 1
            });

            let full_h = output.response.rect.height().max(ui.clip_rect().height());
            let gutter_rect =
                egui::Rect::from_min_size(gutter_stub.min, egui::vec2(gutter_w, full_h));
            let painter = ui.painter();
            let gutter_bg = if dark {
                Color32::from_rgb(24, 26, 31)
            } else {
                Color32::from_rgb(246, 248, 250)
            };
            let sep_color = if dark {
                Color32::from_rgb(46, 50, 58)
            } else {
                Color32::from_rgb(218, 222, 228)
            };
            let num_color = if dark {
                Color32::from_rgb(115, 124, 138)
            } else {
                Color32::from_rgb(135, 144, 156)
            };
            let active_color = if dark {
                Color32::from_rgb(232, 236, 244)
            } else {
                Color32::from_rgb(31, 35, 40)
            };

            painter.rect_filled(gutter_rect, 0.0, gutter_bg);
            painter.line_segment(
                [
                    egui::pos2(gutter_rect.right() - 0.5, gutter_rect.top()),
                    egui::pos2(gutter_rect.right() - 0.5, gutter_rect.bottom()),
                ],
                egui::Stroke::new(1.0, sep_color),
            );

            // 按 galley 真实排版行绘制逻辑行号（视口外裁剪，自动换行续行不重复编号）
            let clip = ui.clip_rect();
            let mut line_no: usize = 1;
            let mut is_logical_start = true;
            for placed in &output.galley.rows {
                if is_logical_start {
                    let y = output.galley_pos.y + placed.pos.y;
                    if y + placed.row.size.y >= clip.top() - row_h && y <= clip.bottom() + row_h {
                        let col = if active_line == Some(line_no) {
                            active_color
                        } else {
                            num_color
                        };
                        painter.text(
                            egui::pos2(gutter_rect.right() - 8.0, y + placed.row.size.y / 2.0),
                            egui::Align2::RIGHT_CENTER,
                            line_no.to_string(),
                            font.clone(),
                            col,
                        );
                    }
                    line_no += 1;
                }
                is_logical_start = placed.ends_with_newline;
            }

            let cursor = char_range_at(ui.ctx(), te_id);
            (undo_edit, key_edit, output.response.changed(), cursor)
        })
        .inner
    });
    let (undo_edit, key_edit, text_changed, cursor) = sa_out.inner;
    let scroll = sa_out.state.clamped_offset().y;

    // 记录撤销：撤销/重做本身不进栈（undo/redo 已各自交换栈）；普通改动按单字符插入或删除合并连续打字
    if undo_edit {
    } else if text_changed || key_edit {
        let delta = before_text.chars().count() as isize - edit.text.chars().count() as isize;
        edit.record(before_text, before_cursor, delta.abs() == 1 && !key_edit);
    }

    if undo_edit || text_changed || key_edit {
        edit.live
            .on_change(edit.text.split('\n').map(str::to_string).collect());
    }
    (undo_edit || text_changed || key_edit, cursor, scroll)
}

/// 解析 unified diff 的改动块头 `@@ -old,n +new,m @@`，提取新文件起始行号。
fn parse_hunk_new_line(line: &str) -> Option<usize> {
    if !line.starts_with("@@") {
        return None;
    }
    let plus = line.split_whitespace().find(|p| p.starts_with('+'))?;
    let num = plus.trim_start_matches('+').split(',').next()?;
    num.parse::<usize>().ok().filter(|&n| n > 0)
}

/// 推送确认、编辑冲突、丢弃修改的对话框。
pub fn dialogs(wb: &mut Workbench, ctx: &egui::Context, st: &mut UiState) {
    let state = match wb.push_plan() {
        PlanState::Idle => None,
        PlanState::Loading => Some(PushState::Loading),
        PlanState::Failed(e) => Some(PushState::Failed(e)),
        PlanState::Ready(p) => Some(PushState::Ready(PushInfo {
            branch: &p.branch,
            remote: &p.remote,
            remote_branch: &p.remote_branch,
            url: &p.url,
            ahead: p.ahead,
            new_upstream: p.new_upstream,
            commits: &p.commits,
        })),
    };
    match state.and_then(|s| git_view::push_dialog(ctx, &s, wb.cjk())) {
        Some(true) => {
            wb.confirm_push();
        }
        Some(false) => wb.dismiss_push_plan(),
        None => {}
    }

    // 远程保存撞上冲突：应答是后来才到的
    if let Some(rel) = wb.take_remote_conflict() {
        st.conflict = Some((wb.active_project_id().map(str::to_string), rel));
    }

    // 保存时文件在磁盘上已被改动
    if let Some(target) = st.conflict.clone() {
        let mut decision = None;
        widgets::dialog(
            ctx,
            "file_conflict",
            wb.t("文件已被改动", "File changed on disk"),
            460.0,
            |ui| {
                ui.label(wb.t("打开之后这个文件在磁盘上又变了（可能是 AI 在写）。覆盖会丢掉磁盘上的新内容；重新载入会丢掉你的修改。", "The file changed on disk since you opened it (maybe the AI wrote it). Overwriting loses the new disk content; reloading loses your edits."));
                widgets::dialog_actions(ui, |ui| {
                    if widgets::danger_button(ui, wb.t("覆盖", "Overwrite")).clicked() {
                        decision = Some(2);
                    }
                    if widgets::secondary_button(
                        ui,
                        wb.t("放弃我的修改，重新载入", "Discard mine, reload"),
                    )
                    .clicked()
                    {
                        decision = Some(1);
                    }
                    if widgets::secondary_button(ui, wb.t("取消", "Cancel")).clicked() {
                        decision = Some(0);
                    }
                });
            },
        );
        if decision.is_none() && widgets::escape_pressed(ctx) {
            decision = Some(0);
        }
        if let Some(d) = decision {
            run_conflict_decision(wb, st, &target, d);
        }
    }

    // 丢弃未保存的修改 / 删除文件树条目
    if let Some(c) = st.confirm.clone() {
        let (title, body, action_label) = match &c {
            Confirm::CloseTab { .. } => (
                wb.t("放弃未保存的修改？", "Discard unsaved changes?"),
                String::new(),
                wb.t("放弃修改", "Discard"),
            ),
            Confirm::DeleteEntry { name, .. } => (
                wb.t("删除？", "Delete?"),
                tree_view::delete_body(name, wb.cjk()),
                wb.t("删除", "Delete"),
            ),
        };
        let mut decision = None;
        widgets::dialog(ctx, "confirm_discard", title, 400.0, |ui| {
            if !body.is_empty() {
                ui.label(&body);
            }
            widgets::dialog_actions(ui, |ui| {
                if widgets::danger_button(ui, action_label).clicked() {
                    decision = Some(true);
                }
                if widgets::secondary_button(ui, wb.t("取消", "Cancel")).clicked() {
                    decision = Some(false);
                }
            });
        });
        if decision.is_none() && widgets::escape_pressed(ctx) {
            decision = Some(false);
        }
        match decision {
            Some(true) => {
                run_confirmed(wb, st, c);
                st.confirm = None;
            }
            Some(false) => st.confirm = None,
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rd_workbench::highlight::highlight;

    /// 无头跑一帧：单个多行编辑框，先走 `apply_indent_keys` 再显示 `TextEdit`，与真实编辑器的顺序一致。
    fn editor_frame(ctx: &egui::Context, text: &mut String, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 400.0),
            )),
            events,
            ..Default::default()
        };
        let id = egui::Id::NULL.with("test_editor");
        let mut out = ctx.run_ui(input, |ui| {
            apply_indent_keys(ui, id, text);
            egui::TextEdit::multiline(text)
                .id(id)
                .code_editor()
                .lock_focus(true)
                .desired_width(f32::INFINITY)
                .show(ui);
        });
        out.textures_delta.clear();
    }

    fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// 点一下编辑框右侧空白处，让光标落在第一行末尾并拿到焦点。
    fn click_end_of_first_line(ctx: &egui::Context, text: &mut String) {
        editor_frame(ctx, text, vec![]); // 先排一帧：egui 用上一帧的控件矩形判断点击落在谁身上
        let pos = egui::pos2(300.0, 10.0);
        let m = egui::Modifiers::NONE;
        let ev = vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: m,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: m,
            },
        ];
        editor_frame(ctx, text, ev);
        editor_frame(ctx, text, vec![]);
    }

    #[test]
    fn editor_keys_indent_like_vs_code_when_focused() {
        let ctx = egui::Context::default();
        let mut text = String::from("fn a() {");
        click_end_of_first_line(&ctx, &mut text);
        editor_frame(
            &ctx,
            &mut text,
            vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
        );
        assert_eq!(text, "fn a() {\n    ", "回车沿用缩进并在花括号后多缩一级");
        editor_frame(&ctx, &mut text, vec![egui::Event::Text("x".into())]);
        assert_eq!(
            text, "fn a() {\n    x",
            "按键拦截后光标位置正确，接着输入落在缩进之后"
        );
        editor_frame(
            &ctx,
            &mut text,
            vec![key(egui::Key::Tab, egui::Modifiers::SHIFT)],
        );
        assert_eq!(text, "fn a() {\nx", "Shift+Tab 反缩进");
        editor_frame(
            &ctx,
            &mut text,
            vec![key(egui::Key::Tab, egui::Modifiers::NONE)],
        );
        assert_eq!(
            text, "fn a() {\nx   ",
            "光标在 x 之后（第 1 列）：补 3 个空格到下一个缩进位，不插入制表符，也不缩进整行"
        );
    }

    #[test]
    fn editor_keys_are_left_alone_without_focus_and_ime_commit_passes_through() {
        let ctx = egui::Context::default();
        let mut text = String::from("abc");
        editor_frame(
            &ctx,
            &mut text,
            vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
        );
        assert_eq!(text, "abc", "没有焦点时不处理按键");
        click_end_of_first_line(&ctx, &mut text);
        editor_frame(
            &ctx,
            &mut text,
            vec![egui::Event::Ime(egui::ImeEvent::Commit("好".into()))],
        );
        assert_eq!(text, "abc好", "输入法提交的文字原样进入，不经过缩进逻辑");
    }

    /// 带 git 仓库、很长的项目名、很长的分支名和文件名的工作台，用来检验面板内容不会超出宽度。
    fn workbench_with_long_names(tag: &str) -> rd_workbench::workbench::Workbench {
        use rd_workbench::workbench::Workbench;
        let root = std::env::temp_dir().join(format!("rd-pane-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("a-really-quite-long-project-directory-name-for-testing");
        std::fs::create_dir_all(repo.join("some/deeply/nested/directory/with/long/names")).unwrap();
        let git = |args: &[&str]| {
            assert!(std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .env(
                    "GIT_CONFIG_GLOBAL",
                    if cfg!(windows) { "NUL" } else { "/dev/null" }
                )
                .status()
                .unwrap()
                .success())
        };
        git(&[
            "init",
            "-q",
            "-b",
            "feature/a-very-long-branch-name-that-keeps-going-and-going",
        ]);
        std::fs::write(repo.join("some/deeply/nested/directory/with/long/names/an-extremely-long-file-name-for-layout-testing.rs"), "x").unwrap();
        std::fs::write(repo.join("短.md"), "x").unwrap();
        let mut wb = Workbench::with_dirs(vec![repo.clone()], true, std::sync::Arc::new(|| {}));
        for _ in 0..400 {
            wb.tick();
            if wb.selected().is_some() && wb.change_count() >= 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(wb.change_count() >= 2, "没有读到 git 改动");
        wb
    }

    /// 确认是在项目 A 里发起的，到点“确认”时活动项目已经是 B：相对路径、标签下标指向的是 B 的东西，不能执行。
    #[test]
    fn a_confirmation_raised_in_one_project_never_acts_on_another() {
        let root = std::env::temp_dir().join(format!("rd-confirm-owner-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (a, b) = (root.join("a"), root.join("b"));
        for d in [&a, &b] {
            std::fs::create_dir_all(d.join(".git")).unwrap();
            std::fs::write(d.join("keep.txt"), "x").unwrap();
        }
        let mut wb =
            Workbench::with_dirs(vec![a.clone(), b.clone()], true, std::sync::Arc::new(|| {}));
        let (id_a, id_b) = (wb.projects()[0].id.clone(), wb.projects()[1].id.clone());
        assert_eq!(wb.active_project_id(), Some(id_a.as_str()));

        // 在 A 里发起的删除，却在 B 是活动项目时被确认
        wb.select(Some(1));
        assert_eq!(wb.active_project_id(), Some(id_b.as_str()));
        let mut st = UiState::default();
        let ident = wb.entry_identity("keep.txt").ok();
        run_confirmed(
            &mut wb,
            &mut st,
            Confirm::DeleteEntry {
                rel: "keep.txt".into(),
                name: "keep.txt".into(),
                pid: Some(id_a.clone()),
                ident,
            },
        );
        assert!(b.join("keep.txt").exists(), "B 里的同名文件被误删了");
        assert!(a.join("keep.txt").exists());
        assert!(
            st.msg.as_ref().is_some_and(|m| m.1),
            "要告诉用户这次操作取消了：{:?}",
            st.msg
        );

        // 对照：确认的项目就是活动项目，照常执行
        let ident = wb.entry_identity("keep.txt").ok();
        run_confirmed(
            &mut wb,
            &mut st,
            Confirm::DeleteEntry {
                rel: "keep.txt".into(),
                name: "keep.txt".into(),
                pid: Some(id_b.clone()),
                ident,
            },
        );
        assert!(
            !b.join("keep.txt").exists(),
            "同一个项目里的确认应该照常执行"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// 保存冲突的“覆盖 / 重新载入”只对发生冲突的那个文件生效；对话框开着时活动标签换了，不能落到别的文件上。
    #[test]
    fn a_conflict_decision_never_lands_on_a_different_file() {
        let root = std::env::temp_dir().join(format!("rd-conflict-owner-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("p");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join("a.txt"), "disk-a").unwrap();
        std::fs::write(repo.join("b.txt"), "disk-b").unwrap();
        let mut wb = Workbench::with_dirs(vec![repo.clone()], true, std::sync::Arc::new(|| {}));
        let pid = wb.active_project_id().map(str::to_string);
        wb.open_file("b.txt");
        wb.begin_edit().expect("进入编辑");
        wb.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "mine-b".into();

        // 冲突是在 a.txt 上发生的，但现在活动标签是 b.txt：覆盖、重载都不能动 b
        for decision in [2u8, 1] {
            let mut st = UiState {
                conflict: Some((pid.clone(), "a.txt".into())),
                ..Default::default()
            };
            run_conflict_decision(&mut wb, &mut st, &(pid.clone(), "a.txt".into()), decision);
            assert_eq!(
                std::fs::read_to_string(repo.join("b.txt")).unwrap(),
                "disk-b",
                "决定 {decision} 覆盖了别的文件"
            );
            assert_eq!(
                wb.active_tab()
                    .and_then(|t| t.edit.as_ref())
                    .map(|e| e.text.clone())
                    .as_deref(),
                Some("mine-b"),
                "决定 {decision} 丢掉了别的文件的修改"
            );
            assert!(st.msg.as_ref().is_some_and(|m| m.1) && st.conflict.is_none());
        }
        // 同一路径的 Diff 标签在前面：它不是发生冲突的那个“文件标签”，也不能被当成同一个目标
        wb.open_diff("b.txt", false);
        assert!(
            matches!(wb.active_tab().map(|t| t.kind), Some(TabKind::Diff { .. })),
            "活动标签应是 Diff"
        );
        let mut st = UiState::default();
        run_conflict_decision(&mut wb, &mut st, &(pid.clone(), "b.txt".into()), 2);
        assert_eq!(
            std::fs::read_to_string(repo.join("b.txt")).unwrap(),
            "disk-b",
            "Diff 标签被当成了冲突的文件"
        );
        assert!(
            st.msg
                .as_ref()
                .is_some_and(|m| m.0.contains("已取消") || m.0.contains("cancelled")),
            "要明确告诉用户是被取消的，而不是某个保存错误：{:?}",
            st.msg
        );
        wb.close_tab(wb.active());
        // 对照：对象一致，覆盖照常生效
        let mut st = UiState::default();
        run_conflict_decision(&mut wb, &mut st, &(pid.clone(), "b.txt".into()), 2);
        assert_eq!(
            std::fs::read_to_string(repo.join("b.txt")).unwrap(),
            "mine-b"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// 文件树里输入新名字时活动项目被换走：没提交的新建 / 重命名不能落到新项目里。
    #[test]
    fn a_tree_edit_started_in_one_project_never_lands_in_another() {
        let root = std::env::temp_dir().join(format!("rd-tree-owner-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (a, b) = (root.join("a"), root.join("b"));
        for d in [&a, &b] {
            std::fs::create_dir_all(d.join(".git")).unwrap();
            std::fs::write(d.join("README.md"), "x").unwrap();
        }
        let mut wb =
            Workbench::with_dirs(vec![a.clone(), b.clone()], true, std::sync::Arc::new(|| {}));
        let id_a = wb.active_project_id().map(str::to_string);
        // 在 A 里开始重命名 README.md，没按回车，就点了项目 B 的标签
        let mut st = UiState {
            tree_edit: Some(TreeEdit {
                kind: TreeEditKind::Rename,
                rel: "README.md".into(),
                draft: "RENAMED.md".into(),
                pid: id_a.clone(),
            }),
            ..Default::default()
        };
        wb.select(Some(1));
        let edit = st.tree_edit.take().unwrap();
        apply_tree_edit(&mut wb, &mut st, edit, "RENAMED.md".into());
        assert!(
            b.join("README.md").exists() && !b.join("RENAMED.md").exists(),
            "B 里的同名文件被改名了"
        );
        assert!(a.join("README.md").exists());
        assert!(st.msg.as_ref().is_some_and(|m| m.1) && st.tree_edit.is_none());
        // 新建同理
        st.tree_edit = Some(TreeEdit {
            kind: TreeEditKind::NewFile,
            rel: String::new(),
            draft: "new.txt".into(),
            pid: id_a,
        });
        let edit = st.tree_edit.take().unwrap();
        apply_tree_edit(&mut wb, &mut st, edit, "new.txt".into());
        assert!(
            !b.join("new.txt").exists() && !a.join("new.txt").exists(),
            "新建落到了别的项目"
        );
        // 对照：项目一致，照常执行
        st.tree_edit = Some(TreeEdit {
            kind: TreeEditKind::NewFile,
            rel: String::new(),
            draft: "ok.txt".into(),
            pid: wb.active_project_id().map(str::to_string),
        });
        let edit = st.tree_edit.take().unwrap();
        apply_tree_edit(&mut wb, &mut st, edit, "ok.txt".into());
        assert!(b.join("ok.txt").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    /// 关标签的确认绑定标签自己，不是下标。对话框开着期间别的标签挪了位置，确认不能关错。
    #[test]
    fn closing_a_tab_is_confirmed_by_identity_not_by_position() {
        let root = std::env::temp_dir().join(format!("rd-tab-identity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("p");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        for n in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(repo.join(n), n).unwrap();
        }
        let mut wb = Workbench::with_dirs(vec![repo.clone()], true, std::sync::Arc::new(|| {}));
        let pid = wb.active_project_id().map(str::to_string);
        for n in ["a.txt", "b.txt", "c.txt"] {
            wb.open_file_at(n, 1, false);
        }
        let names = |wb: &Workbench| wb.tabs().iter().map(|t| t.rel.clone()).collect::<Vec<_>>();
        assert_eq!(names(&wb), ["a.txt", "b.txt", "c.txt"]);
        // 要关 b（下标 1）的确认弹出后，a 被别的途径关掉：b 的下标变成 0，c 变成 1
        let confirm = Confirm::CloseTab {
            rel: "b.txt".into(),
            kind: TabKind::File,
            pid: pid.clone(),
        };
        wb.close_tab(0);
        let mut st = UiState::default();
        run_confirmed(&mut wb, &mut st, confirm);
        assert_eq!(names(&wb), ["c.txt"], "关错了标签：确认的是 b");
        // 确认的标签已经不在了：什么都不关，告诉用户
        run_confirmed(
            &mut wb,
            &mut st,
            Confirm::CloseTab {
                rel: "b.txt".into(),
                kind: TabKind::File,
                pid,
            },
        );
        assert_eq!(names(&wb), ["c.txt"]);
        assert!(st.msg.as_ref().is_some_and(|m| m.1));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn project_tabs_switch_projects_and_fit_inside_the_window() {
        let root = std::env::temp_dir().join(format!("rd-project-popup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let first = root.join("first");
        let second = root.join("second-project-with-a-long-name");
        std::fs::create_dir_all(first.join(".git")).unwrap();
        std::fs::create_dir_all(second.join(".git")).unwrap();
        let mut wb = Workbench::with_dirs(
            vec![first.clone(), second.clone()],
            true,
            std::sync::Arc::new(|| {}),
        );
        assert_eq!(wb.selected(), Some(0));
        let ctx = egui::Context::default();
        let mut st = UiState::default();
        let mut frame = |click: Option<egui::Pos2>| {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 600.0),
                )),
                ..Default::default()
            };
            if let Some(pos) = click {
                input.events.push(egui::Event::PointerMoved(pos));
                for pressed in [true, false] {
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
            }
            let _ = crate::widgets::probe::take();
            let mut out = ctx.run_ui(input, |ui| {
                egui::Panel::top("tabs").show(ui, |ui| {
                    project_tabs(
                        &mut wb,
                        &mut st,
                        &mut crate::remote_ui::RemoteUi::new(std::sync::Arc::new(|| {})),
                        ui,
                    )
                });
            });
            out.textures_delta.clear();
            crate::widgets::probe::take()
        };
        let rows = frame(None);
        assert_eq!(
            rows.len(),
            4,
            "应画出两个项目标签、一个＋和一个连接远程宿主机的按钮：{rows:?}"
        );
        assert!(
            rows.iter().all(|r| r.right() <= 1000.0),
            "标签越过窗口：{rows:?}"
        );
        assert!(
            rows.windows(2).all(|w| w[0].right() <= w[1].left() + 0.5),
            "标签重叠：{rows:?}"
        );
        let target = rows[1].center();
        frame(Some(target));
        frame(None);
        assert_eq!(wb.project_dir(), Some(second.canonicalize().unwrap()));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn explorer_content_never_exceeds_the_panel_width_so_egui_cannot_stretch_the_panel() {
        let mut wb = workbench_with_long_names("width");
        wb.toggle_dir("some");
        let ctx = egui::Context::default();
        let mut st = UiState {
            commit_msg: "一条很长的提交说明 ".repeat(20),
            msg: Some(("一条很长的提示信息，不能把面板撑宽 ".repeat(5), true)),
            ..Default::default()
        };
        let mut worst: Vec<(f32, bool, f32, f32)> = vec![];
        for side0 in [Side::Files, Side::Git] {
            for w in [120.0_f32, 160.0, 200.0, 240.0, 320.0, 480.0, 700.0] {
                let mut side = side0;
                for _ in 0..3 {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1400.0, 900.0),
                        )),
                        ..Default::default()
                    };
                    let mut avail_content = (0.0, 0.0);
                    let mut o = ctx.run_ui(input, |ui| {
                        egui::Panel::left("p").exact_size(w).show(ui, |ui| {
                            let a = ui.max_rect().width();
                            explorer(&mut wb, &mut side, &mut st, ui, false);
                            avail_content = (a, ui.min_rect().width());
                        });
                    });
                    o.textures_delta.clear();
                    if avail_content.1 > avail_content.0 + 0.5 {
                        worst.push((w, side0 == Side::Git, avail_content.0, avail_content.1));
                    }
                }
            }
        }
        assert!(
            worst.is_empty(),
            "(面板宽, 是否Git视图, 可用宽度, 内容宽度) 内容超出了面板：{worst:?}"
        );
    }

    #[test]
    fn explorer_rows_sit_right_below_the_header_in_both_views_and_stack_without_gaps() {
        let mut wb = workbench_with_long_names("rows");
        wb.toggle_dir("some");
        wb.toggle_dir("some/deeply");
        let ctx = egui::Context::default();
        for side0 in [Side::Files, Side::Git] {
            let mut st = UiState::default();
            let mut side = side0;
            let mut panel_top = 0.0;
            let _ = crate::widgets::probe::take();
            for _ in 0..3 {
                let _ = crate::widgets::probe::take();
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400.0, 900.0),
                    )),
                    ..Default::default()
                };
                let mut o = ctx.run_ui(input, |ui| {
                    egui::Panel::left("p").exact_size(300.0).show(ui, |ui| {
                        panel_top = ui.min_rect().top();
                        explorer(&mut wb, &mut side, &mut st, ui, false);
                    });
                });
                o.textures_delta.clear();
            }
            let all_rows = crate::widgets::probe::take();
            assert!(
                all_rows.len() >= 3,
                "{side0:?}：应该有文件树/改动行，实际 {} 行",
                all_rows.len()
            );
            // 标题行 + 间距（Git 视图还有提交框和按钮）占不了多少高度：第一行必须出现在面板上半部分的靠上位置
            let limit = if side0 == Side::Files { 120.0 } else { 260.0 };
            assert!(
                all_rows[0].top() - panel_top < limit,
                "{side0:?}：第一行离面板顶部 {} 像素，被挤到下面去了（上限 {limit}）",
                all_rows[0].top() - panel_top
            );
            // 文件树 / 改动行之间紧挨着，没有被撑开的大空隙（分组标题与文件行之间也是紧挨着的）
            let rows = &all_rows;
            let gaps: Vec<f32> = rows
                .windows(2)
                .map(|w| w[1].top() - w[0].bottom())
                .collect();
            assert!(
                gaps.iter().all(|g| g.abs() < 1.0),
                "{side0:?}：行之间有空隙 {gaps:?}"
            );
            assert!(
                rows.iter().all(|r| r.bottom() < 900.0),
                "{side0:?}：有行被挤到了屏幕外"
            );
        }
    }

    #[test]
    fn edit_job_keeps_the_text_exactly_and_colors_by_syntax() {
        let text = "fn main() {\n    let n = 42; // hi\n}\n";
        let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
        let runs = highlight("a.rs", &lines, false).unwrap();
        let font = egui::FontId::monospace(14.0);
        let base = Color32::WHITE;
        let job = highlight_job(text, &runs, &font, true, base);
        assert_eq!(
            job.text, text,
            "排版用的文字必须与缓冲逐字相同，否则光标和选区会错位"
        );
        let color_of = |needle: &str| {
            let at = text.find(needle).unwrap();
            job.sections
                .iter()
                .find(|s| {
                    let (a, b): (usize, usize) =
                        (s.byte_range.start.into(), s.byte_range.end.into());
                    a <= at && at < b
                })
                .map(|s| s.format.color)
                .unwrap()
        };
        assert_eq!(color_of("fn"), class_color(Class::Keyword, true).unwrap());
        assert_eq!(color_of("42"), class_color(Class::Number, true).unwrap());
        assert_eq!(
            color_of("// hi"),
            class_color(Class::Comment, true).unwrap()
        );
        assert_eq!(color_of("{\n"), base, "无高亮的部分用基础色");
        // 浅色主题用另一套颜色
        assert_ne!(
            class_color(Class::Keyword, true),
            class_color(Class::Keyword, false)
        );
    }

    #[test]
    fn edit_job_survives_stale_or_missing_runs_and_huge_buffers() {
        let font = egui::FontId::monospace(14.0);
        let stale = vec![vec![rd_workbench::highlight::Run {
            class: Class::Keyword,
            start: 0,
            end: 99,
        }]];
        let job = highlight_job("中文\nabc", &stale, &font, true, Color32::WHITE);
        assert_eq!(
            job.text, "中文\nabc",
            "偏移越界或不在字符边界也不 panic，文字不变"
        );
        assert_eq!(highlight_job("", &[], &font, true, Color32::WHITE).text, "");
        let big = "x\n".repeat(MAX_COLORED_EDIT_BYTES);
        let job = highlight_job(&big, &[], &font, true, Color32::WHITE);
        assert_eq!(job.sections.len(), 1, "过大的缓冲不逐段着色");
    }

    #[test]
    fn split_view_uses_an_absolute_x_so_the_left_pane_keeps_its_width() {
        // 侧栏在左边时 avail 不从 0 开始：左栏宽度必须仍是 300，而不是被截成 300 - 250
        let avail = egui::Rect::from_min_max(egui::pos2(250.0, 100.0), egui::pos2(950.0, 600.0));
        let (left, right) = split_view_rects(avail, 300.0);
        assert_eq!((left.left(), left.width()), (250.0, 300.0));
        assert_eq!((right.left(), right.right()), (550.0, 950.0));
        assert_eq!(left.right(), right.left(), "两块之间没有缝也不重叠");
    }

    /// WCAG 2 对比度
    fn contrast(a: Color32, b: Color32) -> f32 {
        let lum = |c: Color32| {
            let f = |v: u8| {
                let v = v as f32 / 255.0;
                if v <= 0.03928 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
        };
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn semantic_colors_are_readable_on_both_themes() {
        let tones = [
            Tone::Added,
            Tone::Deleted,
            Tone::Renamed,
            Tone::Conflict,
            Tone::Modified,
        ];
        // 浅色：侧栏 #F6F8FC、编辑区白、状态栏浅底
        let light_bgs = [Color32::from_rgb(246, 248, 252), Color32::WHITE];
        for bg in light_bgs {
            for t in tones {
                let c = contrast(tone_rgb(t, false), bg);
                assert!(c >= 4.5, "浅色 {t:?} 对比度 {c:.2} < 4.5");
            }
            assert!(contrast(warn_rgb(false), bg) >= 4.5, "浅色警告色");
            assert!(contrast(weak_rgb(false), bg) >= 4.5, "浅色次要文字");
        }
        // 深色：常见的深色面板底
        let dark_bg = Color32::from_rgb(24, 26, 31);
        for t in tones {
            let c = contrast(tone_rgb(t, true), dark_bg);
            assert!(c >= 4.5, "深色 {t:?} 对比度 {c:.2} < 4.5");
        }
        assert!(
            contrast(warn_rgb(true), dark_bg) >= 4.5 && contrast(weak_rgb(true), dark_bg) >= 4.5
        );
        // 状态栏两套配色：正文与次要文字都要够
        for dark in [false, true] {
            let p = status_palette(dark);
            assert!(
                contrast(p.fg, p.bg) >= 4.5 && contrast(p.muted, p.bg) >= 4.5,
                "状态栏 dark={dark}：{:.2} / {:.2}",
                contrast(p.fg, p.bg),
                contrast(p.muted, p.bg)
            );
        }
    }
}
