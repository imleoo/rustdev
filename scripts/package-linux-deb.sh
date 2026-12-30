#!/usr/bin/env bash
# 在目标 Ubuntu 桌面系统上原生构建单个完整 deb 包（GUI + TUI + CLI + 宿主机）。
# 编译依赖见 Dockerfile.linux-gui；另需 dpkg-dev、desktop-file-utils、python3。服务器配置与 macOS 打包脚本一致。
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
export RD_UPDATE_KEY="${RD_UPDATE_KEY:-$(cfg server.update_key)}"

ARCH="$(dpkg --print-architecture)"
VERSION="$(python3 -I -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["workspace"]["package"]["version"])')"
OUT="${RD_DIST:-$ROOT/dist/$(uname -m)-linux}"
DEB="rustdev-host_${VERSION}-1_${ARCH}.deb"
TARGET="${CARGO_TARGET_DIR:-$ROOT/target}"
cargo build --release --locked --target-dir "$TARGET" -p rd-host -p rd-cli -p rd-host-tui -p rd-host-ui

mkdir -p "$OUT"
TMP="$(mktemp -d "$OUT/.deb.XXXXXXXX")"
trap 'rm -rf -- "$TMP"' EXIT
umask 022
PKG="$TMP/debian/rustdev-host"
for b in rd-host rd-host-ui rd-host-tui rd-cli; do
  install -Dm755 -s "$TARGET/release/$b" "$PKG/usr/bin/$b"
  cp "$TARGET/release/$b" "$OUT/$b"
done
mkdir -p "$PKG/DEBIAN" "$PKG/usr/share/applications"
for notice in LICENSE-APACHE THIRD-PARTY-NOTICES.md; do
  install -Dm644 "$ROOT/$notice" "$PKG/usr/share/doc/rustdev-host/$notice"
  install -m644 "$ROOT/$notice" "$OUT/$notice"
done
# 直接复用 macOS 图标中的 PNG，不需要额外的图片转换库。
python3 -I - "$PKG" <<'PY'
import struct, sys
from pathlib import Path

with open('scripts/macos/AppIcon.icns', 'rb') as f:
    f.read(8)
    while header := f.read(8):
        kind, size = struct.unpack('>4sI', header)
        data = f.read(size - 8)
        if kind == b'ic08' and data.startswith(b'\x89PNG\r\n\x1a\n'):
            dest = Path(sys.argv[1]) / 'usr/share/icons/hicolor/256x256/apps/rd-host-ui.png'
            dest.parent.mkdir(parents=True)
            dest.write_bytes(data)
            break
    else:
        sys.exit('未找到 256x256 PNG 图标')
PY

# wry 在 Linux 下嵌入预览窗口需要 X11；Wayland 桌面通过 XWayland 启动。
DESKTOP="$PKG/usr/share/applications/rustdev-host.desktop"
cat > "$DESKTOP" <<'EOF'
[Desktop Entry]
Type=Application
Name=RustDev
Exec=/usr/bin/rd-host-ui
Icon=rd-host-ui
Terminal=false
Categories=Development;
StartupWMClass=rustdev-host-ui
EOF
desktop-file-validate "$DESKTOP"

# 从实际 ELF 解析依赖版本，另补 winit / wgpu 动态加载的图形库与托盘库（dlopen，不受 shlibdeps 覆盖）。
printf 'Source: rustdev-host\n' > "$TMP/debian/control"
DEPS="$(cd "$TMP" && dpkg-shlibdeps -O debian/rustdev-host/usr/bin/rd-host-ui | sed -n 's/^shlibs:Depends=//p')"
[ -n "$DEPS" ] || { echo '无法解析动态库依赖' >&2; exit 1; }
cat > "$PKG/DEBIAN/control" <<EOF
Package: rustdev-host
Version: $VERSION-1
Section: devel
Priority: optional
Architecture: $ARCH
Maintainer: RustDev <rustdev@localhost.invalid>
Installed-Size: $(du -sk "$PKG/usr" | cut -f1)
Depends: $DEPS, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxrandr2, libxkbcommon-x11-0, libvulkan1, libayatana-appindicator3-1 | libappindicator3-1, libwebkit2gtk-4.1-0, libgtk-3-0t64 | libgtk-3-0, xwayland, xdg-desktop-portal, git, procps, fonts-noto-cjk | fonts-wqy-zenhei | fonts-wqy-microhei
Recommends: mesa-vulkan-drivers, libgl1
Description: RustDev host: desktop GUI, TUI, CLI and host daemon
 Manage RustDev devices, projects and terminal sessions from the desktop, terminal or SSH.
EOF
dpkg-deb --root-owner-group --build "$PKG" "$TMP/$DEB"
mv "$TMP/$DEB" "$OUT/$DEB"
( cd "$OUT" && sha256sum "$DEB" rd-host rd-host-ui rd-host-tui rd-cli > SHA256SUMS )
# 免安装包：发版与在线更新用的文件名按 uname -m 区分架构
TARBALL="RustDev-Host-linux-$(uname -m).tar.gz"
tar -C "$OUT" -czf "$OUT/$TARBALL" \
  rd-host rd-host-ui rd-host-tui rd-cli SHA256SUMS LICENSE-APACHE THIRD-PARTY-NOTICES.md
echo "已生成：$OUT/$TARBALL"
echo "已生成：$OUT/$DEB（组件：rd-host / rd-host-ui / rd-host-tui / rd-cli）"
