# Pre-release check for the first open-source version

Checked 2026-12-19 · baseline `main` @ `f816ada` (clean working tree) · platform macOS arm64 · toolchain Rust 1.95

## 1. Conclusion

**Not ready to release.** Code quality and the test base are adequate; what is missing are the legal and engineering thresholds for an open-source release: 6 blockers, 5 of which can be fixed within half a day. Once fixed it can ship as a **v0.1 preview**; labeling it 1.0 is not recommended, see §5.

| Dimension | Verdict | Evidence |
|---|---|---|
| Secret and privacy leaks | ✅ Pass | The IP, domain and public key from the local `server.yaml` have 0 hits in the working tree and all 47 commits; `.gitignore` covers keys, tokens and the account store; no strings shaped like private keys or API keys |
| Automated tests | ⚠️ One flaky test | Rust 548 pass; Flutter 71 pass; see B4 |
| Static checks | ⚠️ | clippy 0 errors, about 60 warnings; `cargo fmt --check` differs on 44758 lines (repository never formatted); `flutter analyze` 7 infos |
| Dependency security | ❌ | `cargo audit`: 3 vulnerabilities, 24 warnings; see B2 |
| Dependency licenses | ✅ | 818 dependencies, none GPL-only; 6 MPL-2.0 (file-level, not viral); `self_cell` and `r-efi` offer permissive options |
| Server security defaults | ✅ | Routing requires the same account by default; operations console on loopback only; constant-time token comparison; per-IP failure lockout; Host allowlist against DNS rebinding; CSP and `X-Frame-Options`; release app accepts only `wss://` |
| Open-source files | ❌ | No LICENSE, SECURITY, CONTRIBUTING, CHANGELOG |
| CI | ❌ | Only 3 release-triggered packaging pipelines; pushes and PRs run no checks |

## 2. Blockers (must be done before release)

| # | Problem | Evidence | Action | Acceptance |
|---|---|---|---|---|
| B1 | No license: legally nobody else may use, modify or distribute it | No `LICENSE*` at the root; no `license` field in any `Cargo.toml` | Maintainer picks a license (`MIT OR Apache-2.0` recommended, matching the Rust ecosystem and dependencies); add `LICENSE-*`, set `license` in `[workspace.package]` | Every workspace crate has a non-empty `license` in `cargo metadata`; README states the license |
| B2 | 3 disclosed vulnerabilities from one dependency, `serde_json 1.0.154` | RUSTSEC-2026-0649, 0650 (stack overflow on untrusted input), 0659; fixed in ≥1.0.157; rd-server, rd-host and rd-host-ui depend on it | `cargo update -p serde_json`, then full tests | `cargo audit` reports 0 vulnerabilities |
| B3 | Android release signed with the debug certificate; app name `rd_app`; template TODOs remain at `applicationId` and signing | `apps/rd_app/android/app/build.gradle.kts:23,35-37`; `AndroidManifest.xml:4` | Create a release keystore (not committed; `key.properties` already ignored); configure `signingConfigs.release`; set `android:label` to the product name; remove TODO comments | `apksigner verify --print-certs` does not show Android Debug; launcher shows the product name |
| B4 | The release pipeline's test gate fails randomly, and always in release mode | `rd-host/tests/session.rs:209` `slow_consumer_is_dropped_without_blocking_the_session`: 5/5 pass alone in debug; 1 failure and 1 pass in full parallel debug runs; 2/2 failures with `--release` (fails in 0.01 s). All three packaging pipelines run it in their Test step, so a tagged release would be blocked at random | Diagnosis first: after dropping a slow subscriber the host goes through `resync_or_finish`, which is intended, not a product defect. The defect is in the test: a 4 MB flood in 16 KB reads is about the queue depth of 256, so the "fast" subscriber is also dropped if not fast enough. Fix: consume the fast subscriber in its own task, or produce the flood in batches | 20 consecutive `cargo test -p rd-host --test session` and 10 `--release` runs all pass |
| B5 | No vulnerability disclosure channel | No `SECURITY.md` | Write `SECURITY.md`: private reporting, response times, supported versions; enable GitHub private vulnerability reporting | File exists and the GitHub Security tab shows the policy |
| B6 | No PR/push checks; quality relies on local runs only | `.github/workflows/` has only `linux/macos/windows.yml`, all `on: release` | Add `ci.yml`: `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --workspace`, `cargo audit`; Flutter `analyze` and `test`. Needs a one-off `cargo fmt --all` first (separate commit so blame can skip it) | A PR with a deliberate clippy warning is rejected by CI |

