# 宿主机项目标签显示 AI CLI 图标

状态：已实现，界面未手测。范围只含 `rd-host-ui`，不改协议、宿主机和手机端。

## 效果

```
本机： [●橙点] [CLI 图标] 项目名   [×]
远程： [显示器] [CLI 图标] 项目名  [×]
无会话：项目名 [×]                  （与现在一致）
```

## 取哪个会话

数据来源是 `SessionInfo.name`（工具注册名）。只统计运行中的 AI 会话，Shell 不算。

| 标签 | 取值顺序 |
|---|---|
| 本机，当前选中 | AI 栏挂接的会话 → 按下一行规则 |
| 本机，未选中 | `terms.last_in(Ai, pid)` → 该项目 ID 最大的会话 → 不显示 |
| 远程，当前激活 | AI 栏挂接的会话 → 不显示 |
| 远程，未激活 | 上次激活时记下的工具名 → 不显示 |

限制：未激活的远程标签没有实时连接，图标可能过期。宿主机停止时本机标签不显示图标。

## 图标

| 工具名 | 资源（`assets/cli-<名>.png`，64×64，显示 14×14） | 来源 |
|---|---|---|
| `claude` | Claude Spark (Clay) | anthropic.com/press-kit |
| `codex` | Codex 应用图标（深色版，只裁透明外边距） | ChatGPT.app 内置资源 |
| `agy` | Antigravity 彩色 symbol | antigravity.google/press |
| `codebuddy` | CodeBuddy 图标 | `@tencent-ai/codebuddy-code` 包内资源 |
| 配置里的自定义工具 | 灰色圆角底 + 首字母 | 自绘 |

- 解码复用 `eframe::icon_data::from_png_bytes`，纹理缓存在 egui context，不加依赖。
- 一律原色原比例，不随主题着色，未选中标签也不降透明度。
- 风险：图标是各厂商商标，仓库公开。Anthropic 条款要求使用前获批，OpenAI 同样要求遵守其品牌规则或获批；CodeBuddy 条款未查。负责人已决定使用官方 logo。收到异议时删除 PNG 与 `cli_icon.rs` 的对应分支，即退回首字母图标。

## 改动

| 文件 | 改动 |
|---|---|
| `cli_icon.rs`（新增） | 取值纯函数 `pick`、图标绘制与纹理缓存、单测 |
| `widgets.rs` | `ProjectTab` 加 `cli`；标签自然宽度 +18；放不下时不画 |
| `app.rs` | 每帧计算 `ui_state.project_cli` |
| `panes.rs` | `UiState` 加字段；`project_tabs` 传入 `cli`；tooltip 追加 `AI: <名>` |
| `remote_ui.rs` | `RemoteTab` 记录 `cli`；`StripTab` 带出 |
| `assets/` | 4 个 PNG |

## 步骤与验收

| 步骤 | 验收 |
|---|---|
| 1. 取值纯函数 + 单测 | 覆盖：挂接优先、记忆会话已结束、只有 Shell、无会话 |
| 2. 绘制图标 | 现有 `project_tabs` 点击与宽度测试通过；新增“有图标时点 × 仍关闭”测试 |
| 3. 远程标签 | 切回本机后远程标签仍显示原图标 |
| 4. 手测 | 深浅主题下，多标签压到最窄时图标不盖住文字和 × |
