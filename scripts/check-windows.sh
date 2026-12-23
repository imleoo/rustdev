#!/usr/bin/env bash
# 在没有 Windows 的机器上检查宿主机能不能为 Windows 编译：x86_64-pc-windows-msvc，只做 cargo check，不产生可运行的程序。
#
# 为什么要拷一份到临时目录：`rd-core` 的 TLS 用 `ring`，它的 C 代码需要 Windows 的 C 头文件，macOS 上没有，
# 完整检查会卡在 `assert.h not found`。所以这里把副本里的 `tls` 特性去掉，只检查 `rd-host`、`rd-workbench`、`rd-host-ui`、`rd-host-tui` 自己的代码
# （wss 相关的代码因此不在检查范围内）。仓库本身不改动。
# 在 Windows 本机用 MSVC 构建时没有这个限制，直接 `cargo build --release -p rd-host -p rd-host-ui` 即可。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"
TARGET="${1:-x86_64-pc-windows-msvc}"
rustup target list --installed | grep -qx "$TARGET" || { echo "缺少目标：rustup target add $TARGET" >&2; exit 1; }
W="$(mktemp -d "${TMPDIR:-/tmp}/rd-wincheck.XXXXXX")"
trap 'rm -rf "${W:?}"' EXIT
mkdir -p "$W/crates"
cp "$ROOT/rust-toolchain.toml" "$ROOT/Cargo.lock" "$W/"
cp -R "$ROOT/crates/rd-core" "$ROOT/crates/rd-host" "$ROOT/crates/rd-workbench" "$ROOT/crates/rd-host-ui" "$ROOT/crates/rd-host-tui" "$W/crates/"
# rd-workbench 的 Cargo.toml 里 rd-server 是可选依赖（仅 testkit 使用，Windows 不启用），但 Cargo 会校验它的路径清单存在
cp -R "$ROOT/crates/rd-server" "$W/crates/"
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
cat > "$W/Cargo.toml" <<TOML
[workspace]
resolver = "2"
members = ["crates/rd-core", "crates/rd-host", "crates/rd-workbench", "crates/rd-host-ui", "crates/rd-host-tui"]
[workspace.package]
edition = "2021"
version = "$VERSION"
license = "MIT OR Apache-2.0"
TOML
python3 - "$W" <<'PY'
import sys
w = sys.argv[1]
for crate in ("rd-host", "rd-workbench", "rd-host-ui"):
    p = f"{w}/crates/{crate}/Cargo.toml"
    s = open(p).read()
    s = s.replace('features = ["tls"] }', ' }')
    # ureq 默认启用 aws-lc-rs 的 C 代码，macOS 交叉检查缺少 Windows 头文件；只做类型检查时改为 rustls-no-provider
    s = s.replace('ureq = "3.6.0"', 'ureq = { version = "3.6.0", default-features = false, features = ["rustls-no-provider", "rustls-webpki-roots"] }')
    s = s.replace('''# rd-server 用到 Unix 专用的文件权限接口，Windows 上编译不了；依赖它的集成测试也只在 Unix 上跑
[target.'cfg(unix)'.dev-dependencies]
rd-server = { path = "../rd-server" }
''', '')   # 集成测试需要 server，不在这里检查
    open(p, "w").write(s)
PY
cd "$W"
echo "== ${TARGET}：库、可执行文件与集成测试目标"
cargo check -p rd-host -p rd-workbench -p rd-host-ui -p rd-host-tui --all-targets --target "$TARGET"
echo "== ${TARGET}：单元测试（cfg(test)）能否编译"
cargo check -p rd-host -p rd-workbench -p rd-host-ui -p rd-host-tui --lib --bins --profile test --target "$TARGET"
echo "Windows 目标检查通过（仅类型检查，运行时需在 Windows 真机验证）"
