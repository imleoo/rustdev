# RustDev host desktop experience plan

2026-12-13 · review baseline `e413bd0` · scope is `rd-host-ui` on macOS and Windows. The phone takes part in regression as the collaborating end of the same session; the Linux console keeps its current layout and key bindings.

**The first version solves three daily actions: edit a file as soon as it is opened, return to the original terminal at any time, and locate and check changes from AI output.** Keep the existing Rust workbench and desktop framework and first deliver a version that can be compared side by side with VS Code on the same machine. For language services, debugging or extensions offer "Open in VS Code"; the first version does not build these.

This is based on the working tree source, Rust language server and project docs; no side-by-side desktop measurement. Sizes below are layout estimates; times and success rates are acceptance targets. Existing uncommitted input method and cross-device size changes are listed separately as pending regression.

## 1. The largest gaps

UI below means `crates/rd-host-ui/src/`, WB means `crates/rd-workbench/src/`. Line numbers as recorded in this working tree.

| User action | Current behavior and evidence | Experience after change |
|---|---|---|
| Open a project to read code | Default window 1280×800. Wide layout left 22%, right 38%, minus a 46 pt activity bar, middle about 466 pt before padding. UI `main.rs:30`, `app.rs:812–833` | Keep three columns, narrow the sides. Edit code in the upper middle, run Shell below, AI output always visible on the right |
| Browse several files, change one | Clicking opens a tab by path and type, new files appended. Viewing and editing are drawn separately and need "Edit". UI `panes.rs:179–193,416–462,508–514`, WB `workbench.rs:515–525` | Single click opens temporarily, double click keeps, click in the text to type, first change keeps the tab. Line, selection and viewport preserved when switching |
| Go from project A to B and back | Switching clears expanded directories, tabs and activity position. WB `workbench.rs:346–355` | Each project restores its tabs and reading position. The terminal always shows its project, avoiding commands sent in the wrong directory |
| Open 8 tasks | Tool, directory, hints, a wrapping session list and external takeover entry are above the terminal. A close button right next to the session name. UI `app.rs:521–579` | Body height unchanged as sessions grow. Sessions renameable and distinguished by project; hide panel, detach and end process have different entries |
| Scroll up and copy an error | The history view skips drag selection and scrolling clears it. UI `terminal.rs:75–90`, WB `term.rs:140–158` | Selection works after scrolling, drag across screens, copy, find. Reading position kept when new output arrives |
| From diff to code and back to terminal | Added/removed colors and hunk headers drawn line by line, untracked files open their content. UI `panes.rs:483–514`, WB `workbench.rs:533–540` | Jump by hunk, open the source line in one action, back returns to the diff, one more shortcut returns to the session |

Interaction comparison uses VS Code's [workbench and preview tabs](https://code.visualstudio.com/docs/editing/getting-started/userinterface) and [integrated terminal](https://code.visualstudio.com/docs/terminal/basics). The layout numbers and key bindings below are RustDev product decisions.

## 2. Default UI and layout rules

### Three columns with a separate terminal under the middle

**Left column manages projects, upper middle shows code and diff, lower middle runs Shell, the right column is for AI sessions only.** Left and right columns span the full workbench height. Expanding the bottom terminal only changes the middle height; AI output and input position on the right do not move.

```text
┌──────────────────────────────────────────────────────────────────────────────────────┐
│ remote-console             Search files or run commands         Layout   Devices     │
├──────────────────┬────────────────────────────────────────┬──────────────────────────┤
│ Files Search Git │ app.rs *    panes.rs    Diff           │ ● claude ×  ○ agy  Codex+│
│ ▾ crates         │ src / app.rs                           │ Checking changes…        │
│   ▾ rd-host-ui   │ 214   …                                │                          │
│     ▾ src        │ 215   ▏                                │ 2 files changed          │
│       app.rs     │ 216   …                                │   app.rs                 │
│       panes.rs   │                                        │   panes.rs               │
│                  ├────────────────────────────────────────┤                          │
│                  │ Terminal  Shell 1   Shell 2    +  □  − │                          │
│                  │ $ cargo test                           │                          │
│ Settings         │ test result: ok                        │ > ▏                      │
├──────────────────┴────────────────────────────────────────┴──────────────────────────┤
│ Branch   3 changes                        Connected              Ln 215 Col 1  UTF-8 │
└──────────────────────────────────────────────────────────────────────────────────────┘
```

