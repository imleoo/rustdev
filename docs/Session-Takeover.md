# Session takeover: one CLI session shared by the computer and the phone

Status (2026-12-13): **M1 (option B), M2 (claude) and M3 (discovery for codebuddy, codex, agy) implemented; the local desktop UI, console UI and phone app all have an "tools in other terminals" list with takeover; the phone app UI code is complete (0.3.0 #14), not accepted on a device**. Goal: the claude / codex / codebuddy / agy in use on the computer can be continued from the phone.

| Milestone | Status |
|---|---|
| M1 option B: start and attach locally through the host | ✅ code in `crates/rd-host/src/local.rs`, `local_client.rs`; integration tests `tests/local.rs` (9), client unit tests 6; 11 end-to-end checks with real binaries in a pseudo terminal pass |
| M2 option A: discovery and takeover of claude | ✅ protocol raised to 4; code in `crates/rd-host/src/external.rs`; 16 unit tests, 1 full-chain end to end (real `ps`, real process in a real pseudo terminal, real SIGTERM, full Noise link); all 7 mutation checks caught. **A takeover has not been completed with real claude**, see §4.5 |
| M3 option A: codex, codebuddy, agy | ✅ measured on real processes and implemented 2026-12-13: codebuddy **confirmed** via pid file; codex **guessed** from directory and start time (takeover needs confirmation); agy has no reliable mapping, **listed only, cannot be taken over**. Code in `external.rs`, `rd-host external` prints the local discovery result; unit tests cover interpreter-launched command lines, pid file validation and the codex session matching cases |
| M4 UI | Local desktop UI (right column "AI tools in other terminals on this computer") and console UI (`E` key) ✅; phone app 🟡 code and unit tests done (0.3.0 #14: entry on the session page, confirmation dialog, busy hint), **not walked through against real claude on a device**; M1 needs no app change, the phone session list already shows locally started sessions |

## 1. Conclusion

| Scenario | Possible | Option |
|---|---|---|
| CLIs started from now on, switching between computer and phone at any time | ✅ screen and process fully continue | **B: start through the host** (the local terminal also attaches to the host PTY) |
| A CLI already running in Terminal / iTerm | ⚠️ only the conversation continues, not screen or process | **A: discover + resume takeover** (end the original process, resume in a host PTY) |
| Seize the running process directly | ❌ | The original PTY master belongs to the terminal emulator; macOS has no `reptyr`, Linux needs ptrace permission and full-screen TUIs often garble |

Primary option B, fallback option A.

## 2. Architecture

```mermaid
flowchart LR
    subgraph Host machine
        T[Local terminal<br/>rd-host attach] -- Unix socket 0600 --> H
        H[rd-host<br/>Session = PTY + vt100] --- C[claude / codex / ...]
    end
    P[Phone app] -- existing L3 protocol --> H
```

`Session` already supports multiple subscribers (`subs` in `session.rs`); the local terminal is just one more attacher, **neither the PTY layer nor the phone protocol changes**. The phone's `ListSessions` automatically sees locally started sessions.

## 3. Option B: start through the host

### 3.1 Commands (`rd-host` subcommands, no new binary)

| Command | Behavior |
|---|---|
| `rd-host run <tool> [--cwd DIR]` | Ask the local host for a new session and attach; the local terminal enters raw mode |
| `rd-host attach <id>` | Attach to an existing session (including phone-created ones) |
| `rd-host ls` | List sessions: id, tool, directory, running state, attach count |
| Detach keys `Ctrl-]` then `d` | Detach the local terminal, session keeps running; press `Ctrl-]` twice to send a real `Ctrl-]` |

### 3.2 Local channel

| Item | Rule |
|---|---|
| Channel | Unix domain socket `~/.rustdev/host.sock`, directory 0700, socket 0600; named pipe on Windows (see [Windows host](Windows-Host)) |
| Authentication | File permissions: only the same system user can connect; no Noise. Equivalent to the existing rule that any device able to connect to the host can run any command |
| Protocol | Reuses the **message types** and version handshake of `ClientMsg` / `HostMsg`, handling only the session subset (`ListSessions`, `ListTools`, `NewSession`, `Attach`, `Detach`, `Input`, `Resize`, `Kill`); project, file and git messages answer `not available on the local channel`. Encoding is `u32 big-endian length \| postcard` straight over the socket without Noise (`MsgConn` is bound to a Noise connection, hence the separate `LocalConn`) |
| Peer check | Besides file permissions, every `accept` verifies the peer uid equals the host uid |
| Tool allowlist | The same `ToolRegistry`; locally only registered programs can be started too |
| Size | "Last attacher wins" as before; the local terminal sends `Resize` when resized |

### 3.3 Known costs

| Cost | Impact | Mitigation |
|---|---|---|
| When the host process exits, sessions started through it end too | One more dependency than running directly in a terminal | Keep the host running with launchd / systemd (see [Host setup](Host-Setup)); `run` errors when the host is not running instead of silently starting directly |
| Local terminal scrollback | The terminal's own scrollback only has output after attaching; the snapshot restores only the visible screen | Use the CLI's own paging; not solved in this phase |
| Phone and computer typing at once | Keys interleave into one PTY | No lock, same as tmux with multiple clients; `ls` shows the attach count |

### 3.4 Acceptance

| # | Item | Method | Result |
|---|---|---|---|
| B1 | A locally started session is visible and attachable from the phone side (`SessionManager`), all ends see the same screen, input from either is seen by all | `tests/local.rs::b1`; the phone side is simulated with the same `SessionManager` inside the host, **not verified on a real device** | ✅ |
| B2 | Closing the local terminal window keeps the session process, removes the subscription, and re-attach can continue typing | `tests/local.rs::b2` | ✅ |
| B3 | After detach, `attach` again restores the same screen | `tests/local.rs::b3`; pseudo terminal end to end (ordinary shell). **Restore of full-screen programs like claude, codex, less relies on the P0② verification, not retested separately on this channel** | ⚠️ |
| B4 | Refuse when the directory is not 0700, is a symlink, or the target is an ordinary file; do not displace a listening host; clean stale sockets; new directory 0700, socket 0600 | `tests/local.rs::b4_*`, `bind_does_not_steal...` | ✅ |
| B5 | Other system users cannot connect to the socket | Directory 0700 + peer uid check. **Not tested**: needs a second system user; only file permissions are tested, the uid branch has no coverage | ❌ unverified |
| B6 | Unregistered tool → `unknown tool`; nonexistent directory refused; project, file, git messages refused without creating a session | `tests/local.rs::b6` | ✅ |

Mutation checks: deliberately breaking the directory permission check, the existing host detection, the socket permissions, the unsubscribe on disconnect and the refusal branches each makes the corresponding test fail.

## 4. Option A: discover and resume takeover

### 4.1 Resume usage of each CLI (checked with `--help` on this machine 2026-12-11)

| Tool | Version | Resume command | Session ID source (running process → session) | Verification |
|---|---|---|---|---|
| claude | 2.1.345 | `claude --resume <sessionId>` | `~/.claude/sessions/<pid>.json`: has `sessionId`, `cwd`, `kind`, `status` (`busy` / `idle`) | ✅ fields checked on a running process |
| codex | 0.177 | `codex resume <uuid>` | **No pid file, and the process does not hold the session file.** By the process working directory (`lsof -d cwd` or `/proc/<pid>/cwd`) and start time, look in `~/.codex/sessions/**/rollout-*-<uuid>.jsonl`: the file was written after the process started and `cwd` in the first `session_meta` line matches; prefer the one whose `timestamp` is right next to the process start (new session, measured 6 s apart), else the most recently written (continuing an old session) | ✅ checked on real processes 2026-12-13; a **guess**, `confirmed=false`, takeover requires confirmation |
| codebuddy | 2.164.0 | `codebuddy --resume <sessionId>` | `~/.codebuddy/sessions/<pid>.json`: has `pid`, `sessionId`, `cwd`, `startedAt` (ms), `kind`; **no status field**. The command line is `node /opt/homebrew/bin/codebuddy …`, the first word is `node`, so look at the script name | ✅ checked on two real processes 2026-12-13; confirmed, but status always unknown, takeover requires confirmation |
| agy | 1.5.30 | `agy --resume <conversationId>` | A running process **holds no** session file (`presence/<id>.lock`, `conversations/<id>.db` not open), `history.jsonl` has only `workspace` and time, no session ID; the current agy process had no session on disk at all. `--continue` means "globally latest" and cannot distinguish directories | ✅ checked 2026-12-13: **no reliable mapping**, listed only, cannot be taken over |

All four support resume by ID, so option A is feasible; the only difference is how to learn the session ID of a running process.

### 4.2 Discovery rules (claude, implemented)

| Step | Rule |
|---|---|
| Enumerate | `ps -axo pid=,uid=,tty=,lstart=,command=` (`LC_ALL=C`). Keep: current user, has a controlling terminal, command name (basename of the first word) in `ToolRegistry` |
| Exclude | Background processes without a terminal (such as codex `app-server`), other users' processes |
| Session info | Read `<CLAUDE_CONFIG_DIR or ~/.claude>/sessions/<pid>.json` (≤ 64 KB, file name built from the numeric pid, no path traversal): `sessionId`, `cwd`, `status` |
| File trust | `pid` in the file must equal the process pid; `startedAt` within 10 s of the `ps` start time (excludes stale files left by a crashed process with the same pid); `kind` must be `interactive`; `sessionId` passes the character check of §4.3. Otherwise not listed |
| Directory | Use `cwd` from the pid file, not `lsof`: claude archives sessions by start directory and resume must be in the same directory |
| Status | `idle` in the file → `Idle`, `busy` → `Busy`, anything else → `Unknown` |
| Read only | Conversation content is not read; only the pid file |
| Tools started by an interpreter | If the first word is `node`, `bun`, `deno`, `python`, `ruby`, the basename of the next word not starting with `-` is the tool name (`node /opt/homebrew/bin/codebuddy` → codebuddy) |
| Non-interactive usage | codex subcommands such as `app-server`, `exec`, `mcp-server`, `login` are not interactive terminal use and are not listed |
| Excluding the host's own sessions | Terminal names used by sessions the host opened in PTYs (including phone and local UI ones) are excluded from the `ps` result, for both discovery and takeover; otherwise taking them over would kill your own session |
| No mapping | agy is listed with empty `session_id`; codex likewise when no session is found. Takeover of both is refused (`no session id`), **the original process is not ended even with force** |
| Launch flags after takeover | Original launch flags (such as `--dangerously-skip-permissions`) are **not carried over**: it starts with the tool registry arguments plus the resume arguments. Intentional: switches like "skip permission prompts" are not silently passed to the new process |

### 4.3 Takeover flow

```mermaid
sequenceDiagram
    participant P as Phone
    participant H as rd-host
    participant O as Original process
    P->>H: ListExternal
    H-->>P: External[pid, started, tool, cwd, session_id, confirmed, status, tty]
    P->>H: Takeover{pid, started, force}
    H->>H: Rediscover and verify pid + started (client-provided session ID not trusted)
    alt process changed / status not Idle without force / directory missing / session limit reached
        H-->>P: Error (original process untouched)
    else
        H->>O: SIGTERM after checking start time again
        O-->>H: exit (poll until the process is gone, at most 10 s)
        H->>H: Start with resume arguments in a PTY, same cwd
        H-->>P: Attached + Snapshot
    end
```

Difference from the design draft: no SIGINT (interactive claude only cancels the current turn on the first Ctrl-C, it does not exit), only SIGTERM; timeout does **not escalate to a kill**.

| Safety rule | Implementation |
|---|---|
| Start resume only after confirming the original process exited | Check the process table every 100 ms; on timeout return a `timeout:` error, do not start resume and do not force kill |
| Non-`Idle` refused by default, needs `force` | `Busy` and `Unknown` refused (only an explicit `idle` passes); error starts with `busy:` |
| Guessed sessions need confirmation | Refused when `confirmed=false` without `force` (`unconfirmed:`); claude is always `confirmed=true`, this rule is for M3 |
| pid reuse check | The client sends `pid + started`; the host rediscovers and matches exactly; checks `ps` again before signalling and does not send if the start time changed |
| No ability to kill arbitrary pids | Only processes listed by discovery and belonging to registered tools can be ended; `pid ≤ 1` or `> i32::MAX` always refused (otherwise `kill` would target a process group) |
| Pre-check before acting | Confirm the tool is registered, running sessions not full and the original directory exists before ending the process; otherwise no session could be created and the user would have lost the process for nothing |
| Start still fails after ending | The error states "the original process has ended" and the `claude --resume <id>` that can be run manually on the host |
| Session ID validation | `^[A-Za-z0-9][A-Za-z0-9_:-]{0,127}$`: the ID comes from a disk file, prevents argument injection on the command line; must not start with `-` |
| Fixed resume argument template | Generated by code (`claude` → `--resume <id>`), appended after the registry arguments; the client cannot pass arguments |
| Original launch flags not inherited | After takeover the arguments of `claude` in the host tool registry apply; `--model` etc. used by the original process are not carried over |

### 4.4 Protocol changes

Protocol version 3 → 4, variants only appended at the end of enums (rule in [Design](Design) §4.7). **A new host and an old app cannot talk** (`expected Hello with version 4`), upgrade both. The app forwards `External` to Dart since 0.3.0 #14 (`HostEvent.externals`).

| Direction | Added | Meaning |
|---|---|---|
| Client → host | `ListExternal` | Query local processes that can be taken over |
| Client → host | `Takeover{pid: u32, started: i64, force: bool, rows, cols}` | Take over per 4.3 and attach; success returns `Attached` + `Snapshot`, failure `Error` |
| Client → host | `TakeoverChecked{pid, started, force, rows, cols, tool, cwd, session_id}` (protocol 6) | Like `Takeover`, also verifies the resume target the user saw when confirming: if after rediscovery tool, directory or session ID differ, refuse with `changed:` before ending the original process (`force` does not authorize a different target). Desktop and TUI always use it |
| Host → client | `External(Vec<ExternalInfo>)` | `ExternalInfo{pid, started (Unix seconds), tool, cwd, session_id: Option<String>, confirmed, status: ExternalStatus, tty}`; `ExternalStatus` is `Idle` / `Busy` / `Unknown` |

`Error` string prefixes let the UI branch: `not found`, `busy:`, `unconfirmed:`, `cwd missing`, `unsupported:`, `timeout:`, `too many running sessions`. The local channel (§3) does not offer these two messages.

### 4.5 Acceptance

| # | Item | Method | Result |
|---|---|---|---|
| A1 | The local claude appears in `ListExternal` with matching directory, session ID and status | Read-only probe of the running claude on this machine with the real discovery logic: pid, tty, directory, session ID prefix, `busy` status all correct; start time 1 s from the pid file. Also a full-chain test `takeover_a_real_process_over_the_full_stack` (start time compared independently with the wall clock) | ✅ |
| A2 | Takeover of an `Idle` process succeeds: original exits, the host starts `--resume <id>` in the original directory, phone attaches | The full-chain test uses a fake claude (`exec -a claude sleep`) and fake resume program to verify arguments, directory, original process ended, taken-over process no longer listed, repeat takeover refused. **No complete takeover with real claude**: the session in use must not be touched, and no API quota was spent creating another one with history. Another idle real claude was started and exited 0.26 s after SIGTERM (exit code 143); it was stopped at a startup dialog without writing a pid file, so **reaction to SIGTERM at the idle prompt and while busy, and whether history is complete after resume, are unverified** | ⚠️ |
| A3 | `Busy` / `Unknown` refused without `force` with the process untouched; executed with `force` | `external::tests::a3_*` | ✅ |
| A4 | Refused when the pid was reused (start time differs), process unaffected; `pid ≤ 1` and above `i32::MAX` refused | `a4_*`, `terminate_refuses_dangerous_pids`, full-chain test | ✅ |
| A5 | Session IDs containing `-x`, space, `;`, newline, `/`, `$` etc. are not listed or taken over | `session_id_validation`, `a5_*`, `a6_*` | ✅ |
| A6 | Unregistered tools, no terminal, other users, stale or malformed pid files, non-interactive sessions are not returned by `ListExternal` and `Takeover` refuses | `a6_*`, `parses_a_ps_line_*` | ✅ |
| A7 | Original does not exit within 10 s → `timeout:`, no resume, no force kill | `a7_*` (tested with grace shortened to 300 ms) | ✅ |
| A8 | Mapping for codex / codebuddy / agy | M3 | ⏳ |

Mutation checks (all caught by the corresponding tests): allowing busy, not checking start time, not detecting stale pid files, ending the original without pre-check, not validating session IDs, continuing after timeout, taking over non-interactive processes.

## 5. Milestones

| Stage | Content | Depends on | Done when |
|---|---|---|---|
| M1 | B: local socket, `run` / `attach` / `ls`, detach keys | None | B1–B6 |
| M2 | A: discovery and takeover, claude first | Independent of M1, parallel; protocol 4 | A1–A7 (claude only) ✅, real claude part of A2 ⚠️ |
| M3 | A: session ID mapping for codex, codebuddy, agy | Needs an interactive process of each to measure | A8 |
| M4 | App: "CLIs running on this computer" entry, takeover confirmation dialog, busy hint | M2 | A2 walked through on a tablet |

## 6. Risks

| Risk | Impact | Countermeasure |
|---|---|---|
| codex / codebuddy / agy have no pid mapping, sessions can only be guessed | Taking over the wrong session | With `confirmed=false` the phone forces a second confirmation; the dialog shows last modified time and directory |
| CLI upgrades change session storage path or fields | Discovery breaks | Return an empty list instead of an error; record verified versions (table above) |
| Ending the original process loses unsent input | User loss | Only `idle` by default; the dialog states "this will end the process on this computer" |
| Users keep opening the terminal directly, B unused | B's value lost | Shell alias example (`alias claude='rd-host run claude'`) in [Host setup](Host-Setup) |
