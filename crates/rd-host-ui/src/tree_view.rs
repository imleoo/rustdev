//! 文件树：本机项目和远程宿主机项目共用。这里只画和收集操作，读写磁盘、发请求都由调用方做。

use crate::{
    panes::{tone_color, weak_color},
    widgets::{self, Row},
};
use eframe::egui::{self, RichText};
use rd_host::workspace::ProjectRoots;
use rd_workbench::workbench::{Tone, TreeRow};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TreeEditKind {
    NewFile,
    NewDir,
    Rename,
}

/// 文件树的内联编辑：在 `rel`（新建时是目标父目录，重命名时是原条目）位置编辑 `draft` 名字。
pub struct TreeEdit {
    pub kind: TreeEditKind,
    pub rel: String,
    pub draft: String,
    /// 发起编辑时的项目：`rel` 只在它里面有意义，提交时项目变了就不能再作用。
    pub pid: Option<String>,
}

pub struct Tree<'a> {
    pub rows: &'a [TreeRow],
    pub selected: Option<&'a str>,
    pub pid: Option<&'a str>,
    /// 项目目录的绝对路径；`None` 时不提供“复制完整路径”（旧宿主机不告诉）
    pub root: Option<&'a str>,
    /// 本机工作区：完整路径按每个文件夹各自的位置给
    pub folders: Option<&'a ProjectRoots>,
    pub cjk: bool,
    /// 项目文件就在这台机器上：才能在系统的文件管理器里打开
    pub local: bool,
}

pub enum TreeAction {
    Toggle(String),
    Expand(String),
    Open {
        rel: String,
        pinned: bool,
    },
    /// 内联输入框提交了名字（可能是空串，表示放弃）
    Commit(TreeEdit, String),
    Delete {
        rel: String,
        name: String,
    },
    /// 在系统的文件管理器里定位
    Reveal(String),
}

fn t(cjk: bool, zh: &'static str, en: &'static str) -> &'static str {
    if cjk {
        zh
    } else {
        en
    }
}

/// 树里的相对路径统一用 `/`；复制出去时按项目所在系统的分隔符给。
/// 根路径是 Windows 写法（盘符或 UNC）才换成反斜杠：看的是被看的那台机器，不是本机。
pub fn display_path(root: Option<&str>, rel: &str, full: bool) -> String {
    let windows = root.is_some_and(|r| r.starts_with("\\\\") || r.get(1..2) == Some(":"));
    let sep = if windows { "\\" } else { "/" };
    let rel = rel.replace('/', sep);
    match root.filter(|_| full) {
        Some(root) => format!("{}{sep}{rel}", root.trim_end_matches(['/', '\\'])),
        None => rel,
    }
}

/// 删除确认框的正文。
pub fn delete_body(name: &str, cjk: bool) -> String {
    if cjk {
        format!("「{name}」会被永久删除，且无法撤销。")
    } else {
        format!("“{name}” will be deleted permanently and cannot be undone.")
    }
}

