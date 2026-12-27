//! 源代码管理面板与推送确认框：本机项目和远程宿主机项目共用。只画和收集操作。

use crate::{
    panes::{tone_color, weak_color},
    widgets::{self, Row},
};
use eframe::egui::{self, RichText};
use rd_host::git::{Branch, Change};
use rd_workbench::workbench::{status_of, OpResult, Tone};

pub struct Git<'a> {
    pub staged: &'a [Change],
    pub unstaged: &'a [Change],
    /// 读不出 git 状态的原因
    pub error: Option<&'a str>,
    /// 确认不是仓库：整个面板只显示一句话
    pub not_a_repo: bool,
    pub busy: Option<&'a str>,
    pub last_op: Option<&'a OpResult>,
    /// 额外的一条提示（内容，是否错误）
    pub message: Option<&'a (String, bool)>,
    /// 正在看的改动：（路径，`Some(是否暂存区)` 是差异视图，`None` 是直接看文件）
    pub selected: Option<(&'a str, Option<bool>)>,
    /// `Some(选中了吗)`：列表顶上给一个“全部改动”入口
    pub all_changes: Option<bool>,
    pub cjk: bool,
    /// `None`：这个项目看不了分支（远程）
    pub branches: Option<Branches<'a>>,
}

pub struct Branches<'a> {
    /// 当前分支名；游离状态是 `HEAD`
    pub current: Option<&'a str>,
    pub open: bool,
    pub list: &'a [Branch],
}

#[derive(Debug)]
pub enum GitAction {
    ToggleBranches,
    Open(Change, bool),
    OpenAll,
    Stage(Vec<String>),
    Unstage(Vec<String>),
    StageAll,
    UnstageAll,
    Commit,
    Push,
    ClearOp,
}

fn t(cjk: bool, zh: &'static str, en: &'static str) -> &'static str {
    if cjk {
        zh
    } else {
        en
    }
}