| Component | Suggested defaults and interaction | Boundary |
|---|---|---|
| Top bar | 36 pt high: project name, back/forward, quick open, layout, devices. Device code and copy button when not bound | After binding, account, start/stop and takeover move into the device menu; offline shows retry. Long errors go into details, the bar does not wrap |
| Left side | 44 pt activity bar, sidebar 200 pt by default, draggable, hideable, double click the separator to reset. 22 pt tree rows, current file and keyboard focus marked separately | At 1280 pt minus activity bar, left column and a 360 pt right column the middle is about 676 pt, about 210 pt more than the old default, separators not counted. Middle-ellipsis file names, hover for full path |
| Editor | 32 pt tabs, 24 pt breadcrumbs, code 14 pt, line height 21 pt. Fixed line numbers, horizontal scroll and wrap toggle. Markdown and HTML offer "Source / Preview / Split" | Many tabs scroll horizontally, active one always visible. Same-named files get the shortest distinguishing parent. Unsaved dot and close button share a fixed width |
| Right AI column | 360 pt by default, shows AI tools such as Claude and Codex. A session tab strip on top (one tab per session, dot = process running, × confirms before ending, right click to rename / detach), then new, tool choice and takeover entries, then a full interactive terminal; terminal colors follow the app theme (on light themes ANSI colors use a light palette, foregrounds under 4.5:1 contrast are darkened automatically) | Switching the bottom Shell does not switch AI session. Width adjustable, collapsible and restorable; task entry still shown when collapsed |
| Bottom terminal in the middle | Expanded by default first time, 220 pt. Single 32 pt tab row, several Shells, switch, new, drag taller and collapse. Maximize occupies only the middle column | With no Shell it shows "New terminal in this project". Expanding does not start a process. Overflowing tabs show a list, left and right widths and heights unchanged |
| Status bar | 22 pt: branch and change count on the left, connection, other attach count, position and encoding on the right. Click for details | State shown by text and icon; connection changes do not recolor the whole bar. Without evidence of device type, attach count is not labeled as phones |

**Window resizing**: keep three columns as long as possible, first shrinking left and right to 160 and 300 pt with the middle at least 480 pt. If still too narrow the left column becomes a drawer, then the AI column becomes a callable panel. If too short, collapse the bottom terminal; if focus is in Shell, temporarily fill the middle. Enlarging restores the layout; temporary folding does not override user preference. Desktop rules are independent of the console layout in WB `layout.rs:1–8,54–75`.

## 3. Interaction contract

### 3.1 Keyboard and focus

| Action | macOS | Windows | Behavior |
|---|---|---|---|
| Quick open / command palette | ⌘P / ⇧⌘P | Ctrl+P / Ctrl+Shift+P | Type file name or relative path, trailing `:line` supported. Type > for commands. Esc returns focus |
| Show or hide left sidebar | ⌘B | Ctrl+B | Keeps the last used tree, search or Git view |
| To and from bottom Shell | Control + backtick | Ctrl + backtick | Show and focus the bottom Shell, again to return. With no session focus the new button, never run automatically |
| To and from right AI | ⌘⌥I | Ctrl+Alt+I | Focus the last AI session on the right, again to return. Bottom terminal unchanged |
| Find in file / search project | ⌘F / ⇧⌘F | Ctrl+F / Ctrl+Shift+F | Results show path, line and context, Enter jumps, Esc returns |
| Save / close current file | ⌘S / ⌘W | Ctrl+S / Ctrl+W | Editor only. Dirty files offer save, discard, cancel. Closing the last tab keeps the workbench |
| Find in terminal | ⌘F | Ctrl+Shift+F | Only the available history of the current session, scope stated, not run together with project search |

The desktop dispatches input centrally in the order input method composition → modal or popup → current widget → workbench. Each event is consumed once. With the terminal focused only explicitly reserved switching and terminal actions are intercepted, other control keys go to the CLI, especially Ctrl+P, Ctrl+B, Ctrl+W, Ctrl+S on Windows. F1 opens the command palette in the editor and goes to the CLI in the terminal. After a dialog closes focus is restored by stable object identity, to the editor if the target is gone.

### 3.2 Find, edit and return

1. **Quick open** returns recent files first, then fills accessible files of the project asynchronously. Exact name matches first, then prefix and fuzzy path. Same names show the parent. A new query cancels old results and switching project isolates the index. Existing directory, sensitive file and ignore rules apply.
2. **Temporary and pinned tabs** share the editing experience. A single click reuses the temporary tab; the first input, paste or double click pins it, and unsaved files are never replaced. Binary, truncated, non-UTF-8 files and diffs stay read only with the reason. If the full text is not loaded yet show a loading state so the first character is not swallowed.
3. **Basic editing** adds find and replace in file, undo/redo, indent and outdent selection, keep previous indentation. Undo survives switching away. When AI rewrites the disk file, clean tabs refresh keeping the visible line; dirty tabs keep local content and offer compare, reload and confirm overwrite.
4. **Project restore** saves layout, tab order, active file, folded directories, cursor and scroll by canonical project path, relative path and tab type. Switching handles dirty files first, cancel stays. Reopening restores only still accessible files, skipping deleted ones with a note. Never persist terminal text, device codes or unsaved source.
5. **External editing** offers "Open in VS Code" in tree, tabs and diff with project, file and line. Warn about unsaved differences first; allow copying the path if the program is not found. On return reuse disk change and conflict detection.

