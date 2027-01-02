//! 「克隆仓库」对话框：克隆本身和手机端走同一套 [`rd_host::clone`]，凭据只用本机已有的。

use crate::{panes, widgets};
use eframe::egui::{self, RichText};
use rd_core::proto::{BrowseListing, ClonedRepo, GithubRepo};
use rd_workbench::lang::t;
use std::{
    future::Future,
    sync::mpsc::{Receiver, TryRecvError},
};

pub(crate) enum CloneAction {
    None,
    /// 用系统对话框选“克隆到”的目录（仅本机）
    Browse,
    Close,
    /// 远程：让界面向宿主机发克隆请求
    Start,
    /// 远程：向宿主机要仓库列表
    FetchRepos,
    /// 远程：列出宿主机上的目录
    BrowseRemote(String),
}

/// 克隆到哪台远程宿主机。
pub(crate) struct RemoteTarget {
    pub host_id: Vec<u8>,
    pub host_name: String,
}

pub(crate) struct CloneDialog {
    pub source: String,
    pub parent: String,
    /// 克隆中点了“后台继续”：不再显示，完成后只加进项目列表、不切换
    pub hidden: bool,
    /// `None` 克隆到本机
    pub remote: Option<RemoteTarget>,
    /// 远程目录选择器用的最近一次列表，界面每帧写入
    pub listing: Option<BrowseListing>,
    browsing: bool,
    want_repos: bool,
    /// 本机克隆没有项目 ID，`project` 为空串
    job: Option<Receiver<Result<ClonedRepo, String>>>,
    repos_job: Option<Receiver<Result<Vec<GithubRepo>, String>>>,
    repos: Vec<GithubRepo>,
    filter: Option<String>,
    highlight: usize,
    focus_input: bool,
    error: Option<String>,
}

/// 在独立线程上跑一个宿主机任务，完成后唤醒界面。
fn spawn<T: Send + 'static>(
    ctx: &egui::Context,
    task: impl Future<Output = anyhow::Result<T>> + Send + 'static,
) -> Receiver<Result<T, String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(anyhow::Error::from)
            .and_then(|rt| rt.block_on(task));
        let _ = tx.send(result.map_err(|e| rd_workbench::lang::error(&e)));
        ctx.request_repaint();
    });
    rx
}

/// 任务有结果了就取走；线程没给结果就退出也算失败。
fn take<T>(job: &mut Option<Receiver<Result<T, String>>>) -> Option<Result<T, String>> {
    let result = match job.as_ref()?.try_recv() {
        Err(TryRecvError::Empty) => return None,
        Err(TryRecvError::Disconnected) => Err(t("任务异常中断", "The task stopped").into()),
        Ok(r) => r,
    };
    *job = None;
    Some(result)
}

impl CloneDialog {
    pub fn new(parent: String) -> Self {
        Self {
            source: String::new(),
            parent,
            hidden: false,
            remote: None,
            listing: None,
            browsing: false,
            want_repos: false,
            job: None,
            repos_job: None,
            repos: Vec::new(),
            filter: None,
            highlight: 0,
            focus_input: true,
            error: None,
        }
    }

    /// 克隆到远程宿主机；父目录默认是对端主目录，由第一份目录列表填上。
    pub fn new_remote(target: RemoteTarget) -> Self {
        Self {
            remote: Some(target),
            ..Self::new(String::new())
        }
    }

    /// 远程请求发出后，界面把等应答的通道交回来。
    pub fn set_clone_job(&mut self, job: Receiver<Result<ClonedRepo, String>>) {
        self.job = Some(job);
    }

    pub fn set_repos_job(&mut self, job: Receiver<Result<Vec<GithubRepo>, String>>) {
        self.repos_job = Some(job);
    }

    pub fn fail(&mut self, error: String) {
        self.filter = None;
        self.error = Some(error);
    }

    /// 可以提交时返回去掉首尾空白的（仓库地址，父目录）。
    pub fn request(&self) -> Option<(String, String)> {
        let (source, parent) = (self.source.trim(), self.parent.trim());
        (self.job.is_none() && !source.is_empty() && !parent.is_empty())
            .then(|| (source.to_string(), parent.to_string()))
    }

