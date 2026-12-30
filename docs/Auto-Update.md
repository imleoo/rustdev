# Auto update

Every client downloads new versions from the relay it was built for, falls back to GitHub Releases, verifies them, and installs on user confirmation.

```
build time: RD_SERVER=wss://<host>/rustdev/ws   RD_UPDATE_KEY=<ed25519 public key, hex>
                         |
client -> https://<host>/rustdev/update/manifest.json + manifest.json.sig
          verify signature -> newer version? -> download -> check size + SHA-256 -> "Install"
```

## Fallback to GitHub

| Relay result | What the client does |
|---|---|
| Valid manifest, newer version | Downloads from the relay; if the package download fails, takes the same file from the GitHub release `v<version>` |
| Valid manifest, nothing newer | Stops; GitHub is not asked |
| Unreachable, nothing published, or invalid manifest | Reads `manifest.json` + `.sig` from the latest GitHub release; if that fails too, reports the relay error |

A manifest from GitHub is accepted only if its signed `relay` field equals the relay the client was built for, so a client is never moved to another relay by an update. Clients of other relays therefore do not use GitHub.

## Behaviour per client

| Client | Package used | Install step |
|---|---|---|
| Android | `RustDev-Android-<v>.apk` | System installer, user confirms |
| macOS app | `RustDev-Host-macos-arm64.zip` | Replace the `.app`, restart |
| Windows (installer) | `RustDev-Host-setup.exe` | Silent installer |
| Windows (zip) | `rd-host-windows-x86_64.zip` | Replace binaries |
| Linux (deb) | `rustdev-host_<v>-1_amd64.deb`, `rustdev-host_<v>-1_arm64.deb` | `pkexec` (GUI) or `sudo` (CLI) |
| Linux (tar.gz) | `RustDev-Host-linux-x86_64.tar.gz`, `RustDev-Host-linux-aarch64.tar.gz` | Replace binaries |

Command line: `rd-host update`, `rd-host-tui update`, `rd-cli update`.

Restarting the desktop app or host ends running terminal and AI sessions, so nothing is installed without a click or a command. A running `rd-host` service keeps the old version until it is restarted.

## Security

| Threat | Control |
|---|---|
| Relay server compromised or files swapped | Manifest signed with an offline Ed25519 key; the server never holds it |
| Corrupted or truncated download | Size and SHA-256 from the signed manifest |
| Replay of an old manifest | Only a strictly newer version is offered |
| Path tricks in file names | Names containing separators or `..` are rejected |

Losing the private key means users must reinstall by hand to get a new public key. Back it up.

A build without `RD_UPDATE_KEY` does not self update; it only reports new GitHub releases, as before.

## Publishing (release owner)

1. Once: `cargo run -p rd-update --bin rd-release -- keygen ~/.config/rustdev/update.key`, then put the printed public key in `server.yaml` as `server.update_key`.
2. Build all packages with the new version number (and a higher Android build number).
3. `scripts/publish-update.sh <version> <dir with packages>` signs the manifest and uploads to the relay in `server.yaml`.
4. For the fallback, upload the same files to the GitHub release: `gh release upload v<version> <dir>/manifest.json <dir>/manifest.json.sig <packages>`. Only for packages built for the official relay.

Clients released before this feature need one manual install.

## Acceptance

| Check | How |
|---|---|
| Bad signature, wrong hash, older version, foreign relay are refused; fallback order | `cargo test -p rd-update` |
| Android upgrade from N to N+1 keeps login | Real phone against a published manifest |
| macOS, Windows, Linux upgrade from N to N+1 | Real machine per install kind |
