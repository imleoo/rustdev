# 0.1.1 代码评审

- 范围：工作区未提交改动相对 `v0.1.0`（基线 `1483d28`），10 个文件，+172 / −64。0.1.1 尚未提交、未打 tag。
- 验证：`cargo test -p rd-core --lib client`、`cargo test -p rd-host --lib projects` 均通过；e2e 与 Flutter 测试未跑。
- 对照：[Competitive-Roadmap](Competitive-Roadmap) 第 1-4 项（0.1.1 范围）。

## 1. 结论

| 路线图项 | 改动 | 结论 |
|---|---|---|
| 1 Android `abiFilters` | `build.gradle.kts` 只允许 arm64-v8a | 通过 |
| 2 对比表勘误 | 改 Claude 推送格（README、网站中英文、`gen-compare.py`） | 待确认：无出处 |
| 3 版本不兼容报错 | `client.rs` 按版本范围判断升级哪一端 | **不通过**：方向反了（P0） |
| 4 项目列表先返回 | `ListProjects` 先发骨架，后台补 git 信息 | **不通过**：阻塞 + 无限流（P0/P1） |

## 2. 问题清单

| # | 级别 | 位置 | 问题 | 修法 | 验收 |
|---|---|---|---|---|---|
| 1 | P0 | `crates/rd-core/src/client.rs` `version_mismatch_error` | 文案方向反了，且单测固化了错误 | 见 §3.1 | 两个方向各一例，断言具体升级哪一端；旧代码须失败 |
| 2 | P0 | `crates/rd-host/src/handler.rs` `ListProjects` 分支；`projects.rs` `collect` | 同步 `scan()` 跑在 async 上下文 | 见 §3.2 | 慢目录下终端输出不被卡住；一次请求只扫一次 |
| 3 | P1 | `handler.rs` `ListProjects` 分支 | 后台补全每次请求都 `tokio::spawn`，无限流、无去重、断线不取消 | 每连接同时只保留一个补全任务，新请求取消旧任务；连接断开时取消 | 连发 20 次 `ListProjects`，同时运行的补全任务不超过 1 个 |
| 4 | P1 | `projects.rs` `list_skeleton`；`apps/rd_app/lib/remote_terminal.dart:249` | 骨架里 `dirty: false` 等于"干净"，App 收到第一条就清掉加载圈并整体覆盖列表，刷新时分支与改动标记闪空 | 收到第二条之前，不用骨架的 git 字段覆盖已有值 | 下拉刷新时已显示的分支不消失 |
| 5 | P1 | `crates/rd-host/tests/protocol_e2e.rs` | 核心行为无测试 | 补三条：第一条消息 git 字段为空；第一条先于第二条到；慢仓库不阻塞第一条 | 三条在旧实现上失败 |
| 6 | P2 | `Cargo.toml`、`apps/rd_app/pubspec.yaml`、`CHANGELOG.md`、README/网站成熟度格 | 版本号仍是 0.1.0，CHANGELOG 无 0.1.1 条目 | 发布前统一升到 0.1.1 并写条目 | `grep` 不再出现 0.1.0 的版本引用（下载链接除外） |
| 7 | P2 | README、`website/index.html`、`website/en/index.html`、`scripts/gen-compare.py` | Claude 推送格"有（任务完成、需要决策时推送）"仓库内无出处 | 对照官方文档确认并在提交信息里记录来源；路线图本就标"需你确认再发布" | 有可引用的出处 |
| 8 | P2 | `build.gradle.kts` | x86_64 模拟器装不上；将来用 `--split-per-abi` 会与 `abiFilters` 冲突 | 不改；在 Known-Limits 记一句 | — |
| 9 | P2 | `crates/rd-host/src/local.rs:281` | 本机通道的拒绝文案是单数字格式，客户端解析不了，退回中性提示 | 不改；行为可接受 | — |

## 3. 关键问题详解

### 3.1 版本不兼容文案（#1）

宿主机只在客户端版本落在 `MIN_PROTO_VERSION..=PROTO_VERSION` 之外时才拒绝（`handler.rs:44`），所以客户端走到该函数时必然在范围外，"范围内却被拒"一支不可达。

| 情况 | 应提示 | 现在输出 |
|---|---|---|
| 客户端版本 > 上限（宿主机太旧，最常见） | 升级宿主机 | "App 版本太新……请升级 App" |
| 客户端版本 < 下限（App 太旧） | 升级 App | "App 版本太新……请升级 App" |
| 范围包含客户端版本 | 不可能发生 | "宿主机版本太旧" |

