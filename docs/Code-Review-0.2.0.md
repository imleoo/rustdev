# 0.2.0 code review

- Scope: `v0.1.1..7ae2d30` (37 files, +1551 / −31), branch `fix/0.2.0-review`, uncommitted.
- Verification: `cargo fmt`, `clippy --workspace -D warnings`, `cargo test --workspace --locked`, `flutter analyze`, `flutter test` (87 tests) all pass; the Android debug build succeeds after the fixes.
- Not verified: notifications on a device, scrollback on a device, the confirmation dialog in the desktop GUI (beyond headless egui tests).

## 1. Fixed

| # | Level | Location | Problem | Fix | Verification |
|---|---|---|---|---|---|
| 1 | P0 | `apps/rd_app/android/app/build.gradle.kts` | `flutter_local_notifications` requires core library desugaring; without it the Android build fails at `checkDebugAarMetadata` | Enable `isCoreLibraryDesugaringEnabled`, add `desugar_jdk_libs:2.1.4` | Rebuilt with it off to confirm failure; with it on, `app-debug.apk` builds |
| 2 | P0 | `rd-host` CLI, `rd-host-tui` | Host-side join confirmation is on by default, but the CLI had no way to confirm and no auto-allow flag, and the TUI showed text with no key, so new devices were all refused after 60 s | CLI gets `--auto-confirm` and prints requests; TUI pops a confirmation box (y allow, n / Esc deny) using the existing "counts only once drawn" mechanism | `a_device_waiting_for_confirmation_pops_a_prompt_and_only_y_allows` |
| 3 | P1 | `wait_device_confirm` in `rd-host/src/lib.rs` | When the same device reconnected while waiting, the second request replaced the first's sender and whichever finished first removed the second's entry, so the dialog vanished and the second connection timed out; with two devices waiting the UI saw only the later one | Merge requests by fingerprint, sharing one `watch` decision; `pending_confirm` always points to the oldest undecided request; removed the detour through the command channel | `reconnecting_while_pending_shares_one_confirmation` (fails on old code), `rejecting_a_device_closes_it_and_the_next_attempt_asks_again` |
| 4 | P1 | `apps/rd_app/lib/main.dart`, `notify.dart` | `main` awaited the notification permission dialog, so on first launch the UI did not appear until the user chose; initialization threw on non-Android platforms and in tests | Request permission after `runApp` without awaiting; no-op off Android; notification failures are only logged | `flutter test` passes |
| 5 | P1 | `remote_terminal.dart` Attached | Reconnecting to the same session kept old local content while the host resent the whole history, so scrolling up showed duplicates | Attached always clears screen and scrollback and rebuilds from the resent history | `重连回同一会话：…不能叠在一起` (old logic yields 2 copies) |
| 6 | P1 | `rd-workbench/src/remote.rs` | When the desktop remote view refreshed the same session, history resent before the snapshot was appended to the live terminal as new output | Drop `Output` between Attached and Snapshot | `history_replayed_before_the_snapshot_is_not_appended_to_the_live_terminal` (fails without the guard) |
| 7 | P1 | `sendComposer` | The compose box always sent `ESC[200~`; programs without bracketed paste showed `^[[200~` as input | Follow the terminal model's `bracketedPasteMode`; without it, separate lines with Enter | Two compose box tests |
| 8 | P2 | `rd-host/src/notify.rs` | The test used `Watcher::real()`, scanning the machine's real `~/.claude/sessions`, so results varied; `seen` only grew; docs claimed "start time and file name" checks that the code did not do | Added `only_claude`; prune records by file path when files disappear, keeping the record on a half-written read (otherwise a notification is missed exactly at the busy→idle write); corrected comments | 2 new tests |
| 9 | P2 | `update.rs` | Any non-403 HTTP status was reported as "GitHub unreachable" (404 when there is no release) | Report `GitHub returned <status>` | Compiles |
| 10 | P2 | Desktop host panel | With the panel collapsed the dialog was invisible and auto-denied after 60 s | Collapsing is not allowed while a device awaits confirmation | Compiles |
| 11 | P2 | `Notifier` tap handling | Nothing read `pendingSession` and the host never sent a session ID, so "tap to return to the session" was false | Removed the dead code; CHANGELOG changed to "tap opens the app" | — |
| 12 | P2 | `website/privacy.html`, `Data-Inventory.md` | Claimed "no personal data sent to third parties", but "check for updates" exposes the IP to GitHub; in-page links were relative paths outside the site | Documented the GitHub request; links changed to absolute GitHub URLs | — |
| 13 | P2 | `docs/Design.md`, `CHANGELOG.md` | Protocol range still said 4..=6; CHANGELOG claimed both TUI and command line had a confirmation entry | Changed to 4..=7, added v7 notes, corrected the description | — |
| 14 | P2 | Device confirmation kept in memory only | After every host restart every device had to be confirmed again, so a reopened laptop was unreachable until someone clicked Allow | Confirmed fingerprints are written to `<key file>.confirmed` (temp file then rename) and read at start | `a_confirmed_device_is_not_asked_again_after_the_host_restarts` |
| 15 | P2 | Notification to session mapping | `SessionWaiting.session` was always `None`, so the session being viewed also raised notifications | Events carry the process ID; the host matches it to a session by session ID (Unix) or Job process list (Windows); no popup when the app is in the foreground viewing that session | `a_pid_is_matched_to_the_host_session_it_runs_in`, `会话在等你：正在前台看着的那个会话不弹通知…` |
| 16 | P2 | Version number | `appVersion`, `Cargo.toml` and `pubspec.yaml` were synced by hand with no guard | Added a test comparing the three | `版本号` test group |

## 2. Not fixed

| # | Problem | Impact | Next step |
|---|---|---|---|
| C | Scrollback replays raw bytes, not screen lines; full-screen TUIs (claude) move the cursor heavily, so history may be misaligned; the 2 MiB cap truncates in the middle and may start with half an escape sequence | History on the phone is unreliable for full-screen programs | Look on a real device first, then decide whether to store by lines; no change without device data |
| E | Windows "which session owns a process" only compiles and has never run (the Windows branch of `owns_pid` uses the Job process list) | Windows hosts may still send no session ID, degrading to one extra notification | Verify on a Windows host |
