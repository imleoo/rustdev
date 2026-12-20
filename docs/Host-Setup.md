# 宿主机部署（rd-host）

> 2026-12-19：Linux/Windows 已按 macOS 基线补齐代码路径与打包脚本（Linux 单一 `rustdev-host` deb；Windows zip 含 GUI/TUI/CLI 与 `install.ps1`），真机验收步骤见 [异地真机验收](Remote-Verification)。未在真机验证前，相关状态仍视为待验收。

rd-host 常驻在跑 CLI 工具的机器上（macOS 或 Ubuntu），**只出站**连接 server，不监听任何端口。

## 0. 获取二进制

| 目标 | 产物 | 构建 |
|---|---|---|
| Ubuntu 24.04 aarch64（RK3588） | `dist/aarch64-linux/rd-host`、`rd-cli`、`rd-host-tui`（控制台界面，见 §3.3） | `./scripts/build-linux-arm64.sh`（需要 Docker；在 Ubuntu 24.04 arm64 容器里编译，glibc 与目标机匹配，只依赖 libc、libm、libgcc） |
| macOS aarch64 | `dist/aarch64-darwin/`：`rd-host`、`rd-cli`、`rd-host-ui`、`RustDev Host.app`、`RustDev-Host-macos-arm64.zip` | `./scripts/package-macos-app.sh`（编译并打包，见 §3.1）；只要命令行程序：`PATH=$HOME/.cargo/bin:$PATH cargo build --release -p rd-host -p rd-cli` |
| VPS x86_64（server） | `dist/x86_64-linux/rd-server` | `./scripts/build-server-vps.sh`（Docker 里 amd64 构建，glibc 与 VPS 一致；**不要在 VPS 上编译**）。部署见 [VPS 部署](Deployment) §9 |

`dist/` 不进 git。每个目录下有 `SHA256SUMS`，拷贝到目标机后用 `shasum -a 256 -c SHA256SUMS`（Linux 上是 `sha256sum -c`）核对。

把 `rd-host` 拷到目标机（例如 `scp dist/aarch64-linux/rd-host <机器>:~/.local/bin/`）后即可按 §4 配成服务。

## 1. 参数

| 参数 | 含义 | 默认 |
|---|---|---|
| `--server URL` | server 地址，如 `wss://<域名>/rustdev/ws`（必填） | — |
| `--key FILE` | 本机密钥；不存在则生成（权限 0600）。换了密钥就是换了一台新宿主机 | Linux/macOS `~/.config/rustdev/host.key`（认 `XDG_CONFIG_HOME`），Windows `%APPDATA%\RustDev\host.key`；与工作目录无关。旧版默认的 `./host.key` 在默认位置还没有密钥时会自动复制过去 |
| `--pin HEX` | 钉扎 server 公钥，不匹配即拒绝连接 | 不钉扎（**建议总是设置**） |
| `--project DIR` | 宿主机显式打开的项目目录（桌面/TUI 左侧栏），可重复；不要求是 git 仓库 | 无 |
| `--root DIR` | 手机端可自动发现 Git 项目的根目录（扫描其中的 git 仓库，深度 3），可重复 | 用户家目录（`$HOME`） |
| `--no-root` | 关闭家目录/`--root` 的自动发现，只暴露 `--project` 显式打开的项目；不能与 `--root` 同用 | 关 |
| `--tools FILE` | 工具注册表（toml），叠加或覆盖内置工具 | 内置 `shell`，以及 PATH 里能找到的 `claude`、`codex` |
| `--device-name NAME` | 加入账号时显示在手机上的名称 | 主机名 |

宿主机只放行 server 声明“与本机同一账号”的设备；本机还没加入账号时，连上 server 后自动申请设备码并打印（§3）。没有别的放行方式。

已移除的参数：`--pair`、`--allow`、`--allow-any`、`--devices` 现在会报错并说明原因（旧的公钥配对方式已于 2026-12-07 移除）；`--trust-accounts` 仍被接受，只提示可以去掉，因为它已是默认行为。

