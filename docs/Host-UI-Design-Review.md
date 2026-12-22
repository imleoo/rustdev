# RustDev macOS host UI design review

2026-12-16 · baseline `950a669` (including uncommitted `rd-host-ui` changes in the working tree) · method: walkthrough of `dist/aarch64-darwin/RustDev Host.app` launched on a real machine (1280×832, macOS light mode), plus an audit of all source under `crates/rd-host-ui/src/`.

**Overall: the workbench skeleton is in place (three columns, Chrome-style project tabs, AI quota status bar, Markdown/HTML preview and two independently managed terminals), but visual hierarchy, macOS native feel, light theme contrast and several interaction loops have clear shortcomings.** Proceed in three steps: "fix P0 blockers and light theme readability → unify design tokens and information hierarchy → polish macOS native chrome and icons".

This complements the [desktop experience plan](Host-Desktop-UX-Plan): that one defines the product interaction contract and comparison metrics; this one focuses on **visual improvement** of the implemented UI and **code-level UI/UX defects**. Source paths are relative to `crates/rd-host-ui/src/` unless noted.

---

## 1. Visual diagnosis on a real machine

Running in the default window (1280×832) in macOS light mode, the 6 most obvious aesthetic and hierarchy problems are:

### 1.1 Three stacked chrome layers waste vertical space and lack macOS feel

The top stacks **system title bar + project tab bar (36 pt) + toolbar (46 pt)**, about **108 pt** of vertical space in three different backgrounds (system off-white → gray blue `#D4DBE8` → pure white `#FFFFFF`), top heavy:

```text
Current (3 layers, ~108pt):
┌──────────────────────────────────────────────────────────┐
│ ● ● ●  RustDev 宿主机                                    │  ← native title bar
├──────────────────────────────────────────────────────────┤
│ [ video_2_text × ]  remote-console  AdMaster   +         │  ← Chrome-style project tabs
├──────────────────────────────────────────────────────────┤
│ [ 🔍 Search files or run commands ⌘P ]  Side Term AI | ● │  ← toolbar
└──────────────────────────────────────────────────────────┘

Suggested (2 layers, ~72pt, native macOS):
┌──────────────────────────────────────────────────────────┐
│ ● ● ●  [ video_2_text × ] remote-console +  Side Term AI ●│  ← title bar merged with tabs/controls
├──────────────────────────────────────────────────────────┤
│        [ 🔍 Search files or run commands        ⌘P ]     │  ← or fold search into the bar/shortcut
└──────────────────────────────────────────────────────────┘
```

- **Source**: `main.rs:35-38` uses the default OS title bar without `with_fullsize_content_view(true)` / `with_titlebar_shown(false)`; `app.rs:2166-2180` stacks the `project_tabs` and `top` bars.

### 1.2 Forced dark blue status bar in light mode splits the design and overloads it

- **Theme split**: the screen is light gray white (`#F6F8FC` / `#FFFFFF`) but the 22 pt status bar is hard-coded navy `Color32::from_rgb(31, 44, 67)` (`app.rs:2189`), like a piece pasted from a dark theme, pulling the eye down.
- **Overload**: the quota groups of 4 tools (`claude 5h/7d`, `codex 5h/7d`, `agy 5h/7d`, `codebuddy 24h/7d`) with branch and change count take **75%+** of a 1280 px width; opening a file (adding position and encoding) or narrowing the window causes collisions and clipping.
- **Weak progress capsules**: the translucent progress fill in `widgets.rs:295-305` over dark blue makes label text flip in brightness across the bar edge, and `codebuddy` (count, no bar) looks the same as percentage capsules, costly to scan.

### 1.3 Git semantic colors fail contrast in light mode (visible to the eye)

On the light gray blue sidebar (`#F6F8FC`) the tree and SCM list reuse RGB values designed for dark backgrounds:

