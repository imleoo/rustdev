#!/usr/bin/env bash
# 重新生成 scripts/third-party/mermaid-deps.md：在临时目录 npm install 指定版本的 mermaid（不运行任何脚本），
# 取各依赖包自带的许可证文件。升级 crates/rd-host-ui/assets/mermaid.min.js 后运行。
# 用法：scripts/third-party/gen-mermaid-deps.sh 11.17.2
set -euo pipefail
VER="${1:?用法：$0 <mermaid 版本>}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT
cd "$TMP"
echo '{"name":"mm","version":"0.0.0","private":true}' > package.json
npm install "mermaid@$VER" --omit=dev --ignore-scripts --no-audit --no-fund --loglevel=error
python3 -I "$ROOT/scripts/third-party/gen-mermaid-deps.py" "$TMP/node_modules" "$VER" > "$ROOT/scripts/third-party/mermaid-deps.md"
echo "已生成 scripts/third-party/mermaid-deps.md（$(wc -c < "$ROOT/scripts/third-party/mermaid-deps.md" | tr -d ' ') 字节）"
