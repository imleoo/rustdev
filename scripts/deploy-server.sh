#!/usr/bin/env bash
# 把 dist/x86_64-linux/rd-server 部署到 VPS 的 rustdev-server 服务（含账号功能与运营后台）。首次部署与升级是同一条命令。
# 同机还有其他业务，所以：先记录现有站点状态码做基线，改动后对比，不一致或服务起不来就自动回滚
# （升级回到上一版；首次部署没有上一版，就停掉服务）。
# 用法：./scripts/deploy-server.sh
#       ./scripts/deploy-server.sh --print-unit     只打印将要安装的 systemd 单元，不部署
# 所有与具体服务器有关的值都从仓库根的 server.yaml 读取（不进 git，模板见 server.yaml.example，检查：./scripts/check-config.sh）：
#   server.ssh_alias     SSH 别名（环境变量 DEPLOY_HOST 可覆盖）
#   server.user          SSH 登录用户
#   server.service_user  可选，服务的运行用户，缺省等于 server.user。用 root 登录时必须另给一个专用用户；服务不允许以 root 运行
#   server.service_dir   可选，服务目录，缺省是登录用户的 $HOME/rustdev
#   server.registration  可选，allowlist（缺省）| open | closed。只在服务第一次启动时生效，之后以运营后台里保存的设置为准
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
SVC_USER="$(cfg server.service_user)"; SVC_USER="${SVC_USER:-$RUSER}"
[ "$SVC_USER" != root ] || { echo "服务不能以 root 运行：请在 server.yaml 里写 server.service_user（如 rustdev）" >&2; exit 1; }
REG="$(cfg server.registration)"; REG="${REG:-allowlist}"
case "$REG" in
  allowlist) REG_ARGS="--registration allowlist --allow-contact delivered@resend.dev" ;;
  open|closed) REG_ARGS="--registration $REG" ;;
  *) echo "server.registration 只能是 allowlist、open 或 closed" >&2; exit 1 ;;
esac
BASE_PATHS="$(cfg server.baseline_paths)"; BASE_PATHS="${BASE_PATHS:-/,/nonexistent-path-xyz}"
DOMAIN="$(cfg server.domain)"
DIR="$(cfg server.service_dir)"
[ -n "$DIR" ] || DIR="$(ssh "$HOST" 'printf %s "$HOME"')/rustdev"
UNIT_FILE=/etc/systemd/system/rustdev-server.service

render_unit() {
cat <<UNIT
[Unit]
Description=RustDev relay server
After=network.target

[Service]
User=$SVC_USER
WorkingDirectory=$DIR
EnvironmentFile=$DIR/secrets.env
ExecStart=$DIR/rd-server --bind 127.0.0.1:18443 --key $DIR/server.key --accounts $DIR/accounts $REG_ARGS --email resend --admin-bind 127.0.0.1:18444 --admin-allow-host $DOMAIN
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
ReadWritePaths=$DIR
PrivateTmp=true

[Install]
WantedBy=multi-user.target
UNIT
}

if [ "${1:-}" = "--print-unit" ]; then render_unit; exit 0; fi

RESEND="$(cfg resend.api_key)"; MAIL_DOMAIN="${MAIL_DOMAIN:-$(cfg resend.mail_domain)}"
[ -n "$DOMAIN" ] && [ -n "$RESEND" ] && [ -n "$MAIL_DOMAIN" ] || { echo "server.yaml 缺少 server.domain、resend.api_key 或 resend.mail_domain（./scripts/check-config.sh 可检查）" >&2; exit 1; }
[ -f "$BIN" ] || { echo "找不到 ${BIN}；先运行 ./scripts/build-server-vps.sh" >&2; exit 1; }

baseline() { local IFS=,; for p in $BASE_PATHS; do curl -s -o /dev/null -m 10 -w "%{http_code} " "https://$DOMAIN$p"; done; }
BEFORE="$(baseline)"; echo "现有站点基线（${BASE_PATHS}）：$BEFORE"

