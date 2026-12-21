# VPS 部署手册（方案 1：复用现有 nginx 的 443）

状态：**已部署（2026-12-06）**；账号版 2026-12-07 上线（§9），同日又上线数字设备码版（§9.5）。用户授权：服务器是测试服务器，可随时修改。§1–§8 是首次部署（只有中继）的方案与记录，其中的配对相关内容是当时的实现，已于 2026-12-07 移除；**当前的单元与参数以 §9 为准**；回滚步骤见 §5。

## 1. 现状（只读调查，2026-12-06）

| 项 | 内容 |
|---|---|
| 入口 | 宝塔管理的 nginx 1.26.3，监听 80 / 443；域名站点配置为 `/www/server/panel/vhost/nginx/<站点域名>.conf` |
| 证书 | 站点已有有效 TLS 证书，443 已对公网开放 |
| WebSocket | 站点层已开启 Upgrade 头；当前 `location ^~ /` 反代到 `127.0.0.1:8080`（本机上已有的业务应用，真实业务） |
| 扩展机制 | 站点配置第 11 行 `include …/extension/<站点域名>/*.conf`；目录里已有其他站点的扩展文件，惯例是新增独立文件并在头部写明回滚方法 |
| 当前语法检查 | `nginx -t` 通过 |
| 18443 端口 | 空闲 |

方案 1 的优势：443 已开放，**无需改 ufw 与云安全组**，复用现有证书，不动主配置文件。

## 2. 改动清单

### 2.1 新增 nginx 扩展文件

路径：`/www/server/panel/vhost/nginx/extension/<站点域名>/rustdev.conf`

```nginx
# RustDev WebSocket 入口：只转发到本机 127.0.0.1:18443 的 rd-server，不经过 8080 应用。
# 删除本文件并 reload nginx 即可回滚。
location = /rustdev/ws {
    proxy_pass http://127.0.0.1:18443/ws;
    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
    proxy_set_header Host $host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_buffering off;
    proxy_read_timeout 3600s;
    proxy_send_timeout 3600s;
    client_max_body_size 1m;
}
```

| 设计点 | 理由 |
|---|---|
| `location =` 精确匹配 | 只命中 `/rustdev/ws` 一个路径，不影响现有 `/` 及其他路径 |
| 不依赖 `$connection_upgrade` | 该路径只用于 WebSocket，直接写死 `upgrade`，文件自包含 |
| `X-Real-IP` | rd-server 只能看到来自 127.0.0.1 的连接，按 IP 限流需要此头（仅信任来自环回的该头） |
| 超时 3600s | 空闲连接上限；客户端心跳需短于它 |

### 2.2 新增 systemd 服务（首次部署的初版，当前版本见 §9.1）

路径：`/etc/systemd/system/rustdev-server.service`

```ini
[Unit]
Description=RustDev relay server
After=network.target

[Service]
User=<运行用户>
WorkingDirectory=<HOME>/rustdev
ExecStart=<HOME>/rustdev/rd-server --bind 127.0.0.1:18443 --key <HOME>/rustdev/server.key
Environment=RUST_LOG=info
Restart=on-failure
RestartSec=3
# 保护同机业务：限制资源与权限
MemoryMax=64M
CPUQuota=20%
TasksMax=256
LimitNOFILE=4096
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=<HOME>/rustdev
PrivateTmp=true

[Install]
WantedBy=multi-user.target
```

### 2.3 明确不碰

| 对象 | 说明 |
|---|---|
| 宝塔主配置文件 `<站点域名>.conf` | 只新增扩展文件，不改它 |
| 现有业务的容器、数据库与缓存 | 不动 |
| ufw、Fail2Ban、云安全组 | 不动 |
| 其他站点 | 不动 |

## 3. 前置闸门（全部满足才执行 §4）

rd-server 一旦经域名暴露，就是公网上的未认证入口，必须先完成这些加固：

