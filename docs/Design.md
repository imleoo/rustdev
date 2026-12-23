# RustDev design

The phone app operates CLI AI coding tools (claude / codex / codebuddy / agy) on a host machine through a relay server on the public internet, end-to-end encrypted, and browses and edits git projects and Markdown files on the host. Users sign in with an email account and a host joins the account with an 8-digit numeric device code; nobody handles public keys or tokens any more (see [Accounts](Accounts)). The old public-key pairing was removed on 2026-12-07.

Status legend: ✅ implemented and verified　⏳ not implemented　❓ to be verified

## 1. Scope

| In scope | Out of scope |
|---|---|
| Remote operation over the terminal byte stream (CLI tools under zsh / bash) | Remote desktop, screen capture |
| Recognizing git projects, browsing files and diffs; Markdown preview and editing | Browser / PWA client (native app only) |
| Single user, multiple devices, multiple sessions | Multiple users, team permissions |
| Relay only | P2P hole punching (evaluated at P4) |

## 2. Confirmed decisions

| # | Decision | Conclusion |
|---|---|---|
| D1 | Components | Host `rd-host` ⇄ `rd-server` ⇄ phone `rd-app`, designed from scratch, no dependency on RustDesk / iroh / Tailscale |
| D2 | Connection direction | Host and app only connect outbound to the server; the host opens no port |
| D3 | Transport | WebSocket binary frames; TLS carries them in public deployments |
| D4 | Encryption | Device↔server authentication with Noise_XX; device↔device end-to-end encryption with Noise_IK; cryptography only through `snow`, nothing home-made |
| D5 | NAT traversal | Relay only. Terminal traffic is small and not worth a NAT test matrix for hole punching |
| D6 | Host | macOS (aarch64) and Ubuntu 24.04 (RK3588, aarch64); Windows (PowerShell) feasibility in [Windows host](Windows-Host), not implemented |
| D7 | Phone | Native app, **Android first**; UI with Flutter + flutter_rust_bridge + xterm.dart, the UI layer is replaceable and the protocol core does not depend on it |
| D8 | Server deployment | The user's own VPS and domain; connection details in `server.yaml` at the repository root (not repeated in docs) |
| D9 | Session persistence | The host has its own PTY daemon, no tmux; reconnect restore sends a full screen snapshot from a vt100 terminal state machine, verified (see §6.1) |

### Rejected options

| Option | Why rejected |
|---|---|
| Tailscale + tmux + own gateway + PWA | Depends on third-party accounts; the phone side is a browser, which conflicts with "native only" |
| iroh built-in traversal | A browser client can only relay; a native one still needs our own phone app and gains only one direct path; still depends on n0 public relays and address discovery |
| Tauri mobile | The terminal is still rendered by a WebView, essentially the browser route |
| Two native apps in Swift + Kotlin | Double UI maintenance cost |

### Alternative for Android without the Rust core (evaluated, not adopted)

If Android did not link `rd-core`, the protocol (frames, Noise, link, multiplexing, reconnect, RPC) would have to be implemented again in a second language. The key is whether a reliable Noise library exists. Checked in public repositories on 2026-12-06:

| Candidate | Finding | Conclusion |
|---|---|---|
| Dart `noise_protocol` 0.1.1 | Last release 2020-05, SDK constraint `<3.0.0`, 24 downloads in 30 days | Unusable |
| Dart `noise_protocol_framework` 1.2.0 | Maintained, but ships only `KNpsk0` / `NKpsk0`; DH is P256, hash SHA256, cipher AESGCM; test file has 1 line | Incompatible with `Noise_IK_25519_ChaChaPoly_BLAKE2s`, no test assurance |
| Implementing Noise ourselves in Dart | Means assembling the handshake state machine by hand | Violates "no home-made cryptography" unless backed by cross-implementation test vectors |
| Java `noise-java` (rweather) | Implements `IK`, `XX`, Curve25519, ChaChaPoly, Blake2s with vector tests; MIT; 148 stars; last push 2024-03; calls itself a "reference implementation" | Usable for a native Kotlin app, but Maven publishing and Android compatibility are **unverified** |

