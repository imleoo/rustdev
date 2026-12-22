# Takeover without killing the process: research (2026-12-21)

> **Decision (2026-12-21): keep the current approach** (end the original process + resume). The wrappers, terminal adapters and light collaboration on this page are not scheduled; kept as future options and evidence.

Question: takeover currently means "end the original claude process and `--resume` in a host PTY" ([Session-Takeover](Session-Takeover) option A). Can an **already running** session be continued without killing the process?

## 1. Conclusion

| Conclusion | Notes |
|---|---|
| **No route seizes a running process "as is" in every terminal** | PTY seizure is blocked by the system on macOS, conditional and unstable on Linux; terminal emulator interfaces are fragmented |
| **There is one official channel to "send it instructions without killing it"** | Every Claude Code session has a local inbox socket (cross-session messaging), but it only sends text, **cannot see the screen or approve permission prompts** |
| **Real "direct continuation" requires "sessions that are continuable from birth"** | That is option B (start through the host); make it frictionless (PATH wrapper), and only already-running old sessions fall to the degraded paths below |
| The current "kill then resume" has a basis, not laziness | Resuming one session from two processes at once is documented to write the same transcript and may lose messages |

Recommended layering (§5): new sessions use B; sessions in tmux, screen, iTerm2, kitty, wezterm get adapters; other terminals degrade to "light collaboration" or the current kill + resume.

## 2. Findings per path

| # | Path | No kill | Platform | Can | Cannot | Verdict |
|---|---|---|---|---|---|---|
| 1 | PTY seizure (reptyr style, ptrace swaps the controlling terminal) | Yes | **Linux only** (partly FreeBSD) | Move the process to a new terminal with input and output | See §3.1 | Experimental, not default |
| 2 | TIOCSTI injecting keys into another terminal | Yes | Refused in macOS test; can be disabled on Linux ≥ 6.2 | Only **write input** | Cannot read output, not a takeover by itself | Rejected |
| 3 | Terminal emulator interfaces (tmux/screen/kitty/wezterm/iTerm2) | Yes | Depends on terminal | Read screen, send keys, near-complete takeover | User must enable the interface in advance or run inside a multiplexer; other terminals have none | Build adapters (§5 tier 2) |
| 4 | **Claude cross-session messaging (inbox socket)** | Yes | macOS, Linux, Windows, v2.1.224+, on by default | Send text when idle to start a new turn; subscribe "idle notification" | **No screen, no approving permission prompts, no slash commands**; message format unpublished | Use for "light collaboration" (§4) |
| 5 | Hooks (PermissionRequest, Stop, Notification) | Yes | All platforms | An external program can allow/deny permission requests; Stop can return `block` + `reason` to make Claude continue | Meaningful only for **sessions started after configuration**; cannot give an idle session new instructions | Use with B, see §5 |
| 6 | `--resume <id> --fork-session` | Yes (original untouched) | All platforms | Copy the conversation into a new session, each goes its own way | Not a "takeover": original terminal and phone diverge; the new process has no "allow for this session" grants and must re-approve | Possible "safe fork" option |
| 7 | Current: end the original process + `--resume` | **No** | All platforms | Full takeover, complete history | Requires idle or force; loses work in progress; launch flags not inherited | Keep as the backstop |

## 3. Key evidence

### 3.1 PTY seizure

