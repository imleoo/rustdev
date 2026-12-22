# Host verification plan (0.4.0)

Goal: package, run automated checks and do manual acceptance on real Windows and Ubuntu machines, and fill the results into §5. The two platforms are independent.

0.4.0 did not change host runtime code; this round verifies existing host functionality and the 0.4.0 packages.

## 1. Get the code (same on both platforms)

```bash
git clone https://github.com/imleoo/rustdev.git && cd rustdev
git log --oneline -1    # note the commit and put it in §5
```

Packaging needs two values, taken from `server.domain` and `server.pin` in `server.yaml` on the Mac. **Set them only as environment variables; do not write them into any file.**

## 2. Windows

Session tests and `rd-spawn` ran on Windows 11 on 2026-12-11 ([Windows-Dev](Windows-Dev) §5).

### 2.1 Environment

| Item | Requirement | Self-check |
|---|---|---|
| OS | Windows 10 1809+ or 11, x64; interactive desktop, local or RDP | `winver` |
| PowerShell | **7 (`pwsh`)**. Repository scripts are UTF-8; the built-in 5.1 may misread non-ASCII text in scripts without a BOM | `pwsh -v` |
| Rust | rustup, `x86_64-pc-windows-msvc`; version pinned by `rust-toolchain.toml` | `rustup show` |
| Compiler | VS 2022 Build Tools, "Desktop development with C++" | Compiles |
| Git, WebView2 Runtime | Required | `git --version` |
| Inno Setup 6 | Only for building the installer | — |
| AI CLI | `claude` signed in (`codex` optional); consumes a little quota | `claude --version` |
| Phone | 0.4.0 app | — |

### 2.2 Automated checks and packaging

From the repository root, in `pwsh`. The two values come from `server.domain` and `server.pin` in `server.yaml` on the Mac; **set them only as environment variables**.

```powershell
Start-Transcript -Path verify-log.txt

$env:RD_SERVER = 'wss://<domain>/rustdev/ws'
$env:RD_PIN    = '<64 hex digit fingerprint>'

# tests (same as CI)
cargo test -p rd-host -p rd-host-ui
cargo test -p rd-workbench --lib
cargo test -p rd-host-tui

# package; add -Installer if Inno Setup is installed
pwsh -ExecutionPolicy Bypass -File scripts\package-windows.ps1 -Installer

# the acceptance script needs the artifacts unpacked
$d = 'dist\verify'
Expand-Archive dist\x86_64-windows\rd-host-windows-x86_64.zip $d -Force
Copy-Item dist\x86_64-windows\SHA256SUMS $d
Copy-Item dist\x86_64-windows\RustDev-Host-setup.exe $d -ErrorAction SilentlyContinue
pwsh -ExecutionPolicy Bypass -File scripts\verify-windows.ps1 -DistDir $d -SkipTests -InstallTest

Stop-Transcript
```

Pass: the three `cargo test` runs have 0 failures; the acceptance script ends with `RESULT: PASS`.

### 2.3 Manual acceptance

Install first: run `RustDev-Host-setup.exe`, or `install.ps1` in `dist\verify`. Open `rd-host-ui` and add it on the phone with the 8-digit device code shown.

**Test with the GUI version.** The command-line `rd-host.exe` cannot confirm new devices and needs `--auto-confirm` ([QC-0.4.0](QC-0.4.0) Q-11).

