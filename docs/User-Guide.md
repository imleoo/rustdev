# User guide

There are three parts: the **server** (public relay, deployed), **rd-host** (runs on your development machine) and the **app** (phone or tablet).

```
Phone app ──wss──▶ rd-server on a VPS ◀──outbound── rd-host on your dev machine ──▶ claude / codex / shell
          └──────── end-to-end encrypted; the server cannot see content ────────┘
```

## 0. Packages

| Component | File | Notes |
|---|---|---|
| App | `dist/android/rustdev-arm64.apk` | arm64 only; signed with the debug key, for your own sideloading; `adb install -r`, or copy to the phone and install |
| host | Windows: `dist/x86_64-windows/RustDev-Host-setup.exe` (installer, no admin rights) or `rd-host-windows-x86_64.zip` (unzip and run `install.ps1`, or use directly) | Building setup.exe needs Inno Setup 6; binaries are unsigned, so SmartScreen may warn |
| host | macOS: `dist/aarch64-darwin/RustDev Host.app` (with UI), `rd-host` (command line); Ubuntu / RK3588: `dist/aarch64-linux/rd-host` | See [Host setup](Host-Setup) §0 and §3 |
| server | `dist/x86_64-linux/rd-server` | Deployed on a VPS, see [VPS deployment](Deployment) |

`SHA256SUMS` in each directory is for verification; see `scripts/` to rebuild. `dist/` is not in git.

## 1. First use (about 5 minutes)

| # | Where | Action |
|---|---|---|
| 1 | Phone | Install the app and sign in with a code sent to your **email**; the first sign-in creates the account |
| 2 | Dev machine | On a computer with a display, open `RustDev Host.app` (macOS, double-click) or run `rd-host-ui`; the window shows an 8-digit **device code**. On a headless server run `rd-host`; the code is printed in the log (see [Host setup](Host-Setup) §3). It is valid for 10 minutes and is replaced automatically when it expires |
| 3 | Phone | On "My hosts", tap "Add host" at the bottom right and enter the code (numeric keypad, grouped in fours). After a few seconds the host appears as "online" |
| 4 | Phone | Tap the host to open its sessions; tap the folder icon at the top right for projects; tap "New session" at the bottom right to choose a tool |

Adding more phones or hosts to the same account never requires handling public keys or tokens.

## 2. Daily use

| To do this | Action |
|---|---|
| Start an AI coding session | Projects page → pick a project → "Start here" → choose claude / codex and so on |
| Browse project files | Tap the folder at the top right of the terminal, or the "Files" tab on the project page. Tap folders to drill down and files to open them; the terminal stays connected when you go back |
| Jump from the terminal to source | Tap a file path in the output, such as `src/main.rs`, `src/main.rs:42:7` or `README.md#L8`. With a line number it opens read-only source and highlights the line; an ordinary Markdown link still opens preview and editor |
| Choose a file's project | A terminal opened through "Start here" keeps that project; from the session list, you pick a project the first time you open a file. The "⋮" menu at the top right of the terminal switches the browsed project or changes font size. Switching the browsed project does not change the terminal's working directory |
| Review the AI's changes | Project page → "Changes" tab shows `git status` and a colored diff; pull to refresh |
| Read and edit Markdown | Tap a `.md` file, switch between the "Preview" and "Source" tabs (side by side in landscape), then "Save" at the top right. Only existing `.md` files can be edited, not created or deleted; files over 1 MB or not UTF-8 are read-only. If the file on the host changed after you opened it, saving asks you to "Load new version" or "Overwrite". The preview loads images stored in the same project (relative to the Markdown file); network images and paths outside the project show a placeholder, and links show their address without opening |
| Read a PDF | Phone: tap a `.pdf` file; pinch to zoom, scroll to turn pages. Read-only, up to 32 MB, password-protected files are not supported. Desktop: open a `.pdf` in the file tree and it shows in the system PDF viewer (remote projects up to 32 MB; on Linux this needs WebKitGTK 2.40 or later) |
| View an image | Phone: tap a `.png`, `.jpg`, `.jpeg`, `.gif`, `.webp` or `.bmp` file; pinch to zoom. Read-only, up to 32 MB. SVG is not rendered (opens as source) |
| Upload a picture from the gallery | Phone: open the compose bar, tap the gallery button and pick a picture. It is saved in the host's temporary folder (PNG, at most 3 MB; larger ones are scaled down) and its path is inserted into the compose bar; add your text and send. No host clipboard is needed. Uploads older than 7 days are removed at the next upload |
| Clone a repository | Phone: on the projects page tap the clone button, pick a GitHub repository or enter `owner/name` or an https / ssh address, choose the folder and clone. The list uses the host's `gh` sign-in: if the host is not signed in, run `gh auth login` in a shell session (it gives a code to enter at github.com/login/device). Public repositories can be cloned by address without signing in |
| Paste an image into a session | Phone: open the compose bar and tap the image button. The app reads the image in the phone clipboard, the host puts it into the host clipboard and sends Ctrl+V so the AI CLI's own paste-image feature receives it (the host needs a graphical clipboard; the terminal must be one that supports image paste) |
| Find a file in the system file manager | Desktop, local projects: right-click a file or folder in the tree, then "Open Containing Folder" |
| See Git branches | Desktop, local projects: open Source Control and click "Branches". Current branch is highlighted; arrows show commits ahead of / behind the upstream; hover for the last commit. Viewing only, it does not switch branches |
| Find and replace in a file | Desktop editor: ⌘F (Windows / Linux: Ctrl+F); Enter / Shift+Enter for next / previous, Esc to close. ⌥⌘F (Ctrl+H) opens it with the replace row. "Aa" matches case |
| See host status | The host window (`RustDev Host.app`) shows connection state, the joined account, fingerprints of connected devices and recent activity; you can also "Sign out" or "Get a new code" there |
| Answer a CLI confirmation prompt | Shortcut bar under the terminal: `y`, `n`, `Enter`, `Esc`, arrow keys |
| Ctrl combinations | Tap `Ctrl` (it turns blue), then a letter; `^C` and `^D` have their own buttons |
| Leave but keep the session | Just go back; the session keeps running on the host. Tap it in the session list later and the screen is fully restored |
| Keyboard takes too much screen | The keyboard button at the top right of the terminal hides or shows it |
| Check AI tool usage | The bar at the top of the session list shows each tool's 5-hour and weekly usage; tap it for reset times. The arrow collapses it to one line. Needs a host that speaks protocol 10.5 |
| Keep usage on screen | Phone: on "My hosts", turn the phone to landscape. One dial per model subscription (outer ring: 5-hour window, inner ring: weekly); pick the host at the top right. The screen stays on, so leave it charging. Every other page stays in portrait |
| Copy text from the terminal | Phone: long-press in the terminal, drag to select, then "Copy". To select across screens, tap "All text" (or "⋮" → "Select / copy text"). Only loaded history is included; full-screen programs give the current screen only |
| End a session | Tap ✕ in the session list |

