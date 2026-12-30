#!/usr/bin/env bash
# 在 Ubuntu 24.04 arm64 容器里打 Linux arm64 包（deb 与 tar.gz），glibc 与 Ubuntu 24.04（含 RK3588）一致。
# 需要 Docker。产物放在 dist/aarch64-linux/。源码只读挂载，不污染仓库的 target 目录。
# 中继与更新公钥的取法同 package-linux-deb.sh：环境变量 RD_SERVER / RD_PIN / RD_UPDATE_KEY，缺省读 server.yaml。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/dist/aarch64-linux"
mkdir -p "$OUT/target"
docker run --rm --platform linux/arm64 \
  -v "$ROOT":/src:ro -v "$OUT":/out \
  -v rd-cargo:/root/.cargo -v rd-rustup:/root/.rustup \
  -e CARGO_TARGET_DIR=/out/target -e RD_DIST=/out \
  -e RD_SERVER -e RD_PIN -e RD_UPDATE_KEY \
  -w /src ubuntu:24.04 bash -c '
set -e
apt-get update -qq && apt-get install -y -qq curl build-essential ca-certificates git pkg-config file python3 dpkg-dev desktop-file-utils libgtk-3-dev libwebkit2gtk-4.1-dev libxkbcommon-dev libxkbcommon-x11-dev libfontconfig1-dev libfreetype6-dev >/dev/null
[ -x /root/.cargo/bin/rustup ] || curl -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none >/dev/null
. /root/.cargo/env
rustup toolchain install "$(sed -n "s/^channel *= *\"\(.*\)\"/\1/p" rust-toolchain.toml)" --profile minimal
./scripts/package-linux-deb.sh
'
rm -rf "$OUT/target"
