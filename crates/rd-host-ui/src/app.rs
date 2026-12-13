use crate::{fonts, panes, terminal, widgets};
use eframe::egui::{self, Color32, RichText};
use rd_core::account::format_device_code;
use rd_core::proto::{ExternalInfo, ExternalStatus};
use rd_host::status::{now_unix, AccountState, EventKind, HostStatus, LinkState};
use rd_workbench::{
    engine::Running,
    layout::{self, Mode, Pane, GUI_BREAKPOINTS},
    settings::{self, Settings},
    terminals::{assess, Assess, Caveat, Terminals},
    workbench::{Side, Workbench},
    Notify,
};
use std::{path::PathBuf, sync::Arc, time::Duration};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Confirm {
    Stop,
    Quit,
    Leave,
    Restart,
}

pub struct App {
    dir: PathBuf,
    /// 已保存的、当前运行所用的配置
    saved: Settings,
    /// 设置面板里正在编辑的
    draft: Settings,
    root_input: String,
    running: Option<Running>,
    cjk: bool,
    /// (内容, 是否错误)
    message: Option<(String, bool)>,
    confirm: Option<Confirm>,
    allow_close: bool,
    wb: Workbench,
    terms: Terminals,
    side: Side,
    /// 窄窗口一次只显示一栏，宽窗口里表示键盘焦点所在的栏
    focus: Pane,
    show_host: bool,
    ui_state: panes::UiState,
    /// 正在确认要不要接管的外部进程
    takeover: Option<ExternalInfo>,
    /// 系统托盘图标（仅 Windows）：关窗后宿主机在后台继续运行，托盘是唯一入口
    #[cfg(windows)]
    tray: Option<crate::tray::Tray>,
    /// 已经处理过的“再次启动请求显示窗口”的次数（单实例唤醒，仅 Windows）
    #[cfg(windows)]
    seen_show_requests: u64,
    /// 上一次设置的托盘提示文字（相同就不再调用系统接口）
    #[cfg(windows)]
    tooltip_cache: String,
    /// 窄窗口里侧栏单独占满窗口、没有图标栏，要在侧栏顶上放文字切换
    explorer_tabs_inline: bool,
    /// 最近一帧左、右栏的宽度（测试用）
    #[cfg(test)]
    panel_widths: (f32, f32),
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Self::with_dir(&cc.egui_ctx, settings::dir())
    }

    /// 用任意 egui 上下文和配置目录创建（测试里不开窗口也能跑界面）。
    pub fn with_dir(ctx: &egui::Context, dir: PathBuf) -> Self {
        let cjk = fonts::install_cjk(ctx);
        let (saved, load_error) = match Settings::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Settings::default(), Some(format!("{e:#}"))),
        };
        let notify: Notify = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };
        let wb = Workbench::new(saved.effective_roots(), cjk, notify.clone());
        let show_host = saved.server.is_empty(); // 第一次使用：先去填服务器地址
        let mut app = Self {
            dir,
            draft: saved.clone(),
            saved,
            root_input: String::new(),
            running: None,
            cjk,
            message: None,
            confirm: None,
            allow_close: false,
            wb,
            terms: Terminals::new(notify),
            side: Side::Files,
            focus: Pane::Terminal,
            show_host,
            ui_state: panes::UiState::default(),
            takeover: None,
            #[cfg(windows)]
            tray: None,
            #[cfg(windows)]
            seen_show_requests: 0,
            #[cfg(windows)]
            tooltip_cache: String::new(),
            explorer_tabs_inline: false,
            #[cfg(test)]
            panel_widths: (0.0, 0.0),
        };
        // 自启键值自愈：程序挪位置 / 重编译后，Run 键自动跟上当前 exe（键已正确就不动）
        #[cfg(windows)]
        if app.saved.auto_launch {
            if let Ok(exe) = std::env::current_exe() {
                if !crate::autostart::is_enabled(&exe) {
                    let _ = crate::autostart::set(true);
                }
            }
        }
        match load_error {
            Some(e) => app.message = Some((e, true)),
            None if app.saved.auto_start => app.start(ctx),
            None => {}
        }
        // 托盘（主线程创建：Windows 上托盘窗口的消息由本线程的事件循环分发）。
        // 失败只告警——托盘不是引擎的一部分，顶多没有后台入口。
        #[cfg(windows)]
        {
            match crate::tray::build("RustDev 宿主机") {
                Ok(t) => app.tray = Some(t),
                Err(e) => eprintln!("warning: tray icon unavailable: {e:#}"),
            }
            // 事件到来时立刻请求重绘；layout 每帧 drain 全局事件通道
            let ctx2 = ctx.clone();
            tray_icon::TrayIconEvent::set_event_handler(Some(move |_e| ctx2.request_repaint()));
            let ctx3 = ctx.clone();
            tray_icon::menu::MenuEvent::set_event_handler(Some(move |_e| ctx3.request_repaint()));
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
        self.wb.set_roots(s.effective_roots());
        match Running::start(&self.dir, &s, move || ctx.request_repaint()) {
            Ok(r) => {
                self.running = Some(r);
                self.message = None;
            }
            Err(e) => {
                self.message = Some((format!("{e:#}"), true));
                self.show_host = true;
            }
        }
    }

    fn stop(&mut self) {
        if let Some(r) = self.running.take() {
            r.stop();
        }
    }

    /// 停止会影响正在用的人：有客户端连着或会话在跑。
    fn busy(&self) -> bool {
        self.wb.has_unsaved() || self.running.as_ref().is_some_and(|r| r.running_sessions() > 0 || !r.status().devices.is_empty())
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
            EventKind::LinkUp => if z { "已连接服务器" } else { "Connected to server" }.into(),
            EventKind::LinkDown(e) => if z { format!("与服务器断开：{e}") } else { format!("Disconnected: {e}") },
            EventKind::CodeIssued => if z { "已生成新的设备码" } else { "New device code issued" }.into(),
            EventKind::Joined(c) => if z { format!("已加入账号 {c}") } else { format!("Joined account {c}") },
            EventKind::Left => if z { "已退出账号" } else { "Left the account" }.into(),
            EventKind::DeviceConnected { fingerprint } => if z { format!("设备连接：{fingerprint}") } else { format!("Device connected: {fingerprint}") },
            EventKind::DeviceDisconnected { fingerprint } => if z { format!("设备断开：{fingerprint}") } else { format!("Device disconnected: {fingerprint}") },
            EventKind::DeviceRejected { fingerprint } => if z { format!("拒绝了未授权的设备：{fingerprint}") } else { format!("Rejected unauthorized device: {fingerprint}") },
            EventKind::Error(e) => if z { format!("出错：{e}") } else { format!("Error: {e}") },
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, status: Option<&HostStatus>) {
        ui.horizontal_wrapped(|ui| {
            let (color, text) = match status.map(|s| &s.link) {
                None => (Color32::GRAY, self.t("未运行", "Stopped").to_string()),
                Some(LinkState::Connecting) => (Color32::from_rgb(230, 180, 40), self.t("正在连接…", "Connecting…").to_string()),
                Some(LinkState::Connected) => (Color32::from_rgb(60, 190, 100), self.t("已连接", "Connected").to_string()),
                Some(LinkState::Offline { retry_secs, .. }) => (Color32::from_rgb(220, 80, 70), if self.cjk { format!("离线，{retry_secs} 秒后重试") } else { format!("Offline, retry in {retry_secs}s") }),
            };
            ui.label(RichText::new("●").color(color).size(16.0));
            ui.label(RichText::new(text).strong());
            // 还没加入账号时，设备码一直放在顶栏，不必去开设置
            if let Some(code) = status.and_then(|s| s.code.as_ref()) {
                ui.label(RichText::new(self.t("设备码", "Code")).small().color(Color32::GRAY));
                ui.label(RichText::new(format_device_code(&code.code)).monospace().strong().size(16.0));
                if ui.small_button(self.t("复制", "Copy")).clicked() {
                    ui.ctx().copy_text(code.code.clone());
                }
            } else if let Some(AccountState::Joined { contact }) = status.map(|s| &s.account) {
                ui.label(RichText::new(contact).small().color(Color32::GRAY));
            }
            if self.running.is_some() {
                if ui.button(self.t("停止", "Stop")).clicked() {
                    if self.busy() {
                        self.confirm = Some(Confirm::Stop);
                    } else {
                        self.stop();
                    }
                }
            } else if ui.button(self.t("启动", "Start")).clicked() {
                let ctx = ui.ctx().clone();
                self.start(&ctx);
            }
            let host_label = self.t("宿主机", "Host");
            ui.toggle_value(&mut self.show_host, host_label);
        });
        if let Some(LinkState::Offline { error, .. }) = status.map(|s| &s.link) {
            ui.label(RichText::new(error).small().color(Color32::GRAY));
        }
    }

    fn account_panel(&mut self, ui: &mut egui::Ui, status: &HostStatus) {
        ui.group(|ui| {
            ui.set_width(ui.available_width());
            match (&status.account, &status.code) {
                (AccountState::Joined { contact }, _) => {
                    ui.label(RichText::new(self.t("已加入账号", "Joined account")).small().color(Color32::GRAY));
                    ui.label(RichText::new(contact).size(20.0).strong());
                    ui.label(self.t("用同一账号登录手机 App，即可在“我的宿主机”里连接本机。", "Sign in to the phone app with the same account to connect to this host."));
                    if ui.button(self.t("退出账号", "Leave account")).clicked() {
                        self.confirm = Some(Confirm::Leave);
                    }
                }
                (_, Some(code)) => {
                    ui.label(RichText::new(self.t("设备码", "Device code")).small().color(Color32::GRAY));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format_device_code(&code.code)).monospace().size(46.0).strong());
                        if ui.button(self.t("复制", "Copy")).clicked() {
                            ui.ctx().copy_text(code.code.clone());
                        }
                    });
                    let left = code.expires_unix.saturating_sub(now_unix());
                    ui.label(if self.cjk { format!("{}:{:02} 后失效，之后会自动换新码", left / 60, left % 60) } else { format!("Expires in {}:{:02}, then a new code is issued", left / 60, left % 60) });
                    ui.label(self.t("在已登录的手机 App 里选择“添加宿主机”，输入上面的数字。", "In the signed-in phone app choose “Add host” and enter these digits."));
                    if ui.small_button(self.t("换一个新码", "New code")).clicked() {
                        if let Some(r) = &self.running {
                            r.state.new_code();
                        }
                    }
                }
                (AccountState::NotJoined, None) | (AccountState::Unknown, None) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(self.t("正在向服务器申请设备码…", "Requesting a device code…"));
                    });
                }
            }
        });
    }

    fn devices_panel(&self, ui: &mut egui::Ui, status: &HostStatus) {
        if let Some(r) = &self.running {
            let tools = r.state.tools.names().join("、");
            ui.label(RichText::new(if self.cjk { format!("可用工具：{tools}") } else { format!("Tools: {tools}") }).small().color(Color32::GRAY));
        }
        let sessions = self.running.as_ref().map_or(0, |r| r.running_sessions());
        ui.label(RichText::new(if self.cjk { format!("已连接的设备（{}）　运行中的会话 {}", status.devices.len(), sessions) } else { format!("Connected devices ({})   running sessions {}", status.devices.len(), sessions) }).strong());
        if status.devices.is_empty() {
            ui.label(RichText::new(self.t("没有设备连接", "No device connected")).color(Color32::GRAY));
        }
        for d in &status.devices {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&d.fingerprint).monospace());
                ui.label(RichText::new(self.ago(d.since_unix)).small().color(Color32::GRAY));
            });
        }
    }

    fn events_panel(&self, ui: &mut egui::Ui, status: &HostStatus) {
        egui::CollapsingHeader::new(self.t("活动", "Activity")).default_open(false).show(ui, |ui| {
            if status.events.is_empty() {
                ui.label(RichText::new(self.t("暂无", "Nothing yet")).color(Color32::GRAY));
            }
            for e in status.events.iter().rev() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(self.ago(e.at_unix)).small().color(Color32::GRAY));
                    ui.label(self.event_text(&e.kind));
                });
            }
        });
    }

    fn settings_panel(&mut self, ui: &mut egui::Ui) {
        let title = self.t("设置", "Settings");
        egui::CollapsingHeader::new(title).default_open(self.running.is_none()).show(ui, |ui| {
            let (l_name, l_home, l_roots, l_server, l_pin, l_auto) = (
                self.t("设备名", "Device name"),
                self.t("使用用户家目录作为项目目录", "Use the home folder as project root"),
                self.t("其他项目目录", "More project folders"),
                self.t("服务器地址", "Server URL"),
                self.t("服务器指纹（留空则不校验）", "Server fingerprint (empty = don't pin)"),
                self.t("打开本程序时自动启动", "Start automatically when this app opens"),
            );
            egui::Grid::new("settings").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                ui.label(l_name);
                ui.add(egui::TextEdit::singleline(&mut self.draft.device_name).desired_width(280.0));
                ui.end_row();
            });
            ui.checkbox(&mut self.draft.use_home_root, l_home);
            if self.draft.use_home_root {
                if let Some(h) = settings::home() {
                    ui.label(RichText::new(h.display().to_string()).small().color(Color32::GRAY));
                }
            }
            ui.label(l_roots);
            let mut remove = None;
            for (i, r) in self.draft.roots.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui.small_button("✕").clicked() {
                        remove = Some(i);
                    }
                    ui.label(r);
                });
            }
            if let Some(i) = remove {
                self.draft.roots.remove(i);
            }
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.root_input).desired_width(220.0).hint_text("/path/to/projects"));
                if ui.button(self.t("添加", "Add")).clicked() && !self.root_input.trim().is_empty() {
                    self.draft.roots.push(std::mem::take(&mut self.root_input));
                }
                if ui.button(self.t("选择…", "Browse…")).clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        self.draft.roots.push(p.display().to_string());
                    }
                }
            });
            ui.checkbox(&mut self.draft.auto_start, l_auto);
            #[cfg(windows)]
            {
                let l_launch = self.t("开机时自动运行宿主机", "Launch the host at Windows sign-in");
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
            ui.horizontal(|ui| {
                let label = if self.running.is_some() { self.t("保存并重启", "Save & restart") } else { self.t("保存", "Save") };
                if ui.add_enabled(changed, egui::Button::new(label)).clicked() {
                    let mut d = self.draft.clone();
                    match d.validate() {
                        Err(e) => self.message = Some((format!("{e:#}"), true)),
                        Ok(()) => {
                            if self.running.is_some() && self.busy() {
                                self.confirm = Some(Confirm::Restart);
                            } else {
                                self.apply_draft(ui.ctx());
                            }
                        }
                    }
                }
                if ui.add_enabled(changed, egui::Button::new(self.t("还原", "Revert"))).clicked() {
                    self.draft = self.saved.clone();
                }
            });
            ui.label(RichText::new(if self.cjk { format!("配置与密钥目录：{}", self.dir.display()) } else { format!("Config & key folder: {}", self.dir.display()) }).small().color(Color32::GRAY));
        });
    }

    /// 校验并保存草稿；正在运行就按新配置重启。
    fn apply_draft(&mut self, ctx: &egui::Context) {
        let mut d = self.draft.clone();
        if let Err(e) = d.validate() {
            self.message = Some((format!("{e:#}"), true));
            return;
        }
        if let Err(e) = d.save(&self.dir) {
            self.message = Some((format!("{e:#}"), true));
            return;
        }
        // 开机自启键：保存后同步写入 / 删除；失败只提示，不阻断配置保存
        #[cfg(windows)]
        {
            let was = self.saved.auto_launch;
            if d.auto_launch {
                if let Err(e) = crate::autostart::set(true) {
                    self.message = Some((format!("开机自启设置失败：{e:#}"), true));
                }
            } else if was {
                let _ = crate::autostart::set(false);
            }
        }
        let was_running = self.running.is_some();
        self.wb.set_roots(d.effective_roots());
        self.stop();
        self.draft = d.clone();
        self.saved = d;
        if was_running {
            self.start(ctx);
        }
        if self.message.as_ref().is_none_or(|m| !m.1) {
            self.message = Some((self.t("已保存", "Saved").to_string(), false));
        }
    }

    /// 从托盘或单实例唤醒请求还原窗口。
    #[cfg(windows)]
    fn show_window(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    /// 托盘菜单「退出宿主机」：有人用时（或有未保存的修改）先亮窗，复用现有确认框。
    #[cfg(windows)]
    fn quit_from_tray(&mut self, ctx: &egui::Context) {
        if self.busy() {
            self.show_window(ctx);
            self.confirm = Some(Confirm::Quit);
        } else {
            self.stop();
            self.allow_close = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = self.confirm else { return };
        let (title, body) = match c {
            Confirm::Stop => (self.t("停止宿主机？", "Stop the host?"), self.t("有设备连着或会话在运行，停止会结束它们。", "Devices are connected or sessions are running; stopping ends them.")),
            Confirm::Restart => (self.t("保存并重启？", "Save and restart?"), self.t("重启会结束正在运行的会话，已连接的设备需要重新连接。", "Restarting ends running sessions; connected devices must reconnect.")),
            Confirm::Quit => (
                self.t("退出并停止宿主机？", "Quit and stop the host?"),
                if self.wb.has_unsaved() { self.t("关闭窗口会停止宿主机、结束所有会话，并丢掉未保存的修改。", "Closing the window stops the host, ends all sessions and loses unsaved edits.") } else { self.t("关闭窗口会停止宿主机，并结束所有会话。", "Closing the window stops the host and ends all sessions.") },
            ),
            Confirm::Leave => (self.t("退出账号？", "Leave the account?"), self.t("手机将不能再通过账号连接本机，直到用新的设备码重新加入。", "Phones can no longer reach this host through the account until it joins again with a new code.")),
        };
        let mut decision = None;
        egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.label(body);
            ui.horizontal(|ui| {
                if ui.button(self.t("取消", "Cancel")).clicked() {
                    decision = Some(false);
                }
                if ui.button(RichText::new(self.t("确定", "OK")).color(Color32::from_rgb(230, 100, 90))).clicked() {
                    decision = Some(true);
                }
            });
        });
        match decision {
            Some(true) => {
                self.confirm = None;
                match c {
                    Confirm::Stop => self.stop(),
                    Confirm::Restart => self.apply_draft(ctx),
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
                }
            }
            Some(false) => self.confirm = None,
            None => {}
        }
    }
}