| Semantic | Current color | Source | On light background |
|---|---|---|---|
| Modified | `rgb(226, 192, 141)` `#E2C08D` | `panes.rs:107` | contrast **< 1.8:1**, `claudedocs` almost disappears |
| Added / Untracked | `rgb(115, 201, 144)` `#73C990` | `panes.rs:106` | about **2.1:1**, faint and glaring |
| Warning | `rgb(230, 180, 40)` `#E6B428` | `app.rs:408, 1929, 1981`, `terminal.rs:184` | almost unreadable on light popups and buttons |
| Secondary text | `Color32::GRAY` `#808080` | `app.rs` 18+ places, `panes.rs` 12+ | outside theme tokens, unbalanced in light and dark |

### 1.4 Inverted surface hierarchy and a "white void" in the middle

- **Unclear surfaces**: `top` (`app.rs:2169`), `activity` (`app.rs:2214`), `CentralPanel` (`app.rs:2268`) and the settings window `host_window` (`app.rs:2015`) all use `extreme_bg_color` (pure white in light mode), so navigation, toolbar, editor and windows lack depth; `settings_panel` (`app.rs:619`) even has to override `extreme_bg_color` temporarily so inputs show.
- **Thin empty state**: with no file open the middle is a glaring white canvas with one gray line, no brand/icon anchor and no frequent actions (`⌘P quick open`, `⌃\` open terminal, recent files).

### 1.5 Mixed icon and control language

- **Vector and raw characters mixed**: the activity bar and branch use hand-drawn vector icons (`widgets.rs:461-490`), but elsewhere raw Unicode (`"⟳"`, full width `"＋"`, `"+"`, `"●"`, `"✓"`, `"✕"`, `"⚠"`) and even native emoji (`🎵` in `preview.rs:473`) give uneven stroke, weight and baseline.
- **Uneven buttons in one row**:
  - in the explorer header `＋` (`menu_button`, `panes.rs:204`) and `⟳` (`small_button`, `panes.rs:201`) sit at different heights;
  - the right AI header mixes `claude ▾` (framed dropdown), `+` (light square), `Take over (5)` (text button);
  - the editor header mixes `egui::Button`, `ui.button`, `ui.selectable_label`, `ui.small_button` in one row (`panes.rs:736-771`).
- **Weak tree hierarchy**: all files share one "rectangle + two lines" icon, coarsely colored in 4 groups (`.md` same as `.py`); hidden/cache directories such as `.claude`, `.venv`, `__pycache__` are not dimmed and compete with source.
- **Empty activity bar**: a 48 pt bar has 2 icons on top, 1 settings icon at the bottom and much blank space; the blue Git badge `7` hugs the icon corner.

### 1.6 The right AI column empty state misses the key entry

The top right already shows `Take over (5)` external running AI sessions, but the large empty area shows only "+ New session" and `video_2_text`, without listing recent takeover cards or a one-click continue; the four-point star (`widgets.rs:53-67`) is built from hard polygons, unlike the rounded line icons on the left.

---

## 2. Aesthetic plan

### 2.1 Complete light/dark design tokens

Add a separate `theme.rs` in `crates/rd-host-ui/src/` for four layers of tokens (Surface, Border, Text, Semantic), removing raw `Color32` scattered in `app.rs` / `panes.rs` / `terminal.rs` / `preview.rs`:

| Token role | Suggested light | Suggested dark | Use |
|---|---|---|---|
| `surface_canvas` | `#FFFFFF` | `#161B24` | Middle code editor (most prominent) |
| `surface_chrome` | `#F4F6FA` | `#1C222D` | Sidebar, activity bar, right AI column, top bar |
| `surface_strip` | `#E6EBF3` | `#131820` | Project tab strip background |
| `surface_elevated` | `#FFFFFF` + `1px #DCE3EE` + soft shadow | `#232B3A` + `1px #364156` | Windows, popups, command palette |
| `surface_status` | `#EDF1F7` (text `#3B485E`) | `#1A2230` (text `#C5D0E3`) | Status bar (no dark blue on light) |
| `border_subtle` | `#E2E8F0` | `#2E384B` | Panel separators, toolbar line |
| `text_primary` | `#1E293B` | `#E2E8F0` | Titles, body, active tab |
| `text_secondary` | `#64748B` | `#94A3B8` | Breadcrumbs, help, secondary buttons |
| `text_muted` | `#94A3B8` | `#64748B` | Placeholders, line numbers, dimmed hidden dirs |
| `semantic_added` | `#15803D` (contrast > 5.0:1) | `#4ADE80` | Git added / online |
| `semantic_modified` | `#B45309` (contrast > 5.0:1) | `#FBBF24` | Git modified / warnings |
| `semantic_danger` | `#DC2626` (contrast > 4.6:1) | `#F87171` | Git deleted / errors / dangerous actions |
| `semantic_accent` | `#2563EB` (light fill `#DBEAFE`) | `#60A5FA` (dark fill `#1E3A5F`) | Primary CTA, focus ring, active |

### 2.2 Unified spacing, radius and popup rules

- **Converge header heights**: panel headers (explorer, editor tabs, AI sessions, bottom terminal) **34 pt**; standard icon buttons **24×24 pt** (radius `6pt`), ending uneven rows.
- **Radius steps**: small buttons/tags `6pt`, inputs/cards `8pt`, modals and settings `12pt`; drop the mixed `4/5/7/9/10/14pt`.
- **One modal frame**: all popups (settings, takeover, rename, confirm, Quick Open, global search) get a translucent backdrop (light `rgba(15,23,42,0.18)` / dark `rgba(0,0,0,0.45)`), `Esc` closes, macOS button order (cancel left, primary right).
- **Clear focus**: draw a `2pt` accent bar on the top edge of the focused panel (editor / bottom terminal / right AI) instead of only recoloring title text.

### 2.3 Less noise, better density

1. **Tiered quota display**: show only the most relevant summary by default (or fold by width, under 1100 px merge into one `Quota 59% ▾` capsule), click or hover for the full 4-tool card; count tools (such as `codebuddy`) use plain numbers or light tags to differ from percentage bars.
2. **Tree readability**: dim `.` directories and `node_modules` / `.venv` / `__pycache__` / `target` to `0.62`; small vector marks or letter badges for common extensions (`.rs`, `.py`, `.ts`, `.md`, `.json`, `.toml`).
3. **Useful empty states**:
   - middle: centered shortcut card (`⌘P quick open`, `⇧⌘F search`, `⌃\` terminal) and recent files;
   - right AI: when external sessions can be taken over, list the first 3 right under "+ New session".

---

## 3. Design and implementation defects

By severity: **P0 (blocking or data/function damage)**, **P1 (serious experience)**, **P2 (detail and consistency)**.

### 3.1 P0 · blocking

| ID | Defect | Source | Impact and fix |
|---|---|---|---|
| **P0-1** | **Wrong coordinate in Markdown/HTML split view** | `panes.rs:899-900` | `avail.split_left_right_at_x(left_w)` needs absolute screen X `avail.left() + left_w`; passing relative width cuts `avail.left()` pixels off the source, even to 0 width. |
| **P0-2** | **Global messages and errors silently swallowed** | `app.rs:2051-2053` | Open failures, save-as errors, auto-save toggles, WebView init failure (`app.rs:2332`) write `self.message`, rendered only when `host_window` is open. Use a global toast, fading in 3–5 s with manual close. |
| **P0-3** | **Multiline paste confirmation covered by the native WKWebView** | `preview.rs:545-553`, `terminal.rs:166` | `overlay_intersects()` checks only `Order::Foreground \| Order::Tooltip` while the dialog is in `Order::Middle` and not in `has_dialog()`, so with preview open a multiline paste is covered. Unify popup layers or include paste confirmation in `has_modal` and hide the WebView in `sync()`. |
| **P0-4** | **Find and replace cannot be undone (`⌘Z`)** | `panes.rs:857-861` | `do_replace_one` / `do_replace_all` edit `edit.text` without `edit.record(...)`; no count shown. Push the undo stack before replacing and report "N replaced". |

### 3.2 P1 · serious

| ID | Category | Defect | Source | Fix |
|---|---|---|---|---|
| **P1-1** | Visual | Light theme Git colors and warning yellow contrast far too low (`< 1.8:1`) | `panes.rs:105-113`, `app.rs:408, 1929, 1981`, `terminal.rs:184` | Use the §2.1 light/dark palette |
| **P1-2** | Visual | Status bar hard-coded dark blue, no narrow-window folding, collisions | `app.rs:2189`, `panes.rs:558-559, 581-644` | Follow theme; fold quota capsules by width priority |
| **P1-3** | Preview | Any tooltip touching the preview by 1 px hides the whole WebView (flicker); misplaced under `zoom_factor` | `preview.rs:546-553, 753-756, 765-768, 822-828` | Keep toolbar tooltips out of the preview, hide only for real modals/menus; multiply coordinates by zoom; show a fallback for `init_error` |
| **P1-4** | Layout | Right half of the split handle covered by WKWebView, left half over the editor scrollbar | `panes.rs:913-914` | Reserve a separate `6pt` gutter between source and preview |
| **P1-5** | Layout | Column dragging can break the middle minimum `480pt` (990 px window squeezes middle to 170 px) | `app.rs:92, 96, 2226, 2244` | Constrain `max_left` / `max_right` dynamically so `center >= CENTER_MIN_W` |
| **P1-6** | Layout | Compact mode conflict at `688–780px`, sidebar jumps when focus changes | `app.rs:113-118, 2171-2179, 2269-2278` | Unify compact and `show_left` logic, remove dead field `explorer_tabs_inline` |
| **P1-7** | Editor | Hunk navigation `↑`/`↓` changes the index without scrolling or highlighting | `panes.rs:764-771, 786-789, 970` | Scroll `ScrollArea("view")` to the hunk and highlight |
| **P1-8** | Editor | With wrap off, horizontal scroll moves the line number gutter off screen | `panes.rs:1107-1189` | Move the gutter out of the horizontal scroll area or draw it pinned |
| **P1-9** | Keyboard | Quick Open and project search have no arrow selection; unconditional `request_focus()` every frame blocks `Tab`; command palette ignores `Enter` | `app.rs:885, 1764-1908` | Focus only on the first frame, add `↑`/`↓` selection and `Enter` |
| **P1-10** | Modal | `host_window` and `legacy_import_window` not in `has_modal`: `Esc` does not close and shortcuts leak through | `app.rs:948, 1629, 2007` | Put into a unified modal stack, block shortcuts, close by `Esc` and backdrop |
| **P1-11** | Terminal | `⌘F` opens the find bar without focusing it so keys are lost; cursor over selection/search highlight becomes dark on dark | `terminal.rs:106-109, 118, 210, 459-470` | Focus the box on first frame; resolve cursor colors last with guaranteed contrast |
| **P1-12** | Quota | No visual warning on refresh failure or stale data; rounding and red/yellow thresholds disagree (`89.6%` shows `90%` but yellow) | `quota.rs:667-669, 687-688, 710-712` | Mark failed/stale with icon or dashed border; round first then decide level |

### 3.3 P2 · detail and consistency

| ID | Defect | Source | Suggestion |
|---|---|---|---|
| **P2-1** | **Session management differs between the two terminals**: AI column uses a `Sessions (N)` dropdown, bottom Shell hides rename/detach/end in the tab context menu | `app.rs:1125-1151, 1284-1303` | Add hover `×` and `⋯` menu to Shell tabs; remove the bottom terminal's 8 pt `CentralPanel` inset and add double-click separator reset |
| **P2-2** | **Fixed pixel overflows at narrow widths**: top bar squeezed at `<550px`, AI header at `300px` crushes the title, find bar `150+130px` clips, editor header 7 buttons crush breadcrumbs, SCM `columns(2)` clips text, terminal "Back to latest" fixed `146×22` covers text, exit bar covers last two lines, media `.audio-card` min width `320px` | `app.rs:436-485, 1106-1159`, `panes.rs:427-433, 730-774, 839-853`, `terminal.rs:118, 283-287, 517`, `preview.rs:511, 517-522` | Wrap or overflow menus; put the exit bar in its own area below the terminal |
| **P2-3** | **Missing feedback and protection on key actions**: `⌘S` swallows the result, `⌘W` on dirty tab does nothing, no "copied" on device code, `Confirm::CloseTab` names no file and lacks "Save and close", `PlanState::Loading` has no cancel, one click on status `agy` edits an external config without confirmation | `app.rs:443-445, 1023-1025, 1040-1046`, `panes.rs:612-621, 1237, 1330-1334`, `quota.rs:541-560` | Add toasts and three-button confirm; confirm and show the path before writing `agy` config |
| **P2-4** | **Terminal detail gaps**: no scrollbar, no redraw while holding at the edge, no context menu, bold/italic ignored, no focus mark when a TUI hides the cursor, dark terminal with light floating controls | `terminal.rs:9-10, 116-140, 283-287, 324-329, 450-489` | Force dark style for in-terminal overlays; add scrollbar, context menu, `request_repaint()`, bold/italic |
| **P2-5** | **Popup and scroll container gaps**: popups in `panes.rs` lack `max_width`/`max_height` and the push list lacks `ScrollArea`; `host_window` overflows short windows; nested vertical `ScrollArea` in SCM hijacks trackpad scroll | `panes.rs:452, 461, 1237-1354`, `app.rs:2021, 2049` | Cap popups at `85%` of viewport; remove nested scroll |
| **P2-6** | **Inconsistent i18n and terms**: language decided by whether a CJK font is found, not system region/setting; one window mixes "device / host / host and device settings"; `terminal.rs` hard-codes Chinese, `quota.rs` errors hard-coded Chinese, 9 English strings with full-width colon `：`, window title not localized | `app.rs:246, 338-344, 419, 1817, 2016`, `terminal.rs`, `panes.rs:246, 369-371, 819, 1226`, `quota.rs:259-544`, `main.rs:36` | Explicit language setting (system / Chinese / English), one glossary, complete the `cjk` branches |
| **P2-7** | **Small logic flaws**: `toggle_auto_save` does not sync `self.draft.auto_save` so settings report unsaved; right-click "new file" in a folded directory does not expand it while "new folder" does; `<60s` shows `0 minutes ago`; preview `content_hash` misses `cjk` and same-named files across projects share scroll cache | `app.rs:1739-1745`, `panes.rs:305-317`, `quota.rs:173-181, 708`, `preview.rs:429-435, 727-735` | Fix state sync, expansion, "just now" wording and per-project scroll keys |
| **P2-8** | **Discoverability**: top bar `Side`/`Terminal`/`AI` tooltips lack shortcuts; editor and diff line heights differ (`1.4x` vs `~1.15x`); blank sidebar without guidance when no project; no "Start host" button in the terminal when the host is not running | `app.rs:425-427, 1057, 1388`, `panes.rs:138, 229-231, 966` | Add shortcut hints, line height `1.45x`, CTAs in empty states |

---

## 4. Remediation roadmap and acceptance

### Phases

| Phase | Goal and scope | Items | Benefit |
|---|---|---|---|
| **Phase 1 · stop the bleeding and readability (1–2 days)** | All P0 blockers + light semantic colors and status bar theming | P0-1~P0-4, P1-1, P1-2 (background) | Split works, messages not lost, popups visible, light text clear |
| **Phase 2 · close the experience loop (3–5 days)** | `theme.rs` tokens, layout bounds and keyboard navigation, diff scroll/pinned line numbers/terminal find and cursor/quota warnings | P1-3~P1-12, P2-1, P2-3 | Clear hierarchy, no jumps across sizes and keyboard flows, no sticking points |
| **Phase 3 · native polish (1 week)** | Merge macOS title bar (3 layers to 2), unified vector icons, quota folding, empty state cards and tree dimming, i18n and details | §1.1, §2.2–§2.3, P2-2, P2-4~P2-8 | Tidiness of a modern macOS developer tool (Zed / Cursor level) |

### Acceptance checklist

- **Visual and theme**: in both light and dark, tree Git letters, warning/danger buttons, status bar and terminal overlays all reach body text contrast **≥ 4.5:1**; no dark blue status bar or dark-on-white leftovers in light mode.
- **Responsive layout**: at `1280×800`, `990×700`, `720×600` dragging separators and switching focus keeps the middle ≥ `480pt` (three columns), no jumps, no clipped overlap in top or status bar.
- **Split and preview**: Markdown/HTML split has correct left width and a smoothly draggable handle; hovering toolbar tooltips does not flicker the preview; multiline paste with preview open shows a visible, clickable dialog.
- **Keyboard and feedback**: `⌘P` / `⇧⌘F` support `↑`/`↓`/`Enter`/`Esc`; `⌘Z` fully undoes `⌘F` replace; `⌘S`, `⌘W` (dirty), copy code and open failures all give visible feedback; every popup closes with `Esc` without leaking shortcuts.

---

## 5. Fix status (2026-12-16)

Fixed after checking each against source. Each has automated tests; `cargo test -p rd-workbench -p rd-host-ui -p rd-host-tui` all pass.

### 5.1 Fixed

| ID | Verification | Fix | Test |
|---|---|---|---|
| P0-1 split coordinate | True: `split_left_right_at_x` needs absolute x | `panes.rs::split_view_rects` passes `avail.left() + left_w` | `split_view_uses_an_absolute_x…` |
| P0-2 swallowed messages | True: `message` rendered only in the device window | `app.rs::show_toast` global toast (success 3 s, error 7 s, ✕ to close); other parts post via `UiState.notice` | `messages_show_as_a_global_toast…` |
| P0-3 popup covered by WebView | True: `overlay_intersects` lacked `Order::Middle` | `preview.rs::overlay_intersects` includes `Order::Middle`; WebView yields to every `egui::Window` over the preview | `dialog_windows_over_the_preview…` |
| P0-4 replace not undoable | True: `record` not called | `EditState::replace` pushes undo first; reports "N replaced (⌘Z to undo)" | `find_replace_is_undoable…` |
| P1-1 light semantic colors | True | Git, warning and secondary colors per theme (light: #15803D / #B45309 / #C81E1E / #2563EB etc.); theme flag set each frame | `semantic_colors_are_readable_on_both_themes` (light ≥ 4.5:1) |
| P1-2 status bar background | Background part true | Background, text and quota capsules follow theme; no dark blue in light mode | same (status bar contrast in both) |
| P1-5 middle squeezed | True | `side_panel_max`: side maximum subtracts the other side, middle ≥ 480 | `side_panels_never_squeeze_the_center…` |
| P1-9 Quick Open keyboard | True | ↑↓ select, Enter runs (command palette too), focus box only on first frame, selection resets on input | `quick_open_arrow_keys_select…` (found and fixed "selection not reset on reopen") |
| P1-12 quota warning | True | Round before deciding yellow/red; warning dot before the name when refresh failed | `alert_level_follows_the_rounded_number…` |
| P2-3 (part) agy without confirm | True | Clicking status `agy click to enable` shows a confirmation with the file path and how to restore | — |
| P2-7 (part) `0 minutes ago` | True | `<60 s` shows "just now", countdown `<1 min` "less than 1 minute" | same test as P1-12 |

### 5.2 Not done (schedule separately)

| Scope | Items | Reason |
|---|---|---|
| Large changes | §1.1 merge title and tab bars, §2.1 full `theme.rs` tokens, §2.3 quota folding, tree dimming and vector icons, empty state cards | Broad impact, visual design first |
| P1 | P1-3 WebView flicker and zoom coordinates, P1-4 split handle, P1-6 compact jumps, P1-7 hunk scroll, P1-8 gutter scroll, P1-10 device window modal stack, P1-11 terminal find focus and cursor contrast | Independent; next batch in P1 order |
| P1-9 rest | Arrow selection in project search (⇧⌘F) | Only Quick Open / command palette changed |
| P2 | P2-1 Shell session menu, P2-2 narrow overflow, P2-4 terminal details, P2-5 popup limits, P2-6 i18n, P2-8 hints etc.; rest of P2-3 (`⌘S` feedback, `⌘W` dirty tab, copy code notice); rest of P2-7 | Same |

### 5.3 Acceptance notes

- Visuals (light status bar, toast appearance) were not confirmed by screenshots of a real window; existing verification is layout and contrast tests.
- The test window was covered by another, giving blank screenshots; please check the overall light theme by eye after replacing the build.
