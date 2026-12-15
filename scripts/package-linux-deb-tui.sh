#!/usr/bin/env bash
# 在目标 Ubuntu 系统上原生构建 TUI（rd-host-tui）的 deb 包。
# 需要 Rust 工具链、dpkg-dev、python3。服务器配置与 GUI 的 deb 打包脚本一致，
# 会编译为默认值写入程序（运行时仍可用 --server/--pin 或 host.toml 覆盖）。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
. scripts/lib/cfg.sh
if [ -z "${RD_SERVER:-}" ]; then
  DOMAIN="$(cfg server.domain)"
  [ -n "$DOMAIN" ] || { echo '请设置 RD_SERVER 或 server.domain' >&2; exit 1; }
  RD_SERVER="wss://$DOMAIN/rustdev/ws"
fi
RD_PIN="${RD_PIN:-$(cfg server.pin)}"
[[ "$RD_SERVER" =~ ^wss://[^/[:space:]]+(/[^[:space:]]*)?$ ]] || { echo '需要有效的 wss:// 地址' >&2; exit 1; }
[[ "$RD_PIN" =~ ^[0-9a-fA-F]{64}$ ]] || { echo '请设置 RD_PIN 或 server.pin（64 位十六进制公钥）' >&2; exit 1; }
export RD_SERVER RD_PIN

ARCH="$(dpkg --print-architecture)"
VERSION="$(python3 -I -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["workspace"]["package"]["version"])')"
OUT="$ROOT/dist/$(uname -m)-linux"
DEB="rd-host-tui_${VERSION}-1_${ARCH}.deb"
TARGET="${CARGO_TARGET_DIR:-$ROOT/target}"
cargo build --release --locked --target-dir "$TARGET" -p rd-host-tui

mkdir -p "$OUT"
TMP="$(mktemp -d "$OUT/.deb.XXXXXXXX")"
trap 'rm -rf -- "$TMP"' EXIT
umask 022
PKG="$TMP/debian/rd-host-tui"
install -Dm755 -s "$TARGET/release/rd-host-tui" "$PKG/usr/bin/rd-host-tui"
mkdir -p "$PKG/DEBIAN"

# 从实际 ELF 解析依赖版本。
printf 'Source: rd-host-tui\n' > "$TMP/debian/control"
DEPS="$(cd "$TMP" && dpkg-shlibdeps -O debian/rd-host-tui/usr/bin/rd-host-tui | sed -n 's/^shlibs:Depends=//p')"
[ -n "$DEPS" ] || { echo '无法解析动态库依赖' >&2; exit 1; }
cat > "$PKG/DEBIAN/control" <<EOF
Package: rd-host-tui
Version: $VERSION-1
Section: devel
Priority: optional
Architecture: $ARCH
Maintainer: RustDev <rustdev@localhost.invalid>
Installed-Size: $(du -sk "$PKG/usr" | cut -f1)
Depends: $DEPS
Description: RustDev console host
 Manage RustDev devices, projects and terminal sessions from a terminal or SSH.
EOF
dpkg-deb --root-owner-group --build "$PKG" "$TMP/$DEB"
mv "$TMP/$DEB" "$OUT/$DEB"
( cd "$OUT" && sha256sum "$DEB" > "$DEB.sha256" )
echo "已生成：$OUT/$DEB"