#### Markdown and HTML preview in the middle column

When a `.md`, `.markdown`, `.html` or `.htm` file is open, show view switch buttons right of the breadcrumbs. Source by default the first time, then remembered per tab. Switching only changes the upper middle; tree, right AI and bottom Shell stay.

| View | Interaction and content |
|---|---|
| Source | Edit directly with highlighting, undo, find and conflict detection. Returning from preview restores cursor, selection and scroll |
| Preview | Fills the editor area, read only. Markdown supports headings, lists, task boxes, quotes, tables, code blocks, images and in-page anchors. HTML supports static pages, inline styles, project stylesheets and images |
| Split | Source left, live preview right, draggable. Under 640 pt of middle width switch between single views and restore the ratio when wider |

- **Live update**: preview reads the current edit buffer, refreshes about 250 ms after typing stops, shows only the latest, never saves. When AI rewrites the disk file, clean files reload; with unsaved changes keep previewing the local version and warn of the conflict.
- **Resource scope**: images and stylesheets resolve relative to the document directory, references inside stylesheets relative to theirs. Only accessible files of the current project may be read, sensitive file limits apply. Missing or out-of-scope resources show a placeholder and reason.
- **Static preview**: both formats forbid scripts, event handlers, form submission, embedding external pages, network requests and host commands. HTML embedded in Markdown is restricted too. Pages relying on JavaScript say "static content only".
- **Errors**: truncated or non-UTF-8 files disable rendering with an explanation. On render failure you can return to source, keeping unsaved content and undo history.

### 3.3 Terminals and sessions

The right AI and bottom Shell each keep their own active session, selection, scroll and size. Both can refresh at once; only the focused area receives keyboard and paste. Mark the input target with title bar highlight and a solid cursor. Deduplicate by session ID: a session open in the other panel is focused there, so two views never fight over one process's rows and columns.

| Scenario | Behavior | Failure paths to test |
|---|---|---|
| Copy an error from history | On the normal screen anchor selection by logical line and column, double click word, triple click line, auto scroll at edges. New output only adds "Back to latest" | Say the selection expired when history is evicted. Soft wraps add no newlines, wide CJK characters not cut in half. First verify how far the parser can read history before adding a bounded cache |
| Full-screen AI tools | When the application enables mouse reporting give it the wheel, Shift drag keeps local selection. Alternate screen without history does not splice other sessions' output | Restore scroll mode on enter and exit. Do not turn the wheel into arrow keys without declared mouse capability |
| Chinese input and paste | Enter during composition only confirms the candidate, submit once. On Windows Ctrl+C copies with a selection, interrupts only without. Multiline paste without bracketed paste enabled previews and confirms first | Selecting only whitespace must not send interrupt. Test Chinese, emoji, paths and multiline commands separately. Popups or session switches must not send candidates to another process |
| Session switching | Tabs show tool, start project and custom name. Filter when overflowing. Default detach keeps the task; "End process" is separate and shows affected other attachments | Switching from project A to B does not change the directory of existing processes, and B's path is not treated as A's live directory. Exited sessions keep a visible exit code |
| Phone operating at the same time | Show other attach count. Auto adapt back to the local window on window resize, phone connect or leave; ordinary redraw and hidden panels do not change rows and columns or take back the phone's size. "Fit to this window" for taking it back | After rotating the phone and leaving the desktop idle 30 s the size does not jump. Within one frame of the phone connecting the desktop restores window size without dragging the right column. With the panel closed the phone can still type, reopening shows the same session |

The working tree already has input method handling in UI `terminal.rs:31–49,93–133`, and WB `term.rs:101–114` filters repeated resizes by the last local size. Keep and regression test first, then fix measured failures. History selection and scroll changes should be committed separately from existing changes.

### 3.4 From AI output to Git review

```text
Terminal shows src/app.rs:215 → modifier-click → open that source line
        ↓                                         ↓
   keep terminal viewport                  view working tree changes of the file
        ↑                                         ↓
   return to session ← back restores diff ← previous / next change
```

- Resolve terminal paths against the trusted session working directory first, else list candidates in the project. Out-of-scope paths are not opened automatically; text only navigates and is never executed.
- Unified diff by default with old/new line numbers and hunk navigation. Deleted lines jump to the nearest kept line with a note; deleted files keep a read-only old version. Side-by-side comparison on wide screens in the next stage.
- Staged and unstaged shown separately; one file may appear in both. Keep list position after staging and refresh stale diffs. Show branch and actual staged list before committing, keep commit hooks, push preview and confirmation.
- While AI keeps writing, keep the current position and show an update hint. When sessions share a repository call them "project changes" without guessing ownership.

