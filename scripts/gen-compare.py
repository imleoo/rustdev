#!/usr/bin/env python3
"""生成“与其他手机端对比”：写进 README.md（英文）、README.zh-CN.md、website/index.html（英文）、website/zh/index.html 里 compare 标记之间的内容。

数据只在本文件里写一份。每个格子只写能从一手文档查到的事实，查不到的写“—”。核对日期见 ASOF。
用法：scripts/gen-compare.sh
"""
import html, sys

root = sys.argv[1]
ASOF = '2026-12-21'

COLS = ['RustDev', 'Orca', 'Claude（官方 Remote Control）', 'Codex（官方，ChatGPT 手机端）']
COLS_EN = ['RustDev', 'Orca', 'Claude (official Remote Control)', 'Codex (official, ChatGPT app)']

# (行名中文, 行名英文, [四列中文], [四列英文])
ROWS = [
 ('定位', 'What it is',
  ['手机接管电脑上正在跑的 CLI AI 会话，中继可自建', '开源 Agent IDE：并行 worktree 里跑多个 agent，手机是配套应用', 'Claude app / claude.ai/code 接管本机的 Claude Code 会话', 'ChatGPT 手机端连接 Mac / Windows 主机上的 Codex'],
  ['Take over CLI AI sessions running on your computer from a phone; self-hostable relay', 'Open-source agent IDE running many agents in parallel worktrees; the phone is a companion app', 'Claude app / claude.ai/code attaches to a Claude Code session on your machine', 'ChatGPT mobile app connects to Codex on a Mac / Windows host']),
 ('支持的 AI 工具', 'AI tools',
  ['claude、codex、codebuddy、agy，以及 shell', 'Claude Code、Codex 及其他 CLI agent', '仅 Claude Code', 'Codex'],
  ['claude, codex, codebuddy, agy, plus a shell', 'Claude Code, Codex and other CLI agents', 'Claude Code only', 'Codex']),
 ('并行多 agent、worktree', 'Parallel agents, worktrees',
  ['无。可以手动开多个会话，但没有编排和 worktree 管理', '有：并行跑多个 agent，每个在独立的 git worktree 里', '—', '—'],
  ['No. You can open several sessions by hand, but there is no orchestration or worktree management', 'Yes: many agents in parallel, each in its own git worktree', '—', '—']),
 ('机器人（在 Slack、Linear、GitHub 里派活）', 'Bots (assign work from Slack, Linear, GitHub)',
  ['无', '有', '—', '—'],
  ['No', 'Yes', '—', '—']),
 ('接管已在运行的会话', 'Taking over a running session',
  ['以后经宿主机启动的会话，本机与手机可随时来回切；已在别的终端里跑的 claude 等可发现并接管（结束原进程、用 resume 续上对话）。手机 App 与宿主机桌面端都能操作；agy 只能列出、不能接管；接管流程真机未验收', '—', '接续本机已开启 Remote Control 的 Claude Code 会话', '启动或继续主机上的工作'],
  ['Sessions started through the host can move between the computer and the phone at any time; a claude already running in another terminal can be discovered and taken over (original process ended, conversation resumed). Works from the phone app and the host desktop; agy can be listed but not taken over; not yet verified on real devices', '—', 'Continue a local Claude Code session that has Remote Control on', 'Start or continue work on the host']),
 ('手机端呈现形式', 'What the phone shows',
  ['原始终端', '聊天界面', '对话界面', '对话界面'],
  ['Raw terminal', 'Chat view', 'Conversation view', 'Conversation view']),
 ('手机端能做什么', 'What you can do on the phone',
  ['终端输入输出；浏览项目文件；看 Git 改动与 diff；点终端里的路径跳到源码行；编辑 Markdown（带冲突处理，真机未验证）', '收到提醒、聊天回复、查看进度', '发消息、查看会话与子任务进展', '启动或继续任务、查看进度'],
  ['Terminal input and output; browse project files; view Git changes and diffs; jump from a terminal path to the source line; edit Markdown with conflict handling (not verified on a real device)', 'Get pinged, reply in chat, follow progress', 'Send messages, follow the session and subagent progress', 'Start or continue tasks, follow progress']),
 ('手机平台', 'Phone platforms',
  ['Android（直接分发的 APK，不在应用商店）', 'iOS、Android（App Store、Google Play、APK）', 'iOS、Android（Claude app）', 'iOS、Android（ChatGPT app）'],
  ['Android (APK, not in a store)', 'iOS, Android (App Store, Google Play, APK)', 'iOS, Android (Claude app)', 'iOS, Android (ChatGPT app)']),
 ('电脑端', 'Computer side',
  ['macOS、Windows、Linux', 'macOS、Windows、Linux', '运行 Claude Code 的机器，需保持运行', '运行 ChatGPT 桌面应用的 macOS 或 Windows'],
  ['macOS, Windows, Linux', 'macOS, Windows, Linux', 'The machine running Claude Code, kept running', 'macOS or Windows running the ChatGPT desktop app']),
 ('手机端要登录什么', 'Phone-side sign-in',
  ['你自己中继的邮箱账号，不登录任何 AI 厂商', '与桌面端配对', 'claude.ai 付费订阅账号', '与主机相同的 ChatGPT 账号和工作区'],
  ['An email account on your own relay; no AI vendor sign-in', 'Pair with the desktop app', 'A paid claude.ai subscription account', 'The same ChatGPT account and workspace as the host']),
 ('对 AI 工具登录方式的限制', 'Limits on how the AI tool signs in',
  ['无。电脑上的 CLI 用 API key、网关还是订阅，由 CLI 自己决定，RustDev 不介入', '—', '不支持 API key；用 Bedrock、Vertex、Foundry，或把 ANTHROPIC_BASE_URL 指向网关或代理时不可用', '账号和工作区须有 Codex 权限'],
  ['None. Whether the CLI uses an API key, a gateway or a subscription is up to the CLI; RustDev stays out of it', '—', 'API keys unsupported; unavailable with Bedrock, Vertex, Foundry, or when ANTHROPIC_BASE_URL points at a gateway or proxy', 'Account and workspace must have Codex access']),
 ('传输与数据', 'Transport and data',
  ['端到端加密（Noise），中继只转发密文', 'README 未说明加密方式', '经 Anthropic API 走 TLS；会话记录存放在 Anthropic 服务器', '官方页面未说明传输路径与加密方式'],
  ['End-to-end encrypted (Noise); the relay forwards ciphertext only', 'README does not describe encryption', 'TLS via the Anthropic API; the session transcript is stored on Anthropic servers', 'The official page does not describe the transport path or encryption']),
 ('能否自建服务器', 'Self-hosting',
  ['可以，自建中继', '可连接自己运行的 Remote Orca Server', '否', '否'],
  ['Yes, run your own relay', 'Can connect to a Remote Orca Server you run', 'No', 'No']),
 ('费用', 'Cost',
  ['免费；自建需要一台服务器', '免费开源（MIT）；AI 订阅自备', '需要 Claude 付费订阅（Pro、Max、Ultra、Team、Enterprise）', '需要有 Codex 权限的 ChatGPT 账号'],
  ['Free; self-hosting needs a server', 'Free and open source (MIT); bring your own AI subscription', 'Requires a paid Claude plan (Pro, Max, Ultra, Team, Enterprise)', 'Requires a ChatGPT account with Codex access']),
 ('手机端开源', 'Phone app open source',
  ['是（MIT OR Apache-2.0）', '是（MIT）', '否', '否'],
  ['Yes (MIT OR Apache-2.0)', 'Yes (MIT)', 'No', 'No']),
 ('推送通知', 'Push notifications',
  ['仅本地通知：App 与宿主机保持连接时提醒，没有服务端推送', '有（agent 需要你时提醒）', '有（任务完成、需要决策时推送）', '—'],
  ['Local notifications only, while the app stays connected; no server push', 'Yes (pings you when an agent needs you)', 'Yes (pushed when a task finishes or needs a decision)', '—']),
 ('成熟度', 'Maturity',
  ['0.4.0 预览版；真机验证不完整；没有 iOS', 'GitHub 约 20 万星标；手机端已上架商店', '官方功能', '官方功能；Remote 于 2026-06-25 正式可用'],
  ['0.4.0 preview; real-device verification incomplete; no iOS', 'About 200k GitHub stars; phone app is in the stores', 'Official feature', 'Official feature; Remote reached general availability on 2026-06-25']),
]