impl App {
    fn pane_name(&self, p: Pane) -> &'static str {
        match p {
            Pane::Explorer => self.t("文件", "Files"),
            Pane::Viewer => self.t("查看", "View"),
            Pane::Terminal => self.t("终端", "Terminal"),
        }
    }

    fn draw_pane(&mut self, pane: Pane, ui: &mut egui::Ui) {
        match pane {
            Pane::Explorer => panes::explorer(&mut self.wb, &mut self.side, &mut self.ui_state, ui, self.explorer_tabs_inline),
            Pane::Viewer => panes::viewer(&mut self.wb, &mut self.ui_state, ui),
            Pane::Terminal => self.terminal_pane(ui),
        }
    }

    /// 右栏：选工具、新建会话、会话列表，下面是终端。
    fn terminal_pane(&mut self, ui: &mut egui::Ui) {
        let Some(host) = self.running.as_ref().map(|r| r.state.clone()) else {
            ui.label(RichText::new(self.t("宿主机没有运行。点顶栏的“启动”后，这里可以开 AI 会话，手机也能一起用。", "The host is not running. Press Start, then you can open AI sessions here and use them from the phone too.")).color(Color32::GRAY));
            return;
        };
        self.terms.ensure_tool(&host);
        let names = Terminals::tool_names(&host);
        let ai_found = names.iter().any(|n| rd_workbench::AI_TOOLS.contains(&n.as_str()));
        let (l_new, l_tool) = (self.t("新会话", "New session"), self.t("工具", "Tool"));
        let cwd = self.wb.project_dir();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(l_tool).small().color(Color32::GRAY));
            egui::ComboBox::from_id_salt("tool").selected_text(self.terms.tool.clone()).show_ui(ui, |ui| {
                for n in &names {
                    ui.selectable_value(&mut self.terms.tool, n.clone(), n);
                }
            });
            if ui.button(format!("＋ {l_new}")).clicked() {
                self.terms.create(&host, cwd.clone());
            }
        });
        if let Some(d) = &cwd {
            ui.label(RichText::new(d.display().to_string()).small().color(Color32::GRAY));
        }
        if !ai_found {
            ui.label(RichText::new(self.t("没有在 PATH 里找到 claude、codex、agy、codebuddy；可以在 tools.toml 里登记，或先装好后重启宿主机。", "claude, codex, agy and codebuddy were not found on PATH; install one and restart the host, or register it in tools.toml.")).small().color(Color32::from_rgb(226, 192, 141)));
        }
        if let Some(e) = &self.terms.error {
            ui.label(RichText::new(e).small().color(Color32::from_rgb(230, 100, 90)));
        }
        // 会话列表：名称、是否在运行、挂接数（含手机）
        let active = self.terms.active_id();
        let (mut pick, mut close) = (None, None);
        ui.horizontal_wrapped(|ui| {
            for s in Terminals::sessions(&host) {
                let dot = if s.running { "●" } else { "○" };
                let phones = if s.attached > 1 || (s.attached == 1 && active != Some(s.id)) { format!(" 📱{}", s.attached - usize::from(active == Some(s.id))) } else { String::new() };
                if ui.selectable_label(active == Some(s.id), format!("{dot} {}#{}{phones}", s.name, s.id)).clicked() {
                    pick = Some(s.id);
                }
                if ui.small_button("✕").clicked() {
                    close = Some(s.id);
                }
            }
        });
        if let Some(id) = pick {
            self.terms.attach(id, &host);
        }
        if let Some(id) = close {
            self.terms.close(id, &host);
        }
        self.external_section(ui);
        ui.separator();
        let font = egui::FontId::monospace(13.0);
        match self.terms.active() {
            Some(t) => terminal::show(t, ui, &font),
            None => {
                ui.label(RichText::new(self.t("选一个会话，或点“新会话”。手机端的会话列表里能看到这里开的会话，两端可以同时操作。", "Pick a session or press New session. Sessions started here also show up on the phone, and both can type.")).color(Color32::GRAY));
            }
        };
    }

    /// 别的终端里正在运行的 claude / codex / codebuddy / agy：列出来，能接管的可以接过来继续同一个对话。
    fn external_section(&mut self, ui: &mut egui::Ui) {
        if let Some(t) = &self.terms.taking {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(if self.cjk { format!("正在接管 {t}…（等原进程退出）") } else { format!("Taking over {t}… (waiting for it to exit)") }).small());
            });
        }
        let list = self.terms.externals().to_vec();
        if list.is_empty() {
            return;
        }
        let title = format!("{} ({})", self.t("本机其他终端里的 AI 工具", "AI tools in other terminals"), list.len());
        egui::CollapsingHeader::new(title).default_open(true).show(ui, |ui| {
            for e in &list {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&e.tool).strong());
                    let (status, color) = match e.status {
                        ExternalStatus::Idle => (self.t("空闲", "idle"), Color32::from_rgb(60, 190, 100)),
                        ExternalStatus::Busy => (self.t("忙", "busy"), Color32::from_rgb(230, 180, 40)),
                        ExternalStatus::Unknown => (self.t("状态未知", "status unknown"), Color32::GRAY),
                    };
                    ui.label(RichText::new(status).small().color(color));
                    let short = e.cwd.rsplit('/').take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("/");
                    ui.add(egui::Label::new(RichText::new(short).small().color(Color32::GRAY)).truncate()).on_hover_text(format!("pid {} · {} · {}", e.pid, e.tty, e.cwd));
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
                            ui.label(RichText::new(self.t("无法接管", "can't take over")).small().color(Color32::GRAY)).on_hover_text(why);
                        }
                    }
                });
            }
        });
    }

    fn caveat_text(&self, c: Caveat, e: &ExternalInfo) -> String {
        let id8: String = e.session_id.as_deref().unwrap_or("").chars().take(8).collect();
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
        let Some(info) = self.takeover.clone() else { return };
        let Assess::Takeable { caveats } = assess(&info) else {
            self.takeover = None;
            return;
        };
        let id = info.session_id.clone().unwrap_or_default();
        let cmd = if info.tool == "codex" { format!("{} resume {id}", info.tool) } else { format!("{} --resume {id}", info.tool) };
        let mut decision = None;
        egui::Window::new(if self.cjk { format!("接管 {}", info.tool) } else { format!("Take over {}", info.tool) }).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).max_width(440.0).show(ctx, |ui| {
            ui.label(RichText::new(format!("pid {} · {} · {}", info.pid, info.tty, info.cwd)).small().color(Color32::GRAY));
            ui.label(if self.cjk { format!("会结束那个终端里的进程，并在这里用 `{cmd}` 继续同一个对话。只延续对话，不延续屏幕和进行中的工具调用；手机端也能看到并一起操作。") } else { format!("This ends the process in that terminal and continues the same conversation here with `{cmd}`. Only the conversation continues, not the screen or in-flight tool calls; the phone can see and use it too.") });
            for c in &caveats {
                ui.label(RichText::new(format!("⚠ {}", self.caveat_text(*c, &info))).color(Color32::from_rgb(230, 180, 40)));
            }
            ui.label(RichText::new(self.t("原来的启动参数（例如 --dangerously-skip-permissions）不会带过来，接管后按这里登记的工具参数启动。", "Original launch flags (e.g. --dangerously-skip-permissions) are not carried over; the tool starts with the arguments registered here.")).small().color(Color32::GRAY));
            ui.horizontal(|ui| {
                if ui.button(self.t("取消", "Cancel")).clicked() {
                    decision = Some(false);
                }
                let label = RichText::new(self.t("接管并结束原进程", "Take over and end the original"));
                if ui.button(if caveats.is_empty() { label } else { label.color(Color32::from_rgb(230, 100, 90)) }).clicked() {
                    decision = Some(true);
                }
            });
        });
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
        let mut open = self.show_host;
        let max_w = (ctx.content_rect().width() - 16.0).max(280.0);
        egui::Window::new(self.t("宿主机", "Host")).open(&mut open).default_width(460.0_f32.min(max_w)).max_width(max_w).max_height((ctx.content_rect().height() - 16.0).max(240.0)).show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                if let Some((m, is_err)) = self.message.clone() {
                    ui.label(RichText::new(m).color(if is_err { Color32::from_rgb(230, 100, 90) } else { Color32::from_rgb(60, 190, 100) }));
                    ui.add_space(6.0);
                }
                if let Some(st) = status {
                    if st.link == LinkState::Connected {
                        self.account_panel(ui, st);
                    }
                    ui.add_space(8.0);
                    self.devices_panel(ui, st);
                    ui.add_space(8.0);
                    self.events_panel(ui, st);
                } else {
                    ui.label(RichText::new(self.t("宿主机没有运行。点顶栏的“启动”，手机才能连接本机。", "The host is not running. Press Start so phones can connect.")).color(Color32::GRAY));
                }
                ui.add_space(8.0);
                ui.separator();
                self.settings_panel(ui);
            });
        });
        self.show_host = open;
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.layout(ui);
    }
}

