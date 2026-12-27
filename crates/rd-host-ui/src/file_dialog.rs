//! 远程项目的“打开文件 / 另存为”对话框。系统文件对话框看不到对端磁盘，
//! 所以在应用里浏览项目目录：内容来自 [`Workbench::listing`]，和文件树同一份。

use crate::widgets;
use eframe::egui::{self, RichText};
use rd_core::proto::DirEntry;
use rd_workbench::workbench::Workbench;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FileChoice {
    Open(String),
    /// （原标签，目标路径）
    Save(String, String),
}

pub(crate) struct FileDialog {
    /// 打开时的项目；换了项目对话框作废
    project: String,
    /// 另存为时原标签的路径；`None` 是打开文件
    source: Option<String>,
    dir: String,
    /// 打开时是选中的文件名，另存为时是要存的文件名
    name: String,
    focus_on_open: bool,
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

impl FileDialog {
    pub fn open(wb: &Workbench) -> Self {
        let dir = wb
            .active_tab()
            .and_then(|t| t.rel.rsplit_once('/').map(|(d, _)| d.to_string()))
            .unwrap_or_default();
        Self {
            project: wb.active_project_id().unwrap_or_default().to_string(),
            source: None,
            dir,
            name: String::new(),
            focus_on_open: true,
        }
    }

    pub fn save_as(wb: &Workbench, source: &str) -> Self {
        let mut d = Self::open(wb);
        d.name = source.rsplit('/').next().unwrap_or(source).to_string();
        d.source = Some(source.to_string());
        d
    }

    /// 画一帧。返回 `true` 表示对话框该关了；选好的结果写进 `chosen`。
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        wb: &mut Workbench,
        chosen: &mut Option<FileChoice>,
    ) -> bool {
        if wb.active_project_id() != Some(self.project.as_str()) {
            return true;
        }
        let saving = self.source.is_some();
        let title = if saving {
            wb.t("另存为", "Save As")
        } else {
            wb.t("打开文件", "Open File")
        };
        let entries = wb.listing(&self.dir);
        let root = wb.root_display().unwrap_or_default();
        let mut focus = self.focus_on_open;
        let mut close = false;
        let mut confirm = false;
        let mut enter: Option<String> = None;
        let choice = widgets::dialog(ctx, "remote_file_dialog", title, 460.0, |ui| {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!self.dir.is_empty(), egui::Button::new("⬆"))
                    .on_hover_text(wb.t("上一级", "Up"))
                    .clicked()
                {
                    enter = Some(
                        self.dir
                            .rsplit_once('/')
                            .map(|(p, _)| p.to_string())
                            .unwrap_or_default(),
                    );
                }
                let path = if self.dir.is_empty() {
                    root.clone()
                } else {
                    format!("{root}/{}", self.dir)
                };
                ui.add(
                    egui::Label::new(
                        RichText::new(&path)
                            .small()
                            .color(crate::panes::weak_color()),
                    )
                    .truncate(),
                )
                .on_hover_text(path);
            });
            let list_height = (ctx.content_rect().height() - 240.0).clamp(78.0, 280.0);
            egui::ScrollArea::vertical()
                .id_salt(&self.dir)
                .max_height(list_height)
                .min_scrolled_height(list_height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let (dirs, files): (Vec<_>, Vec<_>) = entries.iter().partition(|e| e.is_dir);
                    if entries.is_empty() {
                        widgets::dialog_hint(
                            ui,
                            wb.t("此处暂无文件或文件夹", "No files or folders to show"),
                        );
                    }
                    for e in dirs {
                        let row = entry_button(ui, false, "📁", &e.name);
                        if !saving && std::mem::take(&mut focus) {
                            row.request_focus();
                        }
                        if row.clicked() {
                            enter = Some(join(&self.dir, &e.name));
                        }
                    }
                    for e in files {
                        let r = entry_button(ui, self.name == e.name, "📄", &e.name);
                        if !saving && std::mem::take(&mut focus) {
                            r.request_focus();
                        }
                        if r.clicked() {
                            self.name = e.name.clone();
                        }
                        if !saving
                            && (r.double_clicked()
                                || (r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))))
                        {
                            self.name = e.name.clone();
                            confirm = true;
                        }
                    }
                });
            if saving {
                ui.label(wb.t("新文件名", "New file name"));
                let r = ui.add(
                    egui::TextEdit::singleline(&mut self.name)
                        .hint_text(wb.t("输入文件名", "Enter file name"))
                        .desired_width(f32::INFINITY),
                );
                confirm |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if std::mem::take(&mut focus) || ui.memory(|m| m.focused().is_none()) {
                    r.request_focus();
                }
                let name = self.name.trim();
                let invalid = if name.is_empty() {
                    None
                } else if !valid_name(name) {
                    Some(wb.t(
                        "请输入有效的文件名，目录请在上方选择",
                        "Enter a valid name and choose the folder above",
                    ))
                } else if entries.iter().any(|e| e.name == name) {
                    Some(wb.t(
                        "同名文件或文件夹已存在",
                        "A file or folder with this name exists",
                    ))
                } else {
                    None
                };
                if let Some(message) = invalid {
                    ui.add(
                        egui::Label::new(
                            RichText::new(message)
                                .small()
                                .color(crate::panes::warn_color()),
                        )
                        .truncate(),
                    )
                    .on_hover_text(message);
                }
            }
            let choice = self.choice(&entries);
            widgets::dialog_actions(ui, |ui| {
                let ok = if saving {
                    wb.t("保存", "Save")
                } else {
                    wb.t("打开", "Open")
                };
                let ready = choice.is_some();
                ui.add_enabled_ui(ready, |ui| {
                    if widgets::primary_button(ui, ok).clicked() {
                        confirm = true;
                    }
                });
                let cancel = widgets::secondary_button(ui, wb.t("取消", "Cancel"));
                if focus {
                    cancel.request_focus();
                }
                close |= cancel.clicked();
            });
            choice
        })
        .flatten();
        self.focus_on_open = false;
        if close || widgets::escape_pressed(ctx) {
            return true;
        }
        if let Some(dir) = enter {
            self.dir = dir;
            self.focus_on_open = !saving;
            if !saving {
                self.name.clear();
            }
        } else if confirm {
            if let Some(c) = choice {
                *chosen = Some(c);
                close = true;
            }
        }
        close
    }

    /// 点下确认时选中了什么：打开只认目录里现有的文件，另存为不覆盖任何同名项。
    fn choice(&self, entries: &[DirEntry]) -> Option<FileChoice> {
        let name = if self.source.is_some() {
            self.name.trim()
        } else {
            &self.name
        };
        if !valid_name(name) {
            return None;
        }
        let found = entries.iter().find(|e| e.name == name);
        let target = join(&self.dir, name);
        match (&self.source, found) {
            (Some(source), None) => Some(FileChoice::Save(source.clone(), target)),
            (None, Some(e)) if !e.is_dir => Some(FileChoice::Open(target)),
            _ => None,
        }
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', '\\', '\0'])
}

