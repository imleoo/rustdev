# P0 validation report

> **Historical record.** This document logs, in time order, the verification process and results of stages P0 to P3 around 2026-12-06 and is no longer updated with the code. Since then the protocol moved to version 2 (`File` gained `rev`, added `WriteFile`, `Written`), the account system, host UI and Markdown editing were added, and on 2026-12-07 the **pairing method recorded here was removed entirely** (tokens, pairing window, allowlist file, `Allow`, `PairWindow`, `Pair`; protocol version 3). Statements such as "read-only files", "debug APK only" and "no pairing UI yet" are outdated. **For the current protocol, status and acceptance see [Design](Design), [Acceptance](Acceptance) and [Accounts](Accounts).**

§1–§7 are P0① (link and end-to-end encryption): host ⇄ server ⇄ cli all on local loopback, no VPS. §8 is P0③ (Android cross-compilation). Verification date 2026-12-06.

## 1. Conclusion

| Design assumption | Result |
|---|---|
| snow 0.10.3 supports `Noise_IK` | ✅ supported (previously unverified) |
| The server only forwards ciphertext and cannot see plaintext | ✅ all Data payloads forwarded by the server were captured and contain no known plaintext marker |
| A malicious relay cannot impersonate the host | ✅ the IK handshake fails because the peer does not hold the host private key |
| A third party cannot inject into or close another's session | ✅ after injecting 3 Data frames and 1 Close frame the original session still echoed |
| Data larger than 64 KB round-trips in fragments | ✅ 200000 bytes in 4 fragments, identical |
| Tampered or reordered ciphertext is rejected | ✅ |
| Reconnect of the same device displaces the old connection | ✅ passes after fixing a defect (§3) |

## 2. Test list

13 tests, all passing, `cargo clippy --workspace --all-targets` without warnings.

| Location | Case | Checks |
|---|---|---|
| `rd-core::wire` | `roundtrip` | Frame encode/decode round trip |
| | `rejects_bad_input` | Too short, length mismatch, wrong version, wrong type, oversized payload all rejected |
| `rd-core::noise` | `xx_and_ik_handshake` | Both handshake patterns succeed, responder gets the initiator's real public key |
| | `large_payload_is_chunked_and_roundtrips` | Fragmentation and reassembly |
| | `tampered_or_reordered_ciphertext_is_rejected` | Tampering and reordering |
| | `ik_with_wrong_host_key_fails` | With a wrong host public key the initiator's first message fails |
| | `key_file_roundtrip_and_permissions` | Key file reads back identical, mode 0600 |
| `rd-server/tests/relay_e2e.rs` | `echo_through_relay_and_server_sees_only_ciphertext` | End-to-end echo; server sees no plaintext |
| | `pinned_server_key_mismatch_is_rejected` | Server public key pinning |
| | `rogue_relay_target_cannot_impersonate_host` | Host impersonation |
| | `offline_peer_returns_error` | `peer offline`, `bad destination` |
| | `non_participant_cannot_inject_or_close` | Third-party injection |
| | `reconnect_replaces_old_connection` | Reconnect displacement |

## 3. Defect found by tests

| Item | Content |
|---|---|
| Symptom | After the same device reconnected, the old connection's receive channel did not close and the old socket stayed open |
| Root cause | The old connection's task held a clone of `tx` for replies, so after the routing table was replaced a sender stayed alive and `rx.recv()` never returned `None` |
| Impact | After a host network drop and reconnect, half-open old connections lingered, using resources with inconsistent state |
| Fix | Routing table entries gained `kill: Notify`; on displacement the old task is told to exit and all its sessions are closed |
| Regression | `reconnect_replaces_old_connection` |

## 4. Binary smoke test

The three binaries ran independently on `127.0.0.1`, host using an `--allow` list and `--pin`.

| Scenario | Result |
|---|---|
| Authorized device sends "你好 rustdev" | Echo received |
| Unauthorized device | Host log `is not allowed`, client reports `peer closed the connection` |
| Wrong pinned server public key | `server key does not match pinned key` |
| Target host offline | `server: peer offline` |
| Key file permissions | All `-rw-------` |

## 5. Environment findings

| Item | Content |
|---|---|
| Homebrew `rustc` 1.88 | Too old, dependency `aes` needs 1.89+; pinned rustup 1.95 with `rust-toolchain.toml` |
| Android SDK | Available, `ANDROID_HOME` set |
| Android NDK | Missing at first; installed r28.2 (`28.2.13676358`), see §8 |
| Flutter / adb | Installed |

## 6. Remaining gaps

| Gap | Impact | Plan |
|---|---|---|
| Host only echoes, no PTY | Cannot really operate a terminal | P0② |
| No TLS | `ws://` only, cannot go public | P1, must be done before deployment |
| No heartbeat or idle timeout | Half-open connections cleared only by TCP timeout | P1 |
| Server does not check pairing | Relies on the host allowlist; no anti-harassment at server level | P1 |
| No rate limit | A malicious device can flood frames | P1 |
| Slow consumer close not load tested | Logic exists, behavior not quantified | P1 |
| No fuzzing of frame decoding | Parsing surface not systematically verified | During the P1 security review |

## 7. Reproduce

```bash
export PATH="$HOME/.cargo/bin:$PATH"   # the rustup toolchain must be used
cd <repository root>
cargo test --workspace
cargo clippy --workspace --all-targets
```

