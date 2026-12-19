# Windows 宿主机（PowerShell）可行性

结论：**可行**。编译层面只有 3 处挡路，改动很小；真正的不确定性在运行时（ConPTY 行为、`.cmd` 启动、Windows 路径语义）和分发（杀毒软件、签名）。这台 Mac 上无法运行 Windows 程序，**运行时一律未验证**，需要一台 Windows 10 1809+ / 11 的机器。

## 0.1 2026-12-19 对齐更新

按 macOS 基线补齐了 Windows 代码路径（**仍需真机验收**，见 [异地真机验收](Remote-Verification)）：

- 会话：Job Object 整棵树收尾、Ctrl-C 宽限后 `TerminateJobObject`、`pid`/`termination_failure`、ConPTY 输出等待上限、控制台关闭/注销/关机信号。
- 本机通道：跨平台会话协议 + Windows 命名管道服务端/客户端，恢复 `rd-host run/attach/ls`。
- 外部接管：原生 Win32 进程枚举、当前用户过滤、PEB 命令行/cwd、创建时间三态存活、结束前复核；`cmd /c`/`.exe`/`node` 包装链解析与去重；宿主机会话按 Job PID 排除。
- 文件与 Git：Windows 卷号+文件索引 `EntryId`、`ReplaceFileW` 保留属性并重试共享冲突、仅大小写改名、项目扫描跳过系统目录/重解析点与大小写不敏感去重、diff 使用 `NUL`、ssh 可从 Git for Windows 推导。
- 桌面与额度：字体目录读 `%SystemRoot%`、VS Code 打开解析 `code.cmd`、agy 额度桥接改用直接 exe 命令并做规范化匹配、WebView2 缺失/初始化失败显示预览错误提示、TUI 打包进 Windows zip 并支持中文 UI/UTF-8 代码页。
- 打包：Windows zip 增加 `rd-host-tui.exe`、`rd-cli.exe`、`install.ps1` 用户级安装/卸载脚本；Linux 合并为单一 `rustdev-host` deb 并补全托盘/XWayland/字体/portal/git/procps 依赖。

## 0. 进度（2026-12-07）

动手开发、构建、验收的步骤见 [Windows 开发指南](Windows-Dev)。

阶段 1（不需要 Windows 机器的部分）已完成；阶段 2（真机验证）和阶段 3（打包）没做。

| 改动 | 状态 | 证据 |
|---|---|---|
| #1 可执行文件判断 | ✅ | `is_executable` 在 Windows 上看 `PATHEXT` 扩展名；查找规则 `which_in` 平台无关，有测试 |
| #2 工具登记 | ✅ | Windows 登记 `powershell`（优先 `pwsh`，其次 `powershell.exe`）、`cmd`，`shell` 是首选者的别名；不带 `-ExecutionPolicy Bypass`（有测试，变异检查被抓住） |
| #3 `.cmd`、`.bat` 垫片 | ✅ 逻辑与测试 | 解析到 `.cmd` / `.bat` 时用 `cmd.exe /d /c <路径>`；**能不能真的启动要在 Windows 上验证** |
| #4、#5 `policy.rs`、SIGUSR1 | ✅ 不再需要 | 随旧配对方式移除 |
| #6 用户目录 | ✅ | `rd_host::home_dir()`：`HOME`，Windows 上再看 `USERPROFILE`；界面配置目录是 `%APPDATA%\RustDev` |
| #7 git 环境 | ✅ | 生产代码里本来就没有 `/dev/null`，只有测试用，已改成按平台选 `NUL` |
| #8 路径规则 | ✅ | `is_windows_unsafe_name`：末尾点与空格、`:`（备用数据流）、非法字符、设备名；只在 Windows 上生效，Unix 上不误伤；有测试，变异检查被抓住 |
| #9 测试隔离 | ✅ | 依赖 `sh`、符号链接、权限位的测试限定在 Unix；Windows 版要在真机上写 |
| #10 界面 | ⚠️ 部分 | 登录 shell 取 PATH 仅限 Unix；字体候选加了 Windows 的微软雅黑等；发布版隐藏控制台窗口。**界面在 Windows 上的渲染没验证**（eframe 默认 wgpu） |
| #11 打包 | ❌ | zip、开机自启、签名都没做 |

