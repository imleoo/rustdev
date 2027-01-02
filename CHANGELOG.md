# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/). Protocol versions are `major.minor` since 10.2: ends with the same major work together (`docs/Protocol-Compatibility.md`).

## 0.4.25 (preview, 2027-01-02)

Protocol 10.5, unchanged. No relay upgrade needed. The desktop host changes; remote hosts need the update too.

### Added

- agy, codex and codebuddy sessions report their own state for reminders where possible; terminal output remains the fallback.

### Fixed

- Desktop: remote sessions that finish or wait get the orange dot and a system notification, also after switching to a local tab.

## 0.4.24 (preview, 2027-01-02)

Protocol 10.5, unchanged. No relay upgrade needed. Both the Android app and the desktop host change.

### Added

- Desktop (remote hosts): the clone button on a remote tab now clones on that host, with its own GitHub repositories and folders.

### Fixed

- Android: swiping scrolls full-screen programs such as Claude Code again.

## 0.4.23 (preview, 2027-01-01)

Protocol 10.5, unchanged. No relay upgrade needed. Both the Android app and the desktop host change.

### Added

- The phone app asks for a project before creating a session from the sessions page; “No project” keeps the old behaviour.

### Fixed

- Desktop (remote hosts): a session's working directory now decides which project it belongs to, overriding an earlier guess.
- Desktop (remote hosts): a session whose directory matches no open project can be linked to a project by clicking its tab there.

### Security

- Upgraded `ammonia` to 4.2.9 (RUSTSEC-2026-0756).

## 0.4.22 (preview, 2027-01-01)

Protocol 10.5, unchanged. No relay upgrade needed. Both the Android app and the desktop host change.

### Added

- The phone app shows the logo of the running AI tool (claude, codex, agy, codebuddy) on session cards and in the terminal page title.
- Desktop: each project tab shows the icon of the AI CLI running in its current AI session.
- Desktop: reopening a local project offers to resume the claude, codex and codebuddy conversations that were ended when the project was closed.

### Changed

- Desktop: closing a project with running sessions now asks whether to end them.

### Fixed

- Desktop: sessions kept running after a project was closed show up again when the project is reopened.
- The phone app no longer flashes “Disconnected” when leaving the sessions page.

### Security

- Upgraded `zbus` to 5.19.3 and 6.12.0 (RUSTSEC-2026-0752).

## 0.4.21 (preview, 2026-12-31)

Protocol 10.5, unchanged. No relay upgrade needed. Only the Android app changes; desktop and Linux packages are rebuilt with the new version number.

### Added

- The model usage card in the phone app’s session list can be collapsed to one line showing each tool’s highest percentage. The choice is remembered.

### Changed

- The operations console follows the browser language: Chinese or English. This is part of the relay server and needs a relay upgrade to take effect.
- The fingerprint label on “My hosts” is translated in the English phone app.

## 0.4.20 (preview, 2026-12-31)

Protocol 10.5, unchanged. No relay upgrade needed. Only the Android app changes; desktop and Linux packages are rebuilt with the new version number. Version 0.4.19 went to the test relay only and is included here.

### Added

- **Copy terminal text on the phone**: long-press to select and copy, or open the full-text page to select across screens.
- **Usage screensaver**: turn the phone to landscape on “My hosts” to see one dual-ring dial per model subscription (outer 5-hour, inner 7-day window). Pick which online host to show; the choice is remembered. Needs a host that speaks protocol 10.5.

### Changed

- Every page other than “My hosts” now stays in portrait.

## 0.4.18 (preview, 2026-12-30)

Protocol 10.5. No relay upgrade needed; older hosts and apps keep working, without the new features. The versions 0.4.12 to 0.4.17 went to the test relay only and are included here.

### Added

- The phone app shows AI tool usage (5-hour and weekly windows, reset times) at the top of the session list, for desktop and headless hosts, with a details panel that shows plan, data age, credits and read errors. Sign-in tokens stay on the host.
- The desktop host sends a system notification (macOS, Windows, Linux) when an AI session stops and needs you while the window is not in front, including when it is closed to the tray. On macOS this works only from the `.app` bundle, and the system asks for permission on first launch.
- The phone app has an English interface. Pick Follow system, 中文 or English from the account page or the sign-in page; it follows the phone's language by default, and host, account and update messages follow the same choice.

