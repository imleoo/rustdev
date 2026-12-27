//! 右侧 AI 栏的公共外观：顶部会话标签条（外加新建、工具选择）和没有会话时的空状态。
//!
//! 本机界面（`app.rs`）与远程主机视图（`remote_ui.rs`）都用这里的函数画顶行与空状态，**改外观只改这里**。
//! 两边各自保留的只有数据来源（本机的 `Terminals` / 远程的 `RemoteHost`）、对事件的处理、结束进程的确认方式
//! 和「接管」入口（以 `extra` 插槽传入）。终端本体是 `terminal::show`，本来就共用。

use crate::widgets;
use eframe::egui::{self, Color32, RichText, Ui};

/// 切换项目后右侧 AI 栏的去向。
#[derive(Debug, PartialEq)]
pub(crate) enum AiFollow {
    Keep,
    Attach(u64),
    Detach,
}

/// `current`：当前挂接的 AI 会话及其所属项目；`sessions`：全部 AI 会话及其所属项目（只有桌面端知道项目的会话）；
/// `target`：切换后的项目。规则：当前会话已属于目标项目就不动；目标项目有会话就挂最新的（ID 最大）；
/// 否则当前会话属于别的项目时摘下来（回到空状态）；来源不明的会话（手机等创建）保持不动。
/// 目标项目有多个会话时，优先挂回 `remembered`（用户上次在那个项目 AI 栏里看的），它已经不在了才挂最新的。
pub(crate) fn ai_follow(
    current: Option<(u64, Option<&str>)>,
    sessions: &[(u64, Option<&str>)],
    target: Option<&str>,
    remembered: Option<u64>,
) -> AiFollow {
    let Some(target) = target else {
        return AiFollow::Keep;
    };
    if current.is_some_and(|(_, p)| p == Some(target)) {
        return AiFollow::Keep;
    }
    if let Some(id) = remembered.filter(|r| {
        sessions
            .iter()
            .any(|&(id, p)| id == *r && p == Some(target))
    }) {
        return AiFollow::Attach(id);
    }
    if let Some(&(id, _)) = sessions
        .iter()
        .filter(|(_, p)| *p == Some(target))
        .max_by_key(|(id, _)| *id)
    {
        return AiFollow::Attach(id);
    }
    match current {
        Some((_, Some(_))) => AiFollow::Detach,
        _ => AiFollow::Keep,
    }
}

/// 一个会话标签。
pub struct AiTab {
    pub id: u64,
    /// 标签上的文字（已带“+N 个其他挂接”）
    pub title: String,
    pub tooltip: String,
    /// 进程还在跑
    pub running: bool,
    /// 需要用户处理
    pub attention: bool,
    /// 会话显示名，结束确认里用
    pub name: String,
    /// 用户自定义的名字，重命名对话框的初值
    pub custom: String,
    /// 除本机界面外还有几个挂接在用这个会话，结束确认里提示
    pub other: usize,
}

pub struct AiHeader<'a> {
    pub tabs: &'a [AiTab],
    pub active: Option<u64>,
    pub tools: &'a [String],
    pub new_tip: &'a str,
    /// 区分同一界面里的多条标签条
    pub id_salt: &'a str,
    pub cjk: bool,
    /// 右键菜单是否有重命名 / 适配本机尺寸 / 分离（只有本机界面的会话能做这些）
    pub local_actions: bool,
}

/// 顶行产生的事件。每个字段在一帧里最多触发一次，由调用方按自己的数据来源去执行。
#[derive(Default)]
pub struct AiOut {
    /// 点了一个不是当前会话的标签：切过去
    pub pick: Option<u64>,
    /// 点了当前会话的标签：只是把焦点给终端
    pub focus: bool,
    /// 要结束的会话（会话号，显示名，其他挂接数）：× 与右键“结束进程…”都走这里，调用方负责确认
    pub kill: Option<(u64, String, usize)>,
    pub rename: Option<(u64, String)>,
    pub fit: bool,
    pub detach: bool,
    pub create: bool,
}

fn t(cjk: bool, zh: &'static str, en: &'static str) -> &'static str {
    if cjk {
        zh
    } else {
        en
    }
}

