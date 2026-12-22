# Remote real-device acceptance guide

The Linux and Windows machines may be in different places. This page explains how to complete three-platform parity acceptance without a shared LAN.

## Principles

- **Automatable items run from scripts**: artifact checks, dependency checks, command-line smoke tests, source tests. Output is `[PASS]/[FAIL]/[SKIP]` lines and a `RESULT:` summary; a non-zero exit code means failure.
- **GUI items must run on a logged-in interactive desktop**: plain SSH (no `DISPLAY`), Windows service sessions and sessions with nobody logged in cannot verify tray, autostart, windows, fonts or preview. On Linux use the local desktop, VNC or an X11-forwarded session; on Windows log in to the same account via RDP or the console.
- **Transfer artifacts and scripts only, never credentials**: copy the target directory under `dist/` and the matching `scripts/verify-*` to the target machine. The server address and pin are already compiled in (read from `server.yaml` at build time), so the target needs no configuration.
- **Verify before running**: check checksums on the target first; the acceptance scripts do the same and abort on a mismatch.

## Remote acceptance on Linux

1. On the build machine (or the Linux machine itself):

   ```bash
   ./scripts/package-linux-deb.sh          # one rustdev-host deb, four binaries and SHA256SUMS
   ```

2. Copy the whole `dist/<arch>-linux/` directory and `scripts/verify-linux.sh` to the target from anywhere, for example:

   ```bash
   scp -r dist/aarch64-linux user@linux-host:~/rustdev-dist/
   scp scripts/verify-linux.sh user@linux-host:~/rustdev/
   ```

3. SSH to the Linux machine (run the command-line automatic items first):

   ```bash
   cd ~/rustdev && ./verify-linux.sh --dist ~/rustdev-dist/aarch64-linux --skip-tests
   ```

   If the source is on the machine, `--tests` also runs `cargo test`.

4. Manual GUI items: on the physical console or a VNC/GNOME desktop (logged-in user), confirm the `[MANUAL]` list at the end of the script item by item:

   ```bash
   sudo apt install ./rustdev-dist/aarch64-linux/rustdev-host_*.deb
   rd-host-ui
   ```

   Test both **Xorg** and **Wayland + XWayland** sessions; on pure Wayland without XWayland confirm that preview shows a degradation notice rather than a blank area. Keep screenshots (light/dark, Chinese, preview, tray, autostart).

## Remote acceptance on Windows

1. On the Windows machine (needs rustup `x86_64-pc-windows-msvc` and VS Build Tools):

   ```powershell
   powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
   ```

   Optionally add `-StaticCrt` to verify static CRT packaging.

2. Copy `dist\x86_64-windows\` and `scripts\verify-windows.ps1` to the target Windows machine (`scp`, a share, the remote desktop clipboard or object storage all work).

3. Run the automatic items over WinRM/SSH or local PowerShell:

   ```powershell
   powershell -ExecutionPolicy Bypass -File scripts\verify-windows.ps1 -DistDir <target-dir> -SkipTests
   # drop -SkipTests when the source is present; add -InstallTest to verify install/uninstall
   ```

4. **Manual GUI items**: log in as the target user via RDP or the console (not a service session), install with `install.ps1`, and confirm the `[MANUAL]` list at the end of the script: tray, theme/fonts, WebView2 preview, external takeover, agy bridge, local channel, autostart, single instance and TUI. Keep screenshots and the `Start-Transcript` log.

## Fixed acceptance matrix

| Platform | Environment | Must cover |
|---|---|---|
| Linux | x86_64: Xorg | All automatic items + full GUI list |
| Linux | x86_64: Wayland + XWayland | Same; confirm preview, scaling and input method |
| Linux | arm64 (if hardware is available) | Install, start, CLI/TUI, basic GUI |
| Windows | Windows 10 x64 | Automatic items + `-InstallTest` + full GUI list |
| Windows | Windows 11 x64 | Same |

## Pass criteria

- Automatic scripts report `RESULT: PASS` with no unexplained `FAIL`; each `[SKIP]` needs a reason in `docs/Platform-Parity.md`.
- All `[MANUAL]` items pass, with screenshots and logs archived.
- Afterwards confirm that no processes remain (`rd-host` / `rd-host-ui` / session children) and no test files are still held open.
- At each stage mark ✅ only for items that passed on real devices; unverified items stay "implemented, awaiting device acceptance".
