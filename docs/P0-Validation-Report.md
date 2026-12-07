# P0 验证报告

> **历史记录。** 本文按时间记录 2026-12-06 前后 P0 至 P3 阶段的验证过程与结果，写完即不再随代码更新。此后协议升到版本 2（`File` 增加 `rev`，新增 `WriteFile`、`Written`）、增加了账号体系、宿主机界面与 Markdown 编辑，并于 2026-12-07 **整体移除了本文记录的配对方式**（令牌、配对窗口、白名单文件、`Allow`、`PairWindow`、`Pair`，协议升到版本 3），文中“只读文件”“仅调试版 APK”“尚未做配对界面”等表述已经过时。**当前的协议、状态与验收以 [设计与协议](Design)、[运营维度验收](Acceptance)、[账号体系](Accounts) 为准。**

§1–§7 为 P0①（链路与端到端加密）：host ⇄ server ⇄ cli 全程本机回环，未连接 VPS。§8 为 P0③（Android 交叉编译）。验证日期 2026-12-06。

## 1. 结论

| 设计假设 | 结果 |
|---|---|
| snow 0.10.3 支持 `Noise_IK` | ✅ 支持（此前未核实） |
| server 只转发密文，看不到明文 | ✅ 抓取 server 转发的全部 Data 载荷，不含已知明文标记 |
| 恶意中继无法冒充宿主机 | ✅ IK 握手因对端不持有宿主机私钥而失败 |
| 第三方无法注入或关闭他人会话 | ✅ 注入 3 个 Data 帧与 1 个 Close 帧后，原会话回显正常 |
| 大于 64KB 的数据可分片往返 | ✅ 200000 字节分 4 片，往返一致 |
| 密文篡改、乱序被拒绝 | ✅ |
| 同一设备重连顶掉旧连接 | ✅ 修复缺陷后通过（见 §3） |

## 2. 测试清单

共 13 项，全部通过，`cargo clippy --workspace --all-targets` 无警告。

| 位置 | 用例 | 验证点 |
|---|---|---|
| `rd-core::wire` | `roundtrip` | 帧编解码往返 |
| | `rejects_bad_input` | 过短、长度不符、版本错误、类型错误、超长载荷均拒绝 |
| `rd-core::noise` | `xx_and_ik_handshake` | 两种模式握手成功，响应方得到发起方真实公钥 |
| | `large_payload_is_chunked_and_roundtrips` | 分片与还原 |
| | `tampered_or_reordered_ciphertext_is_rejected` | 篡改与乱序 |
| | `ik_with_wrong_host_key_fails` | 发起方持有错误的宿主机公钥时第一条消息即失败 |
| | `key_file_roundtrip_and_permissions` | 密钥文件读回一致，权限 0600 |
| `rd-server/tests/relay_e2e.rs` | `echo_through_relay_and_server_sees_only_ciphertext` | 端到端回显；server 不见明文 |
| | `pinned_server_key_mismatch_is_rejected` | server 公钥钉扎 |
| | `rogue_relay_target_cannot_impersonate_host` | 冒充宿主机 |
| | `offline_peer_returns_error` | `peer offline`、`bad destination` |
| | `non_participant_cannot_inject_or_close` | 第三方注入 |
| | `reconnect_replaces_old_connection` | 重连顶替 |

## 3. 测试发现的缺陷

| 项 | 内容 |
|---|---|
| 现象 | 同一设备重连后，旧连接的接收通道不关闭，旧 socket 一直挂着 |
| 根因 | 旧连接的处理任务自己持有 `tx` 克隆用于回复，路由表替换后通道仍有发送端存活，`rx.recv()` 永不返回 `None` |
| 影响 | 宿主机断网后重连，半开的旧连接残留，占用资源且状态不一致 |
| 修复 | 路由表条目增加 `kill: Notify`，被顶掉时显式通知旧任务退出，并关闭其上的全部会话 |
| 回归 | `reconnect_replaces_old_connection` |

## 4. 二进制冒烟测试

三个二进制在 `127.0.0.1` 上各自独立运行，host 使用 `--allow` 白名单与 `--pin` 钉扎。

| 场景 | 结果 |
|---|---|
| 已授权设备发送"你好 rustdev" | 收到回显 |
| 未授权设备 | host 日志 `is not allowed`，客户端报 `peer closed the connection` |
| 钉扎错误的 server 公钥 | `server key does not match pinned key` |
| 目标宿主机不在线 | `server: peer offline` |
| 密钥文件权限 | 全部 `-rw-------` |

## 5. 环境发现

| 项 | 内容 |
|---|---|
| Homebrew `rustc` 1.88 | 过旧，依赖 `aes` 要求 1.89 以上；已用 `rust-toolchain.toml` 固定 rustup 的 1.95 |
| Android SDK | 可用，`ANDROID_HOME` 已设置 |
| Android NDK | 原缺失；已安装 r28.2（`28.2.13676358`），见 §8 |
| Flutter / adb | 已安装 |

## 6. 遗留缺口

| 缺口 | 影响 | 计划 |
|---|---|---|
| host 只做回显，无 PTY | 无法真正操作终端 | P0② |
| 无 TLS | 只能 `ws://`，不能上公网 | P1，部署前必须完成 |
| 无心跳、无空闲超时 | 半开连接靠 TCP 超时才清理 | P1 |
| server 不校验配对关系 | 靠 host 白名单兜底，server 层无防骚扰 | P1 |
| 无限流 | 恶意设备可刷帧 | P1 |
| 慢消费者关闭逻辑无压力测试 | 逻辑存在，行为未被量化 | P1 |
| 未对帧解码做模糊测试 | 解析面未被系统性验证 | P1 安全评审时做 |

## 7. 复现

```bash
export PATH="$HOME/.cargo/bin:$PATH"   # 必须使用 rustup 工具链
cd <仓库根目录>
cargo test --workspace
cargo clippy --workspace --all-targets
```

手动联调：