| # | 项 | 验收 |
|---|---|---|
| G1 | 路由授权：只转发被授权的 (app, host)（首次部署时的实现是配对校验；2026-12-07 旧配对方式移除后改为“只转发同一账号下的设备”，见 [设计与协议](Design) §4.6） | ✅ 当时的测试与变异检查已随旧实现删除；现行测试见 `hardening.rs`、`accounts.rs` |
| G2 | 按 IP 限流与并发上限，IP 取自环回连接上的 `X-Real-IP` | ✅ 429、按代理头区分客户端、并发上限；`client_ip` 单元测试证明非环回连接伪造该头无效 |
| G3 | 认证握手并发上限与超时 | ✅ 名额 2 时 4 条只连不握手的连接，多出的 2 条被立即关闭 |
| G4 | 心跳与空闲超时 | ✅ 每 0.4 秒 Ping 的连接保持存活，静默连接被关闭；客户端自动心跳 25 秒一次 |
| G5 | 单设备连接数上限、单帧上限 | ✅ 路由上限 2 时第 3 个被拒；单帧上限由 WebSocket 消息大小限制 |
| G6 | 二进制为 release 构建并记录 SHA-256 | ✅ 本机与远端 SHA-256 一致：`a015714667756f946b9c1b90f2daec1c6ed798f35c5ac6ae34d55a05be7b7da1` |

## 4. 执行步骤

| # | 步骤 | 命令要点 | 验证 |
|---|---|---|---|
| 1 | 上传新二进制并校验 | `scp` 后 `sha256sum` 与本机比对 | 一致 |
| 2 | 写 systemd 单元并启动 | `systemctl daemon-reload && systemctl enable --now rustdev-server` | `ss -tln` 仅见 `127.0.0.1:18443`；`systemctl status` 正常 |
| 3 | 写 nginx 扩展文件 | 先 `nginx -t` | 输出 `syntax is ok` |
| 4 | 平滑重载 | `nginx -s reload` | 重载后现有业务站点的首页与接口仍正常（对比重载前后的 HTTP 状态码） |
| 5 | 公网验证 | 本机 `rd-cli` 以 `wss://<域名>/rustdev/ws` 连接并钉扎 server 公钥 | 端到端回显成功；证书链与内置根证书通过 |
| 6 | 观察 | 查看 `journalctl -u rustdev-server`、nginx error 日志、现有业务的响应 | 无异常、无错误激增 |

## 5. 回滚

| 步骤 | 命令要点 |
|---|---|
| 摘除入口 | 删除 `rustdev.conf`，`nginx -t && nginx -s reload` |
| 停服务 | `systemctl disable --now rustdev-server`，删除单元并 `daemon-reload` |
| 清理文件 | 删除 `~/rustdev/` |

任一步骤验证失败，立即执行"摘除入口"，该操作只影响 `/rustdev/ws` 一个路径。

## 6. 风险

| 风险 | 概率与影响 | 对策 |
|---|---|---|
| nginx 重载影响现有业务 | 低。平滑重载，语法先用 `nginx -t` 校验，无效配置不会生效 | 重载前后对比业务状态码；回滚只需删文件 |
| 长连接使旧 worker 延迟退出 | 低，仅占内存 | 观察即可 |
| 宝塔面板后续重写主配置 | 未实测；扩展目录不应被触及 | 部署后在面板里做一次无关操作再检查文件仍在 |
| rd-server 被公网扫描、刷握手 | 中 | §3 闸门 G2、G3；systemd 的 CPU 与内存上限兜底，不会拖垮同机业务 |
| 通过 nginx 日志暴露设备 IP | 低 | 日志只在服务器本地，路径固定 |
| 与同机其他服务的端口冲突 | 无 | 本方案只用环回地址的 18443 与 18444 |

## 7. 待用户确认

| # | 问题 | 默认 |
|---|---|---|
| 1 | 批准 §2 的两项改动 | 已批准（2026-12-06） |
| 2 | 路径 `/rustdev/ws` 可接受吗 | 可接受 |
| 3 | 执行时机 | 闸门通过后由我执行；用户已授权，无需再确认 |

## 8. 部署结果（2026-12-06）

### 8.1 做了什么

