# 0.3.0 质控报告

质控对象：`main` 上 0.2.0 复查之后的新增内容，共两块。

- **质控时结论**：不能发布，有 1 个 P0（登录不可用）和 1 个会让 CI 变红的 P1。
- **修复后（分支 `fix/0.3.0-qc`）**：Q-01 至 Q-05 已修并有测试；Q-06 复核后撤回（我判断错了）；真机未验证，见 §5。

| 范围 | 内容 |
|---|---|
| 已提交 | `0763054` 0.3.0 #14：App 接管界面（桥接层、`RemoteTerminal`、会话页、2 个测试） |
| 未提交（工作区，16 改 + 2 新） | 设备私钥进 Android Keystore（`secure_storage.dart`、`app_env.dart`、`noise.rs`、桥接层 `device_key_hex`）、`docs/E2E-Threat-Model.md`、路线图 #16 |

## 1. 自动检查

| 项 | 命令 | 质控时 | 修复后 |
|---|---|---|---|
| 格式 | `cargo fmt --all -- --check` | ✅ | ✅ |
| Lint | `cargo clippy --workspace --all-targets --locked -- -D warnings` | ✅ | ✅ |
| Rust 测试 | `cargo test --workspace --locked` | ✅ 583 | ✅ 587（新增 4 条桥接层身份测试） |
| Dart 测试 | `flutter test` | ✅ 89 | ✅ 101（新增 12：密钥路径 8、启动页/登录页/守卫 3、接管被拒 1） |
| Dart 静态检查 | `flutter analyze`（CI 同款，`ci.yml:59`） | ❌ 退出码 1（Q-02） | ✅ 退出码 0 |
| Android 构建 | `flutter build apk --debug` | ✅ | ✅ 重新生成 frb 绑定后重建成功；运行时行为未在真机验证 |

结论：**自动检查绿的部分不能证明 Q-01 不存在**，因为设备密钥的三条路径（新装、迁移、已存在）在 Dart 和 Rust 两侧都没有测试。

## 2. 问题清单

| 编号 | 级别 | 问题 | 位置 | 状态 |
|---|---|---|---|---|
| Q-01 | **P0** | 设备身份不落盘：新装机无法登录；老用户迁移后第二次启动被登出 | `rd-app-bridge/src/api/client.rs` `load_identity_from_params`；`app_env.dart` `ensureDeviceKey`；`main.dart:81`、`login_page.dart:81/99` | ✅ 已修 |
| Q-02 | P1 | `flutter analyze` 退出 1，CI 会红 | `test/remote_terminal_test.dart:4`（`unnecessary_import`，随 `0763054` 提交） | ✅ 已修 |
| Q-03 | P1 | 路线图把 #14、#16 标 ✅，但验收标准没达到；`Session-Takeover.md` 仍写“App 未做” | `Competitive-Roadmap.md` 第 14、16 行；`Session-Takeover.md` 第 3、10、146 行 | ✅ 已修 |
| Q-04 | P2 | 威胁模型文档与实现不符 | `E2E-Threat-Model.md` §4.1 | ✅ 已修 |
| Q-05 | P2 | `ensureDeviceKey` 迁移“写入安全存储 → 立即删明文”，没有回读校验，也没有读失败的恢复路径 | `app_env.dart` | ✅ 已修 |
| Q-06 | P2 | ~~接管入口：确认后立即进入终端页，宿主机拒绝时用户停在空终端页~~ | `sessions_page.dart` `_takeover` | ↩️ **撤回**：判断错误，见下 |
| Q-07 | P3 | `0763054` 直接提交在 `main`，另有 18 个文件长期停在工作区 | git | 流程：本分支起不再直接提交 `main` |

### Q-01 设备身份不落盘（P0）

**根因**：本次改动让 Rust 的 `load_identity_from_params` 在“没传密钥内容、文件也不存在”时只 `Identity::generate()`，**不写盘、也不返回密钥内容**；而 Dart 的 `ensureDeviceKey` 第 3 步注释写着“`loadIdentityFromKey` 会生成并写入文件，再读取内容”，实际它不写。结果 `_deviceKeyHex` 一直是 `null`，之后每次调用桥接层都会重新生成一个随机身份。

