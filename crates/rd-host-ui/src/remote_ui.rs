//! 远程宿主机视图：登录同一账号后，像手机端一样操作账号下另一台宿主机的项目、文件、git 与 AI 会话。
//! 数据与连接在 `rd_workbench::remote`，这里只管绘制与交互。设计与约束见 docs/Host-UI-Remote-Hosts.md。

use crate::{panes, terminal, widgets};
use eframe::egui::{self, Color32, RichText};
use rd_core::proto::{ExternalInfo, ExternalStatus};
use rd_workbench::{
    highlight::{self, Run},
    remote::{AccountView, ClientCfg, HostEntry, Login, Remote, RemoteHost, Status},
    terminals::{assess, Assess, Caveat},
    workbench::Tone,
    Notify,
};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

/// 超过这个行数的文件不做语法着色（在界面线程里着色，太大会卡）。
const MAX_HIGHLIGHT_LINES: usize = 5000;
/// 会话、可接管进程、git 状态的轮询间隔。
const POLL: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Side {
    #[default]
    Files,
    Git,
}

#[derive(Clone, PartialEq, Eq)]
enum Open {
    File { project: String, path: String },
    Diff { project: String, path: Option<String> },
}

/// 正在编辑的 Markdown：`rev` 是读取时的版本号，保存时带回去做冲突检测。
struct EditBuf {
    project: String,
    path: String,
    text: String,
    rev: String,
    dirty: bool,
}

struct ViewCache {
    key: String,
    lines: Vec<String>,
    hl: Vec<Vec<Run>>,
}

/// 每个远程标签自己的界面状态：断线重连后原样保留。
#[derive(Default)]
struct TabState {
    project: Option<String>,
    side: Side,
    expanded: HashSet<(String, String)>,
    /// 已经向对端请求过的目录，避免每帧重复请求；重连与刷新时清空
    asked: HashSet<(String, String)>,
    open: Option<Open>,
    edit: Option<EditBuf>,
    tool: String,
    cache: Option<ViewCache>,
    kill_confirm: Option<u64>,
    takeover: Option<ExternalInfo>,
    picker: Option<Picker>,
    /// 上次浏览到的目录：下次打开对话框从这里继续；空串是对端主目录
    last_browse: String,
}

/// "打开远程目录"对话框的状态。
struct Picker {
    /// 路径栏里正在编辑的文字
    input: String,
    /// 最近一次同步进路径栏的目录（对端回来的目录变了才覆盖输入）
    synced: String,
    hidden: bool,
    new_name: String,
    init_git: bool,
    /// 新建目录后要自动进入的完整路径
    pending_enter: Option<String>,
    /// 已发出打开请求，等对端回应
    opening: bool,
}

struct RemoteTab {
    entry: HostEntry,
    st: TabState,
}

#[derive(Default)]
struct Dialog {
    target: String,
    code: String,
    error: Option<String>,
}

/// 标签栏里一个远程标签的显示信息。
pub struct StripTab {
    pub title: String,
    pub tooltip: String,
    pub active: bool,
}

pub struct RemoteUi {
    cfg: Option<ClientCfg>,
    remote: Option<Remote>,
    notify: Notify,
    tabs: Vec<RemoteTab>,
    active: Option<usize>,
    /// 当前标签的连接。同一时刻只保持一条（server 上同一密钥只留一条连接）
    host: Option<RemoteHost>,
    dialog: Option<Dialog>,
    notices: Vec<(String, bool)>,
    last_poll: Instant,
}

fn green() -> Color32 {
    Color32::from_rgb(60, 190, 100)
}

fn red() -> Color32 {
    Color32::from_rgb(230, 100, 90)
}

fn is_markdown(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".md") || p.ends_with(".markdown")
}

/// `git status --short --branch` 的一行：`(状态字母, 路径)`。重命名取新路径；`##` 开头的分支行不算。
fn parse_status_line(line: &str) -> Option<(char, String)> {
    if line.starts_with("##") || line.len() < 4 {
        return None;
    }
    let (xy, rest) = line.split_at(2);
    let path = rest.trim_start();
    let path = path.rsplit_once(" -> ").map_or(path, |(_, new)| new).trim_matches('"');
    let letter = if xy.contains('U') || xy == "AA" || xy == "DD" {
        'U'
    } else if xy == "??" {
        '?'
    } else {
        xy.chars().find(|c| *c != ' ').unwrap_or('M')
    };
    (!path.is_empty()).then(|| (letter, path.to_string()))
}

fn status_tone(letter: char) -> Tone {
    match letter {
        'A' | '?' => Tone::Added,
        'D' => Tone::Deleted,
        'R' | 'C' => Tone::Renamed,
        'U' => Tone::Conflict,
        _ => Tone::Modified,
    }
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") }
}

fn ensure_dir(host: &RemoteHost, st: &mut TabState, pid: &str, path: &str) {
    let key = (pid.to_string(), path.to_string());
    if !host.dirs.contains_key(&key) && st.asked.insert(key) {
        host.list_dir(pid, path);
    }
}

fn open_file(host: &RemoteHost, st: &mut TabState, notices: &mut Vec<(String, bool)>, pid: &str, path: &str) {
    if st.edit.as_ref().is_some_and(|e| e.dirty) {
        notices.push(("当前 Markdown 有未保存的修改：先保存或放弃".into(), true));
        return;
    }
    st.edit = None;
    st.open = Some(Open::File { project: pid.into(), path: path.into() });
    host.read_file(pid, path);
}

fn open_diff(host: &RemoteHost, st: &mut TabState, notices: &mut Vec<(String, bool)>, pid: &str, path: Option<&str>) {
    if st.edit.as_ref().is_some_and(|e| e.dirty) {
        notices.push(("当前 Markdown 有未保存的修改：先保存或放弃".into(), true));
        return;
    }
    st.edit = None;
    st.open = Some(Open::Diff { project: pid.into(), path: path.map(str::to_string) });
    host.read_diff(pid, path);
}

fn caveat_text(c: Caveat, e: &ExternalInfo) -> String {
    let id8: String = e.session_id.as_deref().unwrap_or("").chars().take(8).collect();
    match c {
        Caveat::Busy => "原进程正在工作，现在结束会丢掉进行中的内容。".into(),
        Caveat::StatusUnknown => "无法判断原进程是否空闲，结束它可能丢掉进行中的内容。".into(),
        Caveat::Inferred => format!("会话是按目录和启动时间推测的（{id8}…），可能不是正在用的那个。"),
    }
}

impl RemoteUi {
    pub fn new(notify: Notify) -> Self {
        Self { cfg: None, remote: None, notify, tabs: vec![], active: None, host: None, dialog: None, notices: vec![], last_poll: Instant::now() }
    }