| 项 | 内容 |
|---|---|
| 二进制 | `~/rustdev/rd-server`，x86_64 静态链接，3.9MB，上传后校验 SHA-256 一致 |
| systemd | `/etc/systemd/system/rustdev-server.service`，`enable --now`；监听 `127.0.0.1:18443`；`MemoryMax=64M`、`CPUQuota=20%`、`TasksMax=256`、`ProtectSystem=strict`、`NoNewPrivileges` |
| nginx | 新增 `/www/server/panel/vhost/nginx/extension/<站点域名>/rustdev.conf`，只含 `location = /rustdev/ws`；`nginx -t` 通过后平滑重载 |
| 没碰的 | 宝塔主配置文件、现有业务的容器与数据库、ufw、云安全组、其他站点 |

### 8.2 改动前后对比

| 检查项 | 改动前 | 改动后 |
|---|---|---|
| 基线地址（首页、一个不存在的路径、一个现有业务的接口）状态码 | 200、200、200 | 200、200、200 |
| nginx 主进程 PID | 3118585 | 3118585（未重启，仅平滑重载） |
| 现有业务容器 | healthy | healthy |
| 监听端口数 | 18 | 19（多出的就是 `127.0.0.1:18443`） |
| nginx 错误日志中的 rustdev 条目 | — | 0 |
| 系统负载（1 分钟） | — | 0.11；可用内存约 2.5GB |

执行脚本内置自动回滚：重载后只要现有站点状态码与基线不一致，立即删除 `rustdev.conf` 并再次重载。本次未触发。

### 8.3 入口验证

| 检查 | 结果 |
|---|---|
| 普通 GET `/rustdev/ws` | 400，由 rd-server 返回（不是业务应用的 200） |
| HTTP/1.1 WebSocket 升级 | `101 Switching Protocols` |
| 精确匹配范围 | `/rustdev/other` 仍由业务应用返回 200 |
| HTTP/2 下的升级请求 | 400：WebSocket 升级只存在于 HTTP/1.1。客户端的 TLS 配置未协商 h2，因此不受影响 |

### 8.4 公网端到端（Mac 上的 host 与 `rd-cli`，经 `wss://<域名>/rustdev/ws`）

| 步骤 | 结果 |
|---|---|
| host 经 wss 连上，TLS 证书链用内置根证书校验 | ✅ |
| `rd-cli pair`：凭令牌配对 | ✅ |
| `rd-cli smoke`：新建会话、执行命令、收到结果 | ✅ 连接 231ms，整个往返 514ms |
| 陌生设备直接连接 | 被拒绝：`not paired` |
| 复用已用过的令牌 | 被拒绝：`not paired` |
| 错误的 server 公钥钉扎 | 被拒绝 |
| 设备文件落盘 | 权限 0600，含设备名 |

### 8.5 日常运维

| 操作 | 命令 |
|---|---|
| 查看状态与日志 | `ssh <ssh 别名> systemctl status rustdev-server`；`journalctl -u rustdev-server -f` |
| 升级二进制 | 上传为 `rd-server.new`，校验 SHA-256，`mv` 覆盖，`sudo systemctl restart rustdev-server`（重启期间各设备自动重连） |
| 回滚（摘除入口） | `sudo rm /www/server/panel/vhost/nginx/extension/<站点域名>/rustdev.conf && sudo /www/server/nginx/sbin/nginx -t && sudo /www/server/nginx/sbin/nginx -s reload` |
| 彻底移除 | `sudo systemctl disable --now rustdev-server && sudo rm /etc/systemd/system/rustdev-server.service && sudo systemctl daemon-reload && rm -rf ~/rustdev` |
| server 公钥（用于钉扎） | 服务器上 `sed -n 2p ~/rustdev/server.key`（密钥文件第二行，`server.key` 不变则不变）；本机构建 App 与宿主机界面用的值放在 `server.yaml` 的 `server.pin` 里 |

### 8.6 未覆盖（2026-12-06 当时；之后已覆盖，见 §9 与 [运营维度验收](Acceptance)）

| 项 | 说明 |
|---|---|
| 平板经 Wi-Fi/4G 走公网 | 本轮验证用的是 Mac 上的 `rd-cli`；平板侧尚未做配对界面 |
| 长时间运行 | 仅数分钟 |
| Android 上的 TLS 根证书校验 | 内置根证书已在 macOS 上验证，Android 上未验证 |
| 并发与压力 | 未做 |


## 9. 账号版部署（2026-12-07）