/// 整行可点，文件夹有折叠箭头和缩进线，文件带 Git 状态字母，含改动的文件夹显示圆点，忽略项变灰。
/// 行上右键：新建 / 在文件管理器中显示（仅本机）/ 复制路径 / 重命名 / 删除；新建与重命名在树里内联输入，回车或点别处提交，Esc 取消。
pub fn show(
    ui: &mut egui::Ui,
    id_salt: &str,
    tree: &Tree,
    edit: &mut Option<TreeEdit>,
    focus: &mut bool,
) -> Vec<TreeAction> {
    let mut out = Vec::new();
    let mut commit: Option<String> = None;
    let mut cancel = false;
    let cjk = tree.cjk;
    let start = |edit: &mut Option<TreeEdit>, focus: &mut bool, kind, rel: &str, draft: &str| {
        *edit = Some(TreeEdit {
            kind,
            rel: rel.to_string(),
            draft: draft.to_string(),
            pid: tree.pid.map(str::to_string),
        });
        *focus = true;
    };
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .id_salt(id_salt)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            // 项目根下的新建草稿排在最顶上
            if edit
                .as_ref()
                .is_some_and(|e| e.rel.is_empty() && e.kind != TreeEditKind::Rename)
            {
                draft_row(ui, edit, *focus, 0, cjk, &mut commit, &mut cancel);
            }
            for r in tree.rows {
                // 重命名草稿：原行换成输入框
                if edit
                    .as_ref()
                    .is_some_and(|e| e.kind == TreeEditKind::Rename && e.rel == r.rel)
                {
                    draft_row(ui, edit, *focus, r.depth, cjk, &mut commit, &mut cancel);
                    continue;
                }
                let letter = r.status.map(|(c, _)| c.to_string());
                let mut row = Row::new(&r.name);
                row.tree_entry = true;
                row.depth = r.depth;
                row.chevron = r.is_dir.then_some(r.expanded);
                row.selected = !r.is_dir && tree.selected == Some(r.rel.as_str());
                if let (Some((_, tone)), Some(l)) = (r.status, letter.as_deref()) {
                    row.color = Some(tone_color(tone));
                    row.right = Some((l, tone_color(tone)));
                } else if r.dirty {
                    row.color = Some(tone_color(Tone::Modified));
                    row.right = Some(("●", tone_color(Tone::Modified)));
                } else if r.ignored {
                    row.color = Some(weak_color());
                }
                let resp = widgets::row(ui, &row, &[]).response;
                resp.context_menu(|ui| {
                    let parent = if r.is_dir {
                        r.rel.as_str()
                    } else {
                        r.rel.rsplit_once('/').map_or("", |(p, _)| p)
                    };
                    if ui.button(t(cjk, "新建文件", "New File…")).clicked() {
                        if r.is_dir && !r.expanded {
                            out.push(TreeAction::Expand(r.rel.clone()));
                        }
                        start(edit, focus, TreeEditKind::NewFile, parent, "");
                        ui.close();
                    }
                    if ui.button(t(cjk, "新建文件夹", "New Folder…")).clicked() {
                        if r.is_dir && !r.expanded {
                            out.push(TreeAction::Expand(r.rel.clone()));
                        }
                        start(edit, focus, TreeEditKind::NewDir, parent, "");
                        ui.close();
                    }
                    ui.separator();
                    if tree.local && ui.button(crate::reveal::label(cjk)).clicked() {
                        out.push(TreeAction::Reveal(r.rel.clone()));
                        ui.close();
                    }
                    if tree.root.is_some()
                        && ui.button(t(cjk, "复制完整路径", "Copy Path")).clicked()
                    {
                        let full = tree
                            .folders
                            .and_then(|f| f.absolute(&r.rel))
                            .map(|p| rd_host::simplified_path(p).display().to_string());
                        ui.ctx().copy_text(
                            full.unwrap_or_else(|| display_path(tree.root, &r.rel, true)),
                        );
                        ui.close();
                    }
                    if ui
                        .button(t(cjk, "复制相对路径", "Copy Relative Path"))
                        .clicked()
                    {
                        ui.ctx().copy_text(display_path(tree.root, &r.rel, false));
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(t(cjk, "重命名", "Rename…")).clicked() {
                        start(edit, focus, TreeEditKind::Rename, &r.rel, &r.name);
                        ui.close();
                    }
                    if ui
                        .button(
                            RichText::new(t(cjk, "删除…", "Delete…"))
                                .color(tone_color(Tone::Conflict)),
                        )
                        .clicked()
                    {
                        out.push(TreeAction::Delete {
                            rel: r.rel.clone(),
                            name: r.name.clone(),
                        });
                        ui.close();
                    }
                });
                if resp.double_clicked() && !r.is_dir {
                    out.push(TreeAction::Open {
                        rel: r.rel.clone(),
                        pinned: true,
                    });
                } else if resp.clicked() {
                    out.push(if r.is_dir {
                        TreeAction::Toggle(r.rel.clone())
                    } else {
                        TreeAction::Open {
                            rel: r.rel.clone(),
                            pinned: false,
                        }
                    });
                }
                // 目录下的新建草稿行：紧跟目录行之后，深一层缩进
                if r.is_dir
                    && edit
                        .as_ref()
                        .is_some_and(|e| e.kind != TreeEditKind::Rename && e.rel == r.rel)
                {
                    draft_row(ui, edit, *focus, r.depth + 1, cjk, &mut commit, &mut cancel);
                }
            }
        });
    // 本帧刚从菜单发起的编辑，下一帧才画输入框：焦点标记要留着
    if commit.is_some() || cancel {
        *focus = false;
    }
    if cancel {
        *edit = None;
    }
    if let Some(name) = commit {
        if let Some(e) = edit.take() {
            out.push(TreeAction::Commit(e, name));
        }
    }
    out
}

