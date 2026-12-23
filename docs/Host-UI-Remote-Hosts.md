# Desktop UI connecting to remote hosts

The desktop UI (`rd-host-ui`) acts as "a phone on a computer": sign in to the same account, connect to another host of that account, and operate its projects and AI sessions. The server is unchanged; the desktop, the other host and the phone app must run the same protocol version ([Design](Design) §4.7).

## 1. Scope (first version)

| Capability | Phone | Desktop remote | Notes |
|---|---|---|---|
| Account sign-in (email / phone code) | ✅ | ✅ | The desktop uses a separate client key, device type `Phone` |
| Host list of the account (online state) | ✅ | ✅ | Excluding itself (embedded host) |
| Project list, file tree, read-only viewing, syntax highlighting | ✅ | ✅ | Reuses existing line rendering |
| Git status, diff | ✅ | ✅ | Desktop: staged and unstaged diffs separately |
| Copy path, gray ignored entries | — | ✅ | |
| New, rename, delete; edit any text file | — | ✅ | |
| Stage, unstage, commit, push | — | ✅ | |
| File tabs, find and replace, quick open, project search, shortcuts, auto save | — | ✅ | Same code as local |
| Open / Save As dialog, ⌘/Ctrl+click a terminal path | — | ✅ | In-app dialog browsing the project; Save As never overwrites |
| Bottom shell panel | — | ✅ | Attached alongside the AI session |
| Markdown / HTML / image preview | — | ✅ | |
| Markdown edit and save (`rev` conflict detection) | ✅ | ✅ | |
| AI sessions: create (in a project), attach, input, resize, end | ✅ | ✅ | Reuses `TermCore` and the terminal widget; the top row of the right column (session tabs, new, tool choice) and the empty state reuse `ai_panel.rs`, the same code as the local UI |
| Take over a CLI running on the host | ✅ | ✅ | `ListExternal` / `Takeover` |
| Choose any directory on the host as a project, create a folder and `git init`, close a project | — | ✅ | Below |
| Several projects of one host side by side, one tab each | — | ✅ | Tabs of the same host share one connection |
| Connect several hosts at once | — | ❌ | See §4 |

## 2. Architecture

```mermaid
flowchart LR
    subgraph GUI[Desktop UI rd-host-ui]
        tab[Top tab bar<br/>local projects + remote hosts]
        rv[Remote view remote_ui]
        eng[rd-workbench::remote<br/>account · connection · model]
        term[TermCore remote backend]
        tab --> rv --> eng
        rv --> term --> eng
    end
    eng -- "Noise_XX → server<br/>Route → Noise_IK" --> S[rd-server]
    S --> H[Another host rd-host]
```

| Module | Responsibility |
|---|---|
| `rd-workbench/src/remote.rs` | UI independent: client key and account requests, one host connection (background task + channel), aggregating `HostMsg` into a drawable model |
| `rd-workbench/src/term.rs` | `TermCore` gains a remote backend: snapshot/output from the remote connection, input/resize/end send `ClientMsg` |
| `rd-host-ui/src/remote_ui.rs` | What has no local counterpart: sign-in and host picker dialogs, the project switcher above the Explorer, the AI session column, takeover |
| `rd-workbench/src/workbench/source.rs` | A `Workbench` whose data comes from a host: it queues commands and consumes events; `remote::sync` moves them over the connection |
| `rd-host-ui/src/panes.rs` | Explorer, tabs, editor, preview and dialogs for local and remote projects alike |
| `rd-host-ui/src/widgets.rs` | Remote tabs in the tab bar and the "Connect to a remote host" entry |

## 3. Choosing directories and creating projects remotely

Only git repositories and projects under phone discovery roots were selectable, and creating a project meant operating on that machine, so directory selection was added:

| Step | UI | Protocol |
|---|---|---|
| Entry | `＋` on the project row in the left column, "Open another directory…" in the project dropdown, "Open directory…" button when there is no project | — |
| Browse | Path bar (type an absolute path and Enter to jump), up, home, subdirectory list (git repositories marked), show hidden | `BrowseDir` → `Browse` |
| Create | Type a name under the list → "New folder"; on success enters it with "Initialize git repository" checked by default | `CreateDir` → `Browse` |
| Open | "Open this directory"; the dialog closes and the project opens in its own tab | `OpenProject` → `Opened` + `Projects` |
| Close | `⋯` on the project row → "Close this project" (directory and files kept) | `CloseProject` → `Projects` |

Persistence: the desktop host writes remotely opened / closed projects back to `host.toml`; the headless `rd-host` does not persist them.

## 4. Constraints and trade-offs

