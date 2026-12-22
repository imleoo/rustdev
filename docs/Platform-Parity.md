# Host feature parity across three platforms (macOS baseline)

The macOS `rd-host`, `rd-host-ui`, `rd-host-tui`, `rd-workbench` and release packages are the behavioral baseline. The table records, per feature number, the macOS behavior and how Linux/Windows are verified; a status becomes ✅ only after real-device acceptance.

## Automation entry points

| Platform | Command | Covers |
|---|---|---|
| macOS | `cargo test --workspace` | All Unix tests and cross-platform pure logic tests |
| Linux | `.github/workflows/linux.yml`, `scripts/package-linux-deb.sh` | Build of all targets, unit/integration tests, deb dependency and component checks |
| Windows | `.github/workflows/windows.yml`, `scripts/check-windows.sh` | Build of all binaries, tests runnable on Windows, cross type check |
| Real devices | `scripts/verify-linux.sh`, `scripts/verify-windows.ps1` | Runtime acceptance and log collection on remote machines |

## Feature matrix

| ID | Feature | macOS baseline | Linux | Windows |
|---|---|---|---|---|
| H1 | Resident host, account join, device code, protocol 6 | ✅ | Implemented (awaiting device acceptance) | Implemented (awaiting device acceptance) |
| H2 | PTY session create/attach/input/resize/restore | ✅ | Implemented (awaiting) | Implemented (awaiting) |
| H3 | Session end: graceful exit, process tree cleanup, failure trace | ✅ group SIGHUP→SIGKILL | Implemented (awaiting) | Implemented (awaiting) |
| H4 | Local channel `rd-host run/attach/ls`, `Ctrl-] d` | ✅ Unix socket | Implemented (awaiting) | Implemented (awaiting) |
| H5 | External AI process list and takeover (claude/codex/codebuddy/agy) | ✅ | Implemented (awaiting) | Implemented (awaiting) |
| H6 | File tree browse, edit, save, conflict detection | ✅ | Implemented (awaiting) | Implemented (awaiting) |
| H7 | File safety: identity-checked delete, atomic save, sensitive paths | ✅ dev+ino | Implemented (awaiting) | Implemented (awaiting) |
| H8 | Git status/diff/stage/commit/push | ✅ | Implemented (awaiting) | Implemented (awaiting) |
| H9 | Project auto-discovery and explicit open | ✅ | Implemented (awaiting) | Implemented (awaiting) |
| H10 | Quotas: claude/codex/agy/codebuddy, agy status line bridge | ✅ | Implemented (awaiting) | Implemented (awaiting) |
| H11 | Desktop three-column layout, remote hosts, Markdown/HTML/media preview | ✅ | Implemented (awaiting) | Implemented (awaiting) |
| H12 | Themes (system/light/dark), Chinese fonts | ✅ | Implemented (awaiting) | Implemented (awaiting) |
| H13 | Tray residency, background on window close, exit confirmation | ✅ | Implemented (awaiting) | Implemented (awaiting) |
| H14 | Autostart, single-instance wake, coexistence with headless | ✅ | Implemented (awaiting) | Implemented (awaiting) |
| H15 | Terminal UI (three columns, edit, Git, takeover, help) | ✅ | Implemented (awaiting) | Implemented (awaiting) |
| H16 | Command line `rd-host` / `rd-cli` / `rd-spawn` | ✅ | Implemented (awaiting) | Implemented (awaiting) |
| H17 | Packages contain all components, complete dependencies, checksums | ✅ | Implemented (awaiting) | Implemented (awaiting) |

## Real-device acceptance matrix

- Windows 10 x64 and Windows 11 x64.
- Linux x86_64: both Xorg and Wayland + XWayland sessions; add install and basic use on arm64 hardware if available.
- GUI cases must run on a logged-in interactive desktop. Over plain SSH or headless sessions run only command-line cases; confirm interactive items by hand and keep screenshots.