```bash
cargo build --workspace
target/debug/rd-server --bind 127.0.0.1:18443 --key /tmp/rd/server.key   # 打印 server 公钥
target/debug/rd-host --server ws://127.0.0.1:18443/ws --key /tmp/rd/host.key --pin <server 公钥> --allow <客户端公钥>
target/debug/rd-cli echo --server ws://127.0.0.1:18443/ws --host <host 公钥> --key /tmp/rd/cli.key --pin <server 公钥> 你好
```

客户端公钥在 `rd-cli` 首次运行时打印；首次运行可用任意 `--host` 值，目的只是生成密钥。

## 8. P0③ Android 交叉编译

### 8.1 环境搭建

| 项 | 做法 |
|---|---|
| 命令行工具 | `brew install --cask android-commandlinetools`（cask 校验下载校验和），并在 SDK 目录建符号链接 `$ANDROID_HOME/cmdline-tools/latest` 指向 Homebrew 安装位置，使 Flutter 能找到 `sdkmanager` |
| NDK | `sdkmanager --sdk_root=$ANDROID_HOME "ndk;28.2.13676358"`，与本机 Flutter 3.38.3 默认的 `ndkVersion` 一致，Gradle 不会再另外下载。安装时关闭标准输入，防止自动同意许可；NDK 受已接受的 `android-sdk-license` 覆盖，未新增任何许可接受 |
| Rust 目标 | `rustup target add aarch64-linux-android`（工具链 1.95） |
| 构建工具 | `cargo install cargo-ndk`（4.1.2） |

### 8.2 结果

| 项 | 结果 |
|---|---|
| `rd-core` → `aarch64-linux-android` | ✅ snow、tokio、tokio-tungstenite 均通过 |
| `rd-core --features tls` → `aarch64-linux-android` | ✅ rustls（ring 后端）+ webpki-roots 通过，无 C 依赖问题 |
| 本机 `cargo test --workspace`、`clippy` | ✅ 13 项通过，无警告 |
| flutter_rust_bridge 把 Rust 字节流作为 Dart `Stream` 暴露 | ⏳ 未做，需要 Flutter 工程与 Android 设备或模拟器 |

TLS 选型：根证书内置（不依赖系统证书库），密码后端选 `ring`。rustls 文档称 ring 后端"在更多平台上更易构建"，aws-lc-rs 在部分平台更难构建。rustls 对 ring 标了弃用，理由是不支持后量子算法；本项目 TLS 只保护到 server 的一跳元数据，内容由 Noise 端到端加密，因此不影响安全目标，已在代码注释中说明。

### 8.3 未验证与新发现

| 项 | 说明 |
|---|---|
| wss 实连 | 尚未对真实 TLS 服务端连过；需部署 VPS 后验证证书链与内置根证书 |
| 真机 / 模拟器 | `adb devices` 为空，P0③ 后半（frb 通桥）与终端体验无法验证 |
| Flutter 构建条件 | `flutter doctor` 要求 Android SDK 36 与 Build-Tools 28.0.3（本机为 35），并报告许可未接受；这是 Flutter 应用层面的要求，不影响 Rust 交叉编译 |
| Xcode | 模拟器运行时列表获取失败；当前先做 Android，不处理 |

### 8.4 复现

```bash
export PATH="$HOME/.cargo/bin:$PATH"
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/28.2.13676358"
cd <仓库根目录>
cargo ndk -t arm64-v8a build -p rd-core --features tls
```

## 9. 真实服务器联调（环回 + SSH 隧道）

### 9.1 服务器约束

| 项 | 内容 |
|---|---|
| 登录 | 证书（密钥）登录，`~/.ssh/config` 中配有 SSH 别名，已验证可用 |
| 系统 | Ubuntu 24.04.3，**x86_64**，2 核，3.6GiB 内存（可用约 2.5GiB） |
| 已有占用 | 80、443 被现有服务占用；另有数据库、缓存、容器与面板自带的服务等 |
| 业务性质 | 家目录含数据库备份与业务数据文件，应视为承载真实业务，尽管 `server.yaml` 标注为"测试服务器" |
| 防火墙 | ufw 启用，Fail2Ban 运行；云安全组无法通过 SSH 修改 |

红线：不改动现有服务与其配置，不在服务器上编译，不开放新的公网端口（未经用户确认）。

### 9.2 做法

| 步骤 | 内容 |
|---|---|
| 编译 | 本机交叉编译 `x86_64-unknown-linux-musl` 静态二进制（3.9MB） |
| 部署位置 | 服务器家目录下独立目录 `~/rustdev/`，仅存放二进制、`server.key`、日志 |
| 监听 | 仅 `127.0.0.1:18443`，部署前先检查端口未被占用 |
| 访问 | 本机 `ssh -L` 隧道；本机 `rd-host` 与 `rd-cli` 经隧道连远端 `rd-server` |
| 收尾 | 脚本带清理逻辑，结束后停掉远端进程并释放端口，不留常驻服务 |

### 9.3 结果

| 验证项 | 结果 |
|---|---|
| 跨架构：x86_64 Linux server ⇄ arm64 macOS 的 host 与 cli | ✅ 端到端回显成功 |
| 钉扎 server 公钥 | ✅ 正确公钥连得上；错误公钥被拒绝 |
| 断开隧道后 host 自动重连 | ✅ 退避 1s → 2s → 4s，隧道恢复后自动重连，重连后回显成功 |
| 远端 `rd-server` 资源占用 | RSS 约 2.4MB，CPU 近 0 |
| 现有业务影响 | 无：只新增一个环回监听进程，结束后端口释放，原监听端口数量不变 |

### 9.4 未覆盖

| 项 | 说明 |
|---|---|
| 公网 `wss://` | 尚未暴露，证书链与内置根证书未实测；需用户决定暴露方式（见 [路线图](Roadmap) §4 第 2 项） |
| 长时间运行 | 仅数分钟，未做 soak 测试 |
| 并发与压力 | 未做 |

## 10. P0② 会话守护与重连还原

### 10.1 方案变更

原方案：回放最近输出的缓冲区，并对 PTY 触发 resize 让程序自行重绘。该方案依赖"程序收到 SIGWINCH 会重绘"，属推断，且回放截断的转义序列会产生乱码。

