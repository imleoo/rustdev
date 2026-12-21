# 开源发布差距评估（2026-12-20）

基线 `main` @ `6373c0f`，工作区干净，macOS arm64，Rust 1.95。取代 [Release-Readiness-v0.1](Release-Readiness-v0.1) 的状态判断（该页 B1、B2、B3、B5 已修，B6 已加 CI 但 main 当前是红的）。仓库 `imleoo/rustdev` **已经是 PUBLIC**，所以下面的“发布”指打标签、发 Release 附件和对外宣布，不是首次公开。

## 0. 处理进展（2026-12-21）

| # | 状态 | 做了什么 / 还差什么 |
|---|---|---|
| B1 24 个测试失败 | ✅ | `rd-host` 测试夹具改用邮箱登录；`cargo test --workspace` 559 通过，release 模式的 `rd-host` 也全过 |
| B2 `cargo fmt` | ✅ | 单独一个提交；CI 的 `rust`、`flutter` 在 `main` 上全绿 |
| B3 私有漏洞报告 | ✅ | 已开启，`enabled: true` |
| B4 版本基线 | ✅ | 统一 `0.1.0`（App `0.1.0+1`），CHANGELOG 已写；标签 `v0.1.0` 已创建并指向 `9891d39`，Release 标题标注预览版（未勾选 pre-release，见 Release-Candidate） |
| B5 候选包 | ⚠️ 部分 | 同一 SHA 构建 Linux、macOS、Windows、Android 并核验，已公开为预览版 Release（见 [候选记录](Release-Candidate)）。**步骤 2、3 的人工验收没有做就发布了**：所有平台的真机启动与冒烟、macOS 干净机器启动均未做；Android 用新生成的密钥签名，只含 arm64 原生库 |
| P1-1 手机号残留 | ✅ | 文档与 `server.yaml.example` 对齐。`TencentSms`、`--sms`、`--country-codes` 的代码**保留**（无入口可达），文档标“已无效”；是否删除仍待你决定 |
| P1-2 README | ✅ | 面向外部用户重写，含截图、三步自建、英文摘要 |
| P1-3 内部文档 | ✅ | `Commercial-Product-Review.md` 移出 HEAD；其余评审文档判断为工程记录，保留 |
| P1-4 社区文件与设置 | ✅ | CONTRIBUTING、CODE_OF_CONDUCT、Issue/PR 模板；10 个 topics；Dependabot 安全更新开启；`main` 保护：必须通过 `rust`、`flutter` 才能合并 PR，禁止强推与删除。`enforce_admins` 为 `false`，所有者仍可直接推送 |
| P1-5 第三方声明 | ✅ | Rust 依赖完整清单已生成（`scripts/gen-third-party.sh`），App 内有“开源许可”页；Mermaid 补全为 `mermaid@11.17.2` 在 npm 上的全部 112 个生产依赖及其许可证文本（比实际打进 `mermaid.min.js` 的多，宁多勿漏）。仍有的局限：Dart 依赖的许可证由 Flutter 在 App 内汇总，不在本文件里 |
| P1-6 依赖告警 | ✅ | 24 → 9；逐条处置见 [依赖告警处置记录](Dependency-Advisories) |
| P1-7 yanked 依赖 | ✅ | 5 个已升级；`ab_glyph` 须同时升级（否则 Linux 编译失败，CI 才发现） |
| P2 个人路径 | ✅ | 已换成中性路径 |
| P2 过期分支 | ✅ | 远端只剩 `main` |
| P2 提交邮箱 | — | 按评估建议不改 |
| P2 release 模式测试 | ✅ | `rd-host` 全过 |
| P2 `unsafe` 132 处 | ❌ | 未审计 |

另修了评估之外发现的问题：运营后台刷新退出登录；远程终端在宿主机把共享尺寸改回旧值后停在错误行数（Linux CI 稳定复现）；Windows 候选包的 SHA256SUMS 用了 CRLF，Linux 与 macOS 的 `sha256sum -c` 会报找不到文件。

**一次未复现的失败：** 全量测试中 `external::tests::tools_running_inside_the_hosts_own_sessions_are_never_listed_or_taken_over` 失败过一次（`list_excluding` 没有排除宿主机自己 PTY 里的进程），之后连续 45 次整库测试（含 CPU 加压）、80 次单测、多次全量均通过。**未找到根因。**

## 1. 结论

**不能发布。** 阻断项 5 个，其中前 3 个是同一次提交（`6373c0f` 去掉手机号登录）留下的，合计半天内可修。补齐后可发 `v0.1.0` 预览版；不建议标 1.0（理由见 §5）。

