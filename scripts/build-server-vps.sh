#!/usr/bin/env bash
# 在 Ubuntu 24.04 amd64 容器里编译 VPS 用的 rd-server（glibc 与 VPS 的 Ubuntu 24.04 一致）。
# 账号功能需要 TLS 客户端（rustls + ring，含 C 代码），所以不再用本机的 musl 纯 Rust 交叉编译。
# 需要 Docker。不要在 VPS 上编译：它内存有限且在跑其他业务。产物放在 dist/x86_64-linux/。
# Apple 芯片上通过 QEMU 模拟 amd64，首次编译较慢；cargo 与 rustup 缓存放在 docker 卷里，之后会快很多。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/dist/x86_64-linux"
mkdir -p "$OUT/target"
docker run --rm --platform linux/amd64 \
  -v "$ROOT":/src:ro -v "$OUT":/out \
  -v rd-cargo-amd64:/root/.cargo -v rd-rustup-amd64:/root/.rustup \
  -e CARGO_TARGET_DIR=/out/target -w /src ubuntu:24.04 bash -c '
set -e
apt-get update -qq && apt-get install -y -qq curl build-essential ca-certificates git >/dev/null
[ -x /root/.cargo/bin/rustup ] || curl -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none >/dev/null
. /root/.cargo/env
rustup toolchain install "$(sed -n "s/^channel *= *\"\(.*\)\"/\1/p" rust-toolchain.toml)" --profile minimal
cargo build --release --locked -p rd-server
cp /out/target/release/rd-server /out/rd-server
'
rm -rf "$OUT/target"
( cd "$OUT" && shasum -a 256 rd-server | tee SHA256SUMS )
