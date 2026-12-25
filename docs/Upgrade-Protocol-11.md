# Upgrading to protocol 11

Protocol 11 (unreleased, on `main` since `bcb130f`) does not work with protocol 10 (0.4.1 and 0.4.2). Host and phone app must be upgraded together. The relay does not check this version and needs no upgrade.

## What to upgrade

| Component | Upgrade | Note |
|---|---|---|
| Desktop host (`rd-host-ui`, `rd-host`, `rd-host-tui`) | Yes | Restart it after installing |
| `rd-cli` | Yes | |
| Android app | Yes | Same signing key as the installed app |
| Relay (`rd-server`) | No | |

## Order

```mermaid
flowchart LR
  A[Build host and APK] --> B[Install host] --> C[Install APK] --> D[Quit and reopen host] --> E[Verify]
```

The phone cannot connect between steps C and D. Do this at the computer: restarting the host ends every CLI session running in it, and it cannot be done from the phone once the app is upgraded.

## Steps (macOS host, Android phone)

Build from a commit newer than `bcb130f`: the phone app at `bcb130f` itself does not compile.

1. Build and package the host. The relay address and pin come from `server.yaml` or `RD_SERVER` / `RD_PIN`.

   ```sh
   ./scripts/package-macos-app.sh
   ```

2. Build the APK with the relay the host actually uses (`server` and `pin` in the host's `host.toml`, if set).

   ```sh
   cd apps/rd_app
   flutter build apk --release --target-platform android-arm64 \
     --dart-define=RD_SERVER=wss://<domain>/rustdev/ws \
     --dart-define=RD_PIN=<server public key>
   ```

3. Keep the old app for rollback, then install the new one (from the repository root).

   ```sh
   mv "/Applications/RustDev Host.app" "$HOME/RustDev Host.previous.app"
   ditto "dist/aarch64-darwin/RustDev Host.app" "/Applications/RustDev Host.app"
   ```

4. Install the APK.

   ```sh
   adb install -r --user 0 apps/rd_app/build/app/outputs/flutter-apk/app-release.apk
   ```

5. Quit RustDev Host from the tray and open it again.

Linux and Windows hosts: package with `scripts/package-linux-deb.sh` or `scripts/package-windows.ps1`, install, restart. Not verified for this upgrade.

## Verify

| Check | Expected |
|---|---|
| Connect from the phone | Session list opens, no protocol mismatch message |
| Tap an image in a project | Preview opens, pinch zoom works |
| Open a Markdown file with a local image | Image is shown |
| Copy an image on the phone, open the compose bar, tap the image button | The AI CLI receives the image |
| Leave an AI CLI waiting for confirmation | The session is marked in the list |

A protocol mismatch message means one side is still old, usually a host that was not restarted.

## Rollback

Roll back both sides.

1. Quit the host, move the previous app back to `/Applications`, open it.
2. Install the 0.4.2 APK from the GitHub release with `adb install -r --user 0`. It must be signed with the same key as the installed app. Not tested.