新方案：host 端用 `vt100` 终端状态机实时解析 PTY 输出，挂接时直接下发当前整屏的还原序列。不依赖程序行为；慢客户端被丢弃后重新挂接即得到最新整屏，不会失步。

### 10.2 实现

| 模块 | 内容 |
|---|---|
| `rd-host::session::Session` | PTY 与子进程；阻塞读取放在独立线程；解析器与订阅者表同一把锁；`attach` 在锁内同时取快照并登记订阅 |
| `SessionManager` | 创建、查询、列出、移除会话 |
| 订阅者队列 | 每个订阅者独立有界队列（256）；满则丢弃该订阅者，PTY 读取不受影响 |
| 环境变量 | 注入 `TERM=xterm-256color`、`COLORTERM=truecolor` |
| 退出处理 | 读到 EOF 后回收子进程并记录退出码；退出后的会话仍可挂接，得到最后一屏与退出码 |

### 10.3 自动化测试（10 项，`crates/rd-host/tests/session.rs`）

| 用例 | 验证点 |
|---|---|
| `output_streams_and_term_env_is_set` | 输出流到客户端；`TERM` 正确 |
| `input_reaches_the_process` | 输入到达进程 |
| `session_survives_detach_and_snapshot_has_output_produced_while_away` | 无人连接 3 秒后进程仍在，重连快照含断开期间的输出 |
| `fullscreen_app_is_restored_exactly_after_reattach` | 用真实 `less`：重连快照喂给全新终端，屏幕文本、光标位置、备用屏幕状态均与一直在线的参照终端一致；重连后继续操作，第三次重连仍一致 |
| `screen_mode_follows_the_program_into_and_out_of_the_alternate_screen` | 程序进入、退出备用屏幕后，快照让客户端处于正确的屏幕模式 |
| `resize_reaches_the_process` | resize 真正传到进程（`stty size` 观测到 30 100） |
| `slow_consumer_is_dropped_without_blocking_the_session` | 4MB 洪流下不读取的订阅者被丢弃，快速订阅者仍能看到结尾 |
| `exit_is_reported_live_and_to_late_attachers` | 退出事件与退出码，包括退出后才挂接 |
| `kill_terminates_the_session` | 终止会话 |
| `manager_lists_and_removes` | 管理器 |

### 10.4 测试发现的缺陷

| 项 | 内容 |
|---|---|
| 现象 | 快照还原了屏幕内容与光标，但客户端没有进入备用屏幕 |
| 根因 | `vt100` 的 `state_formatted` 只含内容与输入模式，不含进入或离开备用屏幕的序列（读源码确认） |
| 影响 | 全屏程序会画在主屏幕上，退出后冲掉用户原有的主屏幕内容 |
| 修复 | 快照前缀显式输出 `ESC[?1049h`（备用屏幕）或 `ESC[?1049l`（主屏幕） |
| 回归 | 上述 `fullscreen_app…` 与 `screen_mode_follows…` |

### 10.5 真实 CLI 验证

工具：`cargo run -p rd-host --example restore_check -- <程序>`。在 40×120 的 PTY 中启动，参照终端一直在线；对比为逐单元格（内容、前景色、背景色、粗体、暗淡、斜体、下划线、反显），空单元格与空格视为相同。不向程序发送任何输入，在临时目录运行并在结束后清理。

| 程序 | 屏幕类型 | 无间隙对照（快照 + 后续输出 vs 完整输出流） | 断开 2 秒后重连 | 换尺寸 30×90 后重绘并再次重连 |
|---|---|---|---|---|
| claude | 主屏幕（内联渲染） | 差异 0 | 差异 0 | 程序按新宽度重新折行；差异 0 |
| codex | 备用屏幕 | 3 次运行均差异 0 | 差异 0 | 程序重绘；差异 0 |
| less | 备用屏幕 | 差异 0 | 差异 0 | 差异 0 |

排查记录：codex 在早先的检查版本里"断开 2 秒后重连"出现过 12 个单元格差异，位置固定在状态栏右侧（`⚠` 之后，计数 1 与 2 且文字错开 1 列）。怀疑为程序在无人观察的 2 秒内自行更新。为避免凭猜测下结论，增加了"无间隙对照"：参照终端保持在线，同时新挂接一个订阅者，两边同时接收后续输出，3 次运行差异均为 0。这排除了快照缺陷，也说明此前的差异来自程序自身的真实更新。

要点：claude 使用内联渲染而非备用屏幕，这类程序恰好是"回放历史字节"方案最容易出错的，快照方案对它没有问题。

### 10.6 副作用与限制

| 项 | 说明 |
|---|---|
| codex 守护进程 | 启动 codex 会拉起 `app-server-daemon` 后台进程，PTY 会话结束后它仍在运行；属本机 codex 安装的共享组件，未处理 |
| 信任目录提示 | claude 在陌生目录会先问是否信任该文件夹；P1 的工具注册表需要决定是否预先配置 |
| 滚动历史 | 快照只含当前可见屏幕；对 claude 这类内联渲染程序，挂接前已滚出屏幕的内容不会在客户端出现 |
| 尺寸策略 | 多个客户端同时挂接时，以最后挂接者的尺寸为准 |
| 未接入链路 | 会话尚未接入 `rd-host` 的端到端连接，目前仅库与测试；下一步定义 L3 协议并接入 |

## 11. Android 环境与设备（2026-12-06）

| 项 | 内容 |
|---|---|
| 许可 | 用户明确授权后，由我接受 Android SDK 许可（`sdkmanager --licenses` 与 `flutter doctor --android-licenses`） |
| SDK | Android SDK 35、36；Build-Tools 28.0.3、35.0.0；NDK r28.2；platform-tools 37.0.1 |
| 命令行工具 | 先前用符号链接指向 Homebrew 目录，导致 `sdkmanager` 把 Homebrew 目录当作 SDK 根、Flutter 误判许可未接受；改为把工具真实拷入 SDK 目录后解决 |
| `flutter doctor` | Flutter 3.38.3、Android toolchain 均 ✓；Xcode 项报错（模拟器运行时），属 iOS，暂不处理 |
| 设备 | iPlay 50 mini Pro；Android 13（API 33）；主 ABI `arm64-v8a`（另支持 32 位 `armeabi-v7a`）；1200×1920；`adb` 已授权 |
| 结论 | Rust 目标 `aarch64-linux-android` 与设备 ABI 一致，无需 32 位目标 |

