//! 底部 Shell 栏的标题行（标题、会话标签、收起 / 最大化 / 新建），本机和远程项目共用。
//! 这里只画和收事件；会话数据与事件的执行由调用方负责。

use crate::widgets;
use eframe::egui::{self, RichText};

pub(crate) struct ShellTab {
    pub id: u64,
    pub label: String,
    /// 结束确认框里用的名字
    pub name: String,
    /// 用户起的名字（重命名框的初值）
    pub custom: String,
    /// 除本窗口外还挂着几端
    pub other: usize,
    /// 进程还在跑
    pub running: bool,
}

pub(crate) struct ShellHeader<'a> {
    pub tabs: &'a [ShellTab],
    pub active: Option<u64>,
    pub focused: bool,
    pub maximized: bool,
    pub can_create: bool,
    /// 重命名只有本机会话支持（名字记在本机）
    pub can_rename: bool,
    pub cjk: bool,
}

#[derive(Default)]
pub(crate) struct ShellEvents {
    pub pick: Option<u64>,
    pub create: bool,
    pub detach: bool,
    /// （会话，名字，其他挂接数）
    pub kill: Option<(u64, String, usize)>,
    /// （会话，现在的名字）
    pub rename: Option<(u64, String)>,
    pub fit: bool,
    pub focus: bool,
    pub hide: bool,
    pub toggle_max: bool,
}

pub(crate) fn header(ui: &mut egui::Ui, h: &ShellHeader) -> ShellEvents {
    let t = |zh: &'static str, en: &'static str| if h.cjk { zh } else { en };
    let mut ev = ShellEvents::default();
    // 两个闭包都要写事件，先分开收再合并
    let (mut hide, mut toggle_max, mut create) = (false, false, false);
    egui::containers::Sides::new()
        .shrink_left()
        .height(widgets::SESSION_TAB_H)
        .show(
            ui,
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let title_color = if h.focused {
                    ui.visuals().selection.stroke.color
                } else {
                    ui.visuals().text_color()
                };
                let title = RichText::new(t("终端", "TERMINAL"))
                    .strong()
                    .color(title_color);
                if ui
                    .add(egui::Label::new(title).sense(egui::Sense::click()))
                    .clicked()
                {
                    ev.focus = true;
                }
                let specs: Vec<widgets::SessionTab> = h
                    .tabs
                    .iter()
                    .map(|tab| widgets::SessionTab {
                        id: tab.id,
                        title: &tab.label,
                        tooltip: &tab.name,
                        active: h.active == Some(tab.id),
                        running: tab.running,
                        attention: false,
                    })
                    .collect();
                let out = widgets::session_tabs(ui, "shell", &specs, |id, ui| {
                    let Some(tab) = h.tabs.iter().find(|t| t.id == id) else {
                        return;
                    };
                    if h.can_rename && ui.button(t("重命名…", "Rename…")).clicked() {
                        ev.rename = Some((id, tab.custom.clone()));
                        ui.close();
                    }
                    if h.active == Some(id) {
                        if ui.button(t("适配本机尺寸", "Fit to local size")).clicked() {
                            ev.fit = true;
                            ui.close();
                        }
                        if ui
                            .button(t("分离（保留后台进程）", "Detach (keep running)"))
                            .clicked()
                        {
                            ev.detach = true;
                            ui.close();
                        }
                    }
                    let kill = RichText::new(t("结束进程…", "End process…")).color(
                        crate::panes::tone_color(rd_workbench::workbench::Tone::Conflict),
                    );
                    if ui.button(kill).clicked() {
                        ev.kill = Some((id, tab.name.clone(), tab.other));
                        ui.close();
                    }
                });
                if out.activate.is_some() {
                    ev.pick = out.activate;
                }
                if let Some(tab) = h.tabs.iter().find(|t| Some(t.id) == out.close) {
                    ev.kill = Some((tab.id, tab.name.clone(), tab.other));
                }
            },
            |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let hide_tip = t("收起底部终端（不结束进程）", "Hide panel (keep processes)");
                if ui.button("−").on_hover_text(hide_tip).clicked() {
                    hide = true;
                }
                let max_tip = t("在中栏内最大化 / 还原", "Maximize / restore in center");
                if ui
                    .button(if h.maximized { "❐" } else { "□" })
                    .on_hover_text(max_tip)
                    .clicked()
                {
                    toggle_max = true;
                }
                if h.can_create && ui.button("＋").on_hover_text(new_tip(h.cjk)).clicked() {
                    create = true;
                }
            },
        );
    ui.separator();
    (ev.hide, ev.toggle_max, ev.create) = (hide, toggle_max, create);
    ev
}

fn new_tip(cjk: bool) -> &'static str {
    if cjk {
        "在当前项目新建终端"
    } else {
        "New shell in current project"
    }
}

/// 没有挂着终端时的占位；返回是否点了新建。
pub(crate) fn empty_state(ui: &mut egui::Ui, cjk: bool) -> bool {
    let mut clicked = false;
    ui.vertical_centered(|ui| {
        ui.set_min_height(ui.available_height());
        ui.add_space(((ui.available_height() - 32.0) / 2.0).max(0.0));
        let label = if cjk {
            "＋ 新建终端"
        } else {
            "+ New terminal"
        };
        let button = egui::Button::new(label).min_size(egui::vec2(124.0, 32.0));
        clicked = ui.add(button).on_hover_text(new_tip(cjk)).clicked();
    });
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::{probe, uitest};
    use eframe::egui::{Pos2, Vec2};

    #[test]
    fn every_shell_tab_can_be_closed_with_its_x() {
        let tabs = [ShellTab {
            id: 7,
            label: "shell#1".into(),
            name: "shell#1".into(),
            custom: String::new(),
            other: 2,
            running: true,
        }];
        let draw = |ui: &mut egui::Ui| {
            header(
                ui,
                &ShellHeader {
                    tabs: &tabs,
                    active: Some(7),
                    focused: false,
                    maximized: false,
                    can_create: true,
                    can_rename: true,
                    cjk: true,
                },
            )
        };
        let ctx = egui::Context::default();
        let _ = probe::take();
        uitest::frame(&ctx, vec![], &mut |ui| {
            draw(ui);
        });
        let tab = probe::take()[0];
        let x = tab.right_center() - Vec2::new(14.0, 0.0);
        let ev = uitest::click(&ctx, Pos2::new(x.x, x.y), &mut |ui| draw(ui));
        assert_eq!(ev.kill, Some((7, "shell#1".to_string(), 2)));
        assert_eq!(ev.pick, None);
    }
}
