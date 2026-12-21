# RustDev

[English summary](#english-summary)

离开电脑后，用手机接着操控电脑上正在跑的 CLI AI 编程会话（claude / codex / codebuddy / agy），查看项目与 Git 改动，编辑 Markdown。手机与电脑之间经中继服务器端到端加密，**服务器只转发密文，看不到终端内容**。

> **预览版（`0.1.0`，尚未发布安装包）。** 手机端目前只有 Android；官方不提供可直接使用的托管服务，**你需要自建中继并用它的地址与公钥自行打包**，见下方“三步自建”。已知限制见 [`docs/Remote-Dev-Known-Limits.md`](docs/Remote-Dev-Known-Limits.md)。

| 手机：会话 | 手机：终端 | 桌面宿主机 |
|---|---|---|
| <img src="website/assets/img/phone-sessions.webp" width="220"> | <img src="website/assets/img/phone-terminal.webp" width="220"> | <img src="website/assets/img/host-desktop.webp" width="420"> |

截图是演示数据；手机截图由 App 真实页面渲染而成，不是真机截屏。

## 组成

| 组件 | 说明 |
|---|---|
| `crates/rd-server` | 中继服务器：账号、限流、运营后台 |
| `crates/rd-host`、`rd-host-ui`、`rd-host-tui` | 宿主机：命令行、桌面界面（macOS / Windows / Linux）、终端界面 |
| `apps/rd_app` + `crates/rd-app-bridge` | Android App（Flutter + Rust 核心） |
| `crates/rd-core`、`rd-cli` | 协议核心；协议验证用客户端 |

## 三步自建

安装包里写死了所连中继的地址与公钥（`RD_SERVER`、`RD_PIN`），所以先有中继，再打包。

| 步骤 | 做什么 | 详见 |
|---|---|---|
| 1. 部署中继 | `cp server.yaml.example server.yaml`，填服务器与域名；`./scripts/build-server-vps.sh`（Docker 里构建 x86_64）再 `./scripts/deploy-server.sh` 部署，结束时打印**公钥 pin** | [`docs/Deployment.md`](docs/Deployment.md) |
| 2. 打包宿主机 | 带上地址与 pin：`scripts/package-macos-app.sh`、`package-linux-deb.sh`、`package-windows.ps1` | [`docs/Host-Setup.md`](docs/Host-Setup.md) |
| 3. 打包 App | `flutter build apk --release --dart-define=RD_SERVER=wss://<域名>/rustdev/ws --dart-define=RD_PIN=<pin>`；release 需要自己的签名 keystore | [`docs/Design.md`](docs/Design.md) §7 |

之后：手机用邮箱收验证码登录，宿主机窗口里显示 8 位设备码，在手机“添加宿主机”里输入即可。使用方法见 [`docs/User-Guide.md`](docs/User-Guide.md)。验证码邮件走 [Resend](https://resend.com)，需要一个已验证的发信域名。

维护者在 `b517.com` 运行着一个预览中继，**仅供体验，不承诺可用性，数据可能被清除**。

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

**Status: preview (`0.1.0`), no prebuilt installers yet.** The phone client is Android only. There is no hosted service you can simply sign in to: you run your own relay and build the host and the app against its address and public-key pin.

1. **Deploy the relay.** `cp server.yaml.example server.yaml`, fill it in, run `./scripts/build-server-vps.sh` (builds in Docker) then `./scripts/deploy-server.sh`; it prints the server public-key pin. See [`docs/Deployment.md`](docs/Deployment.md) (Chinese).
2. **Build the host** (macOS / Windows / Linux) with `RD_SERVER=wss://<domain>/rustdev/ws` and `RD_PIN=<pin>` via the `scripts/package-*` scripts.
3. **Build the Android app:** `flutter build apk --release --dart-define=RD_SERVER=... --dart-define=RD_PIN=...` (release builds need your own signing keystore).

Then sign in with an email code on the phone and enter the 8-digit device code shown by the host. The maintainer's relay at `b517.com` is a preview for trying things out, with no availability guarantee. Docs are mostly in Chinese. Licensed under MIT OR Apache-2.0; report vulnerabilities privately as described in [`SECURITY.md`](SECURITY.md).
