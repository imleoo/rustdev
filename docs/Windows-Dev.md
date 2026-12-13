# Windows 开发指南

在 Windows 机器上编译、运行、验证 `rd-host` 与 `rd-host-ui`。设计与风险见 [Windows 宿主机](Windows-Host)；本页只讲怎么动手。

当前状态：第一阶段代码已就绪（Mac 上 `cargo check --target x86_64-pc-windows-msvc` 通过），**从未在 Windows 上运行过**。你是第一个跑的人，预期会遇到问题，遇到后按 §6 记录。

## 1. 环境准备

| 项 | 要求 | 说明 |
|---|---|---|
| 系统 | Windows 10 1809+ 或 Windows 11 | ConPTY 从 1809 起可用 |
| Git | 任意较新版本 | 克隆仓库 |
| Rust | 通过 rustup 安装，目标 `x86_64-pc-windows-msvc` | 仓库里的 `rust-toolchain.toml` 固定了 1.95，进目录后 rustup 会自动下载 |
| 编译器 | Visual Studio 2022 Build Tools，勾选“使用 C++ 的桌面开发”（含 MSVC 与 Windows SDK） | `ring` 的 C 代码、链接器都要它；不需要 NASM 和 Perl（来自 crates.io 的 `ring` 自带预生成汇编） |
| PowerShell 7（可选） | `winget install Microsoft.PowerShell` | 装了则 `powershell` 工具优先用 `pwsh`；没装则用系统自带的 `powershell.exe` |
| `claude`、`codex`、`codebuddy`、`agy`（验收用） | 按各自官方方式安装 | 验收 #4 需要至少一个；找得到的才出现在工具列表里。`agy`（Antigravity CLI）装在 `%LOCALAPPDATA%\agy\bin`，刚装完 PATH 未生效时宿主机也能兜底识别 |

自检（PowerShell 里）：

```powershell
git --version
rustup show          # 应显示 stable-x86_64-pc-windows-msvc 与 1.95
cargo --version
where.exe link       # 在“x64 Native Tools Command Prompt”里应能找到 MSVC 的 link.exe
```

## 2. 获取与构建

```powershell
git clone https://github.com/imleoo/rustdev.git
cd rustdev
cargo build --release -p rd-host -p rd-host-ui
```

产物在 `target\release\`：`rd-host.exe`（命令行）、`rd-host-ui.exe`（界面）、`rd-spawn.exe`（把本地终端程序放进宿主机会话，见 §4.4）。

构建“预配置版”界面（默认服务器地址与指纹烙进程序，拿到新机器免手填）：构建时设 `RD_SERVER` / `RD_PIN` 环境变量（值只进二进制，不进仓库）。

| 注意 | 原因 |
|---|---|
| **只构建 `-p rd-host -p rd-host-ui`**，不要 `--workspace` | `rd-server` 用了 Unix 专用的文件权限接口，Windows 上编译不了；它只部署在 Linux VPS 上，不需要 |
| `rd-app-bridge`、`rd-cli`、Flutter 应用不在 Windows 范围内 | 手机端在 Android 上 |
| 第一次编译要几分钟 | 下载并编译 egui、tokio、ring 等 |

## 3. 测试

```powershell
cargo test -p rd-host -p rd-host-ui
```

| 预期 | 说明 |
|---|---|
| 单元测试应能编译并运行 | 包含 PATHEXT 查找、`.cmd` 包装、Windows 路径规则（这些规则在 Mac 上已通过） |
| 集成测试（`tests\*.rs`）在 Windows 上整体跳过 | 它们依赖 `sh` 和 `rd-server`，文件头有 `#![cfg(unix)]`；**Windows 版会话测试还没有，是待补项**（见 §5） |
| `cargo test -p rd-core` 没验证过 | 可能有 Unix 假设，失败就记录，不要改成“跳过”来过关，先确认原因 |

## 4. 运行与验收

需要一个可用的 server 地址和指纹：见 `server.yaml` 里的 `server.domain` 与 `server.pin`（该文件不在仓库里，向运营者要；**不要把真实值写进仓库、Issue 或提交信息**，仓库是公开的）。

### 4.1 命令行

```powershell
.\target\release\rd-host.exe --server wss://<域名>/rustdev/ws --pin <指纹> --key $env:APPDATA\RustDev\host.key --device-name win-dev
```

| 现象 | 含义 |
|---|---|
| 打印 `host public key`、可用工具、项目根目录 | 启动正常；可用工具里应有 `powershell`、`cmd`、`shell`，装了的话还有 `claude`、`codex`、`codebuddy`、`agy`；另打印 `local spawn pipe: \\.\pipe\rustdev-XXXXXXXX`（本地接管入口） |
| 打印 `设备码：1234 5678` | 手机 App 里“添加宿主机”输入这 8 位数字 |
| 日志出现“本机已加入账号” | 加入成功 |

