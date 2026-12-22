# RustDev 设计

手机 App 经公网 server 中转，端到端加密地操控宿主机上的 CLI AI 编程工具（claude / codex / codebuddy / agy），并浏览、编辑宿主机上的 git 项目与 Markdown 文件。用户用邮箱账号登录，宿主机用 8 位数字设备码加入账号，不再接触公钥与令牌（见 [账号体系](Accounts)）。旧的公钥配对方式已于 2026-12-07 移除。

状态图例：✅ 已实现并验证　⏳ 未实现　❓ 待验证

## 1. 范围

| 在范围内 | 不在范围内 |
|---|---|
| 终端字节流远程操控（zsh / bash 下的各 CLI 工具） | 远程桌面、抓屏 |
| 识别 git 项目，浏览文件与 diff；Markdown 可预览与编辑 | 浏览器 / PWA 客户端（只做原生 App） |
| 单用户，多设备，多会话 | 多用户、团队权限 |
| 仅 relay 中转 | P2P 打洞（P4 才评估） |

## 2. 已确认决策

| # | 决策 | 结论 |
|---|---|---|
| D1 | 组件 | 宿主机 `rd-host` ⇄ `rd-server` ⇄ 手机 `rd-app`，全新设计，不依赖 RustDesk / iroh / Tailscale |
| D2 | 连接方向 | host 与 app 都只出站连 server，宿主机不开放任何端口 |
| D3 | 传输 | WebSocket 二进制帧；公网部署时由 TLS 承载 |
| D4 | 加密 | 设备↔server 用 Noise_XX 认证；设备↔设备用 Noise_IK 端到端加密；密码学只用 `snow`，不自造 |
| D5 | 穿透 | 只做 relay。终端流量小，不值得为打洞付出 NAT 测试矩阵 |
| D6 | 宿主机 | macOS（aarch64）与 Ubuntu 24.04（RK3588，aarch64）；Windows（PowerShell）可行性见 [Windows 宿主机](Windows-Host)，未实现 |
| D7 | 手机 | 原生 App，**先做 Android**；UI 用 Flutter + flutter_rust_bridge + xterm.dart，UI 层可替换，协议核心不依赖它 |
| D8 | server 部署 | 用户自有 VPS 与域名，连接信息见仓库根目录 `server.yaml`（不在文档里重复） |
| D9 | 会话保活 | host 自带 PTY 守护，不依赖 tmux；重连还原用 vt100 终端状态机下发整屏快照，已验证（见 §6.1） |

### 被排除的方案

| 方案 | 排除理由 |
|---|---|
| Tailscale + tmux + 自写网关 + PWA | 依赖第三方账号；手机端是浏览器，与"只做原生"冲突 |
| iroh 内置穿透 | 浏览器端只能走 relay；原生端要自建手机 App，收益仅多一条直连路径；仍依赖 n0 公共 relay 和地址发现 |
| Tauri mobile | 终端仍由 WebView 渲染，本质是浏览器路线 |
| Swift + Kotlin 两套原生 | 双倍 UI 维护成本 |

### Android 端不用 Rust 核心的备选（已评估，暂不采用）

Android 端若不链接 `rd-core`，协议（帧、Noise、链路、多路复用、重连、RPC）要在第二种语言里再实现一遍。关键在能否找到可靠的 Noise 库。2026-12-06 在公开仓库核查：

| 候选 | 核查结果 | 结论 |
|---|---|---|
| Dart `noise_protocol` 0.1.1 | 最后发布 2020-05，SDK 约束 `<3.0.0`，近 30 天下载 24 | 不可用 |
| Dart `noise_protocol_framework` 1.2.0 | 仍在维护，但只自带 `KNpsk0` / `NKpsk0`；DH 为 P256、哈希为 SHA256、密码为 AESGCM；测试文件仅 1 行 | 与 `Noise_IK_25519_ChaChaPoly_BLAKE2s` 不兼容，无测试保障 |
| 在 Dart 里自行实现 Noise | 属于自己拼装握手状态机 | 违背"密码学不自造"，除非有跨实现测试向量兜底 |
| Java `noise-java`（rweather） | 有 `IK`、`XX`、Curve25519、ChaChaPoly、Blake2s 的实现和向量测试；MIT；148 星；最后推送 2024-03；自称"参考实现" | 可用于 Kotlin 原生 App，但 Maven 发布方式和 Android 兼容性**未核实** |