    pub fn set_parent(&mut self, path: String) {
        if self.parent != path {
            self.parent = path;
            self.error = None;
        }
    }

    pub fn start(&mut self, ctx: &egui::Context) {
        let Some((source, parent)) = self.request() else {
            return;
        };
        self.error = None;
        self.job = Some(spawn(ctx, async move {
            let dir = rd_host::clone::clone(&source, &parent).await?;
            Ok(ClonedRepo {
                project: String::new(),
                path: dir.to_string_lossy().into_owned(),
            })
        }));
    }

    /// 克隆结束时返回结果（只返回一次）。失败原因同时留在对话框里。
    pub fn poll(&mut self) -> Option<Result<ClonedRepo, String>> {
        if self.remote.is_some() && self.parent.is_empty() {
            if let Some(l) = &self.listing {
                self.parent = l.path.clone();
            }
        }
        match take(&mut self.repos_job) {
            Some(Err(_)) if self.filter.is_none() => {}
            Some(Ok(repos)) if self.filter.is_none() => self.repos = repos,
            Some(Ok(repos)) if repos.is_empty() => {
                self.filter = None;
                self.focus_input = true;
                self.error = Some(t("账号下没有仓库", "No repositories in this account").into());
            }
            Some(Ok(repos)) => self.repos = repos,
            Some(Err(e)) => {
                self.filter = None;
                self.focus_input = true;
                self.error = Some(e);
            }
            None => {}
        }
        let result = take(&mut self.job)?;
        if let Err(e) = &result {
            self.error = Some(e.clone());
        }
        Some(result)
    }

