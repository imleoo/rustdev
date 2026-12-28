# Upgrading to protocol 10.2

Release 0.4.3 speaks 10.3; 10.2 and 10.3 work with 10.0 (0.4.1 and 0.4.2) and 10.1 (builds from `main`): host and phone app can be upgraded in either order. 10.3 adds paged scrollback: attach sends only the recent 64 KiB when both ends have it. A new feature is available once both ends have it. The relay needs no upgrade. Rules: [Protocol-Compatibility.md](Protocol-Compatibility.md).

| Host | Phone app | Image paste | Gallery upload, clone |
|---|---|---|---|
| 10.2 | 10.2 | yes | yes |
| 10.2 | 10.0 / 10.1 | if the app has it | no |
| 10.0 | 10.2 | hidden | hidden |
| 10.1 | 10.2 | yes | hidden |

Restarting the host ends every CLI session running in it, so do step 5 when that is acceptable.

## Steps (macOS host, Android phone)

Build the host and the app from the same commit.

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
| Install the APK before restarting the host, then connect | Session list opens; gallery and clone buttons are hidden |
| Connect after the restart | The gallery button and the clone button on the projects page appear |
| Projects page, clone button, pick a GitHub repository | It appears in the project list |
| Tap an image in a project | Preview opens, pinch zoom works |
| Open a Markdown file with a local image | Image is shown |
| Copy an image on the phone, open the compose bar, tap the image button | The AI CLI receives the image |
| Open the compose bar, tap the gallery button, pick a photo | A host file path appears in the compose bar; after sending, the AI CLI can read the image |
| Leave an AI CLI waiting for confirmation | The session is marked in the list |

A protocol mismatch message means the major versions differ.

## Rollback

Either side can be rolled back on its own.

1. Quit the host, move the previous app back to `/Applications`, open it.
2. Install the 0.4.2 APK from the GitHub release with `adb install -r --user 0`. It must be signed with the same key as the installed app. Not tested.
