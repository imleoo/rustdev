# Windows development guide

Compile, run and verify `rd-host` and `rd-host-ui` on a Windows machine. Design and risks are in [Windows host](Windows-Host); this page only covers how to get going.

Current state: stage 1 code is ready (`cargo check --target x86_64-pc-windows-msvc` passes on a Mac) and has **never run on Windows**. You are the first to run it, expect problems, and record them per §6.

## 1. Environment

| Item | Requirement | Notes |
|---|---|---|
| OS | Windows 10 1809+ or Windows 11 | ConPTY available from 1809 |
| Git | Any recent version | Clone the repository |
| Rust | Installed with rustup, target `x86_64-pc-windows-msvc` | `rust-toolchain.toml` pins 1.95; rustup downloads it automatically in the directory |
| Compiler | Visual Studio 2022 Build Tools with "Desktop development with C++" (MSVC and Windows SDK) | Needed for `ring`'s C code and the linker; no NASM or Perl needed (`ring` from crates.io ships pregenerated assembly) |
| PowerShell 7 (optional) | `winget install Microsoft.PowerShell` | If installed, the `powershell` tool prefers `pwsh`, else the system `powershell.exe` |
| `claude`, `codex`, `codebuddy`, `agy` (for acceptance) | Install the official way | Acceptance #4 needs at least one; only those found appear in the tool list. `agy` (Antigravity CLI) installs to `%LOCALAPPDATA%\agy\bin`, and the host still finds it when PATH has not taken effect right after installation |

Self check (PowerShell):

```powershell
git --version
rustup show          # should show stable-x86_64-pc-windows-msvc and 1.95
cargo --version
where.exe link       # MSVC link.exe should be found in "x64 Native Tools Command Prompt"
```

## 2. Get and build

```powershell
git clone https://github.com/imleoo/rustdev.git
cd rustdev
cargo build --release -p rd-host -p rd-host-ui
```

Artifacts in `target\release\`: `rd-host.exe` (command line), `rd-host-ui.exe` (UI), `rd-spawn.exe` (puts a local terminal program into a host session, see §4.4).

To build a "preconfigured" UI (default server address and fingerprint baked in, nothing to type on a new machine): set the `RD_SERVER` / `RD_PIN` environment variables at build time (values go only into the binary, not the repository).

| Note | Reason |
|---|---|
| **Build only `-p rd-host -p rd-host-ui`**, not `--workspace` | `rd-server` uses Unix-only file permission APIs and does not compile on Windows; it is deployed only on a Linux VPS |
| `rd-app-bridge`, `rd-cli` and the Flutter app are out of scope on Windows | The phone side is on Android |
| The first build takes a few minutes | Downloads and compiles egui, tokio, ring and so on |

## 3. Tests

```powershell
cargo test -p rd-host -p rd-host-ui
```

| Expected | Notes |
|---|---|
| Unit tests should compile and run | Include PATHEXT lookup, `.cmd` wrapping, Windows path rules (these pass on a Mac) |
| Integration tests (`tests\*.rs`) are skipped entirely on Windows | They depend on `sh` and `rd-server` and start with `#![cfg(unix)]`; **Windows session tests did not exist yet** (see §5) |
| `cargo test -p rd-core` not verified | May contain Unix assumptions; record failures, do not turn them into "skips" to pass, find the cause first |

## 4. Run and accept

You need a working server address and fingerprint: see `server.domain` and `server.pin` in `server.yaml` (not in the repository, ask the operator; **do not write real values into the repository, issues or commit messages**, the repository is public).

### 4.1 Command line

```powershell
.\target\release\rd-host.exe --server wss://<domain>/rustdev/ws --pin <fingerprint> --key $env:APPDATA\RustDev\host.key --device-name win-dev
```

| What you see | Meaning |
|---|---|
| Prints `host public key`, available tools, project roots | Started normally; tools should include `powershell`, `cmd`, `shell`, plus `claude`, `codex`, `codebuddy`, `agy` if installed; also prints `local spawn pipe: \\.\pipe\rustdev-XXXXXXXX` (local takeover entry) |
| Prints `设备码：1234 5678` (device code) | Enter these 8 digits under "Add host" in the phone app |
| Log shows “本机已加入账号” (this machine joined the account) | Joined |

