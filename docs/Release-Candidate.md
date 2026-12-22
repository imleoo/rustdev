# Release candidate acceptance for the open-source preview

This page is the maintainers' release process. Pushes, pull requests and candidate builds never create a release or upload public assets. Publish manually only after verifying the artifacts. This page does not mean any candidate has passed.

1. **Lock the candidate.** Pick a SHA that passed mainline CI; run `macos-candidate`, `linux-candidate` and `windows-candidate` manually on that same ref. Confirm the three `BUILD-COMMIT` files match. Run workflows that use repository secrets only from reviewed refs; artifacts are kept seven days.
2. **Use verified installers.** macOS: unpack on a clean arm64 machine, check SHA-256 and signature, actually launch it; currently ad-hoc signed only, no notarization promised. Windows: verify unpack, tray, exit and reconnect on a real desktop; binaries are not Authenticode-signed. Linux: verify deb install, launch and uninstall. A platform that fails acceptance is not added to public assets.
3. **Sign the Android package.** At the same SHA, sign for release as in the [build notes](Design.md#android-release-signing). Check `apksigner verify --print-certs`, versionName, a monotonically increasing versionCode and the merged manifest; verify that upgrading on the same device keeps the device identity and that cloud restore and device transfer do not inherit it. With a matching Windows host and Android phone, smoke test attaching to an existing session, rotating, toggling the keyboard, resizing after reconnect, and continuing the original session.
4. **Review published files.** The dual license and third-party notices ship with each artifact; review remaining notices for Mermaid internals, Rust and Flutter. Record decisions on audit warnings and the reviewer. Check that GitHub private vulnerability reporting actually works. State how to self-host, the protocol upgrade order, architecture limits and signing status.
5. **Publish last.** Create a draft release marked as preview, with the actual tag and component version mapping. Upload the accepted original assets and checksums to the draft, check them one by one, then publish. Do not rebuild and overwrite accepted assets after publishing.

A candidate record includes at least: SHA, workflows, system / architecture, artifact name / SHA-256, signing status, acceptor and date.

**About the built-in server:** candidate packages compile the repository secrets `RD_SERVER` and `RD_PIN` into the binaries, currently the maintainer's preview relay at `b517.com` (open registration, no availability promise). The README says to run your own relay and build your own packages for real use. The publisher decides whether public assets keep pointing at this preview relay; open hosted registration itself is not part of the open-source release promise.

## Candidate records

### 2026-12-21 · v0.1.0 preview, published (`9891d392e867062e733292bdc7110a25a8619b10`)

**This was published at the maintainer's request without the manual acceptance of steps 2 and 3.** The release title says "preview", and the release notes and website state it is unaccepted and unsigned. **GitHub's pre-release box was not ticked**: when ticked, the repository sidebar shows only "1 tag" instead of the release and `/releases/latest` has no target (observed 2026-12-21); the preview nature is expressed by the title and notes. Tag `v0.1.0` points at that commit. "Checked" below means only build and integrity, not acceptance.

Process: after CI passed on that commit, the three desktop candidate workflows (linux 50733327245, macos 50733334238, windows 50733341047) were run manually with identical `BUILD-COMMIT`; Android was built locally from a clean checkout (git worktree) of the same commit; all files were uploaded to a draft release, **downloaded again and compared byte for byte** with the local originals before publishing.

| System / arch | Artifact | SHA-256 | Signing | Checked |
|---|---|---|---|---|
| Android arm64 | `RustDev-Android-0.1.0.apk` | `9a6334c08af4c026088eb1ab3375490cc80b8daffad5bc4919203247f0d8ef02` | Newly generated upload key, certificate SHA-256 `78320a1ae293ffa13d4bb0654486fc0c7bf64704180b55709fc5d0717d11d2b8`; v2 scheme only | `apksigner verify` passes; versionName 0.1.0, versionCode 1; expected server and pin compiled in; license assets in the package. **Contains arm64 native libraries only**; other ABIs install but cannot open |
| macOS arm64 | `RustDev-Host-macos-arm64.zip` | `700db2928e0939e2f9a2083547f8c151cb871802a2c41d1888351d81be94dce7` | ad-hoc, not notarized | Version 0.1.0; notices include the Mermaid dependency list |
| Windows x64 | `RustDev-Host-setup.exe` | `923e39e55e0ca1360c2c3c921ea087e820e250ebbfe150d72e56933c5a624d2b` | No Authenticode | Checksum list passes `sha256sum -c` directly on Unix |
| Windows x64 | `rd-host-windows-x86_64.zip` | `2f69bdf23a0024ee5934a20b55beb6250913ec7c9f191b75bb30145422a0035e` | No Authenticode | Notices include the Mermaid dependency list |
| Linux x86_64 | `rustdev-host_0.1.0-1_amd64.deb` | `b4a7c742243b2134af1f9dc22dd0b64b90dd61cf3c0b032b013bb6ce998def19` | None | Requires libc6 ≥ 2.39 (Ubuntu 24.04+) |
| Linux x86_64 | `RustDev-Host-linux-x86_64.tar.gz` | `222ed684dc697fa365ba13f4fb3767a5598f5da2c9435f21fe843db51fbec4db` | None | Notices include the Mermaid dependency list |

**Still not done:** real-device launch and smoke tests on all platforms; first launch on a clean macOS machine; Windows tray and reconnect. **Signing key:** `apps/rd_app/android/app/release.jks` and `key.properties` exist only on the build machine (gitignored) with a copy in `~/Documents/rustdev-internal/signing/`. **If lost, published APKs can never be upgraded; keep your own offline backup.**

### 2026-12-21 · `6a50ac914f4d48a7fa3d2136bf472c2135bf63fc` (earlier candidate, superseded by the above)

The three candidate workflows were run manually on the same SHA with identical `BUILD-COMMIT`. **Only build and integrity were checked; nothing passed the manual acceptance of steps 2 and 3 (real-device launch, smoke test, Android signing all not done).** Workflow artifacts are kept seven days, until 2026-12-28; publishing requires uploading rechecked originals to a draft release as in step 5.

| System / arch | Workflow (run) | Artifact | SHA-256 | Signing | Checked | Accepted |
|---|---|---|---|---|---|---|
| Linux x86_64 (requires libc6 ≥ 2.39, Ubuntu 24.04+) | `linux-candidate` (50725332866) | `rustdev-host_0.1.0-1_amd64.deb` | `84679d9f1d78338b294463aaffc9f42c947aa95969ae188931dea8094602d2a5` | None | Version 0.1.0-1; includes both licenses and THIRD-PARTY-NOTICES; `rd-host-ui` contains the expected server address and pin | No: not installed or launched |
| Linux x86_64 | Same | `RustDev-Host-linux-x86_64.tar.gz` | `8e82c49a5dbe751c2dc42706ce731fb2caa057bdc29667cae4cbc1c66ee89b6f` | None | `sha256sum -c` passes | No |
| macOS arm64 | `macos-candidate` (50725339452) | `RustDev-Host-macos-arm64.zip` | `46f920a8cc480a47e3072c4132debf016879eb4cfeb35cdf7d8cfda0515c2088` | ad-hoc, not notarized | Version 0.1.0; `codesign --verify --deep --strict` passes; licenses and notices included; expected server and pin | No: not launched on a clean machine |
| Windows x86_64 | `windows-candidate` (50725346099) | `RustDev-Host-setup.exe` | `d06e469f8c1ab65f5c5616807189ce0f5bc4e0731119ce44041b866edb37f6b3` | No Authenticode | `sha256sum -c` passes | No: not installed, tray and reconnect untested |
| Windows x86_64 | Same | `rd-host-windows-x86_64.zip` | `aabe55d8ece52a0cbad09c2eb1917734bf5f89ac517f8bb0c211eeee174eec07` | No Authenticode | Licenses and notices included; `sha256sum -c` passes | No |
| Android arm64 | — | — | — | — | **No candidate**: no release keystore, so the release build fails by design. A debug build only verified `versionName 0.1.0`, license assets in the APK and cross-compilation of the Rust core for 4 ABIs; that debug package is not publishable | Not done |

To check: after downloading, run `shasum -a 256 -c *.SHA256SUMS`; `BUILD-COMMIT` should equal the SHA above.