Manual integration:

```bash
cargo build --workspace
target/debug/rd-server --bind 127.0.0.1:18443 --key /tmp/rd/server.key   # prints the server public key
target/debug/rd-host --server ws://127.0.0.1:18443/ws --key /tmp/rd/host.key --pin <server public key> --allow <client public key>
target/debug/rd-cli echo --server ws://127.0.0.1:18443/ws --host <host public key> --key /tmp/rd/cli.key --pin <server public key> 你好
```

The client public key is printed on the first run of `rd-cli`; the first run may use any `--host` value, only to generate the key.

## 8. P0③ Android cross-compilation

### 8.1 Environment setup

| Item | Approach |
|---|---|
| Command line tools | `brew install --cask android-commandlinetools` (the cask verifies the download checksum) and a symlink `$ANDROID_HOME/cmdline-tools/latest` to the Homebrew location so Flutter finds `sdkmanager` |
| NDK | `sdkmanager --sdk_root=$ANDROID_HOME "ndk;28.2.13676358"`, matching the default `ndkVersion` of Flutter 3.38.3 so Gradle downloads nothing else. Stdin closed during install to prevent auto-accepting licenses; the NDK is covered by the already accepted `android-sdk-license`, no new license accepted |
| Rust target | `rustup target add aarch64-linux-android` (toolchain 1.95) |
| Build tool | `cargo install cargo-ndk` (4.1.2) |

### 8.2 Results

| Item | Result |
|---|---|
| `rd-core` → `aarch64-linux-android` | ✅ snow, tokio, tokio-tungstenite all build |
| `rd-core --features tls` → `aarch64-linux-android` | ✅ rustls (ring backend) + webpki-roots build, no C dependency problem |
| Local `cargo test --workspace`, `clippy` | ✅ 13 pass, no warnings |
| flutter_rust_bridge exposing the Rust byte stream as a Dart `Stream` | ⏳ not done, needs a Flutter project and an Android device or emulator |

TLS choice: root certificates built in (no system store), crypto backend `ring`. The rustls docs say the ring backend is "easier to build on more platforms" while aws-lc-rs is harder on some. rustls marks ring deprecated for lacking post-quantum algorithms; TLS here only protects metadata on the one hop to the server, content is end-to-end encrypted by Noise, so the security goal is unaffected; noted in code comments.

### 8.3 Unverified and new findings

| Item | Notes |
|---|---|
| Real wss connection | Not yet connected to a real TLS server; verify certificate chain and built-in roots after VPS deployment |
| Device / emulator | `adb devices` empty, the second half of P0③ (frb bridge) and terminal experience unverified |
| Flutter build conditions | `flutter doctor` wants Android SDK 36 and Build-Tools 28.0.3 (35 locally) and reports licenses not accepted; an app-level requirement, no effect on Rust cross-compilation |
| Xcode | Failed to get simulator runtimes; Android first, ignored |

### 8.4 Reproduce

```bash
export PATH="$HOME/.cargo/bin:$PATH"
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/28.2.13676358"
cd <repository root>
cargo ndk -t arm64-v8a build -p rd-core --features tls
```

## 9. Integration with a real server (loopback + SSH tunnel)

### 9.1 Server constraints

| Item | Content |
|---|---|
| Login | Key-based, SSH alias in `~/.ssh/config`, verified |
| System | Ubuntu 24.04.3, **x86_64**, 2 cores, 3.6 GiB RAM (about 2.5 GiB free) |
| Existing use | 80 and 443 used by existing services; also database, cache, containers and panel services |
| Nature | Database backups and business data in home; treat as carrying real business, although `server.yaml` labels it a "test server" |
| Firewall | ufw on, Fail2Ban running; cloud security group cannot be changed over SSH |

Red lines: change no existing service or configuration, do not compile on the server, open no new public port (without user confirmation).

### 9.2 Approach

| Step | Content |
|---|---|
| Compile | Cross-compile a static `x86_64-unknown-linux-musl` binary locally (3.9 MB) |
| Location | Separate directory `~/rustdev/` in the server home, only binary, `server.key`, logs |
| Listen | `127.0.0.1:18443` only, check the port is free before deploying |
| Access | `ssh -L` tunnel; local `rd-host` and `rd-cli` connect to the remote `rd-server` through it |
| Cleanup | The script cleans up, stopping the remote process and freeing the port, no resident service |

### 9.3 Results

| Check | Result |
|---|---|
| Cross-architecture: x86_64 Linux server ⇄ arm64 macOS host and cli | ✅ end-to-end echo works |
| Pinned server public key | ✅ correct key connects; wrong key rejected |
| Host auto reconnect after tunnel drop | ✅ backoff 1s → 2s → 4s, reconnects when the tunnel returns and echo works |
| Remote `rd-server` resources | RSS about 2.4 MB, CPU near 0 |
| Effect on existing business | None: one loopback process added, port freed afterwards, original listening ports unchanged |

### 9.4 Not covered

| Item | Notes |
|---|---|
| Public `wss://` | Not exposed; certificate chain and built-in roots untested; user to decide exposure (see [Roadmap](Roadmap) §4 item 2) |
| Long running | A few minutes only, no soak test |
| Concurrency and load | Not done |

## 10. P0② session daemon and reconnect restore

### 10.1 Change of approach

