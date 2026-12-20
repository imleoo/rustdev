#!/usr/bin/env bash
# 把仓库里的 website/ 发布到服务器上宝塔站点 server.domain 的网站根目录。
# 用法：./scripts/deploy-site.sh              同步 website/（不删除服务器上多出的文件）
#       ./scripts/deploy-site.sh --takeover   第一次替换首页：先整站备份，再把旧站移到 /tools/ 下，然后同步
# 读取 server.yaml：server.ssh_alias、server.domain。
# --takeover 做的事（只做一次，已移过则拒绝）：
#   1. 整站（含 .git）打包到服务器 /root/backups/<domain>-site-<时间戳>.tar.gz，并备份站点主配置
#   2. 旧站文件移到 /www/wwwroot/<domain>-tools/；保留 .well-known、.user.ini、.htaccess 留在原处（宝塔证书验证要用）
#   3. 新增 nginx 扩展文件 tools.conf：/tools/ 指向旧站，并对 /tools/.git、/tools/CLAUDE.md 返回 404
#   nginx -t 通过才平滑重载；重载后首页、/tools/ 或基线不符就撤销。
# 回滚：见脚本结尾打印的命令。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
. "$ROOT/scripts/lib/cfg.sh"
HOST="${DEPLOY_HOST:-$(cfg server.ssh_alias)}"; DOMAIN="$(cfg server.domain)"
[ -n "$HOST" ] && [ -n "$DOMAIN" ] || { echo "请在 server.yaml 的 server 分组里写 ssh_alias 与 domain" >&2; exit 1; }
SITE="/www/wwwroot/$DOMAIN"; TOOLS="/www/wwwroot/$DOMAIN-tools"
EXT="/www/server/panel/vhost/nginx/extension/$DOMAIN"; NGINX=/www/server/nginx/sbin/nginx
MODE=sync; [ "${1:-}" = "--takeover" ] && MODE=takeover
[ -f "$ROOT/website/index.html" ] || { echo "找不到 website/index.html" >&2; exit 1; }
# 权限在本机统一（macOS 自带的 rsync 不支持 --chmod）：目录 755、文件 644，同步时 -a 会保留
find "$ROOT/website" -type d -exec chmod 755 {} +; find "$ROOT/website" -type f -exec chmod 644 {} +
ssh "$HOST" "test -d '$SITE' && test -d '$EXT'" || { echo "服务器上没有站点 $SITE 或扩展目录 $EXT" >&2; exit 1; }
code() { curl -s -o /dev/null -m 10 -w "%{http_code}" "https://${DOMAIN}$1"; }

if [ "$MODE" = takeover ]; then
  ssh "$HOST" "test ! -e '$TOOLS'" || { echo "$TOOLS 已存在：旧站已经移过，不再重复执行 --takeover" >&2; exit 1; }
  TS="$(date +%Y%m%d%H%M%S)"; BK="/root/backups/${DOMAIN}-site-${TS}.tar.gz"
  ssh "$HOST" "set -e; mkdir -p /root/backups; chmod 700 /root/backups
    tar czf '$BK' -C /www/wwwroot '$DOMAIN'
    cp -a /www/server/panel/vhost/nginx/html_${DOMAIN}.conf '/root/backups/html_${DOMAIN}.conf.${TS}'
    tar tzf '$BK' >/dev/null && echo '备份已校验：${BK}（'\$(du -h '$BK' | cut -f1)'）'"
  OLD_HOME="$(code /)"; echo "替换前首页状态码：$OLD_HOME"
  ssh "$HOST" "set -e; mkdir -p '$TOOLS'; cd '$SITE'
    for f in \$(ls -A | grep -vxE '\.well-known|\.user\.ini|\.htaccess'); do mv \"\$f\" '$TOOLS'/; done
    ls -A '$TOOLS' | tr '\n' ' '; echo"
  cat <<'CONF' | ssh "$HOST" "cat > '$EXT/tools.conf'"
# 旧站「B517 - AI开发工具收藏」：移到 /tools/ 下继续提供。删除本文件并 reload nginx 即不再对外。
location = /tools { return 301 /tools/; }
location ^~ /tools/ { alias /www/wwwroot/b517.com-tools/; index index.html; }
# 旧站是 git 仓库：不对外暴露 .git 与开发说明
location ^~ /tools/.git { return 404; }
location = /tools/CLAUDE.md { return 404; }
CONF
  # 域名写进了上面的 alias，这里换成实际域名，避免脚本被用于其他域名时指错目录
  ssh "$HOST" "sed -i 's#/www/wwwroot/b517.com-tools/#$TOOLS/#' '$EXT/tools.conf'"
fi

# 同步新站：不加 --delete，不会误删服务器上的 .well-known 等
ssh "$HOST" "command -v rsync >/dev/null" || { echo "服务器没有 rsync" >&2; exit 1; }
rsync -a --no-owner --no-group --exclude '.DS_Store' "$ROOT/website/" "$HOST:$SITE/"
echo "已同步 website/ → $SITE"

if [ "$MODE" = takeover ]; then
  rb() { ssh "$HOST" "rm -f '$EXT/tools.conf'; cd '$SITE' && for f in \$(ls -A '$TOOLS'); do mv -f '$TOOLS'/\$f '$SITE'/; done; $NGINX -t && $NGINX -s reload" >&2 || true; }
  ssh "$HOST" "$NGINX -t" 2>&1 | grep -v 'protocol options redefined' | sed 's/^/  nginx: /'
  ssh "$HOST" "$NGINX -t" >/dev/null 2>&1 || { echo "nginx -t 未通过，撤销" >&2; rb; exit 1; }
  ssh "$HOST" "$NGINX -s reload"; sleep 2
  H="$(code /)"; T="$(code /tools/)"; G="$(code /tools/.git/config)"; C="$(code /tools/CLAUDE.md)"
  echo "验证：首页 ${H}（期望 200），/tools/ ${T}（期望 200），/tools/.git/config ${G}（期望 404），/tools/CLAUDE.md ${C}（期望 404）"
  { [ "$H" = 200 ] && [ "$T" = 200 ] && [ "$G" = 404 ] && [ "$C" = 404 ]; } || { echo "验证不通过，撤销" >&2; rb; exit 1; }
  echo "完成。回滚整站：ssh $HOST 'tar xzf /root/backups/${DOMAIN}-site-*.tar.gz -C /www/wwwroot && rm -f $EXT/tools.conf && $NGINX -s reload'"
fi
