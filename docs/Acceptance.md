# Operational acceptance

Acceptance criterion: a stranger with the app, without touching public keys or pairing tokens, can register, add their host to their account and remotely manage AI CLIs; the operator can see, limit, disable, restore and audit.

Status: ✅ verified (evidence in parentheses)　⚠️ partial　❌ not done　⏳ needs information from the user

Last checked: 2026-12-07. 141 automated tests in the workspace, all passing: `rd-core` 13, `rd-host` 49 (library 23, account 5, protocol 11, session 10), `rd-host-ui` 9, `rd-server` 70 (library 16, account 23, console 18, hardening 7, relay 6); no `clippy` warnings. After removing the old pairing, all 11 end-to-end host tests use the real account flow. Flutter integration tests need a device and a manually registered test device in the host account, and are not included in this number.

## 1. User journeys

| # | Scenario | Status | Evidence / gap |
|---|---|---|---|
| U1 | Register and sign in with email (phone numbers removed 2026-12-20) | ✅ | Server automated tests (`tests/accounts.rs`); a tablet once signed in by phone number (acceptance at the time, local server + adb reverse, development sender; that entry is removed); **real production email: on 2026-12-07 the operator received a code on their own address on a OnePlus 9 Pro and signed in** (via Resend). |
| U2 | Host joins the account with a device code | ✅ | End-to-end test (`rd-host/tests/account_e2e.rs`); device: the host log printed the code, after entry in the app the host showed "joined", the list showed "My Mac online" |
| U3 | A phone of the same account connects to the host, opens sessions and views projects without pairing | ✅ | Device: tapped the host, entered sessions, created a shell session and ran commands, host log recorded "admitted as account member" with fingerprint. On 2026-12-07 a OnePlus 9 Pro through the production server on the account path, screenshot showed the project list (git projects under home with branch, changes, last commit); files and changes page and opening a session in a project not retested on the account path |
| U4 | See device list and fingerprints on the phone, revoke devices | ⚠️ | Device showed the list and fingerprints matching the host log; rename and remove not clicked on a device (server side tested) |
| U5 | Self-service account deletion | ⚠️ | Server passes; the app has the entry, not tapped on a device |
| U6 | Host UI (`rd-host-ui`): start/stop, 8-digit device code, sign out, settings | ⚠️ | State layer has end-to-end tests (code and countdown, joining, client connect/disconnect, new code after sign out, new code within 30 s after removal on the phone: `account_e2e.rs`); settings read/write and validation unit tested (`settings.rs`); really launched on desktop, connected to the production server and showed the code, Chinese fonts fine. `.app` packaging and ad-hoc signing pass `codesign --verify`, the packaged program connected to production and got a code; in a minimal environment (simulating Finder), before PATH completion only `shell` was registered, after it `claude`, `codex`, `shell`. **Unverified**: button clicks, save and restart of settings, close confirmation, display on Linux, real double-click from Finder (no accessibility permission to click for the user) |
| U7 | Numeric device codes and claim rate limit | ⚠️ | Server tests: digits only, claimable with spaces or hyphens, limits per account and per IP (mutation check: removing the IP check fails the test); **deployed**, a new-identity host connected to production and got `1499 2831`; app numeric keypad field packaged and installed, input not verified on device |
| U9 | Old public-key pairing removed, only "same account" admission remains | ⚠️ | Code and tests: protocol, server, host, CLI, bridge, app all removed (see [Accounts](Accounts) §8); hosts refuse devices the server did not vouch for (`a_host_refuses_devices_the_server_did_not_vouch_for`), without the account system no device can reach another (`without_accounts_no_device_can_route_to_another`), old frames 8/9 treated as unknown types; mutation checks on host admission and server route authorization (all 3 caught). Deployed ([VPS deployment](Deployment) §9.7), new host connected to the new server and stayed in the account. On a OnePlus 9 Pro the new app (protocol 3) connected to the new host: my hosts online, session page "connected", project list, file list and Markdown all work. **Unverified**: numeric keypad code input (no new host added), new session |
| U8 | Markdown reading and editing | ⚠️ | Host side: 5 unit tests plus 1 end-to-end case. **Verified on device (OnePlus 9 Pro, 2026-12-07)**: preview rendering (headings, bold, bordered tables, code blocks, quotes, links, image placeholders, task list checkboxes), source view, unsaved mark and enabled "Save" after editing, conflict dialog on save after the file changed on the host with the Mac file untouched, "Overwrite" replaces the Mac file with phone content, side by side in landscape. **Unverified**: the "Load new version" branch; a human typing with a Chinese input method in the source box (keys injected by adb are scrambled by the pinyin input and do not represent real input); direct save without conflict (tested in Rust, not clicked separately on device)

