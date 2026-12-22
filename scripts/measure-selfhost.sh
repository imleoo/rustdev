#!/usr/bin/env bash
# 给 README“三步自建”计时（路线图 #17，目标 ≤ 15 分钟）：部署中继 → 打包宿主机 → 打包 App。
#
# 会真的部署到 server.yaml 里的服务器（替换那里正在运行的中继）。为避免对着生产机误跑，
# 必须用 --deploy-to 把 server.ssh_alias 再写一遍。
# 计时不含：购买服务器、解析域名、申请证书与反向代理、Resend 发信域名验证、生成 Android 签名。
# 路线图的验收要求在干净的 VPS 上连续 3 次，每次换一台或重装后再跑。
#
# 用法：./scripts/measure-selfhost.sh --deploy-to <ssh_alias>
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

usage() { echo "用法：$0 --deploy-to <server.yaml 里的 server.ssh_alias>" >&2; exit 2; }
[ "$#" -eq 2 ] && [ "$1" = "--deploy-to" ] || usage
[ -f server.yaml ] || { echo "缺 server.yaml：cp server.yaml.example server.yaml 后填写" >&2; exit 1; }

. "$ROOT/scripts/lib/cfg.sh"
HOST="$(cfg server.ssh_alias)"
DOMAIN="$(cfg server.domain)"
[ -n "$HOST" ] && [ -n "$DOMAIN" ] || { echo "请在 server.yaml 里配 server.ssh_alias 与 server.domain" >&2; exit 1; }
[ "$2" = "$HOST" ] || { echo "--deploy-to $2 与 server.yaml 里的 $HOST 不一致，已放弃" >&2; exit 1; }
[ -f apps/rd_app/android/key.properties ] || { echo "缺 apps/rd_app/android/key.properties（release 签名），第三步会失败，见 docs/Design.md §7" >&2; exit 1; }
case "$(uname -s)" in
  Darwin) PACKAGE=scripts/package-macos-app.sh ;;
  Linux)  PACKAGE=scripts/package-linux-deb.sh ;;
  *) echo "只支持在 macOS 或 Linux 上计时" >&2; exit 1 ;;
esac

LOG=$(mktemp)
trap 'rm -f "$LOG"' EXIT
NAMES=() SECONDS_USED=()
step() { # step <名称> <命令…>
  local name="$1" start; shift
  printf '\n=== %s ===\n' "$name"
  start=$(date +%s)
  "$@" 2>&1 | tee "$LOG"
  NAMES+=("$name"); SECONDS_USED+=("$(($(date +%s) - start))")
}

step "1a 构建中继" ./scripts/build-server-vps.sh
step "1b 部署中继" ./scripts/deploy-server.sh
PIN=$(grep '^server 公钥' "$LOG" | grep -ioE '[0-9a-f]{64}' | tail -1 || true)
[ -n "$PIN" ] || { echo "部署输出里没找到公钥 pin" >&2; exit 1; }
SERVER="wss://$DOMAIN/rustdev/ws"
step "2 打包宿主机" env RD_SERVER="$SERVER" RD_PIN="$PIN" "./$PACKAGE"
step "3 打包 App" bash -c 'cd apps/rd_app && flutter build apk --release --dart-define=RD_SERVER="$1" --dart-define=RD_PIN="$2"' _ "$SERVER" "$PIN"

TOTAL=0
printf '\n=== 耗时汇总（%s）===\n' "$(date '+%F %T')"
for i in "${!NAMES[@]}"; do
  printf '%-16s %5ds\n' "${NAMES[$i]}" "${SECONDS_USED[$i]}"
  TOTAL=$((TOTAL + SECONDS_USED[i]))
done
printf '合计 %ds（%d 分 %d 秒）\n' "$TOTAL" "$((TOTAL / 60))" "$((TOTAL % 60))"
[ "$TOTAL" -le 900 ] && echo "✓ 本次在 15 分钟内" || { echo "✗ 超过 15 分钟"; exit 1; }
