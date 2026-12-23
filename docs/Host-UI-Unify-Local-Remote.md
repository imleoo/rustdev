# Unifying the local and remote views in the desktop UI

Status: implemented (2026-12-23) as described in section 0.

**Recommendation:** share the view layer behind two data sources and gate actions by capability. Do not route the local UI through the protocol.

## 0. Final design: one Workbench, two data sources

Sharing only the widgets left two tab models, so a remote tab now owns a `Workbench` like a local project does.

```mermaid
graph LR
  UI["panes, tree_view, git_view, preview, quick open, search"] --> WB["Workbench"]
  WB -->|local| FS["rd-host files and git"]
  WB -->|remote: commands and events| SYNC["remote::sync"] --> RH["RemoteHost (protocol)"]
```

| Rule | Reason |
|---|---|
| `Workbench::project_dir()` is `None` for a remote project | A remote path can never be applied to the local disk by mistake |
| The workbench only queues commands and consumes events | Testable without a network; the UI does not know which source it draws |
| `remote_ui` keeps login, host and project picking, and AI sessions | They have no local counterpart |

Sections 1 to 6 below are the original evaluation. Its compatibility work (§4 version row and risk, §5 phase 0) was dropped in protocol 9: both ends must run the same version.

## 1. Today

```mermaid
graph LR
  P["panes.rs (local view)"] --> W["Workbench: direct fs and git"]
  R["remote_ui.rs (remote view)"] --> H["RemoteHost: protocol cache"] --> N["host handler"]
  W --> F["rd-host files / git"]
  N --> F
```

File and Git logic (`rd-host`) is already shared. What is duplicated is the drawing and interaction code.

| Area | Local (lines) | Remote (lines) | Shared today |
|---|---|---|---|
| File tree | `tree` 158 | `file_tree` 94 | `widgets::row` only |
| Git panel | `git_panel` 215 | `git_list` 80 | `widgets::row` only |
| File / diff view | `viewer` 513 | `center_pane` 221 | `lines_view`, highlighter |
| AI terminal | | | `ai_panel`, `TermCore` (done) |

## 2. The gap is capability, not only code

| Feature | Local | Remote | Needed for remote |
|---|---|---|---|
| Copy relative path | ✅ | ❌ | UI only |
| Copy full path | ✅ | ❌ | Protocol: `ProjectInfo` has no absolute path |
| Gray ignored entries | ✅ | ❌ | Protocol: ignored list |
| New / rename / delete | ✅ | ❌ | Protocol and host handlers |
| Edit non-Markdown files | ✅ | ❌ | Protocol write rule |
| Stage / commit / push | ✅ | ❌ | Protocol and host handlers |

Sharing the views does not give the remote side any of these. Each still needs a protocol message.

## 3. Options

| Option | Change | Result | Verdict |
|---|---|---|---|
| A. Patch remote only | Add the two features to `file_tree` | Two copies keep drifting | No |
| B. Shared views, two data sources | One view component per area; local and remote supply data and execute actions | One place for UI changes | **Recommended** |
| C. Local goes through the protocol too | Every local feature becomes a message; `Workbench` becomes asynchronous | One path, but local work is bounded by the protocol and every operation is also exposed to phones | No |

### Shape of B

```mermaid
graph LR
  L["Local adapter (Workbench)"] -->|rows + capabilities| V["tree_view / git_view / file_view"]
  M["Remote adapter (RemoteHost)"] -->|rows + capabilities| V
  V -->|actions| L
  V -->|actions| M
```

- Input: rows (`rel`, `name`, `depth`, `is_dir`, `expanded`, `status`, `ignored`), project root, capability flags.
- Output: actions (`Toggle`, `Open`, `Pin`, `CopyPath`, `NewFile`, `Rename`, `Delete`). The view never touches disk or network.
- A menu item appears only when its capability is set.

## 4. Protocol change for phase 1

| Item | Design |
|---|---|
| Request | `ClientMsg::ProjectMeta { project }`, appended at the end |
| Reply | `HostMsg::ProjectMeta { project, root, ignored, truncated }`; `root` is the absolute path, `ignored` is empty outside a Git repository |
| When asked | On opening a project, on ⟳, and on the Git status refresh |
| Sensitive files | The host removes entries matching the sensitive list from `ignored`, so names such as `.env` are not leaked |
| Version | 7 → 8 |

**Compatibility risk:** `connect_host` sends `PROTO_VERSION` and accepts only the same number back. After a bump, a new desktop or phone app cannot connect to a host that has not been upgraded. Fix first: on `expected Hello with version lo..=hi`, reconnect with `hi` and send new messages only when the negotiated version is 8 or higher.

## 5. Plan

| Phase | Work | Acceptance |
|---|---|---|
| 0 | Version fallback in `rd-core/src/client.rs` | A version 8 client connects to a version 7 host; test |
| 1 | `ProjectMeta`; extract `tree_view`; both sides use it | Remote tree copies both paths and grays ignored entries; local behavior unchanged; old hosts show the tree without these two |
| 2 | Extract `git_view` and `file_view` | Existing local and remote UI tests pass; line highlighting and view code exist once |
| 3 | Add remote capabilities one at a time (file operations, then writing any file, then Git operations) | Decided per item; each has host-side path checks and tests |

Phases 0 and 1 cover the current request. Phase 2 is pure refactoring. Phase 3 is a product and security decision: an admitted device can already run a shell on the host ([Design](Design) §4), but today the file channel writes Markdown only, and widening it also affects phones.

## 6. Prerequisite

The branch `feat/remote-project-tabs` has uncommitted changes to `remote_ui.rs`. Commit it and the local file tree change before phase 1, otherwise the refactoring mixes with them.