## 2. Security and abuse prevention

| # | Item | Status | Evidence / gap |
|---|---|---|---|
| S1 | Code single use, 5 minutes, 5 attempts, bound to the address | ✅ | `code_is_single_use_limited_in_attempts_and_expires`, `a_code_for_one_target_cannot_log_in_another` |
| S2 | Cooldown, limits per address and IP, site-wide daily breaker, survive restart | ✅ | `send_limits_*`, `accounts_and_logins_survive_a_server_restart` |
| S3 | Does not reveal whether an address is registered or allowlisted | ✅ | `allowlist_does_not_leak_who_may_register` |
| S4 | Image captcha | ❌ | Precondition for open registration on the public internet |
| S5 | No plaintext phone or email in the store, codes stored as hashes only | ✅ | `the_database_does_not_contain_plain_phone_numbers_or_codes` |
| S6 | Console loopback only, token, Host allowlist against rebinding, no injection surface in front end | ✅ | `tests/admin.rs`: auth and illegal Host, allowed domain only effective when configured, front end uses relative paths |
| S9 | Protection of the console exposed publicly through nginx: token failure limit per source IP, optional IP allowlist | ⚠️ | Limit and Host allowlist have unit and integration tests and mutation checks (all 3 caught); production entry opened and verified from the internet (page 200, no token 401, right token 200, see [VPS deployment](Deployment) §9.6); lockout behavior not rehearsed publicly (would lock the operator); IP allowlist off by default |
| S7 | Established connections dropped immediately after revoke, disable or delete | ✅ | `removing_a_device_*`, `suspending_*`, `deleting_*` |
| S8 | Trust boundary visible to users (fingerprints and privacy note) | ⚠️ | App account page shows fingerprints and a trust sentence; privacy policy ⏳; data inventory in [Data inventory](Data-Inventory) |

## 3. Operations

| # | Item | Status | Evidence / gap |
|---|---|---|---|
| O1 | Overview and Prometheus metrics | ✅ | `metrics_are_exposed_in_prometheus_format` |
| O2 | Look up users, disable, restore, delete, remove devices | ✅ | API tests; verified in real Chrome: login, search, detail, disable and restore, remove device, audit, settings save and error messages; malicious device names shown as text (not executed) |
| O3 | Audit without plaintext contacts, with retention | ✅ | `the_audit_log_*`, `old_audit_events_are_pruned_*` |
| O4 | Change registration policy and caps at runtime, persisted | ✅ | `settings_are_validated_*` |
| O5 | Alert rules and on-call process | ❌ | [Operations](Operations) §6 only gives suggested thresholds |
| O6 | Backup and restore | ⚠️ | Daily automatic backup, 7 kept, backup-now endpoint; automated test starts from a backup in a new directory and verifies accounts and sign-in (`a_backup_restores_into_a_working_service`). Live restore drill and off-site copy ❌ |

## 4. Deployment and real channels

| # | Item | Status | Evidence / gap |
|---|---|---|---|
| D1 | x86_64 server build with TLS client (Docker) | ✅ | `scripts/build-server-vps.sh`, glibc dynamically linked, same version as Ubuntu 24.04 on the VPS |
| D2 | systemd `EnvironmentFile`, data directory permissions | ✅ | Deployed: `secrets.env` 0600, account directory 0700, `pepper` and token 0600, see [VPS deployment](Deployment) §9 |
| D3 | Real email through Resend | ✅ | Sent by the production server through Resend; the operator's real email (allowlisted) received the code and signed in |
| D4 | ~~Real SMS through Tencent Cloud~~ | Cancelled | Phone sign-in removed, SMS no longer integrated |
| D5 | Public end to end (device from registration to terminal) | ⚠️ | Production: email sign-in, host joining by code, phone admission and project list verified; **opening a terminal session in production not clicked on the OnePlus 9 Pro** (verified on the tablet against a local server) |
| D6 | Existing business unaffected by deployment | ✅ | Two deployments (account version, numeric code version): three baseline URLs (home, nonexistent path, an existing business API) 200 200 200 before and after, nginx unchanged |
| D7 | Numeric device code version live | ✅ | 2026-12-07 `deploy-server.sh`: SHA-256 match, service restarted, baseline unchanged; original host reconnected and stayed in the account |
| D8 | Windows host | ⚠️ | Stage 1 done: PowerShell/cmd registration, PATHEXT and `.cmd` shims, Windows path rules, `USERPROFILE`, Windows target `cargo check` passes (`scripts/check-windows.sh`); **no verification on a Windows device**, see [Windows host](Windows-Host) §0 |

