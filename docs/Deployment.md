# VPS deployment manual (option 1: reuse the existing nginx on 443)

Status: **deployed (2026-12-06)**; the account version went live on 2026-12-07 (§9), and the numeric device code version the same day (§9.5). User authorization: this is a test server and may be modified at any time. §1–§8 are the plan and record of the first deployment (relay only); their pairing content describes the implementation of that time, removed on 2026-12-07. **§9 is authoritative for the current unit and flags**; rollback steps are in §5.

## 1. Current state (read-only survey, 2026-12-06)

| Item | Content |
|---|---|
| Entry | nginx 1.26.3 managed by the BaoTa panel, listening on 80 / 443; the domain's site config is `/www/server/panel/vhost/nginx/<site-domain>.conf` |
| Certificate | The site already has a valid TLS certificate, 443 is open to the internet |
| WebSocket | Upgrade headers enabled at site level; the current `location ^~ /` proxies to `127.0.0.1:8080` (an existing real business application on the machine) |
| Extension mechanism | Line 11 of the site config is `include …/extension/<site-domain>/*.conf`; other sites already have extension files there, and the convention is to add a separate file with rollback steps in its header |
| Syntax check | `nginx -t` passes |
| Port 18443 | Free |

Advantages of option 1: 443 is already open, **no changes to ufw or the cloud security group**, the existing certificate is reused and the main config is untouched.

## 2. Changes

### 2.1 New nginx extension file

Path: `/www/server/panel/vhost/nginx/extension/<site-domain>/rustdev.conf`

```nginx
# RustDev WebSocket entry: forwards only to rd-server on 127.0.0.1:18443, bypassing the app on 8080.
# Delete this file and reload nginx to roll back.
location = /rustdev/ws {
    proxy_pass http://127.0.0.1:18443/ws;
    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
    proxy_set_header Host $host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_buffering off;
    proxy_read_timeout 3600s;
    proxy_send_timeout 3600s;
    client_max_body_size 1m;
}
```

| Design point | Reason |
|---|---|
| `location =` exact match | Hits only `/rustdev/ws`, leaving `/` and other paths alone |
| No dependency on `$connection_upgrade` | The path is WebSocket only, so `upgrade` is hard-coded and the file is self-contained |
| `X-Real-IP` | rd-server only sees connections from 127.0.0.1; per-IP rate limiting needs this header (trusted only from loopback) |
| 3600 s timeouts | Upper bound for idle connections; client heartbeats must be shorter |

### 2.2 New systemd service (initial version; current one in §9.1)

Path: `/etc/systemd/system/rustdev-server.service`

```ini
[Unit]
Description=RustDev relay server
After=network.target

[Service]
User=<run-user>
WorkingDirectory=<HOME>/rustdev
ExecStart=<HOME>/rustdev/rd-server --bind 127.0.0.1:18443 --key <HOME>/rustdev/server.key
Environment=RUST_LOG=info
Restart=on-failure
RestartSec=3
# protect other services on the machine: limit resources and privileges
MemoryMax=64M
CPUQuota=20%
TasksMax=256
LimitNOFILE=4096
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=<HOME>/rustdev
PrivateTmp=true

[Install]
WantedBy=multi-user.target
```

### 2.3 Explicitly untouched

| Object | Notes |
|---|---|
| BaoTa main config `<site-domain>.conf` | Only the extension file is added |
| Existing application containers, database and cache | Untouched |
| ufw, Fail2Ban, cloud security group | Untouched |
| Other sites | Untouched |

## 3. Gates before execution (all must hold before §4)

Once exposed through the domain, rd-server is an unauthenticated public entry, so these hardening items come first:

| # | Item | Acceptance |
|---|---|---|
| G1 | Route authorization: forward only authorized (app, host) pairs (pairing checks at first deployment; after the old pairing was removed on 2026-12-07 it is "only devices of the same account", see [Design](Design) §4.6) | ✅ The tests and mutation checks of that time were removed with the old implementation; current tests are `hardening.rs`, `accounts.rs` |
| G2 | Per-IP rate limit and concurrency cap, IP from `X-Real-IP` on loopback connections | ✅ 429, clients distinguished by proxy header, concurrency cap; a `client_ip` unit test proves the header is ignored on non-loopback connections |
| G3 | Concurrency cap and timeout for authentication handshakes | ✅ With 2 slots and 4 connections that never handshake, the extra 2 are closed immediately |
| G4 | Heartbeat and idle timeout | ✅ A connection pinging every 0.4 s stays alive, a silent one is closed; clients heartbeat every 25 s |
| G5 | Per-device connection cap and frame cap | ✅ With a route cap of 2 the third is refused; frame size limited by the WebSocket message size |
| G6 | Release binary with recorded SHA-256 | ✅ Local and remote SHA-256 match: `a015714667756f946b9c1b90f2daec1c6ed798f35c5ac6ae34d55a05be7b7da1` |

