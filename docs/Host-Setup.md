# Host setup (rd-host)

> 2026-12-19: Linux/Windows code paths and packaging scripts were brought up to the macOS baseline (one `rustdev-host` deb for Linux; a Windows zip with GUI/TUI/CLI and `install.ps1`); real-device acceptance steps are in [Remote verification](Remote-Verification). Until verified on real machines, the related status is still pending acceptance.

rd-host stays running on the machine that runs the CLI tools (macOS or Ubuntu). It connects to the server **outbound only** and listens on no port.

## 0. Get the binaries

| Target | Artifacts | Build |
|---|---|---|
| Ubuntu 24.04 aarch64 (RK3588) | `dist/aarch64-linux/`: `rd-host`, `rd-cli`, `rd-host-tui` (terminal UI, §3.3), `rd-host-ui`, the arm64 deb and `RustDev-Host-linux-aarch64.tar.gz` | `./scripts/build-linux-arm64.sh` (needs Docker; builds in an Ubuntu 24.04 arm64 container so glibc matches the target; server address and keys as for the other packages, from `RD_SERVER` / `RD_PIN` / `RD_UPDATE_KEY` or `server.yaml`) |
| macOS aarch64 | `dist/aarch64-darwin/`: `rd-host`, `rd-cli`, `rd-host-ui`, `RustDev Host.app`, `RustDev-Host-macos-arm64.zip` | `./scripts/package-macos-app.sh` (build and package, §3.1); command-line programs only: `PATH=$HOME/.cargo/bin:$PATH cargo build --release -p rd-host -p rd-cli` |
| VPS x86_64 (server) | `dist/x86_64-linux/rd-server` | `./scripts/build-server-vps.sh` (amd64 build in Docker with glibc matching the VPS; **do not compile on the VPS**). Deployment in [VPS deployment](Deployment) §9 |

`dist/` is not in git. Each directory has `SHA256SUMS`; after copying to the target check with `shasum -a 256 -c SHA256SUMS` (`sha256sum -c` on Linux).

Copy `rd-host` to the target (for example `scp dist/aarch64-linux/rd-host <machine>:~/.local/bin/`) and set it up as a service per §4.

## 1. Flags

| Flag | Meaning | Default |
|---|---|---|
| `--server URL` | Server address, such as `wss://<domain>/rustdev/ws` (required) | — |
| `--key FILE` | Local key, generated if absent (mode 0600). A different key is a different host | Linux/macOS `~/.config/rustdev/host.key` (honors `XDG_CONFIG_HOME`), Windows `%APPDATA%\RustDev\host.key`; independent of the working directory. The old default `./host.key` is copied over if the default location has none |
| `--pin HEX` | Pin the server public key; refuse to connect on mismatch | No pin (**always set it**) |
| `--project DIR` | Project directory opened explicitly on the host (desktop/TUI sidebar), repeatable; need not be a git repository | None |
| `--root DIR` | Root directory under which the phone auto-discovers git projects (scanned to depth 3), repeatable | User home (`$HOME`) |
| `--no-root` | Disable home/`--root` discovery, exposing only `--project` directories; cannot be combined with `--root` | Off |
| `--tools FILE` | Tool registry (toml) adding to or overriding built-ins | Built-in `shell`, plus `claude` and `codex` if on PATH |
| `--device-name NAME` | Name shown on the phone when joining the account | Host name |

The host admits only devices the server claims belong to "the same account as this machine". If not yet joined, it requests a device code after connecting and prints it (§3). There is no other way in.

Removed flags: `--pair`, `--allow`, `--allow-any`, `--devices` now error with an explanation (the old public-key pairing was removed on 2026-12-07). `--trust-accounts` is still accepted and only says it can be dropped, since it is the default.

It prints: `host public key`, available tools, explicitly opened project directories (`--project`) and discovery roots (`--root`). The phone sees the union of both, regardless of what is opened in the host sidebar.

Subcommand:

| Command | Effect |
|---|---|
| `rd-host login --server URL [--key FILE] [--pin HEX] [--name NAME]` | Join an account manually: request a device code and wait to be claimed. **Use only when the service is not running**, otherwise the two kick each other off (one key keeps one server connection) |