SRC = [
 ('Orca', 'https://github.com/stablyai/orca', 'https://orca.dev/'),
 ('Claude Remote Control', 'https://code.claude.com/docs/en/remote-control', None),
 ('Codex remote connections', 'https://developers.openai.com/codex/remote-connections', None),
]

CHOOSE_ZH = [
 '想要**并行跑多个 agent、worktree 管理、服务端推送、iOS**：选 Orca，它功能更全、更成熟。',
 '只用官方的 Claude 或 Codex，账号与网络都没问题：官方手机端最省事。',
 '想把**电脑上已经在跑的会话接到手机上**，并在手机上看 Git 改动和 diff：RustDev。',
 '想要**自建中继、端到端加密**，或电脑上的 CLI 用 **API key、网关、第三方模型**，又不想让手机端依赖厂商账号：RustDev。',
]
CHOOSE_EN = [
 'You want **parallel agents, worktree management, server push, iOS**: pick Orca; it is more complete and more mature.',
 'You only use official Claude or Codex and your account and network are fine: the official phone apps are the least effort.',
 'You want to **move a session that is already running on your computer to your phone** and see Git changes and diffs there: RustDev.',
 'You want a **self-hosted relay and end-to-end encryption**, or your CLI uses an **API key, a gateway or a non-vendor model**, and you do not want the phone to depend on a vendor account: RustDev.',
]
NOTE_ZH = f'信息来自各产品的公开文档，核对于 {ASOF}，之后可能变化；“—”表示没有在一手文档里查到。本表由 RustDev 作者编写，可能带有倾向，请以各产品官方文档为准，发现错误欢迎提 Issue。'
NOTE_EN = f'Based on each product’s public documentation, checked on {ASOF}; it may change. “—” means not found in first-party documentation. Written by the RustDev author and possibly biased; rely on each product’s own docs, and please open an issue if something is wrong.'

