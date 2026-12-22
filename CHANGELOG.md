# 更新记录

格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/)。预览阶段不承诺协议兼容，升级时中继、宿主机、App 需用同一版本（协议版本见 `docs/Design.md`）。

## 0.4.0（预览版，2026-12-22）

补 [Competitive-Roadmap](docs/Competitive-Roadmap) 里 0.3.0 范围的 #16②③、#17 与 0.2.0 #9 的前台服务。0.2.0 与 0.3.0 没有单独发布安装包，其内容随本版首次发布。验收结论见 [QC-0.4.0](docs/QC-0.4.0.md)。协议版本不变（7）。

### 新增

- **后台保持连接（Android 前台服务）**：连着宿主机时显示常驻通知，App 切后台、锁屏、从最近任务划掉后连接仍在，“会话在等你”照常提醒；通知上可“停止后台连接”。进程被系统杀掉或“强行停止”后收不到。
- **Android 应用图标**：换掉 Flutter 默认图标，与桌面宿主机同一套 `>_`（含自适应图标、单色主题图标、通知小图标）。
- **中继公钥显示**：“账号与设备”页显示中继公钥，并说明是否与固定值一致。
- **中继密文验证**：`scripts/verify-relay-ciphertext.sh` 一条命令起真实中继、宿主机与客户端，证明中继收到的数据帧里没有明文。
- **自建计时**：`scripts/measure-selfhost.sh --deploy-to <ssh_alias>` 给 README 三步计时。会部署到该服务器；干净 VPS 上的 3 次验收未做。

### 修复

- 首次连接等电脑确认时手机没有任何提示，重复点击会另起连接。
- 重连或重新挂接后，滚动历史顶部多出一整屏空行。
- Windows PowerShell 5.1 下 `install.ps1` 因编码问题解析失败。

### 变更

- 工作区与 App 版本改为 `0.4.0`（App `0.4.0+3`）。
- 手机端快捷键栏重新排序：`Esc` `Tab` 方向键 `Enter` `PgUp` `PgDn` 在前，`Ctrl` `^C` `^D` 与字符键在后。
- 升级桌面端 GUI 依赖，修复 Dependabot 报告的漏洞。

## 0.3.0（开发中，2026-12-22）

对照 [Competitive-Roadmap](docs/Competitive-Roadmap) 0.3.0 范围。

### 新增

- **App 接管界面（M4）**：会话页加“本机其他终端里的 AI 工具”入口，列出本机正在运行、可以接管的 claude / codex / codebuddy / agy；点它弹确认对话框（工具、目录、会话 ID、状态、将结束原进程、busy 提示），确认后发 `TakeoverChecked`，宿主机结束原进程、在 PTY 里 resume 并自动挂接，App 进入终端页。拿不到会话 ID 的进程（如 agy）不能接管，列表里标注。
- **设备私钥进 Android Keystore 保护的安全存储**：新装机生成的密钥直接存进安全存储（回读比对一致才算数），旧版的明文 `device.key` 在迁移成功后删除；读取失败时报错，不换新身份。启动页、登录页、首页、账号页连接之前都会先取密钥。真机未验证。威胁模型见 [E2E-Threat-Model](docs/E2E-Threat-Model.md)。

## 0.2.0（开发中，2026-12-21）

对照 [Competitive-Roadmap](docs/Competitive-Roadmap) 0.2.0 范围。

### 新增

- **撰写栏**：终端页加原生文本框（多行、输入法、语音听写），发送时整段一次写入（bracketed paste 包裹）再回车；现有快捷按键栏原样保留。
- **检查新版本**：App 与宿主机界面加“检查新版本”，读 GitHub Release 的最新 tag，只提示不自动安装。请求会暴露 IP 给 GitHub，提示里写明。
- **本地通知（推送第 0 步）**：宿主机加常驻检测器，轮询 claude 的 `~/.claude/sessions/<pid>.json` 的 `status`，检测 busy→idle；协议升到 7，新增 `HostMsg::SessionWaiting`，推给所有在线 App 连接；App 收到后弹本地通知（flutter_local_notifications），点击通知打开 App。宿主机自己会话里的进程会带上会话号，App 在前台、正看着那个会话时不弹通知；外部终端里的进程没有会话号，照常弹。codebuddy/codex/agy 无可靠状态字段，暂走通用启发式或暂缓。
- **滚动历史补取**：宿主机 `Session` 累积 PTY 输出到滚动历史缓冲（上限 2 MiB），挂接时在 Snapshot 之前补发给手机；手机的 xterm 先清掉本地旧内容、渲染历史进入滚动缓冲、再被快照重置成当前屏，用户可向上翻到断开期间的输出；桌面远程视图不用这份历史，直接丢弃。vt100 0.18 的 scrollback 只暴露行数取不了内容，所以自己存一份。
- **宿主机确认加入**：新设备首次连宿主机时，宿主机不立即放行，而是在界面上弹出“设备 X 请求加入”，允许后才放行；拒绝或 60 秒超时自动拒绝。同一设备等待期间重连共用一个请求。桌面界面显示确认框（宿主机面板收起时自动展开），TUI 自动弹出确认框（y 允许，n / Esc 拒绝）；命令行 `rd-host` 在终端打印请求，无人值守的宿主机（如 RK3588）用 `--auto-confirm` 启动自动放行（默认关）。确认过的设备指纹存在密钥目录的 `host.key.confirmed`（每行一个），宿主机重启后不再重复确认；删掉该文件即让所有设备重新确认。

## 0.1.1（预览版，2026-12-21）