## 12. L3 终端协议与全栈测试

### 12.1 新增

| 模块 | 内容 | 测试 |
|---|---|---|
| `rd-core::proto` | `ClientMsg` / `HostMsg`；`MsgConn` 在 Noise 分片上做长度前缀与重组，`recv` 取消安全（可放进 `select!`） | 2 项 |
| `rd-host::config` | 工具注册表，来自内置与可选 `toml`；校验工具名与程序非空 | 4 项 |
| `rd-host::handler` | 终端协议处理：新建、挂接、摘除、输入、改尺寸、终止、列表；订阅通道被关闭时自动重新挂接并下发新快照 | 见下 |
| `rd-host::serve_link` | 链路主循环与白名单；会话管理器由调用方持有，链路重连后会话依然存在 | 见下 |

### 12.2 全栈集成测试（8 项，`crates/rd-host/tests/protocol_e2e.rs`）

真实 server（进程内）、真实 host、真实 PTY、完整 Noise 链路。

| 用例 | 验证点 |
|---|---|
| `session_survives_client_disconnect_and_can_be_reattached` | 不发 Detach 直接断开；换一条连接后会话仍在，重新挂接得到整屏并继续输入 |
| `unlisted_device_is_rejected` | 不在白名单的设备被拒绝，白名单内设备正常 |
| `bad_requests_get_errors_not_crashes` | 未知工具、不存在的 cwd、未挂接就输入、不存在的会话、重复 Hello 均返回错误而不崩溃；工具列表不含未登记项 |
| `wrong_protocol_version_is_refused` | 版本不符被拒绝 |
| `kill_is_reported_as_exit` | 终止后收到 `Exited` |
| `resize_reaches_the_remote_program` | 改尺寸后远端 `stty size` 为 33 111 |
| `snapshot_larger_than_one_noise_chunk_is_reassembled` | 500×300 屏幕的快照超过 100KB，跨多个 Noise 分片重组无误 |
| `slow_client_under_flood_recovers_by_reconnecting` | 6MB 洪流下客户端不读：3 次运行均走"连接被 server 关闭"路径，重连并重新挂接后画面完整 |

### 12.3 结论

L3 终端协议与会话守护已接入端到端链路并通过全栈测试。全仓库测试与 clippy 通过。尚未做的 P1 项见 [路线图](Roadmap)。

## 13. P0③ 真机验证：Flutter + Rust 核心（闸门）

### 13.1 结论

**闸门通过，Android 端走 Rust 核心（R1）成立。** 在 iPlay 50 mini Pro（Android 13，arm64-v8a）上，Dart 经 flutter_rust_bridge 调用 `rd-core`，端到端连接 Mac 上的 server 与 host，在 host 的真实 PTY 里执行命令，并在主动断开后用全新连接重新挂接，屏幕状态得到还原。

### 13.2 搭建

| 项 | 内容 |
|---|---|
| 工程 | `apps/rd_app`（Flutter，仅 Android，包名 `dev.rustdev.rd_app`）；桥接 crate `crates/rd-app-bridge` 已加入 workspace |
| 桥接 API | `RdClient.connect(params)` → 客户端；`client.events()` → `Stream<HostEvent>`；同步方法 `newSession / attach / detach / input / resize / kill / listSessions / listTools / close` |
| Dart 封装 | `lib/remote_terminal.dart`：把事件喂给 xterm 的 `Terminal`，回传输入与尺寸；UTF-8 流式解码，防止多字节字符被分片截断；意外断线后指数退避自动重连并重新挂接原会话 |
| 公共连接函数 | `rd_core::client::connect_host`，供桥接层、cli、测试共用 |
| 联调方式 | `adb reverse tcp:18443 tcp:18443`，让平板经 USB 访问 Mac 上的 server，不依赖 Wi-Fi |

### 13.3 真机测试（`integration_test/remote_terminal_test.dart`）

| 步骤 | 结果 |
|---|---|
| Dart 调用 Rust（模板自带测试） | ✅ 返回 `Hello, Tom!` |
| 连接、握手、取工具列表 | ✅ 工具列表含 `sh` |
| 新建会话并输入 `echo hi-$((6*7))` | ✅ xterm 缓冲区出现 `hi-42` |
| 主动 `close()`，用新连接重新连接并列出会话 | ✅ 原会话仍在运行 |
| 重新挂接 | ✅ 快照还原出 `hi-42` |
| 重连后继续输入 | ✅ 出现 `again-2`，终端内容连续保留两次命令的输出 |

### 13.4 构建中遇到的问题与根因

| # | 现象 | 根因 | 处理 |
|---|---|---|---|
| 1 | cargokit 编译报 `E0463: can't find crate for core` | rustup 的 `stable` 工具链停在 1.88.0（2025 年 9 月安装），依赖 `aes` 要求 1.89 以上 | `rustup update stable` → 1.100.1。cargokit 只接受 `stable / beta / nightly`，无法指向仓库固定的 1.95 |
| 2 | 更新后同样报 `E0463` | **Gradle 守护进程的 PATH 里 `/opt/homebrew/bin` 在前**，此时 `rustup run stable cargo` 解析到 Homebrew 的 cargo 与 rustc（1.88，无 Android 标准库）。缓存的 `.rustc_info.json` 里是 `/opt/homebrew/Cellar/rust/1.88.0`，据此确认 | 修改仓库内的 `apps/rd_app/rust_builder/cargokit/gradle/plugin.gradle`：给 cargokit 的 exec 把 `~/.cargo/bin` 放到 PATH 最前。只影响本仓库，不动全局环境。**该文件来自 frb 模板，重新执行 `integrate` 会覆盖，需重新打补丁** |
| 3 | 联调栈启动后 host 报 `--pin must be hex` | 脚本只睡 1 秒就读 server 公钥，新编译的二进制首次启动较慢，读到空值，`--pin` 吃掉了下一个参数 | 改为循环等待日志出现并校验公钥长度 |
| 4 | frb codegen 报缺 `cargo expand`、缺 `freezed` | 固定的 1.95 装不了新版 cargo-expand（要求 1.96+）；带数据的枚举需要 freezed | 用 `stable` 安装 cargo-expand；添加 `freezed`、`freezed_annotation`、`build_runner` |
| 5 | 带 `StreamSink` 参数的函数无法同时返回客户端对象 | frb 把此类函数翻译成只返回 `Stream` | 改为两步：`connect()` 返回客户端，`events()` 返回事件流；取流前发出的命令在队列里等待，不丢 |

