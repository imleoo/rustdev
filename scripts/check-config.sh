#!/usr/bin/env bash
# 检查 server.yaml 是否填全：只显示每个键有没有值，永远不显示值。
# 用法：./scripts/check-config.sh
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
. "$ROOT/scripts/lib/cfg.sh"
[ -r "$CFG_FILE" ] || { echo "找不到 ${CFG_FILE}；复制 server.yaml.example 为 server.yaml 后填写" >&2; exit 1; }

# 能用 PyYAML 就再按标准 YAML 解析一遍，确认文件本身是合法的
if python3 -c 'import yaml' 2>/dev/null; then
  python3 - "$CFG_FILE" <<'PY' && echo "YAML 语法：合法" || { echo "YAML 语法：不合法" >&2; exit 1; }
import sys, yaml
d = yaml.safe_load(open(sys.argv[1]))
assert isinstance(d, dict)
PY
else
  echo "YAML 语法：未检查（没有 PyYAML）"
fi
[ "$(stat -f %Lp "$CFG_FILE" 2>/dev/null || stat -c %a "$CFG_FILE")" = 600 ] && echo "文件权限：600" || echo "文件权限：不是 600，建议 chmod 600 server.yaml"

status=0
row() { # 用途 键...
  local what="$1"; shift; local k miss=""
  for k in "$@"; do [ -n "$(cfg "$k")" ] || miss="$miss $k"; done
  if [ -z "$miss" ]; then printf "  ✅ %-12s 已填全\n" "$what"; else printf "  ❌ %-12s 缺：%s\n" "$what" "$miss"; status=1; fi
}
echo "各用途所需的键："
row "部署服务器" server.ssh_alias server.user server.domain server.baseline_paths resend.api_key resend.mail_domain
row "打包客户端" server.domain server.pin
row "腾讯云短信" tencent.secret_id tencent.secret_key tencent.app_id tencent.sms_template_id
exit $status