fn entry_button(ui: &mut egui::Ui, selected: bool, icon: &str, name: &str) -> egui::Response {
    ui.add(
        egui::Button::selectable(selected, format!("{icon} {name}"))
            .min_size(egui::vec2(ui.available_width(), 26.0))
            .wrap_mode(egui::TextWrapMode::Truncate),
    )
    .on_hover_text(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, is_dir: bool) -> DirEntry {
        DirEntry {
            name: name.into(),
            is_dir,
            size: 0,
            modified: None,
        }
    }

    fn dialog(source: Option<&str>, name: &str) -> FileDialog {
        FileDialog {
            project: "p".into(),
            source: source.map(str::to_string),
            dir: "src".into(),
            name: name.into(),
            focus_on_open: true,
        }
    }

    #[test]
    fn opening_takes_only_an_existing_file_and_saving_never_overwrites() {
        let entries = [entry("a.rs", false), entry("sub", true)];
        assert_eq!(
            dialog(None, "a.rs").choice(&entries),
            Some(FileChoice::Open("src/a.rs".into()))
        );
        for name in ["", "sub", "missing.rs", "../a.rs"] {
            assert_eq!(dialog(None, name).choice(&entries), None, "{name}");
        }
        assert_eq!(
            dialog(Some("src/a.rs"), " b.rs ").choice(&entries),
            Some(FileChoice::Save("src/a.rs".into(), "src/b.rs".into()))
        );
        for name in ["a.rs", "sub", "x/y.rs", "x\\y.rs", "  ", ".", ".."] {
            assert_eq!(
                dialog(Some("src/a.rs"), name).choice(&entries),
                None,
                "{name}"
            );
        }
    }
}