| Route | UI | Noise | Extra cost |
|---|---|---|---|
| **R1 current: Flutter + Rust core** | Flutter + xterm.dart | snow (the same code as host and server) | NDK, cargo-ndk, flutter_rust_bridge; gated by P0③ |
| R2 native Kotlin | Jetpack Compose + terminal widget (not chosen) | noise-java | Protocol rewritten in Kotlin and kept in sync with Rust indefinitely; needs cross-implementation interop tests |
| R3 Flutter UI + Kotlin plugin for crypto | Flutter | noise-java | Two languages mixed, most complex boundary |

Decision: **P0③ is the gate; it passed on 2026-12-06, so R1 is adopted** (device verification in [P0 validation report](P0-Validation-Report) §13). If the Rust core cross-compiles to `aarch64-linux-android` and frb bridges, continue with R1; otherwise switch to R2. R2 would have to come with frame and handshake test vectors shared by Rust and Kotlin, and interop tests of the Kotlin client against a real `rd-host`.

## 3. Architecture

```mermaid
flowchart LR
    subgraph H[Host macOS / Ubuntu]
        host[rd-host / rd-host-ui<br/>PTY daemon · projects and files · account admission]
        cli1[claude / codex / codebuddy / agy]
        host --- cli1
    end
    S[rd-server<br/>authentication · accounts · routing · ciphertext forwarding]
    A[rd-app Android<br/>Flutter UI + Rust core]
    host -- outbound WSS --> S
    A -- outbound WSS --> S
    host <-. Noise_IK end-to-end, unreadable by server .-> A
```

| Component | Responsibility | Trust boundary |
|---|---|---|
| `rd-host` | Resident daemon; sessions, projects, files, device admission (only devices of the same account) | Holds plaintext; denies every device by default |
| `rd-host-ui` | Desktop UI of the host: start/stop, configuration, device code, connected devices and activity (embeds `rd-host`) | Same as `rd-host` |
| `rd-server` | Device authentication, accounts and codes, routing by account or public key, forwarding as is, operations console | Holds no session keys; if compromised it leaks metadata and can forge devices in an account (see [Accounts](Accounts) §3) |
| `rd-app` | Sign-in, my hosts, terminal, projects, files, Markdown, diff | Private key currently in a file in the app's private directory; to move to the system secure store |
| `rd-core` | Frames, Noise wrapper, link, end-to-end session, account control protocol | Shared by host and app so the two ends cannot drift |

## 4. Protocol

### 4.1 Layers

| Layer | Content | Visible to server | Status |
|---|---|---|---|
| L0 | TLS + WebSocket binary frames | Yes | Client ✅ `tls` feature of `rd-core` (rustls + ring + built-in root certificates, cross-compiled to Android); server ✅ TLS terminated by nginx on the VPS, `rd-server` listens only on `127.0.0.1` (see [VPS deployment](Deployment)) |
| L1 | Routing frames (§4.2) | Yes | ✅ |
| L2 | Noise end-to-end encryption | No | ✅ |
| L3 | Terminal protocol inside the encryption (§4.7) | No | ✅ |

### 4.2 L1 frames

Big endian: `ver(1) | type(1) | conn_id(8) | len(4) | payload(len)`, 14-byte header.

| type | Name | Direction | Payload |
|---|---|---|---|
| 1 | Auth | device ⇄ server | Noise_XX handshake messages |
| 2 | Route | device → server | Target device public key (32 bytes) |
| 3 | ConnOpen | server → both | Peer public key (32 bytes); `conn_id` assigned by the server. When admitted by account routing there is one extra byte `0x01` at the end (33 bytes), meaning "the server asserts both ends belong to the same account"; only the development open mode (`--dev-open-routing`) omits it, and hosts therefore refuse |
| 4 | Data | device ⇄ device | End-to-end ciphertext, forwarded as is |
| 5 | Close | both | Empty |
| 6 | Ping | both | Empty; the server echoes it |
| 7 | Error | server → device | UTF-8 description |
| 8, 9 | (removed) | — | Were `Allow` and `PairWindow` of the old pairing. The numbers are reserved; received ones are treated as unknown types |
| 10 | Ctl | device → server | Account control request (postcard-encoded `CtlRequest`), `conn_id` is the request ID; request list in [Accounts](Accounts) §5.2 |
| 11 | CtlReply | server → device | The corresponding reply, or a server push (such as `HostEnrolled`) |