- v0.1.0 对最常见情形说得对（"宿主机版本太旧"），本次改动让它变错。
- 单测第二个用例用 `1..=2` 对 `PROTO_VERSION=6`，即宿主机太旧，却断言"请升级 App"。
- 修法：`PROTO_VERSION > hi` → 升级宿主机；`PROTO_VERSION < lo` → 升级 App；解析失败 → 中性提示（保留）。

### 3.2 阻塞扫描（#2）

- 原实现把 `scan()` 放进 `spawn_blocking`。现在 `list_skeleton` 在连接处理循环里直接调 `collect`，`list_full` 在 `tokio::spawn` 的任务里也直接调。
- `scan` 最多访问 20000 个目录（`MAX_VISITED`），网络盘或冷缓存下会卡住该连接的终端输出，并占住一个 runtime worker。
- 骨架和完整列表各扫一遍，共两遍。
- 修法：`collect` 整体放进 `spawn_blocking`；骨架与完整列表共用一次扫描结果。

## 4. 通过项

- `abiFilters` 与 `docs/Design.md` 的 `--target-platform android-arm64` 构建一致；下载页与 README 已写"仅 arm64"。
- `OpenProject`、`CloseProject` 仍返回完整列表，行为不变。
- 测试夹具 `ask_projects_full` 在旧实现上会因收不到第二条而超时失败，不是空测试。
- `remote_e2e.rs` 补了"等 git 信息补齐"，与两段式一致。
- 解析失败时退回中性提示，不误导用户。

## 5. 发布前清单

| 步骤 | 验收 |
|---|---|
| 修 #1、#2，补 #5 的测试 | `cargo test --workspace` 通过，新增测试在旧实现上失败 |
| 修 #3、#4 | 手测：200+ 仓库宿主机上，列表首屏 < 1 秒，分支与改动标记渐进出现且刷新不闪空 |
| 确认 #7 出处 | 提交信息写明来源 |
| #6 统一版本号并写 CHANGELOG | 构建产物版本号为 0.1.1 |

## 6. 复查（修复后）

验证：`cargo fmt --check`、`clippy -D warnings`（rd-core、rd-host、rd-workbench）通过；`cargo test -p rd-core -p rd-host` 与 `rd-workbench` 的 `remote_e2e` 全部通过，含新增的 `project_list_arrives_as_skeleton_then_filled`。Flutter 测试未跑。

### 6.1 原问题关闭情况

| # | 状态 | 说明 |
|---|---|---|
| 1 | 已关闭 | 按 `PROTO_VERSION` 与 `lo`、`hi` 比较，两个方向各有一例单测 |
| 2 | 部分 | 扫描已进 `spawn_blocking`，骨架与完整列表共用一次扫描；遗留见 N1 |
| 3 | 部分 | 每连接一个补全任务，新请求取消旧任务，连接结束取消；遗留见 N2，且无测试 |
| 4 | 部分 | App 端合并旧值已做；遗留见 N3、N4 |
| 5 | 部分 | 补了"先骨架后完整"；"慢仓库不阻塞第一条"、取消与去重仍无测试 |
| 6 | 部分 | 工作区、App、`Cargo.lock`、CHANGELOG 已升；遗留见 N5、N6 |
| 7 | 已关闭 | CHANGELOG 写了出处（官方文档 Mobile push notifications 章节）；本次未核对该出处 |
| 8 | 已关闭 | 已写入 `Remote-Dev-Known-Limits.md` |

### 6.2 新发现的遗漏

