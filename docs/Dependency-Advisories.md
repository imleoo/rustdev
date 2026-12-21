# 依赖告警处置记录

复核日期 2026-12-21（`cargo audit`，RustSec 库当日版本）。**漏洞 0 条，告警 9 条**，全部是“无人维护”或“特定 API 不健全（unsound）”，CI 的 `cargo audit` 不会因告警失败。下次复核：每次发版前，以及 `cargo audit` 出现新条目时。

## 按发布产物看

下表来自 `cargo tree -i <crate> -p <产物> --target <平台>`，是**实际会进安装包的依赖**，不是整个工作区。

| 产物（平台） | 命中的告警 |
|---|---|
| `rd-server`（Linux x86_64） | 无 |
| `rd_app_bridge`（Android arm64） | 无 |
| `rd-host`（命令行，Linux） | 无 |
| `rd-host-tui`（Linux） | bincode |
| `rd-host-ui`（macOS、Windows） | bincode |
| `rd-host-ui`（Linux） | bincode、proc-macro-error、ttf-parser、zvariant 三件套、glib |
| 不在任何发布产物里 | fxhash、rand 0.7.3（只在 wry 的非发布平台组合里出现） |

## 逐条处置

| 告警 | crate | 谁引入 | 对我们的影响 | 处置 |
|---|---|---|---|---|
| RUSTSEC-2025-0141 无人维护 | `bincode 1.3.3` | `syntect`（语法高亮，经 `two-face`） | 只用来解包**编译进二进制**的语法与主题数据，输入不可被外部控制；无已知漏洞 | 接受。等 `syntect` 换掉它；复核时看上游 |
| RUSTSEC-2024-0370 无人维护 | `proc-macro-error 1.0.4` | `glib-macros`（gtk3-rs） | 过程宏，只在编译期运行，不进二进制 | 接受。随 gtk3 栈迁移（上游 wry、tray-icon）消失 |
| RUSTSEC-2024-0429 unsound | `glib 0.18.5` | gtk3 栈（`wry`、`tray-icon`），仅 Linux 桌面 | 问题在 `glib::VariantStrIter` 的迭代器实现；本仓库不直接使用 `glib`。**未核实**托盘与 WebView 的上游代码是否调用它，因此不能断言不可达 | 接受，仅 Linux。修复在较新的 glib，但 gtk3-rs 整套绑定属于上游 `wry`、`tray-icon` 的依赖，本仓库无法单独升级 |
| RUSTSEC-2026-0192 无人维护 | `ttf-parser 0.25.1` | `winit` 的 Wayland 窗口装饰（`sctk-adwaita`），仅 Linux 桌面 | 解析窗口标题栏用的字体，字体来自系统；无已知漏洞 | 接受。上游 `eframe/winit` 升级后复核 |
| RUSTSEC-2026-0370、0371、0372 无人维护 | `zvariant`、`zbus_names`、`zvariant_derive` | eframe 的无障碍层 `accesskit_unix`（AT-SPI/D-Bus），仅 Linux 桌面 | 解析本机 D-Bus 消息；无已知漏洞 | 接受。上游 `accesskit` 换实现后复核 |
| RUSTSEC-2025-0057 无人维护 | `fxhash 0.2.1` | `wry → kuchikiki → selectors` | 不在任何发布产物里 | 无需处置 |
| RUSTSEC-2026-0097 unsound | `rand 0.7.3` | `selectors` 的构建依赖 `phf_codegen` | 构建依赖，且不在任何发布产物里；问题要求自定义 logger 又调用 `rand::rng()` | 无需处置 |

## 已处理的

| 项 | 做法 |
|---|---|
| `heapless 0.7.17`（9 条 unsound）与 `atomic-polyfill` | 来自 `postcard` 的默认特性。仓库只用 `from_bytes`、`to_stdvec`，已对三个 crate 设 `default-features = false`；编码格式不变，依赖树里已消失 |
| 5 个被撤回（yanked）的版本 | `serde`、`serde_core`、`serde_derive` 1.0.229 → 1.0.230，`ecdsa` 0.17.0 → 0.17.1，`owned_ttf_parser` 0.25.1 → 0.25.3。**`ab_glyph` 必须同时升到 0.2.33**：0.2.32 访问了 0.25.3 里已私有的字段，Linux 上编译失败（macOS 与 Windows 的依赖树里没有这条路径，本机测不出，要在 Linux 或 CI 上验证） |

## 复核方法

```bash
cargo audit
cargo tree -i <crate> -p <产物> --target <平台> -e normal,build   # 谁引入、进不进某个产物
```