Original: replay a buffer of recent output and trigger a PTY resize so the program redraws. It depends on "programs redraw on SIGWINCH", an inference, and replaying truncated escape sequences produces garbage.

New: the host parses PTY output live with the `vt100` terminal state machine and on attach sends the restore sequence of the current screen. No dependency on program behavior; a dropped slow client gets the latest full screen on re-attach and cannot desynchronize.

### 10.2 Implementation

| Module | Content |
|---|---|
| `rd-host::session::Session` | PTY and child; blocking reads on a separate thread; parser and subscriber table under one lock; `attach` takes the snapshot and registers the subscription inside it |
| `SessionManager` | Create, query, list, remove sessions |
| Subscriber queue | Bounded queue (256) per subscriber; a full one is dropped, PTY reads unaffected |
| Environment | `TERM=xterm-256color`, `COLORTERM=truecolor` injected |
| Exit handling | Reap the child after EOF and record the exit code; exited sessions can still be attached for the last screen and code |

### 10.3 Automated tests (10, `crates/rd-host/tests/session.rs`)

| Case | Checks |
|---|---|
| `output_streams_and_term_env_is_set` | Output reaches the client; `TERM` correct |
| `input_reaches_the_process` | Input reaches the process |
| `session_survives_detach_and_snapshot_has_output_produced_while_away` | Process alive after 3 s with nobody connected, re-attach snapshot includes output produced meanwhile |
| `fullscreen_app_is_restored_exactly_after_reattach` | With real `less`: the reconnect snapshot fed to a fresh terminal matches an always-connected reference in text, cursor position and alternate screen state; still matches after further actions and a third reconnect |
| `screen_mode_follows_the_program_into_and_out_of_the_alternate_screen` | After the program enters and leaves the alternate screen the snapshot puts the client in the right mode |
| `resize_reaches_the_process` | Resize really reaches the process (`stty size` shows 30 100) |
| `slow_consumer_is_dropped_without_blocking_the_session` | Under a 4 MB flood a non-reading subscriber is dropped, a fast one still sees the end |
| `exit_is_reported_live_and_to_late_attachers` | Exit event and code, including attaching after exit |
| `kill_terminates_the_session` | Terminate a session |
| `manager_lists_and_removes` | Manager |

### 10.4 Defect found by tests

| Item | Content |
|---|---|
| Symptom | The snapshot restored content and cursor, but the client did not enter the alternate screen |
| Root cause | `vt100`'s `state_formatted` contains only content and input modes, not the enter/leave alternate screen sequence (confirmed from source) |
| Impact | Full-screen programs would draw on the main screen and on exit wipe the user's original content |
| Fix | Snapshot prefixed with explicit `ESC[?1049h` (alternate) or `ESC[?1049l` (main) |
| Regression | The `fullscreen_app…` and `screen_mode_follows…` above |

### 10.5 Verification with real CLIs

Tool: `cargo run -p rd-host --example restore_check -- <program>`. Start in a 40×120 PTY with an always-connected reference terminal; compare cell by cell (content, foreground, background, bold, dim, italic, underline, inverse), empty cell equals space. No input is sent to the program; run in a temporary directory, cleaned afterwards.

| Program | Screen type | No-gap control (snapshot + later output vs full output stream) | Reconnect after 2 s | Redraw after resizing to 30×90 and reconnect again |
|---|---|---|---|---|
| claude | Main screen (inline rendering) | 0 differences | 0 differences | Program rewraps to the new width; 0 differences |
| codex | Alternate screen | 0 differences in 3 runs | 0 differences | Program redraws; 0 differences |
| less | Alternate screen | 0 differences | 0 differences | 0 differences |

Investigation record: in an earlier check version codex showed 12 differing cells in "reconnect after 2 s", at a fixed place at the right of the status bar (after `⚠`, counts 1 and 2 with text shifted 1 column). Suspected to be the program updating itself during the unobserved 2 s. To avoid concluding by guess, a "no-gap control" was added: the reference stays connected while a new subscriber attaches, both receive later output; 0 differences in 3 runs. This rules out a snapshot defect and shows the earlier difference was a real update by the program.

Key point: claude renders inline rather than on the alternate screen, exactly the kind of program where "replaying history bytes" fails most easily; the snapshot approach has no problem with it.

### 10.6 Side effects and limits

| Item | Notes |
|---|---|
| codex daemon | Starting codex launches an `app-server-daemon` background process that keeps running after the PTY session ends; a shared component of the local codex install, not handled |
| Trust directory prompt | claude asks whether to trust an unfamiliar folder; the P1 tool registry needs to decide whether to preconfigure |
| Scrollback | The snapshot has only the visible screen; for inline renderers like claude, content scrolled off before attaching does not appear on the client |
| Size policy | With several clients attached, the last attacher's size wins |
| Not wired into the link | Sessions not yet connected to the end-to-end connection of `rd-host`, only library and tests; next define and wire the L3 protocol |

## 11. Android environment and device (2026-12-06)