检查方法：`scripts/check-windows.sh`（在临时副本里去掉 TLS，对 `x86_64-pc-windows-msvc` 做 `cargo check`，覆盖 `rd-host`、`rd-host-ui` 的库、可执行文件与单元测试）。当前通过。**这只能说明能编译，不说明能运行。**

仍然没有：任何 Windows 真机上的运行验证。

## 1. 实测证据

在 macOS 上对 `x86_64-pc-windows-msvc` 做 `cargo check`（在临时副本里去掉 TLS 特性，原因见表末）：

| 检查 | 结果 |
|---|---|
| `rd-core` | 通过。`noise.rs` 的密钥写入已有 `cfg(unix)` / `cfg(not(unix))` 两个分支 |
| `rd-host` 库 | 2 处失败共 4 条错误：`config.rs:51` `PermissionsExt`、`policy.rs:119` `OpenOptionsExt::mode(0o600)` |
| `rd-host` 可执行文件 | 1 处失败：`main.rs:236` `tokio::signal::unix`（SIGUSR1 重开配对窗口） |
| 2026-12-07 之后 | 旧配对方式整体移除：`policy.rs`（上面的第二处失败）与 SIGUSR1（第三处失败）都已不存在，现在只剩 `config.rs` 的 `is_executable` 一处挡路 |
| 三处打补丁后 | `rd-host` 在 Windows 目标上整体通过 |
| 现状（2026-12-07，旧配对方式移除后） | 挡路的只剩 `config.rs` 一处，现已修复；`scripts/check-windows.sh` 通过 |
| 带 TLS 的完整构建 | 在 macOS 上**失败**：`ring` 的 C 代码需要 Windows 的 C 头文件（`assert.h not found`）。这是工具链问题，不是代码问题；在 Windows 本机用 MSVC 构建不会遇到 |

没覆盖：去掉 TLS 后 `rd-core` 的 wss 代码没参与检查；`rd-host-ui`、`rd-cli` 没检查。

已有的有利条件：

| 部件 | 说明 |
|---|---|
| `portable-pty` | Windows 上走 ConPTY（要求 Windows 10 2018 年 10 月版以上）；按 `PATHEXT` 查找可执行文件 |
| `vt100`、`snow`、`tokio`、`postcard` | 纯 Rust，无平台问题 |
| `rustls` + `ring` | Windows 是受支持目标 |
| 手机 App | 不用改：工具列表来自宿主机的 `ListTools`，新增 `powershell` 会自动出现在“新建会话”里 |

## 2. 改动清单

大小：S 几行，M 一个模块加测试，L 需要真机反复调。

