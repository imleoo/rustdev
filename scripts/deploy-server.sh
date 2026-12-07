#!/usr/bin/env bash
# 把 dist/x86_64-linux/rd-server 部署到 VPS 的 rustdev-server 服务（含账号功能与运营后台）。
# 同机还有其他业务，所以：先记录现有站点状态码做基线，改动后对比，不一致或服务起不来就自动回滚到上一版。
# 用法：./scripts/deploy-server.sh
#       ./scripts/deploy-server.sh --print-unit     只打印将要安装的 systemd 单元（会 ssh 读一次远端 ${HOME}），不部署
# 所有与具体服务器有关的值都从仓库根的 server.yaml 读取（不进 git，模板见 server.yaml.example，检查：./scripts/check-config.sh）：
#   server.ssh_alias     SSH 别名（环境变量 DEPLOY_HOST 可覆盖）
#   server.user          远程登录用户，同时作为服务的运行用户
#   server.domain        站点域名，用于部署前后的状态码基线
#   server.baseline_paths 基线检查的路径，缺省 /,/nonexistent-path-xyz
#   resend.api_key       Resend 密钥，只经 ssh 标准输入传到服务器，不落本机文件、不打印
#   resend.mail_domain   发信域名（环境变量 MAIL_DOMAIN 可覆盖）
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/dist/x86_64-linux/rd-server"
. "$ROOT/scripts/lib/cfg.sh"
HOST="${DEPLOY_HOST:-$(cfg server.ssh_alias)}"; RUSER="$(cfg server.user)"
[ -n "$HOST" ] && [ -n "$RUSER" ] || { echo "请在 server.yaml 的 server 分组里写 ssh_alias 与 user（或用 DEPLOY_HOST 指定 SSH 别名）" >&2; exit 1; }
BASE_PATHS="$(cfg server.baseline_paths)"; BASE_PATHS="${BASE_PATHS:-/,/nonexistent-path-xyz}"
DOMAIN="$(cfg server.domain)"

render_unit() {
cat <<UNIT
[Unit]
Description=RustDev relay server
After=network.target

[Service]
User=$RUSER
WorkingDirectory=$RHOME/rustdev
EnvironmentFile=$RHOME/rustdev/secrets.env
ExecStart=$RHOME/rustdev/rd-server --bind 127.0.0.1:18443 --key $RHOME/rustdev/server.key --accounts $RHOME/rustdev/accounts --registration allowlist --allow-contact delivered@resend.dev --country-codes 86,1 --email resend --admin-bind 127.0.0.1:18444 --admin-allow-host $DOMAIN
Environment=RUST_LOG=info
UMask=0077
Restart=on-failure
RestartSec=3
# 保护同机业务：限制资源与权限
MemoryMax=128M
CPUQuota=20%
TasksMax=256
LimitNOFILE=4096
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=$RHOME/rustdev
PrivateTmp=true

[Install]
WantedBy=multi-user.target
UNIT
}

if [ "${1:-}" = "--print-unit" ]; then
  RHOME="$(ssh "$HOST" 'printf %s "$HOME"')"
  render_unit
  exit 0
fi

RESEND="$(cfg resend.api_key)"; MAIL_DOMAIN="${MAIL_DOMAIN:-$(cfg resend.mail_domain)}"
[ -n "$DOMAIN" ] && [ -n "$RESEND" ] && [ -n "$MAIL_DOMAIN" ] || { echo "server.yaml 缺少 server.domain、resend.api_key 或 resend.mail_domain（./scripts/check-config.sh 可检查）" >&2; exit 1; }
RHOME="$(ssh "$HOST" 'printf %s "$HOME"')"

baseline() { local IFS=,; for p in $BASE_PATHS; do curl -s -o /dev/null -m 10 -w "%{http_code} " "https://$DOMAIN$p"; done; }
BEFORE="$(baseline)"; echo "现有站点基线（${BASE_PATHS}）：$BEFORE"

LOCAL_SUM="$(shasum -a 256 "$BIN" | cut -d' ' -f1)"
scp -q "$BIN" "$HOST:rustdev/rd-server.new"
REMOTE_SUM="$(ssh "$HOST" 'sha256sum rustdev/rd-server.new' | cut -d' ' -f1)"
[ "$LOCAL_SUM" = "$REMOTE_SUM" ] || { echo "上传校验失败" >&2; exit 1; }
echo "二进制已上传，SHA-256 一致"

# 密钥文件：0600，只有服务用户可读
printf 'RESEND_API_KEY=%s\nRESEND_FROM=RustDev <login@%s>\n' "$RESEND" "$MAIL_DOMAIN" | ssh "$HOST" 'umask 077; cat > rustdev/secrets.env'


rollback() {
  echo "!! 回滚到上一版" >&2
  ssh "$HOST" 'cd rustdev && P=$(ls -t rd-server.prev.* 2>/dev/null | head -1); U=$(ls -t rustdev-server.service.prev.* 2>/dev/null | head -1); [ -n "$P" ] && cp -f "$P" rd-server; [ -n "$U" ] && sudo install -m 644 "$U" /etc/systemd/system/rustdev-server.service; sudo systemctl daemon-reload; sudo systemctl restart rustdev-server; systemctl is-active rustdev-server' >&2 || true
  exit 1
}

ssh "$HOST" 'set -e; cd rustdev; mkdir -p accounts; chmod 700 accounts; T=$(date +%Y%m%d%H%M%S); cp -a rd-server rd-server.prev.$T; cp -a /etc/systemd/system/rustdev-server.service rustdev-server.service.prev.$T; ls -t rd-server.prev.* | tail -n +4 | xargs -r rm -f; ls -t rustdev-server.service.prev.* | tail -n +4 | xargs -r rm -f; mv -f rd-server.new rd-server'
render_unit | ssh "$HOST" 'sudo tee /etc/systemd/system/rustdev-server.service >/dev/null && sudo systemctl daemon-reload && sudo systemctl restart rustdev-server'
sleep 3
ssh "$HOST" 'systemctl is-active --quiet rustdev-server' || { echo "服务没有起来" >&2; ssh "$HOST" 'journalctl -u rustdev-server -n 15 --no-pager' >&2; rollback; }
echo "服务已重启；监听端口："; ssh "$HOST" "ss -tlnH | awk '{print \$4}' | grep -E ':1844[34]\$'"
AFTER="$(baseline)"; echo "改动后基线：$AFTER"
[ "$BEFORE" = "$AFTER" ] || { echo "现有站点状态码变化" >&2; rollback; }
echo "部署完成。最近几版保存在 ~/rustdev/rd-server.prev.<时间戳>（保留 3 份）"
