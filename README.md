# RustDev

手机 App 经公网中转服务器，端到端加密地远程操控宿主机上的 CLI AI 编程工具（claude / codex / codebuddy / agy），并浏览、编辑项目与 Markdown 文件。服务器只转发密文。

| 组件 | 说明 |
|---|---|
| `crates/rd-server` | 中继服务器：账号、限流、运营后台 |
| `crates/rd-host`、`crates/rd-host-ui` | 宿主机：命令行与桌面界面 |
| `apps/rd_app` + `crates/rd-app-bridge` | Android App（Flutter + Rust 核心） |
| `crates/rd-core`、`crates/rd-cli` | 协议核心；协议验证用客户端 |

## 文档

文档按 GitHub wiki 的方式组织，源文件在 [`docs/`](docs)，入口是 [`docs/Home.md`](docs/Home.md)。

| 想了解 | 页面 |
|---|---|
| 怎么用 | 使用指南 `User-Guide`、宿主机部署 `Host-Setup` |
| 怎么运营 | 运营后台与运维 `Operations`、VPS 部署 `Deployment` |
| 怎么设计的 | 设计与协议 `Design`、账号体系 `Accounts` |
| 做到哪了 | 运营维度验收 `Acceptance`、路线图 `Roadmap` |

页面之间用 wiki 链接（`[文字](Page-Name)`，不带扩展名），在 GitHub wiki 里点击跳转；直接在仓库里浏览 `docs/` 时，请按页面名打开对应的 `.md` 文件。同步到 wiki 见下。

## 开发

```bash
export PATH="$HOME/.cargo/bin:$PATH"   # 必须：Homebrew 的 cargo 太旧，不认 rust-toolchain.toml
cargo test --workspace                 # 全部自动化测试
```

构建与打包（Android APK、macOS 应用、Linux arm64、VPS 服务器）见 `docs/Design.md` §7 与 `scripts/`。服务器地址、密钥等凭据放在仓库根的 `server.yaml`（YAML，按 `server`、`resend`、`tencent` 分组），已被 `.gitignore` 排除，**不要提交**。第一次使用：`cp server.yaml.example server.yaml && chmod 600 server.yaml`，填好后用 `./scripts/check-config.sh` 检查（只显示有没有值，不显示值）。

## 同步文档到 GitHub wiki

```bash
git clone <仓库地址>.wiki.git ../remote-console.wiki   # wiki 是一个独立的 git 仓库
./scripts/sync-wiki.sh ../remote-console.wiki          # 只复制，不提交、不推送
cd ../remote-console.wiki && git add -A && git commit -m "同步文档" && git push
```

第一次需要先在 GitHub 仓库的 Wiki 标签页里手动创建任意一个页面，wiki 仓库才会出现。

## 许可证

本项目采用 **MIT OR Apache-2.0** 双许可证，可任选其一。详见 [`LICENSE-MIT`](LICENSE-MIT) 与 [`LICENSE-APACHE`](LICENSE-APACHE)。安全问题的上报方式见 [`SECURITY.md`](SECURITY.md)。

## 开源预览版

建议先自建中继，再用同一候选版本的宿主机和 Android App 配对。自建见 [部署指南](docs/Deployment.md)，准备分发见 [候选包验收](docs/Release-Candidate.md)。源码按 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 发布，第三方资产见 [第三方声明](THIRD-PARTY-NOTICES.md)。