脚本：`./scripts/deploy-server.sh`（先用 `scripts/build-server-vps.sh` 在 Docker 里构建 x86_64 产物）。SSH 别名、远程用户、域名、发信域名与密钥都从 `server.yaml` 读取，不用再在命令行传 `MAIL_DOMAIN`。脚本记录基线、校验上传、备份上一版、重启，状态码变化或服务起不来就自动回滚。

`server.yaml` 在仓库根，**不进 git**，是 YAML 的一个小子集（顶层分组，分组下两个空格缩进的 `key: 值`，一行的列表 `[a, b]`），解析器是 `scripts/lib/cfg.sh`；模板是进 git 的 `server.yaml.example`。`./scripts/check-config.sh` 检查语法、权限与各用途的键是否填全，只显示有没有值，从不显示值。

| 键 | 用途 | 谁读 |
|---|---|---|
| `server.name`、`server.ip` | 服务器的备注名与公网 IP，仅作记录 | — |
| `server.ssh_alias` | `~/.ssh/config` 里的 SSH 别名，也可用环境变量 `DEPLOY_HOST` 覆盖 | `deploy-server.sh` |
| `server.user` | 远程登录用户。未设 `service_user` 时它也是服务的运行用户，远端目录是其 `$HOME` 下的 `rustdev/` | `deploy-server.sh` |
| `server.service_user` | 可选：服务的专用运行用户（无登录 shell，不得为 root）。用 root 登录时必填；脚本自动创建 | `deploy-server.sh` |
| `server.service_dir` | 可选：服务目录，默认 `$HOME/rustdev`；生产机用 `/opt/rustdev` | `deploy-server.sh` |
| `server.registration` | 可选：首次启动的注册策略 `allowlist`\|`open`\|`closed`；之后以运营后台保存的为准 | `deploy-server.sh` |
| `server.admin_allow_ips` | 可选：运营后台公网入口只放行这些 IP（空 = 不限） | `deploy-admin-nginx.sh` |
| `server.domain` | 站点域名：部署前后的状态码基线、App 与宿主机界面的服务器地址（`wss://<domain>/rustdev/ws`） | `deploy-server.sh`、`package-macos-app.sh` |
| `server.pin` | server 公钥（64 位十六进制），写进 App 与宿主机界面用于钉扎 | `package-macos-app.sh` |
| `server.baseline_paths` | 基线检查的路径，缺省为 `/` 与 `/nonexistent-path-xyz`；建议再加一个现有业务的接口 | `deploy-server.sh` |
| `resend.api_key` | Resend 的 API 密钥，只经 ssh 标准输入写进服务器的 `secrets.env` | `deploy-server.sh` |
| `resend.mail_domain` | 已在 Resend 验证的发信域名（环境变量 `MAIL_DOMAIN` 可覆盖） | `deploy-server.sh` |
| `tencent.*` | **已不需要**：手机号与短信 2026-12-20 下线。旧的 `server.yaml` 里留着也无害，脚本不再读取 | — |

`./scripts/deploy-server.sh --print-unit` 只打印将要安装的 systemd 单元，不部署；可以和服务器上现行的单元对比（2026-12-07 对比结果逐字一致）。

### 9.1 做了什么

| 项 | 内容 |
|---|---|
| 二进制 | `~/rustdev/rd-server`（glibc 动态链接，12MB，含 TLS 客户端）；每次部署把上一版存为 `rd-server.prev.<时间戳>` 与 `rustdev-server.service.prev.<时间戳>`，保留 3 份。**账号版之前的那份静态二进制在第二次部署时已被覆盖，无法再回到“没有账号功能”的版本**，需要的话从源码重新构建 |
| 单元 | `MemoryMax` 64M→128M（多了 TLS 与账号库）；其余限制不变；`EnvironmentFile=~/rustdev/secrets.env`（0600，含 `RESEND_API_KEY`、`RESEND_FROM`） |
| 参数 | `--accounts ~/rustdev/accounts --registration allowlist --allow-contact delivered@resend.dev --country-codes 86,1 --email resend --admin-bind 127.0.0.1:18444`（2026-12-07 起另加 `--admin-allow-host <域名>`，见 §9.6）；**没有 `--sms`**：腾讯云短信缺模板 ID，手机号登录返回“该登录方式暂未开放” |
| 数据 | `~/rustdev/accounts/`（0700）：`accounts.redb`、`pepper`（0600）、`admin.token`（0600）。**整目录需要备份** |
| nginx | 没动：仍是原来的 `/rustdev/ws`；运营后台只监听 `127.0.0.1:18444`，不经 nginx |
| 注册策略 | 起始为“仅名单”，名单里只有 Resend 的测试收件地址 `delivered@resend.dev`。运营后台“设置”里保存过之后，以保存的为准，启动参数只在首次生效。2026-12-07 起名单里另有运营者自己的一个测试邮箱（通过后台设置热更新加入，没有重启），其他人仍不能注册；邮箱不写入文档 |