打印的信息：`host public key`、可用工具、已打开的项目目录（`--project`）与手机端自动发现根目录（`--root`）。手机端看到的是两者的并集，不受宿主机左侧栏打开项目限制。

子命令：

| 命令 | 作用 |
|---|---|
| `rd-host login --server URL [--key FILE] [--pin HEX] [--name NAME]` | 手工加入账号：申请设备码并等待认领。**只在服务没运行时用**，否则会和服务互相顶掉（同一密钥只保留一条 server 连接） |

协议版本：当前宿主机接受客户端协议 4–6，当前客户端使用协议 6。升级时先升级宿主机，再升级客户端；旧客户端能握手不等于能使用新版功能。版本不支持时会收到协议范围提示，见 [设计与协议](Design) §4.7。

## 2. 工具注册表

只能启动登记过的程序，客户端不能提交任意命令行。

```toml
# tools.toml
[tools.claude]
program = "claude"

[tools.codex]
program = "codex"
args = []
env = { SOME_VAR = "value" }

[tools.agy]            # codebuddy、agy 等：填它们在本机的命令名
program = "agy"
```

工具名限 `[A-Za-z0-9_-]`，1–64 字符。同名条目整体覆盖内置项。

Windows 上的内置项（**未经真机验证**，见 [Windows 宿主机](Windows-Host)）：

| 名称 | 启动的程序 |
|---|---|
| `powershell` | 优先 `pwsh`，其次 `powershell.exe`，参数 `-NoLogo`，不带 `-ExecutionPolicy Bypass` |
| `cmd` | `%ComSpec%` |
| `shell` | 上面两者中首选的那个 |
| `claude`、`codex` | 按 `PATH` 与 `PATHEXT` 找到的完整路径；`.cmd`、`.bat` 垫片经 `cmd.exe /d /c` 启动 |

Windows 上界面的配置目录是 `%APPDATA%\RustDev`；"家目录"取 `HOME`，没有则取 `USERPROFILE`。

## 3. 加入账号（推荐）

### 3.1 桌面界面 `rd-host-ui`（有显示器的机器）

| 步骤 | 操作 |
|---|---|
| 1 | macOS：双击 `RustDev Host.app`（拖进“应用程序”即可）；其他系统运行 `rd-host-ui`。窗口打开后自动启动宿主机（可在设置里关掉自动启动） |
| 2 | 窗口里显示大号的 8 位数字设备码和倒计时，过期自动换新；也可点“换一个新码”或“复制” |
| 3 | 在已登录的 App 里“添加宿主机”输入这 8 位数字；窗口变成“已加入账号 xxx”，可点“退出账号” |

窗口按 VS Code 的方式布局，顶栏显示当前项目名、连接状态和设备码（未加入账号时），“宿主机”按钮打开状态与设置窗口（已连接的设备、最近活动；设备名、手机端自动发现根目录、服务器地址和指纹，“保存并重启”后生效；桌面左侧栏项目单独在左侧栏打开/切换/关闭）。

