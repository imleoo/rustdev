# 会话接管：本机与手机共用同一个 CLI 会话

状态（2026-12-13）：**M1（方案 B）、M2（claude）、M3（codebuddy、codex、agy 的发现）已实现；本机桌面界面、控制台界面与手机 App 都有“其他终端里的工具”列表与接管；手机 App 的界面代码完成（0.3.0 #14），真机未验收**。目标：本机正在用的 claude / codex / codebuddy / agy，手机可以接着控制。

| 里程碑 | 状态 |
|---|---|
| M1 方案 B：本机经 host 启动与挂接 | ✅ 代码在 `crates/rd-host/src/local.rs`、`local_client.rs`；集成测试 `tests/local.rs`（9 项）、客户端单元测试 6 项；真实二进制在伪终端里端到端 11 项通过 |
| M2 方案 A：claude 的发现与接管 | ✅ 协议升到 4；代码在 `crates/rd-host/src/external.rs`；单元测试 16 项，全链路端到端 1 项（真实 `ps`、真实伪终端里的进程、真实 SIGTERM、完整 Noise 链路）；7 项变异检查全部被抓住。**未用真实 claude 完成一次接管**，见 §4.5 |
| M3 方案 A：codex、codebuddy、agy | ✅ 2026-12-13 在真实进程上实测并实现：codebuddy 经 pid 文件**确认**；codex 按目录与启动时间**推测**（接管需确认）；agy 没有可靠映射，**只列出、不能接管**。代码在 `external.rs`，`rd-host external` 可打印本机的发现结果；单元测试覆盖解释器启动的命令行、pid 文件校验、codex 会话匹配的各种情形 |
| M4 界面 | 本机桌面界面（右栏“本机其他终端里的 AI 工具”）与控制台界面（`E` 键）✅；手机 App 🟡 代码与单元测试完成（0.3.0 #14：会话页入口、确认对话框、busy 提示），**未在真机对真实 claude 走通**；M1 不需要改 App，手机的会话列表本来就能看到本机启动的会话 |

## 1. 结论

| 场景 | 能否做到 | 方案 |
|---|---|---|
| 以后启动的 CLI，本机和手机随时来回切 | ✅ 完整延续屏幕与进程 | **B：经 host 启动**（本机终端也挂接 host 的 PTY） |
| 已在 Terminal / iTerm 里跑的 CLI | ⚠️ 只能延续对话，不能延续屏幕与进程 | **A：发现 + resume 接管**（结束原进程，在 host PTY 里 resume） |
| 直接把运行中的进程夺过来 | ❌ | 原 PTY 主端属于终端模拟器；macOS 无 `reptyr`，Linux 需 ptrace 权限且全屏 TUI 常错乱 |

主方案 B，兜底方案 A。

## 2. 架构

```mermaid
flowchart LR
    subgraph 宿主机
        T[本机终端<br/>rd-host attach] -- Unix socket 0600 --> H
        H[rd-host<br/>Session = PTY + vt100] --- C[claude / codex / ...]
    end
    P[手机 App] -- 现有 L3 协议 --> H
```

`Session` 已支持多个订阅者（`session.rs` 的 `subs`），本机终端只是又一个挂接者，**PTY 层与手机协议都不用改**。手机的 `ListSessions` 自动能看到本机启动的会话。

## 3. 方案 B：经 host 启动

### 3.1 命令（`rd-host` 子命令，不新增二进制）

| 命令 | 行为 |
|---|---|
| `rd-host run <tool> [--cwd DIR]` | 向本机 host 请求新建会话并挂接，本机终端进入 raw 模式 |
| `rd-host attach <id>` | 挂接已有会话（包括手机上创建的） |
| `rd-host ls` | 列出会话：id、工具、目录、运行状态、挂接数 |
| 分离键 `Ctrl-]` 然后 `d` | 摘除本机终端，会话继续运行；连按两次 `Ctrl-]` 发送一个真正的 `Ctrl-]` |

### 3.2 本地通道

