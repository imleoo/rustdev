# Windows host (PowerShell) feasibility

Conclusion: **feasible**. Only 3 places block compilation and the changes are small; the real uncertainty is at runtime (ConPTY behavior, launching `.cmd`, Windows path semantics) and distribution (antivirus, signing). Windows programs cannot run on this Mac, so **nothing at runtime is verified**; a Windows 10 1809+ / 11 machine is needed.

## 0.1 Alignment update of 2026-12-19

The Windows code paths were completed to the macOS baseline (**real-device acceptance still needed**, see [Remote verification](Remote-Verification)):

- Sessions: whole-tree cleanup with Job Objects, `TerminateJobObject` after the Ctrl-C grace period, `pid`/`termination_failure`, ConPTY output wait limit, console close/logoff/shutdown signals.
- Local channel: cross-platform session protocol + Windows named pipe server and client, restoring `rd-host run/attach/ls`.
- External takeover: native Win32 process enumeration, current-user filter, PEB command line/cwd, three-state liveness by creation time, re-check before terminating; resolution and deduplication of `cmd /c`/`.exe`/`node` wrapper chains; host sessions excluded by Job PID.
- Files and Git: Windows volume serial + file index `EntryId`, `ReplaceFileW` keeping attributes and retrying sharing violations, case-only renames, project scan skipping system directories/reparse points with case-insensitive dedup, `NUL` in diff, ssh derivable from Git for Windows.
- Desktop and quota: font directory read from `%SystemRoot%`, opening VS Code resolves `code.cmd`, the agy quota bridge now runs the exe directly with normalized matching, an error message when WebView2 is missing or fails to initialize for preview, TUI packaged in the Windows zip with Chinese UI/UTF-8 code page.
- Packaging: Windows zip adds `rd-host-tui.exe`, `rd-cli.exe` and the per-user install/uninstall script `install.ps1`; Linux is merged into a single `rustdev-host` deb with tray/XWayland/font/portal/git/procps dependencies completed.

## 0. Progress (2026-12-07)

Steps for hands-on development, build and acceptance are in the [Windows development guide](Windows-Dev).

Stage 1 (the part not needing a Windows machine) is done; stage 2 (real-device verification) and stage 3 (packaging) are not.

| Change | Status | Evidence |
|---|---|---|
| #1 Executable detection | ✅ | `is_executable` on Windows looks at `PATHEXT` extensions; the lookup `which_in` is platform independent and tested |
| #2 Tool registration | ✅ | Windows registers `powershell` (prefers `pwsh`, then `powershell.exe`) and `cmd`; `shell` is an alias of the preferred one; no `-ExecutionPolicy Bypass` (tested, mutation check caught it) |
| #3 `.cmd`, `.bat` shims | ✅ logic and tests | Resolving to `.cmd` / `.bat` uses `cmd.exe /d /c <path>`; **whether it really starts must be verified on Windows** |
| #4, #5 `policy.rs`, SIGUSR1 | ✅ no longer needed | Removed with the old pairing |
| #6 User directory | ✅ | `rd_host::home_dir()`: `HOME`, on Windows also `USERPROFILE`; UI config directory `%APPDATA%\RustDev` |
| #7 git environment | ✅ | Production code never had `/dev/null`, only tests; now chosen per platform as `NUL` |
| #8 Path rules | ✅ | `is_windows_unsafe_name`: trailing dots and spaces, `:` (alternate data streams), illegal characters, device names; only effective on Windows, no false positives on Unix; tested, mutation check caught it |
| #9 Test isolation | ✅ | Tests depending on `sh`, symlinks, permission bits are limited to Unix; Windows versions must be written on a real machine |
| #10 UI | ⚠️ partial | PATH from the login shell limited to Unix; Microsoft YaHei and other Windows fonts added; release build hides the console window. **UI rendering on Windows not verified** (eframe defaults to wgpu) |
| #11 Packaging | ❌ | zip, autostart and signing not done |

How to check: `scripts/check-windows.sh` (strips TLS in a temporary copy and runs `cargo check` for `x86_64-pc-windows-msvc`, covering the libraries, executables and unit tests of `rd-host`, `rd-host-ui`). Currently passes. **This only shows it compiles, not that it runs.**

Still missing: any runtime verification on a real Windows machine.

## 1. Measured evidence

`cargo check` for `x86_64-pc-windows-msvc` on macOS (TLS feature removed in a temporary copy, reason at the end of the table):

