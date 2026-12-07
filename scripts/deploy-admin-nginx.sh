#!/usr/bin/env bash
# 在服务器的 nginx 上开放或关闭运营后台的公网入口：https://<server.domain>/rustdev-admin/
# 后台本身仍只监听服务器的 127.0.0.1:18444，nginx 转发到它；认证靠 256 位令牌，后台内还有按来源 IP 的失败限流。
# 同机还有其他业务，所以和 deploy-server.sh 一样：先记录现有站点状态码做基线，nginx -t 通过才平滑重载，
# 重载后基线变化或入口验证不通过就自动撤销。
# 用法：./scripts/deploy-admin-nginx.sh            开放入口
#       ./scripts/deploy-admin-nginx.sh --remove   关闭入口（删除配置并平滑重载）
# 读取 server.yaml：server.ssh_alias、server.domain、server.baseline_paths，
#   以及可选的 server.admin_allow_ips（列表）：填了就只允许这些 IP 访问入口，是令牌之外的第二道门。
# 前提：先用 deploy-server.sh 部署带 --admin-allow-host 的新版 rd-server。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
. "$ROOT/scripts/lib/cfg.sh"
HOST="${DEPLOY_HOST:-$(cfg server.ssh_alias)}"; DOMAIN="$(cfg server.domain)"
BASE_PATHS="$(cfg server.baseline_paths)"; BASE_PATHS="${BASE_PATHS:-/,/nonexistent-path-xyz}"
ALLOW_IPS="$(cfg server.admin_allow_ips)"
[ -n "$HOST" ] && [ -n "$DOMAIN" ] || { echo "请在 server.yaml 的 server 分组里写 ssh_alias 与 domain" >&2; exit 1; }
MODE="open"; [ "${1:-}" = "--remove" ] && MODE="remove"
NGINX=/www/server/nginx/sbin/nginx
CONF=rustdev-admin.conf

# 扩展目录：和首次部署的 rustdev.conf 同一个，它被站点的 server 块 include
# /www/server/panel 对普通用户不可读，要用 sudo 才找得到；找不到时命令返回非 0，所以加 || true 再自己报错
EXT="$(ssh "$HOST" 'sudo sh -c '"'"'f=$(ls /www/server/panel/vhost/nginx/extension/*/rustdev.conf 2>/dev/null | head -1); [ -n "$f" ] && dirname "$f"'"'"'' || true)"
[ -n "$EXT" ] || { echo "找不到 rustdev.conf 所在的 nginx 扩展目录，请先确认首次部署（Deployment 页 §2.1）已完成" >&2; exit 1; }

baseline() { local IFS=,; for p in $BASE_PATHS; do curl -s -o /dev/null -m 10 -w "%{http_code} " "https://${DOMAIN}${p}"; done; }
code() { curl -s -o /dev/null -m 10 -w "%{http_code}" "https://${DOMAIN}$1"; }

render_conf() {
  cat <<CONF_END
# RustDev 运营后台入口：只转发到本机 127.0.0.1:18444（后台本身只监听环回），认证靠 256 位令牌，后台内有失败限流。
# 删除本文件并 reload nginx 即可回滚（scripts/deploy-admin-nginx.sh --remove）。
location = /rustdev-admin { return 301 /rustdev-admin/; }
location ^~ /rustdev-admin/ {
CONF_END
  if [ -n "$ALLOW_IPS" ]; then
    local IFS=,; for ip in $ALLOW_IPS; do echo "    allow $ip;"; done
    echo "    deny all;"
  fi
  cat <<CONF_END
    proxy_pass http://127.0.0.1:18444/;
    proxy_http_version 1.1;
    proxy_set_header Host \$host;
    proxy_set_header X-Real-IP \$remote_addr;
    proxy_set_header Connection "";
    proxy_read_timeout 30s;
    proxy_send_timeout 30s;
    client_max_body_size 64k;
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
  echo "入口已关闭；之后用 SSH 隧道访问后台。"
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
P="$(code /rustdev-admin/)"; A="$(code /rustdev-admin/api/overview)"
echo "入口验证：页面 ${P}（期望 200），不带令牌的接口 ${A}（期望 401）"
{ [ "$P" = 200 ] && [ "$A" = 401 ]; } || { echo "入口验证不通过" >&2; rollback; }
ssh "$HOST" "sudo rm -f '$EXT/$CONF.prev'"
echo "入口已开放：https://${DOMAIN}/rustdev-admin/   令牌见 Operations 页 §4"