Protocol versions: host and clients must run the same protocol version (currently 9, see [Design](Design) §4.7). Upgrade them together; a mismatch gets a version error.

## 2. Tool registry

Only registered programs can be started; clients cannot submit arbitrary command lines.

```toml
# tools.toml
[tools.claude]
program = "claude"

[tools.codex]
program = "codex"
args = []
env = { SOME_VAR = "value" }

[tools.agy]            # codebuddy, agy and so on: use their local command names
program = "agy"
```

Tool names are limited to `[A-Za-z0-9_-]`, 1–64 characters. An entry with the same name replaces a built-in entirely.

Built-ins on Windows (**not verified on real devices**, see [Windows host](Windows-Host)):

| Name | Program started |
|---|---|
| `powershell` | Prefers `pwsh`, then `powershell.exe`, with `-NoLogo`, without `-ExecutionPolicy Bypass` |
| `cmd` | `%ComSpec%` |
| `shell` | Whichever of the two above is preferred |
| `claude`, `codex` | Full path found through `PATH` and `PATHEXT`; `.cmd` and `.bat` shims run through `cmd.exe /d /c` |

On Windows the UI config directory is `%APPDATA%\RustDev`; the "home directory" is `HOME`, falling back to `USERPROFILE`.

## 3. Join an account (recommended)

### 3.1 Desktop UI `rd-host-ui` (machines with a display)

| Step | Action |
|---|---|
| 1 | macOS: double-click `RustDev Host.app` (or drag it into Applications); other systems run `rd-host-ui`. The window starts the host automatically (can be disabled in settings) |
| 2 | The window shows a large 8-digit device code with a countdown, replaced when expired; you can also click "Get a new code" or "Copy" |
| 3 | In the signed-in app use "Add host" and enter the 8 digits; the window changes to "Joined account xxx" with "Sign out" |

The window is laid out like VS Code: the top bar shows the current project name, connection status and device code (when not joined); the "Host" button opens a status and settings window (connected devices, recent activity; device name, discovery roots, server address and fingerprint, applied after "Save and restart"; sidebar projects are opened, switched and closed in the sidebar itself).