| 路线 | UI | Noise | 额外成本 |
|---|---|---|---|
| **R1 当前：Flutter + Rust 核心** | Flutter + xterm.dart | snow（与 host、server 同一份代码） | NDK、cargo-ndk、flutter_rust_bridge；P0③ 为闸门 |
| R2 Kotlin 原生 | Jetpack Compose + 终端控件（未选型） | noise-java | 协议在 Kotlin 重写并长期与 Rust 同步；需要跨实现互通测试 |
| R3 Flutter UI + Kotlin 插件做加密 | Flutter | noise-java | 两种语言混用，边界最复杂 |

决策：**P0③ 作为闸门，已于 2026-12-06 通过，采用 R1**（真机验证见 [P0 验证报告](P0-Validation-Report) §13）。Rust 核心能交叉编译到 `aarch64-linux-android` 且 frb 通桥，就继续 R1；失败则切 R2。R2 必须配套：Rust 与 Kotlin 共用的帧与握手测试向量，以及 Kotlin 客户端对真实 `rd-host` 的互通测试。

## 3. 架构

```mermaid
flowchart LR
    subgraph H[宿主机 macOS / Ubuntu]
        host[rd-host / rd-host-ui<br/>PTY 守护 · 项目与文件 · 账号放行]
        cli1[claude / codex / codebuddy / agy]
        host --- cli1
    end
    S[rd-server<br/>认证 · 账号 · 路由 · 转发密文]
    A[rd-app Android<br/>Flutter UI + Rust 核心]
    host -- 出站 WSS --> S
    A -- 出站 WSS --> S
    host <-. Noise_IK 端到端加密，server 不可解 .-> A
```

| 组件 | 职责 | 信任边界 |
|---|---|---|
| `rd-host` | 常驻守护；会话、项目、文件、设备放行（只放行同一账号的设备） | 持有明文；默认拒绝一切设备 |
| `rd-host-ui` | 宿主机的桌面界面：启停、配置、显示设备码、已连设备与活动（内嵌 `rd-host`） | 同 `rd-host` |
| `rd-server` | 设备认证、账号与验证码、按账号或公钥路由、原样转发、运营后台 | 不持有会话密钥；被攻破泄露元数据，并可伪造账号内设备（见 [账号体系](Accounts) §3） |
| `rd-app` | 登录、我的宿主机、终端、项目、文件、Markdown、diff | 私钥目前存在应用私有目录的文件里，计划改系统安全存储 |
| `rd-core` | 帧、Noise 封装、链路、端到端会话、账号控制协议 | host 与 app 共用，保证两端不失配 |

## 4. 协议

### 4.1 分层

| 层 | 内容 | server 可见 | 状态 |
|---|---|---|---|
| L0 | TLS + WebSocket 二进制帧 | 是 | 客户端 ✅ `rd-core` 的 `tls` feature（rustls + ring + 内置根证书，已交叉编译到 Android）；server 端 ✅ 由 VPS 上的 nginx 终结 TLS，`rd-server` 只监听 `127.0.0.1`（见 [VPS 部署](Deployment)） |
| L1 | 路由帧（§4.2） | 是 | ✅ |
| L2 | Noise 端到端加密 | 否 | ✅ |
| L3 | 加密内部的终端协议（§4.7） | 否 | ✅ |

### 4.2 L1 帧

大端序：`ver(1) | type(1) | conn_id(8) | len(4) | payload(len)`，头长 14 字节。

| type | 名称 | 方向 | 载荷 |
|---|---|---|---|
| 1 | Auth | 设备 ⇄ server | Noise_XX 握手消息 |
| 2 | Route | 设备 → server | 目标设备公钥（32 字节） |
| 3 | ConnOpen | server → 双方 | 对端公钥（32 字节）；`conn_id` 为 server 分配。账号路由放行时末尾多一个字节 `0x01`（共 33 字节），表示“server 声明两端属于同一账号”；只有开发用的开放模式（`--dev-open-routing`）下没有该字节，宿主机会因此拒绝 |
| 4 | Data | 设备 ⇄ 设备 | 端到端密文，server 原样转发 |
| 5 | Close | 双向 | 空 |
| 6 | Ping | 双向 | 空；server 原样回应 |
| 7 | Error | server → 设备 | UTF-8 说明 |
| 8、9 | （已移除） | — | 曾是旧配对方式的 `Allow`、`PairWindow`。编号保留不再使用，收到按未知类型处理 |
| 10 | Ctl | 设备 → server | 账号控制请求（postcard 编码的 `CtlRequest`），`conn_id` 作请求 ID；请求清单见 [账号体系](Accounts) §5.2 |
| 11 | CtlReply | server → 设备 | 对应的应答，或 server 主动推送（如 `HostEnrolled`） |

