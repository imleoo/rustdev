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
| `claude`、`codex`（验收用） | 按各自官方方式安装 | 验收 #4 需要至少一个 |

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

产物在 `target\release\`：`rd-host.exe`（命令行）、`rd-host-ui.exe`（界面）。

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
| 打印 `host public key`、可用工具、项目根目录 | 启动正常；可用工具里应有 `powershell`、`cmd`、`shell`，装了的话还有 `claude`、`codex` |
| 打印 `设备码：1234 5678` | 手机 App 里“添加宿主机”输入这 8 位数字 |
| 日志出现“本机已加入账号” | 加入成功 |

`--key` 的目录要先存在：`mkdir $env:APPDATA\RustDev`。

### 4.2 界面

双击或运行 `rd-host-ui.exe`；在“设置”里填服务器地址与指纹，“保存并重启”。配置在 `%APPDATA%\RustDev\`（`host.toml`、`host.key`）。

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

## 5. 已知缺口

| 缺口 | 位置 | 做法 |
|---|---|---|
| ~~Windows 版会话测试~~ **已补** | `crates/rd-host/tests/session_windows.rs` | 与 Unix 用例一一对应（`cmd /c`、`powershell -NoProfile`），另加 Windows 特有项：中文不乱码、无人挂接启动不卡住、启动查询不转发；2026-12-11 在真机 Windows 11 全部通过 |
| ~~ConPTY 光标查询~~ **已实现，待真机验收** | `crates/rd-host/src/session.rs` 的 `StartupQuery` | 会话启动时输出流开头的 `ESC[6n` 由宿主机代答 `ESC[1;1R` 并扣下不转发；单元测试与真机测试已过，验收 #5 实际运行 claude/codex 时再最终确认 |
| 界面的 PATH 补全 | `rd-host-ui` 只在 Unix 上向登录 shell 要 PATH | Windows 上从注册表或环境读取已够用，若找不到 `claude` 再处理 |
| 打包与自启 | 无 | zip、开机自启（任务计划程序或启动文件夹）、代码签名，阶段 3 |
| ~~CI~~ **已加** | `.github/workflows/windows.yml` | `windows-latest` 跑 `cargo test -p rd-host -p rd-host-ui`，push 与 PR 触发 |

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