### 13.5 副作用与限制

| 项 | 说明 |
|---|---|
| 全局影响 | `rustup update stable`（1.88 → 1.100.1）：仓库之外的默认 Rust 也随之变新。Homebrew 的 rust 1.88 未改动 |
| 联调模式 | host 以 `--allow-any` 运行，仅用于本机回环联调，不得用于对外部署 |
| 未验证 | 意外断线后的自动重连（逻辑已写，未在真机上断网验证）；`wss://`；锁屏与后台恢复；UI 界面（本轮只验证核心逻辑，尚无界面） |

## 14. App 界面真机验证（截图）

设备：iPlay 50 mini Pro（横屏 1920×1200）。流程用 `adb` 模拟点击，逐步截屏确认；联调栈跑在 Mac 上，经 `adb reverse` 访问。

### 14.1 已验证

| 步骤 | 结果 |
|---|---|
| 启动 | 连接页渲染正常；参数由 `--dart-define` 预填；本机公钥显示并可复制 |
| 点击连接 | 进入会话页，状态"已连接"；**此前集成测试留下的 `sh #1` 仍在宿主机上运行**（0 个客户端挂接），说明会话跨应用启动存活 |
| 新建会话 | 弹出工具列表：claude、codex、sh、shell |
| `sh` 会话 | 终端渲染、状态灯、快捷键栏正常；软键盘弹出后快捷键栏紧贴其上方 |
| 快捷键 | `^C` 放弃当前行并出现新提示符；`y n / - \|` 被正确输入；点击 Ctrl 后按钮高亮为蓝色（已武装） |
| 真实 `claude` | 信任文件夹提示、蓝色高亮选项 `❯ No, exit`、底部提示全部正确渲染 |
| 会话结束 | claude 因目录未被信任退出，应用显示红色条"会话已结束，退出码 1"，带下划线的文字样式正确 |
| 返回会话列表 | 触发 detach，会话保留 |
| 键盘切换按钮 | 收起后终端占满屏幕高度，PTY 随之调整尺寸 |
| 回归 | `integration_test/remote_terminal_test.dart` 仍通过（`hi-42`、`again-2`） |

### 14.2 发现的问题

| 问题 | 说明 | 处理 |
|---|---|---|
| 软键盘占掉大半屏幕 | 横屏平板上终端仅剩约 8 行，顶部文字被截断 | 已加键盘切换按钮；后续考虑默认不自动弹出键盘 |
| `adb input text` 被拼音输入法合成汉字 | 平板装的是拼音输入法，`hello-from-tablet` 被当作拼音。不是应用缺陷；同时说明中文输入与宽字符渲染在终端里正常 | 自动化改用快捷键栏按钮，不经过输入法 |
| 未点"信任"按钮 | 避免修改本机家目录的 claude 信任配置 | 无 |

### 14.3 未验证

| 项 | 说明 |
|---|---|
| 锁屏与后台恢复 | 未测 |
| 发布版构建 | 仅构建了调试版；主清单已补 `INTERNET` 权限 |
| 竖屏布局 | 仅测了横屏 |

## 15. 断网自动重连（真机验证）

### 15.1 方法

终端页里先输入标记 `yn`，然后在 Mac 上杀掉 `rd-server`（host 进程与会话不动），连续截屏观察应用；再重新启动 server（沿用同一密钥，钉扎仍有效），观察应用与 host 能否自动恢复。

### 15.2 结果

| 阶段 | 结果 |
|---|---|
| server 被杀 | 应用状态灯变为橙色"重连中"，终端内容保留 |
| 重连期间 | host 按 1s → 2s → 4s → … → 30s 退避重试；应用同样退避 |
| server 恢复 | host 重新连上；应用自动重连并重新挂接原会话，状态灯回到绿色"已连接" |
| 画面 | 重连后终端里的 `RD> yn` 由快照还原 |

### 15.3 测试发现的缺陷

| 项 | 内容 |
|---|---|
| 现象 | 断开瞬间屏幕被一块浅灰色铺满，显示 `AnyhowException(WebSocket protocol error: Handshake not finished)` 和二十多行 Rust 回溯，几秒后消失，看起来像崩溃 |
| 排查 | 先查设备日志，没有任何未捕获异常，说明不是崩溃；用截屏平均亮度逐帧判断，只有断开那一帧是浅色；再回到代码对照：深色主题下 SnackBar 的底色正是浅灰，而 `lastError` 里装的是整段异常文字，被直接放进了会话页的 SnackBar |
| 根因 | ① 异常文字未压缩，回溯铺满屏幕；② `_onClosed` 先写 `lastError`、后改状态，监听者触发时状态还不是"重连中"，没能被"重连中不弹提示"的规则过滤 |
| 修复 | `shortError()`：去掉 `AnyhowException(` 前缀，只保留第一行，限制 160 字符；会话页在"重连中"时不弹提示；`_onClosed` 先改状态再写错误 |
| 验证 | 修复后重复同一场景，断开后连续 8 帧均为深色；仍有一条单行的 `link closed`（由写入顺序造成，已在之后的代码里修正，该最后一处修正仅通过静态检查，未再装机复测） |
| 教训 | 对用户可见的错误文字必须压缩；用截屏做自动化判断时，亮度检查能快速区分"正常终端"与"异常覆盖层" |