/// 顶行（固定一个标签高）：左边是会话标签（横向滚动），右边从右往左是 `＋`、工具选择、`extra`（调用方的额外入口，如“接管”）。
/// 右侧控件尽量窄，宽度留给标签（右栏默认只有 360 点）。
pub fn header(ui: &mut Ui, h: &AiHeader, tool: &mut String, extra: impl FnOnce(&mut Ui)) -> AiOut {
    let mut out = AiOut::default();
    let (l_rename, l_fit, l_detach, l_kill) = (
        t(h.cjk, "重命名…", "Rename…"),
        t(h.cjk, "适配本机尺寸", "Fit to local size"),
        t(h.cjk, "分离（保留后台进程）", "Detach (keep running)"),
        t(h.cjk, "结束进程…", "End process…"),
    );
    let specs: Vec<widgets::SessionTab> = h
        .tabs
        .iter()
        .map(|t| widgets::SessionTab {
            id: t.id,
            title: &t.title,
            tooltip: &t.tooltip,
            active: h.active == Some(t.id),
            running: t.running,
            attention: t.attention,
        })
        .collect();
    let mut tab_out = widgets::SessionTabsOut::default();
    let (mut rename, mut fit, mut detach, mut kill, mut create) = (None, false, false, None, false);
    egui::containers::Sides::new()
        .shrink_left()
        .height(widgets::SESSION_TAB_H)
        .show(
            ui,
            |ui| {
                tab_out = widgets::session_tabs(ui, h.id_salt, &specs, |id, ui| {
                    let Some(tab) = h.tabs.iter().find(|t| t.id == id) else {
                        return;
                    };
                    if h.local_actions {
                        if ui.button(l_rename).clicked() {
                            rename = Some((id, tab.custom.clone()));
                            ui.close();
                        }
                        if h.active == Some(id) {
                            if ui.button(l_fit).clicked() {
                                fit = true;
                                ui.close();
                            }
                            if ui.button(l_detach).clicked() {
                                detach = true;
                                ui.close();
                            }
                        }
                    }
                    let kill_lbl = if tab.running {
                        l_kill
                    } else {
                        t(h.cjk, "关闭标签", "Close tab")
                    };
                    if ui
                        .button(RichText::new(kill_lbl).color(if tab.running {
                            crate::panes::tone_color(rd_workbench::workbench::Tone::Conflict)
                        } else {
                            ui.visuals().text_color()
                        }))
                        .clicked()
                    {
                        kill = Some((id, tab.name.clone(), tab.other));
                        ui.close();
                    }
                });
            },
            |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if ui.button("＋").on_hover_text(h.new_tip).clicked() {
                    create = true;
                }
                egui::ComboBox::from_id_salt((h.id_salt, "tool"))
                    .width(76.0)
                    .selected_text(tool.clone())
                    .show_ui(ui, |ui| {
                        for n in h.tools {
                            ui.selectable_value(tool, n.clone(), n);
                        }
                    });
                extra(ui);
            },
        );
    out.rename = rename;
    out.fit = fit;
    out.detach = detach;
    out.create = create;
    out.kill = kill;
    if let Some(id) = tab_out.activate {
        if h.active == Some(id) {
            out.focus = true;
        } else {
            out.pick = Some(id);
        }
    }
    // × = 结束进程，和右键菜单一样交给调用方先确认
    if let Some(id) = tab_out.close {
        if let Some(tab) = h.tabs.iter().find(|t| t.id == id) {
            out.kill = Some((id, tab.name.clone(), tab.other));
        }
    }
    out
}

