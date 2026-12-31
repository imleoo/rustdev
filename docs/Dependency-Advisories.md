# Dependency advisory log

Reviewed 2026-12-27 (`cargo audit` with that day's RustSec database). **1 accepted vulnerability (ignored in `.cargo/audit.toml`) and unmaintained warnings**, all "unmaintained" or "unsound in a specific API"; CI's `cargo audit` does not fail on warnings. Next review: before each release, and whenever `cargo audit` reports something new.

## By shipped artifact

From `cargo tree -i <crate> -p <artifact> --target <platform>`: these are **dependencies that actually end up in the packages**, not the whole workspace.

| Artifact (platform) | Warnings that apply |
|---|---|
| `rd-server` (Linux x86_64) | None |
| `rd_app_bridge` (Android arm64) | None |
| `rd-host` (command line, Linux) | None |
| `rd-host-tui` (Linux) | bincode |
| `rd-host-ui` (macOS, Windows) | bincode |
| `rd-host-ui` (Linux) | bincode, proc-macro-error, ttf-parser, the three zvariant crates, glib; also carries the temporarily ignored `zbus` vulnerability (below) |
| In no shipped artifact | fxhash, rand 0.7.3 (only in wry's non-release platform combinations) |

## Temporary audit ignores (`.cargo/audit.toml`)

CI runs `cargo audit` from the repository root; `.cargo/audit.toml` tells it to ignore the advisories below. Keep this table in sync with that file — every entry must have a concrete removal condition.

| Advisory | Crate | Ignored since | Why it is accepted for now | Removal condition |
|---|---|---|---|---|
| RUSTSEC-2026-0724 (medium, 5.5) | `zbus 5.19.0` | 2026-12-27 | No patched 5.x release; the fix is zbus >= 6.9.0. Checked on 2026-12-27: latest `accesskit_unix` 0.24.2 and `atspi` 0.30.0 still require zbus 5; latest `tray-icon` 0.29.0 pins `ksni 0.3.9` (zbus 5), while `ksni 0.4.0` already uses zbus 6. Only the Linux desktop D-Bus paths are affected (`eframe` → `accesskit_unix` accessibility and `tray-icon` → `ksni` tray); a local D-Bus peer sending an unknown header field could cut the app off the session bus | Upstream `tray-icon` allows `ksni 0.4` or `accesskit_unix` allows zbus >= 6.9.0: upgrade the dependency, then delete the entry from `.cargo/audit.toml` and this table |

## Disposition

| Advisory | crate | Pulled in by | Effect on us | Disposition |
|---|---|---|---|---|
| RUSTSEC-2026-0724 medium (5.5) | `zbus 5.19.0` | `eframe` → `accesskit_unix` / `atspi` and `tray-icon` → `ksni`, Linux desktop only | A local process sending a D-Bus message with an unknown header field can cut the app off from the session bus; affects only the Linux desktop accessibility/tray D-Bus connection | Accept temporarily; ignored in `.cargo/audit.toml`. Upstream `accesskit_unix 0.24.2`, `atspi 0.30.0` and `tray-icon 0.29.0` (via `ksni 0.3.9`) still require zbus 5; `ksni 0.4.0` uses zbus 6 but tray-icon pins 0.3.9. Remove the ignore once upstream allows zbus >= 6.9.0 |
| RUSTSEC-2025-0141 unmaintained | `bincode 1.3.3` | `syntect` (syntax highlighting, via `two-face`) | Only unpacks syntax and theme data **compiled into the binary**; input is not externally controllable; no known vulnerability | Accept. Wait for `syntect` to replace it; check upstream at review |
| RUSTSEC-2024-0370 unmaintained | `proc-macro-error 1.0.4` | `glib-macros` (gtk3-rs) | Proc macro, runs at compile time only, not in the binary | Accept. Disappears when the gtk3 stack is migrated (upstream wry, tray-icon) |
| RUSTSEC-2024-0429 unsound | `glib 0.18.5` | gtk3 stack (`wry`, `tray-icon`), Linux desktop only | The issue is in the `glib::VariantStrIter` iterator; this repository does not use `glib` directly. It is **not verified** whether the upstream tray and WebView code calls it, so unreachability cannot be claimed | Accept, Linux only. Fixed in newer glib, but the gtk3-rs bindings are dependencies of upstream `wry` and `tray-icon` and cannot be upgraded here alone |
| RUSTSEC-2026-0192 unmaintained | `ttf-parser 0.25.1` | `winit`'s Wayland window decorations (`sctk-adwaita`), Linux desktop only | Parses the system font used for title bars; no known vulnerability | Accept. Review after upstream `eframe/winit` upgrades |
| RUSTSEC-2026-0370, 0371, 0372 unmaintained | `zvariant`, `zbus_names`, `zvariant_derive` | eframe's accessibility layer `accesskit_unix` (AT-SPI/D-Bus), Linux desktop only | Parses local D-Bus messages; no known vulnerability | Accept. Review after upstream `accesskit` changes implementation |
| RUSTSEC-2025-0057 unmaintained | `fxhash 0.2.1` | `wry → kuchikiki → selectors` | In no shipped artifact | Nothing to do |
| RUSTSEC-2026-0097 unsound | `rand 0.7.3` | `phf_codegen`, a build dependency of `selectors` | Build dependency, in no shipped artifact; the issue requires a custom logger that calls `rand::rng()` | Nothing to do |

## Already handled

| Item | What was done |
|---|---|
| `heapless 0.7.17` (9 unsound) and `atomic-polyfill` | Came from `postcard`'s default features. The repository only uses `from_bytes` and `to_stdvec`, so the three crates set `default-features = false`; the encoding is unchanged and they are gone from the dependency tree |
| 5 yanked versions | `serde`, `serde_core`, `serde_derive` 1.0.229 → 1.0.230, `ecdsa` 0.17.0 → 0.17.1, `owned_ttf_parser` 0.25.1 → 0.25.3. **`ab_glyph` must be upgraded to 0.2.33 together**: 0.2.32 accesses a field that is private in 0.25.3 and fails to compile on Linux (the path is absent from the macOS and Windows dependency trees, so it cannot be caught locally; verify on Linux or CI) |

## How to review

```bash
cargo audit
cargo tree -i <crate> -p <artifact> --target <platform> -e normal,build   # who pulls it in, and into which artifact
```