约束：`ver` 必须为 1；载荷上限 65599 字节（Noise 单消息 65535 + 余量）；`len` 必须与实际长度一致；设备 ID 即 X25519 公钥，固定 32 字节。

### 4.3 设备到 server 认证（Noise_XX）

模式 `Noise_XX_25519_ChaChaPoly_BLAKE2s`。完成后 server 通过握手得到设备公钥并以此为身份，无需第二套签名密钥。设备可钉扎 server 公钥，不匹配即拒绝。认证超时 10 秒。

### 4.4 端到端（Noise_IK）

模式 `Noise_IK_25519_ChaChaPoly_BLAKE2s`。发起方（App）已知宿主机公钥（来自账号的设备列表），第一条消息即发出自己的加密身份。

| 校验 | 位置 |
|---|---|
| server 路由到的设备必须等于发起方请求的设备 | `initiate` 早期检查 |
| 握手得到的对端公钥必须等于 server 在 ConnOpen 里声称的 | `accept` |
| `ConnOpen` 必须带 server 的“同一账号”声明，否则关闭连接 | `rd-host`，默认拒绝 |
| 握手超时 10 秒 | 两端 |

### 4.5 分片与顺序

| 规则 | 说明 |
|---|---|
| 单条 Noise 消息最大 65535 字节，含 16 字节 tag | 明文分片上限 65519 字节 |
| 每个分片对应一个 Data 帧 | 接收端按到达顺序解密 |
| 乱序或篡改一律解密失败 | 因此 server 不得丢帧，见 §4.6 |

### 4.6 server 行为规则

| 规则 | 状态 |
|---|---|
| 未通过认证的连接不登记，超时关闭 | ✅ |
| 同一设备重连：旧连接被显式终止，旧连接上的会话全部 Close | ✅ |
| Data / Close 只接受会话两端发来的，第三方帧丢弃 | ✅ |
| 目标不在线返回 `peer offline`；目标长度错误返回 `bad destination` | ✅ |
| 设备发送 Auth / ConnOpen / Error 帧：回 Error | ✅ |
| 转发队列满（慢消费者）：关闭整条连接，绝不静默丢帧 | ✅ 逻辑已实现，未做压力测试 |
| 路由校验：只转发同一账号下两台设备之间的连接，否则回 `not allowed`；账号库持久化，server 重启不丢状态。没有账号体系（不给 `--accounts`）时任何设备之间都不放行 | ✅ `tests/accounts.rs`、`tests/hardening.rs`，并做过变异检查 |
| 按 IP 限流：并发连接数上限 16、每分钟新连接 60，超限在 WebSocket 升级前返回 429。IP 仅在连接来自环回（反向代理）时取 `X-Real-IP`，直连伪造无效 | ✅ |
| 单设备同时参与的路由连接数上限 32，超限回 `too many connections` | ✅ |
| 未认证握手并发上限 32（全局），认证超时 10 秒 | ✅ |
| 心跳与空闲超时：客户端每 25 秒自动发 Ping，server 75 秒无任何帧即关闭连接 | ✅ |
| 账号控制请求限流：每设备每分钟 30 个、同时处理 4 个；未登记设备只能发 `SendCode`、`Verify`、`HostEnroll`、Ping | ✅ `tests/accounts.rs` |
| 账号路由：仅当两端都已登记且属于同一账号才放行；撤销、停用、删除账号后立即向两端发 Close | ✅ |
| 同一设备密钥只保留一条 server 连接，新连接顶掉旧连接（所以 App 在终端会话期间暂停账号请求） | ✅ |

### 4.7 L3 终端协议