### 15.4 仍未验证

| 项 | 说明 |
|---|---|
| 锁屏与后台恢复 | 未测 |
| 真实网络切换（Wi-Fi 与 4G） | 联调经 USB，未涉及 |
| `wss://` 公网 | 需部署 VPS 后验证 |

## 16. server 加固与配对（部署闸门 G1–G5）

### 16.1 新增

| 模块 | 内容 |
|---|---|
| `rd-core` | 帧类型 `Allow`、`PairWindow`；消息 `Pair`、`Paired`（追加在枚举末尾，不改变既有编码）；链路自动心跳；`client::pair_host` |
| `rd-server` | `Limits` 结构（默认即生产严格值）；配对校验与窗口；`IpLimiter`；未认证握手信号量；空闲超时；单设备路由配额；`--allow-unpaired` 仅供开发 |
| `rd-host` | `policy` 模块：设备白名单（落盘、原子替换、权限 0600）、一次性令牌 `Pairing`；`HostState`；连上 server 时重新声明已配对设备；`--pair`、`--devices`、`SIGUSR1` |
| `rd-app-bridge` | `pair_host`、`parse_pairing_link`（解析并校验 `rustdev://pair?…`） |

### 16.2 测试（新增 27 项，全仓库共 60 项）

| 位置 | 用例数 | 覆盖 |
|---|---|---|
| `rd-server::tests`（单元） | 2 | `client_ip` 只在环回时信任代理头；`IpLimiter` 并发与速率 |
| `rd-server/tests/hardening.rs` | 10 | 配对放行与拒绝、`Allow` 只能授给发送者、窗口开关与过期与上限、host 掉线关窗、空闲关闭与 Ping 保活、路由配额、握手名额、429 与代理头区分、并发连接上限 |
| `rd-host::policy::tests` | 5 | 默认拒绝、落盘与重读、坏行跳过、令牌单次有效与猜错作废、过期与重开 |
| `rd-host/tests/protocol_e2e.rs`（新增 4 项） | 4 | 严格 server 上的完整配对流程、猜错令牌、连续猜错使窗口作废、**host 重启加全新 server 后无需重新配对** |
| `rd-app-bridge` | 2 | 配对链接解析与拒绝畸形输入 |

稳定性：`hardening.rs` 与 `protocol_e2e.rs` 各连续运行 3–5 次，结果一致。

### 16.3 变异检查

只有测试在防护被破坏时会失败，才说明它真的在检验防护：

| 变异 | 结果 |
|---|---|
| 把配对校验改成恒通过 | `hardening.rs` 10 项中 5 项失败 |
| 关闭按 IP 并发上限 | `ip_limiter_caps_concurrency_and_rate` 失败 |

两处均已还原，还原后全部通过。

### 16.4 编译器抓到的遗漏

新增 `HostMsg::Paired` 后，`rd-app-bridge` 里对 `HostMsg` 的穷尽匹配编译失败。已补上并把配对能力接入桥接层。这说明桥接层对协议枚举的"穷尽匹配"是个有价值的安全网，不要用通配分支绕过它。

### 16.5 与设计的差异与限制

| 项 | 说明 |
|---|---|
| 无二维码 | 宿主机打印配对链接，App 粘贴；扫码是输入方式，后续再做 |
| 无人工确认 | 一次性令牌本身即授权，见 [设计与协议](Design) §5 |
| 设备管理 | 删除设备要手工编辑 `.devices` 文件；没有命令行工具 |
| server 侧撤销 | host 删除设备后，server 内存里的配对关系要到 server 重启才清除；无害，因为 host 才是最终裁决者 |
| 令牌暴力破解 | 128 位令牌加每窗口 5 次猜测上限，理论上不可行；窗口开着的这段时间，server 仍会把陌生设备路由到 host，这部分暴露面由 IP 限流与握手名额约束 |
| `rd-cli` | 尚无 pair 子命令 |

## 17. VPS 部署与公网验证

详见 [VPS 部署](Deployment) §8。要点：server 部署到 VPS，由 systemd 管理并带资源上限；nginx 新增一个精确匹配的扩展文件，不改主配置；部署前后现有业务逐项对比一致；经 `wss://` 完成配对、执行命令、拒绝陌生设备与令牌复用、拒绝错误钉扎。

### 17.1 测试发现

| 项 | 内容 |
|---|---|
| `rd-cli` 过期 | `rd-cli` 仍是回显阶段的实现，与 L3 协议对不上，直到本轮才被发现（没有任何测试覆盖它）。已重写为 `pair` 与 `smoke` 两个子命令 |
| curl 默认走 HTTP/2 | 用它测 WebSocket 升级得到 400，容易误判为 nginx 配置有问题；WebSocket 升级只存在于 HTTP/1.1，改 `--http1.1` 后返回 101 |
| 本机 DNS 被代理接管 | 域名在本机解析为假 IP（198.18.x.x），但 TCP 与 TLS 仍可连通；内置根证书校验通过 |

## 18. 平板经公网配对并使用（真机）

### 18.1 做了什么

| 项 | 内容 |
|---|---|
| 连接页 | 粘贴宿主机打印的配对链接 → `parse_pairing_link`（Rust 解析与校验）→ `pair_host` → 保存连接信息 → 连接。成功后清空链接，令牌已用掉 |
| 路径 | 平板 → Wi-Fi → 公网 → `wss://<域名>/rustdev/ws`（nginx）→ VPS 上的 rd-server ← 出站连接 ← Mac 上的 rd-host。**没有使用 `adb reverse`**（测试前已移除），平板能直接 ping 通域名，延迟约 17ms |
| 前置 | 全新安装（先卸载），模拟首次使用；对 host 发 `SIGUSR1` 重新打开配对窗口 |

### 18.2 结果

