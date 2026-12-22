# RustDev roadmap

Effort is a relative size (S / M / L), judged by the surface of change, not hours.

## 1. Stages and acceptance

| Stage | Deliverable | Acceptance criteria | Status |
|---|---|---|---|
| **P0① link** | host ⇄ server ⇄ cli, Noise end-to-end echo | See [P0 validation report](P0-Validation-Report): server cannot see plaintext, impersonation fails, injection ineffective, reconnect takes over | ✅ done |
| **P0② sessions** | PTY session daemon in the host; verify reconnect restore with real claude / codex | Reconnect after 5 minutes: process alive, full-screen UI redrawn completely; resize works | ✅ done, see [P0 validation report](P0-Validation-Report) §10. Sessions and restore verified with real claude, codex, less |
| **P0③ cross-compilation** | `rd-core` compiles to `aarch64-linux-android`; frb exposes the Rust byte stream as a Dart `Stream` | On a device Dart calls Rust, connects to server and host, runs commands, restores the screen after reconnect | ✅ done, see [P0 validation report](P0-Validation-Report) §13. **Gate passed, the Rust core route (R1) for Android holds** |
| **P1 backend** | Pairing flow, persistent allowlist, server pairing checks and rate limits, multiple sessions, project scanning, tool registry, TLS, heartbeat; cli can do everything | cli pairs and completes a round of AI coding; unpaired devices cannot route | ✅ done (including device management commands with immediate revoke, Linux arm64 build verified end to end on Ubuntu 24.04 arm64) |
| **P2 app MVP (Android)** | Flutter terminal page, shortcut bar, pairing, project list | On the phone start Claude Code from a real project and interact normally, resume after lock screen | ✅ done: pairing, sessions, terminal, shortcut bar, keyboard toggle, auto reconnect on network loss, public wss, project list with file browsing and change view, **session kept across lock screen (measured while charging), release APK verified on device**. Not done: full-line input box, QR scanning, key in the system secure store, measurement in deep sleep while not charging |
| **P3 files and diff** | RPC, directory tree, preview, diff, sandbox | All path traversal and symlink escape cases blocked; the phone can review AI changes | ✅ done, see [P0 validation report](P0-Validation-Report) §19: path and symlink escape, sensitive files, malicious repository config tested; project list, browsing, viewing, change view verified on a tablet |
| **P4 enhancements** | Push, optional P2P, iOS, multiple servers (terminal state machine snapshot done in P0②) | As needed | ⏳ |
| **P5 accounts and operations** | Email sign-in (phone numbers removed 2026-12-20), adding hosts by device code, routing by account, rate limits and circuit breaking, operations console, backup, deploy scripts | A stranger can register, add a host and manage remotely without touching public keys or tokens; the operator can see, limit, stop and audit | ⚠️ email channel live and walked through on a device; missing privacy policy, image captcha, alerting and restore drill, see [Acceptance](Acceptance) |
| **P6 host UI** | `rd-host-ui`: start/stop, configuration, 8-digit device code, connected devices and activity; macOS `.app` packaging | Double-click to get a device code and join an account | ⚠️ state layer tested, launched on the desktop and verified against production; button interaction and Linux display not verified |
| **P7 Markdown reading and editing** | Preview and edit project `.md` files on the phone, saving with conflict detection | Host-side paths and conflicts tested; rendering, landscape, save and conflict dialog work on device | ⚠️ host side done; app built and installed, not verified on device |
| **P9 remove old pairing** | Delete tokens, pairing window, host allowlist file, `Allow`/`PairWindow`/`Pair`/`Paired`, `--pair`/`--allow`/`--allow-any`/`--devices`, `rd-host devices`, "paste pairing link" on the phone; protocol version 3; all end-to-end tests moved to the account flow | Only "same account" admission remains, all tests pass, mutation checks on admission and route authorization | ✅ 2026-12-07 |
| **P8 Windows host** | PowerShell tool, Windows path safety, packaging | See [Windows host](Windows-Host) §7 | ⚠️ stage 1 (code and compile check) done; device verification and packaging not done |
| **P10 session takeover** | Start through the host locally and share the session with the phone (B); discover running CLIs on the machine and resume them (A) | See [Session takeover](Session-Takeover) §3.4, §4.5 | ⚠️ 2026-12-11: M1 (option B) and M2 (option A, claude only, protocol version 4) implemented; B5 cross-user isolation and a full takeover of real claude not verified; codex / codebuddy / agy and app UI not done |

"Pairing" in P1 and P2 above is the implementation of that time, replaced by the account system (P5) on 2026-12-07 and removed (P9).

All three P0 items passed. A command-line client came after P0① and before the app, to separate protocol and session risk from phone UI risk.

## 2. Effort