| Item | Content |
|---|---|
| Licenses | After explicit user authorization I accepted the Android SDK licenses (`sdkmanager --licenses` and `flutter doctor --android-licenses`) |
| SDK | Android SDK 35, 36; Build-Tools 28.0.3, 35.0.0; NDK r28.2; platform-tools 37.0.1 |
| Command line tools | The earlier symlink to the Homebrew directory made `sdkmanager` treat it as SDK root and Flutter report unaccepted licenses; solved by copying the tools into the SDK directory |
| `flutter doctor` | Flutter 3.38.3 and Android toolchain ✓; the Xcode item fails (simulator runtimes), iOS, ignored for now |
| Device | iPlay 50 mini Pro; Android 13 (API 33); primary ABI `arm64-v8a` (also 32-bit `armeabi-v7a`); 1200×1920; `adb` authorized |
| Conclusion | Rust target `aarch64-linux-android` matches the device ABI, no 32-bit target needed |

## 12. L3 terminal protocol and full-stack tests

### 12.1 Added

| Module | Content | Tests |
|---|---|---|
| `rd-core::proto` | `ClientMsg` / `HostMsg`; `MsgConn` adds length prefix and reassembly on Noise fragments, `recv` is cancel safe (usable in `select!`) | 2 |
| `rd-host::config` | Tool registry from built-ins and optional `toml`; validates tool name and non-empty program | 4 |
| `rd-host::handler` | Terminal protocol handling: create, attach, detach, input, resize, kill, list; re-attach automatically with a new snapshot when the subscription channel is closed | below |
| `rd-host::serve_link` | Link main loop and allowlist; the session manager is held by the caller so sessions survive link reconnects | below |

### 12.2 Full-stack integration tests (8, `crates/rd-host/tests/protocol_e2e.rs`)

Real server (in process), real host, real PTY, full Noise link.

| Case | Checks |
|---|---|
| `session_survives_client_disconnect_and_can_be_reattached` | Disconnect without Detach; on a new connection the session remains, re-attach gives the screen and input continues |
| `unlisted_device_is_rejected` | A device not on the allowlist is refused, listed ones work |
| `bad_requests_get_errors_not_crashes` | Unknown tool, nonexistent cwd, input before attach, nonexistent session, repeated Hello all return errors without crashing; tool list has no unregistered entries |
| `wrong_protocol_version_is_refused` | Version mismatch refused |
| `kill_is_reported_as_exit` | `Exited` received after kill |
| `resize_reaches_the_remote_program` | After resize the remote `stty size` is 33 111 |
| `snapshot_larger_than_one_noise_chunk_is_reassembled` | A 500×300 screen snapshot over 100 KB reassembles correctly across Noise fragments |
| `slow_client_under_flood_recovers_by_reconnecting` | 6 MB flood with a non-reading client: in 3 runs the path "server closed the connection" was taken, and after reconnect and re-attach the screen is complete |

### 12.3 Conclusion

The L3 terminal protocol and session daemon are wired into the end-to-end link and pass full-stack tests. Repository tests and clippy pass. Remaining P1 items in [Roadmap](Roadmap).

## 13. P0③ device verification: Flutter + Rust core (the gate)

### 13.1 Conclusion

**The gate passed; the Rust core route (R1) for Android holds.** On an iPlay 50 mini Pro (Android 13, arm64-v8a) Dart calls `rd-core` through flutter_rust_bridge, connects end to end to the server and host on the Mac, runs commands in a real PTY on the host, and after deliberately disconnecting re-attaches over a new connection with the screen restored.

### 13.2 Setup

| Item | Content |
|---|---|
| Project | `apps/rd_app` (Flutter, Android only, package `dev.rustdev.rd_app`); bridge crate `crates/rd-app-bridge` added to the workspace |
| Bridge API | `RdClient.connect(params)` → client; `client.events()` → `Stream<HostEvent>`; synchronous methods `newSession / attach / detach / input / resize / kill / listSessions / listTools / close` |
| Dart wrapper | `lib/remote_terminal.dart`: feeds events to xterm's `Terminal`, returns input and size; streaming UTF-8 decoding so multi-byte characters are not cut by fragments; exponential backoff auto reconnect and re-attach after unexpected disconnect |
| Shared connect function | `rd_core::client::connect_host`, used by bridge, cli and tests |
| Integration | `adb reverse tcp:18443 tcp:18443` so the tablet reaches the Mac server over USB without Wi-Fi |

### 13.3 Device test (`integration_test/remote_terminal_test.dart`)

| Step | Result |
|---|---|
| Dart calls Rust (template test) | ✅ returns `Hello, Tom!` |
| Connect, handshake, tool list | ✅ contains `sh` |
| New session, input `echo hi-$((6*7))` | ✅ xterm buffer shows `hi-42` |
| Deliberate `close()`, reconnect and list sessions | ✅ original session still running |
| Re-attach | ✅ snapshot restores `hi-42` |
| Continue input after reconnect | ✅ `again-2` appears, terminal keeps the output of both commands |

### 13.4 Build problems and root causes