| # | 文件 | 问题 | 做法 | 大小 |
|---|---|---|---|---|
| 1 | `rd-host/src/config.rs` `is_executable` | 用了 Unix 权限位 | Windows 上只判断是普通文件且扩展名在 `PATHEXT` 内 | S |
| 2 | `config.rs` `builtin()` | 工具来自 `$SHELL`，回落 `/bin/sh` | Windows 登记 `powershell`：优先 `pwsh.exe`（PowerShell 7），否则 `C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe`，参数 `-NoLogo`；再登记 `cmd`（`%ComSpec%`）。`shell` 在 Windows 上指向 `powershell` | M |
| 3 | `config.rs` | npm 装的 `codex` 是 `codex.cmd` 垫片，ConPTY 以可执行文件方式启动不了 `.cmd` | 解析到 `.cmd` / `.bat` 时改为 `cmd.exe /d /c <路径>`；原生安装的 `claude.exe` 不受影响 | M，需真机 |
| 4 | ~~`policy.rs:119`~~ | 已随旧配对方式移除（`policy.rs` 已不存在） | 无需处理 | — |
| 5 | ~~`main.rs:236`~~ | 已随旧配对方式移除（SIGUSR1 与 `--pair` 都已不存在） | 无需处理 | — |
| 6 | `main.rs`、`handler.rs:329`、`rd-host-ui/settings.rs` | 用 `HOME` | Windows 用 `USERPROFILE`；界面配置目录用 `%APPDATA%\RustDev` | S |
| 7 | `git.rs:132` | `GIT_CONFIG_GLOBAL=/dev/null` | Windows 用 `NUL`；同时复查别的加固项（`GIT_CONFIG_SYSTEM`、`safe.directory`）在 Windows 上是否等效 | S–M |
| 8 | `files.rs` 路径规则 | Windows 路径语义不同，见 §4 | 新增跨平台的纯函数规则，并在 macOS 上就能跑测试 | M |
| 9 | 测试 | 大量 `symlink`、`mode`、`/bin/sh`、工具名 `sh` | `#[cfg(unix)]` 隔离，补 Windows 对应用例（`powershell` 跑 `echo`） | M |
| 10 | `rd-host-ui` | `env_path`（向登录 shell 要 PATH）在 Windows 不需要；字体候选没有 Windows | 该模块加 `cfg(unix)`；字体加 `C:\Windows\Fonts\msyh.ttc`；release 加 `windows_subsystem = "windows"` 隐藏控制台 | M |
| 11 | 打包 | 没有 Windows 产物 | 先出 zip（`rd-host.exe`、`rd-host-ui.exe`）；安装包、开机自启（启动文件夹或计划任务）、Authenticode 签名放后面 | M |

## 3. PowerShell 工具定义

| 项 | 取值 |
|---|---|
| 名称 | `powershell`（`shell` 在 Windows 上是它的别名） |
| 程序 | `pwsh.exe`（在 PATH 里）→ 否则 `powershell.exe`（Windows 自带 5.1） |
| 参数 | `-NoLogo`；**不加** `-ExecutionPolicy Bypass`（见 §5） |
| 环境 | 沿用现有的 `TERM`、`COLORTERM`；ConPTY 不依赖它们，无害 |
| 工作目录 | 项目目录；没指定用 `USERPROFILE` |
| `claude` / `codex` | 按 `PATHEXT` 查找；`.cmd` 垫片走 `cmd.exe /d /c`（改动 #3） |

## 4. Windows 路径语义：新增的安全测试

现有的 `safe_join` 在规范化之后会再查一遍敏感名称，这个设计在 Windows 上仍然成立（规范化会还原真实长文件名，短名 `GIT~1` 也会被还原）。但 `is_sensitive` 的字符串比较需要补这些 Windows 特有的绕过：

