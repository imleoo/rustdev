# 0.2.0 代码复查

- 范围：`v0.1.1..7ae2d30`（37 个文件，+1551 / −31），分支 `fix/0.2.0-review`，未提交。
- 验证：`cargo fmt`、`clippy --workspace -D warnings`、`cargo test --workspace --locked`、`flutter analyze`、`flutter test`（87 项）全过；Android 调试包在修复后能构建。
- 未验证：真机通知、真机滚动历史、桌面 GUI 里的确认框（egui 无头测试之外）。

## 1. 已修

| # | 级别 | 位置 | 问题 | 修法 | 验证 |
|---|---|---|---|---|---|
| 1 | P0 | `apps/rd_app/android/app/build.gradle.kts` | `flutter_local_notifications` 要求开启 core library desugaring，缺它 Android 构建在 `checkDebugAarMetadata` 失败 | 开 `isCoreLibraryDesugaringEnabled`，加 `desugar_jdk_libs:2.1.4` | 关掉后重建确认失败，打开后 `app-debug.apk` 构建成功 |
| 2 | P0 | `rd-host` CLI、`rd-host-tui` | 宿主机确认加入默认开启，但 CLI 没有确认入口也没有自动放行参数，TUI 只显示文字没有按键，两者的新设备 60 秒后全部被拒 | CLI 加 `--auto-confirm` 并在终端打印请求；TUI 自动弹确认框（y 允许，n / Esc 拒绝），走原有“画出来才算”的确认框机制 | `a_device_waiting_for_confirmation_pops_a_prompt_and_only_y_allows` |
| 3 | P1 | `rd-host/src/lib.rs` `wait_device_confirm` | 同一设备等待期间重连，第二个请求顶掉第一个的发送端，先结束的又删掉第二个的登记，确认框消失、第二条连接必超时被拒；两个设备同时等时界面只能看到后一个 | 按指纹合并请求，共用一个 `watch` 决定；`pending_confirm` 始终指向最早的未决请求；去掉经命令通道转发的绕路 | `reconnecting_while_pending_shares_one_confirmation`（旧代码失败）、`rejecting_a_device_closes_it_and_the_next_attempt_asks_again` |
| 4 | P1 | `apps/rd_app/lib/main.dart`、`notify.dart` | `main` 里 `await` 通知权限弹窗，首次启动用户不点选，界面一直不出现；非 Android 平台与测试环境初始化会抛错 | 权限请求放到 `runApp` 之后且不等待；非 Android 为空操作；弹通知失败只记日志 | `flutter test` 全过 |
| 5 | P1 | `remote_terminal.dart` Attached | 重连回同一会话时保留本地旧内容，宿主机又补发整段历史，向上翻到的是重复内容 | Attached 一律先清屏与滚动缓冲，由补发的历史重建 | `重连回同一会话：…不能叠在一起`（旧逻辑下得到 2 份） |
| 6 | P1 | `rd-workbench/src/remote.rs` | 桌面远程视图刷新同一会话时，快照前补发的历史被当作实时输出追加进现有终端 | Attached 到 Snapshot 之间的 `Output` 丢弃 | `history_replayed_before_the_snapshot_is_not_appended_to_the_live_terminal`（去掉守卫即失败） |
| 7 | P1 | `sendComposer` | 撰写栏无条件发 `ESC[200~`，没开 bracketed paste 的程序会把 `^[[200~` 当输入显示 | 按终端模型的 `bracketedPasteMode` 决定；没开时多行用回车分行 | 两条撰写栏测试 |
| 8 | P2 | `rd-host/src/notify.rs` | 测试用 `Watcher::real()` 会扫本机真实 `~/.claude/sessions`，结果随机器状态变；`seen` 只增不减；文档称校验“启动时间与文件名”但代码没有 | 新增 `only_claude`；按文件路径清理已消失的记录，读到半截文件时保留记录（否则正好在 busy→idle 写入瞬间漏通知）；改正注释 | 新增 2 条测试 |
| 9 | P2 | `update.rs` | 非 403 的 HTTP 状态一律报“GitHub 不可达”（无 Release 时是 404） | 报 `GitHub 返回 <状态码>` | 编译通过 |
| 10 | P2 | 桌面宿主机面板 | 面板收起时确认框不可见，60 秒后自动拒绝 | 有待确认设备时不允许收起 | 编译通过 |
| 11 | P2 | `Notifier` 点击处理 | `pendingSession` 无人读取，宿主机也从不带会话号，“点击回到该会话”不成立 | 删除死代码，CHANGELOG 改为“点击打开 App” | — |
| 12 | P2 | `website/privacy.html`、`Data-Inventory.md` | 称“不向第三方发送个人数据”，但“检查新版本”会把 IP 暴露给 GitHub；页内链接指向站点之外的相对路径 | 补写 GitHub 请求；链接改 GitHub 绝对地址 | — |
| 13 | P2 | `docs/Design.md`、`CHANGELOG.md` | 协议范围仍写 4..=6；CHANGELOG 声称 TUI 与命令行都有确认入口 | 改为 4..=7，补 v7 说明，更正确认入口描述 | — |

| 14 | P2 | 设备确认只存内存 | 宿主机每次重启后每台设备都要重新确认，笔记本重开后手机连不上，直到有人在宿主机上点允许 | 已确认指纹写入 `<密钥文件>.confirmed`（先写临时文件再改名），启动时读回 | `a_confirmed_device_is_not_asked_again_after_the_host_restarts` |
| 15 | P2 | 通知与会话映射 | `SessionWaiting.session` 恒为 `None`，正在看的会话完成时也弹通知 | 通知事件带进程号；宿主机按会话号（Unix）或 Job 进程列表（Windows）匹配会话；App 在前台且正看着该会话时不弹 | `a_pid_is_matched_to_the_host_session_it_runs_in`、`会话在等你：正在前台看着的那个会话不弹通知…` |
| 16 | P2 | 版本号 | `appVersion`、`Cargo.toml`、`pubspec.yaml` 三处手工同步，无守护 | 加测试比对三处 | `版本号` 组 |

## 2. 未修

| # | 问题 | 影响 | 下一步 |
|---|---|---|---|
| C | 滚动历史是原始字节回放，不是屏幕行；全屏 TUI（claude）输出里有大量光标移动，向上翻到的内容可能错位；上限 2 MiB 在中间截断，开头可能是半截转义序列 | 手机上翻看的历史对全屏程序不可靠 | 先真机看效果，再决定是否改为按行保存；没有真机数据前不动 |
| E | Windows 的“进程属于哪个会话”只编译、没跑过（`owns_pid` 的 Windows 分支用 Job 进程列表） | Windows 宿主机上可能仍带空会话号，退化为多弹一次通知 | 在 Windows 宿主机上验证 |
