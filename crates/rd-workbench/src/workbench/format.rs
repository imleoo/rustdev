//! 格式化当前编辑缓冲。本机项目在后台线程跑格式化器；远程项目发给宿主机跑。
//! 结果只改缓冲、记一步撤销，不保存。

use super::{background, TabKind, Workbench};
use rd_core::proto::ProtoVersion;
use std::{
    sync::mpsc::{Receiver, TryRecvError},
    time::{Duration, Instant},
};

/// 远程应答等这么久还没到就放弃（宿主机自己 10 秒超时）
const GIVE_UP_AFTER: Duration = Duration::from_secs(30);

/// 一次格式化的结局，由界面取走显示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatOutcome {
    /// 缓冲已换成格式化结果；带改动前的文本，界面据此挪光标
    Applied {
        rel: String,
        before: String,
    },
    /// 本来就是格式化好的
    Unchanged,
    Failed(String),
}

struct Pending {
    project: Option<String>,
    rel: String,
    before: String,
    started: Instant,
    /// 本机任务的结果；远程的结果走协议应答
    local: Option<Receiver<Result<String, String>>>,
}

#[derive(Default)]
pub(super) struct FormatState {
    pending: Option<Pending>,
    done: Option<FormatOutcome>,
}

impl FormatState {
    pub(super) fn cancel(&mut self) {
        self.pending = None;
    }
}

impl Workbench {
    /// 正在格式化。
    pub fn formatting(&self) -> bool {
        self.format.pending.is_some()
    }

    /// 取走最近一次格式化的结局。
    pub fn take_format_outcome(&mut self) -> Option<FormatOutcome> {
        self.format.done.take()
    }

    /// 格式化当前标签的编辑缓冲（还没进入编辑就先进入）。失败原因同样经 [`Self::take_format_outcome`] 给出。
    pub fn start_format(&mut self) {
        if self.formatting() {
            return;
        }
        if let Err(e) = self.try_start_format() {
            self.format.done = Some(FormatOutcome::Failed(e));
        }
    }

    fn try_start_format(&mut self) -> Result<(), String> {
        let Some(tab) = self
            .tabs
            .get(self.active)
            .filter(|t| t.kind == TabKind::File)
        else {
            return Err(crate::lang::t("没有打开的文件", "No open file").into());
        };
        let rel = tab.rel.clone();
        if !rd_host::format::supports(&rel) {
            return Err(crate::lang::render(&rd_core::msg!(FmtUnsupported, rel)));
        }
        if self
            .remote
            .as_ref()
            .is_some_and(|r| r.minor() < ProtoVersion::MINOR_FORMAT)
        {
            return Err(crate::lang::t(
                "这台宿主机版本较旧，不支持格式化；请升级宿主机",
                "This host is too old to format code; update the host",
            )
            .into());
        }
        self.begin_edit()?;
        let Some(before) = self.tabs[self.active].edit.as_ref().map(|e| e.text.clone()) else {
            return Err(crate::lang::t("没有在编辑", "Not editing").into());
        };
        let local = match self.remote.as_mut() {
            Some(r) => {
                r.send_format(rel.clone(), before.clone());
                None
            }
            None => {
                let (dir, inner) = self.locate(&rel)?;
                let text = before.clone();
                Some(background(&self.notify, async move {
                    rd_host::format::format(&dir, &inner, &text)
                        .await
                        .map_err(|e| crate::lang::error(&e))
                }))
            }
        };
        self.format.pending = Some(Pending {
            project: self.active_id.clone(),
            rel,
            before,
            started: Instant::now(),
            local,
        });
        Ok(())
    }

    pub(super) fn poll_format(&mut self) {
        let Some(p) = &self.format.pending else {
            return;
        };
        let result = match &p.local {
            Some(rx) => match rx.try_recv() {
                Ok(r) => r,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err(crate::lang::t(
                    "格式化任务意外结束",
                    "The format task ended unexpectedly",
                )
                .into()),
            },
            None if p.started.elapsed() < GIVE_UP_AFTER => return,
            None => Err(crate::lang::t(
                "宿主机没有回应格式化请求",
                "The host did not answer the format request",
            )
            .into()),
        };
        self.finish_format(result);
    }

    /// 远程应答。只认在等的那一次：超时后迟到的、换过内容的都丢掉。
    pub(super) fn on_formatted(&mut self, rel: &str, sent: &str, result: Result<String, String>) {
        if self
            .format
            .pending
            .as_ref()
            .is_some_and(|p| p.rel == rel && p.before == sent)
        {
            self.finish_format(result);
        }
    }

    fn finish_format(&mut self, result: Result<String, String>) {
        let Some(p) = self.format.pending.take() else {
            return;
        };
        self.format.done = Some(match result {
            Err(e) => FormatOutcome::Failed(e),
            Ok(out) => self.apply_format(p, out),
        });
    }