## 4. Delivery batches

| Batch | Owner and scope | Independently acceptable artifact |
|---|---|---|
| 0 · Baseline | Product and QA, record the tasks below with the existing installer and VS Code on the same machine. Record version, scaling, resolution, repository and CLI versions | Time, clicks, focus loss and failure reasons per task. Unsupported tasks note the blocker, no time estimate |
| 1 · P0 layout and focus | Desktop, UI `app.rs`, `panes.rs`, `widgets.rs` | Three columns and bottom terminal visible together, AI and Shell switch independently, hide and end separated. Passes tasks C, E |
| 2 · P0 terminal | Terminal owner, UI `terminal.rs`, WB `term.rs` | History selection, copy, Chinese input, multiline paste and cross-device size regression. Passes tasks D, F |
| 3 · P0 file operations | Workbench and desktop, WB `workbench.rs`, UI `panes.rs` | Quick open, command palette, pinned tabs, direct editing, basic find, project restore and external open. Passes tasks A, B, G |
| 3B · P0 document preview | Desktop does views and rendering, workbench provides buffer versions and project resource reading | Source, preview, split views of Markdown and HTML and static resource limits. Passes tasks I, J |
| 4 · P1 review efficiency | Workbench and desktop, reuse existing Git queries and writes | Project content search, path jumps, hunk navigation and return. Passes task H, then decide on side-by-side diff from measurements |

Before committing each batch run the affected module tests, then `cargo test --workspace`. Keep the geometry tests in UI `app.rs:886–967` and add round-trip window resizing, 8 sessions, long paths and 125% scaling. Assert input dispatch with event sequences, and for the terminal check bytes written to the process. Real-device acceptance adds screen recordings; passing automation does not replace input method, trackpad and multi-device testing.

## 5. Compare with VS Code on the same tasks

Same machine and repository, fixed font size, keyboard, CLI and test files. Five developers who use VS Code daily each practice once and then run 3 times, alternating product order. Take each person's median, then the median of the 5. Compare time for A–E; F–J focus on correctness. Incomplete runs are listed separately, never silently removed.

| Task | Start → end | Release bar |
|---|---|---|
| A find a file | In a project with 10,000 visible files, find one of two same-named files and go to line 215 | No mouse; after indexing, input to refreshed results P95 ≤ 100 ms over 50 inputs |
| B edit | View 5 files in a row, change the last, save, switch away and back | At most 1 new temporary tab, first input not lost, cursor and undo kept |
| C switch focus | Editor → right AI → bottom Shell → right AI → editor, 10 rounds | One key chord per switch, zero wrong input, zero extra clicks |
| D copy history | Ordinary terminal outputs 500 lines, scroll up 100, copy Chinese log across screens | Byte-exact, new output does not move the position, process not interrupted |
| E multiple sessions | 4 AI and 4 Shells open, switch tasks, collapse, maximize and restore the bottom terminal | Each column keeps its active session, bottom actions do not change right column size or position, processes do not exit |
| F cross-device | Phone attaches and rotates, desktop hides and restores, type Chinese and confirm candidates 20 times | No duplicate submit, misdelivery or continuous reflow. Test once on normal and once on full screen |
| G switch project | A has unsaved changes, cancel when switching to B, then save and do A → B → A | Content intact on cancel; tab order, directory, cursor and active file the same on return |
| H check changes | AI writes a file, view the second hunk, jump to source, back to diff and terminal | Line numbers match the repository, session and viewport kept. Staged content unchanged by browsing |
| I Markdown preview | Edit a document with Chinese, tables, code blocks and relative images, split without saving, narrow the window and return to source | Preview shows latest edits, disk unchanged, cursor and undo kept, AI and Shell unaffected |
| J HTML preview | Open a page with local CSS, images, scripts, remote resources and out-of-scope references, edit styles and switch views | Local styles and images correct, scripts not run, no external requests, out-of-scope not readable. Source editable after render failure |

**First version acceptance**: each of A–E completed independently at least 14/15 times; for each participant compute the ratio of median successful times of the two products, and the median of the 5 ratios at most 1.25 (RustDev ÷ VS Code). If anyone lacks a comparable record, retest that item. F, G, I, J all pass. Any accidental process kill, misdirected command, silent overwrite or lost unsaved content blocks the release immediately. H gates batch 4.

If the same item still lags clearly after two rounds, first split keyboard/mouse steps, waiting time and render latency from recordings. Only when measurements show the bottleneck is the existing edit or terminal widget, verify a replacement component with the failing task, avoiding rewriting the whole client first.
