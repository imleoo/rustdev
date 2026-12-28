#!/usr/bin/env bash
# 把宿主机界面打成 macOS 应用：dist/aarch64-darwin/RustDev Host.app 和 RustDev-Host-macos-arm64.zip。
# 服务器地址与指纹在构建时写进程序（和手机 App 同一套做法）：
#   RD_SERVER 默认取 server.yaml 的 server.domain 拼成 wss://<domain>/rustdev/ws；RD_PIN 默认取 server.pin（server 公钥，
#   服务器上 `sed -n 2p ~/rustdev/server.key` 可读到）。两者也可用同名环境变量覆盖。server.yaml 不进 git，模板见 server.yaml.example。
# 签名是 ad-hoc（本机运行够用）；换到别的 Mac 上，浏览器下载或隔空投送后会带隔离标记，首次要右键“打开”。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/dist/aarch64-darwin"
APP="$OUT/RustDev Host.app"
DISPLAY_NAME="RustDev"
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
[ "$(uname -s)" = Darwin ] && [ "$(uname -m)" = arm64 ] || { echo "此脚本仅打包 macOS arm64" >&2; exit 1; }

. "$ROOT/scripts/lib/cfg.sh"
if [ -z "${RD_SERVER:-}" ]; then
  DOMAIN="$(cfg server.domain)"
  [ -n "$DOMAIN" ] || { echo "请设置 RD_SERVER（或在 server.yaml 里写 server.domain）" >&2; exit 1; }
  RD_SERVER="wss://$DOMAIN/rustdev/ws"
fi
RD_PIN="${RD_PIN:-$(cfg server.pin)}"
[ ${#RD_PIN} -eq 64 ] || { echo "请设置 RD_PIN，或在 server.yaml 里写 server.pin（server 公钥，64 位十六进制）" >&2; exit 1; }
export RD_SERVER RD_PIN
# 在线更新的验签公钥；没有就打出不自动更新的包
export RD_UPDATE_KEY="${RD_UPDATE_KEY:-$(cfg server.update_key)}"

# 用 rustup 的 cargo：Homebrew 的 cargo 不认 rust-toolchain.toml
export PATH="$HOME/.cargo/bin:$PATH"
( cd "$ROOT" && cargo build --release --locked -p rd-host-ui )

# 单独的命令行程序也一并刷新，保证 SHA256SUMS 对得上
( cd "$ROOT" && cargo build --release --locked -p rd-host -p rd-cli -p rd-host-tui )
mkdir -p "$OUT"
cp "$ROOT/target/release/rd-host" "$ROOT/target/release/rd-cli" "$ROOT/target/release/rd-host-ui" "$ROOT/target/release/rd-host-tui" "$OUT/"

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
# 命令行程序也放进应用包：它们的 update 子命令靠所在位置认出安装方式
for b in rd-host-ui rd-host rd-cli rd-host-tui; do cp "$ROOT/target/release/$b" "$APP/Contents/MacOS/$b"; done
cp "$ROOT/scripts/macos/AppIcon.icns" "$APP/Contents/Resources/AppIcon.icns"
cp "$ROOT/LICENSE-APACHE" "$ROOT/THIRD-PARTY-NOTICES.md" "$APP/Contents/Resources/"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$DISPLAY_NAME</string>
  <key>CFBundleDisplayName</key><string>$DISPLAY_NAME</string>
  <key>CFBundleIdentifier</key><string>dev.rustdev.host</string>
  <key>CFBundleExecutable</key><string>rd-host-ui</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
</dict>
</plist>
PLIST
codesign --force --deep --sign - "$APP"
codesign --verify --deep --strict "$APP"

rm -f "$OUT/RustDev-Host-macos-arm64.zip"
( cd "$OUT" && ditto -c -k --keepParent "RustDev Host.app" RustDev-Host-macos-arm64.zip )
( cd "$OUT" && shasum -a 256 rd-host rd-cli rd-host-ui rd-host-tui RustDev-Host-macos-arm64.zip 2>/dev/null | tee SHA256SUMS )
echo "已生成：$APP"
