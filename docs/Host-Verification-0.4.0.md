# 宿主机验收方案（0.4.0）

目标：在 Windows 和 Ubuntu 真机上完成打包、自动检查和人工验收，结果填回 §5。两个平台互不依赖。

0.4.0 没有改宿主机运行代码，本轮验的是现有宿主机功能和 0.4.0 安装包。

## 1. 取代码（两个平台相同）

```bash
git clone https://github.com/imleoo/rustdev.git && cd rustdev
git log --oneline -1    # 记下提交号，填到 §5
```

打包需要两个值，取自 Mac 上 `server.yaml` 的 `server.domain` 和 `server.pin`。**只设环境变量，不写进任何文件**。

## 2. Windows

2026-12-11 已在 Windows 11 跑通会话测试和 `rd-spawn`（[Windows-Dev](Windows-Dev) §5）。

### 2.1 环境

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

### 2.2 自动检查与打包

在仓库根目录，用 `pwsh` 执行。两个值取自 Mac 上 `server.yaml` 的 `server.domain` 和 `server.pin`，**只设环境变量，不写进任何文件**。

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

### 2.3 人工验收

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

## 3. Ubuntu

### 3.1 验哪台

| 机器 | 做哪些 |
|---|---|
| Ubuntu 24.04+ x86_64 桌面 | §3.2、§3.3、§3.4 |
| Ubuntu 24.04 aarch64（RK3588）带桌面 | 同上 |
| RK3588 或服务器，无桌面 | §3.2、§3.3、§3.5 |

低于 24.04 不验：安装包要求 libc6 ≥ 2.39。虚拟机可以，在 §5 注明。

### 3.2 打包（在目标机上原生构建）

```bash
sudo apt update
sudo apt install -y build-essential pkg-config ca-certificates curl git file less \
  dpkg-dev desktop-file-utils python3 libgtk-3-dev libwebkit2gtk-4.1-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libfontconfig1-dev libfreetype6-dev
curl -sSf https://sh.rustup.rs | sh    # 已装 rustup 则跳过
. ~/.cargo/env

export RD_SERVER='wss://<域名>/rustdev/ws'
export RD_PIN='<64 位十六进制指纹>'
./scripts/package-linux-deb.sh
```

不想在本机编译（仅 x86_64）：在装了 `gh` 的机器上用 CI 打包，服务器地址来自仓库 Secrets。

```bash
gh workflow run linux.yml --ref main
gh run list --workflow linux.yml --limit 1          # 取运行号，等它成功
gh run download <运行号> -n linux-release-assets -D dl
(cd dl && sha256sum -c *.SHA256SUMS && cat BUILD-COMMIT)
mkdir -p dist/x86_64-linux
tar -xzf dl/RustDev-Host-linux-x86_64.tar.gz -C dist/x86_64-linux
cp dl/rustdev-host_*.deb dist/x86_64-linux/
```

### 3.3 自动检查

先装 deb 再跑脚本，否则托盘库等依赖项会判失败。CI 打包时去掉 `--tests` 即可不装 Rust。

```bash
sudo apt install ./dist/$(uname -m)-linux/rustdev-host_*.deb
dpkg -s rustdev-host | grep Version                  # 应为 0.4.0-1
./scripts/verify-linux.sh --tests 2>&1 | tee verify-log.txt
```

通过标准：末行 `RESULT: PASS`。无桌面时 X11 项显示 `[SKIP]` 属正常。

再装一个 AI CLI 并登录（`claude --version` 能输出）。

### 3.4 桌面人工验收

菜单里启动“RustDev 宿主机”（`rd-host-ui`）。分别记录会话类型 `echo $XDG_SESSION_TYPE`；有条件时 Xorg 和 Wayland 各做一遍 L1、L6。