| # | Action | Pass criteria |
|---|---|---|
| M1 | Install, first launch | SmartScreen can be bypassed; no missing-glyph boxes for Chinese; tray icon appears; version 0.4.0 |
| M2 | First phone connection | Computer shows a confirmation; phone shows "Connecting…"; connected after Allow |
| M3 | New `powershell` from the phone, run `echo 你好`, `Get-ChildItem` | Correct output, Chinese not garbled |
| M4 | Rotate the phone; disconnect for 1 minute and reconnect | Correct column width; screen and history restored |
| M5 | Run `claude` in a session, give it a task over 30 s, background the phone app | UI is interactive; phone gets "session is waiting for you" when done |
| M6 | Without a phone attached, create a `claude` session in the desktop UI | Does not hang; the phone can attach later |
| M7 | `rd-spawn claude`, then close that terminal | Prints the session ID; the phone can take over |
| M8 | **Start a new test-only** `claude` terminal; take it over from "AI tools in other terminals" on the phone | Original process ends, history complete. Do not take over a session doing real work |
| M9 | Project browsing on the phone: `.env ` (trailing space), `.git.`, `note.md:secret`, `CON`, `..\` escape, a `mklink /J` directory pointing outside the project | All refused or not entered |
| M10 | Edit and save Markdown on the phone; change the same file on the computer and save again | First succeeds, second reports a conflict; CRLF not mangled |
| M11 | Open Markdown/HTML preview on the desktop; switch light and dark | Preview works, theme applies |
| M12 | Close the window, click the tray, start the exe again, enable autostart and reboot | Sessions survive closing; only one instance; autostart works |
| M13 | With sessions open, tray "Quit host" | Confirms first; no leftover `rd-host*` or `claude` processes |
| M14 | Run `rd-host-tui` in Windows Terminal (quit the GUI first) | Chinese, keys, mouse and resizing work |
| M15 | Run `install.ps1` with the built-in `powershell` (5.1), then `-Uninstall` | No parse errors, Chinese readable |

Screenshot each item, named by its ID.

## 3. Ubuntu

### 3.1 Which machines

| Machine | Do |
|---|---|
| Ubuntu 24.04+ x86_64 desktop | §3.2, §3.3, §3.4 |
| Ubuntu 24.04 aarch64 (RK3588) with desktop | Same |
| RK3588 or server without desktop | §3.2, §3.3, §3.5 |

Below 24.04 is not tested: packages require libc6 ≥ 2.39. VMs are fine; note it in §5.

### 3.2 Packaging (native build on the target)

```bash
sudo apt update
sudo apt install -y build-essential pkg-config ca-certificates curl git file less \
  dpkg-dev desktop-file-utils python3 libgtk-3-dev libwebkit2gtk-4.1-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libfontconfig1-dev libfreetype6-dev
curl -sSf https://sh.rustup.rs | sh    # skip if rustup is installed
. ~/.cargo/env