## 5. Compliance and support

| # | Item | Status |
|---|---|---|
| C1 | Privacy policy and terms of use | ⏳ needs operator information from you |
| C2 | Account deletion | ✅ entries in server and app |
| P1 | User documentation | ✅ [User guide](User-Guide) updated to the account flow (with the code on 2026-12-07) |
| P2 | Operations manual | ✅ [Operations](Operations) (drill ❌) |
| P3 | Data inventory | ✅ [Data inventory](Data-Inventory) |

## 6. Pass conditions

U1–U8, S4, S8, O2 (browser), D1–D2, D5–D7, C1, P1 all turn ✅; D4 cancelled (email only).

## 7. Defects found and fixed in this round

| Defect | How found | Fix |
|---|---|---|
| On revoking a device the revoked side got no `Close` | Automated test | Revoke and account switch go through `revoke_conns_of`, both ends notified |
| Background tasks held the account store after serve exited, so it could not be reopened | Restart test | Background tasks cancelled with serve |
| Server address written at build time was overridden by settings left by an old version, the app connected to a stale address showing only `link closed` | Device | Release builds use the written address |
| Chinese pinyin input collected letters of device code and email into the candidate bar | Device | Suggestions off; code field uses the `visiblePassword` keyboard |
| In landscape with the soft keyboard, "Add host" dialog content squeezed to zero height | Device screenshot | Dialog scrollable with shorter text |
| One device key keeps one server connection: account requests kicked off the terminal session connection | Design review | App pauses account requests in a session; host service mode requests device codes itself, avoiding a separate `rd-host login` |
| With numeric codes the space shrank to 10⁸ and per-account failure limits cannot stop many accounts guessing in turns | Design review | Added per-IP failure limit (20, cooldown 10 minutes), with tests and mutation check |
| Those per-IP failure records were only added, never removed, growing without bound | Self review (found right after writing) | Records with a time window, expired ones cleared |
| Host UI started from Finder had a minimal PATH and did not find `claude`, `codex` | Design review then measured | At start ask the login shell for the full PATH; in the minimal environment: before only `shell`, after all three |
| Two UI tests changing the `SHELL` variable at once failed occasionally | Self review | Shell path passed as a parameter, tests leave the environment alone |
| Project list immediately said "no git projects found" while the host was still scanning (found by the user on a device) | User feedback | Added a loading spinner, failure message and retry; same for session and tool lists |
| Task list (`- [x]`) checkbox invisible on dark background | Device screenshot | Checkbox color set to match the theme |
| On save conflict the dialog appeared before `_saving` was reset, so choosing "Overwrite" and saving again was blocked by the initial check | Potential problem found reading code | Show the dialog after reset in `finally`. **Note**: I did not reproduce this on a device with the unfixed APK (at the time the soft keyboard and rotation blocked my taps and I mistook it for this), so it is a potential defect, not an observed failure |
| The packaging script took the first 64-hex string in the docs as the server public key, got the SHA-256 of an old binary, and the `.app` pinned a wrong fingerprint and could not connect | Found while organizing docs (the last packaging only checked the process ran, not a real connection) | Read from `server.pin` in `server.yaml` (no longer parsing docs); after repackaging, ran the program inside the `.app` directly, it connected to production and got a code |
| `File` gained a field in the protocol; mixing old and new ends gives obscure decode errors | Design review | `PROTO_VERSION` to 2, old ends get a clear version mismatch; new variants appended at the end of enums |

## 8. Mutation checks

Security-critical logic was broken one by one and tests rerun; all 14 were caught: attempt counter not incrementing, disabled accounts still routable, same-account flag not sent, site breaker letting one extra through, removing another account's device, console not checking token, codes sent to non-allowlisted numbers, device code claim not checking IP cooldown (added 2026-12-07); Host allowlist, failure limit and token comparison of the public console entry (2026-12-07); host admission, server route authorization and open mode switch after removing old pairing (2026-12-07).