    /// 设置（或更新）连接配置。server、钉扎或设备名变了就丢掉旧连接与客户端，下次使用时重建。
    pub fn set_cfg(&mut self, cfg: ClientCfg) {
        let same = self.cfg.as_ref().is_some_and(|c| c.server == cfg.server && c.pin == cfg.pin && c.device_name == cfg.device_name && c.key_path == cfg.key_path);
        if !same {
            self.host = None;
            self.remote = None;
        }
        self.cfg = Some(cfg);
    }

    #[cfg(test)]
    pub(crate) fn remote(&self) -> Option<&Remote> {
        self.remote.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn dialog_error(&self) -> Option<String> {
        self.dialog.as_ref().and_then(|d| d.error.clone())
    }

    #[cfg(test)]
    pub(crate) fn host_mut(&mut self) -> Option<&mut RemoteHost> {
        self.host.as_mut()
    }

    #[cfg(test)]
    pub(crate) fn open_in_tab(&self) -> Option<(String, String)> {
        match self.active.and_then(|i| self.tabs[i].st.open.clone()) {
            Some(Open::File { project, path }) => Some((project, path)),
            _ => None,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn has_dialog(&self) -> bool {
        self.dialog.is_some() || self.tabs.iter().any(|t| t.st.takeover.is_some() || t.st.picker.is_some())
    }

    pub fn strip(&self) -> Vec<StripTab> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, t)| StripTab { title: t.entry.name.clone(), tooltip: format!("远程宿主机 · {}", t.entry.name), active: self.active == Some(i) })
            .collect()
    }

    pub fn take_notices(&mut self) -> Vec<(String, bool)> {
        std::mem::take(&mut self.notices)
    }

    fn ensure_remote(&mut self) -> bool {
        if self.remote.is_none() {
            let Some(cfg) = self.cfg.clone().filter(|c| c.server.starts_with("ws://") || c.server.starts_with("wss://")) else {
                self.notices.push(("还没有配置服务器地址：先在「设备 → 设置」里填写".into(), true));
                return false;
            };
            match Remote::new(cfg, self.notify.clone()) {
                Ok(r) => self.remote = Some(r),
                Err(e) => {
                    self.notices.push((format!("{e:#}"), true));
                    return false;
                }
            }
        }
        true
    }

    /// 打开"连接远程宿主机"面板。没有连着宿主机时顺带查询账号与宿主机列表。
    pub fn open_picker(&mut self) {
        if !self.ensure_remote() {
            return;
        }
        self.dialog = Some(Dialog::default());
        let r = self.remote.as_ref().unwrap();
        let v = r.view();
        // 已连着宿主机时不自动查询：账号请求会占用 server 连接，把当前连接顶掉
        if self.host.is_none() && v.busy.is_none() && !v.hosts_loaded {
            r.refresh();
        }
    }

    pub fn deactivate(&mut self) {
        self.active = None;
        self.host = None;
    }

    pub fn activate(&mut self, i: usize) {
        if i >= self.tabs.len() || self.active == Some(i) {
            return;
        }
        self.active = Some(i);
        self.connect_active();
    }

    pub fn close_tab(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        if self.tabs[i].st.edit.as_ref().is_some_and(|e| e.dirty) {
            self.notices.push(("这个标签里的 Markdown 有未保存的修改：先保存或放弃".into(), true));
            return;
        }
        self.tabs.remove(i);
        match self.active {
            Some(a) if a == i => self.deactivate(),
            Some(a) if a > i => self.active = Some(a - 1),
            _ => {}
        }
    }

    /// 为当前标签（重新）建立连接。
    fn connect_active(&mut self) {
        self.host = None;
        let Some(i) = self.active else { return };
        if !self.ensure_remote() {
            return;
        }
        let tab = &mut self.tabs[i];
        tab.st.asked.clear();
        self.host = Some(self.remote.as_ref().unwrap().connect(&tab.entry));
    }

    /// 选中账号里的一台宿主机：已有标签就切过去，没有就新开一个。
    pub(crate) fn open_host(&mut self, entry: HostEntry) {
        self.dialog = None;
        let i = match self.tabs.iter().position(|t| t.entry.id == entry.id) {
            Some(i) => i,
            None => {
                self.tabs.push(RemoteTab { entry, st: TabState::default() });
                self.tabs.len() - 1
            }
        };
        self.active = None; // 强制重连，哪怕点的就是当前标签
        self.activate(i);
    }

    /// 每帧调用：收取连接上的消息，把提示转给界面。
    pub fn pump(&mut self) {
        if let Some(h) = self.host.as_mut() {
            h.pump();
            self.notices.extend(h.take_notices());
        }
        if let (Some(r), Some(d)) = (self.remote.as_ref(), self.dialog.as_mut()) {
            if let Some(e) = r.take_error() {
                d.error = Some(e);
            }
        }
    }

    // ───────────── 面板：登录与选宿主机 ─────────────

