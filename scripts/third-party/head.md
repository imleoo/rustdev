# 第三方声明

本文件随源码与安装包交付。RustDev 自身按 **MIT OR Apache-2.0** 授权（见 `LICENSE-MIT`、`LICENSE-APACHE`）；下面是随发布产物分发的第三方软件及其许可证。

| 部分 | 范围 | 来源 |
|---|---|---|
| Mermaid | 宿主机桌面界面内置的图表预览脚本 | 下文第一节 |
| Rust 依赖 | 服务器、宿主机、App 的 Rust 核心 | 下文第二节，由 `scripts/gen-third-party.sh`（`cargo about`）按发布平台生成 |
| Flutter / Dart 依赖 | Android App | App 内“账号 → 开源许可”页，由 Flutter 自动汇总；Rust 部分也已并入该页 |

**更新方法**：依赖变化后运行 `./scripts/gen-third-party.sh`，提交生成结果。CI 不检查它是否最新，发版前必须重新生成。

## 一、Mermaid

源码中的 `crates/rd-host-ui/assets/mermaid.min.js` 用于本地 Markdown 图表预览。上游项目：[mermaid-js/mermaid](https://github.com/mermaid-js/mermaid)，对应 [11.17.2 发布版本许可证](https://github.com/mermaid-js/mermaid/blob/mermaid%4011.17.2/LICENSE)。

`mermaid.min.js` 是 esbuild 打包产物，里面还内嵌了其他 JavaScript 库。**产物里保留了版权横幅、因而能确认的**如下：

| 库 | 版本 | 许可证（据产物内的横幅） | 版权 |
|---|---|---|---|
| DOMPurify | 3.4.12 | Apache-2.0 与 MPL-2.0（可任选，横幅写 “Apache license 2.0 and Mozilla Public License 2.0”） | Cure53 and other contributors |
| lodash-es | 4.18.1 | MIT | OpenJS Foundation and other contributors |
| Underscore.js（lodash 所基于） | 1.8.3 | MIT | Jeremy Ashkenas, DocumentCloud and Investigative Reporters & Editors |
| Cytoscape 内嵌的 Promises/A+ Thenable | 1.1.1 | MIT | 2013-2014 Ralf S. Engelschall |
| Cytoscape 内嵌的事件对象（取自 jQuery） | — | MIT | jQuery 项目 |
| Bezier 曲线生成器 | — | MIT | Gaetan Renaudeau |
| Runge-Kutta 弹簧物理函数（改编自 Framer.js） | — | MIT | Koen Bok |

**缺口（未解决）：** 打包时其余模块（如 Cytoscape 本体、d3 系列、dagre 等）的横幅被去掉了，无法从产物确认清单。它们的上游是 MIT、ISC、BSD 一类宽松许可证，但这是推断，不是核对结果。**公开发布前须对照 `mermaid@11.17.2` 的 npm 依赖清单补全这一节。**

以下是 Mermaid 本身的许可证；上表 MIT 条目的条款与它相同，版权人以上表为准。

The MIT License (MIT)

Copyright (c) 2014 - 2022 Knut Sveidqvist

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