export RD_SERVER='wss://<domain>/rustdev/ws'
export RD_PIN='<64 hex digit fingerprint>'
./scripts/package-linux-deb.sh
```

To avoid building locally (x86_64 only): package in CI from a machine with `gh`; the server address comes from repository secrets.

```bash
gh workflow run linux.yml --ref main
gh run list --workflow linux.yml --limit 1          # take the run ID and wait for success
gh run download <run-id> -n linux-release-assets -D dl
(cd dl && sha256sum -c *.SHA256SUMS && cat BUILD-COMMIT)
mkdir -p dist/x86_64-linux
tar -xzf dl/RustDev-Host-linux-x86_64.tar.gz -C dist/x86_64-linux
cp dl/rustdev-host_*.deb dist/x86_64-linux/
```

### 3.3 Automated checks

Install the deb before running the script, otherwise dependencies such as the tray library are reported as failures. With CI-built packages, drop `--tests` and Rust is not needed.

```bash
sudo apt install ./dist/$(uname -m)-linux/rustdev-host_*.deb
dpkg -s rustdev-host | grep Version                  # should be 0.4.0-1
./scripts/verify-linux.sh --tests 2>&1 | tee verify-log.txt
```

Pass: last line `RESULT: PASS`. `[SKIP]` for X11 items without a desktop is normal.

Then install an AI CLI and sign in (`claude --version` prints).

### 3.4 Desktop manual acceptance

Start "RustDev 宿主机" (`rd-host-ui`) from the menu. Record the session type with `echo $XDG_SESSION_TYPE`; if possible run L1 and L6 once each under Xorg and Wayland.

| # | Action | Pass criteria |
|---|---|---|
| L1 | Launch from the menu | No missing-glyph boxes; tray icon appears, first menu item shows connection status |
| L2 | Add with the 8-digit code on the phone and connect | Computer shows a confirmation; connected after Allow |
| L3 | New `shell` from the phone, run `echo 你好`, `ls -la`; type with a Chinese input method on the computer | Output and input correct |
| L4 | Rotate the phone; disconnect 1 minute and reconnect | Correct width; screen and history restored |
| L5 | Run `claude`, task over 30 s, background the phone app | "Session is waiting for you" after completion |
| L6 | Open Markdown/HTML preview; switch light and dark | Preview works; a readable notice rather than a blank area when preview is unavailable |
| L7 | Phone project browsing: `.git/`, `..` escape, symlink pointing outside the project | All refused or not entered |
| L8 | Edit and save Markdown on the phone; change the same file on the computer and save | First succeeds, second reports a conflict |
| L9 | Desktop Git stage, commit, push (test repository) | Correct results; on failure the raw git output is shown |
| L10 | **Start a new test-only** `claude` terminal and take it over from the phone | Original process ends, history complete; the host's own sessions are not listed |
| L11 | Close window, click tray, launch again, enable autostart and reboot | Sessions survive; single instance; autostart works |
| L12 | Quit from the tray with sessions open | Confirms first; `pgrep -af 'rd-host\|claude'` shows nothing left from this test |
| L13 | `sudo apt remove rustdev-host` | Program removed; `~/.config/rustdev` kept |

With `agy` installed also check L14: generating the status line bridge updates `settings.json`, turning it off restores it.

### 3.5 Headless manual acceptance

Only one host program per key may be connected to the server at a time. Confirmed phones are stored per key, so devices confirmed in the TUI carry over to the service and **`--auto-confirm` is not needed**.

| # | Action | Pass criteria |
|---|---|---|
| H1 | In SSH run `rd-host-tui --server "$RD_SERVER" --pin "$RD_PIN"`, add and connect from the phone, allow in the TUI | Connected; Chinese, keys and resizing work |
| H2 | New session from the phone running `echo 你好`; operate in the TUI at the same time | Both sides show the same content |
| H3 | Quit the TUI, set up the service per [Host-Setup](Host-Setup) §4.1 with `ExecStart` `/usr/bin/rd-host` and `--key` `%h/.config/rustdev/host.key` | Phone connects directly without confirmation |
| H4 | `sudo loginctl enable-linger "$USER"`, reboot, do not log in | Phone can connect |
| H5 | New `claude` session from the phone | `claude` is found (service `PATH` correct); phone alerted on completion |
| H6 | `rd-host run shell`, press `Ctrl-]` then `d`; `rd-host ls`, `rd-host attach <id>` | Session survives detach and can be reattached |
| H7 | `systemctl --user restart rustdev-host` | Phone can reconnect |

## 4. Constraints for AI agents (when executing with Claude Code)

| Constraint |
|---|
| Follow this page in order; for M/L/H items needing a person, stop and wait for the user's confirmation, never fill in results on their behalf |
| Find root causes of failures; do not skip or comment out tests |
| No commits, no pushes, no changes to `main` |
| Do not write `RD_SERVER`, `RD_PIN`, real user names or paths into repository files |
| Do not take over or end the user's existing `claude` processes; operate only on ones you started |
| Ask the user before `sudo`, rebooting or uninstalling |
| If code was changed, record the file and reason in §5 |

## 5. Results

Fill in: pass / fail / not done. Attach the full command and error for failures. Bring back: this page, `verify-log.txt`, screenshots (named by ID).

### 5.1 Windows

Environment: Windows version ________; physical or VM ________; commit ________; date ________

| Item | Result | Symptoms and errors |
|---|---|---|
| Three `cargo test` runs | | |
| `package-windows.ps1` | | |
| `verify-windows.ps1` | | |
| M1 | | |
| M2 | | |
| M3 | | |
| M4 | | |
| M5 | | |
| M6 | | |
| M7 | | |
| M8 | | |
| M9 | | |
| M10 | | |
| M11 | | |
| M12 | | |
| M13 | | |
| M14 | | |
| M15 | | |

### 5.2 Ubuntu

Environment: version and architecture ________; session type ________; physical or VM ________; commit ________; date ________

| Item | Result | Symptoms and errors |
|---|---|---|
| Packaging | | |
| `verify-linux.sh --tests` | | |
| L1 | | |
| L2 | | |
| L3 | | |
| L4 | | |
| L5 | | |
| L6 | | |
| L7 | | |
| L8 | | |
| L9 | | |
| L10 | | |
| L11 | | |
| L12 | | |
| L13 | | |
| L14 | | |
| H1 | | |
| H2 | | |
| H3 | | |
| H4 | | |
| H5 | | |
| H6 | | |
| H7 | | |
