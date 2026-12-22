# 0.1.1 code review

- Scope: uncommitted working tree changes relative to `v0.1.0` (baseline `1483d28`), 10 files, +172 / −64. 0.1.1 not yet committed or tagged.
- Verification: `cargo test -p rd-core --lib client` and `cargo test -p rd-host --lib projects` pass; e2e and Flutter tests not run.
- Measured against: items 1–4 of [Competitive-Roadmap](Competitive-Roadmap) (the 0.1.1 scope).

## 1. Conclusion

| Roadmap item | Change | Verdict |
|---|---|---|
| 1 Android `abiFilters` | `build.gradle.kts` allows arm64-v8a only | Pass |
| 2 Comparison table correction | Changed the Claude push cell (README, both website languages, `gen-compare.py`) | To confirm: no source |
| 3 Version mismatch error | `client.rs` decides which side to upgrade from the version range | **Fail**: direction reversed (P0) |
| 4 Project list returns first | `ListProjects` sends a skeleton first, fills git info in the background | **Fail**: blocking + unbounded (P0/P1) |

## 2. Findings

| # | Level | Location | Problem | Fix | Acceptance |
|---|---|---|---|---|---|
| 1 | P0 | `version_mismatch_error` in `crates/rd-core/src/client.rs` | Message direction reversed, and a unit test locks in the error | See §3.1 | One case per direction asserting which side to upgrade; must fail on the old code |
| 2 | P0 | `ListProjects` branch in `crates/rd-host/src/handler.rs`; `collect` in `projects.rs` | Synchronous `scan()` runs in async context | See §3.2 | Terminal output not stalled with a slow directory; one scan per request |
| 3 | P1 | `ListProjects` branch in `handler.rs` | Background fill is `tokio::spawn`ed on every request with no limit, no dedup, no cancel on disconnect | Keep at most one fill task per connection, a new request cancels the old; cancel on disconnect | 20 rapid `ListProjects` leave at most 1 fill running |
| 4 | P1 | `list_skeleton` in `projects.rs`; `apps/rd_app/lib/remote_terminal.dart:249` | Skeleton has `dirty: false`, meaning "clean"; the app drops the spinner on the first message and replaces the whole list, so branch and change markers blink off on refresh | Until the second message arrives, do not overwrite existing values with skeleton git fields | Shown branches do not vanish on pull to refresh |
| 5 | P1 | `crates/rd-host/tests/protocol_e2e.rs` | Core behavior untested | Add three: first message has empty git fields; first arrives before second; a slow repository does not block the first | All three fail on the old implementation |
| 6 | P2 | `Cargo.toml`, `apps/rd_app/pubspec.yaml`, `CHANGELOG.md`, README/website maturity cells | Version still 0.1.0, no 0.1.1 CHANGELOG entry | Bump to 0.1.1 and write the entry before release | `grep` finds no 0.1.0 references (download links excepted) |
| 7 | P2 | README, `website/index.html`, `website/en/index.html`, `scripts/gen-compare.py` | The Claude push cell "Yes (pushed when a task finishes or needs a decision)" has no source in the repository | Confirm against official docs and record the source in the commit message; the roadmap already says "needs your confirmation before publishing" | A citable source |
| 8 | P2 | `build.gradle.kts` | Cannot install on x86_64 emulators; `--split-per-abi` later would conflict with `abiFilters` | No change; note in Known-Limits | — |
| 9 | P2 | `crates/rd-host/src/local.rs:281` | The local channel's refusal text uses a single-number format the client cannot parse, so it falls back to a neutral message | No change; acceptable | — |

## 3. Key problems

### 3.1 Version mismatch message (#1)

The host refuses only when the client version is outside `MIN_PROTO_VERSION..=PROTO_VERSION` (`handler.rs:44`), so a client reaching this function is necessarily outside the range and the "inside the range but refused" branch is unreachable.