| 维度 | 状态 | 证据 |
|---|---|---|
| 密钥与隐私 | ✅ | `server.yaml` 里 11 个值，10 个在工作树与全部历史中命中 0 次；第 11 个是通用用户名（6 位，属 root/ubuntu 一类），不算敏感。GitHub secret scanning 与 push protection 已开 |
| 许可证 | ✅ | `MIT OR Apache-2.0`，`LICENSE-MIT`、`LICENSE-APACHE`、各 crate `license` 字段齐 |
| 依赖漏洞 | ✅ | `cargo audit` 漏洞 0（`serde_json` 已是 1.0.157）；24 条告警见 P1-6 |
| clippy | ✅ | `-D warnings` 通过 |
| Flutter | ✅ | `flutter analyze` 0 问题；`flutter test` 71 通过 |
| Android | ✅ | release 缺 `key.properties` 时构建直接失败，不退回 debug 签名；`device.key` 已排除出云备份与设备迁移 |
| Rust 测试 | ❌ | 24 个失败，见 B1 |
| 格式 | ❌ | `cargo fmt --check` 12 处差异，见 B2 |
| CI | ❌ | main 最近 4 次 `ci` 全部失败，最近一次成功是 `a8a2114` |
| 漏洞上报渠道 | ❌ | 见 B3 |
| 版本与发布物 | ❌ | 见 B4、B5 |

## 2. 阻断项

| # | 问题 | 证据 | 动作 | 验收 |
|---|---|---|---|---|
| B1 | **24 个 Rust 测试失败**：`rd-host` 的 `protocol_e2e` 20 个全挂、`account_e2e` 4 个挂 | 根因：`6373c0f` 只把 `rd-server` 的测试夹具迁到邮箱，`crates/rd-host/tests/common/mod.rs:126` 的 `phone_login` 仍用手机号发 `SendCode`，服务端按新规则返回 `MethodUnavailable`，断言 `CodeSent` 失败。其余目标全过（rd-core 15、rd-host 单测 140、rd-server 全部、rd-workbench 112、host-ui 96 等） | 把 `phone_login` 及其调用方（`account_e2e.rs`、`protocol_e2e.rs`）改为邮箱标识，函数名同步改；参照 `rd-server/tests/common` 的做法 | `cargo test --workspace --no-fail-fast` 0 失败 |
| B2 | **`cargo fmt --check` 差异 12 处** | `rd-workbench/src/remote.rs` 5、`rd-server/src/accounts/mod.rs` 2、`rd-host-ui/src/remote_tests.rs` 2，另 3 个文件各 1。CI 的 fmt 是第一步，失败后 clippy、test、audit 都被跳过，**所以 CI 从未在 Linux 上跑过这几次提交的测试** | `cargo fmt --all`，与 B1 分开提交 | CI 的 `rust` 作业整体绿 |
| B3 | **`SECURITY.md` 指向的上报渠道没开** | `gh api .../private-vulnerability-reporting` 返回 `enabled: false`；文件末尾自己也写了需要维护者手动开启 | 仓库 Settings → Code security → 开启 Private vulnerability reporting | Security 标签页出现 “Report a vulnerability” |
| B4 | **没有版本基线** | 工作区 `0.0.1`、`rd_app_bridge 0.1.0`、App `1.0.0+1`；`git tag` 为空；`CHANGELOG.md` 只有 3 行“未发布”概述；GitHub Releases 为空 | 统一 `0.1.0`（App 用 `0.1.0+1`）；CHANGELOG 按用户可见变化写条目；合入后打 `v0.1.0` | 三处版本一致；标签存在；Release 为 draft 预览版 |
| B5 | **没有任何通过验收的发布附件** | `macos.yml`、`linux.yml` 零运行记录；`windows.yml` 仅 12-18、12-19 的 3 次 push 触发且全部失败（当时还是旧触发方式）；未见正式签名的 Android APK | 按 [Release-Candidate](Release-Candidate) 步骤 1–3：同一 SHA 手动跑三个 candidate，核对 `BUILD-COMMIT`、SHA-256、真机冒烟；Android 用正式 keystore 签名并 `apksigner verify` | 候选记录表（SHA、产物、SHA-256、签名状态、验收人）填完 |

B1、B2 修完后 CI 才能给出可信结论。B5 依赖 B1–B4。

## 3. 发布前应完成（P1）

