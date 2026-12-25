# VS Code Workspace Support

Status: steps 1 and 2 implemented (host, desktop UI local projects, TUI); steps 3–5 pending. Scope: open a `.code-workspace` file as **one tab with several root folders**, from the desktop UI (local and remote), the TUI and the phone app.

## Model: a virtual root

A project's relative paths gain the folder name as their first segment. Single-folder projects are unchanged.

```
project "shop"  (shop.code-workspace)
├── api/            -> /Users/me/code/api
│   └── src/main.rs    rel = "api/src/main.rs"
└── web/            -> /Users/me/code/shop-web
    └── index.ts       rel = "web/index.ts"
```

```
rel path ──> ProjectRoots::locate ──> (real root, inner path) ──> files::safe_join
real path ─> ProjectRoots::virtualize (longest matching root) ──> rel path
```

Every file operation goes through `ProjectRoots`, so the existing tree, read / write, search and file-index messages keep their shape.

## Changes

| Area | File | Change |
|---|---|---|
| Parsing | `rd-host/src/workspace.rs` (new) | Read JSONC (comments, trailing commas). Use `folders[].path` (relative to the workspace file) and `folders[].name` |
| Registry | `rd-host/src/projects.rs` | `Project.dir` becomes `Project.roots`. Renaming the field makes the compiler flag every single-directory assumption |
| Open | `rd-host/src/browse.rs` | `open_project` accepts a directory or a `*.code-workspace` file; browse lists those files |
| File ops | `rd-host/src/{project_ops,handler,search}.rs` | Resolve through `ProjectRoots`; index and search merge all roots |
| Workbench | `rd-workbench/src/workbench*.rs` | Replace `dir.join(rel)` with `locate`; watch and reload per root |
| Git | `rd-core/src/proto.rs`, `rd-host/src/git*.rs` | One repository per root (below) |
| Desktop UI | `rd-host-ui` | "Open Workspace…" picker, virtual root nodes in the tree, repository selector in Source Control |
| TUI | `rd-host-tui` | The path prompt accepts a workspace file; repository selector |
| Phone | `apps/rd_app`, `rd-app-bridge` | **New** screen to browse the host and open a folder or workspace (the app cannot open projects today); repository selector |

## Protocol 11

| Message | Change |
|---|---|
| `OpenProject { path }` | No shape change; `path` may be a workspace file |
| `BrowseListing` | Adds `workspaces: Vec<String>` |
| `ProjectResult::Meta` | `branch`, `changes`, `git_error` become `repos: Vec<RepoMeta>`, one per root |
| `StageAll`, `CommitBase`, `Commit`, `Push` | Add `folder` (empty for a single-folder project) |
| Path-based requests | Unchanged |

Host, desktop and phone app upgrade together, as with earlier protocol bumps. The relay does not change.

## Rules

| Case | Behaviour |
|---|---|
| Tree top level | Create, rename and delete are refused: these are workspace folders |
| Terminal and AI session | Start in the first folder; the new-session dialog can pick another |
| Missing folder | Shown as missing; the rest of the workspace opens |
| No usable folder, or invalid file | Opening fails with a message; nothing is added |
| Duplicate folder names | Suffixed: `web`, `web (2)`. Names containing `/` or `\` are replaced |
| Nested folders (`.` plus `./web`) | Both listed; a real path maps to the deepest root |
| Workspace file edited | Re-read on reload; open files under a removed folder stay open if unsaved |
| `uri` folders (VS Code Remote) | Skipped with a message |
| `settings`, `extensions`, `tasks`, `launch` | Ignored |
| Saved config | Stores the workspace file path |

## Security

- Each root keeps the current `safe_join` checks: no `..`, no escaping symlinks, sensitive names hidden.
- A workspace file can list any directory on the host. Remote clients can already open any directory, so this grants nothing new. The UI shows the resolved folder paths after opening, so a repository that ships a workspace file cannot add a folder unnoticed.

## Delivery

Each step is one pull request and leaves `main` releasable.

| Step | Content | Done when |
|---|---|---|
| 1 | Parser, `ProjectRoots`, registry, host file ops | Tests cover parsing, top-level and missing-folder rules; a two-root fixture lists, searches and creates; `..` across roots is refused |
| 2 | Desktop UI (local) and TUI: open, tree, editor, search, sessions | Open a real workspace; edit and save in both roots |
| 3 | Protocol 11 and per-root Git | Stage, commit and push act only on the selected repository |
| 4 | Remote desktop | Same checks as steps 2 and 3 against a remote host |
| 5 | Phone: browse and open, repository selector | Verified on a real phone |

Until step 3, Source Control in a workspace tab shows the first folder only and says so.

## Open points

- Until step 4, `ProjectRegistry::open` (remote clients) rejects workspace files; desktop and TUI call `open_workspace`.
- Not done from the rules above: picking another folder in the new-session dialog (sessions start in the first folder), and the message for skipped `uri` folders.
- Entry points: macOS "Open Folder…" also accepts workspace files; every desktop platform has "Open Workspace File…" in the command palette; the TUI folder browser lists them.
- Files outside every root referenced by terminal links are not opened, as today.
