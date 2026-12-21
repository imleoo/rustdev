# 不杀进程的接管：调研（2026-12-21）

> **决策（2026-12-21）：维持现行方案**（结束原进程 + resume），本页的包装、终端适配器、轻量协作不排期，仅作后续选项和依据留存。

问题：现在的接管是"结束原 claude 进程，在宿主机 PTY 里 `--resume`"（[Session-Takeover](Session-Takeover) 方案 A）。能否直接接续**已经在运行**的会话，不杀进程？

## 1. 结论

| 结论 | 说明 |
|---|---|
| **没有一条路能在所有终端里把运行中的进程"原样夺过来"** | 夺 PTY 在 macOS 上被系统封死，Linux 上有条件且不稳；终端模拟器接口覆盖碎片化 |
| **有一条官方通道能"不杀进程地给它发指令"** | Claude Code 每个会话都开着本地 inbox socket（跨会话消息），但只能发文本，**看不到屏幕、不能批准权限提示** |
| **真正的"直接接续"只能靠"让会话天生可接续"** | 即方案 B（经 host 启动）；把它做成零摩擦（PATH 包装），已在运行的老会话才退到下面的降级路径 |
| 当前"先杀再 resume"有依据，不是偷懒 | 同一会话被两个进程同时 resume，官方文档明说会写同一份对话记录、可能丢消息 |

推荐分层（§5）：新会话走 B；tmux、screen、iTerm2、kitty、wezterm 里的会话做适配器；其余终端降级为"轻量协作"或现行 kill + resume。

## 2. 各路径调研结果

| # | 路径 | 不杀进程 | 平台 | 能做 | 不能做 | 判定 |
|---|---|---|---|---|---|---|
| 1 | 夺 PTY（reptyr 类，ptrace 换控制终端） | 是 | **仅 Linux**（FreeBSD 部分） | 把进程挪到新终端，输入输出都过来 | 见 §3.1 | 实验性，不默认 |
| 2 | TIOCSTI 向别人的终端注入按键 | 是 | macOS 实测拒绝；Linux ≥ 6.2 可被关 | 只能**写入输入** | 读不到输出，不能单独构成接管 | 否决 |
| 3 | 终端模拟器接口（tmux/screen/kitty/wezterm/iTerm2） | 是 | 看终端 | 读屏、发按键，近似完整接管 | 用户需预先开接口或在多路复用器里跑；其他终端无接口 | 做适配器（§5 第 2 档） |
| 4 | **Claude 跨会话消息（inbox socket）** | 是 | macOS、Linux、Windows，v2.1.224+，默认开 | 空闲时发文本触发新一轮；订阅"空闲通知" | **不能看屏幕、不能批准权限提示、不能跑斜杠命令**；消息格式未公开 | 做"轻量协作"（§4） |
| 5 | Hooks（PermissionRequest、Stop、Notification） | 是 | 全平台 | 外部程序可决定允许/拒绝权限请求；Stop 可返回 `block` + `reason` 让 Claude 继续 | 只对**配置好之后启动的会话**有意义；不能给空闲会话发新指令 | 配合 B 用，见 §5 |
| 6 | `--resume <id> --fork-session` | 是（原进程不动） | 全平台 | 复制对话到新会话，两边各走各的 | 不是"接管"：原终端和手机从此分叉；新进程没有"本会话允许"的授权，要重新批准 | 可作为"安全分叉"选项 |
| 7 | 现行：结束原进程 + `--resume` | **否** | 全平台 | 完整接管，历史完整 | 要求空闲或 force；丢失进行中的内容；启动参数不继承 | 保留为兜底 |

## 3. 关键依据

### 3.1 夺 PTY