def md_bold(s):  # **x** -> <b>x</b>
    out, parts = '', s.split('**')
    for i, p in enumerate(parts):
        out += (f'<b>{html.escape(p)}</b>' if i % 2 else html.escape(p))
    return out

def build_html(zh):
    cols = COLS if zh else COLS_EN
    ths = ''.join(f'<th>{html.escape(c)}</th>' for c in cols)
    trs = []
    for r in ROWS:
        name = r[0] if zh else r[1]
        cells = r[2] if zh else r[3]
        tds = ''.join(f'<td data-label="{html.escape(c)}">{html.escape(v)}</td>' for c, v in zip(cols, cells))
        trs.append(f'<tr><th scope="row">{html.escape(name)}</th>{tds}</tr>')
    choose = ''.join(f'<li>{md_bold(x)}</li>' for x in (CHOOSE_ZH if zh else CHOOSE_EN))
    srcs = ' · '.join(f'<a href="{u}">{html.escape(n)}</a>' for n, u, _ in SRC)
    L = lambda a, b: a if zh else b
    return f'''<section id="compare" class="alt">
  <div class="wrap">
    <h2>{L('与其他手机端对比', 'How it compares')}</h2>
    <p class="sub">{L('Orca，以及 Claude、Codex 的官方手机端。哪个适合你取决于你要什么。', 'Orca, and the official Claude and Codex phone apps. Which fits depends on what you need.')}</p>
    <div class="dlwrap"><table class="cmp">
      <thead><tr><th></th>{ths}</tr></thead>
      <tbody>
        {chr(10).join('        ' + t for t in trs).strip()}
      </tbody>
    </table></div>
    <h3 class="group">{L('怎么选', 'Which to pick')}</h3>
    <ul class="pick">{choose}</ul>
    <p class="note">{html.escape(NOTE_ZH if zh else NOTE_EN)}</p>
    <p class="note">{L('来源', 'Sources')}：{srcs}</p>
  </div>
</section>'''

def build_md(zh):
    cols = COLS if zh else COLS_EN
    head = '| | ' + ' | '.join(cols) + ' |\n|---|' + '---|' * len(cols)
    rows = ['| **%s** | %s |' % (r[0 if zh else 1], ' | '.join(r[2 if zh else 3])) for r in ROWS]
    pick = '\n'.join('- ' + x for x in (CHOOSE_ZH if zh else CHOOSE_EN))
    L = lambda a, b: a if zh else b
    srcs = L('、', ', ').join(f'[{n}]({u})' for n, u, _ in SRC)
    return f'''## {L('与其他手机端对比', 'How it compares')}

{L('Orca，以及 Claude、Codex 的官方手机端。', 'Orca, and the official Claude and Codex phone apps.')}

{head}
{chr(10).join(rows)}

**{L('怎么选', 'Which to pick')}**

{pick}

> {L(NOTE_ZH + ' 来源：' + srcs + '。', NOTE_EN + ' Sources: ' + srcs + '.')}'''

def put(path, block):
    s = open(path, encoding='utf-8').read()
    a, b = '<!-- compare:start -->', '<!-- compare:end -->'
    if s.count(a) != 1 or s.count(b) != 1:
        sys.exit(f'{path} 里没有恰好一对 compare 标记')
    i, j = s.index(a) + len(a), s.index(b)
    open(path, 'w', encoding='utf-8').write(s[:i] + '\n' + block + '\n' + s[j:])
    print('已更新', path)

put(root + '/README.md', build_md(False))
put(root + '/README.zh-CN.md', build_md(True))
put(root + '/website/zh/index.html', build_html(True))
put(root + '/website/index.html', build_html(False))
