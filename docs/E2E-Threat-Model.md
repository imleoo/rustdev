# RustDev end-to-end encryption threat model

This document answers one question: **what exactly can the relay (rd-server) see and not see, and where are device private keys kept.**

## 1. Roles and trust boundaries

```
┌─────────────┐      Noise_XX      ┌─────────────┐      Noise_XX      ┌─────────────┐
│  Phone app  │ ◄────────────────► │  rd-server  │ ◄────────────────► │    Host     │
│  (rd_app)   │   E2E channel      │ (forwards)  │   E2E channel      │  (rd-host)  │
└─────────────┘                    └─────────────┘                    └─────────────┘
```

- The **phone app** and the **host** run Noise_XX (X25519 + ChaChaPoly + BLAKE2s) between them; terminal content, file content, git diffs and other sensitive data are decrypted only at these two ends.
- **rd-server** only authenticates, routes and forwards ciphertext frames. It holds its own long-term X25519 key pair and takes part in Noise handshakes, but **cannot obtain** the session keys between the two ends.
- **TLS/wss** protects only the phone-to-relay hop; wss from relay to host likewise protects only one hop. Content is encrypted end to end with Noise, so even a compromised relay does not leak terminal content (provided private keys have not leaked).

## 2. What the relay can see

| Data | Notes |
|---|---|
| Device ID / public key | Exchanged by the Noise handshake during authentication; visible to the relay. |
| Device name and type | Carried in account control messages; visible to the relay. |
| Connect and disconnect times | Visible at the network layer. |
| Frame length and type | Noise ciphertext length and frame headers are visible; content is not. |
| Traffic patterns | When transfers start, rough frequency, packet size sequences. |
| Account links | Which devices belong to the same account (decided by the server's account directory). |

## 3. What the relay cannot see

- Terminal input and output.
- Project file contents and git diffs.
- Actual paths, session names and command history on the host.
- The actual interaction between phone and computer.

## 4. Where device private keys are kept

### 4.1 Phone app (current implementation)

| Item | Notes |
|---|---|
| Storage | `flutter_secure_storage` (plugin 11.2.0, minimum Android 7.0 / API 24). Per that version's source: an RSA key in Android Keystore (OAEP, SHA-256, MGF1) wraps an AES-GCM key, which encrypts the device private key stored in app-private storage |
| Content | Two hex lines (32-byte private key, 32-byte public key), the same format as the host key file |
| New install | Generated, written to secure storage and **read back for comparison**; if it cannot be written an error is raised and the unsaved identity is not used |
| Upgrade from old versions | The old plaintext `device.key` is read, written to secure storage, and deleted only after the read-back matches; otherwise the file is kept and still used |
| Read failure | Raises an error; no new identity is generated and nothing is deleted (a new identity would add a device to the account and require re-confirmation on the host) |
| When called | Start, sign-in, home and account pages `await AppEnv.ensureDeviceKey()` before any connection that uses the key; fetching connection parameters without it throws `StateError` |
| Backup | `allowBackup=false` + `backup_rules.xml` / `data_extraction_rules.xml`, so cloud backup and device transfer do not carry it (the plugin docs note that a restore without the Keystore key makes reads fail) |
| Verification | Migration, new install and write-failure paths have unit tests; **actual Android Keystore reads and writes are not verified on a real device** |
| Risk | Still readable on rooted devices or in debugging environments; the app sandbox is the main boundary, not hardware protection |

### 4.2 Phone app (further goal)

In future the X25519 private key can be generated and kept inside Android Keystore (non-exportable), so it never exists in app-readable form. Today's "Keystore-wrapped encrypted storage" already blocks backup, transfer and ordinary reads, but is not hardware-level key protection; see [Competitive-Roadmap](Competitive-Roadmap) §1.2 #16.

### 4.3 Host

- macOS: `~/Library/Application Support/RustDev/host.key`
- Linux: `~/.config/rustdev/host.key` (command-line version: `--key`)
- Permissions: 0600 on Unix.
- If lost: a new identity is created and must rejoin the account.

## 5. Known attack surface and mitigations

| Attack | Impact | Mitigation |
|---|---|---|
| Relay compromised | Can record traffic metadata, replay or tamper with ciphertext frames, impersonate the server | Compare device public key fingerprints by hand; wss/TLS; automatic pin prompting could be added. |
| Device private key leaked | Attacker can impersonate that device | Key kept only in private storage; excluded from backup; later moved into Keystore. |
| Account directory tampered with | Server can register a forged device on an account | Only the `rd-host` command line still confirms a device's first connection (unless `--auto-confirm`); desktop and terminal hosts admit account devices directly. Fingerprint comparison. |
| Man in the middle (no pin) | If the user enters no server pin, Noise_XX authenticates only the relay, not who is behind it | Release builds compile in `RD_SERVER`/`RD_PIN`; the app compares the pin on connect and shows the relay public key under "Account and devices". |

## 6. Verifiability

| # | What to prove | How | Expected result |
|---|---|---|---|
| 1 | The relay receives no plaintext in terminal traffic | Run `./scripts/verify-relay-ciphertext.sh` at the repository root (needs cargo; macOS or Linux) | Prints the number and bytes of data frames received by the relay, ending with `✓ 验证通过` (verification passed) |
| 2 | You are connected to the expected relay | Compare "Relay public key" on the app's "Account and devices" page with the key printed at deployment | They match; if a pin was entered at sign-in, a mismatch simply fails to connect |
| 3 | You are connected to the expected device | Compare the device fingerprint shown in the app with the one in the host log | They match |

Item 1 starts a real relay, host (real PTY) and client locally and checks every data frame the relay receives: neither the typed input nor the output computed by the command appears in them, while the client screen shows the same content as a control. The test is `relay_sees_no_plaintext_of_a_real_terminal_session` in `crates/rd-host/tests/protocol_e2e.rs`. It inspects the payload received by the relay process, not NIC traffic; to recheck your own deployment, capture with `tcpdump` as well (with `wss://` only TLS ciphertext is visible).

## 7. Future work

- [x] Private key in secure storage protected by Android Keystore (part of 0.3.0 #16): code and unit tests done, not verified on a device.
- [ ] Generate the X25519 private key inside Android Keystore for a non-exportable hardware-level key.
- [x] The app's "Account and devices" page shows the relay public key and says whether it matches the entered pin.
- [ ] On first connection the app shows the relay public key and pins it automatically after the user confirms.
- [ ] Mandatory host-side confirmation of "first connection from a new device" (implemented in 0.2.0; the threat model should note that the relay still sees the metadata of when confirmation happens).