    pub fn dialog(&mut self, ctx: &egui::Context) {
        if self.dialog.is_none() {
            return;
        }
        let Some(remote) = self.remote.as_ref() else {
            self.dialog = None;
            return;
        };
        let view: AccountView = remote.view();
        if view.busy.is_some() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        let connected = self.host.is_some();
        let device_name = self.cfg.as_ref().map(|c| c.device_name.clone()).unwrap_or_default();
        let mut close = false;
        let mut pick: Option<HostEntry> = None;
        let mut refresh = false;
        let mut logout = false;
        let mut send_code = false;
        let mut verify = false;
        let dlg = self.dialog.as_mut().unwrap();
        widgets::dialog(ctx, "remote_connect", "连接远程宿主机", 460.0, |ui| {
            if let Some(b) = view.busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(b).color(panes::weak_color()));
                });
            }
            if let Some(e) = &dlg.error {
                ui.label(RichText::new(e).color(red()));
            }
            match &view.login {
                Login::Unknown => {
                    if view.busy.is_none() {
                        widgets::dialog_hint(ui, "还没有查询账号状态。");
                        widgets::dialog_actions(ui, |ui| {
                            if widgets::primary_button(ui, "查询").clicked() {
                                refresh = true;
                            }
                            if widgets::secondary_button(ui, "关闭").clicked() {
                                close = true;
                            }
                        });
                    } else {
                        widgets::dialog_actions(ui, |ui| {
                            if widgets::secondary_button(ui, "关闭").clicked() {
                                close = true;
                            }
                        });
                    }
                }
                Login::LoggedOut => {
                    widgets::dialog_hint(ui, "用和手机端相同的邮箱或手机号登录，登录后可以连接这个账号下的所有宿主机。");
                    ui.add(egui::TextEdit::singleline(&mut dlg.target).hint_text("邮箱或手机号").desired_width(f32::INFINITY).margin(egui::Margin::symmetric(10, 7)));
                    let wait = view.code_sent.as_ref().and_then(|(_, at)| at.checked_duration_since(Instant::now())).map(|d| d.as_secs() + 1);
                    ui.horizontal(|ui| {
                        let label = match wait {
                            Some(s) => format!("{s} 秒后可重发"),
                            None => "发送验证码".into(),
                        };
                        let can_send = wait.is_none() && view.busy.is_none() && !dlg.target.trim().is_empty();
                        let code_w = (ui.available_width() - 130.0 - ui.spacing().item_spacing.x).max(100.0);
                        let r = ui.add_enabled(view.code_sent.is_some(), egui::TextEdit::singleline(&mut dlg.code).hint_text("验证码").desired_width(code_w).margin(egui::Margin::symmetric(10, 7)));
                        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && view.busy.is_none() && !dlg.code.trim().is_empty() {
                            verify = true;
                        }
                        if ui.add_enabled(can_send, egui::Button::new(label).min_size(egui::vec2(130.0, 32.0))).clicked() {
                            send_code = true;
                        }
                    });
                    widgets::dialog_hint(ui, format!("本机将以「{device_name}」登记到账号，之后不用再登录。"));
                    widgets::dialog_actions(ui, |ui| {
                        let ready = view.busy.is_none() && view.code_sent.is_some() && !dlg.code.trim().is_empty();
                        if ui.add_enabled(ready, egui::Button::new(RichText::new("登录").color(Color32::WHITE).strong()).fill(widgets::ACCENT).min_size(egui::vec2(84.0, 32.0))).clicked() {
                            verify = true;
                        }
                        if widgets::secondary_button(ui, "关闭").clicked() {
                            close = true;
                        }
                    });
                }
                Login::LoggedIn { contact } => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("已登录 · {contact}")).small().color(panes::weak_color()));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.link(RichText::new("退出登录").small()).clicked() {
                                logout = true;
                            }
                        });
                    });
                    if view.hosts.is_empty() && view.hosts_loaded && view.busy.is_none() {
                        widgets::dialog_hint(ui, "账号下还没有别的宿主机。先在那台机器上装好宿主机程序，并用设备码加入这个账号。");
                    }
                    for h in &view.hosts {
                        egui::Frame::new()
                            .fill(ui.visuals().faint_bg_color)
                            .stroke(egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color))
                            .corner_radius(10)
                            .inner_margin(egui::Margin::symmetric(12, 9))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("●").color(if h.online { green() } else { panes::weak_color() }));
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 1.0;
                                        ui.label(RichText::new(&h.name).strong());
                                        ui.label(RichText::new(if h.online { format!("在线 · {}", h.fingerprint) } else { format!("离线 · {}", h.fingerprint) }).small().color(panes::weak_color()));
                                    });
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        let b = egui::Button::new(RichText::new("连接").color(if h.online { Color32::WHITE } else { panes::weak_color() }).strong()).fill(if h.online { widgets::ACCENT } else { ui.visuals().widgets.inactive.weak_bg_fill }).min_size(egui::vec2(72.0, 30.0));
                                        if ui.add_enabled(h.online, b).on_disabled_hover_text("这台宿主机当前不在线").clicked() {
                                            pick = Some(h.clone());
                                        }
                                    });
                                });
                            });
                    }
                    widgets::dialog_actions(ui, |ui| {
                        if widgets::secondary_button(ui, "关闭").clicked() {
                            close = true;
                        }
                        let tip = if connected { "刷新列表会占用与 server 的连接，当前远程连接会断开，点连接后重新建立" } else { "重新获取账号下的宿主机列表" };
                        if ui.add_enabled(view.busy.is_none(), egui::Button::new("⟳ 刷新").min_size(egui::vec2(84.0, 32.0))).on_hover_text(tip).clicked() {
                            refresh = true;
                        }
                    });
                }
            }
        });
        if widgets::escape_pressed(ctx) {
            close = true;
        }
        if send_code {
            dlg.error = None;
            remote.send_code(dlg.target.clone());
        }
        if verify {
            dlg.error = None;
            remote.verify(dlg.target.clone(), dlg.code.clone());
        }
        if refresh {
            dlg.error = None;
            // 账号请求会顶掉当前连接：先放掉，用户点"连接"时再建立
            let dropped = self.host.take().is_some();
            remote.refresh();
            if dropped {
                self.notices.push(("已断开当前远程连接，点「连接」重新建立".into(), false));
            }
        }
        if logout {
            self.host = None;
            self.active = None;
            self.tabs.clear();
            remote.logout();
        }
        if let Some(e) = pick {
            self.dialog = None;
            self.open_host(e);
        } else if close {
            self.dialog = None;
        }
    }

    // ───────────── 主视图 ─────────────

    /// 画远程视图（左栏项目与文件、中栏文件或 diff、右栏 AI 终端）。没有激活的远程标签时什么也不画。
    pub fn show(&mut self, ui: &mut egui::Ui) {
        let Some(i) = self.active else { return };
        let ctx = ui.ctx().clone();
        ctx.request_repaint_after(Duration::from_secs(1));
        let mut leave = false;
        let mut reconnect = false;
        match self.host.as_ref().map(|h| h.status.clone()) {
            None | Some(Status::Closed(_)) | Some(Status::Connecting) => {
                let status = self.host.as_ref().map(|h| h.status.clone());
                let name = self.tabs[i].entry.name.clone();
                egui::CentralPanel::default().frame(egui::Frame::NONE.fill(ui.visuals().extreme_bg_color).inner_margin(8)).show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space((ui.available_height() * 0.3).max(20.0));
                        match &status {
                            Some(Status::Connecting) => {
                                ui.spinner();
                                ui.label(format!("正在连接 {name}…"));
                            }
                            Some(Status::Closed(reason)) => {
                                ui.label(RichText::new(format!("与 {name} 的连接已断开")).strong());
                                if !reason.is_empty() {
                                    ui.label(RichText::new(reason).small().color(red()));
                                }
                                ui.label(RichText::new("宿主机上的会话还在运行，重新连接后可以接着用。").small().color(panes::weak_color()));
                            }
                            _ => {
                                ui.label(format!("尚未连接 {name}"));
                            }
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.add_space((ui.available_width() / 2.0 - 90.0).max(0.0));
                            if !matches!(status, Some(Status::Connecting)) && ui.button("重新连接").clicked() {
                                reconnect = true;
                            }
                            if ui.button("返回本机").clicked() {
                                leave = true;
                            }
                        });
                    });
                });
                if reconnect {
                    self.connect_active();
                }
                if leave {
                    self.deactivate();
                }
                return;
            }
            Some(Status::Ready) => {}
        }

        let (tabs, host, notices) = (&mut self.tabs, self.host.as_mut().unwrap(), &mut self.notices);
        let tab = &mut tabs[i];
        let name = tab.entry.name.clone();
        let st = &mut tab.st;

        // 项目：默认选第一个；选中的项目没了（对端改了配置）就重选
        if host.projects_loaded && st.project.as_ref().is_none_or(|p| !host.projects.iter().any(|x| &x.id == p)) {
            st.project = host.projects.first().map(|p| p.id.clone());
        }
        if !host.tools.contains(&st.tool) {
            st.tool = host.tools.iter().find(|t| rd_workbench::AI_TOOLS.contains(&t.as_str())).or(host.tools.first()).cloned().unwrap_or_default();
        }
        // 保存成功：编辑缓冲回到干净状态，视图里的文本同步
        if let Some((p, path)) = host.last_written.take() {
            if let (Some(e), Some(f)) = (st.edit.as_mut().filter(|e| e.project == p && e.path == path), host.files.get_mut(&(p.clone(), path.clone()))) {
                e.dirty = false;
                e.rev = f.rev.clone();
                f.text = e.text.clone();
            }
        }
        // 慢速轮询：会话列表、可接管进程；git 面板可见时顺带刷新状态
        if self.last_poll.elapsed() >= POLL {
            self.last_poll = Instant::now();
            host.send(rd_core::proto::ClientMsg::ListSessions);
            host.send(rd_core::proto::ClientMsg::ListExternal);
            if st.side == Side::Git {
                if let Some(p) = &st.project {
                    host.refresh_git(p);
                }
            }
        }

        // 左栏
        let width = ui.available_width();
        let (left_max, right_max) = ((width * 0.30).clamp(210.0, 440.0), (width * 0.46).clamp(300.0, 760.0));
        egui::Panel::left("remote_side").resizable(true).default_size(270.0_f32.min(left_max)).size_range(180.0..=left_max).show(ui, |ui| {
            side_pane(ui, host, st, notices, &name, &mut leave);
        });
        // 右栏
        egui::Panel::right("remote_ai").resizable(true).default_size(420.0_f32.min(right_max)).size_range(260.0..=right_max).show(ui, |ui| {
            ai_pane(ui, host, st);
        });
        // 中栏
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(ui.visuals().extreme_bg_color).inner_margin(8)).show(ui, |ui| {
            center_pane(ui, host, st);
        });

        picker_dialog(&ctx, host, st, &name);
        // 接管确认
        if let Some(info) = st.takeover.clone() {
            let mut decision = None;
            takeover_dialog(&ctx, &info, &mut decision);
            match decision {
                Some(true) => {
                    let force = matches!(assess(&info), Assess::Takeable { caveats } if !caveats.is_empty());
                    host.take_over(&info, force, 30, 100);
                    st.takeover = None;
                }
                Some(false) => st.takeover = None,
                None => {}
            }
        }
        if leave {
            self.deactivate();
        }
    }
}