| 步骤 | 结果 |
|---|---|
| 连接页渲染，链接预填，按钮可用 | ✅ |
| 点"配对并连接" | ✅ Mac host 日志：`unknown device … during pairing window` → `paired` → `connected`；VPS server 日志：该设备上线、下线（配对连接）、再上线（正常连接） |
| 会话页 | ✅ "已连接"，并列出此前 smoke 测试留下的已结束会话 |
| 新建 `sh` 会话，用快捷键栏输入 | ✅ 终端显示 `RD> yn/-\|` |
| **Android 上 TLS 根证书校验** | ✅ 内置根证书（webpki-roots + ring）校验通过 VPS 的证书链，此前仅在 macOS 上验证过 |

### 18.3 仍未验证

| 项 | 说明 |
|---|---|
| 锁屏与后台恢复 | 未测 |
| 蜂窝网络（4G/5G） | 仅测了 Wi-Fi |
| 发布版 APK | 仅调试版 |
| 配对链接的手动粘贴 | 测试用 `--dart-define` 预填，没有测真实粘贴操作 |

## 19. 项目、文件与 git

### 19.1 新增

| 模块 | 内容 | 测试 |
|---|---|---|
| `rd-core::proto` | `ListProjects`、`ListDir`、`ReadFile`、`GitStatus`、`GitDiff`、`NewSessionInProject` 及应答（追加在枚举末尾） | — |
| `rd-host::files` | 路径解析与敏感名单、目录列表、文件读取 | 6 项 |
| `rd-host::projects` | 在根目录下发现项目、解析项目 ID、并发取 git 摘要 | 3 项 |
| `rd-host::git` | 通过 `git` 命令读取状态与 diff，带超时与输出上限 | 5 项 |
| `rd-host::handler` | 接入上述消息；文件操作放进阻塞线程 | 全栈 2 项 |
| `rd-app-bridge` | 对应的事件与方法 | — |
| App | 项目列表、项目详情（文件、改动）、文件查看器、diff 着色、"在此启动" | 真机截图 |

### 19.2 测试亮点

| 用例 | 验证点 |
|---|---|
| `rejects_traversal_absolute_and_nul` | `..`、`src/../..`、绝对路径、NUL、`main.rs/../../../x` 均被拒绝 |
| `rejects_symlinks_that_escape_the_project` | 指向项目外文件、父目录、`/etc` 的符号链接均被拒绝；指向项目内部的链接允许 |
| `sensitive_names_are_denied_even_through_symlinks` | 名为 `innocent-name` 但指向 `.env` 的链接也被拒绝；同时检查不误伤 `environment.rs`、`keyboard.rs`、`.gitignore`、`.github` |
| `finds_repos_up_to_depth_three_and_skips_noise` | 深度 3 可发现、深度 4 不扫；跳过 `node_modules`、`target`、隐藏目录；仓库内部的嵌套仓库不单列 |
| `resolve_accepts_known_projects_and_rejects_everything_else` | `0:../outside`、`0:/etc`、`1:app`、`-1:app`、指向外部仓库的符号链接等 10 种非法 ID 均被拒绝 |
| `malicious_repo_config_cannot_run_commands` | **构造两个陷阱**（外部 diff 驱动、fsmonitor 钩子，都会创建标记文件）；测试先确认"不带防护的 git 确实会触发陷阱"，再确认我们的调用不触发 |
| `projects_files_and_git_end_to_end_and_hostile_inputs_are_refused` | 完整流程加 **16 种恶意请求**，全部返回错误，且错误文字里不含宿主机绝对路径 |

### 19.3 变异检查

| 变异 | 结果 |
|---|---|
| 去掉 `core.fsmonitor=false` | 恶意仓库测试失败：fsmonitor 钩子被执行 |
| 去掉 `--no-ext-diff` 与 `--no-textconv` | 恶意仓库测试失败：外部 diff 驱动被执行 |

这说明这些参数不是多余的：没有它们，不可信仓库的配置确实能在我们的 git 调用里执行任意命令。两处均已还原。

### 19.4 测试中发现的问题

| 项 | 内容 |
|---|---|
| 测试数据 | 项目里放了一个没加入 git 的 `.env`，它作为未跟踪文件让项目正确地显示为"有改动"，与我对"干净仓库"的预期矛盾。改为把 `.env` 写进 `.gitignore`（符合真实项目） |
| 时序假设 | 发出 `Detach` 后，在途的终端输出可能先于 `Detached` 到达；测试改为读到 `Detached` 为止 |
| 编译器与分析器 | 新增协议消息后，`handler.rs` 的 Rust 穷尽匹配与 `remote_terminal.dart` 的 Dart 穷尽 `switch` 都编译失败，逼着我处理每个新消息 |
| 过期文档 | 在平板上用刚做好的文件查看器打开当时的文档索引 `docs/README.md`（现已改为 wiki 首页 `Home.md`），发现 [VPS 部署](Deployment) 一行仍写"（待批准）"，而部署早已完成。已修 |

### 19.5 真机验证（平板，经公网 wss）

| 步骤 | 结果 |
|---|---|
| 连接页 | 已有保存的连接时，"连接"主按钮置顶，不再被配对表单挤到屏幕下方 |
| 项目列表 | 在真实项目目录下发现数十个项目，显示名称、分支、"● 有改动"、最近提交摘要与相对时间；按最近提交排序 |
| 没有任何提交的仓库 | 正确显示，只有"有改动"，无分支与提交信息 |
| 文件标签 | 目录在前、文件带大小、"在此启动"按钮 |
| 改动标签 | 显示 `git status` 原文；没有已跟踪改动时给出提示 |
| 目录下钻与文件查看器 | 中文与等宽字体渲染正确，长行可横向滚动 |

### 19.6 未验证与限制

| 项 | 说明 |
|---|---|
| 在平板上"在此启动" | 全栈测试已验证工作目录正确（`pwd` 输出项目路径），平板上未实操 |
| diff 着色的真机效果 | 测试的仓库没有已跟踪改动，没看到着色；单元层面只验证了文本内容 |
| 大仓库性能 | 真实目录下列表在数秒内返回，未做量化；超大仓库的 `git status` 可能触及 10 秒超时 |
| 权限粒度 | 所有已配对设备有相同的读取权限 |

