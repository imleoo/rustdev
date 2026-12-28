<p align="center">
  <img src="crates/rd-host-ui/assets/app-icon.png" alt="RustDev logo" width="128" height="128">
</p>

<h1 align="center">RustDev</h1>

<p align="center">
  Continue your CLI AI coding sessions from your phone<br>
  <a href="https://github.com/imleoo/rustdev/releases/tag/v0.4.2">Download</a> ·
  <a href="https://b517.com/">Website</a> ·
  <a href="README.zh-CN.md">简体中文</a>
</p>

English | [简体中文](README.zh-CN.md)

Step away from your computer and keep driving the CLI AI coding session running on it (claude / codex / codebuddy / agy) from your phone, review the project and its Git changes, and edit Markdown. Traffic between phone and computer is end-to-end encrypted through a relay server, which **only forwards ciphertext and cannot see terminal content**.

> **Preview `0.4.2`.** The phone client is Android only. The packages have **not been fully verified on real devices and are not code-signed or notarized**, so treat them as a trial. See [Known limits](docs/Remote-Dev-Known-Limits.md).

| Phone: sessions | Phone: terminal | Desktop host |
|---|---|---|
| <img src="website/assets/img/phone-sessions.webp" width="220"> | <img src="website/assets/img/phone-terminal.webp" width="220"> | <img src="website/assets/img/host-desktop.webp" width="420"> |

The screenshots show demo data. Phone screenshots are rendered from the real app pages rather than captured on a device.

## Download

