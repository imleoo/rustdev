# 宿主机部署（rd-host）

rd-host 常驻在跑 CLI 工具的机器上（macOS 或 Ubuntu），**只出站**连接 server，不监听任何端口。

## 0. 获取二进制

| 目标 | 产物 | 构建 |
|---|---|---|
| Ubuntu 24.04 aarch64（RK3588） | `dist/aarch64-linux/rd-host`、`rd-cli`（暂无界面版） | `./scripts/build-linux-arm64.sh`（需要 Docker；在 Ubuntu 24.04 arm64 容器里编译，glibc 与目标机匹配，只依赖 libc、libm、libgcc） |
| macOS aarch64 | `dist/aarch64-darwin/`：`rd-host`、`rd-cli`、`rd-host-ui`、`RustDev Host.app`、`RustDev-Host-macos-arm64.zip` | `./scripts/package-macos-app.sh`（编译并打包，见 §3.1）；只要命令行程序：`PATH=$HOME/.cargo/bin:$PATH cargo build --release -p rd-host -p rd-cli` |
| VPS x86_64（server） | `dist/x86_64-linux/rd-server` | `./scripts/build-server-vps.sh`（Docker 里 amd64 构建，glibc 与 VPS 一致；**不要在 VPS 上编译**）。部署见 [VPS 部署](Deployment) §9 |

`dist/` 不进 git。每个目录下有 `SHA256SUMS`，拷贝到目标机后用 `shasum -a 256 -c SHA256SUMS`（Linux 上是 `sha256sum -c`）核对。

把 `rd-host` 拷到目标机（例如 `scp dist/aarch64-linux/rd-host <机器>:~/.local/bin/`）后即可按 §4 配成服务。

## 1. 参数

| 参数 | 含义 | 默认 |
|---|---|---|
| `--server URL` | server 地址，如 `wss://<域名>/rustdev/ws`（必填） | — |
| `--key FILE` | 本机密钥；不存在则生成（权限 0600）。**服务运行时务必用绝对路径** | `./host.key` |
| `--devices FILE` | 已配对设备清单 | 与密钥同名、扩展名 `.devices` |
| `--pin HEX` | 钉扎 server 公钥，不匹配即拒绝连接 | 不钉扎（**建议总是设置**） |
| `--root DIR` | 项目根目录，可重复；只有其下的 git 仓库对客户端可见 | 用户家目录（`$HOME`） |
| `--no-root` | 不暴露任何项目，项目列表为空；不能与 `--root` 同用 | 关 |
| `--tools FILE` | 工具注册表（toml），叠加或覆盖内置工具 | 内置 `shell`，以及 PATH 里能找到的 `claude`、`codex` |
| `--trust-accounts` | 接受 server 声明“与本机同一账号”的设备；本机还没加入账号时自动申请设备码并打印 | 关 |
| `--device-name NAME` | 加入账号时显示在手机上的名称 | 主机名 |
| `--pair [秒]` | 启动时打开配对窗口（旧方式） | 不打开 |
| `--allow HEX` | 静态放行某设备公钥（不落盘）；仅用于特殊场景 | — |
| `--allow-any` | **放行一切设备，仅限本机开发** | 关 |

打印的信息：`host public key`（配对链接里已包含）、可用工具、已配对设备数、项目根目录。

子命令：

| 命令 | 作用 |
|---|---|
| `rd-host login --server URL [--key FILE] [--pin HEX] [--name NAME]` | 手工加入账号：申请设备码并等待认领。**只在服务没运行时用**，否则会和服务互相顶掉（同一密钥只保留一条 server 连接） |
| `rd-host devices list\|remove` | 管理旧配对方式的设备，见 §6 |

协议版本：宿主机与 App 必须同为协议版本 2（[设计与协议](Design) §4.7），不一致时 App 会收到 `expected Hello with version 2`，两端一起升级即可。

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

## 3. 加入账号（推荐）

### 3.1 桌面界面 `rd-host-ui`（有显示器的机器）

