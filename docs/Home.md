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

## Current status (2026-12-07)

| Capability | Status | Details |
|---|---|---|
| End-to-end encrypted relay, terminal sessions, reconnect with full-screen restore | ✅ | [Design](Design), [P0 report](P0-Validation-Report) |
| Project and file browsing, git diff | ✅ | [Design](Design) §4.8 |
| Email sign-in and accounts (production was allowlist-only) | ✅ | [Accounts](Accounts), [Acceptance](Acceptance) |
| Phone number (SMS) sign-in | ❌ Removed (2026-12-20); email only | [Accounts](Accounts) |
| Operations console, daily backup, deploy scripts | ✅ | [Operations](Operations), [Deployment](Deployment) |
| Host desktop UI (macOS) | ⚠️ State layer tested; button interaction not verified | [Host setup](Host-Setup) §3.1 |
| Markdown reading and editing | ⚠️ Host side tested; app side not verified on a real device | [User guide](User-Guide) |
| Old public-key pairing | Removed (protocol version 3); "same account" is the only way in | [Accounts](Accounts) §8 |
| Public operations console entry (`/rustdev-admin/`, token plus failure rate limit) | ✅ Open; IP allowlist off by default | [Operations](Operations) §4 |
| Image captcha, open registration | ❌ | [Acceptance](Acceptance) S4 |
| Windows host | ⚠️ Code and compile checks done; not verified on Windows | [Windows development guide](Windows-Dev), [Windows host](Windows-Host) |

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
