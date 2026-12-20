# 首个开源版本发布前检查

检查日期 2026-12-19 · 基线 `main` @ `f816ada`（工作区干净）· 平台 macOS arm64 · 工具链 Rust 1.95

## 1. 结论

**不具备发布条件。** 代码质量与测试基础够用，缺的是开源发布的法律与工程门槛：6 个阻断项，其中 5 个半天内能修完。补齐后可作为 **v0.1 预览版**发布；不建议直接标 1.0，原因见 §5。

| 维度 | 结论 | 依据 |
|---|---|---|
| 密钥与隐私泄露 | ✅ 通过 | 本机 `server.yaml` 的 IP、域名、公钥在工作树与全部 47 个提交历史中命中 0 次；`.gitignore` 覆盖密钥、令牌、账号库；无私钥或 API Key 形态字符串 |
| 自动化测试 | ⚠️ 有一条不稳定测试 | Rust 548 通过；Flutter 71 通过；见 B4 |
| 静态检查 | ⚠️ | clippy 0 error、约 60 条 warning；`cargo fmt --check` 差异 44758 行（全仓库未格式化）；`flutter analyze` 7 条 info |
| 依赖安全 | ❌ | `cargo audit`：3 个漏洞、24 条告警；见 B2 |
| 依赖许可证 | ✅ | 818 个依赖无 GPL-only；MPL-2.0 共 6 个（文件级，不传染）；`self_cell`、`r-efi` 为多许可证可选宽松项 |
| 服务端安全默认值 | ✅ | 默认要求同账号才路由；运营后台只许环回地址；令牌常量时间比较；按 IP 失败锁定；Host 白名单防 DNS 重绑定；CSP 与 `X-Frame-Options`；发布版 App 只接受 `wss://` |
| 开源文件 | ❌ | 无 LICENSE、SECURITY、CONTRIBUTING、CHANGELOG |
| CI | ❌ | 只有 3 个 release 触发的打包流水线，推送与 PR 不跑任何检查 |

## 2. 阻断项（发布前必须完成）

| # | 问题 | 证据 | 动作 | 验收 |
|---|---|---|---|---|
| B1 | 无许可证：法律上他人无权使用、修改、分发 | 根目录无 `LICENSE*`；各 `Cargo.toml` 无 `license` 字段 | 维护者选定许可证（建议 `MIT OR Apache-2.0`，与 Rust 生态和依赖一致）；加 `LICENSE-*`，在 `[workspace.package]` 写 `license` | `cargo metadata` 中每个工作区 crate 的 `license` 非空；README 写明许可证 |
| B2 | 3 个已披露漏洞，来自同一个依赖 `serde_json 1.0.154` | RUSTSEC-2026-0649、0650（不可信输入栈溢出）、0659；修复版本 ≥1.0.157；rd-server、rd-host、rd-host-ui 都依赖它 | `cargo update -p serde_json` 后全量测试 | `cargo audit` 漏洞数为 0 |
| B3 | Android release 用 debug 证书签名；应用名 `rd_app`；`applicationId` 与签名处仍是模板 TODO | `apps/rd_app/android/app/build.gradle.kts:23,35-37`；`AndroidManifest.xml:4` | 建 release keystore（不入库，`key.properties` 已被忽略）；配置 `signingConfigs.release`；`android:label` 改为产品名；删除 TODO 注释 | `apksigner verify --print-certs` 显示的不是 Android Debug；桌面显示产品名 |
| B4 | 发布流水线的测试关卡会随机失败，且 release 模式稳定失败 | `rd-host/tests/session.rs:209` `slow_consumer_is_dropped_without_blocking_the_session`：debug 单跑 5/5 通过；debug 全量并发 1 次失败、1 次通过；`--release` 2/2 失败（0.01 秒即失败）。三个打包流水线的 Test 步骤都跑它，打标签发布会随机被挡 | 先判断：宿主机侧丢弃慢订阅者后会走 `resync_or_finish` 重新同步，是设计内行为，不是产品缺陷。缺陷在测试：洪流 4 MB / 读块 16 KB 约等于队列深度 256，“快”订阅者不够快也会被丢。修法：让快订阅者在独立任务里持续消费，或让洪流分批产出 | 连续 20 次 `cargo test -p rd-host --test session` 与 10 次 `--release` 全过 |
| B5 | 无漏洞披露渠道 | 无 `SECURITY.md` | 写 `SECURITY.md`：私下上报方式、响应时限、受支持版本；开启 GitHub 私有漏洞报告 | 文件存在，GitHub Security 标签页显示策略 |
| B6 | 无 PR/推送检查，质量只靠本机 | `.github/workflows/` 仅 `linux/macos/windows.yml`，全部 `on: release` | 新增 `ci.yml`：`cargo fmt --check`、`cargo clippy -D warnings`、`cargo test --workspace`、`cargo audit`；Flutter `analyze` 与 `test`。首次需一次性 `cargo fmt --all`（单独一个提交，便于 blame 跳过） | 一个故意引入 clippy 警告的 PR 被 CI 拒绝 |

