# Protocol compatibility

Status: implemented in 10.3.

## Problem

Both ends require an identical `PROTO_VERSION` (`handler.rs` `hello`, `rd-core/src/client.rs` `connect_host`), so any message change forces a simultaneous upgrade of every host and phone. Upgrading a host ends its sessions.

## Version scheme: `major.minor`

| Part | Bumped when | Peers with a different value |
|---|---|---|
| major | an existing message changes (field added, removed or retyped; variants reordered) | refused, upgrade both |
| minor | only new enum variants or new behavior | work together at the lower minor |

`Hello { version: u16 }` keeps its shape and carries `major * 100 + minor`. Values below 100 are the integers already shipped.

| Version | On the wire | Content | Where it exists |
|---|---|---|---|
| 10.0 | `10` | current baseline | releases 0.4.1, 0.4.2 |
| 10.1 | `11` | image paste | release 0.4.3 |
| 10.2 | `1002` | gallery upload (the unreleased "12"), repository clone | release 0.4.3 |
| 10.3 | `1003` | scrollback history paging (`LoadHistory` / `HistoryPage`; attach sends the recent 64 KiB window) | release 0.4.3 |
| 10.4 | `1004` | code formatting (`ProjectRequest::Format`; desktop client only) | release 0.4.9 |
| 10.5 | `1005` | AI tool usage on the phone (`ClientMsg::Usage` / `HostMsg::Usage`) | unreleased |
| 11.0 | `1100` | next breaking change | |

## Handshake

| Client | Host | Exchange | Result |
|---|---|---|---|
| 10.2 | 10.2 | `1002` → `1002` | all features |
| 10.0 or 10.1 | 10.2 | `10` / `11` → host echoes it | works, old app unchanged |
| 10.2 | 10.0 or 10.1 | `1002` refused → reconnect with the number named in the refusal | works, new features hidden |
| 10.3 | 10.0–10.2 | lower version offered → host echoes it | works; old client still gets full history on attach |
| 10.3 | 10.3 | `1003` → `1003` | attach sends the recent 64 KiB window; older history via `LoadHistory` |
| 10.x | 11.x | refused | upgrade required |

## Changes

| File | Action |
|---|---|
| `rd-core/src/proto.rs` | replace `PROTO_VERSION` with `ProtoVersion { major, minor }`: wire encode/decode (including `10`, `11`), display as `10.2` |
| `rd-host/src/handler.rs` | accept the same major, echo the lower minor; refusal shows `major.minor` |
| `rd-core/src/client.rs` | one retry at the host's version; return the negotiated version |
| `rd-app-bridge`, `apps/rd_app` | expose the version; image paste needs ≥ 10.1, gallery upload and clone ≥ 10.2 |
| `CHANGELOG.md`, `docs/Upgrade-10.2.md`, `docs/Design.md` | versions written as `major.minor`; upgrade guide no longer requires lockstep |
| local channel (`local.rs`, `local_client.rs`) | exact match stays: both ends ship in one package |

Gating is mandatory: a 10.0 host would type the image paste bytes into the terminal.

## Enforcement

`postcard` is not self-describing, so a test stores the encoded bytes of one sample per message of the current major and fails when any of them changes. Fixing it means either undoing the change or bumping the major.

## Acceptance

| Check | Expected |
|---|---|
| e2e: client sends `10` to the new host | session list and terminal work |
| client against a host that only accepts `11` | connects after one retry |
| 10.1 connection in the app | gallery button hidden |
| client sends `1100` to a 10.x host | refused with both versions shown |
| golden-bytes test after reordering two variants | fails |