| # | 操作 | 通过标准 |
|---|---|---|
| L1 | 菜单启动 | 中文无方块；托盘图标出现，菜单首项显示连接状态 |
| L2 | 手机用 8 位设备码添加并连接 | 电脑弹确认框；点允许后连上 |
| L3 | 手机新建 `shell`，执行 `echo 你好`、`ls -la`；用中文输入法在电脑端输入 | 输出与输入正确 |
| L4 | 手机横竖屏切换；断网 1 分钟再连 | 列宽正确；屏幕和历史还原 |
| L5 | 运行 `claude`，发超过 30 秒的任务，手机切后台 | 完成后收到“会话在等你” |
| L6 | 打开 Markdown/HTML 预览；切换浅色和深色 | 预览正常；无法预览时有可读提示而非空白 |
| L7 | 手机项目浏览：`.git/`、`..` 逃逸、指向项目外的软链接 | 全部拒绝或不进入 |
| L8 | 手机改 Markdown 并保存；电脑同时改同一文件再保存 | 前者成功，后者提示冲突 |
| L9 | 电脑端 Git 暂存、提交、推送（用测试仓库） | 结果正确，失败时显示 git 原始输出 |
| L10 | **新开一个专供测试的** `claude` 终端，手机接管 | 原进程结束，历史完整；宿主机自己的会话不出现在列表里 |
| L11 | 关窗、点托盘、再次启动、开启自启后重启 | 关窗后会话仍在；只有一个实例；自启生效 |
| L12 | 有会话时从托盘退出 | 先确认；`pgrep -af 'rd-host\|claude'` 无本次测试的残留 |
| L13 | `sudo apt remove rustdev-host` | 程序移除；`~/.config/rustdev` 保留 |

装了 `agy` 时加验 L14：生成状态栏桥接后 `settings.json` 更新，关闭后还原。

### 3.5 无桌面人工验收

同一密钥同一时刻只能有一个宿主机程序连 server。已确认的手机按密钥保存，TUI 确认过，服务直接沿用，**不需要 `--auto-confirm`**。

| # | 操作 | 通过标准 |
|---|---|---|
| H1 | SSH 里运行 `rd-host-tui --server "$RD_SERVER" --pin "$RD_PIN"`，手机添加并连接，在 TUI 里允许 | 连上；中文、按键、缩放正常 |
| H2 | 手机新建会话执行 `echo 你好`；TUI 里同时操作 | 两端内容一致 |
| H3 | 退出 TUI，按 [Host-Setup](Host-Setup) §4.1 配服务，`ExecStart` 改为 `/usr/bin/rd-host`，`--key` 用 `%h/.config/rustdev/host.key` | 手机直接连上，不再要求确认 |
| H4 | `sudo loginctl enable-linger "$USER"`，重启机器，不登录 | 手机能连 |
| H5 | 手机新建 `claude` 会话 | 找得到 `claude`（服务的 `PATH` 正确）；完成后手机收到提醒 |
| H6 | `rd-host run shell`，按 `Ctrl-]` 再按 `d`；`rd-host ls`、`rd-host attach <id>` | 分离后会话仍在，能挂回 |
| H7 | `systemctl --user restart rustdev-host` | 手机能重连 |

## 4. 给 AI 代理的约束（用 Claude Code 执行时）

| 约束 |
|---|
| 按本页顺序执行；M/L/H 项需要人操作的，停下来等用户确认，不代填结果 |
| 失败先找根因；不跳过、不注释测试 |
| 不提交、不推送，不改 `main` |
| `RD_SERVER`、`RD_PIN`、真实用户名和路径不写进仓库文件 |
| 不接管、不结束用户已有的 `claude` 进程；只操作自己启动的 |
| `sudo`、重启机器、卸载前先问用户 |
| 改了代码，在 §5 记录文件和原因 |

## 5. 结果回填

结果填：通过 / 失败 / 未做。失败项另附完整命令和报错。带回：本页、`verify-log.txt`、截图（文件名用编号）。

### 5.1 Windows

环境：Windows 版本 ________；真机或虚拟机 ________；提交号 ________；日期 ________

| 项 | 结果 | 现象与报错 |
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

### 5.2 Ubuntu

环境：版本与架构 ________；会话类型 ________；真机或虚拟机 ________；提交号 ________；日期 ________

| 项 | 结果 | 现象与报错 |
|---|---|---|
| 打包 | | |
| `verify-linux.sh --tests` | | |
| L1 | | |
| L2 | | |
| L3 | | |
| L4 | | |
| L5 | | |
| L6 | | |
| L7 | | |
| L8 | | |
| L9 | | |
| L10 | | |
| L11 | | |
| L12 | | |
| L13 | | |
| L14 | | |
| H1 | | |
| H2 | | |
| H3 | | |
| H4 | | |
| H5 | | |
| H6 | | |
| H7 | | |
