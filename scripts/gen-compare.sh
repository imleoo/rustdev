#!/usr/bin/env bash
# 生成“与其他手机端对比”：README.md、website/index.html、website/en/index.html 里 compare 标记之间的内容。
# 数据在 scripts/gen-compare.py 里；改数据后运行本脚本，再 ./scripts/deploy-site.sh 发布网站。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
python3 -I "$ROOT/scripts/gen-compare.py" "$ROOT"