**实证**：临时测试（已删除）对同一不存在的路径连续调用 `load_identity_from_key` 两次，得到两个不同公钥，文件未生成：

```
left:  e45df06a25b3a6d0275a9e3f284dcffb391dc33d5e2f30c98a3f73a8129c4710
right: d69fbe5166a7af9774cfa5e0dc9be44c2b816b036041b4b81384a8e867d4775f
```

**两条触发路径**：

```mermaid
flowchart TD
    subgraph 新装机
        A1[LoginPage 发验证码/校验<br/>没调 ensureDeviceKey] --> A2[随机身份 A 绑定账号]
        A2 --> A3[HomePage._load → ensureDeviceKey<br/>第 3 步不落盘]
        A3 --> A4[accountStatus 用随机身份 B]
        A4 --> A5[未登录 → 回登录页，循环]
    end
    subgraph 老用户升级
        B1[首次启动：BootPage 读到 device.key，已登录] --> B2[HomePage 迁入安全存储并删除 device.key]
        B2 --> B3[第二次启动：BootPage 调 accountStatus<br/>没调 ensureDeviceKey，文件已删]
        B3 --> B4[随机身份 → 未登录 → 被登出，账号里多一台幽灵设备]
    end
```

**修复方向**（需用户确认后动手）：

| 步 | 动作 | 验收 |
|---|---|---|
| 1 | Rust：文件不存在且没传内容时，生成后返回密钥内容（或落盘），让 Dart 能拿到并存入 Keystore | 新增测试：同一路径两次调用公钥一致（本次临时测试转正，旧代码失败） |
| 2 | Dart：`BootPage._start` 和 `LoginPage` 调 `accountXxx` 之前先 `await env.ensureDeviceKey()`；或把它收进 `env.account` 的唯一入口 | `app_env` 增加三条路径的测试：新装、迁移、已存在；安全存储用接口注入以便测试 |
| 3 | 迁移：写入后回读比对，一致再删明文；读失败时不删、给出可见错误 | 测试：写入失败/回读不一致时明文文件仍在 |

### Q-02 `flutter analyze` 红（P1）

`test/remote_terminal_test.dart:4` 的 `import 'package:flutter/foundation.dart'` 在新增 `flutter_rust_bridge_for_generated` 导入后多余。`flutter analyze` 默认把 info 当错误，CI `ci.yml:59` 会失败。修复：删这一行，复跑 `flutter analyze` 与 `flutter test`。

### Q-03 文档状态与验收不符（P1）

| 位置 | 现状 | 应改为 |
|---|---|---|
| 路线图 #14 | ✅ | 验收是“平板真机对真实 claude 走通一次接管”，`Session-Takeover.md` §4.5 写明未用真实 claude 做过。改为“代码完成，待真机验收” |
| 路线图 #16 | ✅ | ②③ 未做，④ 有 Q-01。改为“①完成，④待修复，②③未做” |
| `Session-Takeover.md` 第 3、10 行 | “手机 App 的界面未做” | 更新 M4 状态 |
| `Session-Takeover.md` 第 146 行 | “App 收到 `External` 会丢弃” | 已转给 Dart，删除该句 |

### Q-04 威胁模型与实现不符（P2）

| 文档说法 | 实际 |
|---|---|
| “App 启动或首次使用前调用 `ensureDeviceKey()`” | `BootPage`、`LoginPage` 没调（Q-01） |
| §4.1 “存储位置：应用私有目录下的 `device.key`” | 迁移后该文件被删，密钥在安全存储里 |
| “底层使用 EncryptedSharedPreferences（AES256_GCM + RSA/ECB/OAEP…）” | 插件 v11 文档描述的是 RSA OAEP + AES-GCM 自有实现，未核对实际使用的方案；写之前以插件源码或实机为准 |
| `allowBackup=false` + 备份规则 | ✅ 与 `AndroidManifest.xml` 一致 |