对照 [Competitive-Roadmap](docs/Competitive-Roadmap) 0.1.1 范围与 [Code-Review-0.1.1](docs/Code-Review-0.1.1) 评审意见的修订。

### 变更

- **Android 只允许 arm64 安装**：`build.gradle.kts` 设 `abiFilters` 只含 arm64-v8a。Rust 原生库只编了 arm64，其他 ABI 现在得到明确的“不支持”提示，而不是装上后闪退；下载页已写明“仅 arm64 真机”。
- **项目列表先返回**：`ListProjects` 立刻返回骨架（只有 ID 与名字），git 信息（分支、dirty、最近提交）由后台补齐后再推一条完整的。210 个仓库逐个 `git status` 要十几秒，首屏不再等它。扫描放进阻塞线程池，不占 async worker；骨架与完整列表共用一次扫描；每连接只保留一个补全任务，新请求取消旧任务，连接结束也取消。
- **App 不被骨架闪空**：项目列表的两段式到达时，App 合并新旧值——骨架的 git 字段为空不代表“干净”，不拿它覆盖已经显示出来的分支与改动标记。
- **版本不兼容报错方向修正**：客户端收到宿主机的 `expected Hello with version 4..=6` 后，按 `PROTO_VERSION` 与范围两端比较——高于上限报“宿主机太旧”（最常见：新 App 连旧宿主机），低于下限报“请升级 App”，不再一律误导成“宿主机版本太旧”。
- **对比表勘误**：Claude 官方 Remote Control 的推送格从“—”改为“有（任务完成、需要决策时推送）”，出处见其官方文档的 Mobile push notifications 章节。
- 工作区、App 版本统一为 `0.1.1`（App `0.1.1+2`）。

## 0.1.0（预览版，2026-12-21）

首个开源预览版：手机经自建中继，端到端加密地操控电脑上的 CLI AI 编程会话。

### 新增

- **中继服务器 `rd-server`**：Noise 端到端加密，服务器只转发密文；邮箱验证码注册登录（Resend）、按账号路由、限流与熔断、账号停用与自助注销、审计、每日备份；运营后台（令牌认证、失败锁定），可部署到已有 nginx 的共享服务器。
- **宿主机**：命令行 `rd-host`、桌面界面 `rd-host-ui`（macOS、Windows、Linux）、终端界面 `rd-host-tui`；8 位数字设备码加入账号，宿主机不接触公钥与令牌；会话在 PTY 中常驻，断线重连整屏还原；识别并启动 claude / codex / codebuddy / agy。
- **会话接管**：发现本机已在运行的 claude 等会话并接管（范围见已知限制）。
- **项目与文件**：打开目录并在多个项目间切换，文件树、Git 状态与 diff、Markdown 预览与编辑（含冲突处理）、终端输出里的路径可跳转到源码行列。
- **桌面工作台**：多项目标签、编辑器撤销重做、文件新建/重命名/删除、快速打开、AI 额度状态栏。
- **Android App**（Flutter + Rust 核心）：邮箱登录、我的宿主机、会话、终端、项目与改动、Markdown 阅读与编辑；账号页新增“开源许可”入口。
- **多端共享终端**：以宿主机窗口为准，手机或其他端连上、离开时自动适配尺寸。
- **打包**：macOS `.app`、Linux `.deb`、Windows zip 与 Inno Setup 向导安装包；Android release 使用正式签名（缺 keystore 时构建失败，不退回 debug 签名）。
- **发布与协作**：CI（格式、clippy、测试、依赖审计、Flutter 分析与测试）；候选包手动构建；`CONTRIBUTING`、`CODE_OF_CONDUCT`、Issue/PR 模板、`SECURITY.md`。

### 变更

- 登录只保留邮箱，手机号与短信登录下线（代码保留，没有入口可达；存量手机号账号数据保留，不可再登录）。
- 许可证：MIT OR Apache-2.0。
- 工作区、App 版本统一为 `0.1.0`（App `0.1.0+1`）。
- `postcard` 关闭默认特性，去掉未使用的 `heapless` 依赖路径；升级已被撤回（yanked）的 `serde`、`ecdsa`、`owned_ttf_parser` 到同级补丁版。线上编码格式不变。

### 修复

- 远程终端在宿主机把共享尺寸改回旧值后，永远停在错误行数且不会自愈（Linux 上稳定复现）。
- 多端共享终端的旧尺寸覆盖与同步竞态。
- 远程宿主机有多个项目时，首次连接未显示唯一运行中的会话；远程页签重连后文件一直转圈。
- 运营后台刷新页面后退出登录。
- 一批跨平台测试夹具与不稳定测试（PTY 就绪、全屏分页器、Windows 路径与文件名）。

### 已知限制

- 安装包未经完整真机验收，也没有代码签名或公证（macOS 仅 ad-hoc，Windows 无 Authenticode），会触发系统警告；Android 为直接分发的 APK，不是 Google Play 版本。
- 安装包内置维护者的预览中继 `b517.com`（开放注册、不承诺可用性）；要连自己的中继须自行打包。
- 手机端真机验证不完整：Markdown 编辑、横屏、冲突对话框未验证；Linux 宿主机界面显示、Windows ConPTY 与托盘退出待真机。
- 会话接管仅支持 claude；跨用户隔离与真实 claude 的完整接管未验证。
- 开放注册没有图形验证码；邮件每日上限（默认 100）被占满时所有人收不到验证码，需运营者在后台调整策略。
- 协议版本已到 6，没有兼容承诺。
- 依赖审计有 9 条上游告警，处置记录见 `docs/Dependency-Advisories.md`。
