# Takeover validation with a real claude (0.2.0 #5 / A2)

Goal: run one takeover with a real claude and move A2 in [Session-Takeover](Session-Takeover) §4.5 from ⚠️ to ✅.

Takeover **ends the original claude process** and continues the conversation with `--resume` in a PTY on the host. It consumes a little API quota (claude reads the history after resume). Use a session you can afford to lose, or start a separate claude for the test.

## Prerequisites

1. The host is running (`rd-host-ui` or `rd-host`) and joined to your account.
2. A real claude is running in some terminal and **has conversation history**. If not, start one: run `claude` in a terminal, exchange a few messages, and note its directory.
3. The phone app is connected to the host, or you will verify from the desktop.

## Steps

### 1. Confirm discovery

```bash
rd-host external
```

You should see your claude: PID, terminal, tool `claude`, state (idle/busy), session ID, directory. Note the PID and directory.

### 2. Take over while idle

In the host desktop UI (`rd-host-ui`, right column, "AI tools in other terminals on this computer") or the terminal UI (`E` key), select that claude and take it over.

Observe:
- Whether the original claude process exits (`ps -p <PID>` finds nothing, or `rd-host external` no longer lists it).
- Whether the host starts a new session with `--resume <session ID>` in the original directory (it appears in the session list; attaching shows the claude screen).
- Whether the conversation history is complete after attaching.

Record: how long the original process took to exit, whether history is complete after resume, whether the directory matches.

### 3. Take over while busy (optional, needs force)

Make claude busy (give it a long task), then take over. Without force it should be refused (`busy:`); with force it runs.

### 4. Record the result

Fill the A2 row of [Session-Takeover](Session-Takeover) §4.5: method, result (✅/⚠️), duration, problems found. Then mark item 5 of 0.2.0 in Competitive-Roadmap as ✅.

## Known risks

- Takeover ends the original process: if claude is writing files or has unsaved state, it may be lost. Make sure the session is not critical.
- Resume continues only the conversation, not the screen or unfinished tool calls (by design, see Session-Takeover §1).