The directory of `--key` must exist first: `mkdir $env:APPDATA\RustDev`.

### 4.2 UI and background running

Double-click or run `rd-host-ui.exe`; fill in server address and fingerprint under "Settings", then "Save and restart". Config is in `%APPDATA%\RustDev\` (`host.toml`, `host.key`).

**Background running (Windows only)**:

| Behavior | Notes |
|---|---|
| Closing the window | Does not quit: the window hides while engine, all sessions and the named pipe keep running; the tray icon is the only entry |
| Tray icon | Click / double-click opens the UI; menu "Open UI / Quit host"; tooltip shows connection state |
| Tray "Quit host" | Quits directly when idle; asks first if sessions or devices are connected |
| Starting the exe again | If an instance is running (pipe connectable), it is asked to show its window and the new process exits (single instance); if the engine is not running the UI opens normally |
| Start at boot | Toggle in settings, writes `HKCU\...\CurrentVersion\Run` (reg.exe); self-heals at startup, rewriting a missing key or stale path |

The right column (terminal) lists **all** sessions on the host (including ones created on the phone); you can create (choose tool, directory is the current project), end, and **attach and operate directly in the UI** (terminal embedded in the right column, the phone can attach the same session simultaneously). In the protocol any client can list and attach all sessions, so sessions created in the UI can be taken over on the phone after pull to refresh.

### 4.3 Acceptance list (stage 2)

Go through each item and record results in row D8 of [Acceptance](Acceptance).

| # | Item | Pass criteria |
|---|---|---|
| 1 | `rd-host.exe` starts and joins the account | Prints an 8-digit code; after entry on the phone the log shows “本机已加入账号” (joined) |
| 2 | The phone creates a `powershell` session | `echo 你好`, `Get-ChildItem` output correctly, no garbled Chinese |
| 3 | Resize and reconnect | Column width correct after rotating or resizing the phone; screen restored after network loss and reconnect |
| 4 | Run `claude` or `codex` in a session | The UI is interactive; `codex` starts even as a `.cmd` shim |
| 5 | Start a session **with no phone attached** | Does not hang (ConPTY may send a cursor query `ESC[6n` at startup and wait, the largest uncertainty) |
| 6 | Path bypasses | All refused in project file browsing: `.env ` (trailing space), `.git.`, `note.md:secret`, `.env::$DATA`, `CON`, `aux.md`, `..\` escapes; directory junctions pointing outside (`mklink /J`) are not entered |
| 7 | Markdown save and conflict detection | Saves after editing; reports a conflict if changed elsewhere too; CRLF endings round-trip unchanged |
| 8 | UI rendering | `rd-host-ui.exe` displays, Chinese is not boxes; device code and countdown normal |
| 9 | Create a session in the UI, take over on the phone | Right column "＋ New session" with `powershell` → visible after pull to refresh in the phone session list → opening it takes over; ✕ next to a session in the right column ends a phone-created one |
| 10 | `rd-spawn` local takeover | In a terminal `cd project && rd-spawn claude` → prints “✓ 会话 #N” (session #N), the session survives closing the terminal → pull to refresh on the phone takes it over |

### 4.4 rd-spawn: put a local terminal program into a host session

A program already running in an ordinary terminal **cannot** be attached afterwards (Windows ConPTY cannot attach to an existing process); only programs "started inside a host session" can be taken over. Usage:

```powershell
cd D:\some\project
.\target\release\rd-spawn.exe claude        # the tool name must be registered on the host
```

| What you see | Notes |
|---|---|
| `✓ 会话 #N（claude）已在宿主机里启动` (session started in the host) | Success; this terminal can be closed, the PTY is kept by the host process |
| `找不到宿主机：管道 … 不存在` (host not found: pipe does not exist) | The host is not running; start rd-host-ui or rd-host.exe first |
| `创建失败：unknown tool` (creation failed) | The tool is not in the host tool list (see the startup banner) |
| `创建失败：too many running sessions` | Running session limit reached (16) |

Optional flags: `--cwd DIR` (default current directory), `--rows/--cols`, `--pipe NAME` (choose a pipe with multiple instances). Pipe name = `\\.\pipe\rustdev-` + first 8 hex digits of the config directory hash; host and rd-spawn both derive it from `RD_HOST_DIR` (or default `%APPDATA%\RustDev`), so multiple host instances on one machine do not interfere. Security boundary: the pipe accepts only the current local user, and requests go through the same checks as the phone protocol.

## 5. Known gaps

| Gap | Where | Approach |
|---|---|---|
| ~~Windows session tests~~ **added** | `crates/rd-host/tests/session_windows.rs` | One to one with the Unix cases (`cmd /c`, `powershell -NoProfile`), plus Windows specifics: Chinese not garbled, start with nobody attached does not hang, startup query not forwarded; all passed on a real Windows 11 machine on 2026-12-11 |
| ~~ConPTY cursor query~~ **implemented, awaiting device acceptance** | `StartupQuery` in `crates/rd-host/src/session.rs` | The `ESC[6n` at the start of the output stream is answered by the host with `ESC[1;1R` and withheld; unit and device tests pass, final confirmation when acceptance #5 actually runs claude/codex |
| ~~Session entry in the UI~~ **added** | Session list and "New session" in the right column of `rd-host-ui` (replacing the earlier separate "Sessions" panel and dialog, logic in `rd-workbench`) | The UI can create/list/end all sessions on the host (including phone-created ones) and operate them in an embedded terminal; the phone takes over after pull to refresh |
| ~~Local terminal program takeover~~ **added** | `crates/rd-host/src/ipc.rs` + `bin/rd-spawn.rs` | Named pipe (current local user only, tightened DACL), `rd-spawn TOOL` puts the program into a host session, see §4.4; verified on a real machine |
| PATH completion in the UI | `rd-host-ui` asks the login shell for PATH only on Unix | Tested: on Windows the inherited user PATH finds claude/codex/codebuddy, not needed |
| ~~Closing the window quits~~ **added** | Tray + hide on close + single instance wake + start at boot | Runs in background after closing, tray is the only entry; see §4.2. Known limit: closing the window after the engine stopped, a second launch opens a second UI |
| Console UI `rd-host-tui` | `crates/rd-host-tui` | Only compile-checked for Windows (`scripts/check-windows.sh`) and `cargo check` in CI, **never run on a real machine**; needs an ANSI-capable terminal (Windows Terminal). Takeover of Linux AI tool sessions (`External`) is an empty implementation on Windows |
| Session persistence | None | Sessions disappear when the host restarts; "processes survive a host restart and can be taken over again" would need a separate daemon / respawn design, stage 3 |
| Packaging and signing | None | zip (with a prefilled host.toml or build-time RD_SERVER/RD_PIN) and Authenticode signing, stage 3; start at boot done (settings toggle + HKCU Run key) |
| ~~CI~~ **added** | `.github/workflows/windows.yml` | `windows-latest` runs `cargo test -p rd-host -p rd-host-ui`, plus `cargo check --all-targets` for `rd-workbench`, `rd-host-tui`, on push and PR |

## 6. Development rules and feedback

| Rule | Reason |
|---|---|
| Work on a branch, do not change `main` directly | e.g. `git checkout -b windows-host` |
| Do not skip or comment out failing tests | Find the root cause; if it really is a platform difference, restrict with `cfg` and record the reason on this page |
| Do not add `-ExecutionPolicy Bypass` | It turns off a security setting for the user, rejected by design ([Windows host](Windows-Host) §5) |
| No domains, IPs, fingerprints, keys, real user names or paths in the repository | The repository is public; review `git diff --cached` before committing |
| Path rule changes need tests | The Windows rules in `files.rs` are pure functions testable on a Mac; add cases when changing them |

When you hit a problem record three things: the command, the full error, and `rustc --version` plus the OS version from `systeminfo`; for failed acceptance items update the status in the risk table of [Windows host](Windows-Host) §5.

## 7. Compile check on a Mac

Without a Windows machine: `scripts/check-windows.sh`. It removes TLS in a temporary copy and runs `cargo check` for `x86_64-pc-windows-msvc`; it only proves compilation, not that it runs.