Relative paths in the terminal resolve against the session's project directory and do not follow `cd`. Absolute paths and `file:///` links must match a project directory, and only files inside the selected project are read.

## 3. Disconnects and recovery

| Situation | Behavior |
|---|---|
| Network drops or changes | The app's status light turns orange ("Reconnecting"); it reconnects and returns to the session, with the screen restored from a host snapshot |
| Lock screen | Measured while charging: locking and unlocking keeps the connection and session, and you can keep typing. **When not charging, in deep sleep**, the system may cut the connection; it reconnects after unlock. This case is not yet measured |
| Server restart | As above; recovers within seconds to tens of seconds |
| **Host restart** | **Sessions are lost** (the processes end with it); after reconnecting the session list is empty |

### Background alerts (Android)

While connected to a host, a persistent notification is shown, and "a session is waiting for you" pops up when a claude session goes from busy to idle.

| Phone state | Alerts arrive? |
|---|---|
| App in background, screen locked, swiped away from recents | Yes (verified on a OnePlus 9 Pro / Android 14 connected over USB; other models untested) |
| You tapped "Stop background connection" on the notification | Not guaranteed; the system may reclaim the app at any time |
| "Force stop" in system settings, or the process was killed | No |

## 4. Safety notes

| Item | Notes |
|---|---|
| The server never sees plaintext | Terminal and file content is end-to-end encrypted; the server only forwards ciphertext |
| Devices in the account have full power | A phone on the same account can open a terminal on the host, which means it can run any command. To remove devices see [Host setup](Host-Setup) §6 |
| Trust boundary of account mode | The server's account directory decides which devices belong to the same account. The app's "Account and devices" page and the host log both show device fingerprints, so you can compare them |
| Lost phone | Remove it under "Account and devices" on another signed-in device, or ask the operator to remove it in the console; sessions on the host are unaffected |
| Which files can be changed | The phone can write only existing `.md` / `.markdown` files in a project (§2); other files are read-only. A phone on the same account can still open a terminal, and what it does there is not limited by this |
| Which projects are visible | Directories opened explicitly on the host ("Open folder…" in the desktop sidebar, or `--project`), plus git projects discovered automatically under the discovery root (home directory by default, adjustable in host settings). The phone can view and start these regardless of the host's open list. `.env`, keys and `.git` directories are never shown or readable from the phone or a remote desktop; the host's own desktop and terminal UI show everything except `.git` |
| Device code | 8 digits, valid 10 minutes, single use. Do not send screenshots of it: anyone who enters it in time can add your host to their account |

## 5. Troubleshooting

| Symptom | Cause and fix |
|---|---|
| Adding a host says the device code is invalid | A code lasts 10 minutes and works once; the host window replaces expired codes, so enter the latest one. Repeated wrong entries trigger a 10-minute cooldown (5 per account, 20 per IP), during which even the correct code is refused |
| Phone reports a protocol version mismatch (`expected Hello with version 4`) | App and host versions are too far apart; upgrade both to the same version |
| A host stays offline in the phone list | The host is not running or not connected to the server: check the status in the host window. Closing the window stops the host; for an always-on host use the command-line service ([Host setup](Host-Setup) §4) |
| The projects page is empty | The host has neither opened projects nor discoverable git projects: enable the home directory or add discovery directories in host settings, or open a project directory in the sidebar, then refresh |
| claude or codex missing under "New session" | The host cannot find those programs; the "Available tools" line in the window shows what was registered. See [Host setup](Host-Setup) §7 |
| Saving Markdown reports "conflict" | The file changed after you opened it; choose "Load new version" (discards your edit) or "Overwrite" |
| Keep the screen on while charging | Phone system settings → Developer options → "Stay awake". This is a phone setting the app cannot change |