编码：`u32 大端长度 | postcard 正文`，在 Noise 分片之上重组，单条消息上限 4 MiB，超出视为对端异常。握手：客户端先发 `Hello{version}`，版本必须在 `MIN_PROTO_VERSION..=PROTO_VERSION`（现为 **4..=7**）内，宿主机回应客户端发来的版本；超出范围回 `Error`（`expected Hello with version 4..=7`）并断开。变体只在枚举末尾追加，已有变体的序号不变。版本 2 相对 1：`File` 增加 `rev`，新增 `WriteFile`、`Written`。版本 3 相对 2：移除旧配对方式的 `Pair`、`Paired`，其后的变体序号整体前移，所以版本号随之升高。版本 4 相对 3：在枚举末尾追加 `ListExternal`、`Takeover` 与 `External`，用于发现并接管宿主机上正在运行的 CLI，见 [会话接管](Session-Takeover) §4。版本 5 相对 4：只在末尾追加 `BrowseDir`、`OpenProject`、`CloseProject`、`CreateDir` 与 `Browse`、`Opened`，用于远程选择目录与新建项目（§4.8）；因为只追加，版本 4 的手机端仍可连接新版宿主机。版本 6 增加带目标会话号的输入和尺寸调整，以及桌面端的请求关联等能力。版本 7 只在末尾追加 `HostMsg::SessionWaiting`（“会话在等你”，宿主机检测到 claude 从忙变闲时推送，老客户端不发）；同一版本里挂接时在 Snapshot 之前多发一段滚动历史 `Output`，老客户端按普通输出渲染后会被快照整屏覆盖。升级顺序：先宿主机，后客户端；各功能以双方支持的协议版本为准。

| 客户端 → 宿主机 | 含义 |
|---|---|
| `ListTools` / `ListSessions` | 查询工具与会话 |
| `NewSession{tool, cwd, rows, cols}` | 按工具名启动并自动挂接；`tool` 必须在注册表内；`cwd` 必须是已存在的目录；同时运行会话上限 16 |
| `Attach{session, rows, cols}` / `Detach` | 挂接（得到整屏快照）与摘除；摘除不影响会话运行 |
| `Input(bytes)` / `Resize{rows, cols}` | 输入与改尺寸，作用于当前挂接的会话 |
| `Kill{session}` | 终止会话 |
| `ListExternal` / `Takeover{pid, started, force, rows, cols}` | 列出并接管宿主机上正在运行的 CLI 进程（版本 4 起），见 [会话接管](Session-Takeover) §4 |

| 宿主机 → 客户端 | 含义 |
|---|---|
| `Attached{session, rows, cols}` + `Snapshot(bytes)` | 挂接成功，随后是整屏还原序列，客户端直接写入终端 |
| `Output(bytes)` | 实时输出 |
| `Exited{session, code}` | 会话结束 |
| `External(Vec<ExternalInfo>)` | `ListExternal` 的应答 |
| `Sessions` / `Tools` / `Detached` / `Error(String)` | 其余应答 |

### 4.8 项目、文件与 git

| 客户端 → 宿主机 | 含义 |
|---|---|
| `ListProjects` | 列出宿主机显式打开的项目目录，以及手机端发现根目录下的 git 仓库（两者按规范路径去重，显式打开优先）；返回名称、分支、是否有改动、最近提交摘要与时间；目录增删立即生效 |
| `ListDir{project, path}` / `ReadFile{project, path}` | 列目录 / 读文件。`path` 相对项目根，空串表示项目根 |
| `GitStatus{project}` / `GitDiff{project, path?}` | `git status --short --branch` / 相对 HEAD 的改动 |
| `NewSessionInProject{tool, project, rows, cols}` | 在项目目录里启动工具并自动挂接 |
| `WriteFile{project, path, data, base_rev}` | 覆盖保存已存在的 Markdown 文件（协议版本 2 起，追加在枚举末尾） |

应答为 `Projects`、`Dir`、`File`、`Written`、`GitStatus`、`GitDiff`，失败统一返回 `Error`。

**选择目录与新建项目**（协议版本 5 起，`rd-host/src/browse.rs`，有单元与端到端测试）：