/// 提交框与按钮在最上面（不随列表滚动），下面是可折叠的两组改动。
pub fn show(
    ui: &mut egui::Ui,
    git: &Git,
    commit_msg: &mut String,
    collapsed: &mut [bool; 2],
) -> Vec<GitAction> {
    let mut out = Vec::new();
    let cjk = git.cjk;
    let busy = git.busy.is_some();
    if git.not_a_repo {
        ui.label(
            RichText::new(t(cjk, "不是 Git 仓库", "Not a Git repository")).color(weak_color()),
        );
        return out;
    }
    if let Some(e) = git.error {
        ui.label(RichText::new(e).small().color(tone_color(Tone::Conflict)));
    }
    ui.add(
        egui::TextEdit::multiline(commit_msg)
            .desired_rows(3)
            .desired_width(ui.available_width())
            .hint_text(t(cjk, "提交说明", "Commit message")),
    );
    ui.add_space(2.0);
    let commit_hint = if git.staged.is_empty() {
        Some(t(cjk, "先暂存要提交的改动", "Stage the changes to commit"))
    } else if commit_msg.trim().is_empty() {
        Some(t(cjk, "填写提交说明", "Enter a commit message"))
    } else {
        None
    };
    ui.columns(2, |cols| {
        let can_commit = !busy && commit_hint.is_none();
        let w = cols[0].available_width();
        if cols[0]
            .add_enabled(
                can_commit,
                egui::Button::new(format!(
                    "✓ {} ({})",
                    t(cjk, "提交", "Commit"),
                    git.staged.len()
                ))
                .min_size(egui::vec2(w, 26.0)),
            )
            .on_hover_text(t(
                cjk,
                "提交已暂存的更改；仓库里的 pre-commit 等钩子会照常执行",
                "Commits staged changes; repo hooks such as pre-commit run as usual",
            ))
            .clicked()
        {
            out.push(GitAction::Commit);
        }
        let w = cols[1].available_width();
        if cols[1]
            .add_enabled(
                !busy,
                egui::Button::new(t(cjk, "推送…", "Push…")).min_size(egui::vec2(w, 26.0)),
            )
            .on_hover_text(t(
                cjk,
                "先显示要推送的内容，确认后才会推送",
                "Shows what will be pushed first; nothing is sent until you confirm",
            ))
            .clicked()
        {
            out.push(GitAction::Push);
        }
    });
    if let Some(hint) = commit_hint.filter(|_| !busy) {
        widgets::dialog_hint(ui, hint);
    }
    if let Some(b) = git.busy {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(b).small().color(weak_color()));
        });
    }
    ui.separator();
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .id_salt("scm")
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            // 上一次操作的结果：git 与钩子的原始输出
            if let Some(r) = git.last_op {
                let tone = tone_color(if r.ok { Tone::Added } else { Tone::Conflict });
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{} {}", if r.ok { "✓" } else { "✗" }, r.title))
                            .small()
                            .strong()
                            .color(tone),
                    );
                    if widgets::glyph_button(ui, widgets::Glyph::Close, true).clicked() {
                        out.push(GitAction::ClearOp);
                    }
                });
                if !r.output.is_empty() {
                    egui::ScrollArea::vertical()
                        .max_height(120.0)
                        .id_salt("op-output")
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&r.output).monospace().small().color(if r.ok {
                                        weak_color()
                                    } else {
                                        tone
                                    }),
                                )
                                .wrap(),
                            );
                        });
                }
            }
            if let Some((m, err)) = git.message {
                let tone = tone_color(if *err { Tone::Conflict } else { Tone::Added });
                ui.add(egui::Label::new(RichText::new(m).small().color(tone)).wrap());
            }
            if let Some(b) = &git.branches {
                branch_section(ui, b, cjk, &mut out);
            }
            if git.staged.is_empty() && git.unstaged.is_empty() && git.error.is_none() {
                ui.add_space(6.0);
                ui.label(RichText::new(t(cjk, "没有改动", "No changes")).color(weak_color()));
            } else if let Some(selected) = git.all_changes {
                let mut all = Row::new(t(cjk, "全部改动", "All changes"));
                all.strong = true;
                all.guides = false;
                all.selected = selected;
                if widgets::row(ui, &all, &[]).response.clicked() {
                    out.push(GitAction::OpenAll);
                }
            }
            for (idx, (title, list, is_staged)) in [
                (t(cjk, "暂存的更改", "Staged Changes"), git.staged, true),
                (t(cjk, "更改", "Changes"), git.unstaged, false),
            ]
            .into_iter()
            .enumerate()
            {
                if list.is_empty() {
                    continue;
                }
                let count = list.len().to_string();
                let mut head = Row::new(title);
                head.chevron = Some(!collapsed[idx]);
                head.strong = true;
                head.guides = false;
                head.right = Some((&count, weak_color()));
                let all_action = if is_staged {
                    ("−", t(cjk, "全部取消暂存", "Unstage all"))
                } else {
                    ("+", t(cjk, "全部暂存", "Stage all"))
                };
                let actions: &[(&str, &str)] = std::slice::from_ref(&all_action);
                let row = widgets::row(ui, &head, actions);
                if row.action == Some(0) && !busy {
                    out.push(if is_staged {
                        GitAction::UnstageAll
                    } else {
                        GitAction::StageAll
                    });
                } else if row.response.clicked() {
                    collapsed[idx] = !collapsed[idx];
                }
                if collapsed[idx] {
                    continue;
                }
                for c in list {
                    let (ch, tone) = status_of(c, is_staged);
                    let (name, dir) = c
                        .path
                        .rsplit_once('/')
                        .map_or((c.path.as_str(), ""), |(d, n)| (n, d));
                    let letter = ch.to_string();
                    let mut item = Row::new(name);
                    item.color = Some(tone_color(tone));
                    item.hint = Some(dir);
                    item.right = Some((&letter, tone_color(tone)));
                    item.guides = false;
                    item.selected = git.selected.is_some_and(|(rel, staged)| {
                        rel == c.path
                            && (staged == Some(is_staged) || (c.untracked() && staged.is_none()))
                    });
                    let one = if is_staged {
                        ("−", t(cjk, "取消暂存", "Unstage"))
                    } else {
                        ("+", t(cjk, "暂存", "Stage"))
                    };
                    let actions: &[(&str, &str)] = std::slice::from_ref(&one);
                    let row = widgets::row(ui, &item, actions);
                    if row.action == Some(0) && !busy {
                        let paths: Vec<String> = std::iter::once(c.path.clone())
                            .chain(c.orig.clone())
                            .collect();
                        out.push(if is_staged {
                            GitAction::Unstage(paths)
                        } else {
                            GitAction::Stage(paths)
                        });
                    } else if row.response.clicked() {
                        out.push(GitAction::Open(c.clone(), is_staged));
                    }
                    row.response.on_hover_text(&c.path);
                }
            }
        });
    out
}

/// 只读的分支列表：标题行显示当前分支，展开后分本地、远端两组。
fn branch_section(ui: &mut egui::Ui, b: &Branches, cjk: bool, out: &mut Vec<GitAction>) {
    let current = match b.current {
        Some("HEAD") => t(cjk, "游离 HEAD", "detached HEAD"),
        Some(name) => name,
        None => "",
    };
    let mut head = Row::new(t(cjk, "分支", "Branches"));
    head.chevron = Some(b.open);
    head.strong = true;
    head.guides = false;
    head.hint = Some(current);
    let row = widgets::row(ui, &head, &[]);
    if row.response.clicked() {
        out.push(GitAction::ToggleBranches);
    }
    if !b.open {
        return;
    }
    if b.list.is_empty() {
        ui.label(RichText::new(t(cjk, "没有分支", "No branches")).color(weak_color()));
    }
    for (title, remote) in [
        (t(cjk, "本地", "Local"), false),
        (t(cjk, "远端", "Remote"), true),
    ] {
        if !b.list.iter().any(|x| x.remote == remote) {
            continue;
        }
        ui.label(RichText::new(title).small().color(weak_color()));
        for branch in b.list.iter().filter(|x| x.remote == remote) {
            let track = branch_track(branch, cjk);
            let mut item = Row::new(&branch.name);
            item.guides = false;
            item.strong = branch.current;
            item.selected = branch.current;
            item.right = (!track.is_empty()).then(|| (track.as_str(), weak_color()));
            let upstream = branch
                .upstream
                .as_deref()
                .map(|u| format!("\n→ {u}"))
                .unwrap_or_default();
            widgets::row(ui, &item, &[])
                .response
                .on_hover_text(format!("{}\n{}{upstream}", branch.name, branch.last_commit));
        }
    }
    ui.add_space(4.0);
}

