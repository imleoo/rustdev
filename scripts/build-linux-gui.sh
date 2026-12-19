#!/usr/bin/env bash
# 在 Ubuntu 24.04 x86_64 容器里编译 rd-host-ui（eframe GUI），验证 Linux 桌面端可编译。
# 需要 Docker。产物放在 dist/x86_64-linux/。源码只读挂载；target 缓存保留以加速迭代（GUI 全量编译 10 分钟级）。
# 与 build-linux-arm64.sh 不同：--platform linux/amd64，且 volume 名独立（arm64/x86_64 的 rustup 工具链二进制不兼容，不能共用）。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/dist/x86_64-linux"
mkdir -p "$OUT/target"

docker build --platform linux/amd64 -f "$ROOT/scripts/Dockerfile.linux-gui" -t rd-linux-gui-builder "$ROOT/scripts"

docker run --rm --platform linux/amd64 \
  -v "$ROOT":/src:ro -v "$OUT":/out \
  -v rd-cargo-gui-amd64:/root/.cargo -v rd-rustup-gui-amd64:/root/.rustup \
  -e CARGO_TARGET_DIR=/out/target -w /src rd-linux-gui-builder bash -c '
set -e
rustup toolchain install "$(sed -n "s/^channel *= *\"\(.*\)\"/\1/p" rust-toolchain.toml)" --profile minimal
cargo build --release --locked -p rd-host -p rd-cli -p rd-host-ui -p rd-host-tui
cargo test  --release --locked -p rd-host -p rd-workbench -p rd-host-ui -p rd-host-tui
cp /out/target/release/rd-host-ui /out/
ldd /out/target/release/rd-host-ui | grep -E "webkit2gtk|gtk-3|soup-3" || true
'
