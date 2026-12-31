# 中英文

## 范围

| 部分 | 状态 | 语言来源 |
|---|---|---|
| 桌面 GUI | 已完成 | 设置 → 语言 / Language，默认中文；无中文字体时用英文 |
| host 经协议发出的提示 | 已完成（协议 10） | 由显示它的客户端决定 |
| 终端版 host | 共用部分跟随终端语言 | 系统语言 |
| 手机 App | 已完成，待真机验收 | 账号页或登录页 → 语言 / Language，默认跟随系统 |
| 运营后台 | 已完成 | 浏览器语言 |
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

## 手机 App

| 项 | 做法 |
|---|---|
| 新增文案 | 就地写 `tr('中文', 'English')`（`apps/rd_app/lib/i18n.dart`），无需 `BuildContext`；`test/i18n_test.dart` 检查英文参数里没有中文 |
| Material 自带控件 | `flutter_localizations` |
| 原生侧提示 | `setUiLanguage` 设定；宿主机消息走 `localize`，账号错误走 `describe_error_in`，更新错误走 `rd_update::set_english` |
| 前台服务通知 | 启动请求里带文案 |

| 版本不符提示 | 宿主机发明文中文，手机在 `shortError` 里改写 |
| 切换语言时 | 收掉提示条、重读账号页、清登录页报错、刷新常驻通知 |
| 登录验证码邮件 | 中英双语同一封；中继升级后生效 |

已知例外：系统语言在运行中改变时，会话页、文件页里已显示的报错要到下次刷新才换语言。
