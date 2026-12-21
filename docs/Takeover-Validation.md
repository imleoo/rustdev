# 真实 claude 接管验证（0.2.0 #5 / A2）

目的：用真实 claude 走通一次接管，把 [Session-Takeover](Session-Takeover) §4.5 的 A2 从 ⚠️ 变 ✅。

接管会**结束原 claude 进程**并在宿主机 PTY 里用 `--resume` 续上对话。会消耗少量 API 额度（resume 后 claude 会读历史）。请在一个你能放弃的会话上做，或先另起一个专门用于验证的 claude。

## 前置

1. 宿主机在跑（`rd-host-ui` 或 `rd-host`），已加入账号。
2. 一个真实 claude 在某个终端里跑着，且**有对话历史**（说过话）。没有的话先另起一个：在终端里 `claude`，随便对话几句，退出前先记下它的目录。
3. 手机 App 已连上宿主机，或准备用桌面端验证。

## 步骤

### 1. 确认发现

```bash
rd-host external
```

应看到你的 claude：PID、终端、工具 `claude`、状态（空闲/忙碌）、会话 ID、目录。记下 PID 与目录。

### 2. 空闲时接管

在宿主机桌面端（`rd-host-ui` 右栏“本机其他终端里的 AI 工具”）或控制台界面（`E` 键）选中那个 claude，点接管。

观察：
- 原 claude 进程是否退出（`ps -p <PID>` 应查不到，或 `rd-host external` 不再列出它）。
- 宿主机是否以 `--resume <会话ID>` 在原目录启动了一个新会话（会话列表里出现，挂接后屏幕是 claude 的界面）。
- 挂接后对话历史是否完整（能看到之前的对话）。

记录：原进程退出耗时、resume 后历史是否完整、目录是否一致。

### 3. 忙碌时接管（可选，需 force）

让 claude 处于忙碌（发一个长任务），再接管。不带 force 应被拒（`busy:`）；带 force 才执行。

### 4. 记录结果

把结果填进 [Session-Takeover](Session-Takeover) §4.5 的 A2 行：方式、结果（✅/⚠️）、耗时、发现的问题。然后 Competitive-Roadmap 0.2.0 第 5 项标 ✅。

## 已知风险

- 接管结束原进程：如果 claude 正在写文件或有未保存状态，可能丢失。先确认会话不关键。
- resume 后只延续对话，不延续屏幕与未完成的工具调用（设计如此，见 Session-Takeover §1）。