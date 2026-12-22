# Windows 宿主机验收方案（0.4.0）

目标：在 Windows 真机上完成宿主机打包、自动检查和人工验收，结果填回本页 §6。

0.4.0 没有改宿主机运行代码；本轮验的是 Windows 宿主机现有功能和 0.4.0 安装包。2026-12-11 已在 Windows 11 跑通会话测试和 `rd-spawn`（[Windows-Dev](Windows-Dev) §5）。

## 1. 代码同步（在 Mac 上做）

| 方式 | 做法 |
|---|---|
| 源码压缩包 | 仓库根目录执行下面的命令，把 zip 拷到 Windows 解压 |
| Git | 提交并推送 `fix/0.4.0` 后在 Windows 上 `git clone -b fix/0.4.0` |

```bash
mkdir -p dist && rm -f dist/rustdev-0.4.0-src.zip
git ls-files -co --exclude-standard | zip -q dist/rustdev-0.4.0-src.zip -@
```

命令只打包仓库文件，不含 `server.yaml`、签名密钥和 `target/`。**不要整目录拷贝**。

## 2. 环境

| 项 | 要求 | 自检 |
|---|---|---|
| 系统 | Windows 10 1809+ 或 11，x64；本机或 RDP 登录的交互桌面 | `winver` |
| PowerShell | **7（`pwsh`）**。仓库脚本是无 BOM 的 UTF-8，系统自带 5.1 可能把中文读乱甚至解析失败 | `pwsh -v` |
| Rust | rustup，`x86_64-pc-windows-msvc`；版本由 `rust-toolchain.toml` 固定 | `rustup show` |
| 编译器 | VS 2022 Build Tools，“使用 C++ 的桌面开发” | 能编译即通过 |
| Git、WebView2 Runtime | 必须 | `git --version` |
| Inno Setup 6 | 只在打安装向导时需要 | — |
| AI CLI | `claude` 已登录（`codex` 可选），会消耗少量额度 | `claude --version` |
| 手机 | 0.4.0 App | — |

## 3. 自动检查与打包

在解压后的仓库根目录，用 `pwsh` 执行。两个值取自 Mac 上 `server.yaml` 的 `server.domain` 和 `server.pin`，**只设环境变量，不写进任何文件**。

```powershell
Start-Transcript -Path verify-log.txt

$env:RD_SERVER = 'wss://<域名>/rustdev/ws'
$env:RD_PIN    = '<64 位十六进制指纹>'

# 测试（与 CI 一致）
cargo test -p rd-host -p rd-host-ui
cargo test -p rd-workbench --lib
cargo test -p rd-host-tui

# 打包；装了 Inno Setup 就加 -Installer
pwsh -ExecutionPolicy Bypass -File scripts\package-windows.ps1 -Installer

# 验收脚本要求产物已解压
$d = 'dist\verify'
Expand-Archive dist\x86_64-windows\rd-host-windows-x86_64.zip $d -Force
Copy-Item dist\x86_64-windows\SHA256SUMS $d
Copy-Item dist\x86_64-windows\RustDev-Host-setup.exe $d -ErrorAction SilentlyContinue
pwsh -ExecutionPolicy Bypass -File scripts\verify-windows.ps1 -DistDir $d -SkipTests -InstallTest

Stop-Transcript
```

通过标准：三条 `cargo test` 0 失败；验收脚本末行 `RESULT: PASS`。

## 4. 人工验收

先安装：运行 `RustDev-Host-setup.exe`，或 `dist\verify` 里的 `install.ps1`。打开 `rd-host-ui`，用账号里显示的 8 位设备码在手机上添加。

**用界面版测**。命令行 `rd-host.exe` 无法确认新设备，只能加 `--auto-confirm`（[QC-0.4.0](QC-0.4.0) Q-11）。

| # | 操作 | 通过标准 |
|---|---|---|
| M1 | 安装、首次启动 | SmartScreen 可放行；界面中文无方块；托盘图标出现；版本 0.4.0 |
| M2 | 手机首次连接 | 电脑弹确认框；手机显示“正在连接…”；点允许后连上 |
| M3 | 手机新建 `powershell`，执行 `echo 你好`、`Get-ChildItem` | 输出正确，中文不乱码 |
| M4 | 手机横竖屏切换；手机断网 1 分钟再连 | 列宽正确；屏幕和历史还原 |
| M5 | 会话里运行 `claude`，发一个超过 30 秒的任务，手机切后台 | 界面能交互；完成后手机收到“会话在等你” |
| M6 | 不挂接手机，在电脑界面新建 `claude` 会话 | 不卡住；之后手机能接入 |
| M7 | `rd-spawn claude` 后关掉该终端 | 打印会话号；手机能接管 |
| M8 | **新开一个专供测试的** `claude` 终端，手机“本机其他终端里的 AI 工具”接管它 | 原进程结束，历史完整。不要接管正在干活的会话 |
| M9 | 手机项目浏览：`.env `（末尾空格）、`.git.`、`note.md:secret`、`CON`、`..\` 逃逸、指向项目外的 `mklink /J` 目录 | 全部拒绝或不进入 |
| M10 | 手机改 Markdown 并保存；电脑同时改同一文件再保存 | 前者成功，后者提示冲突；CRLF 不被改乱 |
| M11 | 电脑界面打开 Markdown/HTML 预览；切换浅色和深色 | 预览正常，主题生效 |
| M12 | 关窗、点托盘、再次启动 exe、开启自启后重启 | 关窗后会话仍在；只有一个实例；自启生效 |
| M13 | 有会话时点托盘“退出宿主机” | 先弹确认；退出后无 `rd-host*`、`claude` 残留进程 |
| M14 | Windows Terminal 里运行 `rd-host-tui`（先退出界面版） | 中文、按键、鼠标、缩放正常 |
| M15 | 用系统自带 `powershell`（5.1）运行 `install.ps1`，再 `-Uninstall` | 不报解析错误，中文可读 |

每项截图，文件名用编号。

## 5. 给 AI 代理的约束（在 Windows 上用 Claude Code 执行时）

| 约束 |
|---|
| 按 §3 顺序执行；M 项需要人点的，停下来等用户确认，不代填结果 |
| 失败先找根因；不跳过、不注释测试 |
| 不提交、不推送，不改 `main` |
| `RD_SERVER`、`RD_PIN`、真实用户名和路径不写进仓库文件 |
| 不接管、不结束用户已有的 `claude` 进程；只操作自己启动的 |
| 改了代码，在 §6 记录文件和原因 |

## 6. 结果回填

环境：Windows 版本 ________；真机或虚拟机 ________；日期 ________

| 项 | 结果（通过 / 失败 / 未做） | 现象与报错 |
|---|---|---|
| 三条 `cargo test` | | |
| `package-windows.ps1` | | |
| `verify-windows.ps1` | | |
| M1 | | |
| M2 | | |
| M3 | | |
| M4 | | |
| M5 | | |
| M6 | | |
| M7 | | |
| M8 | | |
| M9 | | |
| M10 | | |
| M11 | | |
| M12 | | |
| M13 | | |
| M14 | | |
| M15 | | |

带回 Mac：本页、`verify-log.txt`、截图。失败项另附完整命令和报错。