| 栏 | 内容 |
|---|---|
| 最左：图标栏 | 资源管理器、源代码管理两个图标，源代码管理带改动数角标（窄窗口里侧栏单独占满窗口时没有图标栏，改为侧栏顶部的文字切换） |
| 左：资源管理器 / 源代码管理 | 标题行（右边刷新）、**已打开项目列表**（顶部 ＋ 打开目录…、点击切换项目、悬停 ✕ 关闭项目；未保存项目带圆点；打开/关闭立即同步给宿主机，手机端还额外看到自动发现根目录下的 Git 项目）。**资源管理器**：整行可点的文件树，文件夹有折叠箭头与缩进线，文件带 M/A/U/D 状态字母并按状态着色，含改动的文件夹有圆点。**源代码管理**：最上面是提交说明框与“提交 / 推送…”两个按钮，下面是可折叠的“暂存的更改”“更改”两组；每行是文件名、灰色的所在目录、状态字母，鼠标移上去出现 ＋ / － 按钮，分组标题上有“全部暂存 / 全部取消暂存” |
| 中：查看 | 标签页（激活的有顶部蓝线，未保存的显示圆点，关闭按钮悬停时出现）、面包屑（右边是编辑 / 保存 / 退出编辑）、打开的文件（带行号，超过 1 MB 只显示前面一部分，**不能编辑**）与 diff（加/减行着色）；**语法高亮**覆盖 Rust、Python、Java、Go、JavaScript/TypeScript、Dart、Kotlin、Swift、C/C++、Shell、TOML/YAML/JSON、Markdown、HTML/CSS、SQL、Dockerfile、Makefile 等一百多种（diff 里的代码行同样着色），在后台计算，算完前先显示纯文本；只处理前 6000 行，超过 2000 字节的行不着色；桌面界面随深浅主题用真彩色，控制台界面用 16 色（8 色终端也能用）；点“源代码管理”里的文件看 diff，未跟踪的文件看内容；文件被改动（例如 AI 正在写）后 1 秒内自动刷新 |
| 右：终端 | 选 AI 工具（claude、codex、agy、codebuddy，PATH 里有哪个登记哪个，最后是 shell）→ 在当前项目里“新会话”；会话列表显示是否在运行和手机挂接数。**“本机其他终端里的 AI 工具”**列出已经在别的终端里跑着的 claude、codex、codebuddy、agy（不含宿主机自己会话里的）：codebuddy 与 claude 能确认对应的会话，codex 按目录和启动时间推测，agy 没有可靠映射只列出；点“接管…”会先说明风险（原进程正在工作、状态未知、会话是推测的），确认后结束那个终端里的进程，在这里用 `resume` 继续同一个对话（只延续对话，不延续屏幕和进行中的工具调用；原来的启动参数不会带过来）。命令行 `rd-host external` 可以打印同样的列表。**会话在宿主机里，手机 App 的会话列表里同样能看到，两端挂接同一个会话、同时输入** |

**修改、提交、推送**（桌面与控制台界面都有；手机端**没有**这些写操作，手机上除保存 Markdown 外仍是只读）：

| 操作 | 规则 |
|---|---|
| 编辑 | 查看栏点“编辑”（控制台按 `e`），Ctrl/Cmd+S（控制台 Ctrl-S）保存。只有完整读入的 UTF-8 文本文件能编辑，二进制、超过 1 MB、非 UTF-8、`.env`/密钥等敏感文件不能；**编辑时同样有语法高亮**：每次改动后停手约 150 毫秒在后台重新高亮；重算前，没变的行、以及被改那一行里改动点前后的颜色继续保留，所以打字时不会闪成纯文本。缓冲超过 300 KB（桌面）或 6000 行时不再着色，按纯文本显示。保存是原子替换，保留文件权限与 CRLF 换行。编辑期间文件在磁盘上被别处改了（例如 AI 正在写），界面提醒，保存时报冲突：可“覆盖”或“放弃我的修改并重新载入”，不会静默覆盖。有未保存的修改时，关标签页、切项目、退出都要先确认 |
| 暂存 / 取消暂存 | 每个文件一个 ＋ / － 按钮（控制台空格），也可“全部暂存 / 全部取消暂存”；重命名与删除一并处理；还没有任何提交的仓库也能用 |
| 提交 | 填说明、点“提交”（控制台 `c`）；只提交已暂存的内容；作者沿用本机 git 配置（没配会显示 git 的报错）；**仓库里的 pre-commit 等钩子照常执行**，不加 `--no-verify`，钩子失败时它的输出原样显示 |
| 推送 | 点“推送…”（控制台 `P`）先弹出确认：分支 → 远端/远端分支、远端地址（已去掉内嵌口令）、将推送的提交列表；确认后才推送。**从不强制推送**（非快进会被 git 拒绝并显示原因）；推送的是确认时显示的那个分支，中途切了分支会拒绝；没有上游时推送会同时建立；detached HEAD、没有远端、没有要推送的提交都会给出明确提示 |
| 认证 | 只用本机已有的 SSH 密钥和凭据助手；不会弹出需要键盘输入的用户名口令或 ssh 口令提示（`GIT_TERMINAL_PROMPT=0`，ssh 用 `BatchMode`；已配置 `core.sshCommand` 或 `GIT_SSH_COMMAND` 则不改）。认证失败时看 git 的报错，先在终端里把免密推送配好 |
| 风险 | 提交和暂存会执行仓库配置的钩子与过滤器，所以只对你信任的仓库使用；这些操作只在本机界面里，不经过手机协议 |

