# 贡献指南

欢迎提 Issue 和 PR。项目处于预览阶段，协议与界面可能不兼容地变化，较大的改动请先开 Issue 讨论。

**安全漏洞不要开公开 Issue**，见 [`SECURITY.md`](SECURITY.md)。

## 提交前必须通过

CI 跑的就是这些，本地先跑一遍：

```bash
export PATH="$HOME/.cargo/bin:$PATH"   # 必须：仓库用 rust-toolchain.toml 固定 1.95，Homebrew 的 cargo 太旧
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --no-fail-fast
cargo audit                            # 只有告警不算失败，出现漏洞才失败
(cd apps/rd_app && flutter analyze && flutter test)
```

Linux 构建需要 `libgtk-3-dev libwebkit2gtk-4.1-dev libxkbcommon-dev libxkbcommon-x11-dev libfontconfig1-dev libfreetype6-dev`（见 `.github/workflows/ci.yml`）。

## 改动的要求

| 要求 | 说明 |
|---|---|
| 修 bug 要带测试 | 测试必须能让旧代码失败。只让新代码通过的测试不算 |
| 一个 PR 一件事 | 格式化与逻辑改动分开提交 |
| 不要夹带无关重构 | 每一行改动都应能追溯到 PR 描述里的目的 |
| 不要提交密钥 | `server.yaml`、`*.jks`、`key.properties`、`.env` 已被 `.gitignore` 排除；GitHub 已开启 secret scanning 与 push protection |
| 依赖变更说明理由 | 新增依赖写明用途、许可证；不要随手 `cargo update`（`Cargo.lock` 里有固定版本，见 `docs/Design.md` §7） |
| 改协议要升版本 | 见 `docs/Design.md`；协议版本目前没有兼容承诺 |

提交信息用中文或英文都可以，写清“改了什么、为什么”，不要只写 `fix`、`update`。

## 许可证

向本仓库提交的代码按 **MIT OR Apache-2.0** 双许可证授权，与项目一致。

## 维护者：同步文档到 GitHub wiki

文档源文件在 `docs/`，页面之间用 wiki 链接。wiki 是一个独立的 git 仓库：

```bash
git clone <仓库地址>.wiki.git ../remote-console.wiki
./scripts/sync-wiki.sh ../remote-console.wiki          # 只复制，不提交、不推送
cd ../remote-console.wiki && git add -A && git commit -m "同步文档" && git push
```

第一次需要先在 GitHub 仓库的 Wiki 标签页手动创建任意一个页面，wiki 仓库才会出现。

## 维护者：发布

发布流程见 [`docs/Release-Candidate.md`](docs/Release-Candidate.md)。推送与 PR 不会创建 Release 或上传公开附件。