| Check | Result |
|---|---|
| `rd-core` | Passes. Key writing in `noise.rs` already has `cfg(unix)` / `cfg(not(unix))` branches |
| `rd-host` library | 4 errors in 2 places: `config.rs:51` `PermissionsExt`, `policy.rs:119` `OpenOptionsExt::mode(0o600)` |
| `rd-host` executable | 1 failure: `main.rs:236` `tokio::signal::unix` (SIGUSR1 reopening the pairing window) |
| After 2026-12-07 | The old pairing was removed entirely: `policy.rs` (second failure above) and SIGUSR1 (third) no longer exist; only `is_executable` in `config.rs` blocks |
| After patching the three places | `rd-host` passes for the Windows target |
| Now (2026-12-07, after removing old pairing) | Only the `config.rs` place blocked, now fixed; `scripts/check-windows.sh` passes |
| Full build with TLS | **Fails** on macOS: `ring`'s C code needs Windows C headers (`assert.h not found`). A toolchain problem, not a code problem; building natively on Windows with MSVC does not hit it |

Not covered: with TLS removed, the wss code of `rd-core` was not checked; `rd-host-ui`, `rd-cli` not checked.

Favorable conditions already present:

| Component | Notes |
|---|---|
| `portable-pty` | Uses ConPTY on Windows (needs Windows 10 October 2018 or later); finds executables by `PATHEXT` |
| `vt100`, `snow`, `tokio`, `postcard` | Pure Rust, no platform issues |
| `rustls` + `ring` | Windows is a supported target |
| Phone app | No change: the tool list comes from the host's `ListTools`, a new `powershell` appears in "New session" automatically |

## 2. Change list

Size: S a few lines, M a module plus tests, L repeated tuning on a real machine.

| # | File | Problem | Approach | Size |
|---|---|---|---|---|
| 1 | `rd-host/src/config.rs` `is_executable` | Uses Unix permission bits | On Windows check it is a regular file with an extension in `PATHEXT` | S |
| 2 | `config.rs` `builtin()` | Tools come from `$SHELL`, falling back to `/bin/sh` | Windows registers `powershell`: prefer `pwsh.exe` (PowerShell 7), else `C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe`, argument `-NoLogo`; also `cmd` (`%ComSpec%`). `shell` points to `powershell` on Windows | M |
| 3 | `config.rs` | npm-installed `codex` is a `codex.cmd` shim, and ConPTY cannot start `.cmd` as an executable | When resolving to `.cmd` / `.bat`, use `cmd.exe /d /c <path>`; native `claude.exe` unaffected | M, needs device |
| 4 | ~~`policy.rs:119`~~ | Removed with the old pairing (`policy.rs` no longer exists) | Nothing to do | — |
| 5 | ~~`main.rs:236`~~ | Removed with the old pairing (SIGUSR1 and `--pair` no longer exist) | Nothing to do | — |
| 6 | `main.rs`, `handler.rs:329`, `rd-host-ui/settings.rs` | Uses `HOME` | Windows uses `USERPROFILE`; UI config directory `%APPDATA%\RustDev` | S |
| 7 | `git.rs:132` | `GIT_CONFIG_GLOBAL=/dev/null` | Windows uses `NUL`; also recheck whether other hardening (`GIT_CONFIG_SYSTEM`, `safe.directory`) is equivalent on Windows | S–M |
| 8 | `files.rs` path rules | Windows path semantics differ, see §4 | New cross-platform pure functions, testable on macOS | M |
| 9 | Tests | Many `symlink`, `mode`, `/bin/sh`, tool name `sh` | Isolate with `#[cfg(unix)]`, add Windows equivalents (`powershell` running `echo`) | M |
| 10 | `rd-host-ui` | `env_path` (asking the login shell for PATH) not needed on Windows; no Windows fonts in candidates | `cfg(unix)` on that module; add `C:\Windows\Fonts\msyh.ttc`; release adds `windows_subsystem = "windows"` to hide the console | M |
| 11 | Packaging | No Windows artifact | First a zip (`rd-host.exe`, `rd-host-ui.exe`); installer, autostart (Startup folder or scheduled task), Authenticode signing later | M |

## 3. PowerShell tool definition

