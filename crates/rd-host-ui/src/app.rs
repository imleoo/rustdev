use crate::{
    engine::Running,
    fonts,
    settings::{self, Settings},
};
use eframe::egui::{self, Color32, RichText};
use rd_core::account::format_device_code;
use rd_host::status::{now_unix, AccountState, EventKind, HostStatus, LinkState};
use std::{path::PathBuf, time::Duration};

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
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let cjk = fonts::install_cjk(&cc.egui_ctx);
        let dir = settings::dir();
        let (saved, load_error) = match Settings::load(&dir) {
            Ok(s) => (s, None),
            Err(e) => (Settings::default(), Some(format!("{e:#}"))),
        };
        let mut app = Self { dir, draft: saved.clone(), saved, root_input: String::new(), running: None, cjk, message: None, confirm: None, allow_close: false };
        match load_error {
            Some(e) => app.message = Some((e, true)),
            None if app.saved.auto_start => app.start(&cc.egui_ctx),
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
        match Running::start(&self.dir, &s, move || ctx.request_repaint()) {
            Ok(r) => {
                self.running = Some(r);
                self.message = None;
            }
            Err(e) => self.message = Some((format!("{e:#}"), true)),
        }
    }

    fn stop(&mut self) {
        if let Some(r) = self.running.take() {
            r.stop();
        }
    }

    /// 停止会影响正在用的人：有客户端连着或会话在跑。
    fn busy(&self) -> bool {
        self.running.as_ref().is_some_and(|r| r.running_sessions() > 0 || !r.status().devices.is_empty())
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
        ui.horizontal(|ui| {
            let (color, text) = match status.map(|s| &s.link) {
                None => (Color32::GRAY, self.t("未运行", "Stopped").to_string()),
                Some(LinkState::Connecting) => (Color32::from_rgb(230, 180, 40), self.t("正在连接…", "Connecting…").to_string()),
                Some(LinkState::Connected) => (Color32::from_rgb(60, 190, 100), self.t("已连接", "Connected").to_string()),
                Some(LinkState::Offline { retry_secs, .. }) => (Color32::from_rgb(220, 80, 70), if self.cjk { format!("离线，{retry_secs} 秒后重试") } else { format!("Offline, retry in {retry_secs}s") }),
            };
            ui.label(RichText::new("●").color(color).size(18.0));
            ui.label(RichText::new(text).size(16.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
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
            });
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
                (AccountState::Disabled, _) => {
                    ui.label(self.t("账号模式未启用", "Account mode is off"));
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
                if !d.via_account {
                    ui.label(RichText::new(self.t("配对", "paired")).small());
                }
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
        let was_running = self.running.is_some();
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

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = self.confirm else { return };
        let (title, body) = match c {
            Confirm::Stop => (self.t("停止宿主机？", "Stop the host?"), self.t("有设备连着或会话在运行，停止会结束它们。", "Devices are connected or sessions are running; stopping ends them.")),
            Confirm::Restart => (self.t("保存并重启？", "Save and restart?"), self.t("重启会结束正在运行的会话，已连接的设备需要重新连接。", "Restarting ends running sessions; connected devices must reconnect.")),
            Confirm::Quit => (self.t("退出并停止宿主机？", "Quit and stop the host?"), self.t("关闭窗口会停止宿主机，并结束所有会话。", "Closing the window stops the host and ends all sessions.")),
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

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // 关窗口会停掉宿主机；有人在用时先确认
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            if self.busy() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.confirm = Some(Confirm::Quit);
            } else {
                self.stop();
            }
        }
        // 倒计时、会话数没有事件通知，每秒刷新一次
        ctx.request_repaint_after(Duration::from_secs(1));

        let status = self.running.as_ref().map(|r| r.status());
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                self.header(ui, status.as_ref());
                if let Some((m, is_err)) = self.message.clone() {
                    ui.add_space(4.0);
                    ui.label(RichText::new(m).color(if is_err { Color32::from_rgb(230, 100, 90) } else { Color32::from_rgb(60, 190, 100) }));
                }
                ui.add_space(8.0);
                if let Some(st) = &status {
                    if st.link == LinkState::Connected {
                        self.account_panel(ui, st);
                    }
                    ui.add_space(8.0);
                    self.devices_panel(ui, st);
                    ui.add_space(8.0);
                    self.events_panel(ui, st);
                } else {
                    ui.label(RichText::new(self.t("宿主机没有运行。点右上角“启动”，手机才能连接本机。", "The host is not running. Press Start so phones can connect.")).color(Color32::GRAY));
                }
                ui.add_space(8.0);
                ui.separator();
                self.settings_panel(ui);
            });
        });
        self.confirm_dialog(&ctx);
    }
}
