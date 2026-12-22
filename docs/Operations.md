# Operations console and maintenance manual

For service operators. The console listens only on the server's loopback address; it can be reached through a public nginx entry (`https://<domain>/rustdev-admin/`) or an SSH tunnel. The server cannot see terminal content, so neither can the console.

## 1. Architecture

```
Operator browser ──https──▶ nginx /rustdev-admin/ ──▶ 127.0.0.1:ADMIN_PORT (rd-server built-in console, Bearer token)
             └──SSH tunnel─────────────────────────▶ same port (fallback)
User app / host ──wss──▶ nginx ──▶ 127.0.0.1:BIND_PORT (rd-server) ──▶ accounts.redb + pepper
                                                    └─▶ Resend (email codes)
```

## 2. Startup flags and secrets

| Flag | Meaning |
|---|---|
| `--accounts DIR` | Account store directory: `accounts.redb`, `pepper`, `admin.token`, `backups/` |
| `--registration open\|allowlist\|closed` | Default for the first start only; once the console saves settings, those win |
| `--allow-contact V` | Allowlisted email, repeatable (only with `--registration allowlist`) |
| `--country-codes 86,1` | **Inactive**: phone sign-in was removed (2026-12-20); kept for compatibility only |
| `--email none\|dev\|resend` | Code channel; `dev` writes codes to the log and is **forbidden in production**. `--sms` is likewise **inactive**; do not configure it |
| `--email-daily-cap` | Site-wide email cap over a rolling 24 hours (default 100); beyond it everything is refused. `--sms-daily-cap` is inactive |
| `--admin-bind 127.0.0.1:PORT` | Enables the console; non-loopback addresses are refused |
| `--admin-token-file FILE` | Default `DIR/admin.token`; a 256-bit random token (0600) is generated if absent |
| `--admin-allow-host domain` | When reaching the console through public nginx, accept the proxied Host (site domain), repeatable; by default only `127.0.0.1`, `localhost`, `[::1]` are accepted and others get 403 |
| `--dev-open-routing` | **Local development only**: routes without requiring the same account (hosts still refuse). Prints a warning at start; never use on a public server |
| No `--accounts` | Warns at start: no device can route to another (old pairing removed; the account is the only basis for admission) |

Secrets come only from environment variables (systemd `EnvironmentFile`, mode 0600, never in the repository or logs):

| Variable | Notes |
|---|---|
| `RESEND_API_KEY`, `RESEND_FROM` | The sending domain must be verified in Resend; `RESEND_FROM` looks like `RustDev <login@your-domain>` |
| `TENCENT_*` | **Inactive**: no entry point reaches the SMS channel; do not configure it or put Tencent Cloud keys on the server |

## 3. Console features

| Page | What you can do | API |
|---|---|---|
| Overview | Account, device and online counts, email usage in 24 h and its cap (the SMS column is always 0 but still shown), hosts waiting to be claimed | `GET /api/overview` |
| Users | Search by email, ID or mask fragment (legacy phone accounts are findable by mask); view devices and fingerprints; suspend, unsuspend, delete accounts; remove devices | `GET /api/users`, `/api/users/{id}`, `POST …/suspend`, `POST …/unsuspend`, `DELETE /api/users/{id}?confirm={id}`, `DELETE /api/devices/{hex}` |
| Audit | Recent events: code sends, sign-in failures, registrations, device changes, suspensions, setting changes | `GET /api/audit` |
| Settings | Registration policy, allowlist, email cap, per-IP cap; saved values take effect and persist (the SMS cap and country codes in the UI are inactive) | `GET/PUT /api/settings` |
| Metrics | Prometheus text | `GET /metrics` |

Suspension immediately cuts all of the account's connections and forbids sign-in and routing, keeping data. Deletion is irreversible, and the API requires repeating the account ID to confirm.

## 4. Access

### 4.1 Public entry (for daily use)

Open **`https://<domain>/rustdev-admin/`** in a browser (the trailing slash matters and is added if missing) and enter the token.

```bash
ssh <server> 'cat ~/rustdev/accounts/admin.token' | pbcopy    # copy the token to the clipboard (macOS); keep the quotes
```

| Protection | Notes |
|---|---|
| Token | 256-bit random, only on the server (0600); the browser keeps it only in the tab's sessionStorage. The page itself contains no data; without the token you see nothing |
| Failure limit | 8 wrong tokens from one source IP within 10 minutes locks it for 15 minutes; while locked even the correct token is refused (429, not 401). The source is the `X-Real-IP` set by nginx, trusted only for loopback connections |
| Host allowlist | The console accepts loopback names and the domains given by `--admin-allow-host`; other Hosts get 403 |
| IP allowlist (optional) | Set `server.admin_allow_ips: [your egress IP]` in `server.yaml` and rerun `scripts/deploy-admin-nginx.sh`; nginx then admits only those IPs and returns 403 to others. **Recommended**: a second door beyond the token; skip it if your egress IP changes often |
| Transport | The site's existing HTTPS certificate |