| Column | Content |
|---|---|
| Far left: activity bar | Explorer and Source Control icons, the latter with a change-count badge (in narrow windows where the sidebar fills the window there is no activity bar, and a text switch at the top of the sidebar replaces it) |
| Left: Explorer / Source Control | Title row (refresh at right) and **list of open projects** (+ at top to open a folder, click to switch, hover ✕ to close; unsaved projects have a dot; open/close syncs to the host immediately, and the phone additionally sees git projects under discovery roots). **Explorer**: a file tree with fully clickable rows, folding arrows and indent guides, M/A/U/D status letters and colors, a dot on folders with changes. **Source Control**: commit message box and "Commit / Push…" buttons at top, collapsible "Staged changes" and "Changes" below; each row shows file name, gray directory and status letter, with + / − buttons on hover and "Stage all / Unstage all" on group headers |
| Middle: view | Tabs (active one has a blue top line, unsaved show a dot, close button on hover), breadcrumbs (edit / save / stop editing at right), open files (with line numbers; over 1 MB shows only the first part and **cannot be edited**) and diffs (colored added/removed lines). **Syntax highlighting** covers over a hundred languages including Rust, Python, Java, Go, JavaScript/TypeScript, Dart, Kotlin, Swift, C/C++, Shell, TOML/YAML/JSON, Markdown, HTML/CSS, SQL, Dockerfile, Makefile (diff lines too); computed in the background with plain text until done; only the first 6000 lines, lines over 2000 bytes not colored. The desktop UI uses true color per light/dark theme; the TUI uses 16 colors (works on 8-color terminals). Click a file in Source Control for its diff, untracked files show content; changed files (for example while the AI writes) refresh within 1 second |
| Right: terminal | Choose an AI tool (claude, codex, agy, codebuddy, whichever is on PATH, and shell last) → "New session" in the current project; the session list shows whether it runs and how many phones are attached. **"AI tools in other terminals on this computer"** lists claude, codex, codebuddy, agy already running elsewhere (excluding those inside the host's own sessions): codebuddy and claude can be matched to a session with certainty, codex is guessed by directory and start time, agy has no reliable mapping and is listed only. "Take over…" first explains the risks (original process busy, state unknown, session guessed); after confirmation it ends the process in that terminal and continues the same conversation here with `resume` (conversation only, not screen or in-flight tool calls; original launch flags are not carried over). `rd-host external` prints the same list. **Sessions live in the host, so the phone app's session list sees them too, and both ends attach to the same session and type at once** |

**Edit, commit, push** (desktop and TUI only; the phone has **none** of these write operations and remains read-only apart from saving Markdown):

| Operation | Rules |
|---|---|
| Edit | "Edit" in the view column (`e` in the TUI), save with Ctrl/Cmd+S (Ctrl-S in the TUI). Only fully loaded UTF-8 text files can be edited, not binaries, files over 1 MB, non-UTF-8, or sensitive files such as `.env`/keys. **Highlighting works while editing**: it recomputes in the background about 150 ms after you stop typing; meanwhile unchanged lines and the parts of the changed line around the edit keep their colors, so typing does not flash plain. Buffers over 300 KB (desktop) or 6000 lines are not colored. Saving is an atomic replace keeping permissions and CRLF. If the file changes on disk during editing (for example the AI is writing), the UI warns and saving reports a conflict: "Overwrite" or "Discard my changes and reload"; nothing is overwritten silently. With unsaved changes, closing a tab, switching project or quitting asks first |
| Stage / unstage | A + / − button per file (space in TUI), or "Stage all / Unstage all"; renames and deletions handled together; works in repositories with no commits |
| Commit | Enter a message and "Commit" (`c` in TUI); commits staged content only; author from local git config (git's error is shown if unset); **repository hooks such as pre-commit run**, no `--no-verify`, and their output is shown as is on failure |
| Push | "Push…" (`P` in TUI) first shows a confirmation: branch → remote/remote branch, remote URL (embedded credentials removed), commits to be pushed; pushes only after confirmation. **Never force pushes** (non-fast-forward is rejected by git and the reason shown); pushes the branch shown at confirmation and refuses if you switched branches meanwhile; sets the upstream if missing; detached HEAD, no remote and nothing to push each give a clear message |
| Authentication | Only existing SSH keys and credential helpers; no keyboard prompts for user name, password or ssh passphrase (`GIT_TERMINAL_PROMPT=0`, ssh in `BatchMode`; left alone if `core.sshCommand` or `GIT_SSH_COMMAND` is set). On authentication failure read git's error and set up passwordless push in a terminal first |
| Risk | Commit and stage run the repository's hooks and filters, so use them only on repositories you trust; these operations exist only in the local UI and do not go through the phone protocol |

**Bottom status bar** (blue when connected to the server, gray otherwise): left shows branch, change count and running git operation; right shows the current file's language, encoding, line ending (LF / CRLF) and line count, and "Editing / ● Unsaved" while editing.

Adaptive window layout (rules shared with the TUI in §3.3):

| Window width | Layout |
|---|---|
| ≥ 1100 | Files \| View \| Terminal, three columns with draggable separators; left column at most 35% of the window (560 points max), right at most 55%, so the middle always has room |
| 720 – 1100 | Two adjacent columns (Files \| View when focus is on Files, otherwise View \| Terminal), with a column switcher in the top bar |
| < 720 | One column at a time, switched from the top bar; minimum window 320 × 360 |

A collapsed terminal column no longer resizes the session; when shown it adapts to the column size. The local window is authoritative: on window resize or when a phone connects or leaves, the host adapts the session back to the window size automatically, without dragging the right column; a size the phone sets while connected (keyboard popup, rotation) is not taken back by ordinary redraws. To take it back immediately use "Fit to this window" in the session's context menu.

| Item | Notes |
|---|---|
| Config location | macOS `~/Library/Application Support/RustDev/`, Linux `~/.config/rustdev/` (`RD_HOST_DIR` overrides): `host.toml` (settings), `host.key` (identity); `host.devices` from old versions is no longer read and can be deleted |
| Closing the window | Stops the host and ends sessions, after confirmation if devices are connected or sessions running. For an always-on host use the command-line service in §3.2 |
| Chinese text | Uses a system Chinese font; falls back to English if none |
| `claude`, `codex` not found | Programs started from Finder get a minimal PATH, so at start the app asks the login shell (`$SHELL -l -i`, up to 5 s) for the full PATH; the "Available tools" line shows what was registered. Tools installed where the shell config does not set PATH are still missed; confirm in settings or add to PATH in the shell config |
| Packaging | `scripts/package-macos-app.sh` produces `dist/aarch64-darwin/RustDev Host.app` and a zip (server address and fingerprint compiled in from `server.domain` and `server.pin` in `server.yaml`). Currently ad-hoc signed, not notarized; verify download and first launch on a clean Mac |
| Using with the command line | One key keeps one server connection, so do not run the UI and `rd-host` on the same config directory at the same time |
| Host removed on the phone | The UI checks with the server every 30 s and gets a new device code automatically |

### 3.2 Command line `rd-host` (headless servers, RK3588)

Use this for a resident host without a UI; to browse files and changes and work with the AI over SSH use `rd-host-tui` in §3.3.

| Step | Action |
|---|---|
| 1 | Start rd-host (optionally `--device-name`); run as a service per §4 |
| 2 | Find `设备码：1234 5678` (device code) in the log (`journalctl --user -u rustdev-host` or the terminal); valid 10 minutes, renewed automatically |
| 3 | In the signed-in app "Add host" and enter the code; the log shows the machine has joined |

Note: **one key keeps one connection to the server**, a new one replaces the old. So do not run `rd-host login` while the service runs (they kick each other off); service mode already requests a device code. `rd-host login` is only for joining manually when the service is not running.
What is trusted is the server's account claim, so the log records the fingerprint of every admitted device: `device … (fingerprint …) admitted as a member of this host's account`.

### 3.3 Terminal UI `rd-host-tui` (Linux / macOS terminal, SSH)

The same three columns as the desktop UI, using the same `host.toml` and `host.key` (so, as with the desktop UI and `rd-host`, only one of them per configuration may be connected at a time).

| Item | Notes |
|---|---|
| Start | `rd-host-tui --server wss://<domain>/rustdev/ws [--pin HEX]`; flags apply to this run only and are not written to `host.toml`; `--no-mouse` disables the mouse; `--help` shows the config location |
| Device code | Shown in the top bar when not joined; `s` opens host status (account, code, connected devices, available tools) |
| Adaptive | ≥ 150 columns: three columns; 90 – 149: two adjacent with a `1 Files  2 View  3 Terminal` switcher; < 90: one at a time. Resizes (including over SSH) re-layout immediately; very short terminals drop the footer then the top bar; never crashes however small |
| Language | Chinese when the terminal language is Chinese and UTF-8; the Linux text console (`TERM=linux`) cannot show Chinese and is always English |

Keys (`?` any time):

| Focus | Keys |
|---|---|
| Terminal (with a session) | All keys go to the AI tool. **Prefix Ctrl-]** (the same as the `rd-host attach` detach key), then a command key; press twice to send a real Ctrl-] |
| Command keys (after the prefix; not needed when focus is on files or view) | `1` `2` `3` switch to files / view / terminal, `Tab` `Shift-Tab` cycle; `E` AI tools running in other terminals (list → `Enter` → `y` to take over); `t` new session with the selected tool in the current project; `o` change tool; `n` `N` switch sessions; `x` end current session; `g` files / source control; `p` project management (`↑↓` select, `Enter` switch, `a` browse and open a directory, `t` type a path, `d` close project; with unsaved changes `s` save and close / `y` discard and close / `Esc` cancel); `r` refresh; `s` status; `q` quit (confirms if devices are connected or sessions running) |
| Files column | `↑↓` select, `Enter` open file or expand directory, `←` collapse; in source control `Enter` shows the diff |
| View column | `↑↓` `PgUp` `PgDn` scroll, `←→` horizontal, `[` `]` switch tabs, `w` close tab, `e` edit; while editing: arrows, `Home` `End` `PgUp` `PgDn`, `Ctrl-S` save, `Esc` leave (confirms with unsaved changes); only the Ctrl-] prefix acts while editing, so typing `q`, `1` and so on is safe |
| Source control (`g` in files column) | `space` stage / unstage, `a` stage all, `u` unstage all, `c` commit (`Enter` commits, `Alt-Enter` newline), `P` push (shows content first, `y` pushes), `Enter` diff; git's raw output pops up on failure or after push |
| Mouse | Click to switch columns, wheel scrolls (scrollback in the terminal column); hold Shift and drag for the terminal's own selection |


