//! 项目请求在客户端这一侧：编号、认应答，转成事件交给 [`crate::workbench::Workbench`]；
//! [`sync`] 把工作台排出的命令发出去、把事件送回去。

use super::RemoteHost;
use crate::workbench::{RemoteCmd, RemoteEvent, Workbench};
use rd_core::proto::{ClientMsg, ProjectRequest, ProjectResult};

/// 工作台与连接之间对一次：先把收到的事件交给它，再把它要做的事发出去。
/// 同一台宿主机的每个项目标签都要调用，不只是当前显示的那个。
pub fn sync(wb: &mut Workbench, host: &mut RemoteHost) {
    let Some(project) = wb.active_project_id().map(str::to_string) else {
        return;
    };
    wb.set_host_minor(host.minor);
    for ev in host.take_events(&project) {
        wb.on_remote(ev);
    }
    for cmd in wb.take_remote_cmds() {
        host.run(&project, cmd);
    }
}

impl RemoteHost {
    /// 取走属于 `project` 的事件。
    pub fn take_events(&mut self, project: &str) -> Vec<RemoteEvent> {
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.events)
            .into_iter()
            .partition(|(p, _)| p == project);
        self.events = rest;
        mine.into_iter().map(|(_, e)| e).collect()
    }

    /// 没有标签认领的事件丢掉，别攒着。
    pub fn drop_events(&mut self) {
        self.events.clear();
    }

    pub fn run(&mut self, project: &str, cmd: RemoteCmd) {
        match cmd {
            RemoteCmd::ListDir(path) => self.list_dir(project, &path),
            RemoteCmd::ReadFile(path) => self.read_file(project, &path),
            RemoteCmd::Request(req) => self.request(req),
        }
    }

    fn request(&mut self, req: ProjectRequest) {
        self.next_request += 1;
        let id = self.next_request;
        self.pending_requests.insert(id, req.clone());
        self.send(ClientMsg::ProjectReq { id, req });
    }

    /// 项目从宿主机上关掉了：在途请求的应答随之作废。
    pub(super) fn forget_requests(&mut self, project: &str) {
        self.pending_requests.retain(|_, r| r.project() != project);
        self.events.retain(|(p, _)| p != project);
    }

    pub(super) fn on_project_reply(&mut self, id: u64, result: ProjectResult) {
        let Some(req) = self.pending_requests.remove(&id) else {
            return;
        };
        self.events.push((
            req.project().to_string(),
            RemoteEvent::Reply { req, result },
        ));
    }
}
