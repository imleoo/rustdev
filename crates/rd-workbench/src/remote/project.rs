//! 协议 8 的项目请求在客户端这一侧：发请求、按编号认应答、把结果整理成界面能直接画的状态。
//! 宿主机版本更旧时（[`RemoteHost::supports_project_requests`] 为假）一条都不发，界面退回只读。

use super::RemoteHost;
use crate::workbench::OpResult;
use rd_core::proto::{
    ClientMsg, CommitBase, EntryToken, ProjectMeta, ProjectRequest, ProjectResult, PushPreview,
    PROJECT_REQ_VERSION,
};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

/// 推送确认走到哪一步。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum RemotePush {
    #[default]
    Idle,
    Loading,
    Ready(PushPreview),
    Failed(String),
}

#[derive(Default)]
pub struct ProjectState {
    pub meta: Option<ProjectMeta>,
    /// `meta.ignored`，目录带结尾的 `/`
    pub ignored: HashSet<String>,
    asked_at: Option<Instant>,
    asking: bool,
    /// 在途时又要求刷新：应答回来再问一次，不然看到的是改动之前的状态
    stale: bool,
    /// 刚新建 / 改名成功的路径，界面取走后打开或展开它
    pub created: Option<String>,
    /// 删除确认框要核对的条目身份，界面取走后弹框
    pub identity: Option<(String, EntryToken)>,
    pub push: RemotePush,
    /// 正在跑的 git 操作
    pub busy: Option<&'static str>,
    pub last_op: Option<OpResult>,
    pub commits_made: u64,
    message: Option<String>,
}

impl RemoteHost {
    pub fn supports_project_requests(&self) -> bool {
        self.version >= PROJECT_REQ_VERSION
    }

    /// 宿主机声明了某项能力（[`rd_core::proto::FEATURE_FILE_OPS`] 等）。
    pub fn has_feature(&self, project: &str, feature: u64) -> bool {
        self.project_states
            .get(project)
            .and_then(|s| s.meta.as_ref())
            .is_some_and(|m| m.features & feature != 0)
    }

    pub fn project_state(&self, project: &str) -> Option<&ProjectState> {
        self.project_states.get(project)
    }

    pub fn project_state_mut(&mut self, project: &str) -> &mut ProjectState {
        self.project_states.entry(project.to_string()).or_default()
    }

    fn request(&mut self, req: ProjectRequest) {
        if !self.supports_project_requests() {
            return;
        }
        self.next_request += 1;
        let id = self.next_request;
        self.pending_requests.insert(id, req.clone());
        self.send(ClientMsg::ProjectReq { id, req });
    }

    /// 界面每帧都可以调用：没有元数据，或距上次询问超过 `max_age` 才发。
    pub fn ensure_meta(&mut self, project: &str, max_age: Duration) {
        let s = self.project_state_mut(project);
        if !s.asking && s.asked_at.is_none_or(|t| t.elapsed() >= max_age) {
            self.ask_meta(project);
        }
    }

    pub fn refresh_meta(&mut self, project: &str) {
        let s = self.project_state_mut(project);
        if s.asking {
            s.stale = true;
        } else {
            self.ask_meta(project);
        }
    }

    fn ask_meta(&mut self, project: &str) {
        if !self.supports_project_requests() {
            return;
        }
        let s = self.project_state_mut(project);
        s.asking = true;
        s.stale = false;
        s.asked_at = Some(Instant::now());
        self.request(ProjectRequest::Meta {
            project: project.into(),
        });
    }

    pub fn create_entry(&mut self, project: &str, parent: &str, name: &str, dir: bool) {
        let (project, parent, name) = (project.into(), parent.into(), name.into());
        self.request(if dir {
            ProjectRequest::CreateDir {
                project,
                parent,
                name,
            }
        } else {
            ProjectRequest::CreateFile {
                project,
                parent,
                name,
            }
        });
    }

    pub fn rename_entry(&mut self, project: &str, path: &str, new_name: &str) {
        self.request(ProjectRequest::Rename {
            project: project.into(),
            path: path.into(),
            new_name: new_name.into(),
        });
    }

