# Mobile code highlighting

Status: implemented (steps 1, 2, 3, 5). Step 4, the check on a phone, is pending.

Scope: syntax highlighting in the phone app's file page and Markdown code blocks. App only; no protocol, host or relay change.

Out of scope: editing code files, line numbers, diff highlighting, HTML and image rendering.

## Library

| Package | Last release | Note | Verdict |
|---|---|---|---|
| `re_highlight` 0.0.3 | 2024-02 | Dart port of highlight.js 11.9, outputs `TextSpan`, MIT | **Use** |
| `highlight` / `flutter_highlight` 0.7.0 | 2021-03 | Unmaintained; `highlight` declares SDK `<3.0.0` | No |
| `syntax_highlight` 0.5.0 | 2025-08 | Pulls in `super_clipboard` (native plugin) | No |

## Design

```
FilePage ─────────────┐
                      ├─> highlightCode(text, language) ─> TextSpan
Markdown code block ──┘          │
                                 └─ unknown language / too large ─> plain text
```

| Item | Decision |
|---|---|
| New file | `apps/rd_app/lib/code_highlight.dart` |
| Language | From file name or extension, or the Markdown fence tag. No auto-detection (slow, often wrong) |
| Registered grammars | rust, dart, python, go, javascript, typescript, java, kotlin, swift, c, cpp, csharp, bash, powershell, json, yaml, ini (also TOML), xml (also HTML), css, scss, sql, markdown, dockerfile, makefile, gradle, protobuf, diff. Import one by one, never `all.dart` |
| Theme | `atom-one-dark` (the app is dark only) |
| Size limit | Above 64 Ki characters, show plain text. The host sends up to 1 MiB |
| Caching | Highlight once per loaded file, not on every `build` |
| Line jump (`path:line:column`) | Flatten highlighted spans into runs, then apply the line and column background over those ranges |
| Markdown | An element builder on `pre` reads the fence tag; `SyntaxHighlighter` only receives the code |

## Measurement

`re_highlight` on Rust source, `flutter test` on the development Mac (JIT). Highlighting only; text layout not included.

| Characters | Time | Spans |
|---|---|---|
| 8 Ki | 40 ms | 810 |
| 32 Ki | 47 ms | 3,140 |
| 64 Ki | 119 ms | 6,728 |
| 77 Ki | 159 ms | 8,417 |

Not measured: phone release build, and `SelectableText` layout with thousands of spans. The 64 KiB limit is provisional until step 4.

## Steps

| # | Action | Acceptance |
|---|---|---|
| 1 | Add `re_highlight` and `code_highlight.dart` | Tests: plain text of the result equals the input; unknown language and oversized input give one unstyled span; a Rust keyword is coloured |
| 2 | Use it in `FilePage` | Tests: existing line and column jump behaviour still holds with highlighting on |
| 3 | Use it for Markdown code blocks | Test: a fenced `rust` block is coloured, an untagged block is plain, inline code is unchanged |
| 4 | Release APK on a phone | Open 8, 32 and 64 KiB files; no visible stall on opening or scrolling, otherwise lower the limit |
| 5 | Licences and changelog | highlight.js (BSD-3-Clause) notice shown on the app licence page next to `re_highlight`; `CHANGELOG.md` entry |

## Risks

| Risk | Mitigation |
|---|---|
| `re_highlight` has had no release since 2024-02 | All calls stay inside `code_highlight.dart` |
| Grammar regex backtracking stalls the UI on unusual input | Size limit; fall back to plain text on any exception |
| Layout cost is higher than highlighting cost | Step 4; if it fails, render by line with `ListView.builder`, which changes selection and line jump |
