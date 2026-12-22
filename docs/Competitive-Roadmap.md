# Competitive roadmap: against Orca and the official mobile clients

Comparison facts come from the README comparison table (checked 2026-12-21). This version was rewritten after two review rounds on 2026-12-21: the first checked comparison facts, the second rechecked the code and documentation state of other capabilities.

**Decision made: session takeover keeps the current approach** (end the original process + resume). Alternatives that do not kill the process were researched; conclusions and retained options are in [Takeover-Research](Takeover-Research) and are not scheduled here.

## 1. Review findings

### 1.1 Comparison facts and wording (round 1)

| # | Issue | Evidence | Correction |
|---|---|---|---|
| 1 | "Of the four, only RustDev fully supports taking over a running session" is false | The table says official Claude can continue local sessions and Codex can continue host tasks; RustDev's A2 is not verified with real claude, codex is guessed, agy can only be listed | Reword to "RustDev can take over local sessions **not started through RustDev**", noting it **ends the original process** before resume; official Remote Control keeps the local process running and syncs multiple clients |
| 2 | Push is not unique to Orca | Official [Remote Control docs](https://code.claude.com/docs/en/remote-control) have phone push: on task completion and when a decision is needed | Push is table stakes. The "—" in Claude's push cell in README and website table must become "yes" (redeploy after confirmation) |
| 3 | "Orca requires a self-hosted server", "the official one can never" | The table says Orca can connect to a self-hosted server, optional; "never" has no basis | Delete "requires", describe the current state |
| 4 | Push plan only lists FCM | Devices without Google services receive nothing; Google sees push timing; conflicts with self-hosting | Tiers, see §3 |
| 5 | Push trigger "detect CLI state changes" too vague | Code already reads `status` in claude's pid file; codex has `notify` configuration | Give signal sources per tool, see §3 |
| 6 | M4 UI first, takeover acceptance after | M4 would rest on an unverified core, and takeover ends the original process | First walk through A2 with real claude on desktop |
| 7 | iOS has no precondition | Cannot distribute without a store, needs a paid developer account (you must create it) | Downgraded to a spike, no commitment |
| 8 | Target users not stated | Official Remote Control does not support API keys, and is unavailable with Bedrock, Vertex, Foundry or `ANTHROPIC_BASE_URL` pointing at a gateway | Focus on "people using API keys, gateways, third-party models", add a compatibility matrix |

### 1.2 Other capabilities (round 2, each with code or doc evidence)

| # | Capability | Current evidence | Problem and direction |
|---|---|---|---|
| 9 | Typing prompts on the phone | The app terminal page has only xterm key-by-key input and the shortcut bar (`terminal_page.dart`); [Roadmap](Roadmap) P2 says "full-line input box not done"; [Known limits](Remote-Dev-Known-Limits) says Chinese input not tested, multiline paste protection not done | The main action of using an AI CLI is writing prompts. Chat-style competitors have native input boxes, we do not. Add a "compose bar": native text box (input method, dictation, multiline), sent in one write, keeping the "raw terminal" positioning |
| 10 | Output produced while away is not visible | `session.rs` in `rd-host` already keeps 20,000 lines of scrollback (`SCROLLBACK`), but the attach snapshot restores only the visible screen ([Design](Design) §terminal state machine) | Push calls the user back and they cannot see what happened. Send existing scrollback on demand; low cost, strongly tied to push |
| 11 | Project list loads slowly | [Roadmap](Roadmap) to-do #13: `git status` over 210 repositories one by one totals 18.7 s, about 20 s on the phone | Stuck on first use. Return the list first, fill in `dirty` in background |
| 12 | Version mismatch error points the wrong way | `client.rs:67`: any `expected Hello…` from the host reports "host version too old"; but a host supporting protocol 4..=6 returns the same when the **app is older** | Misleads users into upgrading the wrong end. Compare versions and report the right direction (from reading code, not reproduced) |
| 13 | No update channel | No update check in the app (grep finds nothing); APK side-loaded, no store; protocol upgrades make "new host and old app" incompatible (see [Session-Takeover](Session-Takeover)) | Users cannot know there is a new version. Add "check for new version" (notify only, no auto install), can be turned off; keep release asset names stable so updaters such as Obtainium recognize them |
| 14 | Strength of host admission | 8-digit device code relying on rate limits and 10-minute validity; "confirm on the host before admitting" not done ([Roadmap](Roadmap) risk table, [Accounts](Accounts) §5.3) | A correct guess gives terminal access. Add host-side confirmation: "device X asks to join, allow?" |
| 15 | Operating bar for open registration | Production registration is open; no image captcha, privacy policy, alerting or restore drill ([Acceptance](Acceptance) S4) | The preview relay is currently open to the public with no hard defense against mail cost and abuse; the privacy policy is also a precondition for store listing |
| 16 | Device private key storage | `device.key` is an ordinary file in the app's private directory; `allowBackup=false` already blocks backup | One layer of protection; readable on rooted devices or debugging. Moving into Android Keystore is hardening and the threat model must state it honestly (done in 0.3.0, see [E2E-Threat-Model](E2E-Threat-Model.md)) |
| 17 | Released packages never run on real hardware | v0.1.0 includes a Windows installer and Linux deb and archive; [Known limits](Remote-Dev-Known-Limits) and [Roadmap](Roadmap) P8, P6 state Windows devices and Linux UI unverified | The acceptance sprint must include both, needing a Windows machine (from you) |

## 2. Roadmap

Status: ✅ acceptance criteria met; 🟡 code done, acceptance criteria not met; blank means not done. Item-by-item evidence in [QC-0.4.0](QC-0.4.0.md) §5.

Target audience: developers running CLIs on their computer with API keys, gateways or third-party models who want end-to-end encryption or a self-hosted relay. No competition with Orca on parallel orchestration, none with the official client on out-of-the-box ease.

| Order | Version | Item | Action | Acceptance | Dependency / risk |
|---|---|---|---|---|---|
| 1 | 0.1.1 ✅ | Android `abiFilters` | `build.gradle.kts`, one of: add native libraries for armeabi-v7a etc., or set `abiFilters` to install only on arm64-v8a and say so on the download page | On non-arm64 devices it either works or refuses to install with an explanation | More ABIs mean another Rust target and a larger package |
| 2 | 0.1.1 ✅ | Comparison table corrections (#2, #3) | Fix Claude push cell; delete "requires", "never" wording; redeploy | README and both website languages agree | Needs your confirmation before publishing |
| 3 | 0.1.1 ✅ | Version mismatch error (#12) | Client compares versions on both ends and says "upgrade host" or "upgrade app" | Unit tests: app older than host, host older than app, different messages | Small change, must have a test that fails on old code |
| 4 | 0.1.1 🟡 | Project list returns first (#11) | Fill `dirty` in the background, return the list at once | First screen < 1 s with 210 repositories, `dirty` appears progressively | Need to confirm `dirty` can be asynchronous (raised in Roadmap to-do #13) |
| 5 | 0.2.0 | A2 takeover of real claude (desktop) | Start real claude with history, take over from the host desktop, verify: reaction to SIGTERM when idle/busy, history complete after resume, same directory | A2 goes from ⚠️ to ✅, result recorded in Session-Takeover §4.5 | Some API quota; on failure the takeover selling point must be downgraded |
| 6 | 0.2.0 🟡 | Compose bar (#9) | Native text box on the terminal page: multiline, input method, system dictation; send as one bracketed paste write then Enter | Device: one message each via pinyin input and dictation; a 100-line paste is not split into multiple submissions | Coexists with xterm input; bracketed paste support must be checked per CLI |
| 7 | 0.2.0 | Real-device acceptance sprint (#17) | Cover the device items of [Roadmap](Roadmap) to-do #12 plus the "not tested" list of [Known limits](Remote-Dev-Known-Limits): weak network, rotation, small screens, accessibility; plus lock screen, killed background; Windows devices, Linux host UI | Each item has "device model + result", failures have issues | Labor intensive; needs a Windows machine; decides whether "preview" can be dropped |
| 8 | 0.2.0 🟡 | Scrollback retrieval (#10) | The phone can request the host's existing scrollback on attach; the last N lines first, more on scrolling up | Phone disconnected 5 minutes while claude outputs 500 lines; after return all can be scrolled to | New protocol request, protocol bump, best released with item 11 |
| 9 | 0.2.0 🟡 | Push step 0: local notifications | App foreground service keeps the connection + local notification; host sends "session waiting for you" (§3) | Phone locked, app in background, notification within 10 s of busy→idle, tap returns to that session | Battery; some vendor ROMs kill foreground services, test in a device matrix |
| 10 | 0.2.0 🟡 | Host confirms joining (#14) | When a device code is used the host UI shows "device X (name, IP) asks to join" and admits only after allow; same for command-line hosts | Not admitted without confirmation; auto reject on timeout; mutation check (remove confirmation, test fails) | Unattended hosts (RK3588) need a configurable auto-allow, off by default |
| 11 | 0.2.0 | Operations hardening (#15) | Image captcha or equivalent anti-abuse; privacy policy page; mail and disk alerts; one backup restore drill | Scripted bulk registration blocked; policy page reachable; drill recorded | Privacy policy needs operator information from you (Roadmap to-do #9) |
| 12 | 0.2.0 | Compatibility matrix | Test claude, codex, codebuddy, agy with API keys, gateways, third-party models, write into README | Each cell has "version + date + pass/fail" | Write only what was tested |
| 13 | 0.2.0 🟡 | Update check (#13) | App and host UI "check for new version", reading public release information, notify only; can be disabled | After 0.1.1, 0.1.0 notifies within 24 h; no request when disabled | The request exposes the IP to GitHub, state it in privacy text |
| 14 | 0.3.0 🟡 | M4: app takeover UI | "CLIs in other terminals on this computer" list, confirmation dialog (tool, directory, session ID, status, **original process will be ended**), busy hint | One takeover of real claude on a tablet | Depends on item 5. **Code and unit tests done, device acceptance not done** ([QC-0.3.0](QC-0.3.0.md)) |
| 15 | 0.3.0 | Remote push channel | Relay forwards "there is an update" when the phone is offline; channels in §3 | Notification after the app process is killed | Not done. On 2026-12-22 decided not to make users install an ntfy-like distributor; while the process lives, the foreground service of item 9 covers it |
| 16 | 0.3.0 🟡 | Make E2E verifiable (incl. #16) | ① One-page threat model (relay sees: device IDs, frame sizes, time; not: terminal content; where the private key is stored) ② one command capturing relay-side traffic to prove no plaintext ③ app shows and compares the server public key pin ④ private key into Android Keystore | A third party reproduces the conclusion from the docs within 30 minutes; the private key is no longer a file | ①② done; ③ display and compare done; ④ code done, not verified on device; "third party reproduces in 30 minutes" not tried with a third party ([QC-0.4.0](QC-0.4.0.md)) |
| 17 | 0.3.0 🟡 | Self-host in 15 minutes | Time the three README steps on a blank VPS, script records each step | 3 consecutive clean environments, total ≤ 15 minutes | Timing script `scripts/measure-selfhost.sh` exists; 3 runs on a clean VPS not done |
| 18 | Later | Better multi-session monitoring | Session list shows run state; account refresh and terminal connection "kick each other off" (Known limits); multi-device size sync | Every reconciliation item has a conclusion | No Orca-style worktree orchestration |

Why this order:

- 0.1.1 is all small changes with no protocol upgrade and immediately improves first experience and misleading wording.
- The thread of 0.2.0 is "really usable daily": item 6 makes prompts writable on the phone, items 9 and 8 call people back and show what happened, items 10 and 11 fill the security and operations bar before opening up, items 5 and 7 are gates.
- Items that upgrade the protocol (8, 15) ship together to avoid repeatedly breaking old apps against new hosts.

## 3. Push design

### Trigger signals (host side; a signal only says "a session is waiting for you", no content)

| Tool | Signal source | Status |
|---|---|---|
| claude | Poll `status`, `statusUpdatedAt` in the pid file, detect busy→idle (`external.rs` already reads `status`; both local sessions' files have the fields) | No protocol reverse engineering, no user config change; whether sessions started by the host also write pid files **to be verified** |
| codex | `notify` configuration, override with `-c notify=[...]`, callback carries `agent-turn-complete` | Payload contains `last_assistant_message`; the host takes only "an event happened" and **must not forward content** |
| codebuddy | pid file (confirmed in M3) but **no status field** | Only silence heuristics |
| agy | No reliable signal | Silence heuristics |
| Generic fallback | Output silent for N seconds and last line looks like a prompt | False positives, off by default, enable in settings |

### Channels

| Channel | Delivers after process killed | Depends on | Fit with positioning | Stage |
|---|---|---|---|---|
| Foreground service + local notification | No (app must be alive) | Nothing | Good | 0.2.0 |
| UnifiedPush (self-hostable ntfy etc.) | Yes | User installs a distributor | Good, self-hostable | 0.3.0 |
| FCM | Yes | Google services; Firebase project | Poor: devices without GMS get nothing, Google sees push timing | 0.3.0, optional |
| Vendor push channels | Yes | Separate integration and qualification per vendor | — | Not doing |

## 4. Not doing / your decision

| Item | Conclusion | Reason and next step |
|---|---|---|
| Takeover without killing (wrappers, terminal adapters, light collaboration) | Not scheduled | You decided to keep the current approach; research and tiers stay in [Takeover-Research](Takeover-Research) for later |
| Orca-style parallel agents and worktree orchestration | Not doing | A different product; the table already says "no" |
| QR code device adding | Not doing | Typing 8 digits is enough, and after item 10 "confirm joining" is the security focus |
| iOS | Spike first, no commitment | Precondition: you have a paid developer account; spike: can rd-core compile for iOS targets |
| Web client (covering iOS and other browsers) | To evaluate | Needs the core compiled to wasm; **the page script is served by the relay and could in theory be tampered with, so end-to-end holds only for a self-hosted relay**, and could not be claimed on the preview relay |
| Google Play listing | Paused | The developer account was closed and you must create a new one; privacy policy (item 11) is a precondition |
| Push content preview | Not doing | Under end-to-end the relay cannot see content; only "there is an update" |
| Metrics script for project traffic etc. (`scripts/stats.sh`) | Your decision | Scheduling depends on data; you have not said whether to do it |

## 5. Success criteria (review at 0.2.0 and 0.3.0 release)

| Version | Metric | Target |
|---|---|---|
| 0.2.0 | Writing prompts on device | Pinyin input, dictation, 100-line paste each pass once |
| 0.2.0 | Scrollback | All output can be scrolled to after 5 minutes disconnected |
| 0.2.0 | Adding devices | Impossible without host confirmation, with mutation check |
| 0.2.0 | Take over real claude | A2 ✅ |
| 0.3.0 | Lock screen notification | Passes on at least 3 brands |
| 0.3.0 | Takeover UI | M4 ✅ |
| 0.3.0 | Self-hosted relay | 3 clean VPS runs ≤ 15 minutes |
| 0.3.0 | Comparison table | Claude push cell fixed; every other "—" sourced or kept "—" |
