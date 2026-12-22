# 0.3.0 quality control report

Subject: what was added on `main` after the 0.2.0 recheck, two blocks.

- **Conclusion at QC time**: cannot release, one P0 (sign-in unusable) and one P1 that turns CI red.
- **After fixes (branch `fix/0.3.0-qc`)**: Q-01 to Q-05 fixed with tests; Q-06 withdrawn after review (I was wrong); not verified on a device, see §5.

| Scope | Content |
|---|---|
| Committed | `0763054` 0.3.0 #14: app takeover UI (bridge, `RemoteTerminal`, session page, 2 tests) |
| Uncommitted (working tree, 16 changed + 2 new) | Device private key into Android Keystore (`secure_storage.dart`, `app_env.dart`, `noise.rs`, bridge `device_key_hex`), `docs/E2E-Threat-Model.md`, roadmap #16 |

## 1. Automated checks

| Item | Command | At QC | After fix |
|---|---|---|---|
| Format | `cargo fmt --all -- --check` | ✅ | ✅ |
| Lint | `cargo clippy --workspace --all-targets --locked -- -D warnings` | ✅ | ✅ |
| Rust tests | `cargo test --workspace --locked` | ✅ 583 | ✅ 587 (4 new bridge identity tests) |
| Dart tests | `flutter test` | ✅ 89 | ✅ 101 (12 new: key paths 8, splash/sign-in/guard 3, takeover refused 1) |
| Dart static check | `flutter analyze` (same as CI, `ci.yml:59`) | ❌ exit code 1 (Q-02) | ✅ exit code 0 |
| Android build | `flutter build apk --debug` | ✅ | ✅ rebuilt after regenerating frb bindings; runtime behavior not verified on device |

Conclusion: **green automated checks cannot prove Q-01 absent**, because the three device key paths (fresh install, migration, existing) had no tests in either Dart or Rust.

## 2. Issues

| ID | Level | Issue | Location | Status |
|---|---|---|---|---|
| Q-01 | **P0** | Device identity not persisted: fresh installs cannot sign in; existing users are signed out on the second start after migration | `rd-app-bridge/src/api/client.rs` `load_identity_from_params`; `app_env.dart` `ensureDeviceKey`; `main.dart:81`, `login_page.dart:81/99` | ✅ fixed |
| Q-02 | P1 | `flutter analyze` exits 1, CI turns red | `test/remote_terminal_test.dart:4` (`unnecessary_import`, committed with `0763054`) | ✅ fixed |
| Q-03 | P1 | Roadmap marks #14, #16 ✅ but acceptance not met; `Session-Takeover.md` still says "app not done" | `Competitive-Roadmap.md` rows 14, 16; `Session-Takeover.md` lines 3, 10, 146 | ✅ fixed |
| Q-04 | P2 | Threat model document does not match the implementation | `E2E-Threat-Model.md` §4.1 | ✅ fixed |
| Q-05 | P2 | `ensureDeviceKey` migration "write secure storage → delete plaintext at once" has no read-back check and no recovery path on read failure | `app_env.dart` | ✅ fixed |
| Q-06 | P2 | ~~Takeover entry: enters the terminal page right after confirm, leaving the user on an empty terminal if the host refuses~~ | `sessions_page.dart` `_takeover` | ↩️ **withdrawn**: wrong judgment, below |
| Q-07 | P3 | `0763054` committed directly to `main`, and 18 files sat in the working tree for long | git | Process: from this branch on, no direct commits to `main` |

### Q-01 device identity not persisted (P0)

**Root cause**: this change made Rust's `load_identity_from_params` only call `Identity::generate()` when "no key content passed and file missing", **neither writing to disk nor returning the key**; while the comment in step 3 of Dart's `ensureDeviceKey` said "`loadIdentityFromKey` generates and writes the file, then read it", which it did not. So `_deviceKeyHex` stayed `null` and every later bridge call generated a new random identity.

**Evidence**: a temporary test (deleted) calling `load_identity_from_key` twice on the same nonexistent path got two different public keys and no file:

```
left:  e45df06a25b3a6d0275a9e3f284dcffb391dc33d5e2f30c98a3f73a8129c4710
right: d69fbe5166a7af9774cfa5e0dc9be44c2b816b036041b4b81384a8e867d4775f
```

**Two trigger paths**:

```mermaid
flowchart TD
    subgraph Fresh install
        A1[LoginPage sends/checks code<br/>without ensureDeviceKey] --> A2[random identity A bound to account]
        A2 --> A3[HomePage._load → ensureDeviceKey<br/>step 3 writes nothing]
        A3 --> A4[accountStatus uses random identity B]
        A4 --> A5[not signed in → back to sign-in, loop]
    end
    subgraph Upgrade of existing user
        B1[first start: BootPage reads device.key, signed in] --> B2[HomePage migrates to secure storage and deletes device.key]
        B2 --> B3[second start: BootPage calls accountStatus<br/>without ensureDeviceKey, file gone]
        B3 --> B4[random identity → not signed in → signed out, a ghost device in the account]
    end
```

**Fix direction** (needs user confirmation before doing):

| Step | Action | Acceptance |
|---|---|---|
| 1 | Rust: when the file is missing and no content passed, after generating return the key content (or persist), so Dart can get it into Keystore | New test: two calls on the same path give the same public key (the temporary test made permanent, old code fails) |
| 2 | Dart: `await env.ensureDeviceKey()` in `BootPage._start` and `LoginPage` before `accountXxx`; or fold it into the only entry `env.account` | `app_env` tests for the three paths: fresh, migration, existing; secure storage injected through an interface for testing |
| 3 | Migration: read back and compare after writing, delete plaintext only if equal; do not delete on read failure, show a visible error | Test: plaintext file remains when write fails or read-back differs |