| Case | Should say | Currently says |
|---|---|---|
| Client version > upper bound (host too old, most common) | Upgrade the host | "App version too new… please upgrade the app" |
| Client version < lower bound (app too old) | Upgrade the app | "App version too new… please upgrade the app" |
| Range contains client version | Cannot happen | "Host version too old" |

- v0.1.0 was right for the most common case ("host version too old"); this change broke it.
- The second unit test uses `1..=2` against `PROTO_VERSION=6`, i.e. host too old, yet asserts "please upgrade the app".
- Fix: `PROTO_VERSION > hi` → upgrade the host; `PROTO_VERSION < lo` → upgrade the app; parse failure → neutral message (kept).

### 3.2 Blocking scan (#2)

- The old implementation ran `scan()` in `spawn_blocking`. Now `list_skeleton` calls `collect` directly in the connection loop, and `list_full` calls it directly inside a `tokio::spawn` task.
- `scan` visits up to 20000 directories (`MAX_VISITED`); on network drives or cold caches it stalls that connection's terminal output and occupies a runtime worker.
- Skeleton and full list each scan once, two scans in total.
- Fix: run `collect` entirely in `spawn_blocking`; share one scan result between skeleton and full list.

## 4. Passed

- `abiFilters` agrees with the `--target-platform android-arm64` build in `docs/Design.md`; the download page and README already say "arm64 only".
- `OpenProject` and `CloseProject` still return the full list, unchanged.
- The test fixture `ask_projects_full` would time out on the old implementation waiting for the second message, so it is not an empty test.
- `remote_e2e.rs` now waits for git info to fill in, matching the two-stage behavior.
- Parse failure falls back to a neutral message and does not mislead.

## 5. Pre-release checklist

| Step | Acceptance |
|---|---|
| Fix #1 and #2, add the tests of #5 | `cargo test --workspace` passes; new tests fail on the old implementation |
| Fix #3 and #4 | Manual: on a host with 200+ repositories, first screen < 1 s, branch and change markers appear progressively and do not blink on refresh |
| Confirm the source for #7 | Commit message records it |
| #6 unify versions and write CHANGELOG | Build artifacts report 0.1.1 |

## 6. Re-review (after fixes)

Verification: `cargo fmt --check` and `clippy -D warnings` (rd-core, rd-host, rd-workbench) pass; `cargo test -p rd-core -p rd-host` and `remote_e2e` in `rd-workbench` all pass, including the new `project_list_arrives_as_skeleton_then_filled`. Flutter tests not run.

### 6.1 Status of the original findings

| # | Status | Notes |
|---|---|---|
| 1 | Closed | Compares `PROTO_VERSION` with `lo` and `hi`, one unit test per direction |
| 2 | Partial | Scan moved into `spawn_blocking`, one scan shared by skeleton and full list; remainder in N1 |
| 3 | Partial | One fill task per connection, new request cancels the old, cancel on connection end; remainder in N2, and no test |
| 4 | Partial | App merges old values; remainder in N3, N4 |
| 5 | Partial | Added "skeleton before full"; "slow repository does not block the first", cancel and dedup still untested |
| 6 | Partial | Workspace, app, `Cargo.lock` and CHANGELOG bumped; remainder in N5, N6 |
| 7 | Closed | CHANGELOG records the source (official docs, Mobile push notifications section); not checked in this round |
| 8 | Closed | Written into `Remote-Dev-Known-Limits.md` |

### 6.2 Newly found gaps