| 步骤 | 操作 |
|---|---|
| 1 | macOS：双击 `RustDev Host.app`（拖进“应用程序”即可）；其他系统运行 `rd-host-ui`。窗口打开后自动启动宿主机（可在设置里关掉自动启动） |
| 2 | 窗口里显示大号的 8 位数字设备码和倒计时，过期自动换新；也可点“换一个新码”或“复制” |
| 3 | 在已登录的 App 里“添加宿主机”输入这 8 位数字；窗口变成“已加入账号 xxx”，可点“退出账号” |

窗口还显示：连接状态、已连接的设备（指纹）、运行中的会话数、最近活动；“设置”里改设备名、项目目录（默认家目录，可加多个，或用“选择…”）、服务器地址和指纹，“保存并重启”后生效。

| 项 | 说明 |
|---|---|
| 配置位置 | macOS `~/Library/Application Support/RustDev/`，Linux `~/.config/rustdev/`（`RD_HOST_DIR` 可覆盖）：`host.toml`（设置）、`host.key`（身份密钥）、`host.devices`（旧配对记录） |
| 关窗口 | 会停止宿主机并结束会话；有设备连着或会话在跑时会先确认。要常驻后台请用 §3.2 的命令行服务 |
| 中文显示 | 用系统里的中文字体；找不到时界面退回英文 |
| 找不到 `claude`、`codex` | 从 Finder 启动的程序只有最简 PATH，所以启动时会向登录 shell（`$SHELL -l -i`，最多等 5 秒）要一份完整 PATH 补上；窗口里“可用工具”一行显示实际登记到的工具。装在 shell 配置里没写 PATH 的位置时仍会找不到，这时在设置里确认或在 shell 配置里补 PATH |
| 打包 | `scripts/package-macos-app.sh` 生成 `dist/aarch64-darwin/RustDev Host.app` 和 zip（服务器地址与指纹构建时写入，来自 `server.yaml` 的 `server.domain` 与 `server.pin`）。ad-hoc 签名，本机双击直接开；zip 拷到别的 Mac 后首次要右键“打开” |
| 和命令行同时用 | 同一个密钥在 server 上只保留一条连接，所以同一份配置目录不要同时运行界面和 `rd-host` |
| 手机上移除了这台宿主机 | 界面每 30 秒向 server 确认一次，发现后自动换成新的设备码 |

### 3.2 命令行 `rd-host`（无界面的服务器、RK3588）

| 步骤 | 操作 |
|---|---|
| 1 | 带 `--trust-accounts`（可加 `--device-name`）启动 rd-host，作为服务运行见 §4 |
| 2 | 看日志（`journalctl --user -u rustdev-host` 或终端）里的 `设备码：1234 5678`，10 分钟有效，过期自动重新申请 |
| 3 | 在已登录的 App 里“添加宿主机”输入设备码；日志出现“本机已加入账号” |

注意：**同一个密钥在 server 上只保留一条连接**，新连接会顶掉旧连接。所以不要在服务运行时另开 `rd-host login`（它会和服务互相顶掉）；服务模式已经自动申请设备码。`rd-host login` 只用于服务没在运行的时候手工加入。
被信任的是 server 的账号声明，所以日志会记录每个放行设备的指纹：`device … (fingerprint …) admitted as a member of this host's account`。

## 3b. 配对（旧方式）

| 步骤 | 操作 |
|---|---|
| 1 | 对运行中的 host 发 `SIGUSR1`，或用 `--pair` 重新启动 |
| 2 | 终端（或日志）里出现 `token:` 与 `link: rustdev://pair?…` |
| 3 | 在 App 的连接页粘贴 `link`，点"配对并连接" |

