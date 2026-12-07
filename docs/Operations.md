# 运营后台与运维手册

面向服务运营者。后台本身只监听服务器的环回地址；可以经 nginx 的公网入口访问（`https://<域名>/rustdev-admin/`），也可以经 SSH 隧道访问。终端内容 server 看不到，后台自然也看不到。

## 1. 架构

```
运营者浏览器 ──https──▶ nginx /rustdev-admin/ ──▶ 127.0.0.1:ADMIN_PORT（rd-server 内置后台，Bearer 令牌）
             └──SSH 隧道──────────────────────────▶ 同一个端口（备用）
用户 App / host ──wss──▶ nginx ──▶ 127.0.0.1:BIND_PORT（rd-server）──▶ accounts.redb + pepper
                                                    ├─▶ Resend（邮件验证码）
                                                    └─▶ 腾讯云短信（短信验证码）
```

## 2. 启动参数与密钥

| 参数 | 含义 |
|---|---|
| `--accounts DIR` | 账号库目录：`accounts.redb`、`pepper`、`admin.token`、`backups/` |
| `--registration open\|allowlist\|closed` | 仅首次启动的默认值；运营后台保存过设置后，以保存的为准 |
| `--allow-contact V` | 名单内的手机号（+国家码）或邮箱，可重复 |
| `--country-codes 86,1` | 允许的手机号国家码 |
| `--sms none\|dev\|tencent`、`--email none\|dev\|resend` | 验证码通道；`dev` 会把验证码写进日志，**禁止用于线上** |
| `--sms-daily-cap`、`--email-daily-cap` | 滚动 24 小时全站上限，到顶后一律拒发 |
| `--admin-bind 127.0.0.1:PORT` | 启用后台；非环回地址会被拒绝 |
| `--admin-token-file FILE` | 默认 `DIR/admin.token`，不存在则生成 256 位随机令牌（0600） |
| `--admin-allow-host 域名` | 经 nginx 公网访问后台时，放行代理转来的 Host（站点域名），可重复；默认只认 `127.0.0.1`、`localhost`、`[::1]`，其他 Host 返回 403 |
| `--dev-open-routing` | **仅本机开发**：不要求两台设备同一账号就放行路由（宿主机仍会拒绝）。启动时会打印警告，绝不要用在对外的服务器上 |
| 没给 `--accounts` | 启动时警告：没有任何设备能路由到另一台设备（旧的配对方式已移除，账号是唯一的放行依据） |

密钥只走环境变量（systemd `EnvironmentFile`，权限 0600，不进仓库、不进日志）：

| 变量 | 说明 |
|---|---|
| `RESEND_API_KEY`、`RESEND_FROM` | 发信域名必须已在 Resend 验证；`RESEND_FROM` 形如 `RustDev <login@你的域名>` |
| `TENCENT_SECRET_ID`、`TENCENT_SECRET_KEY` | 腾讯云访问密钥，建议子账号只授予短信权限 |
| `TENCENT_SMS_APP_ID`、`TENCENT_SMS_TEMPLATE_ID` | 短信应用与已审核的模板 |
| `TENCENT_SMS_REGION`、`TENCENT_SMS_SIGN`、`TENCENT_SMS_PARAMS` | 地域（默认 `ap-singapore`）、签名（国际短信可空）、模板变量个数（1 或 2） |

## 3. 后台功能

| 页面 | 能做什么 | 对应接口 |
|---|---|---|
| 概览 | 账号数、设备数、在线数、24 小时短信与邮件用量及上限、等待认领的宿主机 | `GET /api/overview` |
| 用户 | 按手机号、邮箱、编号、掩码片段查；看设备与指纹；停用、恢复、删除账号；移除设备 | `GET /api/users`、`/api/users/{id}`、`POST …/suspend`、`POST …/unsuspend`、`DELETE /api/users/{id}?confirm={id}`、`DELETE /api/devices/{hex}` |
| 审计 | 最近事件：发码、登录失败、注册、设备增删、停用、设置变更 | `GET /api/audit` |
| 设置 | 注册策略、名单、短信与邮件上限、单 IP 上限、国家码；保存即生效并持久化 | `GET/PUT /api/settings` |
| 指标 | Prometheus 文本 | `GET /metrics` |

停用立即切断该账号全部连接并禁止登录与路由，数据保留；删除不可恢复，接口要求重复账号编号确认。

## 4. 访问方式

### 4.1 公网入口（日常用这个）

浏览器打开 **`https://<域名>/rustdev-admin/`**（末尾的斜杠不能少，没有会自动补），输入令牌。

```bash
ssh <服务器> 'cat ~/rustdev/accounts/admin.token' | pbcopy    # 令牌放进剪贴板（macOS），引号不能省
```

| 防护 | 说明 |
|---|---|
| 令牌 | 256 位随机，只在服务器上（权限 0600），浏览器只存在标签页的 sessionStorage。页面本身不含数据，没有令牌什么也看不到 |
| 失败限流 | 同一来源 IP 在 10 分钟内令牌错误 8 次，锁定 15 分钟；锁定期间连正确的令牌也不受理（返回 429，不是 401）。来源取自 nginx 写入的 `X-Real-IP`，只在连接来自环回时才信任 |
| Host 白名单 | 后台只认环回名和启动参数 `--admin-allow-host` 指定的域名，其他 Host 一律 403 |
| IP 白名单（可选） | `server.yaml` 里填 `server.admin_allow_ips: [你的出口 IP]` 后重新运行 `scripts/deploy-admin-nginx.sh`，nginx 只放行这些 IP，其余返回 403。**建议填**：这是令牌之外的第二道门，出口 IP 经常变的话就别填 |
| 传输 | 走站点已有的 HTTPS 证书 |

