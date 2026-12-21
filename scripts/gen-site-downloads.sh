#!/usr/bin/env bash
# 用已发布的 Release 生成网站“下载”区块（website/ 两个页面里 downloads 标记之间的内容）。
# 用法：./scripts/gen-site-downloads.sh v0.1.0      然后 ./scripts/deploy-site.sh 发布网站
# 需要已登录的 gh。Release 必须已公开（不是草稿），附件须含 SHA256SUMS。
set -euo pipefail
TAG="${1:?用法：$0 <标签，如 v0.1.0>}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
python3 -I "$ROOT/scripts/gen-site-downloads.py" "$TAG" "$ROOT"