| # | Symptom | Root cause | Handling |
|---|---|---|---|
| 1 | cargokit fails with `E0463: can't find crate for core` | rustup `stable` was stuck at 1.88.0 (installed September 2025), dependency `aes` needs 1.89+ | `rustup update stable` → 1.100.1. cargokit accepts only `stable / beta / nightly` and cannot point at the pinned 1.95 |
| 2 | Same `E0463` after the update | **In the Gradle daemon's PATH `/opt/homebrew/bin` comes first**, so `rustup run stable cargo` resolved to Homebrew cargo and rustc (1.88, no Android std). Confirmed by `/opt/homebrew/Cellar/rust/1.88.0` in the cached `.rustc_info.json` | Modified `apps/rd_app/rust_builder/cargokit/gradle/plugin.gradle` in the repository to put `~/.cargo/bin` first in PATH for cargokit's exec. Affects only this repository. **The file comes from the frb template; rerunning `integrate` overwrites it and it must be patched again** |
| 3 | Host reports `--pin must be hex` after the stack starts | The script slept only 1 s before reading the server public key; a freshly built binary starts slowly, an empty value was read and `--pin` consumed the next argument | Loop until the log appears and check key length |
| 4 | frb codegen reports missing `cargo expand`, missing `freezed` | Pinned 1.95 cannot install the new cargo-expand (needs 1.96+); enums with data need freezed | Install cargo-expand with `stable`; add `freezed`, `freezed_annotation`, `build_runner` |
| 5 | A function with a `StreamSink` parameter cannot also return the client object | frb translates such functions to return only a `Stream` | Two steps: `connect()` returns the client, `events()` the stream; commands sent before the stream is taken wait in a queue, not lost |

### 13.5 Side effects and limits

| Item | Notes |
|---|---|
| Global effect | `rustup update stable` (1.88 → 1.100.1): the default Rust outside the repository is newer too. Homebrew rust 1.88 untouched |
| Integration mode | Host run with `--allow-any`, loopback integration only, never for external deployment |
| Unverified | Auto reconnect after unexpected disconnect (written, not tested by cutting network on device); `wss://`; lock screen and background resume; UI (this round only verified core logic, no UI yet) |

## 14. App UI device verification (screenshots)

Device: iPlay 50 mini Pro (landscape 1920×1200). Taps simulated with `adb`, confirmed by screenshot at each step; integration stack on the Mac reached through `adb reverse`.

### 14.1 Verified

| Step | Result |
|---|---|
| Start | Connect page renders; parameters prefilled by `--dart-define`; local public key shown and copyable |
| Tap connect | Session page, status "connected"; **the `sh #1` left by the earlier integration test is still running on the host** (0 clients attached), so sessions survive across app launches |
| New session | Tool list pops up: claude, codex, sh, shell |
| `sh` session | Terminal rendering, status light, shortcut bar fine; with the soft keyboard up the bar sits right above it |
| Shortcuts | `^C` abandons the line and shows a new prompt; `y n / - \|` typed correctly; tapping Ctrl highlights it blue (armed) |
| Real `claude` | Trust folder prompt, blue highlighted option `❯ No, exit`, bottom hint all render correctly |
| Session end | claude exits because the folder was not trusted, the app shows a red bar "session ended, exit code 1" with correct underline style |
| Back to session list | Triggers detach, session kept |
| Keyboard toggle | Hidden keyboard lets the terminal fill the height, PTY resizes |
| Regression | `integration_test/remote_terminal_test.dart` still passes (`hi-42`, `again-2`) |

### 14.2 Problems found

| Problem | Notes | Handling |
|---|---|---|
| Soft keyboard takes most of the screen | On the landscape tablet only about 8 terminal lines remain, top text cut | Keyboard toggle added; consider not popping the keyboard by default |
| `adb input text` composed into Chinese by the pinyin input | The tablet uses a pinyin input method and treated `hello-from-tablet` as pinyin. Not an app defect; also shows Chinese input and wide character rendering work in the terminal | Automation uses shortcut bar buttons, bypassing the input method |
| "Trust" not tapped | To avoid changing the claude trust configuration of the home directory | None |

### 14.3 Unverified

| Item | Notes |
|---|---|
| Lock screen and background resume | Not tested |
| Release build | Only debug built; `INTERNET` permission added to the main manifest |
| Portrait layout | Only landscape tested |

## 15. Auto reconnect on network loss (device)

### 15.1 Method

Type marker `yn` on the terminal page, kill `rd-server` on the Mac (host process and session untouched), screenshot continuously; then restart the server (same key, pin still valid) and watch whether app and host recover.

### 15.2 Results

| Stage | Result |
|---|---|
| Server killed | App status light turns orange "reconnecting", terminal content kept |
| While reconnecting | Host retries with 1s → 2s → 4s → … → 30s backoff; app backs off likewise |
| Server back | Host reconnects; app reconnects and re-attaches automatically, light back to green "connected" |
| Screen | `RD> yn` restored by the snapshot |

### 15.3 Defect found by the test

| Item | Content |
|---|---|
| Symptom | At the moment of disconnect the screen was covered by a light gray block with `AnyhowException(WebSocket protocol error: Handshake not finished)` and twenty-odd lines of Rust backtrace, gone after a few seconds, looking like a crash |
| Investigation | Device logs had no uncaught exception, so not a crash; average screenshot brightness frame by frame showed only the disconnect frame was light; comparing with code: in the dark theme a SnackBar background is light gray, and `lastError` held the whole exception text put straight into the session page SnackBar |
| Root cause | ① exception text not condensed, backtrace filled the screen; ② `_onClosed` wrote `lastError` before changing state, so when listeners fired the state was not yet "reconnecting" and the "no popup while reconnecting" rule did not filter it |
| Fix | `shortError()`: strip the `AnyhowException(` prefix, keep the first line, limit 160 characters; no popup on the session page while reconnecting; `_onClosed` changes state before writing the error |
| Verification | Repeating the scenario, 8 consecutive frames after disconnect all dark; a single-line `link closed` remained (from write order, fixed in later code; that last fix only passed static checks, not retested on device) |
| Lesson | User-visible error text must be condensed; for screenshot-based automated judgment, a brightness check quickly tells "normal terminal" from "exception overlay" |

