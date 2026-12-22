# 0.4.0 quality control and roadmap acceptance

Date 2026-12-22; branch `fix/0.4.0` (uncommitted); measured against [Competitive-Roadmap](Competitive-Roadmap).

## 1. Conclusion

| Item | Conclusion |
|---|---|
| Original 0.4.0 changes | Not releasable: the whole offline push chain did not work; the verification script failed at start; version number not bumped |
| After fixes | Blockers fixed, all automated checks green, main flow passed on one real device |
| 0.3.0 release criteria | Not met: missing lock-screen notifications on 3 brands, real takeover, clean-VPS timing |

## 2. Findings and disposition

| ID | Level | Problem | Disposition |
|---|---|---|---|
| Q-01 | P0 | Offline push did not work: the relay cannot decrypt end-to-end ciphertext; the app never registered for push | Removed entirely; #15 recorded as not done (no ntfy dependency) |
| Q-02 | P1 | One in-app event raised two notifications | Removed with Q-01 |
| Q-03 | P0 | `verify-relay-ciphertext.sh` could not start the service and printed "passed" without checking; the threat model cited it as evidence | Rewritten as a test with a real relay, host and client |
| Q-04 | P1 | `measure-selfhost.sh` deployed to production without confirmation and timed only one step | Requires `--deploy-to <alias>`; times all three steps |
| Q-05 | P2 | #16③ the relay public key was returned but discarded by the app | Shown on the account page |
| Q-06 | P2 | Version still 0.1.1; CHANGELOG sections out of order | Changed to 0.4.0 |
| Q-07 | P2 | A version error test passed only through the fallback branch | Range made relative to `PROTO_VERSION` |
| Q-08 | P1 | #9 requires a foreground service, which the code did not have | Added `KeepAliveService` (`connectedDevice` type) + FlutterEngine cache |
| Q-09 | P1 | Device: no feedback while waiting for confirmation on first connect; tapping again opened another connection | Shows "Connecting… the first connection needs Allow on the computer" and ignores taps meanwhile |
| Q-10 | P2 | Device: a blank screen above history after reconnect | Home the cursor after `clear()` |
| Q-12 | P2 | Android app icon was still the Flutter default | Replaced with the project `>_` icon; `make-icon.py` generates it too; confirmed on the device's app info page |
| Q-11 | P1 | Command-line `rd-host` only prints join requests with no way to allow them; only `--auto-confirm` allows everything | **Not fixed**, see §6 |

Q-09 and Q-10 each have a test that fails on the old code.

## 3. Automated checks

| Check | Result |
|---|---|
| `cargo fmt --check`, `clippy -D warnings` | Passed |
| `cargo test --workspace` | 588 passed, 0 failed |
| `flutter analyze`, `flutter test` | No issues; 106 passed |
| `flutter build apk --debug / --release` (arm64) | Succeeded |
| `cargo audit` | The same 9 accepted warnings as `main` |
| `verify-relay-ciphertext.sh` | Passed |

## 4. Real-device acceptance

Environment: OnePlus 9 Pro (LE2125), Android 14; debug build; relay and TUI host on the local machine through `adb reverse` (USB, loopback network, phone charging).

| Scenario | Result |
|---|---|
| Email sign-in, add host with 8-digit code | Passed |
| TUI host confirms joining; connected after Allow | Passed |
| Hint while waiting for confirmation, repeated taps | Passed (after fix) |
| Paste 110 lines in the compose box and send once | Passed, every line executed |
| Scroll up through history; automatic reconnect and history catch-up after relay restart | Passed (about 1 minute disconnected, 200 lines) |
| Foreground service and persistent notification; "Stop background connection" | Passed |
| busy→idle notification: background, swiped from recents, locked | Passed (simulated claude status file) |
| Tapping the notification | Returns to the page you left, not to the session named by the event |
| Reopen after swiping away | Returns to the previous session page |
| Relay public key on account page vs. server log | Match |

Not tested:

| Item | Reason |
|---|---|
| Pinyin input, voice dictation | Needs a person |
| Background keep-alive under Doze and cellular/Wi-Fi, power use | Cannot be measured over USB loopback |
| Other brands and ROMs | Only one device |
| Real claude notification and takeover (#5, #14) | Takeover ends the original process and consumes API quota |
| Installing and running the release build | The phone already has a 1.0.0 release build, not overwritten |

## 5. Roadmap items

✅ acceptance criteria met; 🟡 code done, criteria not met; ❌ not done. "Carried over" means not retested in this round.

| # | Item | Verdict | Gap | Next step (owner) |
|---|---|---|---|---|
| 1 | Android ABI limit | ✅ carried over | — | — |
| 2 | Comparison table corrections | ✅ carried over | Live page not rechecked | — |
| 3 | Version mismatch error | ✅ | — | — |
| 4 | Project list returns first | 🟡 | No measurement of first screen < 1 s with 210 repositories | Time it (you) |
| 5 | Real claude takeover | ❌ | [Takeover-Validation](Takeover-Validation) not executed | Run it once following the guide (you) |
| 6 | Compose box | 🟡 | Pinyin, dictation | Send one of each on a device (you) |
| 7 | Real-device acceptance sprint | ❌ | Weak network, rotation, small screen, Windows and more | Device + Windows (you) |
| 8 | Scrollback | 🟡 | 5-minute disconnect and 500 lines not tested | Device (you) |
| 9 | Local notifications | 🟡 | Tap does not jump to the session; only one USB device | Decide whether to add the jump (you) |
| 10 | Confirm joining | 🟡 | Command-line host cannot confirm (Q-11) | §6 |
| 11 | Operations hardening | ❌ | No anti-abuse, alerting or restore drill; website `/privacy.html` returns 404 | Provide operator details (you) |
| 12 | Compatibility matrix | ❌ | Empty template | Test and fill in (you) |
| 13 | Check for updates | 🟡 | Manual button only; no 24-hour prompt or switch | Decide on automatic checking (you) |
| 14 | Takeover UI | 🟡 | Only the empty list tested | Depends on #5 (you) |
| 15 | Remote push | ❌ | Decided not to do the ntfy approach this round | — |
| 16 | Verifiable E2E | 🟡 | "Third party reproduces in 30 minutes" not done | Have someone follow the doc (you) |
| 17 | Self-host in 15 minutes | 🟡 | 3 timed runs on a clean VPS | Provide an empty VPS (you) |
| 18 | Multi-session monitoring | ❌ | Scheduled "later" | — |

## 6. Open decisions

| Matter | Options | Recommendation |
|---|---|---|
| Q-11 confirmation on the command-line host | ① `y/n` in the terminal (must handle tty reads suspending a background process) ② add `rd-host confirm <fingerprint>` over local IPC ③ keep as is | ② |
| #9 tapping a notification jumps to the session | ① implement ② change the acceptance wording | ② |