| 项 | 规则 |
|---|---|
| 通道 | Unix domain socket `~/.rustdev/host.sock`，目录 0700、socket 0600；Windows 阶段用命名管道（见 [Windows 宿主机](Windows-Host)） |
| 认证 | 靠文件权限：只有同一系统用户能连；不走 Noise。与「能连上 host 的设备本来就能执行任意命令」的现有权限等价 |
| 协议 | 复用 `ClientMsg` / `HostMsg` 的**消息类型**与版本握手，只处理会话子集（`ListSessions`、`ListTools`、`NewSession`、`Attach`、`Detach`、`Input`、`Resize`、`Kill`）；项目、文件、git 消息回 `not available on the local channel`。编码是 `u32 大端长度 \| postcard`，直接走 socket、不经 Noise（`MsgConn` 绑定在 Noise 连接上，所以另写了 `LocalConn`） |
| 对端校验 | 除文件权限外，每次 `accept` 还核对对端 uid 等于 host 的 uid |
| 工具白名单 | 同 `ToolRegistry`，本机也只能启动登记过的程序 |
| 尺寸 | 沿用「最后一个挂接者为准」；本机终端 resize 时发 `Resize` |

### 3.3 已知代价

| 代价 | 影响 | 应对 |
|---|---|---|
| host 进程退出，本机经 host 启动的会话一起结束 | 比直接在终端里跑多一层依赖 | host 以 launchd / systemd 常驻（见 [宿主机部署](Host-Setup)）；`run` 在 host 未运行时直接报错，不静默降级为直接启动 |
| 本机终端滚动历史 | 终端自带的 scrollback 只含挂接后的输出，快照只还原当前可见屏幕 | 沿用 CLI 自身的翻页；不在本期解决 |
| 手机与本机同时输入 | 两端按键交错进同一个 PTY | 不加锁，与 tmux 多客户端行为一致；`ls` 显示挂接数 |

### 3.4 验收

| # | 验收项 | 方式 | 结果 |
|---|---|---|---|
| B1 | 本机启动的会话，手机侧（`SessionManager`）可见并可挂接，各端看到同一屏，任一端输入各端可见 | `tests/local.rs::b1`；手机一侧用 host 内部同一个 `SessionManager` 模拟，**未用真机验证** | ✅ |
| B2 | 本机关闭终端窗口，会话进程仍在，订阅被摘除，可重新挂接继续输入 | `tests/local.rs::b2` | ✅ |
| B3 | 分离后再 `attach`，整屏还原一致 | `tests/local.rs::b3`；伪终端端到端（普通 shell）。**claude、codex、less 这类全屏程序的还原沿用 P0② 的验证，本通道上没有单独复测** | ⚠️ |
| B4 | 目录非 0700、目录是符号链接、目标位置是普通文件时拒绝；已有 host 在监听时不顶掉；残留 socket 自动清理；新建的目录 0700、socket 0600 | `tests/local.rs::b4_*`、`bind_does_not_steal...` | ✅ |
| B5 | 其他系统用户连不上 socket | 目录 0700 + 对端 uid 校验。**未测**：需要第二个系统用户，当前只有文件权限的测试，uid 校验分支没有测试覆盖 | ❌ 未验证 |
| B6 | 未登记工具 → `unknown tool`；不存在的目录被拒；项目、文件、git 消息被拒且不创建会话 | `tests/local.rs::b6` | ✅ |

变异检查：故意破坏目录权限校验、已有 host 检测、socket 权限、断开摘除订阅、拒绝分支，各自对应的测试都会失败。

## 4. 方案 A：发现并 resume 接管

### 4.1 各 CLI 的 resume 用法（2026-12-11 在本机用 `--help` 核对）