/// 没有挂接任何会话时终端区的空状态：图标、标题、当前项目、“新建会话”按钮，可选一行提示。
/// 返回是否点了新建。
pub fn empty_state(
    ui: &mut Ui,
    cjk: bool,
    project: Option<&str>,
    new_tip: &str,
    can_create: bool,
    hint: Option<&str>,
) -> bool {
    let mut create = false;
    ui.vertical_centered(|ui| {
        let space = ui.available_height();
        if space >= 146.0 {
            ui.add_space((space - 136.0) * 0.40);
            widgets::spark(ui);
            ui.add_space(6.0);
            ui.label(
                RichText::new(t(cjk, "开始 AI 会话", "Start an AI session"))
                    .size(17.0)
                    .strong(),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(project.unwrap_or(t(cjk, "未选择项目", "No project")))
                        .small()
                        .weak(),
                )
                .truncate(),
            );
            ui.add_space(10.0);
        }
        let label = RichText::new(t(cjk, "＋ 新建会话", "+ New session")).color(Color32::WHITE);
        if ui
            .add_enabled(
                can_create,
                egui::Button::new(label)
                    .fill(widgets::ACCENT)
                    .min_size(egui::vec2(120.0, 32.0)),
            )
            .on_hover_text(new_tip)
            .clicked()
        {
            create = true;
        }
        if let Some(hint) = hint {
            ui.add_space(6.0);
            ui.label(
                RichText::new(hint)
                    .small()
                    .color(crate::panes::weak_color()),
            );
        }
    });
    create
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::uitest::{click, frame};
    use eframe::egui::Pos2;
    use std::cell::{Cell, RefCell};

    fn tab(id: u64, name: &str, other: usize) -> AiTab {
        let long = "a-very-long-session-name-".repeat(6); // 够长：每个标签都是最大宽度，位置可以直接算
        AiTab {
            id,
            title: format!("{long}{name}"),
            tooltip: name.into(),
            running: true,
            attention: false,
            name: name.into(),
            custom: format!("custom-{id}"),
            other,
        }
    }

    /// 三个标签，第 1 个是当前会话；返回顶行的事件、顶行左上角和右边缘（用来算点击位置）。
    struct Rig {
        ctx: egui::Context,
        tabs: Vec<AiTab>,
        tools: Vec<String>,
        tool: RefCell<String>,
        origin: Cell<Pos2>,
        right: Cell<f32>,
        extra_drawn: Cell<u32>,
    }

    impl Rig {
        fn new() -> Self {
            Self {
                ctx: egui::Context::default(),
                tabs: vec![tab(11, "alpha", 0), tab(22, "beta", 2), tab(33, "gamma", 0)],
                tools: vec!["claude".into(), "codex".into()],
                tool: RefCell::new("claude".into()),
                origin: Cell::new(Pos2::ZERO),
                right: Cell::new(0.0),
                extra_drawn: Cell::new(0),
            }
        }
        fn draw(&self, ui: &mut Ui) -> AiOut {
            self.origin.set(ui.cursor().min);
            self.right.set(ui.max_rect().right());
            let h = AiHeader {
                tabs: &self.tabs,
                active: Some(11),
                tools: &self.tools,
                new_tip: "new",
                id_salt: "rig",
                cjk: true,
                local_actions: true,
            };
            header(ui, &h, &mut self.tool.borrow_mut(), |_| {
                self.extra_drawn.set(self.extra_drawn.get() + 1)
            })
        }
        fn click(&self, pos: Pos2) -> AiOut {
            click(&self.ctx, pos, &mut |ui| self.draw(ui))
        }
        fn layout(&self) -> (Pos2, f32) {
            frame(&self.ctx, vec![], &mut |ui| {
                self.draw(ui);
            });
            (self.origin.get(), self.right.get())
        }
    }

    #[test]
    fn header_turns_clicks_into_events_by_session_id() {
        let rig = Rig::new();
        let (o, right) = rig.layout();
        let y = o.y + widgets::SESSION_TAB_H / 2.0;
        let w = 190.0; // SESSION_TAB_MAX_W

        let out = rig.click(Pos2::new(o.x + w + 60.0, y));
        assert_eq!(
            (out.pick, out.focus, out.kill.is_some(), out.create),
            (Some(22), false, false, false),
            "点别的标签：切过去"
        );

        let out = rig.click(Pos2::new(o.x + 60.0, y));
        assert_eq!(
            (out.pick, out.focus),
            (None, true),
            "点当前会话的标签：只要焦点，不重复切换"
        );

        let out = rig.click(Pos2::new(o.x + 2.0 * w - 14.0, y));
        assert_eq!(
            out.kill,
            Some((22, "beta".into(), 2)),
            "点 ×：要结束的是这个标签的会话，带上显示名和其他挂接数"
        );
        assert_eq!(out.pick, None, "点 × 不顺带切换");

        let out = rig.click(Pos2::new(right - 16.0, y));
        assert!(
            out.create && out.pick.is_none() && out.kill.is_none(),
            "最右边的 ＋ 是新建"
        );
    }

    #[test]
    fn header_always_draws_the_extra_slot_and_keeps_the_tool_choice() {
        let rig = Rig::new();
        rig.layout();
        assert!(
            rig.extra_drawn.get() >= 1,
            "调用方的额外入口（接管）每帧都要画出来"
        );
        assert_eq!(*rig.tool.borrow(), "claude", "不操作时不改工具选择");
    }

    /// 空状态的按钮水平居中：沿中线从上往下点，点到了就是按钮的位置。
    fn empty_state_click_lands(enabled: bool) -> bool {
        let ctx = egui::Context::default();
        (0..300).step_by(6).any(|y| {
            click(&ctx, Pos2::new(450.0, y as f32), &mut |ui| {
                empty_state(ui, true, Some("proj"), "tip", enabled, Some("hint"))
            })
        })
    }

    #[test]
    fn empty_state_reports_the_new_session_click_only_when_enabled() {
        assert!(empty_state_click_lands(true), "能新建时点按钮要报告");
        assert!(
            !empty_state_click_lands(false),
            "工具列表还没到（不能新建）时按钮点不动"
        );
    }
}