impl App {
    fn layout(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            #[cfg(windows)]
            {
                // 关窗 = 隐藏到后台：引擎（会话、连接、管道）继续跑，托盘图标是唯一入口
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
            #[cfg(not(windows))]
            {
                // 关窗口会停掉宿主机；有人在用时先确认
                if self.busy() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    self.confirm = Some(Confirm::Quit);
                } else {
                    self.stop();
                }
            }
        }
        // 倒计时、会话数没有事件通知，每秒刷新一次
        // 编辑缓冲的高亮还在重算时刷新得快一点，颜色尽快出现
        ctx.request_repaint_after(if self.wb.wants_fast_tick() { Duration::from_millis(150) } else { Duration::from_secs(1) });
        self.wb.tick();
        self.terms.sync(self.running.as_ref().map(|r| &*r.state));

        let status = self.running.as_ref().map(|r| r.status());
        // 托盘与单实例唤醒（仅 Windows）
        #[cfg(windows)]
        {
            // 第二次启动的进程经管道请求显示窗口
            if let Some(st) = &status {
                if st.show_requests != self.seen_show_requests {
                    self.seen_show_requests = st.show_requests;
                    self.show_window(&ctx);
                }
            }
            // 托盘单击 / 双击 = 打开界面
            while let Ok(ev) = tray_icon::TrayIconEvent::receiver().try_recv() {
                if crate::tray::is_open_click(&ev) {
                    self.show_window(&ctx);
                }
            }
            // 托盘菜单
            while let Ok(ev) = tray_icon::menu::MenuEvent::receiver().try_recv() {
                let action = self.tray.as_ref().and_then(|t| t.action_for(&ev));
                match action {
                    Some(crate::tray::TrayAction::Show) => self.show_window(&ctx),
                    Some(crate::tray::TrayAction::Quit) => self.quit_from_tray(&ctx),
                    None => {}
                }
            }
            // tooltip 随状态更新；与缓存相同就不动（set_tooltip 是一次 Shell_NotifyIcon 调用）
            let tip = match status.as_ref().map(|s| &s.link) {
                None => "RustDev 宿主机：未运行",
                Some(LinkState::Connecting) => "RustDev 宿主机：正在连接…",
                Some(LinkState::Connected) => "RustDev 宿主机：已连接，后台运行中",
                Some(LinkState::Offline { .. }) => "RustDev 宿主机：离线，后台运行中",
            };
            if self.tooltip_cache != tip {
                if let Some(t) = &self.tray {
                    if t.set_tooltip(tip).is_ok() {
                        self.tooltip_cache = tip.to_string();
                    }
                }
            }
        }
        let width = ctx.content_rect().width();
        let mode = layout::mode(width, GUI_BREAKPOINTS);
        let shown = layout::visible(mode, self.focus);
        // 切换后保证焦点所在的栏可见（窗口拖宽拖窄时）
        if !shown.contains(&self.focus) {
            self.focus = shown[0];
        }

