#!/usr/bin/env bash
# Linux 宿主机真机验收脚本：校验产物、依赖、环境与命令行冒烟；GUI/托盘/预览需在交互桌面人工确认。
# 用法：scripts/verify-linux.sh [--dist DIR] [--skip-tests] [--tests]
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIST="$ROOT/dist/$(uname -m)-linux"
SKIP_TESTS=0
RUN_TESTS=0
while [ $# -gt 0 ]; do
  case "$1" in
    --dist) DIST="$2"; shift 2 ;;
    --skip-tests) SKIP_TESTS=1; shift ;;
    --tests) RUN_TESTS=1; shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
FAIL=0
pass() { echo "[PASS] $*"; }
fail() { echo "[FAIL] $*"; FAIL=$((FAIL + 1)); }
skip() { echo "[SKIP] $*"; }
note() { echo "[INFO] $*"; }
check_cmd() {
  if command -v "$1" >/dev/null 2>&1; then pass "命令存在：$1"; else fail "缺少命令：$1"; fi
}

echo "== Linux 真机验收 =="
echo "host: $(hostname)  arch: $(uname -m)  kernel: $(uname -r)"
note "session: XDG_SESSION_TYPE=${XDG_SESSION_TYPE:-unset} DISPLAY=${DISPLAY:-unset} WAYLAND_DISPLAY=${WAYLAND_DISPLAY:-unset}"
echo "== 1. 产物与校验和 =="
if [ -f "$DIST/SHA256SUMS" ]; then
  if (cd "$DIST" && sha256sum -c SHA256SUMS >/tmp/rd-sha-verify.log 2>&1); then pass "SHA256SUMS 校验通过"; else fail "SHA256SUMS 校验失败（见 /tmp/rd-sha-verify.log）"; fi
else
  fail "缺少 $DIST/SHA256SUMS"
fi
for b in rd-host rd-host-ui rd-host-tui rd-cli; do
  if [ -x "$DIST/$b" ]; then pass "产物存在且可执行：$b"; else fail "缺少可执行产物：$DIST/$b"; fi
done
DEB="$(ls "$DIST"/rustdev-host_*.deb 2>/dev/null | head -1 || true)"
if [ -n "$DEB" ] && [ -f "$DEB" ]; then
  pass "deb 包存在：$(basename "$DEB")"
  DEPS="$(dpkg-deb -f "$DEB" Depends 2>/dev/null || true)"
  for pat in "libayatana-appindicator3-1" "xwayland" "git" "procps" "libwebkit2gtk-4.1-0"; do
    if printf '%s' "$DEPS" | grep -q "$pat"; then pass "deb 依赖包含 $pat"; else fail "deb 依赖缺少 $pat"; fi
  done
  if printf '%s' "$DEPS" | grep -qE "fonts-noto-cjk|fonts-wqy"; then pass "deb 依赖包含中文字体"; else fail "deb 依赖缺少中文字体"; fi
  CONTENT="$(dpkg-deb -c "$DEB" 2>/dev/null || true)"
  for b in rd-host rd-host-ui rd-host-tui rd-cli; do
    if printf '%s' "$CONTENT" | grep -q "usr/bin/$b$"; then pass "deb 内包含 usr/bin/$b"; else fail "deb 内缺少 usr/bin/$b"; fi
  done
  if printf '%s' "$CONTENT" | grep -q "applications/rustdev-host.desktop"; then pass "deb 内包含桌面入口"; else fail "deb 缺少桌面入口"; fi
else
  fail "缺少 rustdev-host_*.deb（请先在 Linux 上运行 scripts/package-linux-deb.sh）"
fi

echo "== 2. 运行时依赖 =="
check_cmd git
check_cmd ps
check_cmd fc-match
if command -v ldconfig >/dev/null 2>&1 && ldconfig -p 2>/dev/null | grep -qE "libayatana-appindicator3\.so\.1|libappindicator3\.so\.1"; then
  pass "托盘库 libappindicator 可用"
else
  fail "缺少 libayatana-appindicator3-1 或 libappindicator3-1"
fi
if [ -n "${DISPLAY:-}" ] || [ "${XDG_SESSION_TYPE:-}" = "x11" ]; then
  pass "检测到 X11 DISPLAY（Xorg 或 XWayland）"
else
  skip "当前无 X11/ XWayland DISPLAY（可能是纯 Wayland 或无头会话）"
fi
if [ -n "${WAYLAND_DISPLAY:-}" ] && [ -z "${DISPLAY:-}" ]; then
  skip "纯 Wayland 无 XWayland：预览应显示降级提示，需人工确认"
fi

echo "== 3. 命令行冒烟 =="
if [ -x "$DIST/rd-host-tui" ]; then
  if out="$("$DIST/rd-host-tui" --help 2>&1)" && printf '%s' "$out" | grep -q "usage: rd-host-tui"; then
    pass "rd-host-tui --help 正常"
  else
    fail "rd-host-tui --help 异常：$out"
  fi
fi
if [ -x "$DIST/rd-host" ]; then
  if out="$("$DIST/rd-host" --definitely-unknown 2>&1 || true)"; then
    if printf '%s' "$out" | grep -q "unknown argument"; then pass "rd-host 参数解析响应正常"; else fail "rd-host 未按预期报参数错误：$out"; fi
  fi
fi

if [ "$SKIP_TESTS" = "0" ] && [ "$RUN_TESTS" = "1" ]; then
  echo "== 4. 运行测试 =="
  if command -v cargo >/dev/null 2>&1; then
    if (cd "$ROOT" && cargo test -p rd-host -p rd-workbench -p rd-host-ui -p rd-host-tui); then pass "cargo 测试通过"; else fail "cargo 测试失败"; fi
  else
    skip "未安装 cargo，跳过源码测试"
  fi
else
  skip "源码测试（加 --tests 运行）"
fi

echo "== 5. 交互桌面人工验收清单 =="
cat <<'CHECK'
[MANUAL] 在已登录的 Xorg / Wayland+XWayland 桌面中安装 deb（sudo apt install ./rustdev-host_*.deb），逐项确认：
  - 菜单启动 rd-host-ui：浅色/深色跟随系统与手动切换均生效，中文无方块
  - 托盘图标出现，菜单首项显示连接状态；关窗后后台运行，可通过菜单/再次启动唤醒
  - 打开 Markdown/HTML：预览正常；模拟缺失 WebView/无 XWayland 时显示可读错误而非空白
  - 外部 AI 接管列表：宿主机自身会话不出现；选择外部进程风险提示与接管流程正常
  - 生成 agy 状态栏桥接后 settings.json 更新、关闭后还原
  - 文件保存、Git 暂存/提交/推送、终端会话缩放与中文输入
  - 重启后开机自启条目生效；卸载不删除 ~/.config/rustdev 与用户数据
CHECK

if [ "$FAIL" -gt 0 ]; then echo "RESULT: FAIL ($FAIL 项失败)"; exit 1; fi
echo "RESULT: PASS（人工项仍需按上面清单确认并保存截图）"