| Item | Value |
|---|---|
| Name | `powershell` (`shell` is its alias on Windows) |
| Program | `pwsh.exe` (if on PATH) → else `powershell.exe` (5.1 shipped with Windows) |
| Arguments | `-NoLogo`; **no** `-ExecutionPolicy Bypass` (see §5) |
| Environment | Keep existing `TERM`, `COLORTERM`; ConPTY does not depend on them, harmless |
| Working directory | Project directory; `USERPROFILE` if unspecified |
| `claude` / `codex` | Found by `PATHEXT`; `.cmd` shims via `cmd.exe /d /c` (change #3) |

## 4. Windows path semantics: new security tests

The existing `safe_join` checks sensitive names again after canonicalization, and that design still holds on Windows (canonicalization restores real long names, so the short name `GIT~1` is restored too). But the string comparison in `is_sensitive` needs these Windows-specific bypasses:

| Bypass | Example | Handling |
|---|---|---|
| Trailing dots or spaces are swallowed by the system | `.env `, `.git.` | Strip trailing dots and spaces before comparing |
| NTFS alternate data streams | `note.md:secret`, `.env::$DATA` | Reject any name containing `:` |
| Reserved device names | `CON`, `NUL`, `COM1`, `aux.md` | Reject |
| Case insensitivity | `.ENV`, `.Git` | Existing logic already compares lowercase; add tests |
| Backslashes and drive letters | `a\..\b`, `C:\x`, `\\server\share` | Windows `Path` treats `\` as a separator, so `..` and prefixes hit the existing rejection; add tests to confirm |
| Directory junctions | Pointing outside the project | `canonicalize` when opening a directory, path resolution still refuses to leave the project; needs device testing |

These rules are platform-independent pure functions with unit tests on macOS; the real Windows machine only does integration verification.

## 5. Risks and unknowns

| Risk | Impact | Status |
|---|---|---|
| ConPTY output differs from a Unix PTY: it repaints the screen and may send a cursor position query (`ESC[6n`) at startup and wait for the answer | With no phone attached, the session may hang at startup; whether full-screen programs (claude's UI) restore correctly | ❌ unverified, the largest technical uncertainty |
| `.cmd` shims cannot be started directly as executables | `codex` does not start | See #3, ❌ unverified |
| PowerShell's default execution policy (Restricted on Windows clients) blocks `.ps1` shims | Some tools installed as `.ps1` do not run | Not bypassed by default: that would turn off a security setting for the user. If needed the user runs `Set-ExecutionPolicy RemoteSigned -Scope CurrentUser` |
| Antivirus and SmartScreen: an unsigned program that opens a remote shell looks like a RAT | Blocked or quarantined, bad first impression | Needs a code signing certificate; an operating cost, allowlist on test machines first |
| `host.key` has no `0600` | Other users of the same computer could in theory read it | Kept in `%APPDATA%\RustDev` (readable by the user and administrators by default); hardening with `icacls` removing inheritance is a follow-up |
| CRLF line endings | Markdown edits may mix endings | The phone round-trips the original text; confirm by testing |
| File held by another program | Rename fails when saving Markdown | The error is returned as is, acceptable |
| Long paths, non-ASCII user names | Some paths fail | Test on device |

## 6. Build and verification

| Way | Notes |
|---|---|
| Recommended: build natively on Windows | Install Rust (rustup) and Visual Studio Build Tools, `cargo build --release -p rd-host -p rd-host-ui`; `ring` has no header problems |
| Cross-build on a Mac | `x86_64-pc-windows-gnu` target plus `mingw-w64` (needs `brew install mingw-w64`, not installed); or `cargo-xwin` (downloads Microsoft's SDK, requiring license acceptance, not done on the user's behalf). The artifact still has to go to Windows to be verified |
| No CI | The repository had no CI configuration; a GitHub Actions `windows-latest` test run can be added later |

## 7. Stages and acceptance

| Stage | Content | What can be verified on this Mac |
|---|---|---|
| 1 | Changes #1 #2 #4 #5 #6 #7 #8 #9: compiles, tool registration and path rules tested | `cargo check --target x86_64-pc-windows-msvc` (without TLS) passes; unit tests for path rules and tool resolution pass; macOS and Linux behavior unchanged, all existing tests pass |
| 2 | Verification on a Windows machine: start, device code, `powershell` session, `claude`, resize, Chinese text, reconnect, Markdown save, malicious paths | Nothing, needs a Windows machine |
| 3 | UI (#10) and packaging (#11) | Same |

Pass criteria for stage 2:

| # | Item |
|---|---|
| 1 | `rd-host.exe` starts, prints an 8-digit device code, joins the account after entry on the phone |
| 2 | The phone creates a `powershell` session and runs `echo 你好`, `Get-ChildItem` with correct output and no garbled Chinese |
| 3 | Column width correct after resizing on the phone; screen restored after disconnect and reconnect |
| 4 | Run `claude` or `codex` in a session, the UI is interactive |
| 5 | Starting a session with no phone attached does not hang (the ConPTY cursor query risk) |
| 6 | Every bypass in §4 is refused |
| 7 | Markdown save and conflict detection work |