### 9.2 改动前后对比

| 检查项 | 改动前 | 改动后 |
|---|---|---|
| 基线地址（首页、一个不存在的路径、一个现有业务的接口）状态码 | 200、200、200 | 200、200、200 |
| 监听端口 | `127.0.0.1:18443` | 另多 `127.0.0.1:18444`（运营后台，仅环回） |
| server 公钥 | 与部署前一致 | 不变，已有客户端的钉扎继续有效 |
| 服务内存 | — | 约 2MB |

### 9.3 验证

| 检查 | 结果 |
|---|---|
| 公网 `wss` + 钉扎，邮箱验证码请求 | `CodeSent`，服务器经 Resend 发出（用 Resend 的测试收件地址，没有发给真人） |
| 名单外邮箱请求 | 应答与成功一致，审计里记为“skipped: registration not allowed”，没有发送 |
| 手机号请求 | “该登录方式暂未开放” |
| 运营后台 | 经 SSH 隧道访问；无令牌 401；概览与审计内容与上面的请求一致 |

### 9.4 运维补充

| 事项 | 命令 |
|---|---|
| 取后台令牌 | `ssh <服务器> 'cat ~/rustdev/accounts/admin.token'`（**必须加引号**，否则 `~` 会被本机的 shell 先展开成本机的家目录）；不想让令牌留在终端里可以接 `\| pbcopy`（macOS）直接放进剪贴板 |
| 开隧道 | `ssh -N -L 18444:127.0.0.1:18444 <服务器>`，浏览器开 `http://127.0.0.1:18444/` |
| 回滚到上一版 | 部署脚本失败时自动执行；手工：把最新的 `rd-server.prev.*` 复制成 `rd-server`、最新的 `rustdev-server.service.prev.*` 装回 `/etc/systemd/system/`，`daemon-reload` 后重启 |
| 把邮箱加进注册名单 | 运营后台“设置”页改名单并保存，立即生效，无需重启。命令行等价做法：在服务器上用 `admin.token` 作为 Bearer，`GET /api/settings` 取当前设置，把邮箱追加进 `allowlist` 后 `PUT /api/settings`（接口只在 `127.0.0.1:18444`，路径带 `/api` 前缀） |

### 9.5 数字设备码版本（2026-12-07，第二次部署）

| 项 | 内容 |
|---|---|
| 变更 | 宿主机设备码改为 8 位纯数字，认领失败增加按 IP 的限制（[账号体系](Accounts) §5.3）；单元文件与启动参数不变 |
| 构建 | `scripts/build-server-vps.sh`（Docker amd64，约 3 分钟）；SHA-256 `cf3b4ce86b7fb51f95913e8c117e17329f472a4c271aafa163edf1df5cfe8e73` |
| 部署 | `deploy-server.sh`；发信域名从服务器现有的 `secrets.env` 里读取，没有打印 |
| 前后对比 | 三个基线地址 200 200 200 → 200 200 200；监听端口仍是 `127.0.0.1:18443`、`18444`；server 公钥不变 |
| 验证 | 用全新身份的宿主机连线上 server，设备码为 `1499 2831`（纯数字、分组显示）；原宿主机在服务重启后自动重连，仍在账号内 |
| 回滚 | 上一版保存在 `~/rustdev/rd-server.prev.<时间戳>`（保留 3 份），脚本失败时自动回滚 |

### 9.6 运营后台公网入口（2026-12-07）