| Fact | Source / method |
|---|---|
| reptyr supports only Linux and part of FreeBSD, not macOS; Ubuntu's default `ptrace_scope` blocks it, needs 0 or root | [reptyr README](https://github.com/nelhage/reptyr) |
| Refused by default when the target has children ("shares process group"), needs `-T`; processes started in an ssh session often need root even with `-T` | [issue #24](https://github.com/nelhage/reptyr/issues/24), [#84](https://github.com/nelhage/reptyr/issues/84) |
| claude spawns children (Bash tool, MCP servers), so it likely falls in the "has children" case | **Inference**, not tested on claude |
| On macOS `task_for_pid` requires the target not to use the hardened runtime or to have the `get-task-allow` entitlement; otherwise not even root can, unless SIP is off | [Debugging on Mojave](https://lapcatsoftware.com/articles/debugging-mojave.html), [get-task-allow analysis](https://afine.com/to-allow-or-not-to-get-task-allow-that-is-the-question) |
| The local claude 2.1.353 is an Anthropic-signed arm64 binary with `flags=0x10000(runtime)` and only `allow-jit`, `disable-library-validation`, **no `get-task-allow`** | Measured with `codesign -dvv`, `codesign -d --entitlements -` |
| ∴ PTY seizure on macOS does not work with SIP on | From the two rows above |
| On macOS a non-root `TIOCSTI` on another terminal returns `Permission denied` | Tested with a throwaway PTY |
| Since Linux 6.2, with `dev.tty.legacy_tiocsti` 0 it needs `CAP_SYS_ADMIN`; the kernel default is on, some distributions turn it off | [man7 TIOCSTI](https://man7.org/linux/man-pages/man2/TIOCSTI.2const.html), [LKML patch](https://lkml.kernel.org/lkml/20221227234159.y53uxqc6i2tkd4nq@begin/t/) |
| A bystander opening another's slave cannot read the process output: output is written to the slave and read only from the master side; reads on the slave side get input-direction data | tty semantics; my read experiment was inconclusive (read empty), **not used as evidence** |

### 3.2 Terminal emulator interfaces

| Terminal | Read screen | Send keys | Precondition | Source |
|---|---|---|---|---|
| tmux / screen | Yes (`capture-pane`, `pipe-pane`) | Yes (`send-keys`) | The session is already inside | General knowledge, not rechecked in this research |
| kitty | `get-text` (page truncated, reading other windows **unconfirmed**) | `send-text`, `send-key` | `allow_remote_control` in `kitty.conf`, start with `--listen-on` | [kitty remote control](https://sw.kovidgoyal.net/kitty/remote-control/) |
| wezterm | `wezterm cli get-text` (fetch failed this time, parameters **not verified**) | `send-text` | CLI available by default | Not verified |
| iTerm2 | `async_get_screen_contents` (visible area only), `get_screen_streamer` stream | `async_send_text` | Python API enabled in iTerm2 settings (the page **does not say**) | [iTerm2 Python API](https://iterm2.com/python-api/session.html) |
| Terminal.app, VS Code terminal, Windows Terminal | No stable interface found | Not found | — | Not verified |

### 3.3 Claude cross-session messaging (inbox socket)

Source: [official docs, Message your other Claude Code sessions](https://code.claude.com/docs/en/cross-session-messaging), with pid file fields checked locally.

| Fact | Note |
|---|---|
| Each session binds a Unix socket, mode 0600, current user only; path in `messagingSocketPath` of `~/.claude/sessions/<pid>.json` (locally `/tmp/cc-socks/<pid>.sock`), also shown by `/status` | Both local sessions have it, permissions `srw-------` |
| The file also has `peerProtocol: 1`, `peerFeatures: [notify_idle, reply_across_default_dirs, artifact_yield]`, `status`, `statusUpdatedAt`, `entrypoint` | Measured; `entrypoint` distinguishes `cli` and `claude-vscode` |
| When the session is idle a received message **starts a new turn**; when busy it is read between tool calls | Official docs |
| Messages are presented as "text from another session", not user consent: **cannot answer pending permission prompts, slash commands not executed** | Official docs, explicit |
| A target in "skip permission prompts" mode **holds for user approval** by default; otherwise delivered by default | Official docs; an external program counts as "undeclared permission class" under this rule |
| Sessions with `crossSessionInbound` set to `refuse` drop all messages | Official docs |
| Only the auth line `{"type":"auth","token":"…"}` of the wire format is published (may be omitted on macOS, Linux); **the message body JSON is unpublished** | Official docs |
| Replies go to a reply address; an external program must bind its own socket to receive them | Docs describe only Claude-to-Claude use; feasibility for external programs **unverified** |
| `notify_when_idle`: one-time subscription to "the session next becomes idle or exits", expires in 12 hours | Official docs; used via the `SendMessage` tool, how external programs subscribe is **unpublished** |
| Messages between local sessions **do not go through Anthropic servers** | Official docs |

## 4. Light collaboration mode: what it can give users

Build "no kill" abilities from existing verified signals, doing first what needs no unpublished protocol:

| Ability | Signal source | Status |
|---|---|---|
| See which sessions exist, busy or idle | pid file `status`, `statusUpdatedAt` (`external.rs` already reads it) | Present |
| Idle notification (trigger source for push) | Poll `status` for busy → idle | Can do now, no reverse engineering |
| View conversation (read only) | Incremental read of `~/.claude/projects/<encoded dir>/<sessionId>.jsonl` | File existence confirmed; **line format not parsed** |
| Send new instructions to an idle session | inbox socket | **Needs reverse engineering the message JSON**; no official stability |
| Approve permission prompts | inbox socket **no**; PermissionRequest hook yes | Only for sessions started after configuring the hook |
| See screen, press arrows, Esc | None | Not possible, belongs to option B / adapters |

Product cost: this mode is a **conversational** view, not a raw terminal, and blurs our difference from the official mobile client in the "what the phone shows" row, which the comparison table must state honestly.

## 5. Recommended approach (four tiers)

```mermaid
flowchart TD
    S[Phone wants to take over a session] --> Q1{Was it started through rd-host}
    Q1 -- yes --> B[Option B: same PTY, no kill, full screen]
    Q1 -- no --> Q2{Inside tmux/screen/iTerm2/kitty/wezterm}
    Q2 -- yes --> AD[Terminal adapter: read screen + send keys, no kill]
    Q2 -- no --> Q3{What does the user want}
    Q3 -- only send instructions, watch progress, get notified --> L[Light collaboration: inbox socket + jsonl + pid status]
    Q3 -- full terminal --> K[Current: end the process + resume, or fork]
```

| Tier | What | Acceptance | Effort | Risk |
|---|---|---|---|---|
| 1 | **Make sessions continuable from birth**: `rd-host install-shim` places same-named wrappers for `claude`, `codex` etc. in `~/.rustdev/bin` at the front of PATH, automatically using `rd-host run`; if the host is not running, hand straight to the real binary without blocking the user | Type `claude` in a brand new terminal, the phone attaches to the same screen, the session survives closing the local window | M | Wrappers conflict with the user's aliases or nvm; a dead host must not stop `claude` from opening |
| 2 | **Terminal adapters**: tmux first (no extra precondition), then iTerm2, kitty, wezterm | Per terminal: phone sees the same screen as local and phone keys go in; turning the adapter off leaves the session unaffected | tmux S, others M each | Users must enable each interface; screen reads are snapshots, not a byte stream |
| 3 | **Light collaboration**: first "idle notification + read-only conversation view"; then inbox instructions | Phone gets an "idle" notification; phone shows the last N turns; (later) a sentence from the phone starts a new turn in an idle session | notification S; read-only view M; sending M + reverse engineering | Sending depends on an unpublished format that may break with Claude Code versions; needs a per-version compatibility matrix with fallback to kill + resume |
| 4 | **Keep kill + resume**, plus a "fork and continue (`--fork-session`)" option | Original terminal unaffected after forking; the confirmation dialog says "the original process will be ended" or "a fork will be opened" | S | A fork loses "allow for this session" grants |

Given up: PTY seizure is impossible on macOS; on Linux only as an **experimental switch**, not on the default path.

## 6. Verification still needed (by value)

| # | Verification | Method | Pass criteria | Precondition |
|---|---|---|---|---|
| V1 | inbox message format | Start two throwaway claude sessions, put a forwarding proxy before the target socket, have one `SendMessage` the other and record the wire | Field table of the message JSON; a self-written external program can deliver text to an idle session and start a turn | A little API quota; **needs your consent** |
| V2 | External program receiving replies / subscribing idle | On top of V1 bind our own reply socket | Receives reply text and one idle notification | Same |
| V3 | Incremental jsonl parsing | Parse a finished session file into conversation turns | User messages, assistant messages, tool calls shown separately | Read only, no quota |
| V4 | Whether sessions started by the host also write pid files and open an inbox | Start one with `rd-host run claude`, look at `~/.claude/sessions/` | Yes / no, and if yes all fields present | A little quota |
| V5 | tmux adapter feasibility | Run claude in tmux, drive with `capture-pane` + `send-keys` | Screen matches, permission prompts can be approved by external keys | None |
| V6 | reptyr + claude on Linux | On RK3588 Ubuntu set `ptrace_scope=0` and try `reptyr -T` | Success / failure and error | Needs a system setting change, **needs your consent** |

V3 and V5 cost no quota and change no system, and can be done directly.