Opening and closing the entry:

| Action | Command |
|---|---|
| Open (or update allowlist) | `./scripts/deploy-admin-nginx.sh`: baseline comparison, graceful reload only if `nginx -t` passes, checks page 200 and tokenless API 401, reverts automatically on failure |
| Close | `./scripts/deploy-admin-nginx.sh --remove`; afterwards only the tunnel in 4.2 works |

### 4.2 SSH tunnel (fallback when the entry is closed or unavailable)

```bash
ssh -N -L 18444:127.0.0.1:18444 <server>      # open the tunnel; keep this terminal open
open http://127.0.0.1:18444/                  # enter the token in the browser, obtained as above
```

Through a tunnel the console receives a loopback connection without `X-Real-IP`, so the source counts as `127.0.0.1`, independent of sources on the public entry.

## 5. Routine operations

| Task | How | Acceptance |
|---|---|---|
| Backup | **Automatic**: once a day the service writes a consistent snapshot with the `pepper` to `accounts-dir/backups/<timestamp>/`, keeping 7; "Back up now" on the Settings page (`POST /api/backup`). **These backups are on the same machine and do not protect against losing it**: copy `backups/` elsewhere regularly (`scp` or object storage) | An automated test starts from a backup in a fresh directory and accounts, devices and number mappings are there |
| Restore | Stop the service; copy `accounts.redb` and `pepper` from a backup into the account directory under the same names (rename the old ones first); start | User count matches the backup; existing users need not sign in again |
| `pepper` lost | All email (and legacy phone) hashes become invalid and **nobody can sign in**; the only option is a fresh store. Backups include it, mode 0600 | — |
| Rotate the console token | Delete `admin.token` and restart | Old token returns 401 |
| Email abuse | In console settings switch registration to "allowlist" or "closed", or lower the cap; immediate | Usage on the overview stops growing |
| Abusive account | "Suspend" in the console with a reason | Its devices disconnect; audit has `admin_suspend` |
| Deletion request | Users can delete in the app; or delete in the console | Audit has `account_deleted`; signing in with the same email creates a new account |
| Upgrade the server | Build with `scripts/build-server-vps.sh`, deploy with `scripts/deploy-server.sh` (baseline comparison, SHA-256 check, keeps 3 old versions, rolls back automatically if status codes change or it fails to start, see [VPS deployment](Deployment) §9). Account data is kept; online connections drop and clients reconnect automatically; **sessions on hosts are unaffected**, only a host restart loses sessions | Online count recovers |
| Add someone to the allowlist | Edit and save on the console "Settings" page; immediate, no restart | Audit records the settings change |

## 6. Suggested alerts (from `/metrics`)

| Metric | Suggested threshold | Meaning |
|---|---|---|
| `rustdev_codes_sent_24h / rustdev_codes_daily_cap` | ≥ 0.8 | Near the breaker: abuse or real growth |
| Growth rate of `rustdev_ctl_rate_limited_total` | Rising steadily | A client is making high-frequency requests |
| Growth rate of `rustdev_routes_total{result="denied"}` | Rising steadily | A device is attempting unauthorized access |
| `rustdev_online_devices_now` | Sudden drop to 0 | Server restart or network failure |
| `claim_failed` audit events (no metric; see the console "Audit" page) | Many in a short time | Someone is guessing host device codes (8 digits). Limits are a 10-minute cooldown after 5 failures per account or 20 per IP; if it persists, switch registration to "allowlist" or "closed" and suspend the accounts involved |

## 7. Known boundaries

| Item | Notes |
|---|---|
| Single machine, single instance | The account store is embedded redb, openable by one process only; no high availability |
| Trust model | In account mode the server is in the trust chain (see [Accounts](Accounts) §3); a public service must say so in its privacy notice |
| Email aliases | `a+1@x.com` and `a@x.com` count as different emails, so aliases allow bulk sign-up under open registration; bounded by the per-IP and site-wide caps |
| Image captcha | Not implemented; needed before opening registration to the public internet, otherwise only rate limits and the breaker protect |
| Public console entry relies on the token | A leaked token (not in clipboard history, screenshots or browser history, but possibly in terminal scrollback) means full console rights: suspend and delete accounts, change registration policy. After a leak delete `admin.token` and restart immediately; set `admin_allow_ips` if you have a fixed egress IP |
| Failure limit records | Memory only, reset on restart; at most 10,000 sources tracked, cleared when full |
| Device code claim counters | Per-account and per-IP counters are memory only and reset on restart; cooldown and thresholds are code defaults (5, 20, 10 minutes) with no console switch |
| Device code strength | 8 digits (10⁸), backed by failure limits and a 10-minute lifetime; residual risk and stronger approaches in [Accounts](Accounts) §5.3 |