| 客户端 → 宿主机 | 含义 | 应答 |
|---|---|---|
| `BrowseDir{path, show_hidden}` | 列出某个目录的**子目录**（只给名字与是否 git 仓库，不给文件）。`path` 空串是用户主目录，否则必须是已存在目录的绝对路径 | `Browse{path, parent, home, is_git, dirs, truncated}`，最多 3000 个子目录 |
| `CreateDir{parent, name}` | 在 `parent` 下新建一层目录；`name` 不能含 `/` `\` 控制字符，不能是 `.` `..`，已存在则失败 | 对 `parent` 的 `Browse` |
| `OpenProject{path, init_git}` | 把目录作为项目打开（规范化路径去重）；`init_git` 且尚不是仓库时先 `git init` | `Opened{project}` + `Projects` |
| `CloseProject{project}` | 从已打开项目里移除，不删任何文件 | `Projects` |

权限边界：`BrowseDir` 让已放行的设备能看到宿主机上任意目录的名字，这比"只收项目 ID + 相对路径"的文件通道宽，但能连上宿主机的设备本来就能在终端里 `ls` 与 `mkdir`，没有新增能力；文件内容的读写仍然只走受限通道。桌面宿主机会把远程打开 / 关闭的项目写回 `host.toml`；无界面的 `rd-host` 不持久化（项目只在进程内有效，重启后回到 `--project` 指定的列表）。

**Markdown 写入规则**（`files::write_text`，有单元与端到端测试）：

| 规则 | 实现 |
|---|---|
| 只写 `.md` / `.markdown`，只改已有文件 | 不新建、不改名、不删除；路径仍走 `safe_join`，项目外、符号链接逃逸、`.env`、`.git` 一律拒绝 |
| 内容 | UTF-8、无 NUL、≤ 1 MB；超限或不合法整体拒绝 |
| 冲突检测 | `File.rev` 是完整内容的 SHA-256；保存要带读取时的 `base_rev`，不一致返回以 `conflict` 开头的错误，文件不动。读取时被截断或二进制的文件 `rev` 为空，不可写回 |
| 原子性 | 同目录临时文件 + `fsync` + `rename`，保留原权限；失败清理临时文件。校验 rev 到 rename 之间不加锁，窗口毫秒级 |
| 权限 | 与终端相同：能连上宿主机的设备本来就能在 shell 里改任何文件，没有新增权限 |

**安全边界**（全部有测试，见 [P0 验证报告](P0-Validation-Report) §19）：

| 边界 | 实现 |
|---|---|
| 可见范围 | 显式打开的项目目录（桌面界面打开或命令行 `--project`，不要求 git）＋ 手机端自动发现根目录（设置或 `--root`，默认家目录，扫描其中的 git 仓库） |
| 项目 ID | 显式打开项目用持久化的不透明随机 ID（保存在 `host.toml`）；自动发现的 git 项目用 `d:根序号:相对路径`，不含绝对路径，解析时重新校验仍在根目录内且是 git 仓库。未知或目录已缺失的项目一律拒绝 |
| 路径 | 只接受相对路径；拒绝绝对路径、`..`、NUL；规范化之后必须仍在项目目录内，因此指向项目外的符号链接被拒绝 |
| 敏感文件 | `.env*`、`*.pem`、`*.key`、`*.p12`、`id_rsa*`、`id_ed25519*`、`.ssh`、`.aws`、`.gnupg`、`.npmrc`、`.netrc`、`credentials*`、`.git` 等：列表中隐藏、读取时拒绝，对指向它们的符号链接同样生效。这是纵深防御，不是穷举 |
| 读取 | 上限 1 MiB，超出截断并标注；前 8KB 含 NUL 视为二进制，只返回大小；拒绝设备文件、管道 |
| git | 禁用外部 diff 驱动、textconv、fsmonitor（不可信仓库的配置可借此执行命令）；10 秒超时；输出上限 512KB；`GIT_TERMINAL_PROMPT=0` |
| 错误信息 | 不包含宿主机的绝对路径 |
| 并发 | 文件与目录操作放进阻塞线程，不拖慢同一连接上的终端输出 |

已知限制：`git status` 的输出会包含被敏感名单隐藏的未跟踪文件的**名称**（不含内容）；同一账号下所有设备拥有相同的文件读取权限，尚无按设备授权。

慢客户端有两道保护：host 端每个订阅者队列满即丢弃，随后自动重新挂接并下发新快照；server 端转发队列满则关闭整条连接，客户端重连后重新挂接即可，不会因丢帧导致 Noise 失步。

## 5. 身份与放行

每台设备一把长期 X25519 密钥。密钥文件两行 hex（私钥、公钥），权限 0600，已存在则不覆盖。设备之间能不能互相连接，只由**账号**决定：

```mermaid
sequenceDiagram
    participant H as 宿主机
    participant S as rd-server
    participant P as 手机 App（已登录）
    H->>S: Noise_XX 认证后发 HostEnroll
    S-->>H: 8 位数字设备码（10 分钟有效）
    P->>S: ClaimHost(设备码)
    S->>S: 把宿主机的密钥登记到手机所在的账号
    S-->>H: HostEnrolled
    P->>S: Route(宿主机公钥)
    S->>H: ConnOpen（带“同一账号”声明）
    P->>H: Noise_IK 握手，之后的内容 server 看不到
    H->>H: 没有同账号声明就关闭连接