# 服务用户与目录：首次部署时创建；用户已存在则不动
ssh "$HOST" "set -e
id '$SVC_USER' >/dev/null 2>&1 || sudo useradd --system --home-dir '$DIR' --no-create-home --shell /usr/sbin/nologin '$SVC_USER'
sudo install -d -m 750 -o '$SVC_USER' -g \"\$(id -gn '$SVC_USER')\" '$DIR'
sudo install -d -m 700 -o '$SVC_USER' -g \"\$(id -gn '$SVC_USER')\" '$DIR/accounts'"

LOCAL_SUM="$(shasum -a 256 "$BIN" | cut -d' ' -f1)"
scp -q "$BIN" "$HOST:$DIR/rd-server.new"
REMOTE_SUM="$(ssh "$HOST" "sha256sum '$DIR/rd-server.new'" | cut -d' ' -f1)"
[ "$LOCAL_SUM" = "$REMOTE_SUM" ] || { echo "上传校验失败" >&2; exit 1; }
echo "二进制已上传，SHA-256 一致"

# 密钥文件：0600，由 systemd（root）读入环境，服务用户读不到文件本身
printf 'RESEND_API_KEY=%s\nRESEND_FROM=RustDev <login@%s>\n' "$RESEND" "$MAIL_DOMAIN" | ssh "$HOST" "umask 077; cat > '$DIR/secrets.env'"

rollback() {
  echo "!! 回滚" >&2
  ssh "$HOST" "cd '$DIR'; P=\$(ls -t rd-server.prev.* 2>/dev/null | head -1); U=\$(ls -t rustdev-server.service.prev.* 2>/dev/null | head -1)
if [ -n \"\$P\" ]; then
  cp -f \"\$P\" rd-server; [ -n \"\$U\" ] && sudo install -m 644 \"\$U\" $UNIT_FILE
  sudo systemctl daemon-reload; sudo systemctl restart rustdev-server; systemctl is-active rustdev-server
else
  echo '首次部署，没有上一版：停止并禁用服务'; sudo systemctl disable --now rustdev-server || true
fi" >&2 || true
  exit 1
}

# 备份上一版（首次部署没有），换上新二进制
ssh "$HOST" "set -e; cd '$DIR'; T=\$(date +%Y%m%d%H%M%S)
if [ -f rd-server ]; then cp -a rd-server rd-server.prev.\$T; fi
if [ -f $UNIT_FILE ]; then cp -a $UNIT_FILE rustdev-server.service.prev.\$T; fi
ls -t rd-server.prev.* 2>/dev/null | tail -n +4 | xargs -r rm -f
ls -t rustdev-server.service.prev.* 2>/dev/null | tail -n +4 | xargs -r rm -f
chmod 755 rd-server.new; mv -f rd-server.new rd-server"
render_unit | ssh "$HOST" "sudo tee $UNIT_FILE >/dev/null && sudo systemctl daemon-reload && sudo systemctl enable rustdev-server >/dev/null 2>&1 && sudo systemctl restart rustdev-server"
sleep 3
ssh "$HOST" 'systemctl is-active --quiet rustdev-server' || { echo "服务没有起来" >&2; ssh "$HOST" 'journalctl -u rustdev-server -n 15 --no-pager' >&2; rollback; }
echo "服务已重启；监听端口："; ssh "$HOST" "ss -tlnH | awk '{print \$4}' | grep -E ':1844[34]\$'"
AFTER="$(baseline)"; echo "改动后基线：$AFTER"
[ "$BEFORE" = "$AFTER" ] || { echo "现有站点状态码变化" >&2; rollback; }
echo "server 公钥（写进 server.yaml 的 server.pin）：$(ssh "$HOST" "sed -n 2p '$DIR/server.key'")"
echo "部署完成。最近几版保存在 $DIR/rd-server.prev.<时间戳>（保留 3 份）"