// ───────────── 左栏 ─────────────

fn side_pane(ui: &mut egui::Ui, host: &mut RemoteHost, st: &mut TabState, notices: &mut Vec<(String, bool)>, name: &str, leave: &mut bool) {
    ui.add_space(4.0);
    egui::containers::Sides::new().shrink_left().show(
        ui,
        |ui| {
            ui.label(RichText::new("●").color(green()));
            ui.add(egui::Label::new(RichText::new(name).strong()).truncate());
        },
        |ui| {
            if ui.small_button("⏏").on_hover_text("断开并返回本机").clicked() {
                *leave = true;
            }
            if ui.small_button("⟳").on_hover_text("刷新项目、文件与会话").clicked() {
                st.asked.clear();
                host.dirs.clear();
                host.git_status.clear();
                host.refresh_all();
                if let Some(p) = &st.project {
                    host.refresh_git(p);
                }
                if let Some(Open::File { project, path }) = &st.open {
                    if !st.edit.as_ref().is_some_and(|e| e.dirty) {
                        host.read_file(project, path);
                    }
                }
            }
        },
    );
    ui.separator();

    if !host.projects_loaded {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("正在读取项目…").small().color(panes::weak_color()));
        });
        return;
    }
    if host.projects.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(24.0);
            widgets::spark(ui);
            ui.add_space(8.0);
            ui.label(RichText::new("还没有项目").size(16.0).strong());
            ui.add(egui::Label::new(RichText::new("在这台宿主机上选一个目录，或者新建一个文件夹作为项目。").small().color(panes::weak_color())).wrap());
            ui.add_space(10.0);
            if widgets::primary_button(ui, "打开目录…").clicked() {
                open_picker(host, st);
            }
        });
        return;
    }
    let current = st.project.clone();
    let title = host.projects.iter().find(|p| Some(&p.id) == current.as_ref()).map(|p| p.name.clone()).unwrap_or_else(|| "选择项目".into());
    let mut picked = None;
    let mut close_project: Option<String> = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        egui::ComboBox::from_id_salt("remote_project").width((ui.available_width() - 92.0).max(80.0)).selected_text(title).show_ui(ui, |ui| {
            for p in &host.projects {
                let label = format!("{}{}{}", p.name, p.branch.as_ref().map(|b| format!("  · {b}")).unwrap_or_default(), if p.dirty { "  ●" } else { "" });
                if ui.selectable_label(Some(&p.id) == current.as_ref(), label).clicked() {
                    picked = Some(p.id.clone());
                }
            }
            ui.separator();
            if ui.button("＋ 打开其他目录…").clicked() {
                open_picker(host, st);
                ui.close();
            }
        });
        if ui.button("＋").on_hover_text("打开目录 / 新建项目").clicked() {
            open_picker(host, st);
        }
        ui.menu_button("⋯", |ui| {
            if let Some(id) = &current {
                if ui.button("关闭此项目").on_hover_text("只是不再列出，目录和文件都保留").clicked() {
                    close_project = Some(id.clone());
                    ui.close();
                }
            }
        });
    });
    if let Some(id) = close_project {
        host.close_project(&id);
        st.project = None;
        st.open = None;
        st.edit = None;
        notices.push(("已关闭项目（目录和文件都还在）".into(), false));
    }
    if let Some(p) = picked {
        st.project = Some(p.clone());
        st.open = None;
        st.edit = None;
        host.refresh_git(&p);
    }
    let Some(pid) = st.project.clone() else { return };

    let changes: Vec<(char, String)> = host.git_status.get(&pid).map(|t| t.lines().filter_map(parse_status_line).collect()).unwrap_or_default();
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        if ui.selectable_label(st.side == Side::Files, "文件").clicked() {
            st.side = Side::Files;
        }
        let git_label = if changes.is_empty() { "改动".to_string() } else { format!("改动 {}", changes.len()) };
        if ui.selectable_label(st.side == Side::Git, git_label).clicked() {
            st.side = Side::Git;
            host.refresh_git(&pid);
        }
    });
    ui.separator();
    match st.side {
        Side::Files => file_tree(ui, host, st, notices, &pid),
        Side::Git => git_list(ui, host, st, notices, &pid, &changes),
    }
}

/// 打开"选目录"对话框，并向对端要上次的目录（第一次是对端的主目录）。
fn open_picker(host: &mut RemoteHost, st: &mut TabState) {
    host.browse = None;
    host.opened = None;
    host.browse_dir(&st.last_browse, false);
    st.picker = Some(Picker { input: String::new(), synced: String::new(), hidden: false, new_name: String::new(), init_git: false, pending_enter: None, opening: false });
}

