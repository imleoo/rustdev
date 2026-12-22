<p align="center">
  <img src="crates/rd-host-ui/assets/app-icon.png" alt="RustDev logo" width="128" height="128">
</p>

<h1 align="center">RustDev</h1>

<p align="center">
  用手机接着操控电脑上的 CLI AI 编程会话 · Continue your CLI AI coding sessions from your phone<br>
  <a href="https://github.com/imleoo/rustdev/releases/tag/v0.4.0">下载 / Download</a> ·
  <a href="https://b517.com/">网站 / Website</a> ·
  <a href="#english-summary">English summary</a>
</p>

离开电脑后，用手机接着操控电脑上正在跑的 CLI AI 编程会话（claude / codex / codebuddy / agy），查看项目与 Git 改动，编辑 Markdown。手机与电脑之间经中继服务器端到端加密，**服务器只转发密文，看不到终端内容**。

> **预览版 `0.4.0`。** 手机端目前只有 Android。安装包**没有经过完整的真机验收，也没有代码签名或公证**，请当作体验版。已知限制见 [`docs/Remote-Dev-Known-Limits.md`](docs/Remote-Dev-Known-Limits.md)。

| 手机：会话 | 手机：终端 | 桌面宿主机 |
|---|---|---|
| <img src="website/assets/img/phone-sessions.webp" width="220"> | <img src="website/assets/img/phone-terminal.webp" width="220"> | <img src="website/assets/img/host-desktop.webp" width="420"> |

截图是演示数据；手机截图由 App 真实页面渲染而成，不是真机截屏。

## 下载

