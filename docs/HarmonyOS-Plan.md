# 鸿蒙手机端规划（HarmonyOS NEXT）

本文规划 RustDev 的 HarmonyOS NEXT（纯鸿蒙，不兼容 Android APK）手机端。目标是复用现有 Flutter 手机端 `apps/rd_app` 与 Rust 核心 `rd-core`，新增 OHOS 构建与平台适配，宿主机（`rd-host`）与中继服务端（`rd-server`）零改动，协议保持兼容（`PROTO_VERSION` 现行 10.2，不升版本）。

## 1. 现状与可行性

### 1.1 现有手机端构成

| 部分 | 说明 |
|---|---|
| UI | Flutter，`apps/rd_app/lib` 约 4.9k 行 Dart；终端用纯 Dart 的 `xterm`，Markdown/代码高亮为纯 Dart |
| 协议与加密 | `crates/rd-core`：WebSocket 二进制帧 + TLS（rustls/ring/webpki-roots）、Noise_XX（设备⇄服务端）、Noise_IK（设备⇄设备端到端），通过 `flutter_rust_bridge =2.13.0` 与 `crates/rd-app-bridge` 暴露给 Dart |
| 原生通道 | Android `MainActivity.kt` 提供两个 `MethodChannel`：`rustdev/image_paste`（剪贴板图片 / 相册选图）、`rustdev/keep_alive`（前台服务保活） |
| 构建 | `apps/rd_app/rust_builder`（CargoKit，已含 OHOS 目标环境代码：`aarch64-linux-ohos` clang、sysroot、`__MUSL__`）；CI 用 Flutter 3.38.3 跑 `flutter analyze/test` 并构建 Android |

### 1.2 外部生态（2026-12 公开资料检索）

| 项 | 状态 | 结论 |
|---|---|---|
| Flutter-OH | 稳定线：`3.44.9+ohos-1.0.0`、`3.41.9+ohos-1.0.4`、`3.35.7+ohos-1.0.7`、`3.27.4+ohos-1.1.1` | 可用；项目当前 Flutter 3.38.3 需对齐版本线 |
| flutter_rust_bridge | 2.13.0 起支持 HarmonyOS（#3065），含 OHOS 文档与脚手架改进 | 当前锁定 `=2.13.0`，方向一致 |
| path_provider / shared_preferences | openharmony-sig/flutter_packages 提供 OHOS 适配 | 用 git 依赖/OHOS 分支替换 |
| flutter_secure_storage | 社区 `flutter_secure_storage_ohos`（HUKS 关键资产） | 替换即可，`DeviceKeyVault` 接口不变 |
| flutter_local_notifications | 社区 OHOS 适配（HAR，首版支持 initialize/权限/show/cancel，不支持点击回调与 payload） | 可用，接受首版限制 |
| xterm / re_highlight / markdown / flutter_markdown_plus / cupertino_icons | 纯 Dart | 理论直接可用，M0 验证 |
| pdfrx | 依赖 pdfium（原生），无 OHOS 公开适配 | 需替换或首版降级 |
| 版本更新 | 现有逻辑指向 GitHub Release + Android APK 下载安装 | 鸿蒙侧改为提示并跳转发布页/应用市场 |
| Rust 目标 | `aarch64-unknown-linux-ohos` 为 Tier 3，需 OHOS native SDK 的 clang + sysroot（+ 可能 nightly/build-std） | M0 重点验证，尤其是 `ring` 交叉编译 |

## 2. 路线选择

| 路线 | 内容 | 评价 |
|---|---|---|
| **A. Flutter-OH 复用 rd_app（推荐）** | 新增 `apps/rd_app/ohos` 工程与平台适配，Dart/UI 代码与 Rust 核心全部复用 | 改动集中、Android/鸿蒙共用一套代码与测试；风险集中在 Flutter-OH/FRB/缺插件 |
| B. 原生 ArkTS + Rust NAPI | ArkUI 重写界面，`rd-core` 编译为 OHOS 动态库经 Node-API 接入 | Rust 交叉编译工作与 A 相同，但 UI、终端控件、通道全部重写并长期维护双端；仅作 A 的退路 |
| C. Web / PWA | 浏览器访问 | 终端渲染、后台保活、安全存储、浏览器内 Noise 均受限，不推荐 |

选择 A；若 M0 真机验证不通过（FRB 通道/Stream 不可用或性能不可接受），再切 B，Rust 交叉编译成果可直接复用。

## 3. 阶段规划

工作量用 S / M / L 表示相对规模。

### M0 可行性验证（S–M，风险闸门）