| # | 级别 | 位置 | 问题 | 修法 | 验收 |
|---|---|---|---|---|---|
| N1 | P1 | `handler.rs` `loop_messages` 的 `ListProjects` 分支 | `collect_blocking(...).await` 在 `select!` 的 recv 分支里内联等待：不占线程，但扫描期间这条连接的循环停转，终端输出和其他请求排队（回复通道容量 32） | 把 `collect_blocking`、发骨架、`list_full` 都放进 fill 任务，经 `notices` 按序发送；取消即同时覆盖扫描 | 扫描卡住时同连接的终端输出不延迟 |
| N2 | P1 | `handler.rs` `handle_slow` 的 `OpenProject`、`CloseProject` | 它们各自 `list_full`，与 fill 任务互不协调：旧 fill 在 `CloseProject` 之后才到，会把已关闭的项目重新推给手机 | 打开、关闭项目时先取消 fill；或让 fill 统一承担这两处的列表推送 | 测试：补全进行中关闭项目，最后一条 `Projects` 不含该项目 |
| N3 | P1 | `remote_terminal.dart` `_mergeProjects` | 新增合并逻辑没有 Dart 测试 | 在 `remote_terminal_test.dart` 补：骨架不覆盖已有分支与改动标记；完整列表正常覆盖；已关闭项目不残留 | 三条用例，去掉合并逻辑后第一条失败 |
| N4 | P2 | `crates/rd-workbench/src/remote.rs:940` | 桌面工作台收到 `Projects` 仍整体替换，刷新时分支与改动标记同样闪空 | 同样沿用旧值；或评估是否接受 | 桌面端刷新不闪空 |
| N5 | **P0（发布流程）** | `scripts/gen-site-downloads.py:28,39` | 文件名写死 `RustDev-Android-0.1.0.apk`、`rustdev-host_0.1.0-1_amd64.deb`；对 `v0.1.1` 运行会报"Release 里缺这些附件"并退出，网站下载区块无法更新 | 文件名按 tag 去掉 `v` 后拼接版本号 | 对 v0.1.1 的 Release 能生成下载区块 |
| N6 | P2 | `THIRD-PARTY-NOTICES.md:10665`、`apps/rd_app/assets/licenses/rust-third-party.txt:3109` | 自家 crate 仍列 0.1.0（App 内"开源许可"页会显示） | 发布前用 cargo-about 重新生成 | 两处不再出现自家 crate 的 0.1.0 |
| N7 | P2 | `README.md:16,128`；两个网站页成熟度格 | README 状态行仍写"预览版 0.1.0"，对比表成熟度格已是 0.1.1；下载链接在发布前仍指向 v0.1.0 | 发布 v0.1.1 时一并改状态行和下载区块 | 全文版本口径一致 |
| N8 | P3 | `scripts/windows/installer.iss:9` | 缺省版本 `0.1.0`；打包脚本会传入覆盖，仅单独运行时受影响 | 改为 `0.1.1` | — |
| N9 | P3 | `docs/Competitive-Roadmap.md` | 0.1.1 四项未标完成 | 发布时标注 | — |

### 6.3 修复结果

| # | 状态 | 做法与验证 |
|---|---|---|
| N1 | 已修 | 扫描、发骨架、`list_full` 全部放进 fill 任务经 `notices` 按序发送，连接处理循环不再等扫描。**没有确定性测试**：要让扫描变慢只能造 2 万个目录，耗时不稳，已接受 |
| N2 | 已修 | `OpenProject`、`CloseProject` 先取消 fill。`handler.rs` 的 `fill_tests::opening_or_closing_a_project_cancels_the_running_fill` 直接测 `handle_slow`；分别去掉两处取消，该测试都失败。e2e 的 `closing_a_project_during_fill_does_not_resurrect_it` 改走真实 `CloseProject`，但补全与关闭谁先结束不确定，去掉取消它仍通过，只作集成冒烟 |
| N3 | 已修 | `remote_terminal_test.dart` 三条用例；去掉合并后失败 |
| N4 | 已修 | `rd-workbench` 的 `merge_projects` 与两条单测；去掉合并后两条都失败 |
| 补测 | 已做 | `repeated_list_projects_keeps_only_one_fill_running`：连发 40 次 `ListProjects`，去掉取消后收到 40 份完整列表而失败 |
| N5 | 已修 | `gen-site-downloads.py` 文件名按 tag 填版本号 |
| N6 | 已修 | 两处第三方声明中自家 crate 改为 0.1.1 |
| N8、N9 | 已修 | `installer.iss` 缺省版本改 0.1.1；路线图 0.1.1 四项标 ✅ |
| N7 | 保留 | README 与网站的下载链接、文件名仍指向 v0.1.0，这是对的：v0.1.1 的 Release 发布后再用 `gen-site-downloads.sh v0.1.1` 更新 |

验证：`cargo fmt --check`、`cargo clippy --workspace --all-targets -D warnings`、`cargo test --workspace`（全部通过）；`flutter analyze` 无问题、`flutter test` 全部通过。
