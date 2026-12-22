# Open-source release gap assessment (2026-12-20)

Baseline `main` @ `6373c0f`, clean working tree, macOS arm64, Rust 1.95. Supersedes the status judgments in [Release-Readiness-v0.1](Release-Readiness-v0.1) (B1, B2, B3, B5 there are fixed; B6 added CI, but main is currently red). The repository `imleoo/rustdev` **is already PUBLIC**, so "release" below means tagging, publishing release assets and announcing, not first publication.

## 0. Progress (2026-12-21)

| # | Status | What was done / what remains |
|---|---|---|
| B1 24 failing tests | ✅ | `rd-host` test fixtures switched to email sign-in; `cargo test --workspace` 559 pass, and release-mode `rd-host` passes too |
| B2 `cargo fmt` | ✅ | Separate commit; CI `rust` and `flutter` green on `main` |
| B3 private vulnerability reporting | ✅ | Enabled, `enabled: true` |
| B4 version baseline | ✅ | Unified on `0.1.0` (app `0.1.0+1`), CHANGELOG written; tag `v0.1.0` created at `9891d39`; release title marks it a preview (pre-release not ticked, see Release-Candidate) |
| B5 candidate packages | ⚠️ partial | Linux, macOS, Windows and Android built and verified from one SHA and published as a preview release (see [candidate records](Release-Candidate)). **Published without the manual acceptance of steps 2 and 3**: no real-device launch or smoke test on any platform, no launch on a clean macOS; Android signed with a newly generated key, arm64 native libraries only |
| P1-1 phone number leftovers | ✅ | Docs and `server.yaml.example` aligned. The `TencentSms`, `--sms` and `--country-codes` code is **kept** (no entry point reaches it) and documented as inactive; whether to delete it is still your call |
| P1-2 README | ✅ | Rewritten for external users, with screenshots, three-step self-hosting and an English summary |
| P1-3 internal docs | ✅ | `Commercial-Product-Review.md` removed from HEAD; other review documents judged to be engineering records and kept |
| P1-4 community files and settings | ✅ | CONTRIBUTING, CODE_OF_CONDUCT, issue/PR templates; 10 topics; Dependabot security updates on; `main` protected: `rust` and `flutter` must pass to merge a PR, force push and deletion forbidden. `enforce_admins` is `false`, so the owner can still push directly |
| P1-5 third-party notices | ✅ | Full Rust dependency list generated (`scripts/gen-third-party.sh`), app has an "Open-source licenses" page; Mermaid completed to all 112 production dependencies of `mermaid@11.17.2` on npm with their license texts (more than actually bundled into `mermaid.min.js`, erring on the side of more). Remaining limitation: Dart dependency licenses are collected by Flutter inside the app, not in that file |
| P1-6 dependency warnings | ✅ | 24 → 9; see the [dependency advisory log](Dependency-Advisories) |
| P1-7 yanked dependencies | ✅ | 5 upgraded; `ab_glyph` had to be upgraded together (otherwise Linux fails to compile, found only by CI) |
| P2 personal paths | ✅ | Replaced with neutral paths |
| P2 stale branches | ✅ | Only `main` left on the remote |
| P2 commit email | — | Left unchanged as recommended |
| P2 release-mode tests | ✅ | `rd-host` all pass |
| P2 132 `unsafe` | ❌ | Not audited |

Issues found outside the assessment and also fixed: the operations console logged out on refresh; the remote terminal stayed at the wrong row count after the host changed the shared size back to an old value (reproducible on Linux CI); the SHA256SUMS of the Windows candidate used CRLF, so `sha256sum -c` on Linux and macOS reported files not found.