Constraints: `ver` must be 1; payload limit 65599 bytes (one Noise message of 65535 plus margin); `len` must equal the actual length; the device ID is the X25519 public key, fixed 32 bytes.

### 4.3 Device to server authentication (Noise_XX)

Pattern `Noise_XX_25519_ChaChaPoly_BLAKE2s`. After it the server has the device public key from the handshake and uses it as identity, with no second signing key. A device may pin the server public key and refuses on mismatch. Authentication timeout 10 seconds.

### 4.4 End to end (Noise_IK)

Pattern `Noise_IK_25519_ChaChaPoly_BLAKE2s`. The initiator (app) already knows the host public key (from the account's device list) and sends its own encrypted identity in the first message.

| Check | Where |
|---|---|
| The device the server routed to must equal the one the initiator asked for | Early check in `initiate` |
| The peer public key from the handshake must equal the one the server claimed in ConnOpen | `accept` |
| `ConnOpen` must carry the server's "same account" assertion, else the connection is closed | `rd-host`, deny by default |
| Handshake timeout 10 seconds | Both ends |

### 4.5 Fragmentation and order

| Rule | Notes |
|---|---|
| One Noise message is at most 65535 bytes, including a 16-byte tag | Plaintext fragment limit 65519 bytes |
| Each fragment maps to one Data frame | The receiver decrypts in arrival order |
| Any reorder or tampering fails decryption | So the server must not drop frames, see §4.6 |

### 4.6 Server behavior rules

| Rule | Status |
|---|---|
| Unauthenticated connections are not registered and are closed on timeout | ✅ |
| Reconnect of the same device: the old connection is explicitly terminated and all its sessions get Close | ✅ |
| Data / Close accepted only from the two ends of a session; third-party frames dropped | ✅ |
| Target offline returns `peer offline`; wrong target length returns `bad destination` | ✅ |
| A device sending Auth / ConnOpen / Error frames gets Error | ✅ |
| Forward queue full (slow consumer): close the whole connection, never drop frames silently | ✅ logic implemented, not load tested |
| Route check: forward only between two devices of the same account, otherwise `not allowed`; the account store is persistent so server restarts lose nothing. Without the account system (no `--accounts`) no devices are admitted to each other | ✅ `tests/accounts.rs`, `tests/hardening.rs`, with mutation checks |
| Per-IP rate limit: at most 16 concurrent connections and 60 new per minute, 429 before the WebSocket upgrade when exceeded. IP is taken from `X-Real-IP` only when the connection is from loopback (reverse proxy); forging it on a direct connection does nothing | ✅ |
| A device takes part in at most 32 routed connections at once, then `too many connections` | ✅ |
| At most 32 unauthenticated handshakes globally, 10 s authentication timeout | ✅ |
| Heartbeat and idle timeout: clients ping every 25 s, the server closes after 75 s without any frame | ✅ |
| Account control request limit: 30 per device per minute, 4 in flight; unregistered devices may only send `SendCode`, `Verify`, `HostEnroll`, Ping | ✅ `tests/accounts.rs` |
| Account routing: admitted only if both ends are registered in the same account; after revoke, disable or account deletion, Close is sent to both ends at once | ✅ |
| One device key keeps one server connection, a new one replaces the old (so the app pauses account requests during a terminal session) | ✅ |

### 4.7 L3 terminal protocol

Encoding: `u32 big-endian length | postcard body`, reassembled above Noise fragments, single message limit 4 MiB, larger is treated as a faulty peer. Handshake: the client sends `Hello{version}` first; the version must be within `MIN_PROTO_VERSION..=PROTO_VERSION` (currently **4..=8**) and the host answers with the client's version; outside the range it returns `Error` (`expected Hello with version 4..=8`) and disconnects. Variants are only appended to the end of enums, existing indices never change. Version 2 over 1: `File` gained `rev`; added `WriteFile`, `Written`. Version 3 over 2: removed `Pair`, `Paired` of the old pairing, shifting later variant indices, hence the bump. Version 4 over 3: appended `ListExternal`, `Takeover` and `External` to discover and take over CLIs running on the host, see [Session takeover](Session-Takeover) §4. Version 5 over 4: only appended `BrowseDir`, `OpenProject`, `CloseProject`, `CreateDir` and `Browse`, `Opened` for choosing directories and creating projects remotely (§4.8); being append-only, version 4 phones can still connect to newer hosts. Version 6 added input and resize carrying a target session number, and request correlation for the desktop among other things. Version 7 only appended `HostMsg::SessionWaiting` ("a session is waiting for you", pushed when the host detects claude going from busy to idle; not sent to old clients); in the same version, attaching sends a chunk of scrollback `Output` before Snapshot, which an old client renders as ordinary output and the snapshot then overwrites the screen. Version 8 appended `ProjectReq` / `ProjectReply` (§4.9). A client that is newer than the host reconnects with the host's version (down to 6) and hides what that version cannot do, so either side may be upgraded first. Clients released before this fallback (0.4.0 and earlier) speak 7 at most, which version 8 hosts still accept. The local terminal channel is pinned to version 7. Undecodable messages end the connection, so a new message is only sent when the negotiated version has it; within project requests, the host declares what it allows in `ProjectMeta.features`.

| Client → host | Meaning |
|---|---|
| `ListTools` / `ListSessions` | Query tools and sessions |
| `NewSession{tool, cwd, rows, cols}` | Start by tool name and attach automatically; `tool` must be in the registry; `cwd` must be an existing directory; at most 16 running sessions |
| `Attach{session, rows, cols}` / `Detach` | Attach (receive a full screen snapshot) and detach; detaching does not affect the session |
| `Input(bytes)` / `Resize{rows, cols}` | Input and resize, applied to the attached session |
| `Kill{session}` | Terminate a session |
| `ListExternal` / `Takeover{pid, started, force, rows, cols}` | List and take over CLI processes running on the host (version 4+), see [Session takeover](Session-Takeover) §4 |

| Host → client | Meaning |
|---|---|
| `Attached{session, rows, cols}` + `Snapshot(bytes)` | Attach succeeded, followed by the full screen restore sequence which the client writes to its terminal |
| `Output(bytes)` | Live output |
| `Exited{session, code}` | Session ended |
| `External(Vec<ExternalInfo>)` | Reply to `ListExternal` |
| `Sessions` / `Tools` / `Detached` / `Error(String)` | Other replies |

### 4.8 Projects, files and git

| Client → host | Meaning |
|---|---|
| `ListProjects` | List project directories explicitly opened on the host, plus git repositories under the phone discovery roots (deduplicated by canonical path, explicit ones first); returns name, branch, dirty flag, last commit summary and time; directory additions and removals take effect immediately |
| `ListDir{project, path}` / `ReadFile{project, path}` | List a directory / read a file. `path` is relative to the project root, empty string is the root |
| `GitStatus{project}` / `GitDiff{project, path?}` | `git status --short --branch` / changes relative to HEAD |
| `NewSessionInProject{tool, project, rows, cols}` | Start a tool in the project directory and attach |
| `WriteFile{project, path, data, base_rev}` | Overwrite-save an existing Markdown file (protocol version 2+, appended at the end of the enum) |

Replies are `Projects`, `Dir`, `File`, `Written`, `GitStatus`, `GitDiff`; failures uniformly return `Error`.

**Choosing directories and creating projects** (protocol version 5+, `rd-host/src/browse.rs`, unit and end-to-end tested):

| Client → host | Meaning | Reply |
|---|---|---|
| `BrowseDir{path, show_hidden}` | List the **subdirectories** of a directory (names and whether each is a git repository; no files). Empty `path` is the user home, otherwise it must be an absolute path of an existing directory | `Browse{path, parent, home, is_git, dirs, truncated}`, at most 3000 subdirectories |
| `CreateDir{parent, name}` | Create one directory under `parent`; `name` may not contain `/` `\` or control characters, may not be `.` or `..`, fails if it exists | `Browse` of `parent` |
| `OpenProject{path, init_git}` | Open a directory as a project (deduplicated by canonical path); with `init_git` and not yet a repository, `git init` first | `Opened{project}` + `Projects` |
| `CloseProject{project}` | Remove from opened projects, deleting no files | `Projects` |

Permission boundary: `BrowseDir` lets an admitted device see the name of any directory on the host, which is broader than the "project ID + relative path" file channel; but a device that can connect to the host can already `ls` and `mkdir` in a terminal, so no capability is added; reading and writing file content goes only through the path-checked channels (§4.8, §4.9). The desktop host writes remotely opened / closed projects back to `host.toml`; the headless `rd-host` does not persist them (valid only in the process, back to the `--project` list after restart).

**Markdown write rules** (`files::write_text`, unit and end-to-end tested):

| Rule | Implementation |
|---|---|
| Only `.md` / `.markdown`, only existing files | No create, rename or delete; paths still go through `safe_join`; outside the project, symlink escapes, `.env`, `.git` all refused |
| Content | UTF-8, no NUL, ≤ 1 MB; over the limit or invalid is rejected as a whole |
| Conflict detection | `File.rev` is the SHA-256 of the full content; saving must carry the `base_rev` from reading; a mismatch returns an error starting with `conflict` and leaves the file alone. Files truncated or binary at read time have an empty `rev` and cannot be written back |
| Atomicity | Temporary file in the same directory + `fsync` + `rename`, original permissions kept; temporary file cleaned on failure. No lock between rev check and rename, a window of milliseconds |
| Permission | Same as the terminal: a device that can connect could already change any file in a shell, nothing new |

**Security boundaries** (all tested, see [P0 validation report](P0-Validation-Report) §19):

| Boundary | Implementation |
|---|---|
| Visible scope | Explicitly opened project directories (opened in the desktop UI or `--project`, git not required) + phone auto-discovery roots (settings or `--root`, default home, scanning git repositories in it) |
| Project ID | Explicit projects use persisted opaque random IDs (saved in `host.toml`); auto-discovered git projects use `d:root-index:relative-path`, without absolute paths, re-checked on resolution to still be inside the root and a git repository. Unknown or missing projects are refused |
| Paths | Only relative paths; absolute paths, `..`, NUL refused; after canonicalization it must still be inside the project directory, so symlinks pointing outside are refused |
| Sensitive files | `.env*`, `*.pem`, `*.key`, `*.p12`, `id_rsa*`, `id_ed25519*`, `.ssh`, `.aws`, `.gnupg`, `.npmrc`, `.netrc`, `credentials*`, `.git` and so on: hidden in lists and refused on read, also for symlinks pointing at them. This is defense in depth, not exhaustive |
| Reading | 1 MiB limit, truncated and marked beyond; NUL within the first 8 KB means binary, only the size is returned; device files and pipes refused |
| git | External diff drivers, textconv, fsmonitor disabled (config in an untrusted repository could execute commands through them); 10 s timeout; 512 KB output limit; `GIT_TERMINAL_PROMPT=0` |
| Error messages | No absolute paths of the host |
| Concurrency | File and directory operations run on blocking threads so they do not slow terminal output on the same connection |

Known limits: `git status` output includes the **names** (not content) of untracked files hidden by the sensitive list; all devices of one account have the same file read access, with no per-device authorization yet.

Slow clients have two protections: on the host, a subscriber whose queue is full is dropped, then automatically re-attached and sent a new snapshot; on the server, a full forward queue closes the whole connection and the client reconnects and re-attaches, so dropped frames can never desynchronize Noise.

### 4.9 Project requests (protocol 8)

`ProjectReq { id, req }` is answered by exactly one `ProjectReply { id, result }`.

| Request | Effect | Host-side rule |
|---|---|---|
| `Meta` | Absolute root, ignored entries, branch, changes, feature bits | Sensitive names removed from `ignored` and `changes` |
| `CreateFile`, `CreateDir`, `Rename` | File tree operations | `files.rs` checks: inside the project, no sensitive name (`.git`, `.env`, keys) |
| `Identify`, `Delete` | Delete the object the user confirmed | Refused if the path now holds another object |
| `WriteText` | Overwrite any existing text file | Same rules as the Markdown write, without the extension limit |
| `Diff` | One file, staged or unstaged | Sensitive paths refused |
| `Stage`, `Unstage`, `StageAll`, `UnstageAll` | Index changes | `StageAll` stages only the visible changes |
| `CommitBase`, `Commit` | Commit the index seen at click time | Refused if the index holds sensitive files or changed meanwhile |
| `PushPlan`, `Push` | Confirm, then push | The plan and push URL stay on the host; never forced |

Writes and pushes run in a separate queue per connection, so they do not block reads, and are not killed when the connection drops. A device admitted to the host can already run a shell there, so these add no capability; the phone app does not send them.

## 5. Identity and admission

Each device has one long-term X25519 key. The key file is two lines of hex (private, public), mode 0600, never overwritten if present. Whether devices can connect to each other is decided only by the **account**:

```mermaid
sequenceDiagram
    participant H as Host
    participant S as rd-server
    participant P as Phone app (signed in)
    H->>S: HostEnroll after Noise_XX authentication
    S-->>H: 8-digit device code (valid 10 minutes)
    P->>S: ClaimHost(code)
    S->>S: Register the host key in the phone's account
    S-->>H: HostEnrolled
    P->>S: Route(host public key)
    S->>H: ConnOpen (with "same account" assertion)
    P->>H: Noise_IK handshake, the server cannot see what follows
    H->>H: Close the connection without the same-account assertion
```

Registration happens once; afterwards the server decides routing between the two by account, and **the host checks the server's assertion itself**: the server's account directory is trusted, this trust boundary is in [Accounts](Accounts) §3. Device code strength and rate limits are in [Accounts](Accounts) §5.3.

The old public-key pairing (one-time token, pairing window, host allowlist file, `Allow` and `PairWindow` frames, `--pair`, `SIGUSR1`, `rd-host devices`, "paste pairing link" on the phone) was removed entirely on 2026-12-07 and the protocol version raised to 3. A `host.devices` file left on disk is no longer read and can be deleted.

| Threat | Countermeasure | Status |
|---|---|---|
| Server compromised | It sees only metadata, not content; but it can register a forged device in an account | ⚠️ content safety ✅ (tests assert the server cannot see plaintext); forged devices rely on users checking the device fingerprints shown by app and host |
| Malicious relay impersonating the host | The IK handshake requires the peer to hold the host private key | ✅ |
| Third party injecting into or closing others' sessions | The server accepts only frames of session participants | ✅ |
| Ciphertext tampering, reordering | AEAD with increasing nonces | ✅ |
| Guessing a device code to add someone's host to your account | 8 digits, 10-minute validity, single use; after 5 failed claims per account or 20 per IP, 10-minute cooldown | ⚠️ residual risk, see [Accounts](Accounts) §5.3 |
| Lost phone | Remove it in the app on another signed-in device or in the operations console, disconnected immediately | ✅ |
| Unregistered devices harassing a host | Server route check, per-IP limit, handshake concurrency cap, idle timeout | ✅ |
| Missing pin allows a fake server | Devices pin the server public key | ✅ |

## 6. Component design

### 6.1 rd-host

| Module | Design | Status |
|---|---|---|
| Connection management | Outbound connection; exponential backoff from 1 s up to 30 s after disconnect; reset on success | ✅ |
| Device admission | Deny by default; admit only devices the server asserts are in this machine's account, and the host checks the assertion itself | ✅ `rd-host/tests/account_e2e.rs` |
| Session daemon | Resident PTYs via `portable-pty`, lifetime independent of clients; each subscriber has its own bounded queue, dropped when full and never blocking PTY reads; sessions are kept after the program exits so the exit code can be queried | ✅ `rd-host::session`, 10 tests |
| Reconnect restore | The host parses output live with the `vt100` terminal state machine; on attach it sends a full screen restore sequence, prefixed with an explicit switch to the alternate screen mode; taking the snapshot and registering the subscription happen under one lock, so there is no gap or duplication between snapshot and live output. The original v1 (replay buffer + forcing a resize redraw) is **abandoned**: it depends on programs reacting to resize, an unverified assumption | ✅ verified cell by cell with real claude, codex, less, see [P0 validation report](P0-Validation-Report) §10 |
| Project registry | Explicitly open/close directories and persist them, separately store phone discovery roots; a shared registry keeps desktop UI, TUI and host process in sync live; `ListProjects` merges explicit and discovered projects and calls `git` concurrently for branch, dirty, last commit | ✅ `rd-host::projects`, `git` |
| Tool registry | Only registered programs can be started, no arbitrary command lines. Built-in `shell`, plus `claude` and `codex` if found on PATH; `--tools tools.toml` adds or overrides; tool names `[A-Za-z0-9_-]`, 1–64 characters | ✅ `rd-host::config` |
| File service | Directory tree, preview, `git diff`; Markdown can be saved (§4.8); paths must be inside the project root; sensitive list | ✅ `rd-host::files`, Windows path semantics not done ([Windows host](Windows-Host) §4) |
| Permissions | Independent authorization per device: terminal / read files / write files | ⏳ |
| Account admission | Always on: when not in an account, request an 8-digit device code and wait for claiming; check membership with the server every 30 s and switch to a new code after removal; `rd-host login` for manual joining | ✅ `rd-host/tests/account_e2e.rs` |
| Status and commands | `HostState` offers status subscription (connection, account, code, connected devices, last 50 events) and commands (sign out, new code) for the UI | ✅ same |
| Audit | Record devices, sessions, start and end times | ⚠️ only logs and "recent activity" in the UI (in memory, lost on restart), no durable audit |
| Running as a service | macOS launchd; Ubuntu systemd | ⚠️ configuration in [Host setup](Host-Setup) §4, no install script |

The terminal state machine is `vt100` 0.18.1 (MIT, MSRV 1.85). Known limits: the snapshot restores only the visible screen, not scrollback; on attach the size of the last attacher wins (same as tmux's latest policy).

### 6.2 rd-server

| Module | Design | Status |
|---|---|---|
| Ingress | axum WebSocket upgrade; frame size limit; authentication timeout | ✅ |
| Routing table | public key → current connection; conn_id → both devices, all in memory | ✅ |
| Persistence | Account store in `redb` (embedded, pure Rust), see [Accounts](Accounts) §5.4 | ✅ |
| Deployment | Single binary + domain + TLS + systemd | ✅ deployed, see [VPS deployment](Deployment); built with Docker (glibc) |
| Accounts | Email normalization, codes, rate limits and circuit breaking, device registration and account routing, device code flow, disable and delete, audit, daily backup; senders: development, Resend (Tencent Cloud SMS code kept, phone numbers removed on 2026-12-20, unreachable) | ✅ `tests/accounts.rs`; only email is on in production |
| Operations console | Built-in axum, loopback only, Bearer token; overview, users, audit, settings, `/metrics`, backup | ✅ `tests/admin.rs`, see [Operations](Operations) |

### 6.3 rd-app

| Layer | Design | Status |
|---|---|---|
| UI | Flutter + xterm.dart: `Terminal.write` feeds output, `onOutput` sends input, `onResize` sends size | ✅ device |
| Core | Reuses `rd-core`, exposed through flutter_rust_bridge: `RdClient.connect()` returns a client, `events()` returns `Stream<HostEvent>`; send methods are synchronous and non-blocking (write to an unbounded queue) to keep key latency lowest | ✅ verified on device |
| Input | Bottom shortcut bar (Esc, Tab, arrows, Enter, PgUp, PgDn, sticky Ctrl, ^C, ^D, y, n, /, -, \|, ~), special keys encoded through xterm's `keyInput` according to the current terminal mode; app bar button to hide / show the soft keyboard | ✅ verified by device screenshots; no full-line input box |
| Pages | Splash (routes by sign-in state), sign-in (email + code), my hosts (add host: numeric keypad for the device code), account and devices (fingerprint, rename, remove, sign out, delete account), session list, terminal, project list, project detail (Files and Changes tabs, start here), file viewer, colored diff, **Markdown reader** (preview and source, side by side in landscape, saving and conflict handling) | ✅ verified by device screenshots; Markdown reader, numeric code input, rename and remove on the account page not clicked on a device |
| Key | Currently a file in the app's private directory (`device.key`); to move to the system secure store, optionally with biometrics | ⏳ |
| Cross-compilation | cargokit + NDK r28.2 to `aarch64-linux-android`, with TLS | ✅ |

The source reputation of xterm.dart is medium and its maintenance activity is to be checked; the fallback if full-screen TUIs render badly is another terminal widget.

## 7. Code and build

| crate | Content | Status |
|---|---|---|
| `rd-core` | `wire` (frames), `noise` (handshake/transport/identity), `link` (server connection), `e2e` (end-to-end session), `proto` (L3 terminal protocol), `account` (account control protocol), `client` | ✅ |
| `rd-server` | lib (`serve`, `accounts`, `admin`) + bin | ✅ |
| `rd-host` | lib (sessions, projects, files, git, policy, status, `run_forever`) + bin (`rd-host`, `login`, `devices`) | ✅ |
| `rd-host-ui` | bin: egui desktop UI embedding `rd-host`; `settings`, `engine`, `env_path`, `fonts`, `app` | ✅ state layer and settings tested; UI interaction not automated |
| `rd-cli` | bin: `smoke`, `account …`, client for protocol verification and account debugging | ✅ |
| `rd-app-bridge` | Rust core exposed to Dart through flutter_rust_bridge (`RdClient`, account interface) | ✅ |
| `apps/rd_app` | Flutter app (Android) | ✅ |

| Build item | Value |
|---|---|
| Toolchain | rustup `1.95`, pinned by `rust-toolchain.toml`; `~/.cargo/bin` must be first in PATH (Homebrew's cargo is 1.88 and ignores `rust-toolchain.toml`; dependencies need 1.89+ and it fails) |
| Key dependencies | snow 0.10.3, axum 0.8.9, tokio-tungstenite 0.30.0, redb 5.0.1, portable-pty 0.9.0, vt100 0.18.1, eframe 0.37, flutter_markdown_plus |
| Dependency lock | `Cargo.lock` pins `parlance` to 0.1.1: eframe 0.37 depends on it through `fontique`, and 0.1.2 needs rustc 1.96, above the pinned 1.95. **Do not casually run `cargo update`**; check the toolchain before upgrading eframe |
| Targets | `aarch64-apple-darwin` (Mac host and UI), `aarch64-unknown-linux-gnu` (RK3588, only `rd-host`, `rd-cli`), `aarch64-linux-android` (app), `x86_64-unknown-linux-gnu` (VPS, built in Docker); Windows see [Windows host](Windows-Host) |
| VPS build | `scripts/build-server-vps.sh`: compiled in an Ubuntu 24.04 amd64 container so glibc matches the VPS. Accounts need a TLS client (`ring` contains C code), so pure-Rust musl cross-compilation is no longer used. Do not compile on the VPS: limited memory and other business runs there |
| Deployment | `scripts/deploy-server.sh` (baseline comparison, verification, automatic rollback), see [VPS deployment](Deployment) §9 |
| macOS UI | `scripts/package-macos-app.sh` produces `RustDev Host.app` and a zip |
| App | `flutter build apk --release --target-platform android-arm64 --dart-define=RD_SERVER=wss://<domain>/rustdev/ws --dart-define=RD_PIN=<server public key>`; addresses written at build time take priority over settings saved on the device |
| Configuration file | `server.yaml` at the repository root (valid YAML, grouped `server`, `resend`) holds server information and third-party credentials, **never in docs or the repository**; the template `server.yaml.example` without values is in the repository. Deploy and packaging scripts read it through `scripts/lib/cfg.sh`, `scripts/check-config.sh` checks completeness, key meanings in [VPS deployment](Deployment) §9 |

### Android release signing

Release builds are no longer signed with the debug certificate. Before the first build generate a long-lived keystore (**kept only on this machine, never committed**: `*.jks`, `*.keystore`, `key.properties` are all excluded by `.gitignore`):

```bash
cd apps/rd_app/android/app
keytool -genkeypair -v -keystore release.jks -alias rustdev \
  -keyalg RSA -keysize 2048 -validity 10000
```

Then write `apps/rd_app/android/key.properties` (paths relative to `android/app/`):

```properties
storeFile=release.jks
storePassword=<keystore password>
keyAlias=rustdev
keyPassword=<key password>
```

`build.gradle.kts` reads the signing configuration from this file; without it any `Release` task fails outright rather than silently using debug signing. Verify the signature:

```bash
apksigner verify --print-certs build/app/outputs/flutter-apk/app-release.apk
```

The certificate shown should be from the keystore generated above, not `Android Debug`. **If the keystore is lost the published app can no longer be upgraded**, keep an offline backup.