目标：证明「Flutter-OH + rd-app-bridge + 现有 relay」能在真机跑通。

1. 环境：DevEco Studio（或命令行工具）+ Flutter-OH（优先 `3.44.9+ohos` 稳定线，备选 `3.41.9+ohos`）；一台 HarmonyOS NEXT 真机。
2. 将 `apps/rd_app` 的 Flutter 基线升级到所选 Flutter-OH 对应上游版本，先确认 Android 构建与 `flutter analyze/test` 仍全绿。
3. 生成 OHOS 工程脚手架：`apps/rd_app/ohos` 与 `apps/rd_app/rust_builder/ohos`（frb OHOS scaffold / `flutter create --platforms ohos`），`rust_builder/pubspec.yaml` 增加 ohos ffiPlugin。
4. 交叉编译 `rd-app-bridge` 到 `aarch64-unknown-linux-ohos`：CargoKit 的 OHOS 环境（`OHOS SDK native/llvm/bin/clang`、sysroot、`__MUSL__`）；验证 `snow`、`tokio-tungstenite`、`ring`、`rustls` 可编译链接。
5. 最小 Demo：账号登录 → 添加主机（8 位设备码）→ 连接现有 relay → attach 已有会话 → 终端输入/输出与尺寸同步 → 断线自动重连。

验收：

- 真机安装并启动 debug HAP，连上现有宿主机，终端敲字有回显；
- 切后台再回前台能重连并恢复画面；
- CI 能产出未签名 debug HAP；
- 记录 `ring`、FRB Stream、xterm 渲染的真机实测结论。

不通过则切路线 B。

### M1 MVP 功能（M）

- 账号登录/注册/退出、添加主机与设备码确认；
- 会话列表、新建、切换、结束、本地会话接管（claude/codex/codebuddy/agy/shell）；
- 终端页：xterm 渲染、快捷栏、全行输入、粘滞 Ctrl、字体缩放、横屏；
- 项目列表/文件树/文件查看/Git 状态与 diff；
- Markdown 查看与编辑（含冲突处理）；
- 克隆仓库、图片上传（相册选图 / 剪贴板图片）。

平台适配：

- 新增平台判定层（如 `platform.dart`），把散落在 `clipboard_image.dart`、`keep_alive.dart`、`notify.dart` 的 `Platform.isAndroid` 判断改为平台枚举；
- ArkTS 平台通道重写 `rustdev/image_paste`：PhotoAccessHelper 选图、PasteboardKit 读取剪贴板图片，解码压缩为 ≤3 MB PNG 的字节流（限制与 Android 一致）；
- 密钥存储使用 `flutter_secure_storage_ohos`（HUKS 关键资产），`DeviceKeyVault` 抽象不变；
- 权限声明：`ohos.permission.INTERNET`，通知权限按需申请。

验收：真机跑通对应 `docs/Acceptance.md` 中手机端核心用例。

### M2 功能对齐（M）

- 通知：接入 OHOS 适配版 `flutter_local_notifications`（`session_waiting` 通知；首版接受无通知点击回调/payload）；
- PDF 预览替换（三选一，需决策）：ArkTS 原生预览页经平台通道/嵌入式页面打开；或改用系统 PDF 组件；或首版隐藏入口；
- 版本检查：鸿蒙侧改为“发现新版本 → 提示并跳转发布页/应用市场”，移除 APK 下载安装分支；
- 深色模式与系统主题、等宽字体打包、平板/折叠屏布局检查；
- Markdown 图片加载（视 `markdown_image` 实现决定是否需要通道）。

### M3 鸿蒙体验与发布质量（M）

- 后台保活：用鸿蒙长时任务（ContinuousTask + 权限声明）替代 Android 前台服务通道 `rustdev/keep_alive`；实测退后台、锁屏、从多任务划掉后的连接与通知表现；
- 交互专项：侧滑返回手势不误触终端、软键盘遮挡与收起、中文输入法组合态不丢字/不重复、剪贴板图片粘贴；
- 安全验证：设备私钥入 HUKS；抓包确认 relay 只见密文（沿用既有验证方法）；
- 签名与打包：调试用 DevEco 自动签名；发布用 AGC 证书（`.p12`/`.cer`/`.p7b`）产出 HAP；上架另需华为开发者实名、隐私政策、App 备案（视分发方式）；
- CI：新增 `ohos` job（Linux runner：OHOS Command Line Tools + Flutter-OH + Rust OHOS 交叉编译 + 签名 secrets），产出未签名/签名 HAP 与校验和。

### M4 验收与维护（S）

