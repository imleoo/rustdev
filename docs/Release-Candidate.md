# 开源预览版候选包验收

此页是维护者发布流程。推送、PR 与候选构建均不会创建 Release 或上传公开附件。只有核验完产物后才手动发布。本页不代表任何候选包已通过。

1. **锁定候选。** 选定已通过主线 CI 的 SHA；在同一候选 ref 上分别手动运行 `macos-candidate`、`linux-candidate`、`windows-candidate`。确认三个归档的 `BUILD-COMMIT` 相同。只从审查过的 ref 运行带仓库 Secrets 的工作流，产物保留七天。
2. **使用已验证的安装包。** macOS 从干净 arm64 机器解压，核对 SHA-256 和签名校验，实际启动；当前仅 ad-hoc 签名，不承诺公证。Windows 从真实桌面验证解压、托盘、退出、重连；当前二进制未做 Authenticode 签名。Linux 验证 deb 安装、启动和卸载。未通过验收的目标平台不加入公开附件。
3. **签发 Android 包。** 同一 SHA，按 [构建说明](Design.md#android-release-签名) 做正式签名。核对 `apksigner verify --print-certs`、versionName、单调递增的 versionCode、合并后 Manifest；验证同机升级保留设备身份，云端恢复及设备迁移不继承旧身份。用匹配的 Windows 宿主和 Android 做连上已有会话、旋转屏幕、开关软键盘、断开恢复尺寸、原会话继续可用的冒烟测试。
4. **复核对外文件。** 双许可证和第三方声明随相应产物交付；复核 Mermaid 内部组件、Rust、Flutter 的剩余依赖声明。记录审计告警的处理决定和复核人。检查 GitHub 私有漏洞报告入口实际可用。说明自建方式、协议升级顺序、架构限制及签名状态。
5. **最后公开。** 创建设定为预览版的 draft Release，写明实际标签与组件版本映射。在草稿中上传已验收的原始附件和校验和，逐一核对，再由发布者公开。不要在公开后重新构建并覆盖已验收附件。

候选记录最少包括：SHA、工作流、系统 / 架构、产物名 / SHA-256、签名状态、验收人及日期。

**关于内置的服务器：** 候选包把仓库 Secrets `RD_SERVER`、`RD_PIN` 编进二进制，目前是维护者在 `b517.com` 的预览中继（开放注册、不承诺可用性）。README 已写明正式使用请自建中继并自行打包。是否让公开附件继续指向这个预览中继，由发布者决定；开放托管注册本身不包含在开源发布承诺中。

## 候选记录

### 2026-12-21 · v0.1.0 预览版，已公开（`9891d392e867062e733292bdc7110a25a8619b10`）

**这次是在步骤 2、3 的人工验收没有做的情况下，应维护者要求公开的**，Release 标题写“（预览版）”，发布说明与网站都写明了未验收、未签名。**没有勾选 GitHub 的 pre-release**：勾选后仓库侧边栏只显示“1 tag”而不显示这个 Release，`/releases/latest` 也没有目标（2026-12-21 实际遇到）；预览性质靠标题和说明表达。标签 `v0.1.0` 指向该提交。下面“已核对”只表示构建与完整性，不表示通过验收。

流程：该提交的 CI 通过后，三个桌面候选工作流（linux 50733327245、macos 50733334238、windows 50733341047）手动运行，`BUILD-COMMIT` 三份一致；Android 在同一提交的干净检出（git worktree）上本地构建；全部文件上传到草稿 Release，**重新下载并与本地原件逐字节比较**相同后才公开。

| 系统 / 架构 | 产物 | SHA-256 | 签名 | 已核对 |
|---|---|---|---|---|
| Android arm64 | `RustDev-Android-0.1.0.apk` | `9a6334c08af4c026088eb1ab3375490cc80b8daffad5bc4919203247f0d8ef02` | 新生成的上传密钥，证书 SHA-256 `78320a1ae293ffa13d4bb0654486fc0c7bf64704180b55709fc5d0717d11d2b8`；仅 v2 方案 | `apksigner verify` 通过；versionName 0.1.0、versionCode 1；内置预期服务器与 pin；许可证资源在包内。**只含 arm64 原生库**，其他 ABI 装得上但打不开 |
| macOS arm64 | `RustDev-Host-macos-arm64.zip` | `700db2928e0939e2f9a2083547f8c151cb871802a2c41d1888351d81be94dce7` | ad-hoc，未公证 | 版本 0.1.0；声明含 Mermaid 依赖清单 |
| Windows x64 | `RustDev-Host-setup.exe` | `923e39e55e0ca1360c2c3c921ea087e820e250ebbfe150d72e56933c5a624d2b` | 无 Authenticode | 清单在 Unix 上 `sha256sum -c` 直接通过 |
| Windows x64 | `rd-host-windows-x86_64.zip` | `2f69bdf23a0024ee5934a20b55beb6250913ec7c9f191b75bb30145422a0035e` | 无 Authenticode | 声明含 Mermaid 依赖清单 |
| Linux x86_64 | `rustdev-host_0.1.0-1_amd64.deb` | `b4a7c742243b2134af1f9dc22dd0b64b90dd61cf3c0b032b013bb6ce998def19` | 无 | 要求 libc6 ≥ 2.39（Ubuntu 24.04+） |
| Linux x86_64 | `RustDev-Host-linux-x86_64.tar.gz` | `222ed684dc697fa365ba13f4fb3767a5598f5da2c9435f21fe843db51fbec4db` | 无 | 声明含 Mermaid 依赖清单 |

**仍未做：** 所有平台的真机启动与冒烟；macOS 干净机器首次启动；Windows 托盘与重连。**签名密钥：** `apps/rd_app/android/app/release.jks` 与 `key.properties` 只在本机（已 gitignore），副本在 `~/Documents/rustdev-internal/signing/`，**丢失后无法给已发布的 APK 升级，须自行离线备份**。

### 2026-12-21 · `6a50ac914f4d48a7fa3d2136bf472c2135bf63fc`（早先的候选，已被上面取代）

三个候选工作流在同一 SHA 上手动运行，`BUILD-COMMIT` 三份相同。**以下仅核对了构建与完整性，没有任何一项通过步骤 2、3 的人工验收（真机启动、冒烟、Android 签名均未做）。** 工作流产物只保留七天，保存时间到 2026-12-28；要公开就须按步骤 5 在草稿 Release 中上传重新核对过的原始附件。

| 系统 / 架构 | 工作流（运行） | 产物 | SHA-256 | 签名 | 已核对 | 验收 |
|---|---|---|---|---|---|---|
| Linux x86_64（要求 libc6 ≥ 2.39，即 Ubuntu 24.04+） | `linux-candidate`（50725332866） | `rustdev-host_0.1.0-1_amd64.deb` | `84679d9f1d78338b294463aaffc9f42c947aa95969ae188931dea8094602d2a5` | 无 | 版本 0.1.0-1；含两份许可证与 THIRD-PARTY-NOTICES；`rd-host-ui` 内含预期的服务器地址与 pin | 未验收：未安装、未启动 |
| Linux x86_64 | 同上 | `RustDev-Host-linux-x86_64.tar.gz` | `8e82c49a5dbe751c2dc42706ce731fb2caa057bdc29667cae4cbc1c66ee89b6f` | 无 | `sha256sum -c` 通过 | 未验收 |
| macOS arm64 | `macos-candidate`（50725339452） | `RustDev-Host-macos-arm64.zip` | `46f920a8cc480a47e3072c4132debf016879eb4cfeb35cdf7d8cfda0515c2088` | ad-hoc，未公证 | 版本 0.1.0；`codesign --verify --deep --strict` 通过；含许可证与声明；内含预期服务器与 pin | 未验收：未在干净机器启动 |
| Windows x86_64 | `windows-candidate`（50725346099） | `RustDev-Host-setup.exe` | `d06e469f8c1ab65f5c5616807189ce0f5bc4e0731119ce44041b866edb37f6b3` | 无 Authenticode | `sha256sum -c` 通过 | 未验收：未安装、未测托盘与重连 |
| Windows x86_64 | 同上 | `rd-host-windows-x86_64.zip` | `aabe55d8ece52a0cbad09c2eb1917734bf5f89ac517f8bb0c211eeee174eec07` | 无 Authenticode | 含许可证与声明；`sha256sum -c` 通过 | 未验收 |
| Android arm64 | — | — | — | — | **没有候选包**：缺正式 keystore，release 构建按设计直接失败。只用 debug 构建验证了 `versionName 0.1.0`、许可证资源已打进 APK、Rust 核心能为 4 个 ABI 交叉编译，该 debug 包不可发布 | 未做 |

核对方法：下载产物后 `shasum -a 256 -c *.SHA256SUMS`；`BUILD-COMMIT` 应等于上面的 SHA。