### Q-05 迁移无回读、无恢复（P2）

`ensureDeviceKey` 步骤 2、3：`writeDeviceKey` 之后立刻 `file.delete()`。安全存储以后读失败（Keystore 密钥失效）时明文已不存在，设备身份永久丢失，只能重装并重新确认。`allowBackup=false` 已挡掉最常见的触发原因，所以定 P2。

### Q-06 撤回

原判断“宿主机拒绝接管后用户停在空终端页”**不成立**。接管用的 `FlowOp.create` 与新建会话是同一类请求：宿主机拒绝时发 `SwitchFailed`，`SessionFlow.onSwitchFailed` 把失败记在这次请求上，`TerminalPage._onFlowFailure` 弹出“无法进入会话：原因”并退回列表。我只看了 `_takeover` 的代码就下了结论，没有追到这条链。

补了测试把它固定下来：`remote_terminal_test.dart` “takeover 被宿主机拒绝…失败记在这次请求上”。`_takeover` 里那句“收到 Attached 后进入终端页”的注释与代码不完全一致，但行为正确，没有改。

## 2.1 修复记录

| 编号 | 做法 | 验证（旧代码会失败的测试） |
|---|---|---|
| Q-01 | Rust：没传密钥内容、文件也不存在时改为 `Identity::load_or_create`（生成并落盘），任何情况下同一路径得到同一身份；新增 `generate_device_key()`（新装机直接生成并存进安全存储，不经明文文件）。Dart：`ensureDeviceKey` 重写（见 Q-05），启动页、登录页先取密钥，没取就取连接参数会抛 `StateError`；安全存储抽成 `DeviceKeyVault` 接口便于测试；重新生成 frb 绑定 | Rust `a_fresh_install_gets_one_stable_identity_that_is_written_down`（把兜底改回 `generate()` 即失败：两次公钥不同）；Dart 启动页、登录页“先取密钥”两条（去掉 `ensureDeviceKey` 即失败，已做变异验证）；新装/迁移/重启三条路径 `device_key_test.dart` |
| Q-02 | 删 `remote_terminal_test.dart` 多余的 import | `flutter analyze` 退出码 0 |
| Q-03 | 路线图 #14、#16 改 🟡 并写明未达成的验收；`Session-Takeover.md` 的 M4 状态与 `External` 说明更新；CHANGELOG 补 #16 条目 | 文档核对 |
| Q-04 | 威胁模型 §4.1 改成表格，按插件 11.2.0 源码核实加密方案（Keystore RSA-OAEP 包装 AES-GCM），写明调用时机、失败行为、验证状态 | 与代码、`AndroidManifest.xml` 逐项对照 |
| Q-05 | 迁移：写入后回读比对，一致才删明文；写不进或不一致则保留文件继续用。读失败：抛“没有改动任何数据”，不生成新身份、不删文件，恢复后重试可成功。新装写不进：报错，不用没存下来的身份。并发调用只做一次 | `device_key_test.dart` 8 条，含写入失败、回读不一致、读失败后恢复、并发 |

## 3. 本次质控没有覆盖

| 项 | 原因 |
|---|---|
| 宿主机侧接管（结束进程、resume）的逻辑 | 属 0.1.x/M2-M3，未随 `0763054` 改动；其测试在 583 项内通过，但**从未用真实 claude 接管过** |
| 真机：通知、滚动历史、接管、Keystore | 无真机 |
| Windows 宿主机 | 无环境 |

## 4. 修复后的自动检查

见 §1 的复跑结果（表中“修复后”列）。

## 5. 仍然没有的验证

| 项 | 说明 |
|---|---|
| 真机上 Keystore 的实际读写、升级迁移 | 单元测试用内存实现替身，没有真机；需要一台装过旧版 App 的设备走“升级 → 重启”两次 |
| 真机对真实 claude 接管 | 路线图 #14 的验收标准 |
| 路线图 #16 的 ②③ | 抓包证明无明文、App 显示 server 公钥 pin：未做 |
