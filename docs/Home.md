# RustDev

手机 App 经公网中转服务器，端到端加密地远程操控宿主机上的 CLI AI 编程工具（claude / codex / codebuddy / agy），并浏览、编辑宿主机上的 git 项目与 Markdown 文件。用户用邮箱登录，宿主机用 8 位数字设备码加入账号。

```mermaid
flowchart LR
    A[手机 App<br/>Flutter + Rust 核心] -- 出站 WSS --> S[rd-server<br/>VPS · 账号 · 路由]
    H[宿主机<br/>rd-host / rd-host-ui] -- 出站 WSS --> S
    A <-. Noise 端到端加密，server 只转发密文 .-> H
    H --- T[claude · codex · shell]
```

## 按角色阅读

| 我是 | 先读 | 再读 |
|---|---|---|
| 手机上的使用者 | [使用指南](User-Guide) | [宿主机部署](Host-Setup) §3 |
| 宿主机管理员 | [宿主机部署](Host-Setup) | [使用指南](User-Guide) §4 安全须知 |
| 服务运营者 | [运营后台与运维](Operations) | [VPS 部署](Deployment)、[账号体系](Accounts)、[数据清单](Data-Inventory) |
| 开发者 | [设计与协议](Design) | [账号体系](Accounts)、[路线图](Roadmap)、[P0 验证报告](P0-Validation-Report) |
| 判断能不能对外服务 | [运营维度验收](Acceptance) | [路线图](Roadmap) |
| 想做 Windows 宿主机 | [Windows 开发指南](Windows-Dev)、[Windows 宿主机](Windows-Host) | |

## 当前状态（2026-12-07）

| 能力 | 状态 | 详情 |
|---|---|---|
| 端到端加密中继、终端会话、断线重连与整屏还原 | ✅ | [设计与协议](Design)、[P0 验证报告](P0-Validation-Report) |
| 项目与文件浏览、git diff | ✅ | [设计与协议](Design) §4.8 |
| 邮箱登录与账号体系（线上仅名单注册） | ✅ | [账号体系](Accounts)、[运营维度验收](Acceptance) |
| 手机号（短信）登录 | ❌ 已下线（2026-12-20），只保留邮箱 | [账号体系](Accounts) |
| 运营后台、每日备份、部署脚本 | ✅ | [运营后台与运维](Operations)、[VPS 部署](Deployment) |
| 宿主机桌面界面（macOS） | ⚠️ 状态层已测试，按钮交互未验证 | [宿主机部署](Host-Setup) §3.1 |
| Markdown 阅读与编辑 | ⚠️ 宿主机侧已测试，App 侧真机未验证 | [使用指南](User-Guide) |
| 旧的公钥配对方式 | 已移除（协议版本 3），只剩“同一账号”一种放行方式 | [账号体系](Accounts) §8 |
| 运营后台公网入口（`/rustdev-admin/`，令牌加失败限流） | ✅ 已开放，IP 白名单默认未启用 | [运营后台与运维](Operations) §4 |
| 图形验证码、开放注册 | ❌ | [运营维度验收](Acceptance) S4 |
| Windows 宿主机 | ⚠️ 代码与编译检查完成，未在 Windows 上验证 | [Windows 开发指南](Windows-Dev)、[Windows 宿主机](Windows-Host) |

## 仓库结构

| 目录 | 内容 |
|---|---|
| `crates/rd-core` | 帧、Noise、链路、端到端会话、终端与账号协议 |
| `crates/rd-server` | 中继服务器：账号、限流、运营后台 |
| `crates/rd-host` | 宿主机：PTY 会话、项目与文件、账号放行；命令行程序 |
| `crates/rd-host-ui` | 宿主机桌面界面（egui） |
| `crates/rd-cli` | 协议验证与账号调试用的命令行客户端 |
| `crates/rd-app-bridge` | Rust 核心经 flutter_rust_bridge 暴露给 Dart |
| `apps/rd_app` | Flutter App（Android） |
| `scripts/` | 构建、打包、部署、同步 wiki 的脚本 |
| `docs/` | 本 wiki 的源文件 |
| `dist/` | 构建产物，不进 git |

## 维护这套文档

| 事项 | 说明 |
|---|---|
| 源文件位置 | 仓库的 `docs/`；wiki 不支持子目录，所以是扁平的，页面名就是文件名 |
| 链接写法 | `[文字](Page-Name)`，不带 `.md`；跨页引用章节写成 `[设计与协议](Design) §4.8` |
| 特殊页面 | `Home.md` 首页、`_Sidebar.md` 侧边栏、`_Footer.md` 页脚 |
| 同步到 GitHub wiki | `scripts/sync-wiki.sh <wiki 仓库的本地副本>`，只复制，不提交、不推送 |
| 以谁为准 | 代码与测试；文档与实现不一致时先改文档并注明原因 |