`--key` 的目录要先存在：`mkdir $env:APPDATA\RustDev`。

### 4.2 界面与后台运行

双击或运行 `rd-host-ui.exe`；在“设置”里填服务器地址与指纹，“保存并重启”。配置在 `%APPDATA%\RustDev\`（`host.toml`、`host.key`）。

**后台运行（仅 Windows）**：

| 行为 | 说明 |
|---|---|
| 关闭窗口 | 不退出：窗口隐藏，引擎、全部会话与命名管道继续在后台跑；托盘图标是唯一入口 |
| 托盘图标 | 单击/双击 = 打开界面；菜单「打开界面 / 退出宿主机」；tooltip 显示连接状态 |
| 托盘「退出宿主机」 | 空闲时直接退出；有会话/设备连着时先弹确认 |
| 再次启动 exe | 已有实例在跑（管道可连）→ 请它显示窗口，新进程立即退出（单实例）；引擎没跑则正常开界面 |
| 开机自启 | 设置面板开关，写 `HKCU\...\CurrentVersion\Run`（reg.exe）；启动时自愈——键缺失或路径过期自动重写 |

界面右栏（终端）列出宿主机上**全部**会话（手机创建的也在内），可以新建（选工具，目录用当前项目）、结束，并且**直接在界面里挂接操作**（终端内嵌在右栏，手机可同时挂接同一个会话）。协议里任何客户端都能列出并挂接全部会话，界面新建的会话手机下拉刷新即可接管。

### 4.3 验收清单（阶段 2）

逐项做，结果填进 [运营维度验收](Acceptance) D8 行。

| # | 验收项 | 通过标准 |
|---|---|---|
| 1 | `rd-host.exe` 启动并加入账号 | 打印 8 位设备码，手机输入后日志出现“本机已加入账号” |
| 2 | 手机新建 `powershell` 会话 | `echo 你好`、`Get-ChildItem` 输出正确，中文不乱码 |
| 3 | 缩放与重连 | 手机旋转或缩放后列宽正确；断网重连后屏幕还原 |
| 4 | 会话里运行 `claude` 或 `codex` | 界面能交互；`codex` 若是 `.cmd` 垫片也能启动 |
| 5 | **没有手机挂接时**启动会话 | 不卡住（ConPTY 启动时可能发光标位置查询 `ESC[6n` 等回应，这是最大不确定项） |
| 6 | 路径绕过 | 项目文件浏览里这些都被拒绝：`.env `（末尾空格）、`.git.`、`note.md:secret`、`.env::$DATA`、`CON`、`aux.md`、`..\` 逃逸；指向项目外的目录连接点（`mklink /J`）不被进入 |
| 7 | Markdown 保存与冲突检测 | 改后保存成功；另一处同时改过则提示冲突；CRLF 行尾往返不被改乱 |
| 8 | 界面渲染 | `rd-host-ui.exe` 能显示、中文不是方块；设备码、倒计时正常 |
| 9 | 界面新建会话，手机接管 | 右栏「＋ 新会话」选 `powershell` 创建 → 手机会话列表下拉刷新可见 → 点开即接管；右栏会话旁的 ✕ 能结束手机建的会话 |
| 10 | `rd-spawn` 本地接管 | 终端里 `cd 项目目录 && rd-spawn claude` → 打印“✓ 会话 #N”，关掉终端会话仍在 → 手机下拉刷新即接管 |

### 4.4 rd-spawn：把本地终端程序放进宿主机会话

电脑普通终端里已经在跑的程序**无法**事后附加（Windows ConPTY 不支持对已有进程挂接），可接管的只有“放在宿主机会话里启动”的程序。用法：

```powershell
cd D:\some\project
.\target\release\rd-spawn.exe claude        # 工具名须是宿主机登记过的
```

| 现象 | 说明 |
|---|---|
| `✓ 会话 #N（claude）已在宿主机里启动` | 成功；本终端随即可以关掉，PTY 由宿主机进程守护 |
| `找不到宿主机：管道 … 不存在` | 宿主机没在跑；先启动 rd-host-ui 或 rd-host.exe |
| `创建失败：unknown tool` | 工具没在宿主机工具列表里（看启动横幅的可用工具） |
| `创建失败：too many running sessions` | 运行会话数达到上限（16） |

可选参数：`--cwd DIR`（默认取当前目录）、`--rows/--cols`、`--pipe NAME`（多实例时指定管道）。管道名 = `\\.\pipe\rustdev-` + 配置目录哈希前 8 位；宿主机与 rd-spawn 都按 `RD_HOST_DIR`（或默认 `%APPDATA%\RustDev`）推导，同一台机器多个宿主机实例互不串扰。安全边界：管道仅限本机当前用户连接，请求与手机协议走同一套校验。

## 5. 已知缺口

| 缺口 | 位置 | 做法 |
|---|---|---|
| ~~Windows 版会话测试~~ **已补** | `crates/rd-host/tests/session_windows.rs` | 与 Unix 用例一一对应（`cmd /c`、`powershell -NoProfile`），另加 Windows 特有项：中文不乱码、无人挂接启动不卡住、启动查询不转发；2026-12-11 在真机 Windows 11 全部通过 |
| ~~ConPTY 光标查询~~ **已实现，待真机验收** | `crates/rd-host/src/session.rs` 的 `StartupQuery` | 会话启动时输出流开头的 `ESC[6n` 由宿主机代答 `ESC[1;1R` 并扣下不转发；单元测试与真机测试已过，验收 #5 实际运行 claude/codex 时再最终确认 |
| ~~界面会话入口~~ **已补** | `rd-host-ui` 右栏的会话列表与「新会话」（取代了早先单独的「会话」面板与对话框，逻辑在 `rd-workbench`） | 界面可新建/列出/结束宿主机上的全部会话（含手机创建的），并内嵌终端直接操作；手机下拉刷新即可接管 |
| ~~本地终端程序接管~~ **已补** | `crates/rd-host/src/ipc.rs` + `bin/rd-spawn.rs` | 命名管道（仅限本机当前用户，DACL 收紧），`rd-spawn TOOL` 把程序放进宿主机会话，见 §4.4；已在真机上跑通 |
| 界面的 PATH 补全 | `rd-host-ui` 只在 Unix 上向登录 shell 要 PATH | 已实测 Windows 上继承用户 PATH 能找到 claude/codex/codebuddy，不需要做 |
| ~~关窗即退出~~ **已补** | 托盘 + 关窗隐藏 + 单实例唤醒 + 开机自启 | 关窗后台运行，托盘是唯一入口；见 §4.2。已知限制：引擎停止后关窗，二次启动会开第二个界面 |
| 控制台界面 `rd-host-tui` | `crates/rd-host-tui` | 只做了 Windows 目标的编译检查（`scripts/check-windows.sh`）与 CI 里的 `cargo check`，**没有在真机运行**；需要支持 ANSI 的终端（Windows Terminal）。Linux 的 AI 工具会话接管（`External`）在 Windows 上是空实现 |
| 会话持久化 | 无 | 宿主机重启后会话消失；若需要“宿主机重启后进程还在、可重新接管”，要设计独立守护/复生，阶段 3 |
| 打包与签名 | 无 | zip（含预填的 host.toml 或构建期 RD_SERVER/RD_PIN）与 Authenticode 签名，阶段 3；开机自启已做（设置面板开关 + HKCU Run 键） |
| ~~CI~~ **已加** | `.github/workflows/windows.yml` | `windows-latest` 跑 `cargo test -p rd-host -p rd-host-ui`，另对 `rd-workbench`、`rd-host-tui` 做 `cargo check --all-targets`，push 与 PR 触发 |

## 6. 开发规则与反馈

| 规则 | 原因 |
|---|---|
| 分支开发，不直接改 `main` | 例：`git checkout -b windows-host` |
| 不跳过、不注释失败的测试 | 失败先找根因；确实是平台差异就用 `cfg` 限定并在本页写明原因 |
| 不加 `-ExecutionPolicy Bypass` | 这是替用户关掉一项安全设置，设计上拒绝（[Windows 宿主机](Windows-Host) §5） |
| 仓库里不放域名、IP、指纹、密钥、真实用户名与路径 | 仓库公开；提交前自己扫一遍 `git diff --cached` |
| 路径规则改动要配测试 | `files.rs` 里的 Windows 规则是纯函数，Mac 上也能测，改了就补用例 |

遇到问题记录三样：命令、完整报错、`rustc --version` 与 `systeminfo` 里的系统版本；验收失败的项在 [Windows 宿主机](Windows-Host) §5 的风险表里更新状态。

## 7. Mac 上的编译检查

没有 Windows 机器时：`scripts/check-windows.sh`。它在临时副本里去掉 TLS，对 `x86_64-pc-windows-msvc` 做 `cargo check`，只证明能编译，不证明能运行。