| 绕过方式 | 例 | 处理 |
|---|---|---|
| 末尾的点或空格会被系统吞掉 | `.env `、`.git.` | 比较前去掉末尾的点和空格 |
| NTFS 备用数据流 | `note.md:secret`、`.env::$DATA` | 名称里含 `:` 一律拒绝 |
| 设备保留名 | `CON`、`NUL`、`COM1`、`aux.md` | 拒绝 |
| 大小写不敏感 | `.ENV`、`.Git` | 现有逻辑已小写比较，补测试 |
| 反斜杠与盘符 | `a\..\b`、`C:\x`、`\\server\share` | Windows 的 `Path` 已把 `\` 当分隔符，`..` 与前缀会走现有的拒绝分支，补测试确认 |
| 目录连接点（junction） | 指向项目外 | 打开目录时 `canonicalize` 后检查，路径解析仍拒绝越出项目，需真机测 |

这些规则写成平台无关的纯函数，在 macOS 上就能跑单元测试；Windows 真机只做集成验证。

## 5. 风险与未知

| 风险 | 影响 | 状态 |
|---|---|---|
| ConPTY 的输出与 Unix PTY 不同：它会重绘屏幕，启动时可能发光标位置查询（`ESC[6n`）等待回应 | 没有手机挂接时，会话可能卡在启动；全屏程序（claude 的界面）还原是否正确 | ❌ 未验证，最大的技术不确定性 |
| `.cmd` 垫片无法直接作为可执行文件启动 | `codex` 开不起来 | 方案见 #3，❌ 未验证 |
| PowerShell 默认执行策略（Windows 客户端为 Restricted）会拦截 `.ps1` 垫片 | 个别以 `.ps1` 安装的工具跑不起来 | 不默认绕过：这是在替用户关掉一项安全设置。需要时让用户自己执行 `Set-ExecutionPolicy RemoteSigned -Scope CurrentUser` |
| 杀毒软件和 SmartScreen：一个无签名、会开远程 shell 的程序很像远控木马 | 被拦截或隔离，用户第一印象差 | 需要代码签名证书；这是运营成本，先在测试机上加白名单 |
| 密钥 `host.key` 没有 `0600` | 同一台电脑上的其他用户理论上可读 | 放在 `%APPDATA%\RustDev`（默认只有本用户和管理员可读）；加固可调用 `icacls` 去掉继承，列为后续 |
| 换行符 CRLF | Markdown 编辑后行尾可能混用 | 手机端按原文往返，实测确认 |
| 文件被其他程序占用 | 保存 Markdown 时改名失败 | 错误会如实返回，可接受 |
| 长路径、非 ASCII 用户名 | 个别路径失败 | 真机测 |

## 6. 构建与验证

| 方式 | 说明 |
|---|---|
| 推荐：在 Windows 本机构建 | 装 Rust（rustup）和 Visual Studio Build Tools，`cargo build --release -p rd-host -p rd-host-ui`；`ring` 不会遇到头文件问题 |
| 在 Mac 上交叉构建 | `x86_64-pc-windows-gnu` 目标加 `mingw-w64`（需要 `brew install mingw-w64`，未装）；或用 `cargo-xwin`（会下载微软的 SDK，需要接受其许可，不替用户做）。产物仍然必须拿到 Windows 上才能验证 |
| 没有 CI | 仓库没有 CI 配置；可以后续加 GitHub Actions 的 `windows-latest` 跑测试 |

## 7. 分阶段与验收

| 阶段 | 内容 | 在这台 Mac 上能验证到什么 |
|---|---|---|
| 1 | 改动 #1 #2 #4 #5 #6 #7 #8 #9：能编译、工具登记逻辑与路径规则有测试 | `cargo check --target x86_64-pc-windows-msvc`（去 TLS）通过；路径规则、工具解析的单元测试通过；macOS 与 Linux 行为不变，全部既有测试仍通过 |
| 2 | Windows 机器上真机验证：启动、设备码、`powershell` 会话、`claude`、缩放、中文、断线重连、Markdown 保存、恶意路径 | 无，需要 Windows 机器 |
| 3 | 界面（#10）与打包（#11） | 同上 |

阶段 2 的通过条件：

| # | 验收项 |
|---|---|
| 1 | `rd-host.exe` 启动，打印 8 位数字设备码，手机输入后加入账号 |
| 2 | 手机新建 `powershell` 会话，执行 `echo 你好`、`Get-ChildItem`，输出正确，中文不乱码 |
| 3 | 手机缩放终端后列宽正确；断开重连后屏幕还原 |
| 4 | 在会话里运行 `claude` 或 `codex`，界面可交互 |
| 5 | 没有手机挂接时启动会话不会卡住（对应 ConPTY 光标查询风险） |
| 6 | §4 里的每一种绕过方式都被拒绝 |
| 7 | Markdown 保存、冲突检测正常 |