## 3. Recommended before v0.1 (P1)

| # | Problem | Evidence | Action |
|---|---|---|---|
| P1-1 | The phone's device private key may be exported by system backup; it is the credential for controlling the host terminal | Key stored at `getApplicationSupportDirectory()/device.key` (`app_env.dart:33-35`); manifest does not set `android:allowBackup`, which defaults to on; the roadmap admits "key in system secure storage" is not done | `allowBackup="false"` plus `dataExtractionRules` excluding `device.key`; move to Android Keystore mid-term |
| P1-2 | Third-party code without attribution | `rd-host-ui/assets/mermaid.min.js` (3.5 MB, mermaid 11.17.2, MIT) committed whole with no license text | Add `THIRD-PARTY-NOTICES`; generate the Rust dependency list with `cargo about` or similar |
| P1-3 | Three different version numbers | Workspace `0.0.1`, `rd_app_bridge 0.1.0`, app `1.0.0+1`; no git tag; no CHANGELOG | Unify on `0.1.0`; tag `v0.1.0`; create `CHANGELOG.md` |
| P1-4 | README written for insiders | Chinese only; no license, no quick start for outsiders, no screenshots; official packages embed the maintainer's `RD_SERVER`/`RD_PIN` (`package-*.sh`), so external users must run their own server and build packages | First screen states what it is, whether you need your own relay, and three steps to run it; link the self-host path to `docs/Deployment.md`; add an English summary |
| P1-5 | Internal review documents will be published with the repository | `docs/Commercial-Product-Review.md` (pricing and conversion strategy), `Acceptance.md`, `P0-Validation-Report.md` | Decide page by page whether to publish or remove; removing `Commercial-Product-Review.md` is recommended |
| P1-6 | Warnings in transitive dependencies | `heapless 0.7.17` (9 unsound advisories) via `postcard`; `glib 0.18.5`, `rand 0.7.3` unsound; `bincode`, `fxhash`, `ttf-parser` and others unmaintained | **Reachability not verified.** First try disabling `postcard` default features; record the rest in the `deny.toml` ignore list with reasons |

## 4. Deferrable (P2)

| Item | Notes |
|---|---|
| About 60 clippy warnings | Concentrated in `rd-host-ui/panes.rs` (11), `widgets.rs` (7), `rd-workbench/workbench.rs` (5); includes 6 uses of deprecated `egui::Id::new` |
| 7 `flutter analyze` infos | `unnecessary_underscores`, `avoid_print` and others |
| Commit metadata | 6 commits use a personal gmail address, the rest GitHub noreply; decide before publishing whether to rewrite |
| Personal path in a test fixture | `rd-host/src/lib.rs:558` contains `D:\Leoobai\rustdev` |
| 132 `unsafe` blocks | Mostly libc, Windows FFI and tests; not audited one by one in this round |

## 5. Why not 1.0

The table comes from the repository's own roadmap and acceptance documents and was not re-verified in this round.

| Unfinished | Source |
|---|---|
| Phone device testing: Markdown editing, landscape and conflict dialog unverified | Roadmap P7 |
| Linux host UI display unverified; Windows ConPTY and tray exit await real devices | Roadmap P6, P8; Known-Limits |
| Session takeover: claude only; cross-user isolation and a full takeover of a real claude unverified | Roadmap P10 |
| Preconditions for open registration on the hosted service: image captcha ❌, alerting ❌, restore drill ❌, SMS template ⏳, privacy policy | Acceptance S4, O5, O6, D4 |
| Protocol is at version 6 with no compatibility promise | Known-Limits |

Publishing the code and operating a hosted service are two different things: the former only needs §2 cleared; gaps in the latter only affect whether to open registration. The README should say "the official relay is invitation only" or "run your own".

## 6. Not done in this round

- No build or test on Linux or Windows (only CI runs them, at release).
- No Android APK build, no real device.
- No cryptography or protocol review, no fuzzing; only the entry points of the Noise usage were read, not line by line.
- The historical secret scan covered only known shapes and the actual values in the local `server.yaml`; no tool such as gitleaks was used.
- No reachability analysis for the `heapless`, `rand` and `glib` warnings from `cargo audit`.

## 7. Commands to reproduce

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets
cargo test --workspace --no-fail-fast
cargo test -q --release -p rd-host --test session slow_consumer   # B4, fails consistently
cargo audit                                                        # B2
(cd apps/rd_app && flutter analyze && flutter test)
```
