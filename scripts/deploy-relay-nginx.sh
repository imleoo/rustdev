#!/usr/bin/env bash
# 在服务器的 nginx 上开放或关闭中继的 WebSocket 入口：wss://<server.domain>/rustdev/ws → 127.0.0.1:18443
# 只新增一个扩展文件，不改宝塔的站点主配置。同机还有其他业务，所以：先记录站点状态码做基线，
# nginx -t 通过才平滑重载，重载后基线变化或入口验证不通过就自动撤销。
# 用法：./scripts/deploy-relay-nginx.sh            开放入口
#       ./scripts/deploy-relay-nginx.sh --remove   关闭入口
# 读取 server.yaml：server.ssh_alias、server.domain、server.baseline_paths。
# 前提：先用 deploy-server.sh 部署 rd-server。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
. "$ROOT/scripts/lib/cfg.sh"
HOST="${DEPLOY_HOST:-$(cfg server.ssh_alias)}"; DOMAIN="$(cfg server.domain)"
BASE_PATHS="$(cfg server.baseline_paths)"; BASE_PATHS="${BASE_PATHS:-/,/nonexistent-path-xyz}"
[ -n "$HOST" ] && [ -n "$DOMAIN" ] || { echo "请在 server.yaml 的 server 分组里写 ssh_alias 与 domain" >&2; exit 1; }
MODE="open"; [ "${1:-}" = "--remove" ] && MODE="remove"
NGINX=/www/server/nginx/sbin/nginx
CONF=rustdev.conf
EXT="/www/server/panel/vhost/nginx/extension/$DOMAIN"
ssh "$HOST" "sudo test -d '$EXT'" || { echo "找不到 nginx 扩展目录 ${EXT}：确认 server.domain 是宝塔里已有的站点" >&2; exit 1; }

baseline() { local IFS=,; for p in $BASE_PATHS; do curl -s -o /dev/null -m 10 -w "%{http_code} " "https://${DOMAIN}${p}"; done; }

render_conf() {
  cat <<'CONF_END'
# RustDev WebSocket 入口：只转发到本机 127.0.0.1:18443 的 rd-server。
# 删除本文件并 reload nginx 即可回滚（scripts/deploy-relay-nginx.sh --remove）。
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
CONF_END
}

rollback() {
  echo "!! 撤销入口" >&2
  ssh "$HOST" "sudo rm -f '$EXT/$CONF'; if sudo test -f '$EXT/$CONF.prev'; then sudo mv -f '$EXT/$CONF.prev' '$EXT/$CONF'; fi; sudo $NGINX -t && sudo $NGINX -s reload" >&2 || true
  exit 1
}

BEFORE="$(baseline)"; echo "现有站点基线（${BASE_PATHS}）：$BEFORE"

if [ "$MODE" = remove ]; then
  ssh "$HOST" "sudo rm -f '$EXT/$CONF' '$EXT/$CONF.prev' && sudo $NGINX -t && sudo $NGINX -s reload"
  sleep 2
  AFTER="$(baseline)"; echo "改动后基线：$AFTER"
  [ "$BEFORE" = "$AFTER" ] || { echo "现有站点状态码变化，请检查" >&2; exit 1; }
  echo "入口已关闭。"
  exit 0
fi

ssh "$HOST" "if sudo test -f '$EXT/$CONF'; then sudo cp -f '$EXT/$CONF' '$EXT/$CONF.prev'; fi"
render_conf | ssh "$HOST" "sudo tee '$EXT/$CONF' >/dev/null"
ssh "$HOST" "sudo $NGINX -t" 2>&1 | sed 's/^/  nginx: /' || true
ssh "$HOST" "sudo $NGINX -t" >/dev/null 2>&1 || { echo "nginx -t 未通过" >&2; rollback; }
ssh "$HOST" "sudo $NGINX -s reload"
sleep 2
AFTER="$(baseline)"; echo "改动后基线：$AFTER"
[ "$BEFORE" = "$AFTER" ] || { echo "现有站点状态码变化" >&2; rollback; }
# 普通 GET 不是 WebSocket 升级，rd-server 返回 400；404 说明没转发到 rd-server
W="$(curl -s -o /dev/null -m 10 -w '%{http_code}' "https://${DOMAIN}/rustdev/ws")"
# 升级成功后连接不会结束，curl 要等到超时才退出（返回码 28），状态码已经拿到，所以容忍非 0
U="$(curl -s -o /dev/null -m 4 -w '%{http_code}' -H 'Connection: Upgrade' -H 'Upgrade: websocket' -H 'Sec-WebSocket-Version: 13' -H 'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==' --http1.1 "https://${DOMAIN}/rustdev/ws" || true)"
echo "入口验证：普通 GET ${W}（期望 400），WebSocket 升级 ${U}（期望 101）"
{ [ "$W" = 400 ] && [ "$U" = 101 ]; } || { echo "入口验证不通过" >&2; rollback; }
ssh "$HOST" "sudo rm -f '$EXT/$CONF.prev'"
echo "入口已开放：wss://${DOMAIN}/rustdev/ws"
