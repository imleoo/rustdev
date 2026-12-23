# 中英文

## 范围

| 部分 | 状态 | 语言来源 |
|---|---|---|
| 桌面 GUI | 已完成 | 设置 → 语言 / Language，默认中文；无中文字体时用英文 |
| host 经协议发出的提示 | 已完成（协议 10） | 由显示它的客户端决定 |
| 终端版 host | 共用部分跟随终端语言 | 系统语言 |
| 手机 App | 未做，固定中文 | 待定 |
| `rd-host`、`rd-cli`、`rd-spawn`、server 的命令行输出与日志 | 未做 | 待定 |

## host 消息

```mermaid
flowchart LR
    H["rd-host<br/>msg!(Code, 参数…)"] -->|"协议里的 String<br/>\u{2}Code\u{1f}参数\u{3}"| C["客户端<br/>HostMsg::localize(zh)"]
    H -->|本机直连| L["lang::render / lang::error"]
    C --> UI["界面"]
    L --> UI
```

- 消息表：`crates/rd-core/src/msg.rs`，一个码一行中文、一行英文，占位符 `{0}`、`{1}`。
- 参数可以嵌套另一条消息；`anyhow` 上下文链和 `busy:` 一类前缀原样保留。
- 版本不一致的两条提示保持明文：旧客户端认不出消息码。

## 新增一条提示

1. 在 `msg.rs` 的 `catalog!` 里加一行。
2. host 侧用 `rd_core::msg!(Code, 参数…)`。
3. 新增客户端入口时调用 `localize` 或 `lang::render`，否则界面会显示消息码。

## 未完成：手机 App

| 动作 | 验收 |
|---|---|
| `apps/rd_app` 引入 `flutter_localizations` 与 ARB，替换约 200 处中文 | 切到 English 后界面无中文 |
| 桥接层的 `localize(true)` 改为传入 App 当前语言 | host 报错与界面语言一致 |