## 4. Run as a service

### 4.1 Ubuntu (including RK3588 / aarch64)

Use a **user-level** systemd service so it runs as you and can reach your projects and signed-in CLIs.

```ini
# ~/.config/systemd/user/rustdev-host.service
[Unit]
Description=RustDev host
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=%h/.local/bin/rd-host \
  --server wss://<domain>/rustdev/ws \
  --pin <server-public-key> \
  --key %h/.config/rustdev/host.key \
  --root %h/code \
  --project %h/code \
  --tools %h/.config/rustdev/tools.toml
# user services get a minimal PATH and will not find claude, codex etc.; list their directories explicitly
Environment=PATH=%h/.local/bin:%h/.npm-global/bin:/usr/local/bin:/usr/bin:/bin
Restart=on-failure
RestartSec=3

[Install]
WantedBy=default.target
```

```bash
mkdir -p ~/.config/rustdev ~/.local/bin ~/.config/systemd/user
install -m 755 rd-host ~/.local/bin/rd-host
systemctl --user daemon-reload
systemctl --user enable --now rustdev-host
sudo loginctl enable-linger "$USER"        # keep running when logged out (needed for start at boot)
journalctl --user -u rustdev-host -f       # logs and device code
```

### 4.2 macOS

```xml
<!-- ~/Library/LaunchAgents/dev.rustdev.host.plist -->
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>dev.rustdev.host</string>
  <key>ProgramArguments</key><array>
    <string>/usr/local/bin/rd-host</string>
    <string>--server</string><string>wss://&lt;domain&gt;/rustdev/ws</string>
    <string>--pin</string><string>&lt;server-public-key&gt;</string>
    <string>--key</string><string>/Users/&lt;you&gt;/.config/rustdev/host.key</string>
    <string>--root</string><string>/Users/&lt;you&gt;/code</string>
    <string>--project</string><string>/Users/&lt;you&gt;/code</string>
  </array>
  <!-- launchd's PATH is only /usr/bin:/bin etc.; list the directories of claude and codex explicitly -->
  <key>EnvironmentVariables</key><dict>
    <key>PATH</key><string>/Users/&lt;you&gt;/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin</string>
  </dict>
  <key>KeepAlive</key><true/>
  <key>RunAtLoad</key><true/>
  <key>StandardOutPath</key><string>/tmp/rustdev-host.log</string>
  <key>StandardErrorPath</key><string>/tmp/rustdev-host.log</string>
</dict></plist>
```