/// 与上游的差距：`↑2 ↓1`。
fn branch_track(b: &Branch, cjk: bool) -> String {
    if b.gone {
        return t(cjk, "上游已删除", "upstream gone").to_string();
    }
    [("↑", b.ahead), ("↓", b.behind)]
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .map(|(arrow, n)| format!("{arrow}{n}"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub struct PushInfo<'a> {
    pub branch: &'a str,
    pub remote: &'a str,
    pub remote_branch: &'a str,
    pub url: &'a str,
    pub ahead: usize,
    pub new_upstream: bool,
    pub commits: &'a [String],
}

pub enum PushState<'a> {
    Loading,
    Failed(&'a str),
    Ready(PushInfo<'a>),
}

/// 推送：先显示会推送什么，用户确认后才真正推送。返回 `Some(true)` 确认、`Some(false)` 关闭。
pub fn push_dialog(ctx: &egui::Context, state: &PushState, cjk: bool) -> Option<bool> {
    let mut decision = None;
    let esc = widgets::escape_pressed(ctx);
    let close = |ui: &mut egui::Ui, decision: &mut Option<bool>| {
        widgets::dialog_actions(ui, |ui| {
            if widgets::secondary_button(ui, t(cjk, "关闭", "Close")).clicked() {
                *decision = Some(false);
            }
        });
    };
    match state {
        PushState::Loading => {
            widgets::dialog(ctx, "push_loading", t(cjk, "推送", "Push"), 360.0, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(t(
                        cjk,
                        "正在检查要推送的内容…",
                        "Checking what will be pushed…",
                    ));
                });
                widgets::dialog_actions(ui, |ui| {
                    if widgets::secondary_button(ui, t(cjk, "取消", "Cancel")).clicked() {
                        decision = Some(false);
                    }
                });
            });
        }
        PushState::Failed(e) => {
            widgets::dialog(
                ctx,
                "push_failed",
                t(cjk, "不能推送", "Can't push"),
                420.0,
                |ui| {
                    ui.label(RichText::new(*e).color(tone_color(Tone::Conflict)));
                    close(ui, &mut decision);
                },
            );
        }
        PushState::Ready(plan) => {
            widgets::dialog(
                ctx,
                "push_confirm",
                t(cjk, "确认推送", "Confirm push"),
                460.0,
                |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{}  →  {}/{}",
                            plan.branch, plan.remote, plan.remote_branch
                        ))
                        .strong(),
                    );
                    ui.label(RichText::new(plan.url).small().color(weak_color()));
                    if plan.ahead == 0 && !plan.new_upstream {
                        ui.label(t(cjk, "没有要推送的提交", "Nothing to push"));
                        close(ui, &mut decision);
                        return;
                    }
                    let upstream = if !plan.new_upstream {
                        ""
                    } else {
                        t(
                            cjk,
                            "；远端还没有这个分支，推送后会建立并关联",
                            "; the branch is new on the remote and will be set as upstream",
                        )
                    };
                    ui.label(if cjk {
                        format!("{} 个提交{upstream}", plan.ahead)
                    } else {
                        format!("{} commit(s){upstream}", plan.ahead)
                    });
                    egui::ScrollArea::vertical()
                        .id_salt("push_commits")
                        .max_height(220.0)
                        .show(ui, |ui| {
                            for c in plan.commits {
                                ui.label(RichText::new(c).monospace().small());
                            }
                            if plan.ahead > plan.commits.len() {
                                ui.label(
                                    RichText::new(format!(
                                        "… +{}",
                                        plan.ahead - plan.commits.len()
                                    ))
                                    .small()
                                    .color(weak_color()),
                                );
                            }
                        });
                    ui.label(
                        RichText::new(t(
                            cjk,
                            "不会强制推送；认证用项目所在机器上已有的 SSH 密钥或凭据助手。",
                            "Never forced; authentication uses the SSH keys or credential helper on the machine that holds the project.",
                        ))
                        .small()
                        .color(weak_color()),
                    );
                    widgets::dialog_actions(ui, |ui| {
                        if widgets::primary_button(ui, t(cjk, "推送", "Push")).clicked() {
                            decision = Some(true);
                        }
                        if widgets::secondary_button(ui, t(cjk, "取消", "Cancel")).clicked() {
                            decision = Some(false);
                        }
                    });
                },
            );
        }
    }
    if decision.is_none() && esc {
        decision = Some(false);
    }
    decision
}