## 3. 建议在 v0.1 前完成（P1）

| # | 问题 | 证据 | 动作 |
|---|---|---|---|
| P1-1 | 手机设备私钥可能随系统备份导出：它是控制宿主机终端的凭据 | 密钥存在 `getApplicationSupportDirectory()/device.key`（`app_env.dart:33-35`）；清单未设 `android:allowBackup`，默认开启；路线图承认“密钥进系统安全存储”未做 | `allowBackup="false"` 并补 `dataExtractionRules` 排除 `device.key`；中期迁到 Android Keystore |
| P1-2 | 第三方代码无署名 | `rd-host-ui/assets/mermaid.min.js`（3.5 MB，mermaid 11.17.2，MIT）整包入库，无许可证文本 | 加 `THIRD-PARTY-NOTICES`；用 `cargo about` 或同类工具生成 Rust 依赖清单 |
| P1-3 | 版本号三套 | 工作区 `0.0.1`、`rd_app_bridge 0.1.0`、App `1.0.0+1`；无 git tag；无 CHANGELOG | 统一为 `0.1.0`；打 `v0.1.0` 标签；建 `CHANGELOG.md` |
| P1-4 | README 面向内部 | 只有中文；无许可证、无外部用户的快速上手、无截图；官方安装包内置维护者的 `RD_SERVER`/`RD_PIN`（`package-*.sh`），外部用户须自建服务器并自行打包 | README 首屏写清“这是什么、是否需要自建中继、三步跑通”；自托管路径链到 `docs/Deployment.md`；加英文摘要 |
| P1-5 | 内部评审文档会随仓库公开 | `docs/Commercial-Product-Review.md`（定价与转化策略）、`Acceptance.md`、`P0-Validation-Report.md` | 逐页决定公开或移出；`Commercial-Product-Review.md` 建议移出 |
| P1-6 | 间接依赖告警 | `heapless 0.7.17`（9 个 unsound 公告）经 `postcard` 引入；`glib 0.18.5`、`rand 0.7.3` unsound；`bincode`、`fxhash`、`ttf-parser` 等 unmaintained | **未核实是否可达**。先试 `postcard` 关闭默认特性；其余记入 `deny.toml` 的 ignore 并写明理由 |

## 4. 可延后（P2）

| 项 | 说明 |
|---|---|
| clippy 约 60 条 warning | 集中在 `rd-host-ui/panes.rs`(11)、`widgets.rs`(7)、`rd-workbench/workbench.rs`(5)；含 6 处 `egui::Id::new` 已弃用 |
| `flutter analyze` 7 条 info | `unnecessary_underscores`、`avoid_print` 等 |
| 提交元数据 | 6 个提交用个人 gmail 邮箱，其余用 GitHub noreply；公开前决定是否改写 |
| 测试夹具个人路径 | `rd-host/src/lib.rs:558` 含 `D:\Leoobai\rustdev` |
| `unsafe` 132 处 | 主要是 libc、Windows FFI 与测试；本轮未逐处审计 |

## 5. 为什么不建议标 1.0

下表来自仓库自己的路线图与验收文档，本轮没有重新验证。

| 未完成项 | 来源 |
|---|---|
| 手机端真机：Markdown 编辑、横屏、冲突对话框未验证 | Roadmap P7 |
| Linux 宿主机界面显示未验证；Windows 的 ConPTY、托盘退出待真机 | Roadmap P6、P8；Known-Limits |
| 会话接管：仅 claude；跨用户隔离与真实 claude 完整接管未验证 | Roadmap P10 |
| 托管服务公开注册的前置条件：图形验证码 ❌、告警 ❌、恢复演练 ❌、短信模板 ⏳、隐私政策 | Acceptance S4、O5、O6、D4 |
| 协议版本已到 6，无兼容性承诺 | Known-Limits |

开源代码与运营托管服务是两件事：前者只需清完 §2；后者的缺口只影响是否对外开放注册，建议 README 明确写“官方中继仅限邀请”或“请自建”。

## 6. 本轮没有做的

- 未在 Linux、Windows 上构建或跑测试（只有 CI 在 release 时跑）。
- 未构建 Android APK，未上真机。
- 未做密码学与协议评审、模糊测试；Noise 的使用方式只读了入口，没有逐行审。
- 历史密钥扫描只覆盖已知形态和本机 `server.yaml` 的实际取值，没有用 gitleaks 一类工具。
- `cargo audit` 的 `heapless`、`rand`、`glib` 告警未做可达性分析。

## 7. 复现命令

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo fmt --all -- --check
cargo clippy --workspace --all-targets
cargo test --workspace --no-fail-fast
cargo test -q --release -p rd-host --test session slow_consumer   # B4，稳定失败
cargo audit                                                        # B2
(cd apps/rd_app && flutter analyze && flutter test)
```
