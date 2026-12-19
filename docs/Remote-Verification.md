# 异地真机验收指南

Linux 与 Windows 两台机器可能位于不同地点，本页说明如何在不使用同一局域网的情况下完成三平台对齐验收。

## 原则

- **自动项由脚本执行**：产物校验、依赖检查、命令行冒烟、源码测试；输出 `[PASS]/[FAIL]/[SKIP]` 与 `RESULT:` 汇总行，退出码非 0 表示失败。
- **GUI 项必须在已登录的交互桌面执行**：纯 SSH（无 `DISPLAY`）、Windows 服务会话、无人登录的会话无法验证托盘、自启、窗口、字体和预览。Linux 用本机桌面、VNC 或带 X11 转发的会话；Windows 用 RDP/本机控制台登录同一个账户。
- **只传产物和脚本，不传凭据**：把构建机上 `dist/` 的目标目录与对应 `scripts/verify-*` 拷到目标机；服务器地址/钉扎已写入二进制（构建时读取 `server.yaml`），目标机不需要再带配置。
- **先校验再执行**：目标机先跑校验和检查，验收脚本内置同样检查；不一致立即中止。

## Linux 远程验收

1. 构建机（或 Linux 机器本机）运行：

   ```bash
   ./scripts/package-linux-deb.sh          # 生成单一 rustdev-host deb、四个二进制与 SHA256SUMS
   ```

2. 从任意位置把整个 `dist/<arch>-linux/` 目录和 `scripts/verify-linux.sh` 复制到目标机，例如：

   ```bash
   scp -r dist/aarch64-linux user@linux-host:~/rustdev-dist/
   scp scripts/verify-linux.sh user@linux-host:~/rustdev/
   ```

3. SSH 到 Linux 机器（先执行命令行自动项）：

   ```bash
   cd ~/rustdev && ./verify-linux.sh --dist ~/rustdev-dist/aarch64-linux --skip-tests
   ```

   若机器上已有源码，可加 `--tests` 运行 `cargo test`。

4. GUI 手工项：在物理控制台或 VNC/GNOME 桌面（已登录用户）里按脚本末尾的 `[MANUAL]` 清单逐项确认：

   ```bash
   sudo apt install ./rustdev-dist/aarch64-linux/rustdev-host_*.deb
   rd-host-ui
   ```

   需要分别测 **Xorg** 和 **Wayland + XWayland** 两种会话；纯 Wayland 无 XWayland 时确认预览显示降级提示而不是空白。保存截图（浅色/深色、中文、预览、托盘、自启）。

## Windows 远程验收

1. 在 Windows 机器上（需要 rustup `x86_64-pc-windows-msvc` 与 VS Build Tools）运行：

   ```powershell
   powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
   ```

   可选 `-StaticCrt` 验证静态 CRT 打包。

2. 把 `dist\x86_64-windows\` 与 `scripts\verify-windows.ps1` 复制到目标 Windows 机器（`scp`、共享目录、远程桌面剪贴板或对象存储均可）。

3. 通过 WinRM/SSH 或本地 PowerShell 执行自动项：

   ```powershell
   powershell -ExecutionPolicy Bypass -File scripts\verify-windows.ps1 -DistDir <目标目录> -SkipTests
   # 有源码时省略 -SkipTests；需要验证安装/卸载时加 -InstallTest
   ```

4. **GUI 手工项**：通过 RDP 或本机控制台登录目标用户（不要用服务会话），运行 `install.ps1` 安装，按脚本末尾 `[MANUAL]` 清单确认托盘、主题/字体、WebView2 预览、外部接管、agy 桥接、本机通道、开机自启、单实例与 TUI。保存截图和 `Start-Transcript` 日志。

## 固定验收矩阵

| 平台 | 环境 | 必须覆盖 |
|---|---|---|
| Linux | x86_64：Xorg | 全自动项 + 全 GUI 清单 |
| Linux | x86_64：Wayland + XWayland | 同上；确认预览/缩放/输入法 |
| Linux | arm64（如有设备） | 安装、启动、CLI/TUI、基本 GUI |
| Windows | Windows 10 x64 | 自动项 + `-InstallTest` + 全 GUI 清单 |
| Windows | Windows 11 x64 | 同上 |

## 放行条件

- 自动脚本 `RESULT: PASS`，无未解释的 `FAIL`；`[SKIP]` 需在 `docs/Platform-Parity.md` 写明原因。
- 全部 `[MANUAL]` 项目视通过，截图与日志归档。
- 验收后确认没有残留进程（`rd-host` / `rd-host-ui` / 会话子进程）、没有仍被占用的测试文件。
- 每个阶段只把已真机通过的项标为 ✅；未验证项保持“已实现，待真机验收”。