```bash
launchctl load ~/Library/LaunchAgents/dev.rustdev.host.plist
tail -f /tmp/rustdev-host.log          # logs and device code
```

**Sleep**: closing the lid or system sleep disconnects the host and suspends sessions. For always-on use, stay on power and disable automatic sleep (`caffeinate` or system settings).

## 4.3 Share sessions between the local terminal and the phone

A running host opens a local channel at `~/.rustdev/host.sock` (directory 0700, socket 0600, same system user only). Sessions started through it appear directly in the phone's session list, and you can switch between both at any time. Design and limits in [Session takeover](Session-Takeover).

| Command | Effect |
|---|---|
| `rd-host run claude [--cwd DIR]` | Start in the current directory (or `--cwd`) and attach; `claude`, `codex`, `shell` etc. must be in the [tool registry](#2-tool-registry) |
| `rd-host ls` | List sessions and attach counts |
| `rd-host attach <id>` | Attach to an existing session (including ones created on the phone) |
| `Ctrl-]` then `d` | Detach the local terminal; the session keeps running |

| Note | Details |
|---|---|
| The host must be running | Otherwise the command errors, never silently starting the tool directly; when the host exits, sessions started through it end |
| Only for sessions started afterwards | A CLI already running in Terminal cannot be attached directly, see [Session takeover](Session-Takeover) §4 |
| Handy alias | `alias claude='rd-host run claude'`: type `claude` as usual and it is visible on the phone too |
| macOS and Linux only | No local channel on Windows yet |

## 5. Things to know

| Item | Notes |
|---|---|
| Sessions live as long as the process | Sessions live in the host process. **Restarting the host ends all of them**; only reconnects between app and server preserve sessions |
| Devices in one account have equal rights | All can open terminals and read project files. Remove a lost device in the app at once (§6) |
| Visible projects | Two sets: ① **explicitly opened** (desktop sidebar "+ Open folder…" or `--project DIR`, git not required, saved in `host.toml`, shown and switched in the desktop/TUI sidebar); ② **auto-discovered for the phone** (home directory toggle or added directories in settings, or `--root DIR`; by default git repositories up to 3 levels under home, skipping hidden directories, `Library`, `node_modules` and so on). The phone's `ListProjects` returns the union, so it can start any discovered git project regardless of the host's open list. Sensitive files such as `.env`, keys and `.git` stay unreadable; a shell in a session can access the whole machine anyway, so these lists only limit project browsing and remote directory operations |
| Upgrading | Replace the binary and restart; devices reconnect automatically but **sessions are lost** |
| UI or command line, not both | Only one per configuration (same `host.key`) may be connected; closing the UI window stops the host, use the service for always-on |
| Device code limits | 8 digits, valid 10 minutes; 5 wrong entries on the phone cool that account down for 10 minutes, and 20 from one IP also cool down ([Accounts](Accounts) §5.3). During cooldown even the right code is refused |

## 6. Manage devices

Devices are managed by the account; the host keeps no device list:

| To do | How |
|---|---|
| Remove a phone (lost or unused) | Remove it under "Account and devices" on another signed-in device, or ask the operator to remove it in the console. Takes effect immediately and drops existing connections |
| Sign this host out | "Sign out" in the host window (the command-line version has none; remove the host from the phone app) |
| See connected devices | "Connected devices" in the host window (with fingerprints), or `admitted as a member of this host's account` in the log |

## 7. Troubleshooting

| Symptom | Cause and fix |
|---|---|
| App reports `not allowed` | Phone and host are not in the same account: the phone signed in elsewhere, or the host has not joined (check window or log for a device code and enter it under "Add host") |
| App reports `peer offline` | The host is not connected to the server. Check the host log and confirm `--server` and `--pin` |
| Host log `server key does not match pinned key` | `--pin` differs from the server key; see [VPS deployment](Deployment) §8.5 |
| claude / codex missing from tools | Not on the service's PATH. Add them to `Environment=PATH=` per §4, or use absolute paths in `tools.toml` |
| Project list empty | Nothing to show: enable the home directory / add discovery directories in settings (or `--root DIR`), or open a project in the desktop sidebar (`--project DIR`) |
| Phone says the code is invalid or try later | Expired (10 minutes, renewed automatically), already used, or cooldown (§5). Wait, or click "Get a new code" |
| UI stays "offline" | Read the error in the window: wrong address or fingerprint (Settings → Advanced) or no network; the host retries with exponential backoff (1 s up to 30 s) |
| No claude, codex, agy, codebuddy under "Available tools" | See the "`claude`, `codex` not found" row in §3.1; each of the four on PATH is registered |
| UI still says joined after the phone removed the host | Within 30 s it becomes "not joined" with a new code |
| After restart the host must join again and an old offline host appears on the phone | The key file changed, so it is a new host: check whether the path and fingerprint on the `host key:` start line stay the same; common causes are a relative `--key` path (without `--key` the new version uses a fixed default), a changed `RD_HOST_DIR`, or a wiped config directory. Remove the old offline entry under "Account and devices" |