令牌 128 位随机、**300 秒有效、只能用一次**，连续猜错 5 次整个窗口作废。已配对设备保存在 `.devices` 文件里（权限 0600，每行 `公钥 时间 名称`）。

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
  --tools %h/.config/rustdev/tools.toml \
  --trust-accounts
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
journalctl --user -u rustdev-host -f       # 看日志与配对令牌
systemctl --user kill -s USR1 rustdev-host # 打开配对窗口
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
    <string>--trust-accounts</string>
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
kill -USR1 "$(pgrep -x rd-host)"       # 打开配对窗口，令牌在 /tmp/rustdev-host.log
```

**休眠**：Mac 合盖或系统休眠时 host 会断开，会话也跟着挂起。需要长期在线时接电源并关闭自动休眠（`caffeinate` 或系统设置）。

## 5. 须知

| 项 | 说明 |
|---|---|
| 会话与进程同生命周期 | 会话存在 host 进程内。**重启 host 会结束其中所有会话**；只有 App 与 server 之间的断线重连能保住会话 |
| 全部已配对设备权限相同 | 都能开终端、读项目文件。丢失设备后立刻撤销（见 §6） |
| 默认根是家目录 | 只暴露其下 3 层内的 git 仓库（跳过隐藏目录、`Library`、`node_modules` 等），`.env`、密钥、`.ssh` 读不到；想收窄就写 `--root 项目目录`，想完全关掉用 `--no-root`。注意会话里的 shell 本来就能访问整个家目录，根目录只限制项目列表和文件浏览 |
| 升级 | 替换二进制并重启服务；重启期间各设备自动重连，但**会话会丢** |
| 界面与命令行二选一 | 同一份配置（同一个 `host.key`）同一时刻只能有一个在连 server；界面关窗口即停止宿主机，要常驻就用命令行服务 |
| 设备码的限制 | 8 位数字，10 分钟有效；手机上输错 5 次该账号冷却 10 分钟，同一 IP 累计错 20 次也会冷却（[账号体系](Accounts) §5.3）。冷却期内连正确的码也不受理 |

## 6. 管理已配对设备

```bash
rd-host devices list   --key ~/.config/rustdev/host.key           # 列出（公钥前 16 位、名称、配对时间）
rd-host devices remove <公钥前缀> --key ~/.config/rustdev/host.key  # 撤销；前缀至少 8 位且必须唯一匹配
```

`--key` 用来推出设备文件的位置（同名、扩展名 `.devices`），也可以直接 `--devices FILE`。

**生效时机**：运行中的 host 在每次**新连接**时重新读取设备文件，所以撤销后该设备的新连接立即被拒绝，**不需要重启 host**。已经建立的连接会持续到它断开；需要立刻切断就重启 host（会话也会随之结束）。直接编辑或删除 `.devices` 文件效果相同，删除文件等于撤销全部设备。

## 7. 排障

| 现象 | 原因与办法 |
|---|---|
| App 报 `not paired` | 设备未配对，或配对窗口已过期/已被用过。重新对 host 发 `SIGUSR1` 取新链接 |
| App 报 `peer offline` | host 没有连上 server。看 host 日志；确认 `--server` 与 `--pin` |
| host 日志 `server key does not match pinned key` | `--pin` 与 server 公钥不一致。server 公钥见 [VPS 部署](Deployment) §8.5 |
| 工具列表里没有 claude / codex | 服务的 PATH 里没有它们。按 §4 在 `Environment=PATH=` 里补上，或在 `tools.toml` 里写绝对路径 |
| 项目列表为空 | 用了 `--no-root`，或根目录下 3 层内没有 `.git` |
| 手机提示设备码无效或稍后再试 | 码已过期（10 分钟，界面和日志里会自动换新的）、已被用过，或触发了冷却（见 §5）。等冷却结束，或在界面里点“换一个新码” |
| 界面一直显示“离线” | 看窗口里的错误文字：地址或指纹不对（设置 → 高级），或网络不通；宿主机会指数退避自动重试（1 秒起，上限 30 秒） |
| 界面里“可用工具”没有 claude、codex | 见 §3.1“找不到 claude、codex”一行 |
| 手机在 App 里移除了这台宿主机后，界面还显示已加入 | 最长 30 秒后自动变回“未加入”并给出新设备码 |
| 重启后设备要重新配对 | `--key` 或 `--devices` 用了相对路径，服务的工作目录变了。改成绝对路径 |
