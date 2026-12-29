//! 大版本 10 的消息编码固定不变（见 `docs/Protocol-Compatibility.md`）。
//!
//! postcard 不自描述：给已有消息增删字段、调整变体顺序，旧对端就会解错。这里失败说明改坏了兼容性，
//! 要么撤回改动，要么升大版本并重新生成 `wire_10.txt`（`RD_WRITE_WIRE=1 cargo test -p rd-core --test wire_compat`）。
//! 新增的消息在末尾追加样例，已有的行不能变。

use rd_core::proto::*;
use serde::Serialize;

fn line<T: Serialize>(name: &str, m: T) -> String {
    let bytes = postcard::to_stdvec(&m).unwrap();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{name} {hex}")
}

fn samples() -> Vec<String> {
    let s = || "s".to_string();
    let v = || vec!["s".to_string()];
    let token = EntryToken {
        kind: 1,
        a: 2,
        b: 3,
    };
    let base = CommitBase {
        head: s(),
        branch: s(),
        tree: s(),
    };
    let mut out = Vec::new();

    use ClientMsg as C;
    for (name, m) in [
        ("Hello", C::Hello { version: 10 }),
        ("ListSessions", C::ListSessions),
        (
            "NewSession",
            C::NewSession {
                tool: s(),
                cwd: Some(s()),
                rows: 2,
                cols: 3,
            },
        ),
        (
            "Attach",
            C::Attach {
                session: 1,
                rows: 2,
                cols: 3,
            },
        ),
        ("Detach", C::Detach { session: Some(1) }),
        (
            "Input",
            C::Input {
                session: 1,
                data: vec![2],
            },
        ),
        (
            "Resize",
            C::Resize {
                session: 1,
                rows: 2,
                cols: 3,
            },
        ),
        ("Kill", C::Kill { session: 1 }),
        ("ListTools", C::ListTools),
        ("ListProjects", C::ListProjects),
        (
            "ListDir",
            C::ListDir {
                project: s(),
                path: s(),
            },
        ),
        (
            "ReadFile",
            C::ReadFile {
                project: s(),
                path: s(),
            },
        ),
        (
            "NewSessionInProject",
            C::NewSessionInProject {
                tool: s(),
                project: s(),
                rows: 2,
                cols: 3,
            },
        ),
        ("ListExternal", C::ListExternal),
        (
            "Takeover",
            C::Takeover {
                pid: 1,
                started: 2,
                force: true,
                rows: 3,
                cols: 4,
                tool: s(),
                cwd: s(),
                session_id: s(),
            },
        ),
        (
            "BrowseDir",
            C::BrowseDir {
                path: s(),
                show_hidden: true,
            },
        ),
        (
            "OpenProject",
            C::OpenProject {
                path: s(),
                init_git: true,
            },
        ),
        ("CloseProject", C::CloseProject { project: s() }),
        (
            "CreateDir",
            C::CreateDir {
                parent: s(),
                name: s(),
            },
        ),
        (
            "ProjectReq",
            C::ProjectReq {
                id: 1,
                req: ProjectRequest::Meta { project: s() },
            },
        ),
        // 10.2
        (
            "UploadImage",
            C::UploadImage {
                id: 1,
                data: vec![2],
            },
        ),
        ("GithubRepos", C::GithubRepos { id: 1 }),
        (
            "CloneRepo",
            C::CloneRepo {
                id: 1,
                source: s(),
                parent: s(),
            },
        ),
    ] {
        out.push(line(&format!("ClientMsg::{name}"), m));
    }

    use ProjectRequest as R;
    for (name, m) in [
        ("Meta", R::Meta { project: s() }),
        (
            "CreateFile",
            R::CreateFile {
                project: s(),
                parent: s(),
                name: s(),
            },
        ),
        (
            "CreateDir",
            R::CreateDir {
                project: s(),
                parent: s(),
                name: s(),
            },
        ),
        (
            "Rename",
            R::Rename {
                project: s(),
                path: s(),
                new_name: s(),
            },
        ),
        (
            "Identify",
            R::Identify {
                project: s(),
                path: s(),
            },
        ),
        (
            "Delete",
            R::Delete {
                project: s(),
                path: s(),
                expect: token,
            },
        ),
        (
            "WriteText",
            R::WriteText {
                project: s(),
                path: s(),
                data: vec![1],
                base_rev: s(),
            },
        ),
        (
            "Diff",
            R::Diff {
                project: s(),
                path: s(),
                staged: true,
            },
        ),
        (
            "Stage",
            R::Stage {
                project: s(),
                paths: v(),
            },
        ),
        (
            "Unstage",
            R::Unstage {
                project: s(),
                paths: v(),
            },
        ),
        ("StageAll", R::StageAll { project: s() }),
        ("UnstageAll", R::UnstageAll { project: s() }),
        ("CommitBase", R::CommitBase { project: s() }),
        (
            "Commit",
            R::Commit {
                project: s(),
                message: s(),
                base: base.clone(),
            },
        ),
        ("PushPlan", R::PushPlan { project: s() }),
        (
            "Push",
            R::Push {
                project: s(),
                plan: 1,
            },
        ),
        ("Files", R::Files { project: s() }),
        (
            "Search",
            R::Search {
                project: s(),
                query: s(),
                limit: 1,
            },
        ),
        (
            "ReadBytes",
            R::ReadBytes {
                project: s(),
                path: s(),
                offset: 1,
            },
        ),
        ("Status", R::Status { project: s() }),
        (
            "DiffHead",
            R::DiffHead {
                project: s(),
                path: Some(s()),
            },
        ),
        // 10.4
        (
            "Format",
            R::Format {
                project: s(),
                path: s(),
                text: s(),
            },
        ),
    ] {
        out.push(line(&format!("ProjectRequest::{name}"), m));
    }

    use ProjectResult as P;
    for (name, m) in [
        ("Failed", P::Failed(s())),
        (
            "Meta",
            P::Meta(ProjectMeta {
                root: s(),
                ignored: v(),
                branch: Some(s()),
                changes: vec![Change {
                    path: s(),
                    orig: Some(s()),
                    index: 'M',
                    worktree: ' ',
                }],
                git_error: Some(s()),
            }),
        ),
        ("Path", P::Path(s())),
        ("Identity", P::Identity(token)),
        ("Deleted", P::Deleted),
        ("Written", P::Written { rev: s() }),
        (
            "Diff",
            P::Diff {
                text: s(),
                truncated: true,
            },
        ),
        (
            "GitOp",
            P::GitOp {
                ok: true,
                output: s(),
            },
        ),
        ("CommitBase", P::CommitBase(base)),
        (
            "PushPlan",
            P::PushPlan(PushPreview {
                plan: 1,
                branch: s(),
                remote: s(),
                remote_branch: s(),
                new_upstream: true,
                ahead: 2,
                commits: v(),
                url: s(),
            }),
        ),
        ("Files", P::Files(v())),
        (
            "Hits",
            P::Hits(vec![SearchHit {
                rel: s(),
                line: 1,
                text: s(),
            }]),
        ),
        (
            "Bytes",
            P::Bytes {
                data: vec![1],
                total: 2,
            },
        ),
        ("Status", P::Status(s())),
        // 10.4
        ("Formatted", P::Formatted { text: s() }),
    ] {
        out.push(line(&format!("ProjectResult::{name}"), m));
    }

    use HostMsg as H;
    for (name, m) in [
        ("Hello", H::Hello { version: 10 }),
        (
            "Sessions",
            H::Sessions(vec![SessionInfo {
                id: 1,
                name: s(),
                rows: 2,
                cols: 3,
                running: true,
                exit_code: Some(4),
                attached: 5,
                cwd: s(),
            }]),
        ),
        ("Tools", H::Tools(v())),
        (
            "Attached",
            H::Attached {
                session: 1,
                rows: 2,
                cols: 3,
            },
        ),
        (
            "Snapshot",
            H::Snapshot {
                session: 1,
                data: vec![2],
            },
        ),
        (
            "Output",
            H::Output {
                session: 1,
                data: vec![2],
            },
        ),
        (
            "Exited",
            H::Exited {
                session: 1,
                code: Some(2),
            },
        ),
        ("Detached", H::Detached),
        ("Error", H::Error(s())),
        (
            "Projects",
            H::Projects(vec![ProjectInfo {
                id: s(),
                name: s(),
                rel_path: s(),
                branch: Some(s()),
                dirty: true,
                last_commit: Some(s()),
                last_commit_time: Some(1),
            }]),
        ),
        (
            "Dir",
            H::Dir {
                project: s(),
                path: s(),
                entries: vec![DirEntry {
                    name: s(),
                    is_dir: true,
                    size: 1,
                    modified: Some(2),
                }],
            },
        ),
        (
            "File",
            H::File {
                project: s(),
                path: s(),
                size: 1,
                truncated: true,
                binary: true,
                data: vec![2],
                rev: s(),
            },
        ),
        (
            "External",
            H::External(vec![ExternalInfo {
                pid: 1,
                started: 2,
                tool: s(),
                cwd: s(),
                session_id: Some(s()),
                confirmed: true,
                status: ExternalStatus::Busy,
                tty: s(),
            }]),
        ),
        (
            "Browse",
            H::Browse(BrowseListing {
                path: s(),
                parent: Some(s()),
                home: s(),
                is_git: true,
                dirs: vec![BrowseEntry {
                    name: s(),
                    is_git: true,
                }],
                truncated: true,
            }),
        ),
        ("Opened", H::Opened { project: s() }),
        ("SwitchFailed", H::SwitchFailed(s())),
        (
            "SessionWaiting",
            H::SessionWaiting {
                session: Some(1),
                tool: s(),
                cwd: s(),
            },
        ),
        (
            "ProjectReply",
            H::ProjectReply {
                id: 1,
                result: ProjectResult::Deleted,
            },
        ),
        // 10.2
        (
            "ImageUploaded",
            H::ImageUploaded {
                id: 1,
                result: Ok(s()),
            },
        ),
        (
            "GithubRepos",
            H::GithubRepos {
                id: 1,
                result: Ok(vec![GithubRepo {
                    full_name: s(),
                    description: s(),
                    private: true,
                }]),
            },
        ),
        (
            "Cloned",
            H::Cloned {
                id: 1,
                result: Ok(ClonedRepo {
                    project: s(),
                    path: s(),
                }),
            },
        ),
    ] {
        out.push(line(&format!("HostMsg::{name}"), m));
    }
    out
}

#[test]
fn messages_of_major_10_keep_their_bytes() {
    let now = samples().join("\n") + "\n";
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/wire_10.txt");
    if std::env::var_os("RD_WRITE_WIRE").is_some() {
        std::fs::write(path, &now).unwrap();
    }
    // Windows 检出可能把换行改成 CRLF
    let stored = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
    for (old, new) in stored.lines().zip(now.lines()) {
        assert_eq!(new, old);
    }
    assert_eq!(now.lines().count(), stored.lines().count());
}