**底部状态栏**（连着服务器是蓝色，其他状态是灰色）：左边是分支、改动数、正在跑的 Git 操作；右边是当前文件的语言、编码、换行符（LF / CRLF）、行数，编辑时显示“编辑中 / ● 未保存”。

窗口形态自适应（规则与 §3.3 控制台界面共用）：

| 窗口宽度 | 显示 |
|---|---|
| ≥ 1100 | 文件 \| 查看 \| 终端，三栏，栏之间的分隔线可拖动；左栏最宽不超过窗口的 35%（最多 560 点），右栏不超过 55%，保证中间始终有地方看文件 |
| 720 – 1100 | 相邻两栏（焦点在“文件”时是 文件 \| 查看，否则是 查看 \| 终端），顶栏出现栏切换条 |
| < 720 | 一次一栏，用顶栏的切换条换栏；最小窗口 320 × 360 |

终端栏收起时不会再改动会话的尺寸；显示时按栏大小调整。以本机窗口为准：窗口大小变化、手机连上或离开时，本机自动把会话适配回窗口大小，不必手动拖右栏；手机连着期间自己调整的尺寸（键盘弹出、转屏）普通重绘不会抢回。手机调整后想立刻抢回，用会话右键菜单的「适配本机尺寸」。

| 项 | 说明 |
|---|---|
| 配置位置 | macOS `~/Library/Application Support/RustDev/`，Linux `~/.config/rustdev/`（`RD_HOST_DIR` 可覆盖）：`host.toml`（设置）、`host.key`（身份密钥）；旧版本留下的 `host.devices` 不再被读取，可以删除 |
| 关窗口 | 会停止宿主机并结束会话；有设备连着或会话在跑时会先确认。要常驻后台请用 §3.2 的命令行服务 |
| 中文显示 | 用系统里的中文字体；找不到时界面退回英文 |
| 找不到 `claude`、`codex` | 从 Finder 启动的程序只有最简 PATH，所以启动时会向登录 shell（`$SHELL -l -i`，最多等 5 秒）要一份完整 PATH 补上；窗口里“可用工具”一行显示实际登记到的工具。装在 shell 配置里没写 PATH 的位置时仍会找不到，这时在设置里确认或在 shell 配置里补 PATH |
| 打包 | `scripts/package-macos-app.sh` 生成 `dist/aarch64-darwin/RustDev Host.app` 和 zip（服务器地址与指纹构建时写入，来自 `server.yaml` 的 `server.domain` 与 `server.pin`）。当前脚本使用 ad-hoc 签名，未公证；请用干净 Mac 验证下载后的启动与系统提示 |
| 和命令行同时用 | 同一个密钥在 server 上只保留一条连接，所以同一份配置目录不要同时运行界面和 `rd-host` |
| 手机上移除了这台宿主机 | 界面每 30 秒向 server 确认一次，发现后自动换成新的设备码 |

### 3.2 命令行 `rd-host`（无界面的服务器、RK3588）

只常驻、不要界面时用这一节；想在 SSH 里直接看文件、改动并和 AI 一起干活，用 §3.3 的 `rd-host-tui`。

| 步骤 | 操作 |
|---|---|
| 1 | 启动 rd-host（可加 `--device-name`），作为服务运行见 §4 |
| 2 | 看日志（`journalctl --user -u rustdev-host` 或终端）里的 `设备码：1234 5678`，10 分钟有效，过期自动重新申请 |
| 3 | 在已登录的 App 里“添加宿主机”输入设备码；日志出现“本机已加入账号” |

注意：**同一个密钥在 server 上只保留一条连接**，新连接会顶掉旧连接。所以不要在服务运行时另开 `rd-host login`（它会和服务互相顶掉）；服务模式已经自动申请设备码。`rd-host login` 只用于服务没在运行的时候手工加入。
被信任的是 server 的账号声明，所以日志会记录每个放行设备的指纹：`device … (fingerprint …) admitted as a member of this host's account`。

