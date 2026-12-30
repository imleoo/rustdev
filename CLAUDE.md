# RustDev 项目说明

## 发布:配置升级包

设计与安全边界见 `docs/Auto-Update.md`。漏掉公钥的包能正常运行,但**永远不会在线更新**。

### 一次性配置

| 步骤 | 命令 / 位置 | 验收 |
|---|---|---|
| 生成签名密钥 | `cargo run -p rd-update --bin rd-release -- keygen ~/.config/rustdev/update.key` | 打印 64 位十六进制公钥;私钥已离线备份 |
| 本地打包用公钥 | `server.yaml` 的 `server.update_key` | macOS / deb / Windows 打包脚本自动读取 |
| CI 打包用公钥 | 仓库 Secret `RD_UPDATE_KEY` | 三个手动打包 workflow 读取 |

私钥不进 git、不上服务器;文件已存在时 `keygen` 拒绝覆盖。换密钥或丢私钥,已装客户端只能手动重装。

### 每次发版

1. 改版本号:

| 文件 | 改什么 |
|---|---|
| `Cargo.toml`、`crates/*/Cargo.toml` | 只改 `^version = ` 与 `^rd-* = { version = ` 行(整串替换会误改 `hex`、`getrandom`) |
| `Cargo.lock` | 重新构建生成 |
| `apps/rd_app/pubspec.yaml` | `version: X.Y.Z+N`,`N` 必须比上一版大,否则 Android 拒绝覆盖安装 |
| `apps/rd_app/lib/app_env.dart` | `appVersion` |
| `scripts/windows/installer.iss` | `MyAppVersion` 缺省值 |
| `CHANGELOG.md` | 版本条目 |

2. 打包。Android 没有打包脚本,三个 `--dart-define` 缺一不可(在 `apps/rd_app` 下执行):

```sh
flutter build apk --release --target-platform android-arm64 \
  --dart-define=RD_SERVER=wss://<域名>/rustdev/ws \
  --dart-define=RD_PIN=<中继公钥> \
  --dart-define=RD_UPDATE_KEY=<更新公钥>
```

3. 安装包放进同一个目录,文件名必须完全一致(缺的平台会被跳过,该平台收不到更新):

| 平台 | 文件名 |
|---|---|
| Android | `RustDev-Android-<版本>.apk` |
| macOS | `RustDev-Host-macos-arm64.zip` |
| Windows | `RustDev-Host-setup.exe`、`rd-host-windows-x86_64.zip` |
| Linux x86_64 | `rustdev-host_<版本>-1_amd64.deb`、`RustDev-Host-linux-x86_64.tar.gz` |
| Linux arm64 | `rustdev-host_<版本>-1_arm64.deb`、`RustDev-Host-linux-aarch64.tar.gz` |

4. 发布(**对外生效,执行前先问用户**):

```sh
scripts/publish-update.sh <版本> <目录>
```

脚本生成签名清单,上传到 `server.yaml` 所指中继的 `/www/wwwroot/<域名>/rustdev/update/`,并回读核对。

正式中继的版本还要把同一批文件传到 GitHub Release 作备用源（**同样先问用户**）：`gh release upload v<版本> <目录>/manifest.json <目录>/manifest.json.sig <安装包…>`。客户端只接受清单里 `relay` 与自身一致的备用包，测试中继的包不要传。

5. 验收:用上一版客户端点“检查新版本”,能下载、安装,登录状态保留。脚本输出里的“跳过 <平台>”逐条确认是有意的。

### 限制

- 包内的中继地址决定它从哪里更新:每个中继要用各自的 `RD_SERVER` 打包,并单独发布。
- `publish-update.sh` 只按 `server.yaml` 的域名和宝塔目录结构上传;发到别的中继要换一份 `server.yaml` 配置。