开放与关闭入口：

| 操作 | 命令 |
|---|---|
| 开放（或更新白名单） | `./scripts/deploy-admin-nginx.sh`：基线对比、`nginx -t` 通过才平滑重载、验证页面 200 与无令牌接口 401，不通过自动撤销 |
| 关闭 | `./scripts/deploy-admin-nginx.sh --remove`，之后只能用 4.2 的隧道 |

### 4.2 SSH 隧道（备用，入口关闭或不可用时）

```bash
ssh -N -L 18444:127.0.0.1:18444 <服务器>      # 本机开隧道，保持这个终端不关
open http://127.0.0.1:18444/                  # 浏览器输入令牌，令牌取法同上
```

隧道方式下后台直接收到环回连接，没有 `X-Real-IP`，来源按 `127.0.0.1` 计，和公网入口的来源互不影响。

## 5. 日常运维

| 事项 | 做法 | 验收 |
|---|---|---|
| 备份 | **自动**：服务每天一次把一致的快照连同 `pepper` 写到 `账号目录/backups/<时间戳>/`，保留最近 7 份；后台“设置”页有“立即备份”（`POST /api/backup`）。**这些备份在同一台机器上，不防整机故障**：定期把 `backups/` 拷到别处（`scp` 或对象存储） | 自动化测试里用备份在全新目录启动，账号、设备、号码映射都在 |
| 恢复 | 停服务；把某份备份里的 `accounts.redb` 与 `pepper` 复制成账号目录里的同名文件（旧文件先改名保留）；启动 | 后台用户数与备份时刻一致，老用户无需重新登录 |
| 丢失 `pepper` | 所有手机号与邮箱哈希失效，**所有人无法登录**，只能清库重来；备份已包含它，权限 0600 | — |
| 轮换后台令牌 | 删除 `admin.token` 并重启 | 旧令牌返回 401 |
| 被刷短信或邮件 | 后台设置里把注册策略改成“仅名单”或“关闭”，或调低上限，立即生效 | 概览里用量不再增长 |
| 滥用账号 | 后台“停用”并填原因 | 该账号设备被断开，审计有 `admin_suspend` |
| 用户要求注销 | 用户可在 App 里自助注销；也可后台删除 | 审计有 `account_deleted`，同一号码再登录是新账号 |
| 升级 server | `scripts/build-server-vps.sh` 构建、`scripts/deploy-server.sh` 部署（基线对比、SHA-256 校验、保留 3 份旧版、状态码变化或起不来就自动回滚，见 [VPS 部署](Deployment) §9）。账号数据保留，在线连接断开后客户端自动重连，**宿主机上的会话不受影响**，host 重启才会丢会话 | 概览在线数恢复 |
| 把人加进注册名单 | 后台“设置”页改名单并保存，立即生效，不用重启 | 审计里有设置变更 |

## 6. 告警建议（用 `/metrics`）

| 指标 | 建议阈值 | 含义 |
|---|---|---|
| `rustdev_codes_sent_24h / rustdev_codes_daily_cap` | ≥ 0.8 | 接近熔断，可能被刷或真实增长 |
| `rustdev_ctl_rate_limited_total` 增速 | 持续上升 | 有客户端在高频请求 |
| `rustdev_routes_total{result="denied"}` 增速 | 持续上升 | 有设备在尝试未授权访问 |
| `rustdev_online_devices_now` | 骤降为 0 | server 重启或网络故障 |
| 审计里 `claim_failed` 事件（没有对应指标，要在后台“审计”页看） | 短时间内大量出现 | 有人在猜宿主机设备码（8 位数字）。限制是每账号失败 5 次、每 IP 失败 20 次后冷却 10 分钟；持续出现时把注册策略改成“仅名单”或“关闭”，并停用相关账号 |

## 7. 已知边界

| 项 | 说明 |
|---|---|
| 单机单实例 | 账号库是嵌入式 redb，只能一个进程打开；没有高可用 |
| 信任模型 | 账号模式下 server 在信任链里（见 [账号体系](Accounts) §3），公开服务必须在隐私说明里写明 |
| 邮箱别名 | `a+1@x.com` 与 `a@x.com` 被视为不同邮箱，开放注册时可以用别名批量注册；靠单 IP 与全站上限约束 |
| 图形验证码 | 尚未实现，开放注册到公网前必须补，否则只靠限流与熔断 |
| 后台公网入口只靠令牌 | 令牌泄露（剪贴板、截图、浏览器历史里没有，但可能在终端滚动记录里）就等于后台全部权限：能停用与删除账号、改注册策略。泄露后立刻删除 `admin.token` 并重启服务换新令牌；有固定出口 IP 就填 `admin_allow_ips` |
| 失败限流的记录 | 只在内存里，重启清零；同时最多跟踪 1 万个来源，满了清空 |
| 设备码认领的失败计数 | 按账号和按 IP 的计数都只在内存里，重启清零；冷却时长与阈值目前是代码里的默认值（5 次、20 次、10 分钟），后台没有开关 |
| 设备码的强度 | 8 位纯数字（10⁸ 种），靠失败限制与 10 分钟有效期兜底；残余风险与更强的做法见 [账号体系](Accounts) §5.3 |