### Changed

- The phone app has a new dark card theme for the session, host and project lists.
- The account and devices page shows each device as a card with a copyable fingerprint, and groups the relay key, software and account actions.
- The sign-in code email is in both Chinese and English.

## 0.4.11 (preview, 2026-12-30)

Protocol 10.4, unchanged. No relay upgrade needed.

### Added

- **Linux arm64 packages with online update** (deb and tar.gz), for RK3588 and other aarch64 hosts on Ubuntu 24.04 or newer. Hosts copied there by hand need one manual install first.

### Security

- `zbus` 5.19.2 and `zvariant` 5.15.2 (RUSTSEC-2026-0740, RUSTSEC-2026-0741): a single D-Bus message could cut a Linux desktop host off from D-Bus or use up its memory.

## 0.4.10 (preview, 2026-12-30)

Protocol 10.4, unchanged. No relay upgrade needed.

### Changed

- **A session is removed from the host as soon as it ends**, so ended sessions no longer pile up in any list. The desktop UI closes its tab, so the last output and exit code are no longer kept there. A session whose processes could not all be ended stays listed. Needs an updated host.
- **The app lists offline hosts in a collapsed group** and refreshes the session list while it is open.

## 0.4.9 (preview, 2026-12-29)

Protocol 10.4; works with 10.3. No relay upgrade needed.

### Added

- **Code formatting in the desktop editor** (`Shift+Alt/Option+F` or the Format button), for local projects and remote hosts. It uses the formatter installed on the machine that holds the file (`docs/Editor-Format.md`); remote formatting needs a 10.4 host.

### Fixed

- **Opening a project attaches the sessions running in its folder**, including ones started from another device or `rd-host run`. They are matched by working directory; no protocol change.

## 0.4.8 (preview, 2026-12-29)

Same protocol (10.3) as 0.4.5. Versions 0.4.6 and 0.4.7 were test builds and were not released.

### Added

- **Online update for every client** (`docs/Auto-Update.md`): builds that carry an update public key download signed packages from their relay, verify them and install on request (Android, macOS, Windows, Linux; `update` subcommand in `rd-host`, `rd-host-tui`, `rd-cli`). Older installs need one manual update first.

### Fixed

- Checking for updates on a relay with nothing published now says so, instead of showing a "response body is larger than request limit" error with a backtrace.
- **Update source fallback**: the relay comes first; if it cannot serve the update, clients read the latest GitHub release, accepting only packages built for their own relay.

## 0.4.5 (preview, 2026-12-28)

Same protocol (10.3) as 0.4.3 and 0.4.4.

### Fixed

- **Desktop terminals (AI panel and bottom terminal) had no right-click menu**: it now offers Copy and Paste.
- **Selecting text in desktop terminals was imprecise**: the selection now starts where the mouse button went down, and a character is included only once the pointer passes its middle (wide characters count as one).

## 0.4.4 (preview, 2026-12-28)

Same protocol (10.3) as 0.4.3.

### Fixed

- Project search in the desktop and terminal hosts now covers `.env`, key and credential files (quick open already listed them). Phone and remote desktop search still skips them.

## 0.4.3 (preview, 2026-12-28)

**Protocol 10.3: compatible with 10.0–10.2.** Host and phone app can be upgraded in either order.

### Added