        egui::Panel::top("top").show(ui, |ui| {
            self.header(ui, status.as_ref());
            if mode != Mode::Wide {
                ui.horizontal(|ui| {
                    for p in Pane::ALL {
                        let on = shown.contains(&p);
                        if ui.selectable_label(on && (mode == Mode::Narrow || self.focus == p), self.pane_name(p)).clicked() {
                            self.focus = p;
                        }
                    }
                });
            }
        });
        let host_arc = self.running.as_ref().map(|r| r.state.clone());
        self.terms.poll(host_arc.as_ref(), shown.contains(&Pane::Terminal));
        let alone = shown.len() == 1;
        self.explorer_tabs_inline = alone;
        // 底部状态栏（VS Code 风格）：连着服务器是蓝色，其他状态是灰色
        let connected = status.as_ref().is_some_and(|s| s.link == LinkState::Connected);
        egui::Panel::bottom("status").exact_size(22.0).resizable(false).frame(egui::Frame::NONE.fill(if connected { widgets::ACCENT } else { Color32::from_rgb(95, 95, 100) }).inner_margin(egui::Margin::symmetric(8, 0))).show(ui, |ui| panes::status_bar(&self.wb, ui));
        if !alone && shown.contains(&Pane::Explorer) {
            // 最左边的图标栏：资源管理器、源代码管理
            let bar_fill = ui.visuals().widgets.noninteractive.bg_fill;
            egui::Panel::left("activity").exact_size(46.0).resizable(false).frame(egui::Frame::NONE.fill(bar_fill)).show(ui, |ui| panes::activity_bar(&self.wb, &mut self.side, ui));
            let r = egui::Panel::left("explorer").resizable(true).default_size((width * 0.22).clamp(200.0, 320.0)).size_range(160.0..=(width * 0.35).clamp(200.0, 560.0)).show(ui, |ui| self.draw_pane(Pane::Explorer, ui));
            #[cfg(test)]
            {
                self.panel_widths.0 = r.response.rect.width();
            }
            let _ = r;
        }
        if !alone && shown.contains(&Pane::Terminal) {
            let default = if mode == Mode::Wide { (width * 0.38).clamp(380.0, 720.0) } else { width * 0.5 };
            let r = egui::Panel::right("terminal").resizable(true).default_size(default).size_range(240.0..=(width * 0.55).max(300.0)).show(ui, |ui| self.draw_pane(Pane::Terminal, ui));
            #[cfg(test)]
            {
                self.panel_widths.1 = r.response.rect.width();
            }
            let _ = r;
        }
        let center = if alone { shown[0] } else { Pane::Viewer };
        egui::CentralPanel::default().show(ui, |ui| self.draw_pane(center, ui));