    pub fn identify_entry(&mut self, project: &str, path: &str) {
        self.request(ProjectRequest::Identify {
            project: project.into(),
            path: path.into(),
        });
    }

    pub fn delete_entry(&mut self, project: &str, path: &str, expect: EntryToken) {
        self.request(ProjectRequest::Delete {
            project: project.into(),
            path: path.into(),
            expect,
        });
    }

    /// 保存文本文件。Markdown 仍走老消息（旧宿主机也支持）；其他文件需要协议 8。
    pub fn save_file(&mut self, project: &str, path: &str, text: &str, base_rev: &str) {
        let markdown = path
            .rsplit_once('.')
            .is_some_and(|(_, e)| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown"));
        if markdown {
            self.write_file(project, path, text, base_rev);
        } else {
            self.request(ProjectRequest::WriteText {
                project: project.into(),
                path: path.into(),
                data: text.as_bytes().to_vec(),
                base_rev: base_rev.into(),
            });
        }
    }

    pub fn request_file_diff(&mut self, project: &str, path: &str, staged: bool) {
        self.file_diffs
            .remove(&(project.to_string(), path.to_string(), staged));
        self.request(ProjectRequest::Diff {
            project: project.into(),
            path: path.into(),
            staged,
        });
    }

    fn start_op(&mut self, project: &str, title: &'static str, req: ProjectRequest) {
        if !self.supports_project_requests() {
            return;
        }
        let s = self.project_state_mut(project);
        if s.busy.is_some() {
            return;
        }
        s.busy = Some(title);
        s.last_op = None;
        self.request(req);
    }

    pub fn git_stage(&mut self, project: &str, paths: Vec<String>) {
        let project_id = project.to_string();
        self.start_op(
            project,
            "stage",
            ProjectRequest::Stage {
                project: project_id,
                paths,
            },
        );
    }

    pub fn git_unstage(&mut self, project: &str, paths: Vec<String>) {
        let project_id = project.to_string();
        self.start_op(
            project,
            "unstage",
            ProjectRequest::Unstage {
                project: project_id,
                paths,
            },
        );
    }

    pub fn git_stage_all(&mut self, project: &str) {
        let p = project.to_string();
        self.start_op(project, "stage", ProjectRequest::StageAll { project: p });
    }

    pub fn git_unstage_all(&mut self, project: &str) {
        let p = project.to_string();
        self.start_op(
            project,
            "unstage",
            ProjectRequest::UnstageAll { project: p },
        );
    }

    /// 提交：先取此刻的暂存状态，拿到后立刻按它提交。
    pub fn git_commit(&mut self, project: &str, message: String) {
        if self
            .project_state(project)
            .is_some_and(|s| s.busy.is_some())
        {
            return;
        }
        self.project_state_mut(project).message = Some(message);
        let p = project.to_string();
        self.start_op(project, "commit", ProjectRequest::CommitBase { project: p });
    }

    pub fn request_push_plan(&mut self, project: &str) {
        if !self.supports_project_requests() {
            return;
        }
        let s = self.project_state_mut(project);
        s.push = RemotePush::Loading;
        s.last_op = None;
        self.request(ProjectRequest::PushPlan {
            project: project.into(),
        });
    }

    pub fn dismiss_push_plan(&mut self, project: &str) {
        self.project_state_mut(project).push = RemotePush::Idle;
    }

    pub fn confirm_push(&mut self, project: &str) {
        let s = self.project_state_mut(project);
        let RemotePush::Ready(p) = std::mem::take(&mut s.push) else {
            return;
        };
        let req = ProjectRequest::Push {
            project: project.into(),
            plan: p.plan,
        };
        self.start_op(project, "push", req);
    }

    /// 项目从宿主机上关掉了：在途请求的应答随之作废。
    pub(super) fn forget_project_state(&mut self, project: &str) {
        self.project_states.remove(project);
        self.file_diffs.retain(|(p, _, _), _| p != project);
        self.pending_requests.retain(|_, r| r.project() != project);
    }

    pub(super) fn on_project_reply(&mut self, id: u64, result: ProjectResult) {
        let Some(req) = self.pending_requests.remove(&id) else {
            return;
        };
        let project = req.project().to_string();
        use ProjectRequest as Q;
        use ProjectResult as R;
        match (req, result) {
            (Q::Meta { .. }, r) => {
                let s = self.project_state_mut(&project);
                s.asking = false;
                let again = s.stale;
                match r {
                    R::Meta(m) => {
                        s.ignored = m.ignored.iter().cloned().collect();
                        s.meta = Some(m);
                    }
                    R::Failed(e) => self.notices.push((e, true)),
                    _ => {}
                }
                if again {
                    self.ask_meta(&project);
                }
            }
            (Q::CreateFile { parent, .. } | Q::CreateDir { parent, .. }, R::Path(path)) => {
                self.list_dir(&project, &parent);
                self.project_state_mut(&project).created = Some(path);
                self.refresh_meta(&project);
            }
            (Q::Rename { path: old, .. }, R::Path(new)) => {
                self.forget_under(&project, &old);
                self.list_dir(&project, parent_of(&old));
                self.project_state_mut(&project).created = Some(new);
                self.refresh_meta(&project);
            }
            (Q::Delete { path, .. }, R::Deleted) => {
                self.forget_under(&project, &path);
                self.list_dir(&project, parent_of(&path));
                self.refresh_meta(&project);
            }
            (Q::Identify { path, .. }, R::Identity(token)) => {
                self.project_state_mut(&project).identity = Some((path, token));
            }
            (Q::WriteText { path, .. }, R::Written { rev }) => {
                self.written.push((project.clone(), path.clone(), rev));
                self.read_file(&project, &path);
                self.notices.push((format!("已保存 {path}"), false));
                self.last_written = Some((project.clone(), path));
                self.refresh_meta(&project);
            }
            (Q::Diff { path, staged, .. }, R::Diff { text, truncated }) => {
                self.file_diffs.insert(
                    (project, path, staged),
                    super::RemoteDiff { text, truncated },
                );
            }
            (Q::CommitBase { .. }, R::CommitBase(base)) => self.commit_with(&project, base),
            (Q::PushPlan { .. }, R::PushPlan(p)) => {
                self.project_state_mut(&project).push = RemotePush::Ready(p);
            }
            (Q::PushPlan { .. }, R::Failed(e)) => {
                self.project_state_mut(&project).push = RemotePush::Failed(e);
            }
            (_, R::GitOp { ok, output }) => self.finish_op(&project, ok, output),
            (req, R::Failed(e)) => {
                // git 操作的失败和成功显示在同一个地方
                if req.is_write() && self.project_state_mut(&project).busy.is_some() {
                    self.finish_op(&project, false, e);
                } else {
                    self.notices.push((e, true));
                }
            }
            _ => self.notices.push((
                "protocol error: reply does not match the request".into(),
                true,
            )),
        }
    }

    fn commit_with(&mut self, project: &str, base: CommitBase) {
        let Some(message) = self.project_state_mut(project).message.take() else {
            return;
        };
        self.request(ProjectRequest::Commit {
            project: project.into(),
            message,
            base,
        });
    }

    fn finish_op(&mut self, project: &str, ok: bool, output: String) {
        let s = self.project_state_mut(project);
        let title = s.busy.take().unwrap_or("git");
        if ok && title == "commit" {
            s.commits_made += 1;
        }
        s.last_op = Some(OpResult {
            title: title.to_string(),
            ok,
            output,
        });
        self.refresh_meta(project);
    }

    /// 改名或删除之后：旧路径下缓存的目录和文件内容都不再作数。
    fn forget_under(&mut self, project: &str, path: &str) {
        let prefix = format!("{path}/");
        let under = |p: &str, x: &str| p == project && (x == path || x.starts_with(&prefix));
        self.dirs.retain(|(p, x), _| !under(p, x));
        self.files.retain(|(p, x), _| !under(p, x));
    }
}

fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map(|(p, _)| p).unwrap_or("")
}