## 4. Execution steps

| # | Step | Command notes | Verification |
|---|---|---|---|
| 1 | Upload the new binary and verify | `scp`, then compare `sha256sum` with local | Match |
| 2 | Write the systemd unit and start | `systemctl daemon-reload && systemctl enable --now rustdev-server` | `ss -tln` shows only `127.0.0.1:18443`; `systemctl status` healthy |
| 3 | Write the nginx extension file | `nginx -t` first | Prints `syntax is ok` |
| 4 | Graceful reload | `nginx -s reload` | Existing business site home page and APIs still work (compare HTTP status codes before and after) |
| 5 | Verify from the internet | Local `rd-cli` connects to `wss://<domain>/rustdev/ws` pinning the server public key | End-to-end echo succeeds; certificate chain passes the built-in roots |
| 6 | Observe | Check `journalctl -u rustdev-server`, the nginx error log, existing service responses | No anomalies or error spikes |

## 5. Rollback

| Step | Command notes |
|---|---|
| Remove the entry | Delete `rustdev.conf`, `nginx -t && nginx -s reload` |
| Stop the service | `systemctl disable --now rustdev-server`, delete the unit and `daemon-reload` |
| Clean files | Delete `~/rustdev/` |

If any verification fails, "remove the entry" immediately; it affects only `/rustdev/ws`.

## 6. Risks

| Risk | Likelihood and impact | Countermeasure |
|---|---|---|
| nginx reload disrupts existing services | Low. Graceful reload, syntax checked with `nginx -t` first; invalid config does not take effect | Compare status codes before and after; rollback is deleting one file |
| Long connections delay old worker exit | Low, memory only | Observe |
| BaoTa later rewrites the main config | Not tested; the extension directory should not be touched | After deployment, do an unrelated action in the panel and check the file is still there |
| rd-server scanned or flooded with handshakes | Medium | Gates G2 and G3; systemd CPU and memory caps as a backstop so neighbors are not dragged down |
| Device IPs exposed through nginx logs | Low | Logs stay on the server, path is fixed |
| Port clash with other services | None | Only loopback 18443 and 18444 are used |

## 7. Pending user confirmation

| # | Question | Default |
|---|---|---|
| 1 | Approve the two changes in §2 | Approved (2026-12-06) |
| 2 | Is the path `/rustdev/ws` acceptable | Yes |
| 3 | When to execute | I execute after the gates pass; already authorized, no further confirmation |

## 8. Deployment result (2026-12-06)

### 8.1 What was done

| Item | Content |
|---|---|
| Binary | `~/rustdev/rd-server`, x86_64 static, 3.9 MB, SHA-256 verified after upload |
| systemd | `/etc/systemd/system/rustdev-server.service`, `enable --now`; listens on `127.0.0.1:18443`; `MemoryMax=64M`, `CPUQuota=20%`, `TasksMax=256`, `ProtectSystem=strict`, `NoNewPrivileges` |
| nginx | New `/www/server/panel/vhost/nginx/extension/<site-domain>/rustdev.conf` containing only `location = /rustdev/ws`; graceful reload after `nginx -t` |
| Untouched | BaoTa main config, existing containers and database, ufw, cloud security group, other sites |

### 8.2 Before and after

| Check | Before | After |
|---|---|---|
| Status codes of baseline URLs (home, a nonexistent path, an existing API) | 200, 200, 200 | 200, 200, 200 |
| nginx master PID | 3118585 | 3118585 (not restarted, graceful reload only) |
| Existing containers | healthy | healthy |
| Listening ports | 18 | 19 (the extra one is `127.0.0.1:18443`) |
| rustdev entries in the nginx error log | — | 0 |
| Load (1 min) | — | 0.11; about 2.5 GB free memory |

The script has built-in automatic rollback: if any existing site status code differs from the baseline after reload, it deletes `rustdev.conf` and reloads again. Not triggered this time.

