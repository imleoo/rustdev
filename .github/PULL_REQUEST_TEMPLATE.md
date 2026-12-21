## 改了什么，为什么

<!-- 一两句话。关联的 Issue：Fixes # -->

## 怎么验证的

- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace --no-fail-fast`
- [ ] 涉及 App：`flutter analyze` 与 `flutter test`
- [ ] 修 bug：新增的测试在旧代码上会失败

## 检查

- [ ] 没有提交密钥、`server.yaml`、keystore、个人路径或邮箱
- [ ] 格式化与逻辑改动分开提交
- [ ] 改了协议或用户可见行为：已更新 `docs/` 与 `CHANGELOG.md`
