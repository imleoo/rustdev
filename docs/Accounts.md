# Accounts: email sign-up and multiple users

> **Change on 2026-12-20: email sign-in only.** `SendCode`/`Verify` in the server and app no longer accept a phone number as `target` (they return `MethodUnavailable`), and the phone sign-in entry is closed. **Data of existing phone accounts stays in the database** but can no longer be used to sign in. Anything below about "phone sign-up/sending" is historical design that applies only to legacy data; all new sign-ins use email.

Status (2026-12-21): **A1 server, A2 host and A3 app done; A4 deployment live (email channel only).** Production `b517.com` currently has **open registration**, see [VPS deployment](Deployment) §10. Phone and SMS are removed: the `TencentSms`, `--sms` and `--country-codes` code remains, but no request can reach it. Progress in §9; acceptance in [Operational acceptance](Acceptance).

2026-12-06 change: **email** added as a sign-in identifier (sent through Resend; a `target` containing `@` in `SendCode`/`Verify` is an email); account suspension, self-service deletion, audit and the operations console added (see [Operations](Operations)). Phone sign-in was later removed on 2026-12-20 (see the note at the top).

2026-12-07 change: device codes are **8 digits**, with a per-IP limit on failed claims (§5.3); the host has a desktop UI `rd-host-ui` that shows the device code in the window and supports "Sign out" and automatically getting a new code after removal ([Host setup](Host-Setup) §3).

## 1. Goals and scope

| Item | Content |
|---|---|
| Goal | Users sign up and in with email plus a code; each user manages only their own hosts and phones; users never deal with public keys, pairing tokens or pairing links |
| Not in this phase | Password or third-party sign-in, sharing one host with other users, plans and billing |
| Unchanged | Terminal and file content stays end-to-end encrypted; the server still only forwards ciphertext; device keys remain the data plane credential |

## 2. Confirmed decisions (2026-12-06)

| # | Decision | Outcome | Effect |
|---|---|---|---|
| 1 | Trust model | **A: account-hosted + fingerprint display** | The server joins the trust chain, see §3 |
| 2 | Code channel | ~~Tencent Cloud SMS~~ → **email only (Resend)** (changed 2026-12-20) | The SMS template was never approved; phone sign-in is removed and SMS credentials are no longer needed |
| 3 | Registration policy | **Open registration** (live in production since 2026-12-21) | Risk of the email quota being exhausted, see §4 |
| 4 | Old public-key pairing | **Removed** (done 2026-12-07) | Old code, tests and docs deleted, protocol version raised to 3, see §8 |

## 3. Core judgment and trust boundary

**The account layer sits on top; device keys sit underneath.** The email account replaces "identity and authorization"; each device's X25519 key still exists, only it is generated and registered to the account automatically and the user never sees it. It cannot be removed: the Noise handshake and end-to-end encryption depend on it, and removing it would let the server read all terminal content.

| Layer | Before | Target |
|---|---|---|
| User identity | None | Email + email code |
| Authorization | ~~host-local allowlist + pairing token~~ (removed) | The server decides by account: only unrevoked devices of the same account are routed to each other; the host additionally checks the server's claim |
| Device credential | Public keys, tokens, links visible to users | The same device key, generated and registered automatically |
| Data plane | Noise end-to-end encryption | Unchanged |

**Trust boundary of option A (users must be told plainly):** the phone learns host identities from the server's account directory, so **whoever controls the server could in theory add a forged device to an account and read that account's sessions**. Mitigations: the app and host log both show device fingerprints for users who want to compare; option B (confirm on the host when a new device first connects) can be added later. Acceptable for "your own VPS plus a few friends"; a public multi-tenant service must state it in the privacy notice.

## 4. Risks of open registration and preconditions

Anyone can trigger sending email, and **abuse exhausts the free quota, after which nobody receives codes**. Existing protections:

| Protection | Default |
|---|---|
| Per-email cooldown | 1 per 60 seconds |
| Per email | 5 per hour, 10 per day |
| Per IP | 20 per hour |
| **Site-wide daily circuit breaker** | 100 emails (`--email-daily-cap`, also adjustable in the console); beyond it every send is refused; the count is persisted and survives restarts. Resend's free tier is also 100 a day, and when exhausted nobody receives codes |
| Code | 6 digits, valid 5 minutes, at most 5 attempts, single use |
| No disclosure of whether an email is registered | The send endpoint returns exactly the same for new and existing emails |

**Current state: there is no image captcha, yet production has open registration.** If abused, change the registration policy to "allowlist" or "closed" under "Settings" in the console; it takes effect immediately without restart. Until a captcha exists, the operator bears the risk of being open to the public internet.

## 5. Design