### 15.4 Still unverified

| Item | Notes |
|---|---|
| Lock screen and background resume | Not tested |
| Real network switching (Wi-Fi and 4G) | Integration over USB, not involved |
| Public `wss://` | Verify after VPS deployment |

## 16. Server hardening and pairing (deployment gates G1–G5)

### 16.1 Added

| Module | Content |
|---|---|
| `rd-core` | Frame types `Allow`, `PairWindow`; messages `Pair`, `Paired` (appended at the end of enums, existing encoding unchanged); automatic link heartbeat; `client::pair_host` |
| `rd-server` | `Limits` struct (default is the strict production values); pairing checks and window; `IpLimiter`; unauthenticated handshake semaphore; idle timeout; per-device route quota; `--allow-unpaired` for development only |
| `rd-host` | `policy` module: device allowlist (persisted, atomic replace, mode 0600), one-time token `Pairing`; `HostState`; re-declare paired devices on connecting to the server; `--pair`, `--devices`, `SIGUSR1` |
| `rd-app-bridge` | `pair_host`, `parse_pairing_link` (parse and validate `rustdev://pair?…`) |

### 16.2 Tests (27 new, 60 in the repository)

| Location | Cases | Coverage |
|---|---|---|
| `rd-server::tests` (unit) | 2 | `client_ip` trusts the proxy header only on loopback; `IpLimiter` concurrency and rate |
| `rd-server/tests/hardening.rs` | 10 | Pairing admit and refuse, `Allow` only grantable to the sender, window open/close/expiry/limit, window closed when host drops, idle close and Ping keepalive, route quota, handshake slots, 429 vs proxy header, concurrent connection limit |
| `rd-host::policy::tests` | 5 | Deny by default, persist and reload, skip bad lines, token single use and voided by wrong guesses, expiry and reopen |
| `rd-host/tests/protocol_e2e.rs` (4 new) | 4 | Full pairing flow on a strict server, wrong token, repeated wrong guesses void the window, **no re-pairing after a host restart plus a brand new server** |
| `rd-app-bridge` | 2 | Pairing link parsing and rejecting malformed input |

Stability: `hardening.rs` and `protocol_e2e.rs` each run 3–5 times with identical results.

### 16.3 Mutation checks

A test proves it checks a protection only if it fails when the protection is broken:

| Mutation | Result |
|---|---|
| Pairing check always passes | 5 of 10 in `hardening.rs` fail |
| Per-IP concurrency cap disabled | `ip_limiter_caps_concurrency_and_rate` fails |

Both reverted; all pass afterwards.

### 16.4 Omission caught by the compiler

After adding `HostMsg::Paired`, the exhaustive match on `HostMsg` in `rd-app-bridge` failed to compile. Fixed, and pairing wired into the bridge. The bridge's exhaustive matching of protocol enums is a valuable safety net; do not bypass it with wildcard arms.

### 16.5 Differences from the design and limits

| Item | Notes |
|---|---|
| No QR code | The host prints a pairing link pasted into the app; scanning is an input method for later |
| No manual confirmation | The one-time token itself is the authorization, see [Design](Design) §5 |
| Device management | Removing a device means editing the `.devices` file by hand; no CLI tool |
| Server-side revocation | After the host removes a device, pairing state in server memory clears only on restart; harmless since the host decides |
| Token brute force | 128-bit token plus 5 guesses per window is theoretically infeasible; while the window is open the server still routes unfamiliar devices to the host, bounded by IP rate limit and handshake slots |
| `rd-cli` | No pair subcommand yet |

## 17. VPS deployment and public verification

See [VPS deployment](Deployment) §8. Summary: server deployed to the VPS under systemd with resource caps; nginx gained one exact-match extension file, main config unchanged; existing business compared item by item before and after and identical; over `wss://` completed pairing, ran commands, refused unfamiliar devices and token reuse, refused a wrong pin.

### 17.1 Findings

| Item | Content |
|---|---|
| Stale `rd-cli` | `rd-cli` was still the echo-stage implementation and did not match L3, found only this round (no test covered it). Rewritten with `pair` and `smoke` subcommands |
| curl defaults to HTTP/2 | Testing the WebSocket upgrade with it gives 400, easy to misread as an nginx config problem; WebSocket upgrade exists only in HTTP/1.1, with `--http1.1` it returns 101 |
| Local DNS taken over by a proxy | The domain resolves to a fake IP (198.18.x.x) locally but TCP and TLS still connect; built-in root verification passes |

## 18. Tablet pairing and use over the public internet (device)

### 18.1 What was done

| Item | Content |
|---|---|
| Connect page | Paste the pairing link printed by the host → `parse_pairing_link` (Rust parses and validates) → `pair_host` → save connection info → connect. The link is cleared on success, the token is used |
| Path | Tablet → Wi-Fi → internet → `wss://<domain>/rustdev/ws` (nginx) → rd-server on the VPS ← outbound ← rd-host on the Mac. **No `adb reverse`** (removed before the test), the tablet pings the domain directly, about 17 ms |
| Precondition | Fresh install (uninstalled first) to simulate first use; `SIGUSR1` to the host to reopen the pairing window |