    pub fn show(&mut self, ctx: &egui::Context) -> CloneAction {
        let mut action = CloneAction::None;
        let mut start = false;
        let running = self.job.is_some();
        let mut ready = false;
        widgets::dialog_at(
            ctx,
            "clone_repo_dialog",
            None,
            460.0,
            egui::Align2::CENTER_CENTER,
            [0.0, 0.0],
            |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                if self.browsing {
                    if let Some(path) = self.folder_picker(ui) {
                        action = CloneAction::BrowseRemote(path);
                    }
                    return;
                }
                if self.filter.is_some() {
                    self.repo_picker(ui);
                    return;
                }
                ui.horizontal(|ui| {
                    let (icon, _) =
                        ui.allocate_exact_size(egui::Vec2::splat(32.0), egui::Sense::hover());
                    let accent = ui.visuals().selection;
                    ui.painter().rect_filled(icon, 8, accent.bg_fill);
                    widgets::paint_clone_icon(ui.painter(), icon.center(), accent.stroke.color);
                    let title = match &self.remote {
                        Some(r) => {
                            rd_workbench::tf!("克隆到「{}」", "Clone to “{}”", r.host_name)
                        }
                        None => t("克隆仓库", "Clone repository").into(),
                    };
                    ui.add(egui::Label::new(RichText::new(title).size(18.0).strong()).truncate());
                });
                ui.add_space(6.0);
                ui.add_enabled_ui(!running, |ui| {
                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    start = self.source_field(ui, enter);
                    let has_source = !self.source.trim().is_empty();
                    let valid = rd_host::clone::valid_source(&self.source);
                    ui.add_space(8.0);
                    section(
                        ui,
                        if self.remote.is_some() {
                            t("远程父目录", "Remote parent folder")
                        } else {
                            t("本地父目录", "Local parent folder")
                        },
                    );
                    let parent = ui
                        .horizontal(|ui| {
                            let width =
                                ui.available_width() - BROWSE_W - ui.spacing().item_spacing.x;
                            let parent = field(
                                ui,
                                "parent",
                                width,
                                &mut self.parent,
                                t("选择文件夹", "Choose a folder"),
                            );
                            let browse = egui::Button::new(t("浏览…", "Browse…"))
                                .min_size(egui::vec2(BROWSE_W, FIELD_H));
                            if ui.add(browse).clicked() {
                                if self.remote.is_some() {
                                    self.browsing = true;
                                    action = CloneAction::BrowseRemote(self.parent.clone());
                                } else {
                                    action = CloneAction::Browse;
                                }
                            }
                            parent
                        })
                        .inner;
                    if parent.changed() {
                        self.error = None;
                    }
                    start |= self.filter.is_none() && parent.lost_focus() && enter;
                    ready = valid && !self.parent.trim().is_empty() && self.filter.is_none();
                    let hint = if has_source && !valid {
                        t(
                            "请输入 owner/repo 或完整的 Git 地址",
                            "Enter owner/repo or a full Git URL",
                        )
                        .into()
                    } else if self.parent.trim().is_empty() {
                        t(
                            "请选择保存仓库的文件夹",
                            "Choose a folder for the repository",
                        )
                        .into()
                    } else if let Some(name) = rd_host::clone::preview_dir(&self.source) {
                        format!("{} {}", t("将在此目录下新建", "New subfolder:"), name)
                    } else {
                        t(
                            "克隆时会自动创建与仓库同名的文件夹",
                            "A folder named after the repository will be created.",
                        )
                        .into()
                    };
                    ui.add(
                        egui::Label::new(RichText::new(&hint).small().color(panes::weak_color()))
                            .truncate(),
                    )
                    .on_hover_text(hint);
                });
                if running {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(t("正在克隆…", "Cloning…"));
                    });
                }
                if let Some(e) = &self.error {
                    egui::ScrollArea::vertical()
                        .max_height((ctx.content_rect().height() - 326.0).clamp(24.0, 76.0))
                        .min_scrolled_height(0.0)
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(e).small().color(panes::tone_color(
                                    rd_workbench::workbench::Tone::Conflict,
                                )),
                            );
                        });
                }
                ui.add_space(6.0);
                ui.separator();
                widgets::dialog_actions(ui, |ui| {
                    if running {
                        if widgets::secondary_button(ui, t("后台继续", "Run in background"))
                            .clicked()
                        {
                            self.hidden = true;
                        }
                    } else {
                        ui.add_enabled_ui(ready, |ui| {
                            start |= widgets::primary_button(ui, t("克隆", "Clone")).clicked();
                        });
                        if widgets::secondary_button(ui, t("取消", "Cancel")).clicked() {
                            action = CloneAction::Close;
                        }
                    }
                });
            },
        );
        if widgets::escape_pressed(ctx) {
            if running {
                self.hidden = true;
            } else if self.browsing {
                self.browsing = false;
            } else if self.filter.is_some() {
                self.filter = None;
                self.focus_input = true;
            } else {
                action = CloneAction::Close;
            }
        }
        if start && ready {
            if self.remote.is_some() {
                self.error = None;
                action = CloneAction::Start;
            } else {
                self.start(ctx);
            }
        }
        if std::mem::take(&mut self.want_repos) {
            action = CloneAction::FetchRepos;
        }
        action
    }

    fn source_field(&mut self, ui: &mut egui::Ui, enter: bool) -> bool {
        egui::containers::Sides::new().show(
            ui,
            |ui| section(ui, t("仓库地址", "Repository URL")),
            |ui| {
                ui.spacing_mut().button_padding = egui::vec2(6.0, 3.0);
                let text = RichText::new(t("从 GitHub 选择", "Browse GitHub"))
                    .small()
                    .color(ui.visuals().selection.stroke.color);
                if ui.add(egui::Button::new(text)).clicked() {
                    self.filter = Some(String::new());
                    self.focus_input = true;
                    self.highlight = 0;
                    self.error = None;
                    if self.repos.is_empty() && self.repos_job.is_none() {
                        if self.remote.is_some() {
                            self.want_repos = true;
                        } else {
                            self.repos_job = Some(spawn(ui.ctx(), rd_host::clone::github_repos()));
                        }
                    }
                    ui.ctx().request_repaint();
                }
            },
        );
        let r = field(
            ui,
            "source",
            ui.available_width(),
            &mut self.source,
            t("HTTPS、SSH 地址或 owner/repo", "HTTPS, SSH or owner/repo"),
        );
        let submitted = enter && r.lost_focus();
        if self.filter.is_none()
            && r.enabled()
            && (std::mem::take(&mut self.focus_input) || ui.memory(|m| m.focused().is_none()))
        {
            r.request_focus();
        }
        if r.changed() {
            self.error = None;
        }
        submitted
    }

    /// 远程宿主机上的目录选择；返回要列出的下一个目录。
    fn folder_picker(&mut self, ui: &mut egui::Ui) -> Option<String> {
        let mut go = None;
        let (_, back) = egui::containers::Sides::new().show(
            ui,
            |ui| {
                ui.label(
                    RichText::new(t("选择远程文件夹", "Choose a remote folder"))
                        .size(17.0)
                        .strong(),
                );
            },
            |ui| ui.button(t("返回", "Back")).clicked(),
        );
        if back {
            self.browsing = false;
            ui.ctx().request_repaint();
        }
        let listing = self.listing.as_ref();
        let parent = listing.and_then(|l| l.parent.clone());
        ui.horizontal(|ui| {
            if ui
                .add_enabled(parent.is_some(), egui::Button::new("↑"))
                .on_hover_text(t("上一级", "Up"))
                .clicked()
            {
                go = parent.clone();
            }
            if ui
                .add_enabled(listing.is_some(), egui::Button::new("⌂"))
                .on_hover_text(t("主目录", "Home"))
                .clicked()
            {
                go = listing.map(|l| l.home.clone());
            }
            let path = listing.map_or("", |l| l.path.as_str());
            ui.add(egui::Label::new(path).truncate())
                .on_hover_text(path);
        });
        let height = (ui.ctx().content_rect().height() - 230.0).clamp(ROW_H, LIST_H);
        boxed(ui, false).inner_margin(4).show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("clone-folders")
                .max_height(height)
                .min_scrolled_height(height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let Some(l) = listing else {
                        ui.spinner();
                        return;
                    };
                    for d in &l.dirs {
                        let mut row = widgets::Row::new(&d.name);
                        row.tree_entry = true;
                        row.chevron = Some(false);
                        row.guides = false;
                        if widgets::row(ui, &row, &[]).response.clicked() {
                            go = Some(
                                std::path::Path::new(&l.path)
                                    .join(&d.name)
                                    .to_string_lossy()
                                    .into_owned(),
                            );
                        }
                    }
                });
        });
        let mut chosen = None;
        widgets::dialog_actions(ui, |ui| {
            ui.add_enabled_ui(listing.is_some(), |ui| {
                if widgets::primary_button(ui, t("选择此目录", "Use this folder")).clicked() {
                    chosen = listing.map(|l| l.path.clone());
                }
            });
        });
        if let Some(path) = chosen {
            self.set_parent(path);
            self.browsing = false;
            ui.ctx().request_repaint();
        }
        go
    }

    /// 选择仓库只回填地址，提交克隆始终留在主表单。
    fn repo_picker(&mut self, ui: &mut egui::Ui) {
        let (_, back) = egui::containers::Sides::new().show(
            ui,
            |ui| {
                ui.label(
                    RichText::new(t("GitHub 仓库", "GitHub repositories"))
                        .size(17.0)
                        .strong(),
                );
            },
            |ui| ui.button(t("返回", "Back")).clicked(),
        );
        if back {
            self.filter = None;
            self.focus_input = true;
            ui.ctx().request_repaint();
            return;
        }
        ui.add_space(4.0);
        let Some(filter) = self.filter.as_mut() else {
            return;
        };
        let response = field(
            ui,
            "filter",
            ui.available_width(),
            filter,
            t("搜索仓库名或所有者", "Search by repository or owner"),
        );
        let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if std::mem::take(&mut self.focus_input) || ui.memory(|m| m.focused().is_none()) {
            response.request_focus();
        }
        let previous = self.highlight;
        if response.changed() {
            self.highlight = 0;
        }
        let typed = filter.trim().to_lowercase();
        let shown: Vec<_> = self
            .repos
            .iter()
            .filter(|r| r.full_name.to_lowercase().contains(&typed))
            .collect();
        if response.has_focus() {
            ui.input_mut(|i| {
                if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                    self.highlight += 1;
                }
                if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                    self.highlight = self.highlight.saturating_sub(1);
                }
            });
        }
        self.highlight = self.highlight.min(shown.len().saturating_sub(1));
        let mut picked = if enter {
            shown.get(self.highlight).map(|repo| repo.full_name.clone())
        } else {
            None
        };
        let height = (ui.ctx().content_rect().height() - 198.0).clamp(ROW_H, LIST_H);
        boxed(ui, false).inner_margin(4).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            egui::ScrollArea::vertical()
                .id_salt("clone-repos")
                .max_height(height)
                .min_scrolled_height(height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (index, repo) in shown.iter().enumerate() {
                        let selected = index == self.highlight;
                        let row = repo_row(ui, repo, selected);
                        if selected && (response.changed() || previous != self.highlight) {
                            row.scroll_to_me(None);
                        }
                        if row.clicked() {
                            picked = Some(repo.full_name.clone());
                        }
                    }
                    if shown.is_empty() {
                        ui.add_space((height - 64.0).max(0.0) / 2.0);
                        ui.vertical_centered(|ui| {
                            if self.repos_job.is_some() {
                                ui.spinner();
                                widgets::dialog_hint(
                                    ui,
                                    t("正在读取仓库列表…", "Loading repositories…"),
                                );
                            } else {
                                ui.label(
                                    RichText::new(t("没有匹配的仓库", "No matching repositories"))
                                        .color(panes::weak_color()),
                                );
                                ui.add_space(6.0);
                                if ui.button(t("清空搜索", "Clear search")).clicked() {
                                    filter.clear();
                                    self.highlight = 0;
                                    response.request_focus();
                                    ui.ctx().request_repaint();
                                }
                            }
                        });
                    }
                });
        });
        let count = if self.repos_job.is_some() {
            String::new()
        } else {
            format!("{} / {}", shown.len(), self.repos.len())
        };
        egui::containers::Sides::new().show(
            ui,
            |ui| widgets::dialog_hint(ui, count),
            |ui| {
                widgets::dialog_hint(
                    ui,
                    if shown.is_empty() {
                        t("Esc 返回", "Esc Back")
                    } else {
                        t(
                            "↑ ↓ 移动   回车选择   Esc 返回",
                            "↑ ↓ Move   Enter Select   Esc Back",
                        )
                    },
                )
            },
        );
        if let Some(name) = picked {
            ui.ctx().request_repaint();
            self.source = name;
            self.filter = None;
            self.focus_input = true;
            self.error = None;
        }
    }
}