/// 在 `parent` 下新建 `pk.new_name`，并记下新建后要自动进入的路径。
fn start_create(host: &RemoteHost, pk: &mut Picker, parent: &str) {
    let name = pk.new_name.trim().to_string();
    host.create_dir(parent, &name);
    pk.pending_enter = Some(std::path::Path::new(parent).join(&name).to_string_lossy().into_owned());
    pk.new_name.clear();
}

/// 把 `path` 作为项目打开；已经是 git 仓库就不再 `git init`。
fn start_open(host: &RemoteHost, pk: &mut Picker, path: &str, is_git: bool) {
    host.open_project(path, pk.init_git && !is_git);
    pk.opening = true;
}

fn picker_dialog(ctx: &egui::Context, host: &mut RemoteHost, st: &mut TabState, host_name: &str) {
    if st.picker.is_none() {
        return;
    }
    // 对端已经打开了：选中新项目，收起对话框
    if let Some(id) = host.opened.take() {
        st.project = Some(id.clone());
        st.open = None;
        st.edit = None;
        st.side = Side::Files;
        st.picker = None;
        host.refresh_git(&id);
        return;
    }
    let listing = host.browse.clone();
    let pk = st.picker.as_mut().unwrap();
    // 对端换了目录：把路径栏同步过去；新建目录后自动进入它
    let mut go: Option<String> = None;
    if let Some(l) = &listing {
        if pk.synced != l.path {
            pk.synced = l.path.clone();
            pk.input = l.path.clone();
            st.last_browse = l.path.clone();
        }
        if let Some(target) = pk.pending_enter.clone() {
            // 要等对端新的目录列表里真的出现了新目录，不能只看路径：新建请求刚发出时列表还是旧的
            let t = std::path::Path::new(&target);
            let listed = t.parent().is_some_and(|p| p == std::path::Path::new(&l.path)) && t.file_name().is_some_and(|n| l.dirs.iter().any(|d| std::ffi::OsStr::new(&d.name) == n));
            if listed {
                pk.pending_enter = None;
                pk.init_git = true; // 刚新建的目录多半是个新项目
                go = Some(target);
            }
        }
    }
    let (mut open, mut close, mut create) = (false, false, false);
    let mut rebrowse = false;
    widgets::dialog(ctx, "remote_picker", "打开远程目录", 540.0, |ui| {
        widgets::dialog_hint(ui, format!("在「{host_name}」上选一个目录作为项目。找不到合适的目录，可以在当前位置新建文件夹。"));
        // 路径栏：上一级、主目录、可编辑的路径
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let parent = listing.as_ref().and_then(|l| l.parent.clone());
            if ui.add_enabled(parent.is_some(), egui::Button::new("↑").min_size(egui::vec2(32.0, 30.0))).on_hover_text("上一级").clicked() {
                go = parent;
            }
            if ui.add_enabled(listing.is_some(), egui::Button::new("⌂").min_size(egui::vec2(32.0, 30.0))).on_hover_text("主目录").clicked() {
                go = listing.as_ref().map(|l| l.home.clone());
            }
            let r = ui.add(egui::TextEdit::singleline(&mut pk.input).desired_width(f32::INFINITY).margin(egui::Margin::symmetric(8, 6)).hint_text("/绝对/路径"));
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                go = Some(pk.input.trim().to_string());
            }
        });
        // 子目录列表：高度固定，翻页时对话框不跳
        egui::Frame::new().stroke(egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color)).corner_radius(8).inner_margin(egui::Margin::symmetric(2, 4)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(268.0);
            ui.set_max_height(268.0);
            match &listing {
                None => {
                    ui.add_space(100.0);
                    ui.vertical_centered(|ui| {
                        ui.spinner();
                    });
                }
                Some(l) => {
                    egui::ScrollArea::vertical().auto_shrink(false).id_salt("remote_picker_list").show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        if l.dirs.is_empty() {
                            ui.add_space(90.0);
                            ui.vertical_centered(|ui| ui.label(RichText::new("这里没有子目录").color(panes::weak_color())));
                        }
                        for d in &l.dirs {
                            let mut row = widgets::Row::new(&d.name);
                            row.tree_entry = true;
                            row.chevron = Some(false);
                            row.guides = false;
                            if d.is_git {
                                row.right = Some(("git", panes::tone_color(Tone::Added)));
                            }
                            if widgets::row(ui, &row, &[]).response.clicked() {
                                go = Some(std::path::Path::new(&l.path).join(&d.name).to_string_lossy().into_owned());
                            }
                        }
                        if l.truncated {
                            ui.label(RichText::new("目录太多，只列出了前面一部分；可以直接在路径栏输入").small().color(panes::weak_color()));
                        }
                    });
                }
            }
        });
        ui.horizontal(|ui| {
            if ui.checkbox(&mut pk.hidden, "显示隐藏目录").changed() {
                rebrowse = true;
            }
        });
        // 新建文件夹
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut pk.new_name).hint_text("新文件夹名称").desired_width((ui.available_width() - 116.0).max(80.0)).margin(egui::Margin::symmetric(8, 6)));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.add_enabled(listing.is_some() && !pk.new_name.trim().is_empty(), egui::Button::new("＋ 新建文件夹").min_size(egui::vec2(108.0, 30.0))).clicked() || enter) && !pk.new_name.trim().is_empty() {
                create = true;
            }
        });
        ui.separator();
        // 当前选择
        if let Some(l) = &listing {
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(&l.path).strong()).truncate());
                if l.is_git {
                    ui.label(RichText::new("git 仓库").small().color(panes::tone_color(Tone::Added)));
                }
            });
            if !l.is_git {
                ui.checkbox(&mut pk.init_git, "同时初始化 git 仓库（git init）");
            }
        }
        widgets::dialog_actions(ui, |ui| {
            let ok = listing.is_some() && !pk.opening;
            let label = if pk.opening { "正在打开…" } else { "打开此目录" };
            if ui.add_enabled(ok, egui::Button::new(RichText::new(label).color(Color32::WHITE).strong()).fill(widgets::ACCENT).min_size(egui::vec2(104.0, 32.0))).clicked() {
                open = true;
            }
            if widgets::secondary_button(ui, "取消").clicked() {
                close = true;
            }
        });
    });
    if widgets::escape_pressed(ctx) {
        close = true;
    }
    if let (true, Some(l)) = (create, &listing) {
        start_create(host, pk, &l.path);
    }
    if let Some(path) = go {
        host.browse_dir(&path, pk.hidden);
    } else if rebrowse {
        host.browse_dir(listing.as_ref().map_or("", |l| l.path.as_str()), pk.hidden);
    }
    if let (true, Some(l)) = (open, &listing) {
        start_open(host, pk, &l.path, l.is_git);
    }
    if close {
        st.picker = None;
    }
}

