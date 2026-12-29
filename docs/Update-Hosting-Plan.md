# Plan: host update files on a relay whose site is a reverse proxy

Applies when `location ^~ /` proxies everything to another app, so files under the web root are not served.
`<domain>` is the relay host; `<vhost>` is the panel site whose config has `server_name <domain>` (the two names can differ).

| Step | Change | Accept | Roll back |
|---|---|---|---|
| 1 | Create `/www/wwwroot/<domain>/rustdev/update/`, `rustdev` and `update` owned by the SSH user | SSH user can write it | Remove the directory |
| 2 | Add `extension/<vhost>/rustdev-update.conf` (below); `nginx -t`; reload | Missing file returns 404; status codes of existing paths unchanged | Delete the file, reload |
| 3 | Publish a higher version with `CFG_FILE=<relay yaml> DEPLOY_HOST=<user@domain> scripts/publish-update.sh <version> <dir>` | Script reads the manifest back unchanged | Delete `manifest.json` and `.sig` |
| 4 | On the previous version: check, install | New version runs, login kept | Reinstall by hand |

```nginx
location ^~ /rustdev/update/ {
    alias /www/wwwroot/<domain>/rustdev/update/;
    autoindex off;
    add_header Cache-Control "no-store" always;
}
```

Risk: the reload affects every site on that nginx. `scripts/deploy-relay-nginx.sh` assumes `<vhost>` equals `<domain>` and does not fit this case.
