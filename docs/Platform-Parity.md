# 三平台宿主机功能对齐清单（macOS 基线）

macOS 的 `rd-host`、`rd-host-ui`、`rd-host-tui`、`rd-workbench` 与发布包是行为基线。下表按功能编号记录 macOS 行为、Linux/Windows 验证方式与状态；状态只在真机验收通过后更新为 ✅。

## 自动化入口

| 平台 | 命令 | 覆盖 |
|---|---|---|
| macOS | `cargo test --workspace` | 全部 Unix 测试与跨平台纯逻辑测试 |
| Linux | `.github/workflows/linux.yml`、`scripts/package-linux-deb.sh` | 全目标构建、单元/集成测试、deb 依赖与组件检查 |
| Windows | `.github/workflows/windows.yml`、`scripts/check-windows.sh` | 全二进制构建、Windows 可运行测试、交叉类型检查 |
| 真机 | `scripts/verify-linux.sh`、`scripts/verify-windows.ps1` | 异地机器上的运行时验收与日志收集 |

## 功能矩阵

| 编号 | 功能 | macOS 基线 | Linux | Windows |
|---|---|---|---|---|
| H1 | 常驻 host、账号加入、设备码、协议 6 | ✅ | 已实现（待真机验收） | 已实现（待真机验收） |
| H2 | PTY 会话创建/挂接/输入/缩放/恢复 | ✅ | 已实现（待真机验收） | 已实现（待真机验收） |
| H3 | 会话结束：优雅退出、进程树收尾、失败留痕 | ✅ 整组 SIGHUP→SIGKILL | 已实现（待真机验收） | 已实现（待真机验收） |
| H4 | 本机通道 `rd-host run/attach/ls`、`Ctrl-] d` | ✅ Unix socket | 已实现（待真机验收） | 已实现（待真机验收） |
| H5 | 外部 AI 进程列表与接管（claude/codex/codebuddy/agy） | ✅ | 已实现（待真机验收） | 已实现（待真机验收） |
| H6 | 文件树浏览、编辑、保存、冲突检测 | ✅ | 已实现（待真机验收） | 已实现（待真机验收） |
| H7 | 文件安全：身份校验删除、原子保存、敏感路径 | ✅ dev+ino | 已实现（待真机验收） | 已实现（待真机验收） |
| H8 | Git 状态/diff/暂存/提交/推送 | ✅ | 已实现（待真机验收） | 已实现（待真机验收） |
| H9 | 项目自动发现与显式打开项目 | ✅ | 已实现（待真机验收） | 已实现（待真机验收） |
| H10 | 额度：claude/codex/agy/codebuddy，agy 状态栏桥接 | ✅ | 已实现（待真机验收） | 已实现（待真机验收） |
| H11 | 桌面三栏布局、远程宿主机、Markdown/HTML/媒体预览 | ✅ | 已实现（待真机验收） | 已实现（待真机验收） |
| H12 | 主题（跟随系统/浅/深）、中文字体 | ✅ | 已实现（待真机验收） | 已实现（待真机验收） |
| H13 | 托盘驻留、关窗后台、退出确认 | ✅ | 已实现（待真机验收） | 已实现（待真机验收） |
| H14 | 开机自启、单实例唤醒、与 headless 共存 | ✅ | 已实现（待真机验收） | 已实现（待真机验收） |
| H15 | 控制台界面 TUI（三栏、编辑、Git、接管、帮助） | ✅ | 已实现（待真机验收） | 已实现（待真机验收） |
| H16 | 命令行 `rd-host` / `rd-cli` / `rd-spawn` | ✅ | 已实现（待真机验收） | 已实现（待真机验收） |
| H17 | 发布包包含全部组件、依赖完整、校验和 | ✅ | 已实现（待真机验收） | 已实现（待真机验收） |

## 真机验收矩阵

- Windows 10 x64、Windows 11 x64。
- Linux x86_64：Xorg、Wayland + XWayland 两种会话；有 arm64 设备时加测安装与基本使用。
- GUI 用例必须在已登录交互桌面运行；通过纯 SSH/无头会话只执行命令行用例，交互项人工确认并保留截图。