    fn apply_format(&mut self, p: Pending, out: String) -> FormatOutcome {
        let same_tab = p.project == self.active_id;
        let tab = self
            .tabs
            .get_mut(self.active)
            .filter(|t| same_tab && t.kind == TabKind::File && t.rel == p.rel);
        let Some(tab) = tab else {
            return stale();
        };
        let Some(edit) = tab.edit.as_mut().filter(|e| e.text == p.before) else {
            return stale();
        };
        if out == p.before {
            return FormatOutcome::Unchanged;
        }
        edit.record(p.before.clone(), None, false);
        edit.text = out;
        edit.live
            .on_change(edit.text.split('\n').map(str::to_string).collect());
        tab.preview = false;
        FormatOutcome::Applied {
            rel: p.rel,
            before: p.before,
        }
    }
}

fn stale() -> FormatOutcome {
    FormatOutcome::Failed(
        crate::lang::t(
            "格式化期间内容或标签变了，结果已丢弃",
            "The text or tab changed while formatting; the result was discarded",
        )
        .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::{RemoteCmd, RemoteContent, RemoteEvent};
    use rd_core::proto::{ProjectRequest, ProjectResult};
    use rd_host::files;

    fn remote_with(minor: u16, path: &str, text: &str) -> Workbench {
        let mut w = Workbench::remote("p", "p", false, std::sync::Arc::new(|| {}));
        w.set_host_minor(minor);
        w.open_file(path);
        w.on_remote(RemoteEvent::File {
            path: path.into(),
            file: RemoteContent {
                size: text.len() as u64,
                truncated: false,
                binary: false,
                text: text.into(),
                rev: files::rev_of(text.as_bytes()),
            },
        });
        w.take_remote_cmds();
        w
    }

    fn text(w: &Workbench) -> String {
        w.active_tab().unwrap().edit.as_ref().unwrap().text.clone()
    }

    /// 取出发给宿主机的格式化请求。
    fn sent(w: &mut Workbench) -> Vec<ProjectRequest> {
        w.take_remote_cmds()
            .into_iter()
            .filter_map(|c| match c {
                RemoteCmd::Request(r @ ProjectRequest::Format { .. }) => Some(r),
                _ => None,
            })
            .collect()
    }

    fn reply(w: &mut Workbench, req: ProjectRequest, result: ProjectResult) {
        w.on_remote(RemoteEvent::Reply { req, result });
    }

    fn formatted(text: &str) -> ProjectResult {
        ProjectResult::Formatted { text: text.into() }
    }

    #[test]
    fn a_remote_result_replaces_the_buffer_as_one_undo_step_without_saving() {
        let mut w = remote_with(4, "a.rs", "fn  a(){}\r\n");
        w.start_format();
        let req = sent(&mut w).remove(0);
        assert!(w.formatting());
        reply(&mut w, req, formatted("fn a() {}\n"));
        assert_eq!(text(&w), "fn a() {}\n");
        assert_eq!(
            w.take_format_outcome(),
            Some(FormatOutcome::Applied {
                rel: "a.rs".into(),
                before: "fn  a(){}\n".into()
            })
        );
        assert!(w.take_remote_cmds().is_empty(), "格式化不能顺带保存");
        let edit = w.active_tab_mut().unwrap().edit.as_mut().unwrap();
        assert!(edit.dirty());
        assert_eq!(edit.disk_text(), "fn a() {}\r\n", "换行风格不变");
        edit.undo(None);
        assert_eq!(edit.text, "fn  a(){}\n");
    }

    #[test]
    fn a_result_for_an_edited_buffer_or_another_tab_is_discarded() {
        let mut w = remote_with(4, "a.rs", "fn  a(){}\n");
        w.start_format();
        let req = sent(&mut w).remove(0);
        w.active_tab_mut().unwrap().edit.as_mut().unwrap().text = "typed".into();
        reply(&mut w, req, formatted("fn a() {}\n"));
        assert_eq!(text(&w), "typed");
        assert!(matches!(
            w.take_format_outcome(),
            Some(FormatOutcome::Failed(_))
        ));

        w.start_format();
        let req = sent(&mut w).remove(0);
        w.pin_tab(w.active());
        w.open_file("b.rs");
        reply(&mut w, req, formatted("changed"));
        assert!(matches!(
            w.take_format_outcome(),
            Some(FormatOutcome::Failed(_))
        ));
        assert!(!w.formatting());
    }

    #[test]
    fn old_hosts_unknown_types_and_host_errors_leave_the_buffer_alone() {
        let mut w = remote_with(3, "a.rs", "x");
        w.start_format();
        assert!(sent(&mut w).is_empty(), "旧宿主机收到新请求会断开连接");
        assert!(matches!(
            w.take_format_outcome(),
            Some(FormatOutcome::Failed(_))
        ));

        let mut w = remote_with(4, "a.bin", "x");
        w.start_format();
        assert!(sent(&mut w).is_empty());

        let mut w = remote_with(4, "a.rs", "x");
        w.start_format();
        let req = sent(&mut w).remove(0);
        reply(&mut w, req, ProjectResult::Failed("boom".into()));
        assert_eq!(text(&w), "x");
        assert_eq!(
            w.take_format_outcome(),
            Some(FormatOutcome::Failed("boom".into()))
        );
    }

    #[test]
    fn reconnecting_drops_the_request_in_flight() {
        let mut w = remote_with(4, "a.rs", "x");
        w.start_format();
        w.remote_connected();
        assert!(!w.formatting());
    }
}