| 工具 | 版本 | resume 命令 | 会话 ID 来源（运行中进程 → 会话） | 核实情况 |
|---|---|---|---|---|
| claude | 2.1.345 | `claude --resume <sessionId>` | `~/.claude/sessions/<pid>.json`：含 `sessionId`、`cwd`、`kind`、`status`（`busy` / `idle`） | ✅ 已在运行中的进程上核对字段 |
| codex | 0.177 | `codex resume <uuid>` | **没有 pid 文件，进程也不持有会话文件。** 按进程的工作目录（`lsof -d cwd` 或 `/proc/<pid>/cwd`）与启动时间，在 `~/.codex/sessions/**/rollout-*-<uuid>.jsonl` 里找：文件在进程启动后仍有写入，首行 `session_meta` 的 `cwd` 相同，优先取 `timestamp` 紧挨着进程启动时间的（新开的会话，实测相差 6 秒），否则取最近写入的（接着旧会话聊） | ✅ 2026-12-13 在真实进程上核对；**推测**，`confirmed=false`，接管必须确认 |
| codebuddy | 2.164.0 | `codebuddy --resume <sessionId>` | `~/.codebuddy/sessions/<pid>.json`：含 `pid`、`sessionId`、`cwd`、`startedAt`（毫秒）、`kind`；**没有状态字段**。命令行是 `node /opt/homebrew/bin/codebuddy …`，第一个词是 `node`，要看后面的脚本名 | ✅ 2026-12-13 在两个真实进程上核对；确认，但状态恒为未知，接管必须确认 |
| agy | 1.5.30 | `agy --resume <conversationId>` | 运行中的进程**不持有**任何会话文件（`presence/<id>.lock`、`conversations/<id>.db` 都没打开），`history.jsonl` 只有 `workspace` 与时间、没有会话 ID；实测当前这个 agy 进程在磁盘上还没有会话。`--continue` 是“全局最近一次”，不能按目录区分 | ✅ 2026-12-13 核对：**没有可靠映射**，只列出、不能接管 |

四个都支持按 ID resume，所以 A 的可行性成立；差别只在「怎么知道运行中进程的会话 ID」。

### 4.2 发现规则（claude，已实现）

| 步骤 | 规则 |
|---|---|
| 枚举 | `ps -axo pid=,uid=,tty=,lstart=,command=`（`LC_ALL=C`）。保留：当前用户、有控制终端、命令名（第一个词的文件名）在 `ToolRegistry` 里 |
| 排除 | 无终端的后台进程（如 codex 的 `app-server`）、别的用户的进程 |
| 会话信息 | 读 `<CLAUDE_CONFIG_DIR 或 ~/.claude>/sessions/<pid>.json`（≤ 64 KB，文件名由数字 pid 拼出，无路径穿越）：取 `sessionId`、`cwd`、`status` |
| 文件可信度 | 文件里的 `pid` 必须等于进程 pid；`startedAt` 与 `ps` 的启动时间相差 ≤ 10 秒（排除同 pid 进程崩溃后残留的陈旧文件）；`kind` 必须是 `interactive`；`sessionId` 过 §4.3 的字符校验。任一不满足就不列出 |
| 目录 | 用 pid 文件里的 `cwd`，不用 `lsof`：claude 按启动目录归档会话，resume 必须在同一目录 |
| 状态 | 文件里是 `idle` → `Idle`，`busy` → `Busy`，其他任何值 → `Unknown` |
| 只读 | 不读对话内容；只读 pid 文件 |
| 由解释器启动的工具 | 第一个词是 `node`、`bun`、`deno`、`python`、`ruby` 时，取后面第一个不以 `-` 开头的词的文件名当作工具名（`node /opt/homebrew/bin/codebuddy` → codebuddy） |
| 不是交互用法 | codex 的 `app-server`、`exec`、`mcp-server`、`login` 等子命令不是用户在终端里交互使用的，不列出 |
| 排除宿主机自己的会话 | 宿主机在 PTY 里开的会话（含手机、本机界面开的）占用的终端名从 `ps` 的结果里排除，发现和接管都排除；否则接管它们等于杀掉自己的会话 |
| 没有映射 | agy 列出但 `session_id` 为空；codex 找不到会话时同样为空。两者接管都被拒绝（`no session id`），**即使带了 force 也不会结束原进程** |
| 接管后的启动参数 | 原进程的启动参数（例如 `--dangerously-skip-permissions`）**不会带过来**：按工具注册表里的参数加上 resume 参数启动。这是有意的：不把“跳过权限确认”这类开关悄悄传给新进程 |

### 4.3 接管流程