| 项 | 内容 |
|---|---|
| 入口 | `https://<域名>/rustdev-admin/`；nginx 扩展文件 `rustdev-admin.conf`（与首次部署的 `rustdev.conf` 同一个目录），转发到服务器的 `127.0.0.1:18444`，后台本身仍只监听环回 |
| 脚本 | `scripts/deploy-admin-nginx.sh` 开放，`--remove` 关闭；基线对比、`nginx -t` 通过才平滑重载、验证页面 200 与无令牌接口 401，不通过自动撤销 |
| 服务端改动 | 单元加了 `--admin-allow-host <域名>`；后台按来源 IP 做令牌失败限流（8 次锁 15 分钟）；前端改用相对路径 |
| 验证（公网） | 页面 200、无斜杠 301 跳转、`app.js` 200、无令牌接口 401、正确令牌访问概览与指标 200；原有业务基线 200 不变；旧的 `/rustdev/ws` 入口仍是 400（普通 GET） |
| 没有做 | 没有在公网上演练“连续 8 次错误令牌被锁定”：那会锁住运营者自己的出口 IP 15 分钟，这条行为由集成测试覆盖（`repeated_bad_tokens_lock_out_that_source_only`） |
| 未启用 | `server.admin_allow_ips`（令牌之外的 IP 白名单）为空，所以现在任何 IP 都能到达登录页，只靠令牌与失败限流。有固定出口 IP 建议填上，见 [运营后台与运维](Operations) §4.1 |
| 回滚 | `./scripts/deploy-admin-nginx.sh --remove`，之后只能用 SSH 隧道 |

脚本第一次对线上运行时因为权限问题静默退出（`/www/server/panel` 对普通用户不可读，需要 `sudo` 才能找到并写入扩展目录），nginx 没有被改动；修复后先用假的 ssh 与 curl 演练，再对线上执行。

### 9.7 移除旧配对方式后的部署（2026-12-07，第三次部署）

| 项 | 内容 |
|---|---|
| 变更 | 协议升到版本 3；服务器不再有 `Allow`、`PairWindow`，路由只认同一账号（[账号体系](Accounts) §8）；单元新增 `--admin-allow-host` |
| 构建 | `scripts/build-server-vps.sh`；SHA-256 `0cdffb67970b8e2c3eb8927a7ac2e619a9a1dc361cf6ed74104271a859efff1c` |
| 前后对比 | 三个基线地址 200 200 200 → 200 200 200；监听端口仍是 `127.0.0.1:18443`、`18444`；server 公钥不变 |
| 宿主机 | 旧版宿主机（协议版本 2）会在重连时发已被移除的 `Allow` 帧，新版服务器会拒绝，所以部署后立即换成新版宿主机（仍在原账号内，无需重新加入） |
| 兼容性 | 协议版本 2 的 App 连新宿主机会得到 `expected Hello with version 3`，需要同时升级 App；旧宿主机不能再连新服务器 |
| 回滚 | 上一版保存在 `~/rustdev/rd-server.prev.<时间戳>`；回滚到旧版后，只有协议版本 2 的宿主机与 App 能互通 |


## 10. 生产服务器 b517.com（2026-12-21）

`server.yaml` 已指向这台服务器；之前的服务器（`~/rustdev`、`--registration allowlist`）没有改动，它上面的账号与设备**不会迁移**，旧服务器公钥钉扎的 App 与宿主机连不上新服务器，需要用新的 `server.pin` 重新打包。

### 10.1 布局

| 项 | 内容 |
|---|---|
| 机器 | Ubuntu 24.04 x86_64，宝塔 nginx 占 80/443，同机还有 6 个其他站点、Docker、Postgres；本次只新增文件，没有改动它们 |
| 登录 | `ssh b517-root`（`~/.ssh/config` 里的别名：root、`~/.ssh/id_rsa`、仅证书） |
| 服务 | `rustdev-server`，用户 `rustdev`（无登录 shell），目录 `/opt/rustdev`，只监听 `127.0.0.1:18443`（中继）与 `:18444`（运营后台） |
| 文件权限 | `rd-server` 为 root 所有；`secrets.env` 600 root（由 systemd 读入，服务用户读不到文件本身）；`server.key`、`accounts/` 归 `rustdev`，600 与 700 |
| 注册策略 | `open`（`server.yaml` 的 `server.registration`）。邮件每日上限默认 100，到上限后**所有人**都收不到验证码；运营后台“设置”里可即时改策略与上限，无需重启 |
| server 公钥 | `server.pin` 已写入 `server.yaml`，与服务启动日志一致 |