## 20. Linux arm64 构建、设备管理与锁屏

### 20.1 交叉编译

| 方案 | 结果 |
|---|---|
| 本机直接 `cargo build --target aarch64-unknown-linux-musl` | ✗ `ring`（TLS 密码库）含 C 与汇编，需要目标平台的 C 编译器，macOS 上没有 |
| Docker 的 Ubuntu 24.04 arm64 容器里原生编译 | ✅ 40 秒内完成（依赖缓存后 25 秒）；产物 `rd-host` 6.2MB，动态依赖只有 libc、libm、libgcc_s；glibc 与 Ubuntu 24.04 一致 |

固化为 `scripts/build-linux-arm64.sh`、`scripts/build-server-vps.sh`，产物与 `SHA256SUMS` 放在 `dist/`（不进 git）。Docker 的 `rd-cargo`、`rd-rustup` 两个卷是构建缓存，可随时删除。

注意：`dist/x86_64-linux/rd-server` 的哈希与已部署到 VPS 的不同，因为 `rd-core` 自部署以来新增了项目与文件相关消息；服务器代码与线路格式未变，**已部署的版本继续可用，无需重新部署**。

### 20.2 在 Ubuntu 24.04 arm64 容器里的端到端验证（经公网 wss）

| 步骤 | 结果 |
|---|---|
| 容器里运行 Linux 版 host，经 `wss://` 连 VPS | ✅ TLS 用内置根证书校验通过，容器里未装 ca-certificates |
| 打开配对窗口，Mac 上 `rd-cli pair` | ✅ |
| `rd-cli smoke`：在 Linux 上新建会话并执行命令 | ✅ 连接 221ms，往返 425ms（Linux PTY 工作正常） |
| 容器里 `rd-host devices list`、`remove` | ✅ |
| 撤销后同一设备再次连接 | ✅ 被拒绝，host 日志 `is not allowed`，host 未重启 |

这和 RK3588 是同一套系统与架构。尚未在真正的 RK3588 机器上跑过。

### 20.3 设备管理

| 项 | 内容 |
|---|---|
| `Policy` | 记录设备文件的 (修改时间, 长度)，`permits` 时发现变化就重新读取；文件不存在视为空清单；读取失败时保持旧清单，不放行也不清空；自己的写入不会触发重读 |
| `rd-host devices list` | 显示公钥前 16 位、名称、配对时间（UTC） |
| `rd-host devices remove <前缀>` | 前缀至少 8 位十六进制且必须唯一匹配，否则拒绝 |
| 测试 | 策略层 3 项（外部改动即时生效与删文件撤销全部、读取失败保持旧清单、前缀撤销）、全栈 1 项（撤销后新连接被拒、其他设备不受影响）、日期格式化 1 项；变异检查：去掉热重载后策略层测试失败 |
| 测试设计的教训 | 第一版全栈测试失败：为了让 server 放行我打开了配对窗口，而窗口开着时被撤销的设备会被当作陌生设备，仍能握手，`connect` 照样成功。改为用不要求配对的 server 并且不开窗口，隔离出 host 侧策略 |

### 20.4 锁屏测试与副作用

| 项 | 内容 |
|---|---|
| 做法 | 平板在会话中，`adb` 发 `KEYCODE_SLEEP` 锁屏约 100 秒，期间监控 host 日志 |
| 结果 | 锁屏期间 host 日志**没有任何断开记录**，连接保持（平板在充电，系统进入 Dozing 但未切断网络） |
| 未能验证 | 唤醒后 App 的画面。平板设置了锁屏凭据，`deviceLocked=1`，截屏被锁屏界面拦截（0 字节） |
| **副作用** | 我让平板锁了屏，现在需要用户的 PIN 才能继续界面测试。不会也不应尝试猜测凭据 |
| 之后 | 不再用 `adb` 让平板锁屏；需要锁屏测试时请用户在场 |
| 未覆盖 | 未充电时的深度休眠（Doze）下连接是否会被系统切断；这是移动端长连接的常见问题 |

## 21. 锁屏补充验证与发布版 APK

### 21.1 锁屏（用户解锁后补全）

用户自行解锁了平板。解锁后截屏显示：App 仍在原终端页、状态"已连接"，终端里有用户随后输入的 `ls` 及其输出。host 日志里自锁屏前只有 `conn 7` 这一条连接记录，**没有任何断开或重连**。

结论：设备充电时，锁屏、解锁全程连接未断，会话保持且可直接继续输入。仍未验证：未充电、进入系统深度休眠（Doze）时连接是否被切断。

### 21.2 发布版 APK

| 项 | 结果 |
|---|---|
| 构建 | `flutter build apk --release --target-platform android-arm64`，20.8MB（调试版 131MB） |
| 内容 | 含 `lib/arm64-v8a/librd_app_bridge.so`（2.9MB）、`libflutter.so`、`libapp.so`；其他 ABI 目录里只有插件自带的小型原生库，**没有我们的 Rust 库，因此只能在 arm64 设备上运行** |
| 风险点 | 调试版的 `INTERNET` 权限来自调试专用清单；发布版只靠主清单里补的那一条。实机检查：`android.permission.INTERNET: granted=true` |
| 真机 | 卸载调试版后安装发布版：启动正常（无 DEBUG 角标）；粘贴预填的配对链接配对成功（host 日志 `paired` → `connected`）；Android 上经公网 wss 连接并进入会话 |
| 代价 | 卸载调试版会清掉它保存的连接信息与设备密钥，该设备作为新设备重新配对（host 的设备文件里留下了调试版那条旧记录，可用 `rd-host devices remove` 清理） |
| 签名 | 使用 Flutter 模板默认的调试密钥签名，**只适合自己侧载**，不能上架商店；要发布需要自己的签名密钥 |

### 21.3 一个观察

测试期间用户已在使用这台平板，屏幕上出现了我没有点击的 `codex` 终端页，那是用户自己新建的会话。此后我没有再向设备发送任何输入，也没有停掉测试 host，避免切断用户正在使用的会话。