/// 渲染一行内联名字输入框；Enter 或失焦提交（空名字当取消），Esc 取消。
fn draft_row(
    ui: &mut egui::Ui,
    edit: &mut Option<TreeEdit>,
    focus: bool,
    depth: usize,
    cjk: bool,
    commit: &mut Option<String>,
    cancel: &mut bool,
) {
    let Some(edit) = edit.as_mut() else {
        return;
    };
    ui.horizontal(|ui| {
        ui.add_space(depth as f32 * 16.0 + 8.0);
        let id = ui
            .scope_id()
            .with(("tree_edit", edit.rel.clone(), format!("{:?}", edit.kind)));
        let resp = ui.add(
            egui::TextEdit::singleline(&mut edit.draft)
                .id(id)
                .desired_width(ui.available_width().max(80.0))
                .hint_text(match edit.kind {
                    TreeEditKind::NewFile => t(cjk, "文件名", "File name"),
                    TreeEditKind::NewDir => t(cjk, "文件夹名", "Folder name"),
                    TreeEditKind::Rename => t(cjk, "新名字", "New name"),
                }),
        );
        // 抢焦点直到拿到为止（菜单关掉的那一帧可能还拿不到）
        if focus && !resp.has_focus() && !resp.lost_focus() {
            resp.request_focus();
        }
        let pressed = |k| ui.input(|i| i.key_pressed(k));
        // egui 在帧首处理 Esc 时会让输入框先失焦：这一帧 `has_focus` 已经是假、`lost_focus` 是真，
        // 所以 Esc 要在“有焦点或刚失焦”时都算取消，不然会落进下面“失焦即提交”的分支
        if (resp.has_focus() || resp.lost_focus()) && pressed(egui::Key::Escape) {
            *cancel = true;
        } else if (resp.has_focus() && pressed(egui::Key::Enter)) || (resp.lost_focus() && !*cancel)
        {
            *commit = Some(edit.draft.clone());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 在文件树的内联输入框里按 Esc 是取消，不是提交。egui 在帧首按 Esc 会让输入框先失焦，
    /// 只认“有焦点时的 Esc”就会落进“失焦即提交”的分支，把半成品名字落盘。
    #[test]
    fn escape_in_the_tree_name_box_cancels_instead_of_committing() {
        let ctx = egui::Context::default();
        let mut edit = Some(TreeEdit {
            kind: TreeEditKind::NewFile,
            rel: String::new(),
            draft: "half-typed".into(),
            pid: None,
        });
        let run = |ctx: &egui::Context,
                   edit: &mut Option<TreeEdit>,
                   focus: bool,
                   events: Vec<egui::Event>| {
            let mut commit = None;
            let mut cancel = false;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 400.0),
                )),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                draft_row(ui, edit, focus, 0, true, &mut commit, &mut cancel)
            });
            out.textures_delta.clear();
            (commit, cancel)
        };
        run(&ctx, &mut edit, true, vec![]);
        run(&ctx, &mut edit, false, vec![]);
        let esc = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let (commit, cancel) = run(&ctx, &mut edit, false, vec![esc]);
        assert!(commit.is_none(), "Esc 把没写完的名字提交了：{commit:?}");
        assert!(cancel, "Esc 要取消");
    }

    #[test]
    fn copied_paths_use_the_separator_of_the_machine_that_owns_the_project() {
        assert_eq!(display_path(Some("/p/x/"), "a/b", true), "/p/x/a/b");
        assert_eq!(display_path(Some("C:\\p"), "a/b", true), "C:\\p\\a\\b");
        assert_eq!(display_path(Some("C:\\p"), "a/b", false), "a\\b");
        assert_eq!(display_path(None, "a/b", false), "a/b");
    }
}