| Component | Size | Main cost |
|---|---|---|
| rd-core | M (mostly done) | L3 multiplexing, RPC message definitions |
| rd-server | S–M | Pairing checks, rate limits, persistence, operations |
| rd-host | **L** | Session daemon and restore, file sandbox, permissions |
| rd-app | **L** | Terminal input experience, Flutter–Rust bridge, Android build |
| Pairing and security review | M | Short flow, but needs a dedicated threat review and protocol fuzzing |
| Testing | M | Reconnect, multiple sessions, weak network, lock screen resume, device only |

## 3. Risks

| Risk | Impact | Countermeasure | Trigger point |
|---|---|---|---|
| Full-screen TUI garbled after reconnect | Core experience damaged | Verify first in P0②; if it fails, build the terminal state machine early or fall back to tmux | P0② |
| Security flaws in home-grown pairing and protocol | Remote execution entry exploited | Cryptography only via snow; dedicated review after P1; fuzz frame decoding | P1 |
| xterm.dart renders incompletely or stops being maintained | Phone terminal unusable | Verify with real CLIs in P0; fallback is another terminal widget | P2 |
| Soft keyboard lacks Esc / Ctrl | CLI cannot be operated | Shortcut bar + full-line input box | P2 |
| Android disconnects on lock or background | Connection lost | System limit; the session daemon keeps the process, auto reconnect on return to foreground | P2 |
| Long-term operation of a public server | Downtime affects new connections | Single binary, minimal state; downtime loses no sessions | P1 |
| Push cannot carry content under end-to-end encryption | Limited notification information | Only send "there is an update" | P4 |
| Host device code is only 8 digits and could be guessed in turns by many accounts and IPs | Another account gets terminal access to the host | Failure limits per account and per IP, 10-minute validity; stronger would be confirmation on the host before admission ([Accounts](Accounts) §5.3, not done) | P5 |
| Code flooding after open registration | Uncontrolled mail cost, abuse | Rate limits and site-wide circuit breaker done; image captcha not done | P5 |
| Host UI rendering on Linux (eframe defaults to wgpu, RK3588 GPU drivers uncertain) | UI does not open | The command-line `rd-host` is unaffected; test on the target machine, switch renderer if needed | P6 |

## 4. Blockers and to-dos

| # | Item | Owner | Notes |
|---|---|---|---|
| 1 | ~~SDK and Android licenses needed for Flutter builds~~ | Done | On 2026-12-06 the user authorized me to accept the licenses; Android SDK 36 and Build-Tools 28.0.3 installed, all Android items of `flutter doctor` pass |
| 1a | ~~Android device~~ | Done | iPlay 50 mini Pro, Android 13 (API 33), primary ABI `arm64-v8a`, 1200×1920, `adb` authorized. Battery was once 9%, keep charging |
| 2 | ~~Approve the VPS deployment changes~~ | Done | Deployed and verified, see [VPS deployment](Deployment) §8 |
| 3 | ~~Unify the `server.yaml` format~~ | Done | On 2026-12-07 changed to valid YAML grouped `server`, `resend` (the `tencent` group no longer needed), with the `server.yaml.example` template, the `scripts/lib/cfg.sh` parser and `scripts/check-config.sh` |
| 4 | Whether to commit the initial version to git | User | `git init` done at the time, no commits |
| 5 | Confirm command names and paths of `codebuddy`, `agy` | User | Not detected on this machine, needed by the tool registry |
| 8 | ~~Tencent Cloud SMS template ID and text~~ | Cancelled | Phone sign-in removed on 2026-12-20, SMS no longer integrated |
| 9 | Operator information for the privacy policy and terms of use | User | Factual basis in [Data inventory](Data-Inventory) |
| 10 | Whether to open registration | User | Production was "allowlist only" at the time. Image captcha recommended before opening, see [Acceptance](Acceptance) S4 |
| 11 | A Windows 10 1809+ / 11 machine | User | Verify by running on Windows (native build needs the Rust toolchain and VS Build Tools, or provide cross-compiled artifacts), see [Windows host](Windows-Host) §7 |
| 12 | Verify on a phone the numeric code input, rename and remove on the account page, new session | User or me | Markdown reader verified (U8); the rest see [Acceptance](Acceptance) U4, U7 |
| 13 | Project list loads slowly: 210 repositories under home, `git status` one by one totals 18.7 s, slowest 8.8 s, about 20 s wait on the phone | To do | Directory scan takes only 0.04 s, the slow part is `dirty`. Directions: check only tracked files (`-uno`), shorter per-repository timeout, host caches results and refreshes in background, or return the list without dirty state first and fill it in; need to decide whether `dirty` semantics may change |
| 7 | ~~How to build for the RK3588 host~~ | Done | `./scripts/build-linux-arm64.sh` compiles in an Ubuntu 24.04 arm64 container, verified end to end in a same-architecture container; device deployment in [Host setup](Host-Setup) |