const FIELD_H: f32 = 36.0;
const BROWSE_W: f32 = 84.0;
const LIST_H: f32 = 274.0;
const ROW_H: f32 = 44.0;

fn section(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).strong());
}

/// 输入框和列表共用的外框。
fn boxed(ui: &egui::Ui, focused: bool) -> egui::Frame {
    let v = ui.visuals();
    let edge = if focused {
        widgets::ACCENT
    } else {
        v.widgets.noninteractive.bg_stroke.color
    };
    egui::Frame::new()
        .fill(v.extreme_bg_color)
        .stroke(egui::Stroke::new(1.0, edge))
        .corner_radius(8)
}

fn field(
    ui: &mut egui::Ui,
    key: &str,
    width: f32,
    text: &mut String,
    hint: &str,
) -> egui::Response {
    let id = ui.make_persistent_id(key);
    let focused = ui.memory(|m| m.has_focus(id));
    boxed(ui, focused)
        .inner_margin(egui::Margin::symmetric(10, 0))
        .show(ui, |ui| {
            ui.add_sized(
                [width - 22.0, FIELD_H - 2.0],
                egui::TextEdit::singleline(text)
                    .id(id)
                    .frame(egui::Frame::NONE)
                    .align(egui::Align2::LEFT_CENTER)
                    .hint_text(hint),
            )
        })
        .inner
}

