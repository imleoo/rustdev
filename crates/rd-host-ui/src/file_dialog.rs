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
        let exists = entries.iter().any(|e| e.name == self.name.trim());
        let root = wb.root_display().unwrap_or_default();
        let mut close = false;
        let mut confirm = false;
        let mut enter: Option<String> = None;
        widgets::dialog(ctx, "remote_file_dialog", title, 460.0, |ui| {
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
                ui.label(
                    RichText::new(format!("{root}/{}", self.dir))
                        .small()
                        .color(crate::panes::weak_color()),
                );
            });
            egui::ScrollArea::vertical()
                .max_height(280.0)
                .min_scrolled_height(280.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let (dirs, files): (Vec<_>, Vec<_>) = entries.iter().partition(|e| e.is_dir);
                    for e in dirs {
                        if ui
                            .selectable_label(false, format!("📁 {}", e.name))
                            .clicked()
                        {
                            enter = Some(join(&self.dir, &e.name));
                        }
                    }
                    for e in files {
                        let r = ui.selectable_label(self.name == e.name, format!("📄 {}", e.name));
                        if r.clicked() {
                            self.name = e.name.clone();
                        }
                        if r.double_clicked() && !saving {
                            self.name = e.name.clone();
                            confirm = true;
                        }
                    }
                });
            if saving {
                let r =
                    ui.add(egui::TextEdit::singleline(&mut self.name).desired_width(f32::INFINITY));
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    confirm = true;
                }
                if exists {
                    ui.label(
                        RichText::new(wb.t("同名文件已经存在", "A file with this name exists"))
                            .small()
                            .color(crate::panes::warn_color()),
                    );
                }
            }
            widgets::dialog_actions(ui, |ui| {
                let ok = if saving {
                    wb.t("保存", "Save")
                } else {
                    wb.t("打开", "Open")
                };
                if widgets::primary_button(ui, ok).clicked() {
                    confirm = true;
                }
                if widgets::secondary_button(ui, wb.t("取消", "Cancel")).clicked() {
                    close = true;
                }
            });
        });
        if widgets::escape_pressed(ctx) {
            close = true;
        }
        if let Some(dir) = enter {
            self.dir = dir;
            if !saving {
                self.name.clear();
            }
        } else if confirm {
            if let Some(c) = self.choice(&entries) {
                *chosen = Some(c);
                close = true;
            }
        }
        close
    }

    /// 点下确认时选中了什么：打开只认目录里现有的文件，另存为不覆盖任何同名项。
    fn choice(&self, entries: &[DirEntry]) -> Option<FileChoice> {
        let name = self.name.trim();
        if name.is_empty() || name.contains(['/', '\\']) {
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
        for name in ["a.rs", "sub", "x/y.rs", "x\\y.rs", "  "] {
            assert_eq!(
                dialog(Some("src/a.rs"), name).choice(&entries),
                None,
                "{name}"
            );
        }
    }
}