| # | 问题 | 证据 | 动作 |
|---|---|---|---|
| P1-1 | 手机号下线后文档与配置仍按旧功能描述 | `docs/Accounts.md` 23 处、`Operations.md` 13 处、`Deployment.md` 4 处、`Design.md` 仍写手机号、短信、腾讯云；`server.yaml.example` 仍有 `tencent` 段；`sender.rs` 的 `TencentSms` 与 `--sms` 参数仍在，但已无入口可达（`Accounts::parse` 拒绝非邮箱） | 文档按“只支持邮箱”重写或在每页顶部标注；`server.yaml.example` 删 `tencent` 段；`TencentSms` 是保留还是删除由你决定，本评估不替你删 |
| P1-2 | README 面向维护者，外部用户无法上手 | 只有中文；无截图；无“三步跑通”；含“同步到 GitHub wiki”这类内部流程；官方安装包内置维护者的 `RD_SERVER`/`RD_PIN`，外部用户必须自建中继并自行打包，README 只在末尾一句话提到 | 首屏写清：是什么、必须自建中继、预览版状态；加最短自建路径（链到 `Deployment`）；加截图；加英文摘要；wiki 同步流程移到 `docs/` |
| P1-3 | 内部评审文档随仓库公开 | `docs/Commercial-Product-Review.md` 含定价与付费试点门槛；`P0-Validation-Report.md`、`Host-UI-Design-Review.md`、`Acceptance.md` 为内部评审。仓库已公开，历史里已经有，移出只影响 HEAD | 逐页决定公开或移出；`Commercial-Product-Review.md` 建议移出 |
| P1-4 | 社区文件与仓库设置缺失 | community profile 57%：无 `CONTRIBUTING`、`CODE_OF_CONDUCT`、Issue/PR 模板；topics 为空；Dependabot 安全更新关闭；main 无分支保护，CI 红仍可直接推送 | 补三份文件与两个模板；加 topics；开 Dependabot；main 设为必须通过 `ci` 才能合并 |
| P1-5 | 第三方声明不完整 | `THIRD-PARTY-NOTICES.md` 只有 Mermaid，且文中自述“不是完整清单”。含 Rust、Flutter 依赖的二进制一旦分发，MIT/Apache 依赖需随附声明 | 用 `cargo about`（Rust）与 Flutter 的 `LicenseRegistry` 导出清单，随安装包交付 |
| P1-6 | 24 条依赖告警无处置记录 | 其中 `heapless` 9 条公告经 `postcard` 引入，`glib 0.18.5`、`rand 0.7.3` unsound；`bincode`、`fxhash`、`ttf-parser`、`zvariant` 等 unmaintained。**可达性未核实** | 先试 `postcard` 去掉 `heapless` 路径；其余写入 `deny.toml`，每条注明理由与复核日期 |
| P1-7 | 5 个已 yank 的依赖版本 | `serde`、`serde_core`、`serde_derive` 1.0.229，`ecdsa` 0.17.0，`owned_ttf_parser` 0.25.1。`cargo update --dry-run` 显示都有同级补丁版（serde 1.0.230、ecdsa 0.17.1、owned_ttf_parser 0.25.3） | `cargo update -p` 这 5 个后全量测试 |

## 4. 可延后（P2）

| 项 | 说明 |
|---|---|
| 测试夹具个人路径 | `rd-host/src/lib.rs:665` 含 `D:\Leoobai\rustdev`，换成中性路径 |
| 13 个过期远端分支 | `verify/*`、`fix/*` 均已合并或用完，发布前清掉 |
| 提交邮箱 | 13 个提交用个人 gmail。仓库已公开，改写历史对隐私无补救作用，还会破坏 fork 和已有 PR，**不建议改** |
| `session.rs` 慢订阅者测试 | 上一轮记录 release 模式稳定失败（B4 旧）。本轮只跑了 debug，11 通过，release 未复测 |
| `unsafe` 132 处 | 上轮统计，未逐处审计 |

## 5. 为什么不标 1.0

下表来自仓库自己的 Roadmap 与 Known-Limits，本轮没有重新验证。

| 未完成项 | 来源 |
|---|---|
| 手机端真机：Markdown 编辑、横屏、冲突对话框未验证 | Roadmap P7 |
| Linux 宿主机界面显示未验证；Windows ConPTY、托盘退出待真机 | Roadmap P6、P8；Known-Limits |
| 会话接管：仅 claude；跨用户隔离与真实 claude 完整接管未验证 | Roadmap P10 |
| 开放注册前置：图形验证码未做 | Roadmap §风险 |
| 协议版本已到 6，无兼容承诺 | Known-Limits |

开源代码与官方托管中继是两件事。README 需明确写“官方中继仅限邀请，请自建”，否则外部用户装了官方包会连不上。

## 6. 本轮没有做

- 未构建 Linux、Windows、Android 产物，未上真机。
- 未用 gitleaks 扫描，用 `server.yaml` 实际取值反查工作树与历史代替，只覆盖这 11 个值。
- 未做密码学与协议评审、模糊测试。
- `heapless`、`rand`、`glib` 告警未做可达性分析。
- 未复测 release 模式测试。

## 7. 执行顺序

```
B1 修夹具 ─┐
B2 cargo fmt ─┼─▶ CI 变绿 ─▶ B4 统一版本+CHANGELOG ─▶ B5 候选包验收 ─▶ 打 v0.1.0 draft Release
B3 开私有漏洞报告（独立，现在就能做）
P1-1~P1-7 可与 B4 并行，其中 P1-2、P1-3、P1-5 须在公开 Release 前完成
```

## 8. 复现命令

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --no-fail-fast          # B1：protocol_e2e、account_e2e 失败
cargo audit
cargo update --dry-run -p serde -p serde_core -p serde_derive -p ecdsa -p owned_ttf_parser   # P1-7
(cd apps/rd_app && flutter analyze && flutter test)
gh api repos/imleoo/rustdev/private-vulnerability-reporting   # B3
gh run list --workflow ci.yml --limit 6
```
