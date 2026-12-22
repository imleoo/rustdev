# Remote development: design decisions and known limits

This page replaces round-by-round review notes and is a fixed input to later reviews. Reviews must **no longer** report anything under "Known limits" below as P0 / P1.

## Release bar

| Level | Definition |
|---|---|
| P0 | A normal operation loses data / escapes the project directory / commits by mistake |
| P1 | A normal operation produces a wrong state |
| Known limit | An external tool replaces on-disk objects, changes repository internals or Git config, or swaps the process being taken over inside the confirmation window (milliseconds to seconds). The only requirement: never escape the project, never delete the wrong thing |

## Key design decisions

| Topic | Decision |
|---|---|
| Protocol | Version 6: `InputTo` / `ResizeTo` carry the target session ID and the host drops mismatched input; upgrade the host first, then clients. Local IPC keeps the old `Input` / `Resize` |
| Session IDs | High bits carry the host start time, so old IDs are invalid after a restart |
| Phone attach | `session_flow.dart`, a pure Dart state machine: requests queue, only one in flight, timeout reconnects |
| Git requests | `GitReq` / `GitReply` carry a request ID (`git_sync.rs`); only the reply to the in-flight request is accepted |
| PTY IO | `ptyio.rs`: non-blocking + `poll`, cancellable; bounded input queue (1 MiB total) with its own writer thread |
| Rejected input | After a rejection, everything except a lone Ctrl-C pauses until the line is cleared or confirmed in the UI (the host cannot know all the shell's submit keys) |
| Process cleanup | The host owns the process group from creation; ending = SIGHUP the group → 3 s → SIGKILL the group. `nohup` processes in the same group end too; use `setsid` to keep them |
| File operations | `entry_path` does not follow a link at the last component; new files use `create_new`; writes go to a temp file in the same directory then replace; in-process write lock |
| Saving | Desktop save receipts are matched by content SHA-256; conflict overwrite is based on the disk version the user saw |
| Push | Before pushing, recheck current branch, HEAD and `get-url --push`; push by remote name (`-u` the first time), never `--force` |
| Commit | Record `{HEAD, branch, staged tree}` when the message box opens and recheck before committing |
| Modals | On desktop, `any_modal_open()` is the only definition of "what is modal"; TUI confirmations accept only the documented keys, and any modifier other than Shift does not count |
| TUI prefix | `Ctrl-5` and `Ctrl-]` are indistinguishable, so both are the prefix; pressing twice sends `0x1d` |

## Known limits

| Item | Notes |
|---|---|
| External replacement of disk objects | An external tool replaces a directory / file / link during confirmation: only guaranteed not to escape the project or delete the wrong thing |
| Taking over external processes | Keeps the `TakeoverChecked` object comparison, `TakeClaim` mutual exclusion and three-state `Liveness`; no extra locked recheck for the tiny window before the signal in which the process switches session or directory, or closes concurrently |
| Git internal concurrency | Another terminal changes Git config or remote URLs inside the confirmation window; `pushRemote` / `pushDefault` are not resolved by Git's rules |
| Windows | Code is on par with the macOS baseline (Job Object, local channel, external takeover, file identity, agy bridge, tray/autostart); ConPTY, PEB reading, tray exit and others still await real-device acceptance (see [Remote verification](Remote-Verification)) |
| Descendants outside the process group | Daemons started with `setsid` and foreground jobs under job control are not ended |
| Terminal search | `σ` and `ς` do not match each other; zero-width combining characters highlight at least one cell |
| Remote input returns `true` | It only means the input entered the local send channel; the host may still reject it asynchronously |
| Phone product scope | Taking over external AI CLIs from the phone and editing source directly go beyond the "remote writes Markdown only" design scope |
| Experience items not done | Account refresh and terminal connections kicking each other, session-to-project ownership, scrollback catch-up during disconnects, size sync across devices, multi-line paste protection on the phone, restoring dirty remote buffers after reconnect |
| Not measured | Real devices, real weak networks, Chinese input methods, rotation, small screens, accessibility, actual desktop GUI interaction |
| Android ABI | The app installs only on arm64-v8a (`abiFilters` and release packaging excludes in `build.gradle.kts`), so x86_64 emulators cannot install release builds; adjust both if multi-ABI packages are ever produced with `--split-per-abi` |