fn file_tree(ui: &mut egui::Ui, host: &mut RemoteHost, st: &mut TabState, notices: &mut Vec<(String, bool)>, pid: &str) {
    ensure_dir(host, st, pid, "");
    let active = match &st.open {
        Some(Open::File { project, path }) if project == pid => Some(path.clone()),
        _ => None,
    };
    // 先把要显示的行摊平成列表，再画：画的过程中点击会改 `st`，不能同时借着它遍历
    struct Line {
        rel: String,
        name: String,
        depth: usize,
        is_dir: bool,
        expanded: bool,
    }
    fn walk(host: &RemoteHost, st: &TabState, pid: &str, dir: &str, depth: usize, out: &mut Vec<Line>) {
        let Some(entries) = host.dirs.get(&(pid.to_string(), dir.to_string())) else { return };
        let mut sorted: Vec<_> = entries.iter().collect();
        sorted.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        for e in sorted {
            let rel = join(dir, &e.name);
            let expanded = e.is_dir && st.expanded.contains(&(pid.to_string(), rel.clone()));
            out.push(Line { rel: rel.clone(), name: e.name.clone(), depth, is_dir: e.is_dir, expanded });
            if expanded {
                walk(host, st, pid, &rel, depth + 1, out);
            }
        }
    }
    let mut lines = vec![];
    walk(host, st, pid, "", 0, &mut lines);
    if lines.is_empty() && !host.dirs.contains_key(&(pid.to_string(), String::new())) {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("正在读取文件…").small().color(panes::weak_color()));
        });
        return;
    }
    let mut clicked: Option<(String, bool)> = None;
    egui::ScrollArea::vertical().auto_shrink(false).id_salt("remote_tree").show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for l in &lines {
            let mut row = widgets::Row::new(&l.name);
            row.tree_entry = true;
            row.depth = l.depth;
            row.chevron = l.is_dir.then_some(l.expanded);
            row.selected = !l.is_dir && active.as_deref() == Some(l.rel.as_str());
            if widgets::row(ui, &row, &[]).response.clicked() {
                clicked = Some((l.rel.clone(), l.is_dir));
            }
        }
    });
    if let Some((rel, is_dir)) = clicked {
        if is_dir {
            let key = (pid.to_string(), rel.clone());
            if !st.expanded.remove(&key) {
                st.expanded.insert(key);
                ensure_dir(host, st, pid, &rel);
            }
        } else {
            open_file(host, st, notices, pid, &rel);
        }
    }
}

fn git_list(ui: &mut egui::Ui, host: &mut RemoteHost, st: &mut TabState, notices: &mut Vec<(String, bool)>, pid: &str, changes: &[(char, String)]) {
    if !host.git_status.contains_key(pid) {
        host.refresh_git(pid);
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("正在读取 git 状态…").small().color(panes::weak_color()));
        });
        return;
    }
    if changes.is_empty() {
        ui.label(RichText::new("没有未提交的改动").color(panes::weak_color()));
        return;
    }
    let all_active = matches!(&st.open, Some(Open::Diff { project, path: None }) if project == pid);
    let mut clicked: Option<Option<String>> = None;
    egui::ScrollArea::vertical().auto_shrink(false).id_salt("remote_git").show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut all = widgets::Row::new("全部改动");
        all.strong = true;
        all.selected = all_active;
        if widgets::row(ui, &all, &[]).response.clicked() {
            clicked = Some(None);
        }
        for (letter, path) in changes {
            let tone = status_tone(*letter);
            let l = letter.to_string();
            let name = path.rsplit('/').next().unwrap_or(path);
            let dir = path.strip_suffix(name).unwrap_or("").trim_end_matches('/');
            let mut row = widgets::Row::new(name);
            row.color = Some(panes::tone_color(tone));
            row.right = Some((&l, panes::tone_color(tone)));
            row.hint = (!dir.is_empty()).then_some(dir);
            row.selected = matches!(&st.open, Some(Open::Diff { project, path: Some(p) }) if project == pid && p == path);
            if widgets::row(ui, &row, &[]).response.clicked() {
                clicked = Some(Some(path.clone()));
            }
        }
    });
    if let Some(p) = clicked {
        open_diff(host, st, notices, pid, p.as_deref());
    }
}

// ───────────── 中栏 ─────────────

fn rebuild_cache(cache: &mut Option<ViewCache>, key: String, text: &str, rel: Option<&str>, diff: bool) {
    if cache.as_ref().is_some_and(|c| c.key == key) {
        return;
    }
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    let hl = if lines.len() <= MAX_HIGHLIGHT_LINES { rel.and_then(|r| highlight::highlight(r, &lines, diff)).unwrap_or_default() } else { vec![] };
    *cache = Some(ViewCache { key, lines, hl });
}

fn center_pane(ui: &mut egui::Ui, host: &mut RemoteHost, st: &mut TabState) {
    let Some(open) = st.open.clone() else {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.38).max(20.0));
            ui.label(RichText::new("从左边选一个文件或改动").color(panes::weak_color()));
            ui.label(RichText::new("右边是这台宿主机上的 AI 会话").small().color(panes::weak_color()));
        });
        return;
    };
    match open {
        Open::Diff { project, path } => {
            let title = path.clone().unwrap_or_else(|| "全部改动".into());
            widgets::breadcrumb(ui, &title);
            let Some(d) = host.diffs.get(&(project.clone(), path.clone())).cloned() else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("正在读取 diff…");
                });
                return;
            };
            if d.text.trim().is_empty() {
                ui.label(RichText::new("没有改动").color(panes::weak_color()));
                return;
            }
            if d.truncated {
                ui.label(RichText::new("diff 过大，只显示了前面一部分").small().color(panes::warn_color()));
            }
            rebuild_cache(&mut st.cache, format!("diff\0{project}\0{title}\0{}", d.text.len()), &d.text, path.as_deref(), true);
            let c = st.cache.as_ref().unwrap();
            panes::lines_view(ui, ("remote_diff", &project, &title), &c.lines, &c.hl, true);
        }
        Open::File { project, path } => {
            let key = (project.clone(), path.clone());
            let editing = st.edit.as_ref().is_some_and(|e| e.project == project && e.path == path);
            let mut start_edit = false;
            let mut save = false;
            let mut discard = false;
            let file = host.files.get(&key).cloned();
            let can_edit = file.as_ref().is_some_and(|f| !f.binary && !f.truncated && !f.rev.is_empty()) && is_markdown(&path);
            egui::containers::Sides::new().shrink_left().show(
                ui,
                |ui| widgets::breadcrumb(ui, &path),
                |ui| {
                    if editing {
                        let dirty = st.edit.as_ref().is_some_and(|e| e.dirty);
                        if ui.add_enabled(dirty, egui::Button::new("保存")).on_hover_text("⌘S / Ctrl+S").clicked() {
                            save = true;
                        }
                        if ui.button(if dirty { "放弃修改" } else { "退出编辑" }).clicked() {
                            discard = true;
                        }
                        if dirty {
                            ui.label(RichText::new("● 未保存").small().color(panes::warn_color()));
                        }
                    } else if can_edit && ui.button("编辑").clicked() {
                        start_edit = true;
                    }
                },
            );
            let Some(f) = file else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("正在读取文件…");
                });
                return;
            };
            if start_edit {
                st.edit = Some(EditBuf { project: project.clone(), path: path.clone(), text: f.text.clone(), rev: f.rev.clone(), dirty: false });
            }
            if discard {
                st.edit = None;
            }
            if let Some(e) = st.edit.as_mut().filter(|e| e.project == project && e.path == path) {
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) {
                    save = true;
                }
                if save && e.dirty {
                    host.write_file(&e.project, &e.path, &e.text, &e.rev);
                }
                egui::ScrollArea::vertical().auto_shrink(false).id_salt("remote_edit").show(ui, |ui| {
                    let r = ui.add_sized(ui.available_size(), egui::TextEdit::multiline(&mut e.text).code_editor().lock_focus(true));
                    if r.changed() {
                        e.dirty = true;
                    }
                });
                return;
            }
            if f.binary {
                ui.label(RichText::new(format!("二进制文件，{} 字节，不显示内容", f.size)).color(panes::weak_color()));
                return;
            }
            if f.truncated {
                ui.label(RichText::new(format!("文件较大（{} 字节），只显示前面一部分，不能编辑", f.size)).small().color(panes::warn_color()));
            }
            rebuild_cache(&mut st.cache, format!("file\0{project}\0{path}\0{}\0{}", f.rev, f.text.len()), &f.text, Some(&path), false);
            let c = st.cache.as_ref().unwrap();
            panes::lines_view(ui, ("remote_file", &project, &path), &c.lines, &c.hl, false);
        }
    }
}