到 **[Releases · v0.4.0](https://github.com/imleoo/rustdev/releases/tag/v0.4.0)** 下载，每个文件都附 SHA-256（`SHA256SUMS`）。

| 平台 | 文件 | 安装与注意 |
|---|---|---|
| Android 手机 | `RustDev-Android-0.4.0.apk` | 允许“安装未知来源应用”后安装。仅 arm64 真机；**不是 Google Play 版本** |
| macOS（Apple 芯片） | `RustDev-Host-macos-arm64.zip` | 解压得到 `RustDev Host.app`。仅 ad-hoc 签名、未公证：首次**右键 → 打开**，或在“系统设置 → 隐私与安全性”里放行 |
| Windows 10/11 x64 | `RustDev-Host-setup.exe`（向导安装）或 `rd-host-windows-x86_64.zip` | 未做 Authenticode 签名，SmartScreen 会提示“未知发布者”，选“更多信息 → 仍要运行” |
| Linux x86_64 | `rustdev-host_0.4.0-1_amd64.deb` 或 `RustDev-Host-linux-x86_64.tar.gz` | **Ubuntu 24.04 及以上**（需要 libc6 ≥ 2.39）；`sudo apt install ./rustdev-host_0.4.0-1_amd64.deb` |

校验：下载 `SHA256SUMS` 后 `shasum -a 256 -c SHA256SUMS --ignore-missing`（Linux 用 `sha256sum -c --ignore-missing`）；Windows 用 `Get-FileHash <文件> -Algorithm SHA256` 对照。

**这些安装包默认连接维护者运行的预览中继 `b517.com`：** 开放邮箱注册，验证码邮件全站每日限量，**不承诺可用性，数据可能被清除**，仅供体验。端到端加密使它看不到你的终端内容；但它会收到你的邮箱地址（用来发验证码，账号库里只存哈希与掩码）、设备公钥、连接时间与 IP 等元数据，详见 [`docs/Data-Inventory.md`](docs/Data-Inventory.md)。**要长期使用，请自建中继并自行打包**，见下方“三步自建”。

使用步骤：电脑上装好宿主机并打开 → 手机装 App，用邮箱收验证码登录 → 宿主机窗口里显示 8 位设备码 → 在手机“添加宿主机”里输入。详见 [`docs/User-Guide.md`](docs/User-Guide.md)。

<!-- compare:start -->
## 与其他手机端对比

Orca，以及 Claude、Codex 的官方手机端。

| | RustDev | Orca | Claude（官方 Remote Control） | Codex（官方，ChatGPT 手机端） |
|---|---|---|---|---|
| **定位** | 手机接管电脑上正在跑的 CLI AI 会话，中继可自建 | 开源 Agent IDE：并行 worktree 里跑多个 agent，手机是配套应用 | Claude app / claude.ai/code 接管本机的 Claude Code 会话 | ChatGPT 手机端连接 Mac / Windows 主机上的 Codex |
| **支持的 AI 工具** | claude、codex、codebuddy、agy，以及 shell | Claude Code、Codex 及其他 CLI agent | 仅 Claude Code | Codex |
| **并行多 agent、worktree** | 无。可以手动开多个会话，但没有编排和 worktree 管理 | 有：并行跑多个 agent，每个在独立的 git worktree 里 | — | — |
| **机器人（在 Slack、Linear、GitHub 里派活）** | 无 | 有 | — | — |
| **接管已在运行的会话** | 以后经宿主机启动的会话，本机与手机可随时来回切；已在别的终端里跑的 claude 等可发现并接管（结束原进程、用 resume 续上对话）。手机 App 上的接管界面还没做，目前在宿主机桌面端操作 | — | 接续本机已开启 Remote Control 的 Claude Code 会话 | 启动或继续主机上的工作 |
| **手机端呈现形式** | 原始终端 | 聊天界面 | 对话界面 | 对话界面 |
| **手机端能做什么** | 终端输入输出；浏览项目文件；看 Git 改动与 diff；点终端里的路径跳到源码行；编辑 Markdown（带冲突处理，真机未验证） | 收到提醒、聊天回复、查看进度 | 发消息、查看会话与子任务进展 | 启动或继续任务、查看进度 |
| **手机平台** | Android（直接分发的 APK，不在应用商店） | iOS、Android（App Store、Google Play、APK） | iOS、Android（Claude app） | iOS、Android（ChatGPT app） |
| **电脑端** | macOS、Windows、Linux | macOS、Windows、Linux | 运行 Claude Code 的机器，需保持运行 | 运行 ChatGPT 桌面应用的 macOS 或 Windows |
| **手机端要登录什么** | 你自己中继的邮箱账号，不登录任何 AI 厂商 | 与桌面端配对 | claude.ai 付费订阅账号 | 与主机相同的 ChatGPT 账号和工作区 |
| **对 AI 工具登录方式的限制** | 无。电脑上的 CLI 用 API key、网关还是订阅，由 CLI 自己决定，RustDev 不介入 | — | 不支持 API key；用 Bedrock、Vertex、Foundry，或把 ANTHROPIC_BASE_URL 指向网关或代理时不可用 | 账号和工作区须有 Codex 权限 |
| **传输与数据** | 端到端加密（Noise），中继只转发密文 | README 未说明加密方式 | 经 Anthropic API 走 TLS；会话记录存放在 Anthropic 服务器 | 官方页面未说明传输路径与加密方式 |
| **能否自建服务器** | 可以，自建中继 | 可连接自己运行的 Remote Orca Server | 否 | 否 |
| **费用** | 免费；自建需要一台服务器 | 免费开源（MIT）；AI 订阅自备 | 需要 Claude 付费订阅（Pro、Max、Ultra、Team、Enterprise） | 需要有 Codex 权限的 ChatGPT 账号 |
| **手机端开源** | 是（MIT OR Apache-2.0） | 是（MIT） | 否 | 否 |
| **推送通知** | 暂无 | 有（agent 需要你时提醒） | 有（任务完成、需要决策时推送） | — |
| **成熟度** | 0.4.0 预览版；真机验证不完整；没有 iOS | GitHub 约 20 万星标；手机端已上架商店 | 官方功能 | 官方功能；Remote 于 2026-06-25 正式可用 |

**怎么选**

- 想要**并行跑多个 agent、worktree 管理、推送通知、iOS**：选 Orca，它功能更全、更成熟。
- 只用官方的 Claude 或 Codex，账号与网络都没问题：官方手机端最省事。
- 想把**电脑上已经在跑的会话接到手机上**，并在手机上看 Git 改动和 diff：RustDev（接管的手机端界面还没做，目前要在宿主机桌面端操作）。
- 想要**自建中继、端到端加密**，或电脑上的 CLI 用 **API key、网关、第三方模型**，又不想让手机端依赖厂商账号：RustDev。

> 信息来自各产品的公开文档，核对于 2026-12-21，之后可能变化；“—”表示没有在一手文档里查到。本表由 RustDev 作者编写，可能带有倾向，请以各产品官方文档为准，发现错误欢迎提 Issue。 来源：[Orca](https://github.com/stablyai/orca)、[Claude Remote Control](https://code.claude.com/docs/en/remote-control)、[Codex remote connections](https://developers.openai.com/codex/remote-connections)。
<!-- compare:end -->

## 组成

| 组件 | 说明 |
|---|---|
| `crates/rd-server` | 中继服务器：账号、限流、运营后台 |
| `crates/rd-host`、`rd-host-ui`、`rd-host-tui` | 宿主机：命令行、桌面界面（macOS / Windows / Linux）、终端界面 |
| `apps/rd_app` + `crates/rd-app-bridge` | Android App（Flutter + Rust 核心） |
| `crates/rd-core`、`rd-cli` | 协议核心；协议验证用客户端 |

## 三步自建

官方安装包里写死了所连中继的地址与公钥（`RD_SERVER`、`RD_PIN`），要连自己的中继就必须自己打包：先有中继，再打包。

| 步骤 | 做什么 | 详见 |
|---|---|---|
| 1. 部署中继 | `cp server.yaml.example server.yaml`，填服务器与域名；`./scripts/build-server-vps.sh`（Docker 里构建 x86_64）再 `./scripts/deploy-server.sh` 部署，结束时打印**公钥 pin** | [`docs/Deployment.md`](docs/Deployment.md) |
| 2. 打包宿主机 | 带上地址与 pin：`scripts/package-macos-app.sh`、`package-linux-deb.sh`、`package-windows.ps1` | [`docs/Host-Setup.md`](docs/Host-Setup.md) |
| 3. 打包 App | `flutter build apk --release --dart-define=RD_SERVER=wss://<域名>/rustdev/ws --dart-define=RD_PIN=<pin>`；release 需要自己的签名 keystore | [`docs/Design.md`](docs/Design.md) §7 |

之后：手机用邮箱收验证码登录，宿主机窗口里显示 8 位设备码，在手机“添加宿主机”里输入即可。使用方法见 [`docs/User-Guide.md`](docs/User-Guide.md)。验证码邮件走 [Resend](https://resend.com)，需要一个已验证的发信域名。

## 开发

```bash
export PATH="$HOME/.cargo/bin:$PATH"   # 必须：Homebrew 的 cargo 太旧，不认 rust-toolchain.toml
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
(cd apps/rd_app && flutter analyze && flutter test)
```

`server.yaml` 存服务器地址与密钥，已被 `.gitignore` 排除，**不要提交**；`./scripts/check-config.sh` 检查是否填全（只显示有没有值）。贡献流程见 [`CONTRIBUTING.md`](CONTRIBUTING.md)。

## 文档

源文件在 [`docs/`](docs)，入口 [`docs/Home.md`](docs/Home.md)。页面之间用 wiki 式链接（`[文字](Page-Name)`，不带扩展名），在仓库里浏览时按页面名打开对应的 `.md`。

| 想了解 | 页面 |
|---|---|
| 怎么用 | `User-Guide`、`Host-Setup` |
| 怎么运营 | `Operations`、`Deployment` |
| 怎么设计的 | `Design`、`Accounts` |
| 做到哪了 | `Roadmap`、`Acceptance`、`Remote-Dev-Known-Limits` |

## 许可证与安全

**MIT OR Apache-2.0** 双许可证，任选其一：[`LICENSE-MIT`](LICENSE-MIT)、[`LICENSE-APACHE`](LICENSE-APACHE)。第三方依赖声明见 [`THIRD-PARTY-NOTICES.md`](THIRD-PARTY-NOTICES.md)。漏洞请按 [`SECURITY.md`](SECURITY.md) 私下上报，不要开公开 Issue。

## English summary

RustDev lets you continue a CLI AI coding session (claude, codex, codebuddy, agy) running on your computer from your phone: attach to the same terminal session, review the project and Git changes, and edit Markdown. Traffic between phone and computer is end-to-end encrypted (Noise) through a relay server that only forwards ciphertext.

**Status: preview (`0.4.0`).** The phone client is Android only. Prebuilt packages are on the [Releases page](https://github.com/imleoo/rustdev/releases/tag/v0.4.0) (Android APK, macOS arm64, Windows x64, Linux x86_64 on Ubuntu 24.04+). They have **not been fully verified on real devices and are not code-signed or notarized**, so expect OS warnings. Each file has a SHA-256 in `SHA256SUMS`. The packages connect to the maintainer's preview relay at `b517.com` by default: open email sign-up, no availability guarantee, data may be wiped; it cannot read terminal content (end-to-end encrypted), but it does receive your email address (to send the code; only a hash and a mask are stored), device public keys, and connection metadata such as time and IP (see `docs/Data-Inventory.md`). **For anything long-lived, run your own relay and build the host and the app against its address and public-key pin:**

1. **Deploy the relay.** `cp server.yaml.example server.yaml`, fill it in, run `./scripts/build-server-vps.sh` (builds in Docker) then `./scripts/deploy-server.sh`; it prints the server public-key pin. See [`docs/Deployment.md`](docs/Deployment.md) (Chinese).
2. **Build the host** (macOS / Windows / Linux) with `RD_SERVER=wss://<domain>/rustdev/ws` and `RD_PIN=<pin>` via the `scripts/package-*` scripts.
3. **Build the Android app:** `flutter build apk --release --dart-define=RD_SERVER=... --dart-define=RD_PIN=...` (release builds need your own signing keystore).

Then sign in with an email code on the phone and enter the 8-digit device code shown by the host. Docs are mostly in Chinese. Licensed under MIT OR Apache-2.0; report vulnerabilities privately as described in [`SECURITY.md`](SECURITY.md).