### 3.3 控制台界面 `rd-host-tui`（Linux / macOS 终端、SSH）

与桌面界面同样的三栏，用同一份 `host.toml` 与 `host.key`（所以与桌面界面、`rd-host` 一样，同一份配置同一时刻只能有一个在连 server）。

| 项 | 说明 |
|---|---|
| 启动 | `rd-host-tui --server wss://<域名>/rustdev/ws [--pin HEX]`；参数只对本次生效，不写回 `host.toml`；`--no-mouse` 关闭鼠标；`--help` 看配置文件位置 |
| 设备码 | 未加入账号时显示在顶栏；`s` 打开宿主机状态（账号、设备码、已连接设备、可用工具） |
| 自适应 | 终端 ≥ 150 列三栏；90 – 149 列相邻两栏，顶栏出现 `1 Files  2 View  3 Terminal` 切换条；< 90 列一次一栏。终端大小变化（含 SSH 里调整窗口）立即重新布局；太矮时先去掉页脚、再去掉顶栏；再小也不会崩 |
| 语言 | 终端语言是中文且为 UTF-8 时显示中文；Linux 的纯字符控制台（`TERM=linux`）显示不了汉字，固定英文 |

键位（`?` 随时查看）：

| 焦点 | 按键 |
|---|---|
| 终端（已有会话） | 所有按键交给 AI 工具。**前缀键 Ctrl-]**（与 `rd-host attach` 的分离键一致），再按一个键执行命令；连按两次发送一个真正的 Ctrl-] |
| 命令键（前缀之后；焦点在文件或查看栏时不需要前缀） | `1` `2` `3` 切到 文件 / 查看 / 终端，`Tab` `Shift-Tab` 轮换；`E` 别的终端里正在运行的 AI 工具（列表 → `Enter` → `y` 才接管）；`t` 在当前项目里用选中的工具新建会话；`o` 换工具；`n` `N` 切会话；`x` 结束当前会话；`g` 文件 / 源代码管理；`p` 项目管理（`↑↓` 选择、`Enter` 切换、`a` 浏览目录并打开、`t` 可改为输入路径、`d` 关闭项目；有未保存修改时 `s` 保存并关闭 / `y` 放弃并关闭 / `Esc` 取消）；`r` 刷新；`s` 状态；`q` 退出（有设备连着或会话在跑会先确认） |
| 文件栏 | `↑↓` 选择，`Enter` 打开文件或展开目录，`←` 收起；源代码管理里 `Enter` 看 diff |
| 查看栏 | `↑↓` `PgUp` `PgDn` 滚动，`←→` 横向滚动，`[` `]` 切标签，`w` 关闭标签，`e` 编辑；编辑中：方向键、`Home` `End` `PgUp` `PgDn`、`Ctrl-S` 保存、`Esc` 退出（有未保存的修改会确认）；编辑时只有前缀键 Ctrl-] 起作用，所以可以放心输入 `q`、`1` 之类的字符 |
| 源代码管理（文件栏按 `g` 切换） | `空格` 暂存 / 取消暂存当前文件，`a` 全部暂存，`u` 全部取消暂存，`c` 提交（`Enter` 提交，`Alt-Enter` 换行），`P` 推送（先显示内容，`y` 才推送），`Enter` 看差异；失败或推送完成会弹出 git 的原始输出 |
| 鼠标 | 点击切栏，滚轮滚动（终端栏滚动的是回滚历史）；要用终端自带的选择复制，按住 Shift 再拖动 |


## 4. 作为服务运行

### 4.1 Ubuntu（含 RK3588 / aarch64）

用**用户级** systemd 服务，让它以你自己的身份运行，能访问你的项目和已登录的 CLI。

