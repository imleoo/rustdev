#!/usr/bin/env bash
# 兼容入口：TUI 已并入 rustdev-host 单一 deb 包（与 GUI/CLI 同版本一起交付）。
# 直接转调完整打包脚本，避免继续产出可独立升级的组件包。
set -euo pipefail
exec "$(cd "$(dirname "$0")" && pwd)/package-linux-deb.sh" "$@"