```

登记只做一次，之后两端互相路由由 server 按账号判断，**宿主机自己再检查一遍 server 的声明**：server 的账号目录被信任，这个信任边界见 [账号体系](Accounts) §3。设备码的强度与限流见 [账号体系](Accounts) §5.3。

旧的公钥配对方式（一次性令牌、配对窗口、宿主机白名单文件、`Allow` 与 `PairWindow` 帧、`--pair`、`SIGUSR1`、`rd-host devices`、手机上的“粘贴配对链接”）已于 2026-12-07 整体移除，协议版本升到 3。`host.devices` 文件如果还留在磁盘上，不再被读取，可以删除。

| 威胁 | 对策 | 状态 |
|---|---|---|
| server 被攻破 | 只见元数据，读不到内容；但可以给账号登记一台伪造设备 | ⚠️ 内容安全 ✅（测试已断言 server 看不到明文）；伪造设备靠 App 与宿主机显示的设备指纹让用户核对 |
| 恶意中继冒充宿主机 | IK 握手要求对端持有宿主机私钥 | ✅ |
| 第三方注入或关闭他人会话 | server 只接受会话参与者的帧 | ✅ |
| 密文篡改、乱序 | AEAD 与递增 nonce | ✅ |
| 猜设备码把别人的宿主机加进自己的账号 | 8 位数字、10 分钟有效、单次有效；认领失败按账号 5 次、按 IP 20 次后冷却 10 分钟 | ⚠️ 残余风险，见 [账号体系](Accounts) §5.3 |
| 手机丢失 | 在另一台已登录设备的 App 里移除，或运营后台移除，立即断开 | ✅ |
| 未登记设备骚扰宿主机 | server 路由校验、按 IP 限流、握手并发上限、空闲超时 | ✅ |
| 钉扎缺失导致假 server | 设备钉扎 server 公钥 | ✅ |

## 6. 各组件设计

### 6.1 rd-host

| 模块 | 设计 | 状态 |
|---|---|---|
| 连接管理 | 出站连接；断线指数退避 1 秒起，上限 30 秒；连上即重置 | ✅ |
| 设备放行 | 默认拒绝；只放行 server 声明与本机同一账号的设备，宿主机自己检查这个声明 | ✅ `rd-host/tests/account_e2e.rs` |
| 会话守护 | `portable-pty` 常驻 PTY，生命周期独立于客户端；每个订阅者有独立有界队列，队列满即丢弃该订阅者，绝不阻塞 PTY 读取；程序退出后会话保留，可查询退出码 | ✅ `rd-host::session`，10 项测试 |
| 重连还原 | host 用 `vt100` 终端状态机实时解析输出；挂接时下发整屏还原序列，并在前缀显式切换备用屏幕模式；取快照与登记订阅在同一把锁内完成，快照与后续实时输出之间无缺口无重复。**弃用**原 v1（回放缓冲 + 触发 resize 重绘）：它依赖程序响应 resize，属未验证的推断 | ✅ 真实 claude、codex、less 逐单元格验证，见 [P0 验证报告](P0-Validation-Report) §10 |
| 项目注册表 | 显式打开/关闭目录并持久化，另存手机端自动发现根目录；共享注册表让桌面界面、TUI 与宿主机进程实时同步；`ListProjects` 合并显式与发现项目并并发调用 `git` 取分支、dirty、最近提交 | ✅ `rd-host::projects`、`git` |
| 工具注册表 | 只允许启动登记过的程序，不接受任意命令行。内置 `shell`，以及本机 PATH 里找得到的 `claude`、`codex`；可用 `--tools tools.toml` 叠加或覆盖；工具名限制为 `[A-Za-z0-9_-]`，1–64 字符 | ✅ `rd-host::config` |
| 文件服务 | 目录树、预览、`git diff`；Markdown 可保存（§4.8）；路径必须在项目根内；敏感名单 | ✅ `rd-host::files`，Windows 路径语义未做（[Windows 宿主机](Windows-Host) §4） |
| 权限 | 每设备独立授权：终端 / 文件只读 / 文件写入 | ⏳ |
| 账号放行 | 总是开启：未加入账号时自动申请 8 位数字设备码并等待认领，每 30 秒向 server 确认归属，被移除后自动换新码；`rd-host login` 供手工加入 | ✅ `rd-host/tests/account_e2e.rs` |
| 状态与命令 | `HostState` 提供状态订阅（连接、账号、设备码、已连设备、最近 50 条事件）与命令（退出账号、换新码），供界面使用 | ✅ 同上 |
| 审计 | 记录设备、会话、起止时间 | ⚠️ 只有日志和界面里的“最近活动”（内存，重启即丢），没有持久审计 |
| 常驻 | macOS launchd；Ubuntu systemd | ⚠️ 配置写在 [宿主机部署](Host-Setup) §4，没有安装脚本 |

终端状态机选用 `vt100` 0.18.1（MIT，MSRV 1.85）。已知限制：快照只还原当前可见屏幕，不含滚动历史；挂接时以最后一个挂接者的尺寸为准（与 tmux 的 latest 策略一致）。

### 6.2 rd-server

| 模块 | 设计 | 状态 |
|---|---|---|
| 接入 | axum WebSocket 升级；帧大小上限；认证超时 | ✅ |
| 路由表 | 公钥 → 当前连接；conn_id → 两端设备，均在内存 | ✅ |
| 持久化 | 账号库用 `redb`（嵌入式，纯 Rust），见 [账号体系](Accounts) §5.4 | ✅ |
| 部署 | 单二进制 + 域名 + TLS + systemd | ✅ 已部署，见 [VPS 部署](Deployment)；构建用 Docker（glibc） |
| 账号 | 邮箱规范化、验证码、限流与熔断、设备登记与按账号路由、设备码流程、停用与注销、审计、每日备份；发送器：开发、Resend（腾讯云短信代码保留，手机号 2026-12-20 下线，无入口可达） | ✅ `tests/accounts.rs`；线上只开邮件 |
| 运营后台 | 内置 axum，只监听环回，Bearer 令牌；概览、用户、审计、设置、`/metrics`、备份 | ✅ `tests/admin.rs`，见 [运营后台与运维](Operations) |

### 6.3 rd-app

| 层 | 设计 | 状态 |
|---|---|---|
| UI | Flutter + xterm.dart：`Terminal.write` 喂输出，`onOutput` 回传输入，`onResize` 回传尺寸 | ✅ 真机 |
| 核心 | 复用 `rd-core`，经 flutter_rust_bridge 暴露：`RdClient.connect()` 返回客户端，`events()` 返回 `Stream<HostEvent>`；发送类方法为同步且不阻塞（写入无界队列），保证按键延迟最低 | ✅ 真机验证 |
| 输入 | 底部快捷键栏（Esc、Tab、方向键、Enter、PgUp、PgDn、粘滞 Ctrl、^C、^D、y、n、/、-、\|、~），特殊键经 xterm 的 `keyInput` 按当前终端模式编码；应用栏有收起 / 唤出软键盘按钮 | ✅ 真机截图验证；整行输入框未做 |
| 页面 | 启动页（按登录状态分流）、登录页（邮箱 + 验证码）、我的宿主机（添加宿主机：数字键盘输入设备码）、账号与设备（指纹、重命名、移除、退出、注销）、会话列表、终端页、项目列表、项目详情（文件与改动两个标签、在此启动）、文件查看器、diff 着色、**Markdown 阅读器**（预览与源码，横屏并排，保存与冲突处理） | ✅ 真机截图验证；Markdown 阅读器、数字码输入框、账号页的重命名与移除未在真机点过 |
| 密钥 | 目前是应用私有目录下的文件（`device.key`）；计划改为系统安全存储，可加生物识别 | ⏳ |
| 交叉编译 | cargokit + NDK r28.2 编译到 `aarch64-linux-android`，含 TLS | ✅ |

xterm.dart 的来源信誉为中等，维护活跃度待查；渲染全屏 TUI 不正常时的备选是换终端控件。

## 7. 代码与构建

| crate | 内容 | 状态 |
|---|---|---|
| `rd-core` | `wire`（帧）、`noise`（握手/传输/身份）、`link`（连 server）、`e2e`（端到端会话）、`proto`（L3 终端协议）、`account`（账号控制协议）、`client` | ✅ |
| `rd-server` | lib（`serve`、`accounts`、`admin`）+ bin | ✅ |
| `rd-host` | lib（会话、项目、文件、git、策略、状态、`run_forever`）+ bin（`rd-host`、`login`、`devices`） | ✅ |
| `rd-host-ui` | bin：egui 桌面界面，内嵌 `rd-host`；`settings`、`engine`、`env_path`、`fonts`、`app` | ✅ 状态层与设置有测试；界面交互未自动化 |
| `rd-cli` | bin：`smoke`、`account …`，协议验证与账号调试用客户端 | ✅ |
| `rd-app-bridge` | Rust 核心经 flutter_rust_bridge 暴露给 Dart（`RdClient`、账号接口） | ✅ |
| `apps/rd_app` | Flutter App（Android） | ✅ |

| 构建项 | 值 |
|---|---|
| 工具链 | rustup `1.95`，由 `rust-toolchain.toml` 固定；`~/.cargo/bin` 必须在 PATH 前面（Homebrew 的 cargo 是 1.88，不认 `rust-toolchain.toml`，依赖要求 1.89+ 会直接报错） |
| 关键依赖 | snow 0.10.3、axum 0.8.9、tokio-tungstenite 0.30.0、redb 5.0.1、portable-pty 0.9.0、vt100 0.18.1、eframe 0.37、flutter_markdown_plus |
| 依赖锁定 | `Cargo.lock` 把 `parlance` 固定在 0.1.1：eframe 0.37 经 `fontique` 依赖它，0.1.2 要求 rustc 1.96，高于固定的 1.95。**不要随手 `cargo update`**，更新 eframe 前先确认工具链 |
| 目标平台 | `aarch64-apple-darwin`（Mac 宿主机与界面）、`aarch64-unknown-linux-gnu`（RK3588，仅 `rd-host`、`rd-cli`）、`aarch64-linux-android`（App）、`x86_64-unknown-linux-gnu`（VPS，Docker 内构建）；Windows 见 [Windows 宿主机](Windows-Host) |
| VPS 构建 | `scripts/build-server-vps.sh`：Ubuntu 24.04 amd64 容器里编译，glibc 与 VPS 一致。账号功能需要 TLS 客户端（`ring` 含 C 代码），所以不再用 musl 纯 Rust 交叉编译。不要在 VPS 上编译，它内存有限且在跑其他业务 |
| 部署 | `scripts/deploy-server.sh`（基线对比、校验、自动回滚），见 [VPS 部署](Deployment) §9 |
| macOS 界面 | `scripts/package-macos-app.sh` 生成 `RustDev Host.app` 与 zip |
| App | `flutter build apk --release --target-platform android-arm64 --dart-define=RD_SERVER=wss://<域名>/rustdev/ws --dart-define=RD_PIN=<server 公钥>`；构建时写入的地址优先于设备上保存过的设置 |
| 配置文件 | 仓库根的 `server.yaml`（合法 YAML，按 `server`、`resend` 分组）保存服务器信息与第三方凭据，**不进文档与仓库**；进仓库的是不含任何值的模板 `server.yaml.example`。部署与打包脚本经 `scripts/lib/cfg.sh` 读取，`scripts/check-config.sh` 检查是否填全，键的含义见 [VPS 部署](Deployment) §9 |

### Android release 签名

release 包不再用 debug 证书签名。第一次打包前生成一个长期使用的 keystore（**只存本机，绝不入库**：`*.jks`、`*.keystore`、`key.properties` 均已被 `.gitignore` 排除）：

```bash
cd apps/rd_app/android/app
keytool -genkeypair -v -keystore release.jks -alias rustdev \
  -keyalg RSA -keysize 2048 -validity 10000
```

然后在 `apps/rd_app/android/key.properties` 写入（路径相对 `android/app/`）：

```properties
storeFile=release.jks
storePassword=<keystore 密码>
keyAlias=rustdev
keyPassword=<key 密码>
```

`build.gradle.kts` 从该文件读取签名配置；缺文件时任何 `Release` 任务会直接报错，不会静默用 debug 签名。验证签名：

```bash
apksigner verify --print-certs build/app/outputs/flutter-apk/app-release.apk
```

输出里的证书信息应显示上面生成的 keystore，而不是 `Android Debug`。**keystore 丢失后无法给已发布应用升级**，请离线备份。