```ini
# ~/.config/systemd/user/rustdev-host.service
[Unit]
Description=RustDev host
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=%h/.local/bin/rd-host \
  --server wss://<域名>/rustdev/ws \
  --pin <server 公钥> \
  --key %h/.config/rustdev/host.key \
  --root %h/code \
  --project %h/code \
  --tools %h/.config/rustdev/tools.toml
# 用户服务的 PATH 很精简，找不到 claude、codex 等工具，必须显式写上它们所在的目录
Environment=PATH=%h/.local/bin:%h/.npm-global/bin:/usr/local/bin:/usr/bin:/bin
Restart=on-failure
RestartSec=3

[Install]
WantedBy=default.target
```

```bash
mkdir -p ~/.config/rustdev ~/.local/bin ~/.config/systemd/user
install -m 755 rd-host ~/.local/bin/rd-host
systemctl --user daemon-reload
systemctl --user enable --now rustdev-host
sudo loginctl enable-linger "$USER"        # 未登录时也保持运行（开机自启必需）
journalctl --user -u rustdev-host -f       # 看日志与设备码
```

### 4.2 macOS

```xml
<!-- ~/Library/LaunchAgents/dev.rustdev.host.plist -->
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>dev.rustdev.host</string>
  <key>ProgramArguments</key><array>
    <string>/usr/local/bin/rd-host</string>
    <string>--server</string><string>wss://&lt;域名&gt;/rustdev/ws</string>
    <string>--pin</string><string>&lt;server 公钥&gt;</string>
    <string>--key</string><string>/Users/&lt;你&gt;/.config/rustdev/host.key</string>
    <string>--root</string><string>/Users/&lt;你&gt;/code</string>
    <string>--project</string><string>/Users/&lt;你&gt;/code</string>
  </array>
  <!-- launchd 的 PATH 只有 /usr/bin:/bin 等，必须显式写上 claude、codex 所在目录 -->
  <key>EnvironmentVariables</key><dict>
    <key>PATH</key><string>/Users/&lt;你&gt;/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin</string>
  </dict>
  <key>KeepAlive</key><true/>
  <key>RunAtLoad</key><true/>
  <key>StandardOutPath</key><string>/tmp/rustdev-host.log</string>
  <key>StandardErrorPath</key><string>/tmp/rustdev-host.log</string>
</dict></plist>
```

```bash
launchctl load ~/Library/LaunchAgents/dev.rustdev.host.plist
tail -f /tmp/rustdev-host.log          # 看日志与设备码
```

**休眠**：Mac 合盖或系统休眠时 host 会断开，会话也跟着挂起。需要长期在线时接电源并关闭自动休眠（`caffeinate` 或系统设置）。

## 4.3 本机终端与手机共用会话

host 运行时会在 `~/.rustdev/host.sock` 开一个本机通道（目录 0700、socket 0600，仅同一系统用户可连）。通过它启动的会话，手机的会话列表里直接可见，两边可随时来回切换。设计与限制见 [会话接管](Session-Takeover)。