Get the packages from **[Releases · v0.4.2](https://github.com/imleoo/rustdev/releases/tag/v0.4.2)**. Each file has a SHA-256 in `SHA256SUMS`.

| Platform | File | Install notes |
|---|---|---|
| Android phone | `RustDev-Android-0.4.2.apk` | Allow “install unknown apps”. arm64 devices only; **not a Google Play build** |
| macOS (Apple silicon) | `RustDev-Host-macos-arm64.zip` | Unzip to `RustDev Host.app`. Ad-hoc signed, not notarized: first launch via **right-click → Open**, or allow it in System Settings → Privacy & Security |
| Windows 10/11 x64 | `RustDev-Host-setup.exe` (installer) or `rd-host-windows-x86_64.zip` | No Authenticode signature; SmartScreen warns “unknown publisher”: More info → Run anyway |
| Linux x86_64 | `rustdev-host_0.4.2-1_amd64.deb` or `RustDev-Host-linux-x86_64.tar.gz` | **Ubuntu 24.04 or newer** (libc6 ≥ 2.39); `sudo apt install ./rustdev-host_0.4.2-1_amd64.deb` |

Verify: download `SHA256SUMS`, then `shasum -a 256 -c SHA256SUMS --ignore-missing` (Linux: `sha256sum -c --ignore-missing`); on Windows compare with `Get-FileHash <file> -Algorithm SHA256`.

**These packages connect to the maintainer’s preview relay `b517.com` by default:** open email sign-up, a site-wide daily limit on verification emails, **no availability guarantee, data may be wiped**. It cannot read your terminal content, but it receives your email address (to send codes; the account store keeps only a hash and a mask), device public keys, and connection metadata such as time and IP. See the [data inventory](docs/Data-Inventory.md). **For long-term use, run your own relay and build your own packages**; see [Self-host in three steps](#self-host-in-three-steps).

Usage: install and open the host on your computer → install the app and sign in with an emailed code → the host window shows an 8-digit device code → enter it under “Add host” on the phone. See the [user guide](docs/User-Guide.md).

## On `main`, not yet released

These are **not in the v0.4.2 packages**; [build from source](#self-host-in-three-steps) to try them. The protocol is 10.2, which works with 0.4.1 and 0.4.2, so host and phone app can be upgraded in either order ([upgrade guide](docs/Upgrade-10.2.md)); a feature the other end lacks is hidden.

| Where | New |
|---|---|
| Phone | Clone a repository onto the host (from your GitHub list or an address) |
| Phone | Upload a gallery picture and insert its path into the prompt, or paste a clipboard image into the AI CLI |
| Phone | Preview images from the project tree and in Markdown; sessions waiting for you are marked |
| Desktop host | “Clone Repository…”; a dot on tabs whose local AI session has gone quiet and may need you |
| Desktop host | Earlier terminal output can be scrolled back to; open files and the file tree follow changes on disk |

See also the [CHANGELOG](CHANGELOG.md).

<!-- compare:start -->
## How it compares

Orca, and the official Claude and Codex phone apps.

| | RustDev | Orca | Claude (official Remote Control) | Codex (official, ChatGPT app) |
|---|---|---|---|---|
| **What it is** | Take over CLI AI sessions running on your computer from a phone; self-hostable relay | Open-source agent IDE running many agents in parallel worktrees; the phone is a companion app | Claude app / claude.ai/code attaches to a Claude Code session on your machine | ChatGPT mobile app connects to Codex on a Mac / Windows host |
| **AI tools** | claude, codex, codebuddy, agy, plus a shell | Claude Code, Codex and other CLI agents | Claude Code only | Codex |
| **Parallel agents, worktrees** | No. You can open several sessions by hand, but there is no orchestration or worktree management | Yes: many agents in parallel, each in its own git worktree | — | — |
| **Bots (assign work from Slack, Linear, GitHub)** | No | Yes | — | — |
| **Taking over a running session** | Sessions started through the host can move between the computer and the phone at any time; a claude already running in another terminal can be discovered and taken over (original process ended, conversation resumed). Works from the phone app and the host desktop; agy can be listed but not taken over; not yet verified on real devices | — | Continue a local Claude Code session that has Remote Control on | Start or continue work on the host |
| **What the phone shows** | Raw terminal | Chat view | Conversation view | Conversation view |
| **What you can do on the phone** | Terminal input and output; browse project files; view Git changes and diffs; jump from a terminal path to the source line; edit Markdown with conflict handling (not verified on a real device) | Get pinged, reply in chat, follow progress | Send messages, follow the session and subagent progress | Start or continue tasks, follow progress |
| **Phone platforms** | Android (APK, not in a store) | iOS, Android (App Store, Google Play, APK) | iOS, Android (Claude app) | iOS, Android (ChatGPT app) |
| **Computer side** | macOS, Windows, Linux | macOS, Windows, Linux | The machine running Claude Code, kept running | macOS or Windows running the ChatGPT desktop app |
| **Phone-side sign-in** | An email account on your own relay; no AI vendor sign-in | Pair with the desktop app | A paid claude.ai subscription account | The same ChatGPT account and workspace as the host |
| **Limits on how the AI tool signs in** | None. Whether the CLI uses an API key, a gateway or a subscription is up to the CLI; RustDev stays out of it | — | API keys unsupported; unavailable with Bedrock, Vertex, Foundry, or when ANTHROPIC_BASE_URL points at a gateway or proxy | Account and workspace must have Codex access |
| **Transport and data** | End-to-end encrypted (Noise); the relay forwards ciphertext only | README does not describe encryption | TLS via the Anthropic API; the session transcript is stored on Anthropic servers | The official page does not describe the transport path or encryption |
| **Self-hosting** | Yes, run your own relay | Can connect to a Remote Orca Server you run | No | No |
| **Cost** | Free; self-hosting needs a server | Free and open source (MIT); bring your own AI subscription | Requires a paid Claude plan (Pro, Max, Ultra, Team, Enterprise) | Requires a ChatGPT account with Codex access |
| **Phone app open source** | Yes (Apache-2.0) | Yes (MIT) | No | No |
| **Push notifications** | Local notifications only, while the app stays connected; no server push | Yes (pings you when an agent needs you) | Yes (pushed when a task finishes or needs a decision) | — |
| **Maturity** | 0.4.2 preview; real-device verification incomplete; no iOS | About 200k GitHub stars; phone app is in the stores | Official feature | Official feature; Remote reached general availability on 2026-06-25 |

**Which to pick**

- You want **parallel agents, worktree management, server push, iOS**: pick Orca; it is more complete and more mature.
- You only use official Claude or Codex and your account and network are fine: the official phone apps are the least effort.
- You want to **move a session that is already running on your computer to your phone** and see Git changes and diffs there: RustDev.
- You want a **self-hosted relay and end-to-end encryption**, or your CLI uses an **API key, a gateway or a non-vendor model**, and you do not want the phone to depend on a vendor account: RustDev.

> Based on each product’s public documentation, checked on 2026-12-21; it may change. “—” means not found in first-party documentation. Written by the RustDev author and possibly biased; rely on each product’s own docs, and please open an issue if something is wrong. Sources: [Orca](https://github.com/stablyai/orca), [Claude Remote Control](https://code.claude.com/docs/en/remote-control), [Codex remote connections](https://developers.openai.com/codex/remote-connections).
<!-- compare:end -->

## Components

| Component | Description |
|---|---|
| `crates/rd-server` | Relay server: accounts, rate limiting, operations console |
| `crates/rd-host`, `rd-host-ui`, `rd-host-tui` | Host: command line, desktop UI (macOS / Windows / Linux), terminal UI |
| `apps/rd_app` + `crates/rd-app-bridge` | Android app (Flutter + Rust core) |
| `crates/rd-core`, `rd-cli` | Protocol core; client used to verify the protocol |

## Self-host in three steps

The official packages have the relay address and public key (`RD_SERVER`, `RD_PIN`) compiled in, so using your own relay means building your own packages: set up the relay first, then build.

| Step | What to do | Details |
|---|---|---|
| 1. Deploy the relay | `cp server.yaml.example server.yaml` and fill in server and domain; `./scripts/build-server-vps.sh` (builds x86_64 in Docker), then `./scripts/deploy-server.sh`, which prints the **public-key pin** | [Deployment](docs/Deployment.md) |
| 2. Build the host | With the address and pin: `scripts/package-macos-app.sh`, `package-linux-deb.sh`, `package-windows.ps1` | [Host setup](docs/Host-Setup.md) |
| 3. Build the app | `flutter build apk --release --dart-define=RD_SERVER=wss://<domain>/rustdev/ws --dart-define=RD_PIN=<pin>`; release builds need your own signing keystore | [Design](docs/Design.md) §7 |

Then sign in on the phone with an emailed code and enter the 8-digit device code shown by the host under “Add host”. Verification emails go through [Resend](https://resend.com), which requires a verified sending domain.

## Development

```bash
export PATH="$HOME/.cargo/bin:$PATH"   # required: Homebrew's cargo is too old to read rust-toolchain.toml
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
(cd apps/rd_app && flutter analyze && flutter test)
```

`server.yaml` holds the server address and secrets. It is listed in `.gitignore`; **do not commit it**. `./scripts/check-config.sh` checks that it is complete (it only shows whether each value is set). For the contribution workflow see [CONTRIBUTING](CONTRIBUTING.md).

## Documentation

Sources are in [`docs/`](docs); start at [`docs/Home.md`](docs/Home.md). Pages link to each other wiki-style (`[text](Page-Name)`, no extension); when browsing the repository, open the `.md` file with that name.

| To learn | Pages |
|---|---|
| How to use it | `User-Guide`, `Host-Setup` |
| How to operate it | `Operations`, `Deployment` |
| How it is designed | `Design`, `Accounts` |
| Where it stands | `Roadmap`, `Acceptance`, `Remote-Dev-Known-Limits` |

## License and security

Licensed under **Apache-2.0**: [`LICENSE-APACHE`](LICENSE-APACHE). Third-party notices are in [`THIRD-PARTY-NOTICES.md`](THIRD-PARTY-NOTICES.md). Report vulnerabilities privately as described in [`SECURITY.md`](SECURITY.md), not in public issues.