- 新增 `docs/HarmonyOS-Acceptance.md` 真机验收清单，逐项勾选并留存结果；
- CI 矩阵扩为 Android + OHOS；Dart 单测/Widget 测试两端共享；
- 更新 README / README.zh-CN 平台表、User-Guide、Remote-Dev-Known-Limits、Platform-Parity、Release 文档；
- 明确版本节奏：Flutter-OH 版本线冻结在 CI 配置中，升级时同步跑 Android 与鸿蒙回归。

## 4. 文件级改动清单

| 位置 | 改动 |
|---|---|
| `apps/rd_app/ohos/`（新增） | Flutter-OH 工程：MainAbility、ArkTS 平台通道（image_paste、keep_alive）、权限、依赖 HAR、签名配置 |
| `apps/rd_app/rust_builder/` | 新增 `ohos/` 脚手架；`pubspec.yaml` 增加 `ohos: ffiPlugin: true`；CargoKit 的 `ohosSdkHome` 接入 |
| `apps/rd_app/pubspec.yaml` | OHOS 适配插件依赖/override（path_provider、shared_preferences、flutter_secure_storage、flutter_local_notifications）；Flutter 基线对齐；pdfrx 按平台处理 |
| `apps/rd_app/lib/secure_storage.dart` | OHOS（HUKS）选项 |
| `apps/rd_app/lib/notify.dart` | OHOS 初始化、权限、通知详情 |
| `apps/rd_app/lib/keep_alive.dart` | 平台判定扩为 OHOS；通道语义对应长时任务 |
| `apps/rd_app/lib/clipboard_image.dart` | 平台判定扩为 OHOS，通道实现改由 ArkTS 提供 |
| `apps/rd_app/lib/update_check.dart` | OHOS 分支：提示并跳转，不下载 APK |
| `apps/rd_app/lib/pdf_page.dart` | OHOS 预览实现替换 |
| `apps/rd_app/lib/main.dart` + 新增平台判定模块 | 替换散落的 `Platform.isAndroid` 判断 |
| `.github/workflows/` | 新增 ohos 构建/测试 job |
| `docs/`、`scripts/` | 新增 HarmonyOS-Setup / HarmonyOS-Acceptance 文档与 `build-ohos` 脚本 |
| `rust-toolchain.toml`（如需） | 若 OHOS 目标要求 nightly/特定组件，在脚本中固定而不抬升主工作区默认工具链 |

不改动：`crates/rd-core` 协议与加密、`crates/rd-host`、`crates/rd-server`、宿主机 UI。

## 5. 风险与对策

| 风险 | 影响 | 对策 |
|---|---|---|
| Flutter-OH 版本线滞后于上游；3.38→3.44 基线升级影响 Android | 高 | M0 先升级基线并跑 Android 回归；CI 锁定 Flutter-OH tag |
| FRB 在 OHOS 的通道/Stream 稳定性与吞吐 | 高 | M0 真机最小验证；不通过切路线 B（Rust OHOS 目标复用） |
| `aarch64-unknown-linux-ohos` 为 Tier 3；`ring` 交叉编译失败 | 高 | M0 spike 验证；需要时用 nightly + build-std；必要时评估 rustls 其他 crypto 后端是否支持 OHOS（需验证，不自行实现加密） |
| Windows 开发机交叉编译工具链 | 中 | 使用 OHOS native SDK 自带 clang.exe；或 WSL2/Linux CI 编译 `.so` 后打包 |
| 插件缺口（通知、PDF、更新、图片） | 中 | 社区 OHOS 分支、原生通道替换或首版功能降级 |
| 鸿蒙后台限制导致断连、收不到「会话在等你」 | 中 | 长时任务 + 已有自动重连；后续评估 Push Kit（仅提示“有更新”，不承载明文） |
| 签名/上架合规（开发者实名、隐私政策、App 备案） | 中 | 侧载只需调试签名；上架提前注册华为开发者并准备材料 |
| 双端代码分叉 | 中 | 平台差异集中在判定层与原生通道，业务代码不写两套 |

## 6. 待确认决策

1. 分发方式：自用/内测侧载，还是上架华为应用市场？（决定认证、隐私政策、备案工作量）
2. 是否有 HarmonyOS NEXT 真机与 DevEco Studio 环境？（M0 必需，模拟器不足以验收输入法、后台保活）
3. 是否接受把 Flutter 基线从 3.38.3 升到 Flutter-OH 对应版本（3.44.x 或 3.41.x）并同步维护 Android？
4. 首版范围：MVP（登录/主机/会话/终端/项目文件/Git）先行，PDF、通知、Markdown 编辑、图片上传放 M2，还是全部对齐后再发？