**One failure not reproduced:** in a full test run `external::tests::tools_running_inside_the_hosts_own_sessions_are_never_listed_or_taken_over` failed once (`list_excluding` did not exclude processes inside the host's own PTYs); 45 subsequent whole-suite runs (including under CPU load), 80 single-test runs and many full runs all passed. **Root cause not found.**

## 1. Conclusion

**Cannot release.** 5 blockers, the first 3 left by one commit (`6373c0f`, removing phone sign-in), fixable within half a day together. Once fixed, a `v0.1.0` preview can ship; 1.0 is not recommended (reasons in §5).

| Dimension | Status | Evidence |
|---|---|---|
| Secrets and privacy | ✅ | Of 11 values in `server.yaml`, 10 have 0 hits in the working tree and history; the 11th is a generic user name (6 letters, like root/ubuntu), not sensitive. GitHub secret scanning and push protection are on |
| License | ✅ | `MIT OR Apache-2.0`, `LICENSE-MIT`, `LICENSE-APACHE`, `license` fields on every crate |
| Dependency vulnerabilities | ✅ | `cargo audit` 0 vulnerabilities (`serde_json` already 1.0.157); 24 warnings, see P1-6 |
| clippy | ✅ | Passes with `-D warnings` |
| Flutter | ✅ | `flutter analyze` 0 issues; `flutter test` 71 pass |
| Android | ✅ | Release build fails outright without `key.properties` instead of falling back to debug signing; `device.key` excluded from cloud backup and device transfer |
| Rust tests | ❌ | 24 failures, see B1 |
| Formatting | ❌ | `cargo fmt --check` differs in 12 places, see B2 |
| CI | ❌ | The last 4 `ci` runs on main all failed; last success was `a8a2114` |
| Vulnerability reporting channel | ❌ | See B3 |
| Versions and release assets | ❌ | See B4, B5 |

## 2. Blockers

| # | Problem | Evidence | Action | Acceptance |
|---|---|---|---|---|
| B1 | **24 Rust tests fail**: all 20 of `rd-host` `protocol_e2e` and 4 of `account_e2e` | Root cause: `6373c0f` moved only the `rd-server` fixtures to email; `phone_login` at `crates/rd-host/tests/common/mod.rs:126` still sends `SendCode` with a phone number, the server now returns `MethodUnavailable`, and the `CodeSent` assertion fails. All other targets pass (rd-core 15, rd-host unit 140, all of rd-server, rd-workbench 112, host-ui 96 and so on) | Change `phone_login` and its callers (`account_e2e.rs`, `protocol_e2e.rs`) to email identifiers and rename; follow `rd-server/tests/common` | `cargo test --workspace --no-fail-fast` with 0 failures |
| B2 | **`cargo fmt --check` differs in 12 places** | `rd-workbench/src/remote.rs` 5, `rd-server/src/accounts/mod.rs` 2, `rd-host-ui/src/remote_tests.rs` 2, plus 1 each in 3 other files. fmt is CI's first step, and its failure skips clippy, test and audit, **so CI never ran these commits' tests on Linux** | `cargo fmt --all`, committed separately from B1 | The whole CI `rust` job is green |
| B3 | **The reporting channel `SECURITY.md` points to is not enabled** | `gh api .../private-vulnerability-reporting` returns `enabled: false`; the end of the file itself says a maintainer must enable it | Repository Settings → Code security → enable Private vulnerability reporting | "Report a vulnerability" appears on the Security tab |
| B4 | **No version baseline** | Workspace `0.0.1`, `rd_app_bridge 0.1.0`, app `1.0.0+1`; `git tag` empty; `CHANGELOG.md` only 3 lines of "unreleased" summary; no GitHub Releases | Unify on `0.1.0` (app `0.1.0+1`); write CHANGELOG entries for user-visible changes; tag `v0.1.0` after merge | The three versions agree; tag exists; release is a draft preview |
| B5 | **No release asset has passed acceptance** | `macos.yml` and `linux.yml` have no runs; `windows.yml` only 3 push-triggered runs on 12-18 and 12-19, all failed (still the old trigger); no properly signed Android APK | Follow [Release-Candidate](Release-Candidate) steps 1–3: run the three candidates manually on one SHA, check `BUILD-COMMIT`, SHA-256, real-device smoke tests; sign Android with a release keystore and `apksigner verify` | Candidate record table (SHA, artifact, SHA-256, signing status, acceptor) filled in |

CI can give a trustworthy verdict only after B1 and B2. B5 depends on B1–B4.

## 3. Should be done before release (P1)

| # | Problem | Evidence | Action |
|---|---|---|---|
| P1-1 | Docs and configuration still describe phone sign-in after its removal | 23 places in `docs/Accounts.md`, 13 in `Operations.md`, 4 in `Deployment.md`, and `Design.md` still mention phone numbers, SMS, Tencent Cloud; `server.yaml.example` still has a `tencent` section; `TencentSms` in `sender.rs` and `--sms` remain but nothing reaches them (`Accounts::parse` rejects non-email) | Rewrite docs as "email only" or note it at the top of each page; delete the `tencent` section from `server.yaml.example`; keeping or deleting `TencentSms` is your decision and this assessment does not delete it for you |
| P1-2 | README is for maintainers; outsiders cannot get started | Chinese only; no screenshots; no "three steps to run"; includes internal processes such as wiki sync; official packages embed the maintainer's `RD_SERVER`/`RD_PIN`, so external users must run their own relay and build packages, mentioned only in one sentence at the end | First screen states what it is, that you must run your own relay, and preview status; add the shortest self-host path (link to `Deployment`); add screenshots; add an English summary; move wiki sync into `docs/` |
| P1-3 | Internal review documents are public with the repository | `docs/Commercial-Product-Review.md` contains pricing and paid pilot thresholds; `P0-Validation-Report.md`, `Host-UI-Design-Review.md`, `Acceptance.md` are internal reviews. The repository is public and history already has them; removal affects only HEAD | Decide page by page; removing `Commercial-Product-Review.md` is recommended |
| P1-4 | Community files and repository settings missing | Community profile 57%: no `CONTRIBUTING`, `CODE_OF_CONDUCT`, issue/PR templates; topics empty; Dependabot security updates off; main unprotected, pushes possible with red CI | Add the three files and two templates; add topics; enable Dependabot; require `ci` to merge into main |
| P1-5 | Third-party notices incomplete | `THIRD-PARTY-NOTICES.md` covers only Mermaid and says itself it is not complete. Once binaries with Rust and Flutter dependencies are distributed, MIT/Apache dependencies need attached notices | Export lists with `cargo about` (Rust) and Flutter's `LicenseRegistry`, shipped with installers |
| P1-6 | 24 dependency warnings with no disposition record | 9 advisories on `heapless` pulled in by `postcard`; `glib 0.18.5`, `rand 0.7.3` unsound; `bincode`, `fxhash`, `ttf-parser`, `zvariant` and others unmaintained. **Reachability not verified** | First try removing the `heapless` path via `postcard`; record the rest in `deny.toml`, each with a reason and review date |
| P1-7 | 5 yanked dependency versions | `serde`, `serde_core`, `serde_derive` 1.0.229, `ecdsa` 0.17.0, `owned_ttf_parser` 0.25.1. `cargo update --dry-run` shows compatible patch versions for all (serde 1.0.230, ecdsa 0.17.1, owned_ttf_parser 0.25.3) | `cargo update -p` these 5, then full tests |

## 4. Deferrable (P2)

| Item | Notes |
|---|---|
| Personal path in a test fixture | `rd-host/src/lib.rs:665` contains `D:\Leoobai\rustdev`; replace with a neutral path |
| 13 stale remote branches | `verify/*` and `fix/*` are merged or used up; clean up before release |
| Commit email | 13 commits use a personal gmail. The repository is already public, so rewriting history does not repair privacy and breaks forks and existing PRs; **not recommended** |
| Slow subscriber test in `session.rs` | The previous round recorded a consistent release-mode failure (old B4). Only debug was run this round (11 pass); release not retested |
| 132 `unsafe` | Counted last round, not audited |

## 5. Why not 1.0

From the repository's own Roadmap and Known-Limits, not re-verified in this round.

| Unfinished | Source |
|---|---|
| Phone device testing: Markdown editing, landscape, conflict dialog unverified | Roadmap P7 |
| Linux host UI display unverified; Windows ConPTY and tray exit await devices | Roadmap P6, P8; Known-Limits |
| Session takeover: claude only; cross-user isolation and full takeover of a real claude unverified | Roadmap P10 |
| Precondition for open registration: image captcha not done | Roadmap, risks section |
| Protocol at version 6 with no compatibility promise | Known-Limits |

Open-source code and the official hosted relay are two things. The README must say "the official relay is invitation only; run your own", otherwise external users who install official packages cannot connect.

## 6. Not done in this round

- No Linux, Windows or Android artifacts built, no real devices.
- No gitleaks scan; the actual `server.yaml` values were searched for in the working tree and history instead, covering only those 11 values.
- No cryptography or protocol review, no fuzzing.
- No reachability analysis for the `heapless`, `rand` and `glib` warnings.
- Release-mode tests not rerun.

## 7. Order of work

```
B1 fix fixtures ─┐
B2 cargo fmt ────┼─▶ CI green ─▶ B4 unify versions + CHANGELOG ─▶ B5 candidate acceptance ─▶ tag v0.1.0 draft release
B3 enable private vulnerability reporting (independent, can be done now)
P1-1~P1-7 can run alongside B4; P1-2, P1-3, P1-5 must be done before the public release
```

## 8. Commands to reproduce

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --no-fail-fast          # B1: protocol_e2e and account_e2e fail
cargo audit
cargo update --dry-run -p serde -p serde_core -p serde_derive -p ecdsa -p owned_ttf_parser   # P1-7
(cd apps/rd_app && flutter analyze && flutter test)
gh api repos/imleoo/rustdev/private-vulnerability-reporting   # B3
gh run list --workflow ci.yml --limit 6
```