// ───────────── 右栏：AI 会话 ─────────────

fn ai_pane(ui: &mut egui::Ui, host: &mut RemoteHost, st: &mut TabState) {
    let pid = st.project.clone();
    let proj_name = pid.as_ref().and_then(|id| host.projects.iter().find(|p| &p.id == id)).map(|p| p.name.clone());
    let active = host.attached_id();
    let (mut pick, mut create, mut kill_req) = (None, false, None);
    let sessions: Vec<_> = host.sessions.iter().map(|s| (s.id, s.name.clone(), s.running, s.attached)).collect();
    let externals = host.externals.clone();

    egui::containers::Sides::new().shrink_left().height(34.0).show(
        ui,
        |ui| {
            ui.add(egui::Label::new(RichText::new("AI 会话").strong()).truncate());
        },
        |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if !externals.is_empty() {
                ui.menu_button(RichText::new(format!("接管 ({})", externals.len())).small(), |ui| {
                    for e in &externals {
                        let (status, color) = match e.status {
                            ExternalStatus::Idle => ("空闲", green()),
                            ExternalStatus::Busy => ("忙", panes::warn_color()),
                            ExternalStatus::Unknown => ("状态未知", panes::weak_color()),
                        };
                        let short = e.cwd.rsplit('/').take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("/");
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&e.tool).strong());
                            ui.label(RichText::new(status).small().color(color));
                            ui.label(RichText::new(short).small().color(panes::weak_color())).on_hover_text(format!("pid {} · {} · {}", e.pid, e.tty, e.cwd));
                            match assess(e) {
                                Assess::Takeable { .. } => {
                                    if ui.small_button("接管…").clicked() {
                                        st.takeover = Some(e.clone());
                                        ui.close();
                                    }
                                }
                                Assess::Unavailable { no_mapping } => {
                                    let why = if no_mapping { "这个工具没有可靠的进程到会话映射" } else { "还没有保存的会话（刚打开，还没说过话）" };
                                    ui.label(RichText::new("无法接管").small().color(panes::weak_color())).on_hover_text(why);
                                }
                            }
                        });
                    }
                });
            }
            if ui.button("＋").on_hover_text(format!("在{}新建会话", proj_name.as_deref().map_or("宿主机默认目录", |_| "当前项目"))).clicked() {
                create = true;
            }
            if !sessions.is_empty() {
                ui.menu_button(format!("会话 ({})", sessions.len()), |ui| {
                    for (id, name, running, attached) in &sessions {
                        let badge = if *attached > 0 { format!(" +{attached}") } else { String::new() };
                        if ui.selectable_label(active == Some(*id), format!("{} {name}{badge}", if *running { "●" } else { "○" })).clicked() {
                            pick = Some(*id);
                            ui.close();
                        }
                    }
                    if let Some(id) = active {
                        ui.separator();
                        if ui.button(RichText::new("结束进程…").color(red())).clicked() {
                            kill_req = Some(id);
                            ui.close();
                        }
                    }
                });
            }
            egui::ComboBox::from_id_salt("remote_tool").width(96.0).selected_text(st.tool.clone()).show_ui(ui, |ui| {
                for n in &host.tools {
                    ui.selectable_value(&mut st.tool, n.clone(), n);
                }
            });
        },
    );
    if create && !st.tool.is_empty() {
        host.new_session(&st.tool, pid.as_deref(), 30, 100);
    }
    if let Some(id) = pick {
        if active != Some(id) {
            host.attach(id, 30, 100);
        }
    }
    if let Some(id) = kill_req {
        st.kill_confirm = Some(id);
    }
    if let Some(id) = st.kill_confirm {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("结束会话 {id}？正在运行的程序会被终止。")).small().color(red()));
            if ui.small_button("结束").clicked() {
                host.kill_session(id);
                st.kill_confirm = None;
            }
            if ui.small_button("取消").clicked() {
                st.kill_confirm = None;
            }
        });
    }
    ui.separator();

    let font = egui::FontId::monospace(14.0);
    match host.term.as_mut() {
        Some(t) => {
            // 路径点击：远程文件暂不支持从终端跳转，忽略
            let _ = terminal::show(t, ui, &font, true);
        }
        None => {
            ui.vertical_centered(|ui| {
                let space = ui.available_height();
                if space >= 146.0 {
                    ui.add_space((space - 136.0) * 0.40);
                    widgets::spark(ui);
                    ui.add_space(6.0);
                    ui.label(RichText::new("开始 AI 会话").size(17.0).strong());
                    ui.add(egui::Label::new(RichText::new(proj_name.as_deref().unwrap_or("未选择项目")).small().weak()).truncate());
                    ui.add_space(10.0);
                }
                let label = RichText::new("＋ 新建会话").color(Color32::WHITE);
                if ui.add_enabled(!st.tool.is_empty(), egui::Button::new(label).fill(widgets::ACCENT).min_size(egui::vec2(120.0, 32.0))).clicked() {
                    host.new_session(&st.tool, pid.as_deref(), 30, 100);
                }
                if !sessions.is_empty() {
                    ui.add_space(6.0);
                    ui.label(RichText::new("或在右上角“会话”里选一个已有的").small().color(panes::weak_color()));
                }
            });
        }
    }
}