| 命令 | 作用 |
|---|---|
| `rd-host run claude [--cwd DIR]` | 在当前目录（或 `--cwd`）启动并挂接；`claude`、`codex`、`shell` 等必须在 [工具注册表](#2-工具注册表) 里 |
| `rd-host ls` | 列出会话与挂接数 |
| `rd-host attach <id>` | 挂接已有会话（包括手机上创建的） |
| `Ctrl-]` 然后 `d` | 分离本机终端，会话继续运行 |

| 注意 | 说明 |
|---|---|
| host 必须在运行 | 没运行时命令报错，不会静默改为直接启动；host 退出，经它启动的会话一起结束 |
| 只对此后启动的有效 | 已经在 Terminal 里跑着的 CLI 不能直接接管，见 [会话接管](Session-Takeover) §4（未实现） |
| 常用别名 | `alias claude='rd-host run claude'`，日常照常敲 `claude`，同时手机可见 |
| 仅 macOS 与 Linux | Windows 暂无本机通道 |

## 5. 须知

| 项 | 说明 |
|---|---|
| 会话与进程同生命周期 | 会话存在 host 进程内。**重启 host 会结束其中所有会话**；只有 App 与 server 之间的断线重连能保住会话 |
| 同一账号下的设备权限相同 | 都能开终端、读项目文件。丢失设备后立刻在 App 里移除（见 §6） |
| 项目可见范围 | 分两套：① **显式打开的项目**（桌面左侧栏“＋ 打开目录…”或 `--project DIR`，不要求 git，保存在 `host.toml` 的已打开列表，桌面/TUI 侧栏显示并切换）；② **手机端自动发现**（设置里勾选家目录或添加目录、命令行 `--root DIR`；默认扫描用户家目录下 3 层内的 git 仓库，跳过隐藏目录、`Library`、`node_modules` 等）。手机端 `ListProjects` 返回两者的并集，因此手机可以直接启动任一自动发现的 Git 项目，不受宿主机打开列表限制。`.env`、密钥、`.git` 等敏感文件仍不可读；会话里的 shell 本来就能访问整个本机，这两套列表只限制项目浏览与远端发起的目录操作 |
| 升级 | 替换二进制并重启服务；重启期间各设备自动重连，但**会话会丢** |
| 界面与命令行二选一 | 同一份配置（同一个 `host.key`）同一时刻只能有一个在连 server；界面关窗口即停止宿主机，要常驻就用命令行服务 |
| 设备码的限制 | 8 位数字，10 分钟有效；手机上输错 5 次该账号冷却 10 分钟，同一 IP 累计错 20 次也会冷却（[账号体系](Accounts) §5.3）。冷却期内连正确的码也不受理 |

## 6. 管理设备

设备由账号管理，宿主机上没有设备清单：

| 想做的事 | 做法 |
|---|---|
| 移除一台手机（丢了或不用了） | 在另一台已登录设备的 App 里“账号与设备”移除，或让运营者在后台移除。立即生效，已建立的连接也会被断开 |
| 让这台宿主机退出账号 | 宿主机窗口里点“退出账号”（命令行版没有这个操作，用手机 App 里移除这台宿主机） |
| 看哪些设备连着 | 宿主机窗口的“已连接的设备”（显示设备指纹），或日志里的 `admitted as a member of this host's account` |

## 7. 排障

| 现象 | 原因与办法 |
|---|---|
| App 报 `not allowed` | 手机和宿主机不在同一账号：手机没登录同一账号，或宿主机还没加入账号（看窗口或日志里有没有设备码，有就在手机“添加宿主机”里输入） |
| App 报 `peer offline` | host 没有连上 server。看 host 日志；确认 `--server` 与 `--pin` |
| host 日志 `server key does not match pinned key` | `--pin` 与 server 公钥不一致。server 公钥见 [VPS 部署](Deployment) §8.5 |
| 工具列表里没有 claude / codex | 服务的 PATH 里没有它们。按 §4 在 `Environment=PATH=` 里补上，或在 `tools.toml` 里写绝对路径 |
| 项目列表为空 | 宿主机没有可显示的项目：在设置里开启家目录/添加手机发现目录（或命令行 `--root DIR`），或在桌面左侧栏打开项目目录（`--project DIR`） |
| 手机提示设备码无效或稍后再试 | 码已过期（10 分钟，界面和日志里会自动换新的）、已被用过，或触发了冷却（见 §5）。等冷却结束，或在界面里点“换一个新码” |
| 界面一直显示“离线” | 看窗口里的错误文字：地址或指纹不对（设置 → 高级），或网络不通；宿主机会指数退避自动重试（1 秒起，上限 30 秒） |
| 界面里“可用工具”没有 claude、codex、agy、codebuddy | 见 §3.1“找不到 claude、codex”一行；这四个命令在 PATH 里有哪个就登记哪个 |
| 手机在 App 里移除了这台宿主机后，界面还显示已加入 | 最长 30 秒后自动变回“未加入”并给出新设备码 |
| 重启后宿主机又要重新加入账号，手机的设备列表里多出离线的旧宿主机 | 密钥文件变了，等于新宿主机：看启动日志 `host key:` 一行的路径和指纹是否每次一样；常见原因是 `--key` 写了相对路径（新版不写 `--key` 时已固定到默认位置）、`RD_HOST_DIR` 变了，或配置目录被清空。旧的离线条目在手机 App 的“账号与设备”里移除 |