```mermaid
sequenceDiagram
    participant P as 手机
    participant H as rd-host
    participant O as 原进程
    P->>H: ListExternal
    H-->>P: External[pid, started, tool, cwd, session_id, confirmed, status, tty]
    P->>H: Takeover{pid, started, force}
    H->>H: 重新发现并核对 pid + started（不信任客户端传来的会话 ID）
    alt 进程已变 / 状态非 Idle 且无 force / 目录不存在 / 会话数已满
        H-->>P: Error（原进程未被触碰）
    else
        H->>O: 再次核对启动时间后发 SIGTERM
        O-->>H: 退出（轮询确认进程已消失，最多等 10 秒）
        H->>H: 在 PTY 中用 resume 参数启动，cwd 沿用原目录
        H-->>P: Attached + Snapshot
    end
```

与设计稿的差异：不发 SIGINT（交互式 claude 收到第一次 Ctrl-C 只会取消当前轮次，不会退出），只发 SIGTERM；超时**不升级成强杀**。

| 安全规则 | 实现 |
|---|---|
| 必须确认原进程已退出再启动 resume | 每 100 ms 查一次进程表；超时返回 `timeout:` 错误，不启动 resume，也不强杀 |
| 非 `Idle` 默认拒绝，需 `force` | `Busy` 和 `Unknown` 都拒绝（只有明确报告 `idle` 才放行）；错误以 `busy:` 开头 |
| 推测的会话需确认 | `confirmed=false` 且无 `force` 时拒绝（`unconfirmed:`）；claude 恒为 `confirmed=true`，这条为 M3 预留 |
| pid 复用校验 | 客户端带 `pid + started`；host 重新发现后精确匹配；发信号前再查一次 `ps`，启动时间变了就不发 |
| 不提供任意 pid 的杀进程能力 | 只有发现阶段列出的、属于登记工具的进程才能被结束；`pid ≤ 1` 或 `> i32::MAX` 一律拒绝（否则 `kill` 会变成杀进程组） |
| 先预检再动手 | 先确认工具已登记、运行中会话未满、原目录存在，再去结束原进程；否则建不出会话，用户就白丢了进程 |
| 结束后仍启动失败 | 错误信息写明「原进程已结束」以及可在宿主机手动执行的 `claude --resume <id>` |
| 会话 ID 校验 | `^[A-Za-z0-9][A-Za-z0-9_:-]{0,127}$`：ID 来自磁盘文件，拼进命令行前防参数注入，不得以 `-` 开头 |
| resume 参数固定模板 | 由代码生成（`claude` → `--resume <id>`），追加在工具注册表的参数之后；客户端不能传参 |
| 不继承原进程的启动参数 | 接管后用的是 host 工具注册表里 `claude` 的参数，原进程用过的 `--model` 等不会带过来 |

### 4.4 协议变更

协议版本 3 → 4，变体只在枚举末尾追加（规则见 [设计与协议](Design) §4.7）。**新 host 与旧 App 互相不通**（`expected Hello with version 4`），需要同时升级。App 侧从 0.3.0 #14 起把 `External` 转给 Dart（`HostEvent.externals`）。

| 方向 | 新增 | 含义 |
|---|---|---|
| 客户端 → 宿主机 | `ListExternal` | 查询可接管的本机进程 |
| 客户端 → 宿主机 | `Takeover{pid: u32, started: i64, force: bool, rows, cols}` | 按 4.3 接管并自动挂接；成功回 `Attached` + `Snapshot`，失败回 `Error` |
| 客户端 → 宿主机 | `TakeoverChecked{pid, started, force, rows, cols, tool, cwd, session_id}`（协议 6） | 同 `Takeover`，另核对用户确认时看到的恢复对象：宿主机重新发现后工具、目录、会话 ID 任一项不同，在结束原进程之前以 `changed:` 拒绝（`force` 不授权换对象）。桌面端和 TUI 一律使用它 |
| 宿主机 → 客户端 | `External(Vec<ExternalInfo>)` | `ExternalInfo{pid, started（Unix 秒）, tool, cwd, session_id: Option<String>, confirmed, status: ExternalStatus, tty}`；`ExternalStatus` 为 `Idle` / `Busy` / `Unknown` |

`Error` 字符串的前缀可供界面分流：`not found`、`busy:`、`unconfirmed:`、`cwd missing`、`unsupported:`、`timeout:`、`too many running sessions`。本机通道（§3）不开放这两条消息。