        self.host_window(&ctx, status.as_ref());
        panes::dialogs(&mut self.wb, &ctx, &mut self.ui_state);
        self.takeover_dialog(&ctx);
        self.confirm_dialog(&ctx);
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // 进程退出前显式移除托盘图标，防止残影
        #[cfg(windows)]
        if let Some(t) = self.tray.as_mut() {
            t.hide();
        }
    }
}

// 这些测试构造完整的 App：Windows 上那会创建系统托盘图标，CI 里没有可靠的桌面会话，所以只在 Unix 上跑
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn frame(ctx: &egui::Context, app: &mut App, w: f32, h: f32) {
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| app.layout(ui));
        out.textures_delta.clear(); // 没有真正的渲染器，纹理增量不会被应用
    }

    fn app_with_a_project(tag: &str) -> (egui::Context, App) {
        let root = std::env::temp_dir().join(format!("rd-gui-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("some-fairly-long-project-name");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join("a-file-with-a-rather-long-name-to-widen-the-tree.rs"), "fn main() {}\n").unwrap();
        let cfg = root.join("cfg");
        settings::Settings { server: "ws://127.0.0.1:9/x".into(), use_home_root: false, roots: vec![root.display().to_string()], auto_start: false, ..settings::Settings::default() }.save(&cfg).unwrap();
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
        assert!(app.wb.selected().is_some(), "没有扫描到项目");
        (ctx, app)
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
                    seen.push((w, app.panel_widths.0.round() as i32, app.panel_widths.1.round() as i32));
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
            assert!(app.panel_widths.0 <= 340.0, "{side:?}：来回缩放后左栏宽度 {}", app.panel_widths.0);
        }
        app.stop();
    }

    #[test]
    fn the_whole_window_lays_out_in_every_mode_with_a_file_open_viewing_and_editing() {
        let (ctx, mut app) = app_with_a_project("modes");
        app.wb.open_file("a-file-with-a-rather-long-name-to-widen-the-tree.rs");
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
                for (w, h) in [(320.0, 400.0), (500.0, 700.0), (800.0, 600.0), (1000.0, 800.0), (1200.0, 800.0), (2400.0, 1300.0)] {
                    for focus in Pane::ALL {
                        app.focus = focus;
                        for _ in 0..3 {
                            let _ = crate::widgets::probe::take();
                            frame(&ctx, &mut app, w, h);
                        }
                        // 任何形态下，画出来的行都不能跑到窗口外面去
                        let rows = crate::widgets::probe::take();
                        assert!(rows.iter().all(|r| r.bottom() <= h + 1.0 && r.right() <= w + 1.0), "{w}x{h} {side:?} {focus:?}：有行画到窗口外 {:?}", rows.iter().find(|r| r.bottom() > h + 1.0 || r.right() > w + 1.0));
                    }
                }
            }
        }
        // 宽窗口：图标栏 + 侧栏 + 中间 + 右栏，左栏、右栏的宽度都在范围内
        app.focus = Pane::Terminal;
        for _ in 0..4 {
            frame(&ctx, &mut app, 1600.0, 900.0);
        }
        assert!(app.panel_widths.0 >= 160.0 && app.panel_widths.0 <= 560.0, "{:?}", app.panel_widths);
    }
}