| 事实 | 来源 / 方法 |
|---|---|
| reptyr 只支持 Linux 与部分 FreeBSD，不支持 macOS；Ubuntu 默认 `ptrace_scope` 会拦截，需设 0 或 root | [reptyr README](https://github.com/nelhage/reptyr) |
| 目标进程有子进程时默认拒绝（"shares process group"），需 `-T`；在 ssh 会话里起的进程即使 `-T` 也常需 root | [issue #24](https://github.com/nelhage/reptyr/issues/24)、[#84](https://github.com/nelhage/reptyr/issues/84) |
| claude 会起子进程（Bash 工具、MCP 服务），因此大概率落入"有子进程"情形 | **推断**，未在 claude 上实测 |
| macOS 上 `task_for_pid` 要求目标未启用 hardened runtime，或带 `get-task-allow` 权限；否则连 root 都不行，除非关 SIP | [Debugging on Mojave](https://lapcatsoftware.com/articles/debugging-mojave.html)、[get-task-allow 分析](https://afine.com/to-allow-or-not-to-get-task-allow-that-is-the-question) |
| 本机 claude 2.1.353 是 Anthropic 签名的 arm64 二进制，签名 `flags=0x10000(runtime)`，权限只有 `allow-jit`、`disable-library-validation`，**没有 `get-task-allow`** | 本机 `codesign -dvv`、`codesign -d --entitlements -` 实测 |
| ∴ macOS 上夺 PTY 在 SIP 开启时走不通 | 由上两条推出 |
| macOS 上非 root 对别人的终端做 `TIOCSTI` 返回 `Permission denied` | 本机用一次性 PTY 实测 |
| Linux 6.2 起 `dev.tty.legacy_tiocsti` 为 0 时需 `CAP_SYS_ADMIN`；内核默认值是开，部分发行版默认关 | [man7 TIOCSTI](https://man7.org/linux/man-pages/man2/TIOCSTI.2const.html)、[LKML 补丁](https://lkml.kernel.org/lkml/20221227234159.y53uxqc6i2tkd4nq@begin/t/) |
| 旁观者打开别人的 slave 读不到进程输出：进程的输出写向 slave，只能从 master 侧读出，slave 侧读到的是输入方向的数据 | tty 语义；我做的读取实验结果不确定（读到空），**不作为证据** |

### 3.2 终端模拟器接口

| 终端 | 读屏 | 发按键 | 前提 | 来源 |
|---|---|---|---|---|
| tmux / screen | 是（`capture-pane`、`pipe-pane`） | 是（`send-keys`） | 会话本来就在里面 | 通用知识，未在本次调研中重新核对 |
| kitty | `get-text`（页面被截断，**未确认**能读别的窗口） | `send-text`、`send-key` | `kitty.conf` 设 `allow_remote_control`，启动时 `--listen-on` | [kitty 远程控制](https://sw.kovidgoyal.net/kitty/remote-control/) |
| wezterm | `wezterm cli get-text`（本次抓取失败，**未核实**参数） | `send-text` | CLI 默认可用 | 未核实 |
| iTerm2 | `async_get_screen_contents`（仅可见区）、`get_screen_streamer` 流式 | `async_send_text` | 需在 iTerm2 设置里开 Python API（本次页面**未写明**） | [iTerm2 Python API](https://iterm2.com/python-api/session.html) |
| Terminal.app、VS Code 终端、Windows Terminal | 未查到稳定接口 | 未查到 | — | 未核实 |

### 3.3 Claude 跨会话消息（inbox socket）

来源：[官方文档 Message your other Claude Code sessions](https://code.claude.com/docs/en/cross-session-messaging)，并在本机核对 pid 文件字段。

| 事实 | 备注 |
|---|---|
| 每个会话绑一个 Unix socket，权限 0600，仅当前用户；路径写在 `~/.claude/sessions/<pid>.json` 的 `messagingSocketPath`（本机为 `/tmp/cc-socks/<pid>.sock`），`/status` 也显示 | 本机实测两个会话都有，权限 `srw-------` |
| 文件里还有 `peerProtocol: 1`、`peerFeatures: [notify_idle, reply_across_default_dirs, artifact_yield]`、`status`、`statusUpdatedAt`、`entrypoint` | 本机实测；`entrypoint` 能区分 `cli` 与 `claude-vscode` |
| 会话空闲时，收到的消息会**启动新一轮**；忙碌时在工具调用之间被读到 | 官方文档 |
| 消息作为"来自另一会话的文本"呈现，不算用户同意：**不能回答待决的权限提示，斜杠命令不执行** | 官方文档，明文 |
| 目标会话处于"跳过权限提示"模式时，默认**挂起等用户批准**；否则默认送达 | 官方文档；外部程序属"未声明权限类别"，按此规则 |
| `crossSessionInbound` 设为 `refuse` 的会话丢弃一切消息 | 官方文档 |
| 线路格式只公开了认证行 `{"type":"auth","token":"…"}`（macOS、Linux 可省略），**消息本体的 JSON 未公开** | 官方文档 |
| 发件人收到的回复走回复地址；外部程序要收回复得自己绑 socket | 官方文档只描述了 Claude 间的用法，外部程序是否可行**未验证** |
| `notify_when_idle`：订阅一次"该会话下次空闲或退出"的通知，12 小时过期 | 官方文档；经 `SendMessage` 工具使用，外部程序如何订阅**未公开** |
| 本机各会话间消息**不经 Anthropic 服务器** | 官方文档 |

## 4. 轻量协作模式：能给用户什么

用现成、已核实的信号拼出"不杀进程"的能力，不依赖未公开协议的部分先做：

| 能力 | 信号源 | 状态 |
|---|---|---|
| 看到有哪些会话、忙还是闲 | pid 文件 `status`、`statusUpdatedAt`（`external.rs` 已在读） | 已有 |
| 空闲通知（推送的触发源） | 轮询 `status` 的 busy → idle 变化 | 可立即做，无需协议逆向 |
| 看对话内容（只读） | `~/.claude/projects/<目录编码>/<sessionId>.jsonl` 增量读取 | 文件存在已确认；**行格式未解析** |
| 给空闲会话发新指令 | inbox socket | **需逆向消息 JSON**；官方未保证稳定 |
| 批准权限提示 | inbox socket **不行**；PermissionRequest hook 可以 | 仅对配置 hook 后新启动的会话 |
| 看屏幕、按方向键、Esc | 无 | 做不到，属方案 B / 适配器 |

产品代价：这个模式是**对话式**视图，不是原始终端，会模糊我们和官方手机端"手机端呈现形式"一行的差异，需要在对比表里如实写。

## 5. 推荐方案（分四档）

```mermaid
flowchart TD
    S[手机要接管一个会话] --> Q1{会话是否经 rd-host 启动}
    Q1 -- 是 --> B[方案 B：同一 PTY，不杀进程，屏幕完整]
    Q1 -- 否 --> Q2{在 tmux/screen/iTerm2/kitty/wezterm 里}
    Q2 -- 是 --> AD[终端适配器：读屏 + 发按键，不杀进程]
    Q2 -- 否 --> Q3{用户要什么}
    Q3 -- 只发指令、看进展、收通知 --> L[轻量协作：inbox socket + jsonl + pid 状态]
    Q3 -- 完整终端 --> K[现行：结束原进程 + resume，或 fork 分叉]
```

| 档 | 做什么 | 验收 | 工作量 | 风险 |
|---|---|---|---|---|
| 1 | **让会话天生可接续**：`rd-host install-shim` 在 `~/.rustdev/bin` 放 `claude`、`codex` 等同名包装，放进 PATH 最前，自动走 `rd-host run`；host 未运行时直接转交真实二进制，不阻塞用户 | 在一个全新终端里直接敲 `claude`，手机能挂接同一屏，本机关窗口会话不死 | M | 包装与用户自己的 alias、nvm 冲突；host 挂了不能让 `claude` 打不开 |
| 2 | **终端适配器**：先 tmux（零额外前提），再 iTerm2、kitty、wezterm | 每个终端：手机看到与本机一致的屏、手机按键进得去；适配器关闭后原会话不受影响 | tmux S，其余各 M | 各终端接口的开启要用户配置；读屏是快照而非字节流 |
| 3 | **轻量协作**：先做"空闲通知 + 对话只读视图"；再做 inbox 发指令 | 手机收到"空闲"通知；手机可看最近 N 轮对话；（后续）手机发一句话，空闲会话开始新一轮 | 通知 S；只读视图 M；发指令 M + 逆向 | 发指令依赖未公开格式，随 Claude Code 版本可能失效，须按版本做兼容矩阵并带降级到现行 kill + resume |
| 4 | **保留现行 kill + resume**，加一个"分叉接续（`--fork-session`）"选项 | 分叉后原终端不受影响；确认对话框写明"将结束原进程"或"将另开分叉" | S | 分叉会丢"本会话允许"授权 |

放弃：夺 PTY 在 macOS 上做不了；Linux 上只作**实验开关**，不进默认路径。

## 6. 需要补的验证（按价值排序）

| # | 验证 | 方法 | 通过标准 | 前提 |
|---|---|---|---|---|
| V1 | inbox 消息格式 | 起两个一次性 claude，在目标 socket 前放转发代理，让一方用 `SendMessage` 发给另一方并记录线路 | 写出消息 JSON 的字段表；自写的外部程序能向空闲会话投递文本并触发一轮 | 消耗少量 API 额度；**需你同意** |
| V2 | 外部程序收回复 / 订阅空闲 | 在 V1 基础上自己绑 reply socket | 能收到回复文本和一次 idle 通知 | 同上 |
| V3 | jsonl 增量解析 | 对一个已结束的会话文件解析，映射到对话轮 | 用户消息、助手消息、工具调用能分开显示 | 只读，无额度 |
| V4 | 宿主机自己启动的会话是否也写 pid 文件、也开 inbox | 经 `rd-host run claude` 起一个，看 `~/.claude/sessions/` | 有 / 没有，有则字段齐全 | 少量额度 |
| V5 | tmux 适配器可行性 | 在 tmux 里跑 claude，`capture-pane` + `send-keys` 驱动 | 屏幕一致、权限提示可从外部按键批准 | 无 |
| V6 | Linux 上 reptyr + claude | 在 RK3588 Ubuntu 上设 `ptrace_scope=0` 试 `reptyr -T` | 成功 / 失败及错误 | 需改系统设置，**需你同意** |

V3、V5 不耗额度也不改系统，可以直接做。