- **Terminal scrollback loads page by page (protocol 10.3)**: entering or reattaching to a session now sends only the most recent 64 KiB of terminal output instead of up to 2 MiB, so the phone opens sessions and recovers from lock-screen reconnects faster. Scroll to the top of a session to fetch earlier history on demand; each page arrives with a fresh screen snapshot so the terminal is rebuilt in one consistent frame. Older hosts and apps keep working through version negotiation (old clients still receive the full history).
- **Image preview in the phone app**: open `.png`, `.jpg`, `.jpeg`, `.gif`, `.webp` and `.bmp` files from a project's file tree with pinch zoom (up to 32 MB). The Markdown preview now loads images stored in the same project (relative to the document); network and out-of-project images remain placeholders.
- **Paste an image into a phone session**: with the compose bar open, tap the image button to send the image in the phone clipboard. The host puts it into the host clipboard and sends Ctrl+V, so the AI CLI's own paste-image support receives it. Requires a graphical clipboard on the host and a tool that supports pasted images.
- **Upload an image from the phone gallery**: the gallery button in the compose bar stores the picture in the host's temporary folder and puts its path into your prompt. No host clipboard needed; the AI CLI only has to read an image from a path. Uploads older than 7 days are removed at the next upload.
- **Clone a repository from the phone**: on the projects page, pick one of your GitHub repositories (listed with the host's `gh` sign-in) or enter an address, choose a folder on the host, and the clone opens as a project. It keeps running if the phone disconnects.
- **Clone a repository from the desktop host**: choose "Clone Repository…" in the command palette, or the clone icon in the activity bar. It takes the same addresses as the phone, can continue in the background, and opens the clone as a project.
- **Waiting sessions are marked in the phone app**: when the host reports that a session is waiting for you, the session list shows which one, until you enter it.
- **Desktop tabs show which AI session may need you**: a session that produced output for at least 3 seconds and then went quiet for 3 seconds gets an orange dot on its session tab and project tab until you look at it. Local sessions only.
- **Protocol versions are negotiated**: features the other end does not have are hidden instead of the connection being refused.

### Fixed

- Phone app: entering or reattaching to a session no longer shows a false "disconnected, input not sent" message. Terminal queries in the replayed history and snapshot are no longer answered.
- **Earlier terminal output can be reached again in the desktop UI**: the mouse wheel is forwarded to programs that use mouse reporting (such as Codex) and sends arrow keys to other full-screen programs, history is replayed on re-attach and kept for remote hosts, and long histories get a draggable scrollbar.
- **The desktop bottom terminal did not follow project tabs**: every project now shows its own terminals and switching tabs switches the terminal, for local and remote projects. Terminals created elsewhere (such as from the phone) are still listed in every project.
- **Desktop terminals could only be hidden, not closed**: each terminal tab now has a close button. A running process is ended after confirmation.
- **Hidden secret files were missing from the desktop file tree**: `.env`, keys and credential files are now listed, opened and edited in the desktop and terminal hosts. Phone and remote desktop still cannot see or read them, and `.git` stays hidden everywhere.
- **Open files and the file tree did not follow changes on disk**: unedited files now reload and visible folders are re-read periodically. A file with unsaved edits is kept and flagged.

## 0.4.2 (preview, 2026-12-25)

Same protocol (10) as 0.4.1: desktop, phone and relay can be upgraded in any order.

### Added

- **VS Code workspaces**: open a `.code-workspace` file as one project tab with several root folders, in the desktop UI and the terminal host. The tree, editor, save, search, preview and terminal path links cover every folder. On macOS "Open Folder…" also accepts workspace files; the command palette has "Open Workspace File…". Phone and remote desktop can browse and edit a workspace already open on the host, but cannot open one.
- Limits for now: Source Control covers only the first folder, and new terminals and AI sessions start there.

## 0.4.1 (preview, 2026-12-25)

**Protocol 10: not compatible with 0.4.0.** Upgrade the desktop host and the phone app together.

### Added

- **PDF preview** in the phone app and the desktop UI, for local and remote projects. The phone renders with PDFium (read-only, up to 32 MB; password-protected files are not supported). The desktop UI uses the system web view's PDF viewer; remote files are limited to 32 MB.
- **Branch list** in the desktop Source Control panel: local and remote-tracking branches, ahead / behind and last commit. Read-only, local projects only.
- **Open Containing Folder** in the desktop file tree's context menu shows the item in Finder, File Explorer or the Linux file manager, for local projects.
- **Syntax highlighting in the phone app** for code files and fenced code blocks in Markdown. Files over 64 Ki characters stay plain text.
- **Remote hosts in the desktop UI now work like local projects**: copy paths, gray ignored entries, new / rename / delete, edit any text file, stage / commit / push, the bottom shell panel, ⌘/Ctrl+click on a terminal path to open the file, and in-app Open and Save As dialogs that browse the host (Save As never overwrites). The desktop UI draws remote projects with the same code as local ones, so they also get multiple file tabs, Markdown / HTML / image preview, find and replace, quick open, project search and auto save.
- **Interface language setting** (中文 / English) in the desktop host; it applies immediately, without restarting the host. Messages from the host service follow the language of the device showing them (the phone app is Chinese-only for now).
- The desktop window, tray and app name read “RustDev” instead of “RustDev 宿主机”.
- **Copy Path / Copy Relative Path** in the desktop file tree's context menu.
- **Git-ignored files and folders are grayed out** in the desktop file tree.
- **Several projects of a remote host side by side**: in the desktop UI each remote project now has its own tab, like local projects, with its own open file, edit and AI session. Choosing or opening another project no longer replaces the current one; tabs of the same host share one connection.

### Fixed

- **The desktop window could not be brought back after closing it to the tray**: “Show window”, “Quit” and starting the app a second time did nothing while the window was hidden.
- Projects opened or closed from the phone while the desktop window was hidden or fully covered were not written to the settings until the window was shown again.
- Close and arrow buttons in the desktop UI could show as empty boxes when the font had no such symbol.
- The desktop UI kept showing “Signed in” and an old host list after this computer had been removed from the account, and connecting failed with only `server: not allowed`. It now re-checks the account and asks you to sign in again.
- The phone app’s session list did not show which project each session belongs to; each entry now shows the project folder name and path.
- Local session tabs in the desktop and terminal hosts showed the 19-digit internal session ID instead of the short session number.
- Updated the HTML sanitizer `ammonia` to 4.2.7 (RUSTSEC-2026-0716, XSS).
- A remote desktop could undo a terminal size another device had just set, when resyncing the screen.
- **macOS desktop host aborted while dragging inside a system file dialog** (open folder, open file, save as, add scan root): the dialogs are now non-blocking sheets.

### Removed

- "Open in VS Code" in the desktop UI.

### Changed

- **Find and replace in the desktop editor was redesigned**: matches are highlighted and counted, Enter / Shift+Enter jump between them, case-insensitive by default with a match-case toggle, the replace row is collapsible, and Replace acts on the current match instead of the first one in the file.
- **License: Apache-2.0 only** (was MIT OR Apache-2.0). Versions already published keep their original terms.

- **Breaking: protocol 10.** The host sends message codes and arguments instead of Chinese text, and each client renders them; host, desktop and phone app must be upgraded together.
- **Breaking: protocol 9, no compatibility with earlier versions.** Upgrade host, desktop and phone app together; 0.4.0 hosts and apps cannot connect to this version. The server does not need an upgrade.
- **Desktop and terminal hosts no longer ask before admitting a new device**: any device signed in to the same account connects directly. Anyone who can sign in to the account can open a terminal on the host. The `rd-host` command line is unchanged (`--auto-confirm` opts in).

## 0.4.0 (preview, 2026-12-22)

Adds #16②③ and #17 of the 0.3.0 scope and the foreground service of 0.2.0 #9 in [Competitive-Roadmap](docs/Competitive-Roadmap). 0.2.0 and 0.3.0 had no separate installers; their content ships for the first time in this version. Acceptance conclusions in [QC-0.4.0](docs/QC-0.4.0.md). Protocol version unchanged (7).

### Added

- **Stay connected in the background (Android foreground service)**: a persistent notification is shown while connected to a host; the connection survives backgrounding the app, locking the screen and swiping it from recents, and "session is waiting for you" still alerts; the notification offers "Stop background connection". Nothing is received if the system kills the process or you force stop it.
- **Android app icon**: replaces the default Flutter icon with the same `>_` as the desktop host (including adaptive icon, monochrome themed icon, small notification icon).
- **Relay public key display**: the "Account and devices" page shows the relay public key and whether it matches the pinned value.
- **Relay ciphertext verification**: `scripts/verify-relay-ciphertext.sh` starts a real relay, host and client with one command and proves the data frames the relay receives contain no plaintext.
- **Self-hosting timer**: `scripts/measure-selfhost.sh --deploy-to <ssh_alias>` times the three README steps. It deploys to that server; the 3 runs on a clean VPS have not been done.

### Fixed

- While waiting for the computer to confirm a first connection the phone showed nothing, and tapping again started another connection.
- After reconnect or re-attach, a whole screen of blank lines appeared above the scrollback.
- `install.ps1` failed to parse under Windows PowerShell 5.1 because of encoding.
- The Android release package contained `armeabi-v7a` and `x86_64` plugin libraries, so 32-bit and x86_64 devices could install it but not open it; it now contains only `arm64-v8a` and those devices are refused at install.

### Changed

- Workspace and app version `0.4.0` (app `0.4.0+3`).
- Phone shortcut bar reordered: `Esc` `Tab` arrows `Enter` `PgUp` `PgDn` first, `Ctrl` `^C` `^D` and character keys after.
- Upgraded desktop GUI dependencies to fix vulnerabilities reported by Dependabot.

## 0.3.0 (in development, 2026-12-22)

Against the 0.3.0 scope of [Competitive-Roadmap](docs/Competitive-Roadmap).

### Added

- **App takeover UI (M4)**: the session page gained an "AI tools in other terminals on this computer" entry listing running claude / codex / codebuddy / agy that can be taken over; tapping shows a confirmation dialog (tool, directory, session ID, status, the original process will be ended, busy hint); on confirm it sends `TakeoverChecked`, the host ends the original process, resumes it in a PTY and attaches, and the app enters the terminal page. Processes without a session ID (such as agy) cannot be taken over and are marked in the list.
- **Device private key in Android Keystore-backed secure storage**: keys generated on new installs go straight into secure storage (only counted after reading back and comparing), the old plaintext `device.key` is deleted after successful migration; a read failure reports an error and does not switch to a new identity. Splash, sign-in, home and account pages fetch the key before connecting. Not verified on a device. Threat model in [E2E-Threat-Model](docs/E2E-Threat-Model.md).

## 0.2.0 (in development, 2026-12-21)

Against the 0.2.0 scope of [Competitive-Roadmap](docs/Competitive-Roadmap).

### Added

- **Compose bar**: a native text box on the terminal page (multiline, input method, voice dictation); sending writes the whole text at once (wrapped in bracketed paste) followed by Enter; the existing shortcut bar is kept as is.
- **Check for new version**: app and host UI gained "Check for new version", reading the latest GitHub Release tag, only informing, never installing. The request exposes your IP to GitHub, stated in the prompt.
- **Local notifications (push step 0)**: the host gained a resident detector polling `status` in claude's `~/.claude/sessions/<pid>.json` for busy→idle; protocol raised to 7 with `HostMsg::SessionWaiting` pushed to all online app connections; the app shows a local notification (flutter_local_notifications) and opens on tap. Processes in the host's own sessions carry the session number, and no notification is shown while the app is in front watching that session; processes in external terminals have no session number and notify as usual. codebuddy/codex/agy have no reliable status field and use generic heuristics or are deferred.
- **Scrollback retrieval**: the host `Session` accumulates PTY output into a scrollback buffer (2 MiB limit) and sends it to the phone before Snapshot on attach; the phone's xterm clears old local content, renders the history into its scroll buffer, then the snapshot resets the current screen, so the user can scroll up to output produced while disconnected; the desktop remote view does not use it and discards it. vt100 0.18 scrollback exposes only line counts, not content, so we keep our own.
- **Host confirms joining**: when a new device first connects, the host does not admit it immediately but shows "device X asks to join" in the UI and admits only after you allow; refusing or 60 s timeout rejects. Reconnects of the same device while waiting share one request. The desktop UI shows a dialog (the host panel expands if collapsed), the TUI pops a dialog (y allow, n / Esc refuse); command-line `rd-host` prints the request in the terminal, unattended hosts (such as RK3588) start with `--auto-confirm` to admit automatically (off by default). Confirmed device fingerprints are stored in `host.key.confirmed` in the key directory (one per line) so restarts do not ask again; delete the file to make every device confirm again.

## 0.1.1 (preview, 2026-12-21)

Revisions against the 0.1.1 scope of [Competitive-Roadmap](docs/Competitive-Roadmap) and the review comments of [Code-Review-0.1.1](docs/Code-Review-0.1.1).

### Changed

- **Android installs only on arm64**: `build.gradle.kts` sets `abiFilters` to arm64-v8a only. The Rust native library was built only for arm64; other ABIs now get a clear "not supported" instead of crashing after install; the download page says "arm64 devices only".
- **Project list returns first**: `ListProjects` immediately returns a skeleton (IDs and names only), git information (branch, dirty, last commit) is filled in the background and a complete list is pushed. `git status` on 210 repositories takes over ten seconds and the first screen no longer waits. The scan runs on the blocking pool without occupying async workers; skeleton and complete list share one scan; each connection keeps one completion task, a new request cancels the old one and connection end cancels it.
- **The app does not flash empty on the skeleton**: when the two-phase project list arrives the app merges old and new values; empty git fields in the skeleton do not mean "clean" and do not overwrite shown branches and change marks.
- **Version mismatch error direction fixed**: on the host's `expected Hello with version 4..=6` the client compares `PROTO_VERSION` with both ends of the range: above the upper bound reports "host too old" (most common: new app, old host), below the lower bound "please upgrade the app", instead of always misleadingly "host version too old".
- **Comparison table correction**: the push cell of Claude's official Remote Control changed from "—" to "yes (push on task completion or when a decision is needed)", source: the Mobile push notifications section of its official docs.
- Workspace and app version unified as `0.1.1` (app `0.1.1+2`).

## 0.1.0 (preview, 2026-12-21)

First open-source preview: a phone operates CLI AI coding sessions on a computer through a self-hosted relay, end-to-end encrypted.

### Added

- **Relay server `rd-server`**: Noise end-to-end encryption, the server only forwards ciphertext; email code registration and sign-in (Resend), account routing, rate limits and circuit breaking, account disable and self-service deletion, audit, daily backup; operations console (token auth, lockout on failures), deployable to a shared server with existing nginx.
- **Host**: command line `rd-host`, desktop UI `rd-host-ui` (macOS, Windows, Linux), terminal UI `rd-host-tui`; join accounts with an 8-digit device code, no public keys or tokens on the host; sessions persist in a PTY with full screen restore on reconnect; detects and starts claude / codex / codebuddy / agy.
- **Session takeover**: discover claude and other sessions already running on the computer and take them over (scope in known limits).
- **Projects and files**: open directories and switch between projects, file tree, Git status and diff, Markdown preview and editing (with conflict handling), paths in terminal output jump to source line and column.
- **Desktop workbench**: multiple project tabs, editor undo/redo, file create/rename/delete, quick open, AI quota status bar.
- **Android app** (Flutter + Rust core): email sign-in, my hosts, sessions, terminal, projects and changes, Markdown reading and editing; "Open source licenses" entry on the account page.
- **Shared terminal across devices**: the host window is authoritative, size adapts when a phone or other end connects or leaves.
- **Packaging**: macOS `.app`, Linux `.deb`, Windows zip and Inno Setup installer; Android release with production signing (build fails without a keystore, no fallback to debug signing).
- **Release and collaboration**: CI (format, clippy, tests, dependency audit, Flutter analyze and tests); manual candidate builds; `CONTRIBUTING`, `CODE_OF_CONDUCT`, issue/PR templates, `SECURITY.md`.

### Changed

- Sign-in keeps email only; phone numbers and SMS removed (code kept, unreachable; existing phone account data kept but cannot sign in).
- License: MIT OR Apache-2.0.
- Workspace and app version `0.1.0` (app `0.1.0+1`).
- `postcard` default features off, removing the unused `heapless` dependency path; yanked `serde`, `ecdsa`, `owned_ttf_parser` upgraded to patch releases of the same level. Wire format unchanged.

### Fixed

- After the host restored an old shared size, a remote terminal stayed at the wrong line count without healing (reproducible on Linux).
- Old-size overwrite and synchronization races in shared terminals.
- With multiple projects on a remote host the first connection did not show the only running session; after reconnecting a remote tab files spun forever.
- The operations console logged out on page refresh.
- A batch of cross-platform test fixtures and flaky tests (PTY readiness, full-screen pagers, Windows paths and file names).

### Known limits

- Installers have not had full real-device acceptance and have no code signing or notarization (macOS ad-hoc only, Windows no Authenticode), so they trigger system warnings; Android is a directly distributed APK, not a Google Play release.
- Installers embed the maintainer's preview relay `b517.com` (open registration, no availability promise); to use your own relay, build the packages yourself.
- Phone verification on devices is incomplete: Markdown editing, landscape, conflict dialog unverified; Linux host UI display, Windows ConPTY and tray quit await real machines.
- Session takeover supports only claude; cross-user isolation and a full takeover of real claude unverified.
- Open registration has no image captcha; when the daily email cap (default 100) is exhausted nobody receives codes and the operator must adjust the policy in the console.
- Protocol is at version 6 with no compatibility promise.
- Dependency audit has 9 upstream warnings, handling recorded in `docs/Dependency-Advisories.md`.
