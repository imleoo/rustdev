#!/usr/bin/env bash
# 在 Ubuntu 24.04 arm64 容器里编译 rd-host、rd-cli、rd-host-tui 与 rd-host-ui，产物与 Ubuntu 24.04（含 RK3588）的 glibc 兼容。
# 需要 Docker。产物放在 dist/aarch64-linux/。源码只读挂载，不污染仓库的 target 目录。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/dist/aarch64-linux"
mkdir -p "$OUT/target"
docker run --rm --platform linux/arm64 \
  -v "$ROOT":/src:ro -v "$OUT":/out \
  -v rd-cargo:/root/.cargo -v rd-rustup:/root/.rustup \
  -e CARGO_TARGET_DIR=/out/target -w /src ubuntu:24.04 bash -c '
set -e
apt-get update -qq && apt-get install -y -qq curl build-essential ca-certificates git pkg-config file libgtk-3-dev libwebkit2gtk-4.1-dev libxkbcommon-dev libxkbcommon-x11-dev libfontconfig1-dev libfreetype6-dev >/dev/null
[ -x /root/.cargo/bin/rustup ] || curl -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none >/dev/null
. /root/.cargo/env
rustup toolchain install "$(sed -n "s/^channel *= *\"\(.*\)\"/\1/p" rust-toolchain.toml)" --profile minimal
cargo build --release --locked -p rd-host -p rd-cli -p rd-host-tui -p rd-host-ui
cp /out/target/release/rd-host /out/target/release/rd-cli /out/target/release/rd-host-tui /out/target/release/rd-host-ui /out/
'
rm -rf "$OUT/target"
( cd "$OUT" && shasum -a 256 rd-host rd-cli rd-host-tui rd-host-ui | tee SHA256SUMS )