### 18.2 Results

| Step | Result |
|---|---|
| Connect page renders, link prefilled, button usable | ✅ |
| Tap "Pair and connect" | ✅ Mac host log: `unknown device … during pairing window` → `paired` → `connected`; VPS server log: device online, offline (pairing connection), online again (normal) |
| Session page | ✅ "connected", listing the ended session left by the earlier smoke test |
| New `sh` session, input through the shortcut bar | ✅ terminal shows `RD> yn/-\|` |
| **TLS root verification on Android** | ✅ built-in roots (webpki-roots + ring) verify the VPS chain, previously only verified on macOS |

### 18.3 Still unverified

| Item | Notes |
|---|---|
| Lock screen and background resume | Not tested |
| Cellular (4G/5G) | Only Wi-Fi |
| Release APK | Debug only |
| Manual paste of the pairing link | Test prefilled with `--dart-define`, real pasting not tested |

## 19. Projects, files and git

### 19.1 Added

| Module | Content | Tests |
|---|---|---|
| `rd-core::proto` | `ListProjects`, `ListDir`, `ReadFile`, `GitStatus`, `GitDiff`, `NewSessionInProject` and replies (appended at the end of enums) | — |
| `rd-host::files` | Path resolution and sensitive list, directory listing, file reading | 6 |
| `rd-host::projects` | Discover projects under roots, resolve project IDs, fetch git summaries concurrently | 3 |
| `rd-host::git` | Read status and diff through the `git` command with timeout and output limit | 5 |
| `rd-host::handler` | Wire the messages above; file operations on blocking threads | 2 full-stack |
| `rd-app-bridge` | Corresponding events and methods | — |
| App | Project list, project detail (files, changes), file viewer, colored diff, "start here" | Device screenshots |

### 19.2 Test highlights

| Case | Checks |
|---|---|
| `rejects_traversal_absolute_and_nul` | `..`, `src/../..`, absolute paths, NUL, `main.rs/../../../x` all rejected |
| `rejects_symlinks_that_escape_the_project` | Symlinks to files outside, the parent directory, `/etc` rejected; links inside the project allowed |
| `sensitive_names_are_denied_even_through_symlinks` | A link named `innocent-name` pointing at `.env` is rejected too; also checks no false positives on `environment.rs`, `keyboard.rs`, `.gitignore`, `.github` |
| `finds_repos_up_to_depth_three_and_skips_noise` | Depth 3 found, depth 4 not scanned; `node_modules`, `target`, hidden directories skipped; nested repositories inside a repository not listed separately |
| `resolve_accepts_known_projects_and_rejects_everything_else` | 10 illegal IDs such as `0:../outside`, `0:/etc`, `1:app`, `-1:app`, symlink to an outside repository all rejected |
| `malicious_repo_config_cannot_run_commands` | **Builds two traps** (external diff driver, fsmonitor hook, both creating marker files); the test first confirms that unprotected git does trigger them, then that our calls do not |
| `projects_files_and_git_end_to_end_and_hostile_inputs_are_refused` | Full flow plus **16 malicious requests**, all errors, with no host absolute path in error text |

### 19.3 Mutation checks

| Mutation | Result |
|---|---|
| Remove `core.fsmonitor=false` | Malicious repository test fails: the fsmonitor hook ran |
| Remove `--no-ext-diff` and `--no-textconv` | Malicious repository test fails: the external diff driver ran |

So these arguments are not redundant: without them, config in an untrusted repository really can run arbitrary commands inside our git calls. Both reverted.

### 19.4 Problems found in testing

| Item | Content |
|---|---|
| Test data | The project had a `.env` not added to git; as an untracked file it correctly showed the project as "modified", contradicting my expectation of a "clean repository". Put `.env` in `.gitignore` (as real projects do) |
| Timing assumption | Terminal output in flight can arrive before `Detached` after sending `Detach`; the test reads until `Detached` |
| Compiler and analyzer | After adding protocol messages, the exhaustive Rust match in `handler.rs` and exhaustive Dart `switch` in `remote_terminal.dart` failed to compile, forcing every new message to be handled |
| Stale document | Opening the then documentation index `docs/README.md` (now the wiki home `Home.md`) in the new file viewer on the tablet showed the [VPS deployment](Deployment) row still said "(pending approval)" though deployment was long done. Fixed |

### 19.5 Device verification (tablet, public wss)

| Step | Result |
|---|---|
| Connect page | With a saved connection the primary "Connect" button is on top, no longer pushed below the screen by the pairing form |
| Project list | Dozens of projects found in the real project directory, showing name, branch, "● modified", last commit summary and relative time; sorted by last commit |
| Repository without commits | Shown correctly, only "modified", no branch or commit info |
| Files tab | Directories first, files with size, "start here" button |
| Changes tab | Raw `git status`; a hint when there are no tracked changes |
| Drill into directories and file viewer | Chinese and monospace fonts render correctly, long lines scroll horizontally |

### 19.6 Unverified and limits

| Item | Notes |
|---|---|
| "Start here" on the tablet | Full-stack test verified the working directory (`pwd` prints the project path), not operated on the tablet |
| Diff coloring on device | The test repository had no tracked changes so no coloring seen; only text verified at unit level |
| Large repository performance | List returned within seconds on a real directory, not quantified; `git status` of huge repositories may hit the 10 s timeout |
| Permission granularity | All paired devices have the same read access |