### 5.1 Account operations use the existing WebSocket; no new HTTP API

| Point | Notes |
|---|---|
| Why | The device key itself is the credential, and the Noise handshake already proves "this connection holds this key". Account operations bind directly to that proven key, so **nobody can register someone else's public key to squat on it**; no new nginx path, token or session is needed |
| New frames | `Ctl` (device → server, request, `conn_id` as request ID) and `CtlReply` (server → device, reply or push). Payloads are postcard-encoded requests and replies |
| Unregistered devices | May only send `SendCode`, `Verify`, `HostEnroll` and Ping; cannot route |
| Signed-in state | Simply "this key is registered to an account", persisted on the server. No tokens and no session expiry; signing out deletes the registration |
| Routing | `Route(src → dst)` is allowed if and only if both devices are registered and belong to the same account. When allowed, one byte `0x01` is appended to the `ConnOpen` payload meaning "the server claims same account"; the host refuses without it. Only the development flag `--dev-open-routing` omits it |

### 5.2 Requests

| Request | Sender | Effect |
|---|---|---|
| `SendCode{target}` | Unregistered or registered phone | `target` must be an email (contains `@`); anything else returns `MethodUnavailable`. Validates, rate limits, checks the breaker, generates the code and emails it |
| `Verify{target, code, device_name, kind}` | Phone | Checks the code; creates a new account per registration policy; registers this connection's device key to the account |
| `Whoami` / `ListDevices` | Registered device | Account info and device list (name, type, fingerprint, online, whether this device) |
| `RenameDevice` / `RemoveDevice` | Registered device | Only devices of its own account; revoking disconnects that device immediately |
| `Logout` | Registered device | Deletes this device's registration (also what "Sign out" in the host UI does) |
| `DeleteAccount` | Registered device | Deletes the account, all device registrations and sign-in indexes; irreversible |
| `HostEnroll{name}` | Host (unregistered) | Requests an 8-digit device code valid for 10 minutes; keeps the connection waiting to be claimed |
| `ClaimHost{code}` | Phone (registered) | Registers the corresponding host to its account and pushes `HostEnrolled` to the waiting host |

### 5.3 Joining a host (device code flow; no email code on the host)

| Step | Action |
|---|---|
| 1 | The host runs (`rd-host-ui` or `rd-host`); after connecting it sends `Whoami`, and if unregistered sends `HostEnroll` for a device code, shown in the window or log as `1234 5678` with a countdown. Expired codes are replaced automatically |
| 2 | In the signed-in app the user taps "Add host" and enters the code |
| 3 | The server registers the host key to the account and pushes `HostEnrolled` to the host |
| 4 | From then on the host connects out automatically and appears in the app's "Hosts" list |
| 5 | The host sends `Whoami` every 30 seconds to confirm ownership: after removal from the app or console it notices and requests a new code; "Sign out" in the UI sends `Logout` and likewise gets a new code |

`rd-host login` is the manual way, for use only when the service is not running: one key keeps one server connection, so the service and this command would kick each other off.

The device code is **8 digits** (shown as `1234 5678`; spaces and hyphens are ignored when claiming). The code space is only 10⁸, so failed claims are limited:

| Limit | Value | Notes |
|---|---|---|
| Per account | 5 failures, 10-minute cooldown | During cooldown even the correct code is refused |
| Per IP | 20 failures (configurable `claim_ip_max_failures`), 10-minute cooldown | Stops several accounts guessing in turn from one IP; IP from the reverse proxy's `X-Real-IP` |
| Lifetime | 10 minutes, single use, requesting a new one voids the old | |
| Residual risk | An attacker guesses with many accounts and IPs and happens to hit a live code | The attacker's account gains terminal access to that host. Existing mitigations: registration is bounded by the email cap; the host UI shows the joined account and can "Sign out" at any time. Stronger would be a confirmation popup on the host (show the requesting account, effective only after Allow); not done |

### 5.4 Storage

| Item | Notes |
|---|---|
| Engine | `redb` 5.0.1: pure Rust, embedded, ACID, no C compiler needed, so cross-compiling to the VPS is straightforward (SQLite and the TLS library `ring` both need one). Requires Rust 1.90; the pinned 1.95 qualifies |
| Tables | `users`, `contact_index` (email hash → user; legacy phone account hashes too), `devices` (public key → device), `otp`, `send_log` (rate limiting and breaker, kept 2 days), `meta`, `audit` (kept 30 days by default), `kv` (settings saved by the console) |
| Email | Lowercased; stored as HMAC-SHA256(pepper, normalized identifier) for lookup plus a mask (`a***@example.com`) for display. The pepper is a separate 0600 file, not stored with the database. Legacy phone accounts (E.164 normalized, masks like `138****8000`) keep their data and cannot sign in; **phone numbers have very low entropy, so their hashes are defense in depth only and not anonymization** |
| Codes | Only HMAC hashes; constant-time comparison; the attempt count is incremented and persisted before comparing, against concurrent brute force |
| Device codes and claim failure counters | Memory only (counted per account and per IP), 10 minutes, gone on restart |