### 8.3 Entry verification

| Check | Result |
|---|---|
| Plain GET `/rustdev/ws` | 400 from rd-server (not the business app's 200) |
| HTTP/1.1 WebSocket upgrade | `101 Switching Protocols` |
| Exact match scope | `/rustdev/other` still returns 200 from the business app |
| Upgrade request over HTTP/2 | 400: WebSocket upgrade exists only in HTTP/1.1. The client's TLS config does not negotiate h2, so it is unaffected |

### 8.4 Public end to end (host and `rd-cli` on a Mac, through `wss://<domain>/rustdev/ws`)

| Step | Result |
|---|---|
| Host connects over wss, TLS chain checked with built-in roots | ✅ |
| `rd-cli pair`: pair with a token | ✅ |
| `rd-cli smoke`: create a session, run a command, get the result | ✅ connect 231 ms, full round trip 514 ms |
| Unknown device connects directly | Refused: `not paired` |
| Reusing a used token | Refused: `not paired` |
| Wrong server public key pin | Refused |
| Device file on disk | Mode 0600, includes device name |

### 8.5 Routine operations

| Action | Command |
|---|---|
| Status and logs | `ssh <ssh-alias> systemctl status rustdev-server`; `journalctl -u rustdev-server -f` |
| Upgrade binary | Upload as `rd-server.new`, check SHA-256, `mv` over, `sudo systemctl restart rustdev-server` (devices reconnect automatically) |
| Rollback (remove entry) | `sudo rm /www/server/panel/vhost/nginx/extension/<site-domain>/rustdev.conf && sudo /www/server/nginx/sbin/nginx -t && sudo /www/server/nginx/sbin/nginx -s reload` |
| Remove completely | `sudo systemctl disable --now rustdev-server && sudo rm /etc/systemd/system/rustdev-server.service && sudo systemctl daemon-reload && rm -rf ~/rustdev` |
| Server public key (for pinning) | On the server `sed -n 2p ~/rustdev/server.key` (second line of the key file; unchanged while `server.key` is unchanged). The value used when building the app and host UI locally goes in `server.pin` in `server.yaml` |

### 8.6 Not covered (as of 2026-12-06; since covered, see §9 and [Acceptance](Acceptance))

| Item | Notes |
|---|---|
| Tablet over Wi-Fi/4G through the internet | This round used `rd-cli` on a Mac; the tablet had no pairing UI yet |
| Long running | A few minutes only |
| TLS root verification on Android | Built-in roots verified on macOS, not on Android |
| Concurrency and load | Not done |


## 9. Account version deployment (2026-12-07)

Script: `./scripts/deploy-server.sh` (build the x86_64 artifact in Docker first with `scripts/build-server-vps.sh`). The SSH alias, remote user, domain, mail domain and keys are all read from `server.yaml`; no need to pass `MAIL_DOMAIN` on the command line. The script records a baseline, verifies the upload, backs up the previous version, restarts, and rolls back automatically if status codes change or the service fails to start.

`server.yaml` sits at the repository root, **not in git**, and is a small subset of YAML (top-level groups, `key: value` indented by two spaces, one-line lists `[a, b]`), parsed by `scripts/lib/cfg.sh`; the template `server.yaml.example` is in git. `./scripts/check-config.sh` checks syntax, permissions and that each use has its keys, showing only whether a value is set, never the value.

| Key | Purpose | Read by |
|---|---|---|
| `server.name`, `server.ip` | Label and public IP of the server, for the record | — |
| `server.ssh_alias` | SSH alias in `~/.ssh/config`; overridable with `DEPLOY_HOST` | `deploy-server.sh` |
| `server.user` | Remote login user. Without `service_user` it also runs the service, and the remote directory is `rustdev/` under its `$HOME` | `deploy-server.sh` |
| `server.service_user` | Optional dedicated run user (no login shell, not root). Required when logging in as root; the script creates it | `deploy-server.sh` |
| `server.service_dir` | Optional service directory, default `$HOME/rustdev`; production uses `/opt/rustdev` | `deploy-server.sh` |
| `server.registration` | Optional first-start registration policy `allowlist`\|`open`\|`closed`; afterwards the console's saved value wins | `deploy-server.sh` |
| `server.admin_allow_ips` | Optional: public console entry admits only these IPs (empty = no restriction) | `deploy-admin-nginx.sh` |
| `server.domain` | Site domain: status code baseline and the server address for app and host UI (`wss://<domain>/rustdev/ws`) | `deploy-server.sh`, `package-macos-app.sh` |
| `server.pin` | Server public key (64 hex digits), compiled into app and host UI for pinning | `package-macos-app.sh` |
| `server.baseline_paths` | Baseline paths, default `/` and `/nonexistent-path-xyz`; adding an existing API is recommended | `deploy-server.sh` |
| `resend.api_key` | Resend API key, written to the server's `secrets.env` only via ssh stdin | `deploy-server.sh` |
| `resend.mail_domain` | Sending domain verified in Resend (`MAIL_DOMAIN` overrides) | `deploy-server.sh` |
| `tencent.*` | **No longer needed**: phone and SMS removed on 2026-12-20. Harmless in an old `server.yaml`; scripts no longer read it | — |

`./scripts/deploy-server.sh --print-unit` only prints the systemd unit that would be installed; it can be compared with the one on the server (identical byte for byte on 2026-12-07).

### 9.1 What was done

| Item | Content |
|---|---|
| Binary | `~/rustdev/rd-server` (glibc dynamic, 12 MB, includes a TLS client); each deployment keeps the previous one as `rd-server.prev.<timestamp>` and `rustdev-server.service.prev.<timestamp>`, 3 copies. **The pre-account static binary was overwritten by the second deployment, so there is no way back to a version without accounts** short of rebuilding from source |
| Unit | `MemoryMax` 64M→128M (TLS and account store added); other limits unchanged; `EnvironmentFile=~/rustdev/secrets.env` (0600, `RESEND_API_KEY`, `RESEND_FROM`) |
| Flags | `--accounts ~/rustdev/accounts --registration allowlist --allow-contact delivered@resend.dev --country-codes 86,1 --email resend --admin-bind 127.0.0.1:18444` (since 2026-12-07 also `--admin-allow-host <domain>`, see §9.6); **no `--sms`**: the Tencent SMS template ID was missing and phone sign-in returned "this sign-in method is not available yet" |
| Data | `~/rustdev/accounts/` (0700): `accounts.redb`, `pepper` (0600), `admin.token` (0600). **Back up the whole directory** |
| nginx | Untouched: still the original `/rustdev/ws`; the console listens only on `127.0.0.1:18444`, not through nginx |
| Registration policy | Started as "allowlist" with only Resend's test recipient `delivered@resend.dev`. Once saved under console "Settings", the saved value wins and startup flags apply only the first time. Since 2026-12-07 the list also contains a test email of the operator (added through hot settings update without restart); others still cannot register; the address is not written into docs |

### 9.2 Before and after

| Check | Before | After |
|---|---|---|
| Baseline status codes | 200, 200, 200 | 200, 200, 200 |
| Listening ports | `127.0.0.1:18443` | plus `127.0.0.1:18444` (console, loopback only) |
| Server public key | Same as before deployment | Unchanged; existing client pins still work |
| Service memory | — | About 2 MB |

### 9.3 Verification

| Check | Result |
|---|---|
| Public `wss` + pin, request email code | `CodeSent`, sent by the server through Resend (to Resend's test recipient, not a real person) |
| Request for a non-allowlisted email | Response identical to success; audit records "skipped: registration not allowed"; nothing sent |
| Phone number request | "This sign-in method is not available yet" |
| Console | Through SSH tunnel; 401 without token; overview and audit match the requests above |

### 9.4 Operations notes

| Task | Command |
|---|---|
| Get the console token | `ssh <server> 'cat ~/rustdev/accounts/admin.token'` (**quotes are required**, otherwise the local shell expands `~` to the local home); append `\| pbcopy` (macOS) to keep it off the terminal |
| Open a tunnel | `ssh -N -L 18444:127.0.0.1:18444 <server>`, then open `http://127.0.0.1:18444/` |
| Roll back to the previous version | Automatic when the deploy script fails; manually: copy the latest `rd-server.prev.*` over `rd-server`, reinstall the latest `rustdev-server.service.prev.*` into `/etc/systemd/system/`, `daemon-reload` and restart |
| Add an email to the allowlist | Edit and save on console "Settings", immediate, no restart. Command-line equivalent: with `admin.token` as Bearer on the server, `GET /api/settings`, append to `allowlist`, `PUT /api/settings` (only on `127.0.0.1:18444`, paths prefixed `/api`) |

### 9.5 Numeric device code version (2026-12-07, second deployment)

| Item | Content |
|---|---|
| Change | Host device codes became 8 digits, with a per-IP limit on failed claims ([Accounts](Accounts) §5.3); unit and flags unchanged |
| Build | `scripts/build-server-vps.sh` (Docker amd64, about 3 minutes); SHA-256 `cf3b4ce86b7fb51f95913e8c117e17329f472a4c271aafa163edf1df5cfe8e73` |
| Deploy | `deploy-server.sh`; the mail domain was read from the server's existing `secrets.env` and not printed |
| Before/after | Three baseline URLs 200 200 200 → 200 200 200; still listening on `127.0.0.1:18443`, `18444`; public key unchanged |
| Verification | A host with a new identity connected and got code `1499 2831` (digits, grouped); the original host reconnected automatically after the restart, still in the account |
| Rollback | Previous version at `~/rustdev/rd-server.prev.<timestamp>` (3 kept), automatic on script failure |

### 9.6 Public console entry (2026-12-07)

| Item | Content |
|---|---|
| Entry | `https://<domain>/rustdev-admin/`; nginx extension `rustdev-admin.conf` (same directory as the first `rustdev.conf`) forwards to the server's `127.0.0.1:18444`; the console still listens only on loopback |
| Script | `scripts/deploy-admin-nginx.sh` opens, `--remove` closes; baseline comparison, graceful reload only if `nginx -t` passes, checks page 200 and tokenless API 401, reverts on failure |
| Server changes | Unit gained `--admin-allow-host <domain>`; the console rate limits token failures by source IP (8 failures lock 15 minutes); front end uses relative paths |
| Verification (public) | Page 200, 301 without trailing slash, `app.js` 200, tokenless API 401, overview and metrics 200 with the right token; business baseline 200 unchanged; old `/rustdev/ws` still 400 (plain GET) |
| Not done | Did not rehearse "locked after 8 wrong tokens" on the public entry: it would lock the operator's own egress IP for 15 minutes; covered by an integration test (`repeated_bad_tokens_lock_out_that_source_only`) |
| Not enabled | `server.admin_allow_ips` (IP allowlist beyond the token) is empty, so any IP can reach the login page, protected only by the token and failure limit. Set it if you have a fixed egress IP, see [Operations](Operations) §4.1 |
| Rollback | `./scripts/deploy-admin-nginx.sh --remove`, then only the SSH tunnel |

The script's first run against production exited silently because of permissions (`/www/server/panel` is not readable by ordinary users; `sudo` is needed to find and write the extension directory), leaving nginx unchanged; after the fix it was rehearsed with fake ssh and curl before running against production.

### 9.7 Deployment after removing old pairing (2026-12-07, third deployment)

| Item | Content |
|---|---|
| Change | Protocol raised to version 3; the server no longer has `Allow` or `PairWindow`, routing accepts only the same account ([Accounts](Accounts) §8); unit gained `--admin-allow-host` |
| Build | `scripts/build-server-vps.sh`; SHA-256 `0cdffb67970b8e2c3eb8927a7ac2e619a9a1dc361cf6ed74104271a859efff1c` |
| Before/after | Baseline 200 200 200 → 200 200 200; still on `127.0.0.1:18443`, `18444`; public key unchanged |
| Host | An old host (protocol 2) sends the removed `Allow` frame on reconnect and the new server refuses it, so the host was replaced right after deployment (still in the account, no rejoin) |
| Compatibility | A protocol 2 app connecting to the new host gets `expected Hello with version 3`, so upgrade the app too; old hosts cannot connect to the new server |
| Rollback | Previous version at `~/rustdev/rd-server.prev.<timestamp>`; after rolling back only protocol 2 hosts and apps interoperate |


## 10. Production server b517.com (2026-12-21)

`server.yaml` now points at this server. The previous server (`~/rustdev`, `--registration allowlist`) was not changed; its accounts and devices are **not migrated**, and apps and hosts pinned to the old server key cannot connect to the new one and must be rebuilt with the new `server.pin`.

### 10.1 Layout

| Item | Content |
|---|---|
| Machine | Ubuntu 24.04 x86_64, BaoTa nginx on 80/443, 6 other sites, Docker and Postgres on the same machine; only new files added, nothing of theirs changed |
| Login | `ssh b517-root` (alias in `~/.ssh/config`: root, `~/.ssh/id_rsa`, certificate only) |
| Service | `rustdev-server`, user `rustdev` (no login shell), directory `/opt/rustdev`, listens only on `127.0.0.1:18443` (relay) and `:18444` (console) |
| File permissions | `rd-server` owned by root; `secrets.env` 600 root (read in by systemd, the service user cannot read the file); `server.key` and `accounts/` owned by `rustdev`, 600 and 700 |
| Registration policy | `open` (`server.registration` in `server.yaml`). Default daily email cap 100; once reached **nobody** receives codes; policy and cap can be changed live under console "Settings" |
| Server public key | `server.pin` written into `server.yaml`, matching the service start log |

### 10.2 nginx entries (all separate files under `extension/b517.com/`; delete to roll back)

| File | Path | Notes |
|---|---|---|
| `rustdev.conf` | `wss://b517.com/rustdev/ws` → `127.0.0.1:18443` | `scripts/deploy-relay-nginx.sh` |
| `rustdev-admin.conf` | `https://b517.com/rustdev-admin/` → `127.0.0.1:18444` | `scripts/deploy-admin-nginx.sh`; protected only by the 256-bit token and per-IP lockout; set `admin_allow_ips` in `server.yaml` and rerun |
| `tools.conf` | `https://b517.com/tools/` → old site | Generated by `scripts/deploy-site.sh --takeover`; also blocks `/tools/.git` and `/tools/CLAUDE.md` |

### 10.3 Promotional site

| Item | Content |
|---|---|
| Source | `website/` in the repository (static HTML/CSS, English at the root and Chinese in `zh/`, no external scripts or fonts); publish with `./scripts/deploy-site.sh` |
| Home page replacement | The previous home page was moved to `/tools/` (directory `/www/wwwroot/b517.com-tools/`; its GitHub repository `imleoo/b517.com` is unaffected); a full backup of the site before replacement is at `/root/backups/b517.com-site-<timestamp>.tar.gz` on the server |
| BaoTa panel | Site config `html_b517.com.conf` unchanged, web root still `/www/wwwroot/b517.com`; do not change "site directory" in the panel or the promotional site stops working |
| Screenshots | `website/assets/img/`, all demo data: the operations console (browser), terminal UI (pseudo terminal) and desktop UI (Linux build in Docker + Xvfb virtual display) are real runs; phone images are real-device captures of a demo build (separate application id) connected over `adb reverse` to a local relay and containerised demo hosts, status bar cropped; `-en` files are the English set (desktop UI with `language = "en"`, terminal UI under a non-Chinese locale, console with an `en-US` browser). A locked Mac cannot take screenshots, hence the container for the desktop UI |

### 10.4 Daily operations

| Action | Command |
|---|---|
| Upgrade the service | `./scripts/build-server-vps.sh && ./scripts/deploy-server.sh` (same command for first deploy and upgrade; rolls back on failure, stops the service if the first deploy fails) |
| Get the console token | `ssh b517-root 'cat /opt/rustdev/accounts/admin.token'` (view in your own terminal only, do not paste elsewhere) |
| Logs | `ssh b517-root 'journalctl -u rustdev-server -f'` |
| Update the website | Edit `website/`, then `./scripts/deploy-site.sh` |
| Undo the home page replacement | `ssh b517-root 'tar xzf /root/backups/b517.com-site-*.tar.gz -C /www/wwwroot && rm -f /www/server/panel/vhost/nginx/extension/b517.com/tools.conf && /www/server/nginx/sbin/nginx -s reload'` |
| Close entries | `./scripts/deploy-admin-nginx.sh --remove`, `./scripts/deploy-relay-nginx.sh --remove` |

### 10.5 Known risks

| Risk | Notes | Recommendation |
|---|---|---|
| Account store backed up only locally | Daily backups to `/opt/rustdev/accounts/backups/` on the same disk; a dead disk loses everything. Losing `pepper` means nobody can sign in | Regularly copy the whole `accounts/` to another machine |
| Open registration without image captcha | Attackers can exhaust the daily email cap so real users get no codes | Watch email usage on the console overview; switch to "allowlist" when abused |
| Console on the public internet | Only token and failure lockout | Set `admin_allow_ips` |
| Console logs out on refresh | `app.js` startup overwrote the saved token with the input value | Front end fix needed (not changed here) |
| Other services on the machine | Service limited to `MemoryMax=128M`, `CPUQuota=20%` | Use the script's baseline comparison before and after upgrades |