## 20. Linux arm64 build, device management and lock screen

### 20.1 Cross-compilation

| Approach | Result |
|---|---|
| Local `cargo build --target aarch64-unknown-linux-musl` | ✗ `ring` (TLS crypto) has C and assembly, needs a target C compiler, absent on macOS |
| Native compile in a Docker Ubuntu 24.04 arm64 container | ✅ under 40 s (25 s with cached dependencies); `rd-host` 6.2 MB, dynamic dependencies only libc, libm, libgcc_s; glibc matches Ubuntu 24.04 |

Fixed as `scripts/build-linux-arm64.sh`, `scripts/build-server-vps.sh`, artifacts and `SHA256SUMS` in `dist/` (not in git). The Docker volumes `rd-cargo`, `rd-rustup` are build caches and can be deleted any time.

Note: the hash of `dist/x86_64-linux/rd-server` differs from the one deployed to the VPS because `rd-core` gained project and file messages since deployment; server code and wire format unchanged, **the deployed version keeps working without redeployment**.

### 20.2 End to end in an Ubuntu 24.04 arm64 container (public wss)

| Step | Result |
|---|---|
| Linux host in the container connects to the VPS over `wss://` | ✅ TLS verified with built-in roots, no ca-certificates installed in the container |
| Open pairing window, `rd-cli pair` on the Mac | ✅ |
| `rd-cli smoke`: create a session on Linux and run commands | ✅ connect 221 ms, round trip 425 ms (Linux PTY works) |
| `rd-host devices list`, `remove` in the container | ✅ |
| Same device connects again after revocation | ✅ refused, host log `is not allowed`, host not restarted |

Same system and architecture as the RK3588. Not yet run on a real RK3588.

### 20.3 Device management

| Item | Content |
|---|---|
| `Policy` | Records (mtime, length) of the device file and rereads on `permits` when changed; a missing file is an empty list; on read failure the old list is kept, neither admitting nor clearing; its own writes do not trigger rereads |
| `rd-host devices list` | Shows first 16 characters of the public key, name, pairing time (UTC) |
| `rd-host devices remove <prefix>` | Prefix at least 8 hex characters and uniquely matching, else refused |
| Tests | 3 at policy level (external change takes effect at once and deleting the file revokes all, read failure keeps the old list, revoke by prefix), 1 full-stack (new connection refused after revocation, others unaffected), 1 date formatting; mutation check: without hot reload the policy test fails |
| Test design lesson | The first full-stack test failed: I opened the pairing window so the server would admit, and while open a revoked device counts as unfamiliar, can still handshake and `connect` succeeds. Changed to a server not requiring pairing and no window, isolating the host-side policy |

### 20.4 Lock screen test and side effect

| Item | Content |
|---|---|
| Method | With the tablet in a session, `adb` sent `KEYCODE_SLEEP` to lock for about 100 s while watching the host log |
| Result | **No disconnect in the host log** during the lock, connection held (the tablet was charging, the system entered Dozing but did not cut the network) |
| Not verified | The app screen after wake. The tablet has a lock credential, `deviceLocked=1`, screenshots blocked by the lock screen (0 bytes) |
| **Side effect** | I locked the tablet and it now needs the user's PIN to continue UI testing. I will not and should not try to guess it |
| Afterwards | No more locking the tablet with `adb`; ask the user to be present for lock screen tests |
| Not covered | Whether deep sleep (Doze) without charging cuts the connection; a common problem with long-lived mobile connections |

## 21. Lock screen follow-up and release APK

### 21.1 Lock screen (completed after the user unlocked)

The user unlocked the tablet. The screenshot after unlocking showed the app still on the terminal page, status "connected", with the `ls` the user then typed and its output. Since before the lock the host log had only the `conn 7` connection record, **with no disconnect or reconnect**.

Conclusion: while charging, the connection held through lock and unlock and the session could be typed into directly. Still unverified: whether it is cut in deep sleep (Doze) without charging.

### 21.2 Release APK

| Item | Result |
|---|---|
| Build | `flutter build apk --release --target-platform android-arm64`, 20.8 MB (debug 131 MB) |
| Content | Includes `lib/arm64-v8a/librd_app_bridge.so` (2.9 MB), `libflutter.so`, `libapp.so`; other ABI directories only have small native libraries shipped by plugins, **not our Rust library, so it runs only on arm64 devices** |
| Risk point | The debug `INTERNET` permission came from the debug-only manifest; release relies on the one added to the main manifest. Checked on device: `android.permission.INTERNET: granted=true` |
| Device | Install release after uninstalling debug: starts normally (no DEBUG banner); pasting the prefilled pairing link pairs (host log `paired` → `connected`); connects over public wss and enters a session on Android |
| Cost | Uninstalling debug cleared its saved connection and device key, the device paired again as new (the old debug record remains in the host device file, removable with `rd-host devices remove`) |
| Signing | Signed with the Flutter template default debug key, **only for your own sideloading**, not store-ready; publishing needs your own signing key |

### 21.3 An observation

The user was already using the tablet during testing; a `codex` terminal page I had not tapped appeared, a session the user created. I sent no further input to the device and did not stop the test host, to avoid cutting the session in use.
