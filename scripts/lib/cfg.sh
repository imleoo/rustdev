#!/usr/bin/env bash
# 读取仓库根 server.yaml 的极简解析器，给部署与打包脚本用，不依赖 yq、python。
# 支持 YAML 的一个小子集：
#   - 顶层是分组 `server:`，分组下是两个空格缩进的 `key: 值`
#   - 值可以加单引号或双引号；不加引号时，行内 ` # 注释` 会被去掉
#   - 一行的列表 `[a, b, c]` 读出来是逗号分隔的字符串 `a,b,c`
#   - 整行 # 注释与空行忽略；其余 YAML 特性（多行、锚点、更深的嵌套）不支持
# 用法：  . scripts/lib/cfg.sh;  cfg server.domain      # 取不到就输出空串
#         cfg_require server.ssh_alias server.user      # 缺哪个就报哪个，返回非 0
CFG_FILE="${CFG_FILE:-$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/server.yaml}"

cfg() {
  [ -r "$CFG_FILE" ] || return 0
  awk -v want="$1" '
    function trim(s) { sub(/^[ \t\r]+/, "", s); sub(/[ \t\r]+$/, "", s); return s }
    { line = $0; sub(/\r$/, "", line) }
    line ~ /^[ \t]*(#|$)/ { next }
    { match(line, /^ */); indent = RLENGTH; body = trim(line) }
    indent == 0 {
      if (body ~ /^[A-Za-z0-9_-]+:[ \t]*(#.*)?$/) { sec = body; sub(/:.*/, "", sec) } else sec = ""
      next
    }
    indent == 2 && sec != "" {
      i = index(body, ":"); if (!i) next
      key = trim(substr(body, 1, i - 1)); val = trim(substr(body, i + 1))
      if (sec "." key != want) next
      c = substr(val, 1, 1)
      if (c == "\"" || c == "\047") { rest = substr(val, 2); e = index(rest, c); val = (e ? substr(rest, 1, e - 1) : rest) }
      else {
        sub(/[ \t]+#.*$/, "", val); val = trim(val)
        if (val ~ /^\[.*\]$/) { val = substr(val, 2, length(val) - 2); gsub(/[ \t]*,[ \t]*/, ",", val); val = trim(val) }
      }
      print val; exit
    }
  ' "$CFG_FILE"
}

cfg_require() {
  local k missing=0
  for k in "$@"; do
    [ -n "$(cfg "$k")" ] || { echo "server.yaml 缺少 ${k}（模板见 server.yaml.example）" >&2; missing=1; }
  done
  return $missing
}