/// 一行仓库：名字在上，描述在下，私有仓库右侧带标记。
fn repo_row(ui: &mut egui::Ui, repo: &GithubRepo, selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), ROW_H),
        egui::Sense::click(),
    );
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, &repo.full_name)
    });
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let v = ui.visuals();
    if selected {
        ui.painter().rect_filled(rect, 6, v.selection.bg_fill);
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, 6, v.widgets.hovered.weak_bg_fill);
    }
    let name_color = if selected {
        v.selection.stroke.color
    } else {
        v.strong_text_color()
    };
    let mut inner = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(egui::vec2(10.0, 4.0)))
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    if repo.private {
        inner.label(
            RichText::new(t("私有", "Private"))
                .small()
                .color(panes::weak_color()),
        );
    }
    inner.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        if repo.description.is_empty() {
            ui.add_space(8.0);
        }
        let name = RichText::new(&repo.full_name).color(name_color);
        ui.add(egui::Label::new(name).truncate().selectable(false));
        if !repo.description.is_empty() {
            let about = RichText::new(&repo.description).small().color(if selected {
                name_color
            } else {
                panes::weak_color()
            });
            ui.add(egui::Label::new(about).truncate().selectable(false));
        }
    });
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clone_errors_show_localized_text() {
        let result = spawn::<()>(&egui::Context::default(), async {
            anyhow::bail!(rd_core::msg!(NameExists, "sample-project"))
        });
        let message = result
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap_err();
        assert!(message.contains("sample-project"));
        assert!(!message.contains("NameExists") && !message.contains(char::is_control));
    }

    #[test]
    fn opening_the_dialog_takes_focus_from_the_workbench() {
        let ctx = egui::Context::default();
        let background_id = egui::Id::unique("background-terminal");
        let mut background = String::new();
        let mut dialog = CloneDialog::new("/workspace".into());
        let mut frame = |show_dialog, events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 600.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.add(egui::TextEdit::singleline(&mut background).id(background_id));
                    if show_dialog {
                        dialog.show(&ctx);
                    } else {
                        ui.memory_mut(|m| m.request_focus(background_id));
                    }
                },
            );
            out.textures_delta.clear();
        };
        frame(false, vec![]);
        assert!(ctx.memory(|m| m.has_focus(background_id)));
        frame(true, vec![]); // 新对话框的尺寸测量帧
        frame(true, vec![]); // 对话框可见时接管焦点
        assert!(!ctx.memory(|m| m.has_focus(background_id)));
        frame(true, vec![egui::Event::Paste("owner/repo".into())]);
        assert_eq!(dialog.source, "owner/repo");
        assert!(background.is_empty());
    }

    #[test]
    fn filtering_preserves_the_address_until_selection() {
        let ctx = egui::Context::default();
        crate::fonts::install_cjk(&ctx);
        let mut dialog = CloneDialog::new("/workspace".repeat(40));
        dialog.source = "old/project".into();
        dialog.filter = Some("new".into());
        dialog.repos = vec![GithubRepo {
            full_name: "new/project".into(),
            description: "description".repeat(60),
            private: true,
        }];
        dialog.repos.push(GithubRepo {
            full_name: "new/second".into(),
            description: String::new(),
            private: false,
        });
        let draw = |dialog: &mut CloneDialog, events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(320.0, 360.0),
                )),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |_| {
                dialog.show(&ctx);
            });
            out.textures_delta.clear();
        };
        for _ in 0..3 {
            draw(&mut dialog, vec![]);
        }
        let layer = ctx.layer_id_at(egui::pos2(160.0, 180.0)).unwrap();
        assert_eq!(layer.order, egui::Order::Foreground);
        let rect = ctx.memory(|m| m.area_rect(layer.id)).unwrap();
        assert!(rect.width() <= 320.0 && rect.height() <= 360.0, "{rect:?}");
        assert_eq!(dialog.source, "old/project");
        let key = |key| {
            vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        draw(&mut dialog, key(egui::Key::ArrowDown));
        assert_eq!(dialog.highlight, 1);
        draw(&mut dialog, key(egui::Key::Enter));
        assert_eq!(dialog.source, "new/second");
        assert!(dialog.filter.is_none());
        assert!(dialog.job.is_none());
        dialog.source = "invalid address".into();
        for _ in 0..3 {
            draw(&mut dialog, vec![]);
        }
        draw(&mut dialog, key(egui::Key::Enter));
        assert!(dialog.job.is_none());
        dialog.error = Some("error".repeat(300));
        for _ in 0..3 {
            draw(&mut dialog, vec![]);
        }
        let rect = ctx.memory(|m| m.area_rect(layer.id)).unwrap();
        assert!(rect.width() <= 320.0 && rect.height() <= 360.0, "{rect:?}");
        dialog.set_parent("/other".into());
        assert!(dialog.error.is_none());
    }
}