| Constraint | Reason | Handling |
|---|---|---|
| One device key keeps one connection on the server | A new one replaces the old ([Design](Design) §4.6) | The desktop client uses a **separate key**, not affecting the embedded host; the client itself keeps only one remote connection at a time: tabs of the same host share it, switching to a tab of another host reconnects |
| Account requests also use that same connection | Same | The host list is fetched only after sign-in, when opening the connect panel, and on refresh; refreshing while connected drops the current connection, and the UI warns first |
| `HostMsg::Error` carries no request number | Protocol | Errors pop up as a toast, not bound to a request |
| One connection attaches several sessions | Output and snapshots carry the session number | The AI column and the bottom shell each show one; switching = detach and attach, the snapshot restores the screen |
| Host terminal size | See [terminal size policy](Host-Desktop-UX-Plan) | The local window is authoritative: send `Resize` when the panel size changes, without repeatedly adapting to the peer's attach count. Resyncing the screen attaches with size 0 and never resizes |

## 5. Usage

| Step | Action |
|---|---|
| 1 | The monitor icon at the far right of the top tab bar → "Connect to a remote host" |
| 2 | First time: enter the same email as on the phone → send code → sign in. The desktop registers in the account as "<device name> · desktop" and needs no further sign-in |
| 3 | Choose an online host in the list → connect. A remote tab with a monitor icon and a green top line appears, titled with the project name (host name in the tooltip) |
| 4 | Left column: choosing another project in the dropdown opens it in its own tab (or switches to the tab it already has), each tab keeping its own open file, edit and AI session; browse files or view changes; middle: the same tabs, editor, preview and shortcuts as a local project; right: create, switch, end AI sessions, or take over a CLI running on that host |
| 5 | Click any local project tab to return; the connection is released and the remote session keeps running |

## 6. Acceptance and status

| # | Item | Method | Status |
|---|---|---|---|
| 1 | Sign in (email code), list hosts of the account, connect, read projects and files, git status / diff | `rd-workbench/tests/remote_e2e.rs` (real server + real host) | ✅ |
| 2 | Text write: matching revision succeeds; old revision returns `conflict` and leaves the file; paths outside the project and sensitive files refused | `protocol_e2e.rs` | ✅ |
| 3 | New session starts in the project directory, input, output received, remote PTY follows resize, re-attach and restore after losing the connection, end session | Same | ✅ |
| 4 | A client of another account is refused by the server (`not allowed`); a wrong code shows a message and stays signed out | Same | ✅ |
| 5 | UI: requests projects and roots after connecting; clicking the tree expands directories and opens files; after creating a session the terminal resizes the remote to the right column size; switching back to local releases the connection | `remote_tests.rs` of `rd-host-ui`, driving real UI code frame by frame | ✅ |
| 6 | The sign-in panel draws when signed out, code errors show in the panel | Same | ✅ |
| 7 | Directory selection: browse, new folder (illegal names refused), open as project after `git init`, close; a different protocol version is refused | `remote_e2e.rs`, `protocol_e2e.rs`, `browse.rs` unit tests | ✅ |
| 8 | The whole UI path of the directory picker (auto enter after creation, check git init, selected after opening) | `the_folder_picker_…` in `remote_ui.rs` | ✅ |
| 9 | Appearance: connect panel, directory picker, confirmation dialogs (checked before the views were unified) | Visual check of screenshots on this machine (macOS light theme, 1280×832 window) | ✅ dark theme and narrow windows not checked |
| 10 | Several project tabs of one host: no reconnect on switching, each tab keeps its file and session, a save acknowledged after switching away reaches its tab, closing keeps the connection, a project closed on the host removes its tab | `projects_of_one_host_open_side_by_side_in_their_own_tabs` in `remote_tests.rs` | ✅ not checked by eye |
| 11 | Ignored entries, create / save / rename / delete, conflict and overwrite, quick open, search, chunked download, diff, all changes, stage / commit / push | `a_remote_workbench_covers_files_text_and_git_on_a_remote_host` in `remote_e2e.rs` | ✅ |
| 12 | Appearance of the unified remote layout, bottom shell and file dialog | — | ❌ not checked by eye |
| 13 | AI session and shell attached on one connection, each with its own output | `two_sessions_attached_on_one_connection_stay_apart`, `remote_e2e.rs` | ✅ |
| 14 | Ctrl+` shell, terminal path click, Open / Save As dialogs on a remote tab | `a_remote_tab_has_a_bottom_shell_follows_terminal_paths_and_browses_files` | ✅ |

## 7. Known limits

| Limit | Notes |
|---|---|
| One host at a time | Switching to a tab of another host reconnects; remote sessions unaffected |
| AI session tabs list every session of the host | The protocol does not say which project a session belongs to; the client remembers it for sessions it created, took over or picked |
| Refreshing the host list drops the current connection | Account requests and the host connection share one server connection. "Refresh" while connected warns and disconnects first |
| No automatic reconnect | A "Reconnect" button appears; the remote session remains, click its tab at the top of the right column to re-attach |
| Image / PDF preview downloads the file, 32 MB at most | Cached in a private temporary directory, removed when the tab closes |
| Remote rename or delete does not check unsaved buffers on the host desktop | The host's next save reports the conflict |
| No syntax coloring for files over 5000 lines | Coloring runs on the UI thread |
| Changing server or pin in settings releases an established remote connection | The client is rebuilt with the new settings on next use |
