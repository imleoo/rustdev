# Data inventory (factual basis for a privacy policy and compliance questions)

This document only states what the system actually collects, stores and sends. **It is not a privacy policy**: the operating entity, contact, jurisdiction and terms of service must be provided by you and confirmed by you or legal counsel.

## 1. Data stored by the server

| Data | Where | Form | Retention | Purpose |
|---|---|---|---|---|
| Email (and legacy phone numbers) | Account store | Only an HMAC-SHA256 hash (the `pepper` key is stored separately) and a mask (`a***@example.com`; legacy phone numbers like `138****8000`) | Until account deletion | Account lookup at sign-in; the mask is shown in the UI. Hashing is not anonymization: the space of legacy phone numbers is small, so whoever holds the `pepper` can brute-force them. No new phone numbers are collected since 2026-12-20 |
| Device public key, name, type, registration time | Account store | Plaintext | Until the device is removed or the account deleted | Decides which devices may connect to each other |
| Verification codes | Account store | HMAC hash only | Valid 5 minutes; deleted when used, expired or out of attempts | Sign-in check |
| Send records (target hash, source IP, channel, time) | Account store | Target hashed, IP plaintext | Rolling 2 days | Rate limiting and site-wide circuit breaker |
| Audit events (type, masked contact, source IP, note) | Account store | Masked; IP plaintext | 30 days by default, then purged automatically | Operator troubleshooting and abuse handling |
| Account suspension reason | Account store | Text entered by the operator | Until restored or deleted | Operations record |
| Host device codes and failed claim counters (per account, per IP) | Memory only | Device code and IP in plaintext | Code 10 minutes; failure counters use a window of at most 10 minutes and reset on restart | Host joining an account; limits guessing |
| Runtime log | systemd journal | First 16 characters of device public keys, event text; reasons for failed code delivery | Depends on system log rotation | Troubleshooting. `--email dev` writes codes into the log and is forbidden in production |

## 2. Data the server does **not** store and cannot see

Terminal input and output, project file contents, git diffs, and any path on the host: all are end-to-end encrypted between devices, and the server only forwards ciphertext.

## 3. Data sent to third parties

| Third party | What is sent | Trigger |
|---|---|---|
| Resend (email) | Recipient address, verification email body | A user requests an email code |
| GitHub (api.github.com), only builds without an update key | The request itself: source IP and User-Agent (`rustdev-app/version` or `rustdev-host/version`); no account, email or device information | Only when the user taps "Check for updates" in the app or host UI; never automatically in the background |
| The relay's web server (`/rustdev/update/`), builds with an update key | The request itself: source IP and User-Agent | At start-up, every few hours, and on "Check for updates" |
| GitHub Releases (github.com and its download host), builds with an update key, only when the relay cannot serve the update | The request itself: source IP and User-Agent | Same times as the relay check, including in the background |
| Anthropic (api.anthropic.com) and OpenAI (chatgpt.com), from the host | The tool's own sign-in token already stored on that machine, to read subscription usage | Every few minutes while the desktop host window program runs; on hosts without it, only while a phone is showing the session list. Tokens never leave the host towards RustDev devices or servers: the phone receives percentages, reset times and plan names |
| ~~Tencent Cloud SMS~~ | Nothing (phone sign-in was removed on 2026-12-20; no data is sent to this service) | — |

## 4. Data stored locally on host and phone

| Data | Where | Contents | Notes |
|---|---|---|---|
| Host identity key `host.key` | macOS `~/Library/Application Support/RustDev/`, Linux `~/.config/rustdev/` (command-line version: `--key`) | X25519 private and public key | Mode 0600 (Unix); losing it means a new identity and rejoining the account |
| `host.devices` left by old versions | Same | Public keys, times and names of paired devices | Old pairing was removed; no longer read or written; safe to delete |
| UI settings `host.toml` | Same | Server address and fingerprint, device name, opened projects (opaque ID and local path), discovery roots for the phone (home directory switch and extra directories), autostart flag | Contains no credentials; project paths stay on the host |
| Host log | Terminal or system log | First 16 characters and fingerprint of device public keys, connects and disconnects, device code events; on Markdown save, the project's opaque ID, relative path and byte count | Terminal and file contents are **not** logged |
| "Recent activity" in the host UI | Memory only | Up to 50 events, including device fingerprints | Gone when the window closes |
| Phone app | App-private storage and secure storage | Device key (secure storage protected by Android Keystore), saved settings. Sign-in state is not local; it is the device registration on the server | Actual secure storage reads and writes are not verified on a real device |

## 5. How user rights are exercised

| Request | How |
|---|---|
| Sign out | App "Account and devices" → sign out (removes this device's registration); on the host, "Sign out" in the window |
| Delete account and data | App "Account and devices" → delete account, or delete it in the operations console. Removes the account, all device registrations and verification codes; audit events expire with their retention period |
| See my devices | App "Account and devices" |
| Export | Not available |

## 6. Trust boundary (must be explained to users)

In account mode, the server's account directory decides which devices belong to the same account. Whoever controls the server could in theory register a forged device on an account and use it to connect to that account's hosts. Mitigations: the app and host log both show device public key fingerprints, so users who care can compare them; "a new device must be confirmed on the host at first connection" can be added later. In addition, the host device code is only 8 digits, protected by failure limits and a 10-minute lifetime, so in extreme cases it could be guessed; see [Accounts](Accounts) §5.3.
