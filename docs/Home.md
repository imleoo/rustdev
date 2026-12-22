# RustDev

A phone app that remotely drives the CLI AI coding tools (claude / codex / codebuddy / agy) on a host computer through a public relay server with end-to-end encryption, and browses and edits the git projects and Markdown files on the host. Users sign in with email; a host joins the account with an 8-digit numeric device code.

```mermaid
flowchart LR
    A[Phone app<br/>Flutter + Rust core] -- outbound WSS --> S[rd-server<br/>VPS · accounts · routing]
    H[Host<br/>rd-host / rd-host-ui] -- outbound WSS --> S
    A <-. Noise end-to-end encryption; server forwards ciphertext only .-> H
    H --- T[claude · codex · shell]
```

## Reading by role

| I am | Read first | Then |
|---|---|---|
| A phone user | [User guide](User-Guide) | [Host setup](Host-Setup) §3 |
| A host administrator | [Host setup](Host-Setup) | [User guide](User-Guide) §4, safety notes |
| A service operator | [Operations](Operations) | [VPS deployment](Deployment), [Accounts](Accounts), [Data inventory](Data-Inventory) |
| A developer | [Design and protocol](Design) | [Accounts](Accounts), [Roadmap](Roadmap), [P0 validation report](P0-Validation-Report) |
| Deciding whether it can serve the public | [Operational acceptance](Acceptance) | [Roadmap](Roadmap) |
| Working on the Windows host | [Windows development guide](Windows-Dev), [Windows host](Windows-Host) | |

## Current status (0.4.0, 2026-12-22)

[v0.4.0](https://github.com/imleoo/rustdev/releases/tag/v0.4.0) is a preview: packages are unsigned and not fully verified on real devices. Gaps per roadmap item are in [0.4.0 quality control](QC-0.4.0) §5.

| Capability | Status | Details |
|---|---|---|
| End-to-end encrypted relay, terminal sessions, reconnect with full-screen restore | ✅ | [Design](Design), [P0 report](P0-Validation-Report), [QC 0.4.0](QC-0.4.0) |
| Project and file browsing, git diff | ✅ | [Design](Design) §4.8 |
| Email sign-in and accounts (production relay `b517.com`: open registration) | ✅ | [Accounts](Accounts), [Deployment](Deployment) §10 |
| Phone number (SMS) sign-in | ❌ Removed (2026-12-20); email only | [Accounts](Accounts) |
| New-device confirmation on the host | ⚠️ Terminal UI verified on one device; command-line `rd-host` cannot confirm, only `--auto-confirm` | [QC 0.4.0](QC-0.4.0) |
| Android background connection and local notifications | ⚠️ Verified on one device with a simulated claude status; tapping does not jump to the session; no server push | [QC 0.4.0](QC-0.4.0) |
| Scrollback catch-up and compose box | ⚠️ Verified on one device; pinyin input and voice dictation not tested | [QC 0.4.0](QC-0.4.0) |
| Take over claude sessions from other terminals | ⚠️ Code and UI done; not verified with a real claude | [Session takeover](Session-Takeover), [Takeover validation](Takeover-Validation) |
| Markdown reading and editing | ⚠️ Verified on one device (2026-12-07); "load new version" and Chinese input not tested | [Acceptance](Acceptance) U8 |
| Operations console, daily backup, deploy scripts | ✅ Backups are on the same disk only | [Operations](Operations), [Deployment](Deployment) |
| Public operations console entry (`/rustdev-admin/`, token plus failure lockout) | ✅ Open; IP allowlist off by default | [Deployment](Deployment) §10 |
| Image captcha | ❌ Open registration runs without it | [Deployment](Deployment) §10.5 |
| Host desktop UI (macOS) | ⚠️ State layer tested; button interaction not verified | [Host setup](Host-Setup) §3.1 |
| Windows host | ⚠️ Session tests passed on Windows 11 (2026-12-11); 0.4.0 packages not accepted on a real machine | [Windows host](Windows-Host), [Host verification](Host-Verification-0.4.0) |
| Linux host | ⚠️ 0.4.0 packages built and tested by CI only | [Host verification](Host-Verification-0.4.0) |

## Repository layout

| Directory | Contents |
|---|---|
| `crates/rd-core` | Frames, Noise, links, end-to-end sessions, terminal and account protocol |
| `crates/rd-server` | Relay server: accounts, rate limiting, operations console |
| `crates/rd-host` | Host: PTY sessions, projects and files, account admission; command-line program |
| `crates/rd-host-ui` | Host desktop UI (egui) |
| `crates/rd-cli` | Command-line client for protocol verification and account debugging |
| `crates/rd-app-bridge` | Rust core exposed to Dart through flutter_rust_bridge |
| `apps/rd_app` | Flutter app (Android) |
| `scripts/` | Build, packaging, deployment and wiki sync scripts |
| `docs/` | Sources of this wiki |
| `dist/` | Build outputs, not in git |

## Maintaining these docs

| Item | Notes |
|---|---|
| Source location | `docs/` in the repository; the wiki has no subdirectories, so it is flat and the page name is the file name |
| Link style | `[text](Page-Name)`, without `.md`; cite a section on another page as `[Design](Design) §4.8` |
| Special pages | `Home.md` (home), `_Sidebar.md` (sidebar), `_Footer.md` (footer) |
| Sync to the GitHub wiki | `scripts/sync-wiki.sh <local wiki clone>`; copies only, no commit or push |
| What is authoritative | Code and tests; when a doc disagrees with the implementation, fix the doc and say why |