### 10.2 nginx 入口（全部是 `extension/b517.com/` 下的独立文件，删除即回滚）

| 文件 | 路径 | 说明 |
|---|---|---|
| `rustdev.conf` | `wss://b517.com/rustdev/ws` → `127.0.0.1:18443` | `scripts/deploy-relay-nginx.sh` |
| `rustdev-admin.conf` | `https://b517.com/rustdev-admin/` → `127.0.0.1:18444` | `scripts/deploy-admin-nginx.sh`；只靠 256 位令牌与按 IP 失败锁定，建议在 `server.yaml` 填 `admin_allow_ips` 后重跑脚本 |
| `tools.conf` | `https://b517.com/tools/` → 旧站 | `scripts/deploy-site.sh --takeover` 生成；同时屏蔽 `/tools/.git` 与 `/tools/CLAUDE.md` |

### 10.3 推广站

| 项 | 内容 |
|---|---|
| 源码 | 仓库 `website/`（静态 HTML/CSS，中文与 `en/`，无外部脚本与字体）；发布：`./scripts/deploy-site.sh` |
| 首页替换 | 原首页「B517 - AI开发工具收藏」已移到 `/tools/`（目录 `/www/wwwroot/b517.com-tools/`，其 GitHub 仓库 `imleoo/b517.com` 不受影响）；替换前整站备份在服务器 `/root/backups/b517.com-site-<时间戳>.tar.gz` |
| 宝塔面板 | 站点配置 `html_b517.com.conf` 未改，网站根仍是 `/www/wwwroot/b517.com`；面板里的“网站目录”不要改，否则推广站不生效 |
| 截图 | `website/assets/img/`，全部是演示数据：运营后台（浏览器）、终端界面（伪终端）、桌面界面（Docker 里 Linux 构建 + Xvfb 虚拟显示）是真实运行画面；手机端是 App 页面渲染图（`apps/rd_app/tool/render_screenshots_test.dart`），站内已注明非真机。Mac 锁屏时无法截屏，桌面界面因此走容器 |

### 10.4 日常操作

| 操作 | 命令 |
|---|---|
| 升级服务 | `./scripts/build-server-vps.sh && ./scripts/deploy-server.sh`（首次与升级同一条；失败自动回滚，首次部署失败则停服务） |
| 取后台令牌 | `ssh b517-root 'cat /opt/rustdev/accounts/admin.token'`（只在自己终端看，不要贴到别处） |
| 看日志 | `ssh b517-root 'journalctl -u rustdev-server -f'` |
| 更新网站 | 改 `website/` 后 `./scripts/deploy-site.sh` |
| 回滚首页替换 | `ssh b517-root 'tar xzf /root/backups/b517.com-site-*.tar.gz -C /www/wwwroot && rm -f /www/server/panel/vhost/nginx/extension/b517.com/tools.conf && /www/server/nginx/sbin/nginx -s reload'` |
| 关闭入口 | `./scripts/deploy-admin-nginx.sh --remove`、`./scripts/deploy-relay-nginx.sh --remove` |

### 10.5 已知风险

| 风险 | 说明 | 建议 |
|---|---|---|
| 账号库只有本机备份 | 服务每日备份到 `/opt/rustdev/accounts/backups/`，同一块盘；盘坏则全丢。`pepper` 丢失则所有人无法登录 | 定期把 `accounts/` 整目录拉到另一台机器 |
| 开放注册无图形验证码 | 攻击者可以用满每日邮件上限，让真实用户收不到码 | 观察运营后台“概览”的邮件用量；被刷时改成“仅名单” |
| 运营后台在公网 | 只靠令牌与失败锁定 | 填 `admin_allow_ips` |
| 后台页面刷新后会退出登录 | `app.js` 的启动逻辑用输入框的值覆盖了已保存的令牌 | 需要修前端（本次未改） |
| 同机有其他业务 | 服务限制 `MemoryMax=128M`、`CPUQuota=20%` | 升级前后用脚本的基线对比 |
