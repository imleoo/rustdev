# Editor code formatting

Status: implemented (protocol 10.4), unreleased.

`Shift+Alt/Option+F` (with the editor focused) or the Format button pipes the editor buffer through the formatter installed on the machine that holds the file. No formatter is bundled and no LSP client is used.

```mermaid
flowchart LR
  A[desktop editor] -->|local project| C[rd_host::format]
  A -->|remote project: ProjectRequest::Format| H[host] --> C
  C -->|stdin → stdout, 10 s timeout| F[formatter]
  F -->|buffer unchanged meanwhile| R[replace buffer, one undo step]
```

## Formatters

| Extension | Program |
|---|---|
| `rs` | `rustfmt` (edition read from the nearest `Cargo.toml`, default 2021) |
| `go` | `gofmt` |
| `py pyi` | `ruff`, fallback `black` |
| `c h cc cpp cxx hh hpp m mm` | `clang-format` |
| `dart` | `dart format` |
| `js mjs cjs jsx ts mts cts tsx vue css scss less html htm json md markdown yaml yml` | `prettier` |

Programs are looked up in the absolute entries of `PATH`, then `~/.cargo/bin`, `~/go/bin`, `~/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin`. Project-local `node_modules/.bin` is never used.

## Behavior

| Case | Result |
|---|---|
| Success | buffer replaced, not saved; CRLF files stay CRLF on save |
| Syntax error, missing program, timeout, empty output | buffer untouched, reason shown |
| Buffer or active tab changed while running | result discarded |
| Buffer over 1 MB | refused |
| Host older than 10.4 | refused on the client; nothing is sent |

## Limits

- Formatter configs can execute code (for example a JavaScript Prettier config), so formatting only runs on an explicit action; there is no format-on-save.
- TUI and mobile app have no format action.

## Verification

| Item | State |
|---|---|
| `rustfmt`, `gofmt`, `ruff`, `clang-format`, `dart format` through `rd_host::format` | run on macOS |
| Remote format through relay and host | `remote_e2e` with `rustfmt` |
| `prettier`, `black` fallback through `rd_host::format` | not run |
| Windows (`.cmd` wrappers), Linux, pressing the shortcut on a real window | not verified |