### Q-02 `flutter analyze` red (P1)

`import 'package:flutter/foundation.dart'` at `test/remote_terminal_test.dart:4` became redundant after adding the `flutter_rust_bridge_for_generated` import. `flutter analyze` treats info as errors by default and CI `ci.yml:59` fails. Fix: delete the line, rerun `flutter analyze` and `flutter test`.

### Q-03 document status not matching acceptance (P1)

| Location | Current | Should be |
|---|---|---|
| Roadmap #14 | ✅ | Acceptance is "one takeover of real claude on a tablet", and `Session-Takeover.md` §4.5 says it was not done with real claude. Change to "code done, device acceptance pending" |
| Roadmap #16 | ✅ | ②③ not done, ④ has Q-01. Change to "① done, ④ to fix, ②③ not done" |
| `Session-Takeover.md` lines 3, 10 | "phone app UI not done" | Update M4 status |
| `Session-Takeover.md` line 146 | "the app discards `External`" | Now forwarded to Dart, delete the sentence |

### Q-04 threat model vs implementation (P2)

| Document says | Actual |
|---|---|
| "call `ensureDeviceKey()` at app start or before first use" | `BootPage`, `LoginPage` did not (Q-01) |
| §4.1 "stored in `device.key` in the app private directory" | Deleted after migration, key is in secure storage |
| "uses EncryptedSharedPreferences (AES256_GCM + RSA/ECB/OAEP…) underneath" | The plugin v11 docs describe its own RSA OAEP + AES-GCM; the actual scheme was not checked; check plugin source or device before writing |
| `allowBackup=false` + backup rules | ✅ matches `AndroidManifest.xml` |

### Q-05 migration without read-back or recovery (P2)

Steps 2 and 3 of `ensureDeviceKey`: `file.delete()` right after `writeDeviceKey`. If secure storage later fails to read (Keystore key invalidated) the plaintext is gone and the identity is lost for good; only reinstall and re-confirm. `allowBackup=false` already blocks the most common trigger, hence P2.

### Q-06 withdrawn

The judgment "the user is left on an empty terminal page when the host refuses takeover" **does not hold**. Takeover uses `FlowOp.create`, the same kind of request as a new session: on refusal the host sends `SwitchFailed`, `SessionFlow.onSwitchFailed` records the failure on that request, and `TerminalPage._onFlowFailure` shows "cannot enter session: reason" and returns to the list. I concluded from `_takeover` alone without following the chain.

A test pins it down: `remote_terminal_test.dart` “takeover 被宿主机拒绝…失败记在这次请求上” (refused takeover is recorded on the request). The comment in `_takeover`, "enter the terminal page after receiving Attached", does not fully match the code, but behavior is correct and it was left unchanged.

## 2.1 Fix record

| ID | Approach | Verification (tests that fail on old code) |
|---|---|---|
| Q-01 | Rust: when no key content is passed and the file is missing, use `Identity::load_or_create` (generate and persist), so the same path always gives the same identity; added `generate_device_key()` (fresh installs generate straight into secure storage without a plaintext file). Dart: rewrote `ensureDeviceKey` (see Q-05), splash and sign-in fetch the key first, taking connection parameters without it throws `StateError`; secure storage abstracted as `DeviceKeyVault` for testing; regenerated frb bindings | Rust `a_fresh_install_gets_one_stable_identity_that_is_written_down` (reverting the fallback to `generate()` fails: two different keys); Dart "fetch key first" for splash and sign-in (removing `ensureDeviceKey` fails, mutation verified); fresh/migration/restart paths in `device_key_test.dart` |
| Q-02 | Removed the redundant import in `remote_terminal_test.dart` | `flutter analyze` exit code 0 |
| Q-03 | Roadmap #14, #16 changed to 🟡 with unmet acceptance stated; M4 status and `External` note updated in `Session-Takeover.md`; CHANGELOG entry for #16 added | Document check |
| Q-04 | Threat model §4.1 turned into a table, encryption scheme verified from plugin 11.2.0 source (Keystore RSA-OAEP wrapping AES-GCM), call timing, failure behavior and verification status stated | Compared item by item with code and `AndroidManifest.xml` |
| Q-05 | Migration: read back and compare after writing, delete plaintext only if equal; if write fails or differs keep the file and continue using it. Read failure: throw "no data changed", no new identity, no file deletion, retry succeeds after recovery. Fresh install write failure: error, never use an identity not saved. Concurrent calls do it once | 8 tests in `device_key_test.dart`, including write failure, read-back mismatch, recovery after read failure, concurrency |

## 3. Not covered by this QC

| Item | Reason |
|---|---|
| Host-side takeover logic (end process, resume) | From 0.1.x/M2-M3, not changed by `0763054`; its tests pass within the 583, but **real claude was never taken over** |
| Device: notifications, scrollback, takeover, Keystore | No device |
| Windows host | No environment |

## 4. Automated checks after fixes

See the rerun results in §1 (the "After fix" column).

## 5. Still unverified

| Item | Notes |
|---|---|
| Actual Keystore read/write and upgrade migration on device | Unit tests use an in-memory stand-in; needs a device with the old app to go through "upgrade → restart" twice |
| Takeover of real claude on device | Acceptance of roadmap #14 |
| ②③ of roadmap #16 | Packet capture proving no plaintext, app showing the server public key pin: not done |