| # | Level | Location | Problem | Fix | Acceptance |
|---|---|---|---|---|---|
| N1 | P1 | `ListProjects` branch of `loop_messages` in `handler.rs` | `collect_blocking(...).await` is awaited inline in the recv branch of `select!`: no thread is held, but the connection's loop stops during the scan, queuing terminal output and other requests (reply channel capacity 32) | Put `collect_blocking`, sending the skeleton and `list_full` into the fill task and send in order through `notices`; cancel then covers the scan too | Terminal output on the same connection is not delayed while a scan is stuck |
| N2 | P1 | `OpenProject`, `CloseProject` in `handle_slow` of `handler.rs` | Each runs its own `list_full` uncoordinated with the fill task: an old fill arriving after `CloseProject` pushes the closed project back to the phone | Cancel the fill on open/close, or let fill own these list pushes | Test: close a project during fill; the last `Projects` does not contain it |
| N3 | P1 | `_mergeProjects` in `remote_terminal.dart` | New merge logic has no Dart test | Add to `remote_terminal_test.dart`: skeleton does not overwrite existing branch and change markers; full list overwrites normally; closed projects do not linger | Three cases; the first fails without the merge |
| N4 | P2 | `crates/rd-workbench/src/remote.rs:940` | Desktop workbench still replaces wholesale on `Projects`, so markers blink on refresh too | Keep old values likewise, or decide it is acceptable | No blink on desktop refresh |
| N5 | **P0 (release process)** | `scripts/gen-site-downloads.py:28,39` | File names hard-coded as `RustDev-Android-0.1.0.apk` and `rustdev-host_0.1.0-1_amd64.deb`; running for `v0.1.1` reports missing assets and exits, so the website download section cannot be updated | Build file names from the tag without `v` | Download section generates for a v0.1.1 release |
| N6 | P2 | `THIRD-PARTY-NOTICES.md:10665`, `apps/rd_app/assets/licenses/rust-third-party.txt:3109` | Our own crates still listed as 0.1.0 (shown on the app's license page) | Regenerate with cargo-about before release | Neither lists our crates as 0.1.0 |
| N7 | P2 | `README.md:16,128`; maturity cells on both website pages | README status line still says "preview 0.1.0" while the comparison cell says 0.1.1; download links still point at v0.1.0 before release | Update the status line and download section when releasing v0.1.1 | Consistent version everywhere |
| N8 | P3 | `scripts/windows/installer.iss:9` | Default version `0.1.0`; the packaging script overrides it, only standalone runs are affected | Change to `0.1.1` | — |
| N9 | P3 | `docs/Competitive-Roadmap.md` | The four 0.1.1 items not marked done | Mark at release | — |

### 6.3 Fix results

| # | Status | What was done and verified |
|---|---|---|
| N1 | Fixed | Scan, skeleton and `list_full` all moved into the fill task, sent in order through `notices`; the connection loop no longer waits for the scan. **No deterministic test**: slowing the scan requires creating 20,000 directories with unstable timing; accepted |
| N2 | Fixed | `OpenProject`, `CloseProject` cancel the fill first. `fill_tests::opening_or_closing_a_project_cancels_the_running_fill` in `handler.rs` tests `handle_slow` directly; removing either cancel makes it fail. The e2e `closing_a_project_during_fill_does_not_resurrect_it` now uses a real `CloseProject`, but which of fill and close finishes first is nondeterministic and it still passes without the cancel, so it is only an integration smoke test |
| N3 | Fixed | Three cases in `remote_terminal_test.dart`; fail without the merge |
| N4 | Fixed | `merge_projects` in `rd-workbench` with two unit tests; both fail without the merge |
| Extra test | Done | `repeated_list_projects_keeps_only_one_fill_running`: 40 rapid `ListProjects`; without the cancel it receives 40 full lists and fails |
| N5 | Fixed | `gen-site-downloads.py` fills the version from the tag |
| N6 | Fixed | Our crates changed to 0.1.1 in both notice files |
| N8, N9 | Fixed | `installer.iss` default is 0.1.1; the four 0.1.1 roadmap items marked ✅ |
| N7 | Kept | README and website download links and file names still point at v0.1.0, which is correct: update with `gen-site-downloads.sh v0.1.1` after the v0.1.1 release is published |

Verification: `cargo fmt --check`, `cargo clippy --workspace --all-targets -D warnings`, `cargo test --workspace` (all pass); `flutter analyze` clean, `flutter test` all pass.