fn takeover_dialog(ctx: &egui::Context, info: &ExternalInfo, decision: &mut Option<bool>) {
    let Assess::Takeable { caveats } = assess(info) else {
        *decision = Some(false);
        return;
    };
    let id = info.session_id.clone().unwrap_or_default();
    let cmd = if info.tool == "codex" { format!("{} resume {id}", info.tool) } else { format!("{} --resume {id}", info.tool) };
    widgets::dialog(ctx, "remote_takeover", &format!("接管 {}", info.tool), 460.0, |ui| {
        widgets::dialog_hint(ui, format!("pid {} · {} · {}", info.pid, info.tty, info.cwd));
        ui.label(format!("会结束那台宿主机上那个终端里的进程，并在它的后台用 `{cmd}` 继续同一个对话。只延续对话，不延续屏幕和进行中的工具调用。"));
        for c in &caveats {
            ui.label(RichText::new(format!("⚠ {}", caveat_text(*c, info))).color(panes::warn_color()));
        }
        widgets::dialog_actions(ui, |ui| {
            let label = "接管并结束原进程";
            let clicked = if caveats.is_empty() { widgets::primary_button(ui, label) } else { widgets::danger_button(ui, label) }.clicked();
            if clicked {
                *decision = Some(true);
            }
            if widgets::secondary_button(ui, "取消").clicked() {
                *decision = Some(false);
            }
        });
    });
    if decision.is_none() && widgets::escape_pressed(ctx) {
        *decision = Some(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_lines_parse_letters_and_paths() {
        assert_eq!(parse_status_line("## main...origin/main"), None);
        assert_eq!(parse_status_line(" M src/main.rs"), Some(('M', "src/main.rs".into())));
        assert_eq!(parse_status_line("M  a.txt"), Some(('M', "a.txt".into())));
        assert_eq!(parse_status_line("A  new.md"), Some(('A', "new.md".into())));
        assert_eq!(parse_status_line(" D gone.rs"), Some(('D', "gone.rs".into())));
        assert_eq!(parse_status_line("?? notes.txt"), Some(('?', "notes.txt".into())));
        assert_eq!(parse_status_line("R  old.rs -> new.rs"), Some(('R', "new.rs".into())));
        assert_eq!(parse_status_line("UU conflict.rs"), Some(('U', "conflict.rs".into())));
        assert_eq!(parse_status_line("?? \"带 空格.md\""), Some(('?', "带 空格.md".into())));
    }

    #[test]
    fn only_markdown_files_are_editable() {
        assert!(is_markdown("README.md") && is_markdown("docs/A.MARKDOWN"));
        assert!(!is_markdown("src/main.rs") && !is_markdown("notes.mdx"));
    }

    #[test]
    fn paths_join_without_a_leading_slash() {
        assert_eq!(join("", "a"), "a");
        assert_eq!(join("src", "main.rs"), "src/main.rs");
    }

    /// 选目录对话框的整条路径：浏览、新建文件夹并自动进入、勾选 git init、打开为项目。真实 server 与宿主机。
    #[cfg(unix)]
    #[test]
    fn the_folder_picker_browses_creates_a_folder_and_opens_it_as_a_project() {
        use rd_workbench::testkit;
        let w = testkit::world("picker");
        let ctx = egui::Context::default();
        let mut ui = RemoteUi::new(std::sync::Arc::new(|| {}));
        ui.set_cfg(ClientCfg { server: w.url.clone(), pin: None, key_path: w.dir.join("picker-client.key"), device_name: "测试 Mac · 桌面端".into() });
        ui.open_picker();
        let entry = testkit::login(&w, ui.remote.as_ref().unwrap());
        ui.dialog = None;
        ui.open_host(entry);
        let mut frame = |ui: &mut RemoteUi| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |u| {
                ui.pump();
                ui.show(u);
            });
            out.textures_delta.clear();
        };
        let until = |ui: &mut RemoteUi, frame: &mut dyn FnMut(&mut RemoteUi), what: &str, mut f: &mut dyn FnMut(&mut RemoteUi) -> bool| {
            let end = Instant::now() + testkit::TMO;
            loop {
                frame(ui);
                if f(ui) {
                    return;
                }
                assert!(Instant::now() < end, "等待超时：{what}");
                std::thread::sleep(Duration::from_millis(15));
            }
        };
        until(&mut ui, &mut frame, "连接就绪", &mut |u| u.host.as_ref().is_some_and(|h| h.status == Status::Ready && h.projects_loaded));
        let base = w.dir.canonicalize().unwrap().to_string_lossy().into_owned();

        // 打开对话框：从对端主目录开始
        {
            let (host, st) = (ui.host.as_mut().unwrap(), &mut ui.tabs[0].st);
            open_picker(host, st);
        }
        until(&mut ui, &mut frame, "主目录列表", &mut |u| u.host.as_ref().unwrap().browse.is_some() && !u.tabs[0].st.picker.as_ref().unwrap().synced.is_empty());
        assert_eq!(ui.tabs[0].st.picker.as_ref().unwrap().input, ui.host.as_ref().unwrap().browse.as_ref().unwrap().home, "路径栏显示当前目录");

        // 进入测试目录，新建文件夹：新目录自动进入，并默认勾上 git init
        ui.host.as_ref().unwrap().browse_dir(&base, false);
        until(&mut ui, &mut frame, "进入测试目录", &mut |u| u.tabs[0].st.picker.as_ref().unwrap().synced == base);
        {
            let (host, st) = (ui.host.as_ref().unwrap(), &mut ui.tabs[0].st);
            let pk = st.picker.as_mut().unwrap();
            pk.new_name = "fresh-app".into();
            start_create(host, pk, &base);
        }
        let fresh = std::path::Path::new(&base).join("fresh-app").to_string_lossy().into_owned();
        until(&mut ui, &mut frame, "自动进入新目录", &mut |u| u.tabs[0].st.picker.as_ref().unwrap().synced == fresh);
        let pk = ui.tabs[0].st.picker.as_ref().unwrap();
        assert!(pk.init_git && pk.pending_enter.is_none() && pk.new_name.is_empty());
        assert!(!ui.host.as_ref().unwrap().browse.as_ref().unwrap().is_git);

        // 打开为项目：对话框关闭，新项目被选中，目录里有 .git
        {
            let (host, st) = (ui.host.as_ref().unwrap(), &mut ui.tabs[0].st);
            start_open(host, st.picker.as_mut().unwrap(), &fresh, false);
        }
        until(&mut ui, &mut frame, "对话框关闭并选中新项目", &mut |u| u.tabs[0].st.picker.is_none() && u.tabs[0].st.project.is_some());
        let id = ui.tabs[0].st.project.clone().unwrap();
        until(&mut ui, &mut frame, "项目列表含新项目", &mut |u| u.host.as_ref().unwrap().projects.iter().any(|p| p.id == id && p.name == "fresh-app"));
        assert!(std::path::Path::new(&fresh).join(".git").exists());
        let _ = std::fs::remove_dir_all(&w.dir);
    }
}