### 4.5 验收

| # | 验收项 | 方式 | 结果 |
|---|---|---|---|
| A1 | 本机的 claude 能在 `ListExternal` 里看到，目录、会话 ID、状态与实际一致 | 用真实发现逻辑只读探测了本机正在运行的这个 claude：pid、tty、目录、会话 ID 前缀、`busy` 状态都对；启动时间与 pid 文件相差 1 秒。另有全链路测试 `takeover_a_real_process_over_the_full_stack`（启动时间与墙上时钟独立比对） | ✅ |
| A2 | `Idle` 时接管成功：原进程退出，host 里以 `--resume <id>` 在原目录启动，手机挂接 | 全链路测试用假 claude（`exec -a claude sleep`）与假 resume 程序验证：参数、目录、原进程被结束、已接管进程不再列出、重复接管被拒。**没有用真实 claude 做完整接管**：不能动正在使用的会话，也没有消耗 API 额度另起一个有对话历史的会话。另起了一个空闲的真实 claude，SIGTERM 后 0.26 秒退出（退出码 143）；该实例停在启动对话框、没有写 pid 文件，所以**空闲提示符与忙碌时对 SIGTERM 的反应、resume 后对话历史是否完整，都未验证** | ⚠️ |
| A3 | `Busy` / `Unknown` 不带 `force` 被拒且原进程未被触碰；带 `force` 才执行 | `external::tests::a3_*` | ✅ |
| A4 | pid 被复用（启动时间不符）时拒绝，原进程不受影响；`pid ≤ 1`、超过 `i32::MAX` 拒绝 | `a4_*`、`terminate_refuses_dangerous_pids`、全链路测试 | ✅ |
| A5 | 会话 ID 含 `-x`、空格、`;`、换行、`/`、`$` 等时不列出、不接管 | `session_id_validation`、`a5_*`、`a6_*` | ✅ |
| A6 | 非登记工具、无终端、别的用户、陈旧或畸形的 pid 文件、非交互式会话，`ListExternal` 不返回，`Takeover` 拒绝 | `a6_*`、`parses_a_ps_line_*` | ✅ |
| A7 | 原进程 10 秒内不退出 → 返回 `timeout:`，不启动 resume，不强杀 | `a7_*`（宽限期缩短到 300 ms 测试） | ✅ |
| A8 | codex / codebuddy / agy 的映射 | M3 | ⏳ |

变异检查（全部被对应测试抓住）：忙碌也放行、不核对启动时间、不识别陈旧 pid 文件、不预检就结束原进程、会话 ID 不校验、超时仍继续、非交互式也接管。

## 5. 里程碑

| 阶段 | 内容 | 依赖 | 完成标准 |
|---|---|---|---|
| M1 | B：本地 socket、`run` / `attach` / `ls`、分离键 | 无 | B1–B6 |
| M2 | A：发现与接管，先做 claude | M1 不依赖，可并行；协议升 4 | A1–A7（仅 claude）✅，A2 的真实 claude 部分 ⚠️ |
| M3 | A：codex、codebuddy、agy 的会话 ID 映射 | 需要各开一个交互进程实测 | A8 |
| M4 | App：「本机运行中的 CLI」入口、接管确认对话框、busy 提示 | M2 | 平板真机走通 A2 |

## 6. 风险

| 风险 | 影响 | 对策 |
|---|---|---|
| codex / codebuddy / agy 无 pid 映射，只能推测会话 | 接管到错误会话 | `confirmed=false` 时手机强制二次确认；确认框显示最后修改时间与目录 |
| 各 CLI 升级后改会话存储路径或字段 | 发现失效 | 发现失败时返回空列表而非报错；按版本号记录已核对的版本（上表） |
| 结束原进程丢失未保存的输入 | 用户损失 | 默认 `idle` 才允许；确认框明示「将结束本机上的该进程」 |
| 用户习惯仍直接开终端，B 不被使用 | B 的价值落空 | 提供 shell 别名示例（`alias claude='rd-host run claude'`）写入 [宿主机部署](Host-Setup) |