### 5.5 Code senders

Abstracted as `CodeSender`: `DevSender` (writes codes to the log, for development and tests, forbidden in production), `ResendEmail` (email via Resend's HTTP API), `TencentSms` (Tencent Cloud SMS with TC3-HMAC-SHA256 signing; **code kept, no entry point reaches it, never actually sent**). Credentials go in the systemd `EnvironmentFile` (0600), not the repository.

### 5.6 Host side

The host accepts only peers whose `ConnOpen` carries `0x01` (server claims same account) and records the peer's device fingerprint in the log and UI; connections without it are closed, and there is no other way in. The host itself must also be registered to an account: service mode requests a device code automatically, with no need to run `rd-host login`.

## 6. Build impact

| Item | Notes |
|---|---|
| Storage | `redb` is pure Rust, no impact |
| HTTPS for email | Needs a TLS client; rustls + `ring` contain C code, so the VPS build now builds x86_64 (glibc) in Docker, see `scripts/build-server-vps.sh` |

## 7. Items you must confirm or complete yourself

| Item | Notes |
|---|---|
| Compliance | Email (and legacy phone numbers in the store) is personal information: public multi-user use needs a privacy policy, user consent, data minimization and account deletion. For yourself and a few friends this can be light, but the data layer is designed for it to avoid rework |
| Before public registration | Add an image captcha first, see §4 |

## 8. Removal of the old mode (A6, done 2026-12-07)

Executed at the user's explicit request. Removed:

| Layer | Removed |
|---|---|
| Protocol | `Allow` (8) and `PairWindow` (9) frames, numbers reserved and unused; the `Pair` and `Paired` messages; protocol version 2→3 |
| server | In-memory pairing relations and pairing windows, `max_pair_window`; `require_pairing` renamed `require_account` (disabling only for development tests); `--allow-unpaired` renamed `--dev-open-routing`; error text `not paired` became `not allowed` |
| Host | `policy.rs` (device allowlist file) and `Pairing`, tokens and windows, `--pair`, `--allow`, `--allow-any`, `--devices`, `rd-host devices`, `SIGUSR1`; `--trust-accounts` became the default (still accepted, only says it can be dropped) |
| Command line and bridge | `rd-cli pair`, `pair_host`, pairing link parsing |
| App | The "Paste pairing link" page and all entry points |
| Tests | 5 pairing-related host e2e tests, 5 server hardening tests, 1 old-mode coexistence test, 2 bridge tests; host e2e tests now all go through the real account flow |

After removal there is one way in: same account. A leftover `host.devices` file on disk is no longer read and can be deleted.

## 9. Phases and progress

| Phase | Deliverables | Acceptance | Status |
|---|---|---|---|
| A1 | server: storage, email normalization (phone removed 2026-12-20), codes, rate limiting and breaker, senders (dev, Resend; Tencent code kept disabled), `Ctl` frames, device registration/list/revoke, routing by account, host device code flow (digits, limited per account and IP), suspension and deletion, audit, daily backup, operations console | `tests/accounts.rs` (24), `tests/admin.rs` (15); all 8 mutation checks on security-critical logic caught ([Acceptance](Acceptance) §8) | ✅ |
| A2 | host: `rd-host login`, account admission, fingerprint logging, state and commands (sign out, new code, periodic ownership check), desktop UI `rd-host-ui` | `rd-host/tests/account_e2e.rs` (5): join by device code, same-account connection without pairing, other account refused, host refuses devices the server does not vouch for, revocation disconnects, state follows join, sign out and removal | ✅ UI button interaction not automated |
| A3 | App: sign-in (email), My hosts, Add host (numeric keypad), Account and devices (fingerprint, rename, remove, sign out, delete) | Devices (tablet and OnePlus 9 Pro): sign in, add host by code, open session, view project | ✅ Rename, remove, sign out and delete not tapped on a device |
| A4 | Deployment: Docker build, systemd environment file, deploy script (baseline comparison and automatic rollback), email channel | Public end to end; existing services compared before and after | ✅ Email live, operator email signed in on a device; SMS no longer planned |
| A5 | Image captcha, host confirmation (option B: popup on the host before accepting a join request), persistent audit view | As needed | ⏳ None done (the console already has an audit view) |
| A6 | Remove old mode | 141 workspace tests pass; mutation checks on host admission and server route authorization | ✅ 2026-12-07 |
