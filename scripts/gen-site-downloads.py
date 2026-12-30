#!/usr/bin/env python3
"""用已发布的 GitHub Release 生成网站“下载”区块，写进 website/index.html 与 website/zh/index.html。

区块位于页面里的 <!-- downloads:start --> 与 <!-- downloads:end --> 之间，整段替换，可重复运行。
文件名、大小、SHA-256 全部取自 Release 本身（SHA256SUMS 附件），不手抄。
用法：scripts/gen-site-downloads.sh v0.1.0
"""
import json, re, subprocess, sys, html

tag = sys.argv[1]
root = sys.argv[2]
REPO = 'imleoo/rustdev'
# 文件名里的版本号从 tag 推导（v0.1.1 → 0.1.1），不再写死：换版本时只改命令行参数
ver = tag.lstrip('v')

rel = json.loads(subprocess.check_output(
    ['gh', 'release', 'view', tag, '--repo', REPO, '--json', 'tagName,assets,url,isPrerelease,isDraft']))
if rel['isDraft']:
    sys.exit(f'{tag} 还是草稿，先发布再生成网站（草稿的下载链接外人打不开）')
assets = {a['name']: a for a in rel['assets']}
sums_raw = subprocess.check_output(['gh', 'release', 'download', tag, '--repo', REPO, '-p', 'SHA256SUMS', '-O', '-']).decode()
sums = {}
for line in sums_raw.splitlines():
    m = re.match(r'^([0-9a-f]{64})\s+\*?(.+?)\s*$', line)
    if m:
        sums[m.group(2)] = m.group(1)

# (文件名, 平台中文, 平台英文, 说明中文, 说明英文)。文件名里的版本号用 {ver} 占位，按 tag 填充。
ROWS = [
    ('RustDev-Android-{ver}.apk', 'Android 手机', 'Android phone',
     '仅 arm64 真机。允许“安装未知来源应用”后安装；<b>不是 Google Play 版本</b>',
     'arm64 devices only. Allow “install unknown apps”. <b>Not a Google Play build</b>'),
    ('RustDev-Host-macos-arm64.zip', 'macOS（Apple 芯片）', 'macOS (Apple silicon)',
     '解压得到 RustDev Host.app。仅 ad-hoc 签名、未公证：首次<b>右键 → 打开</b>',
     'Unzip to RustDev Host.app. Ad-hoc signed, not notarized: first launch via <b>right-click → Open</b>'),
    ('RustDev-Host-setup.exe', 'Windows 10/11 x64（安装向导）', 'Windows 10/11 x64 (installer)',
     '未做 Authenticode 签名，SmartScreen 会提示“未知发布者”，选“更多信息 → 仍要运行”',
     'Not Authenticode-signed; SmartScreen warns “unknown publisher”: More info → Run anyway'),
    ('rd-host-windows-x86_64.zip', 'Windows x64（免安装 zip）', 'Windows x64 (portable zip)',
     '同上，解压即用', 'Same warning; unzip and run'),
    ('rustdev-host_{ver}-1_amd64.deb', 'Linux x86_64（deb）', 'Linux x86_64 (deb)',
     '<b>Ubuntu 24.04 及以上</b>（libc6 ≥ 2.39）：<code>sudo apt install ./文件名</code>',
     '<b>Ubuntu 24.04 or newer</b> (libc6 ≥ 2.39): <code>sudo apt install ./file</code>'),
    ('RustDev-Host-linux-x86_64.tar.gz', 'Linux x86_64（tar.gz）', 'Linux x86_64 (tar.gz)',
     '含 rd-host、rd-host-ui、rd-host-tui、rd-cli', 'Contains rd-host, rd-host-ui, rd-host-tui, rd-cli'),
    ('rustdev-host_{ver}-1_arm64.deb', 'Linux arm64（deb）', 'Linux arm64 (deb)',
     '<b>Ubuntu 24.04 及以上</b>，含 RK3588：<code>sudo apt install ./文件名</code>',
     '<b>Ubuntu 24.04 or newer</b>, RK3588 included: <code>sudo apt install ./file</code>'),
    ('RustDev-Host-linux-aarch64.tar.gz', 'Linux arm64（tar.gz）', 'Linux arm64 (tar.gz)',
     '含 rd-host、rd-host-ui、rd-host-tui、rd-cli', 'Contains rd-host, rd-host-ui, rd-host-tui, rd-cli'),
]

rows = [(name.format(ver=ver), pz, pe, nz, ne) for name, pz, pe, nz, ne in ROWS]
missing = [r[0] for r in rows if r[0] not in assets]
if missing:
    sys.exit('Release 里缺这些附件：' + ', '.join(missing))
nosum = [r[0] for r in rows if r[0] not in sums]
if nosum:
    sys.exit('SHA256SUMS 里缺这些文件的哈希：' + ', '.join(nosum))

def mb(n):
    return f'{n/1024/1024:.1f} MB'

def build(lang):
    zh = lang == 'zh'
    L = lambda a, b: a if zh else b
    trs = []
    for name, pz, pe, nz, ne in rows:
        a = assets[name]
        url = f"https://github.com/{REPO}/releases/download/{tag}/{name}"
        h = sums[name]
        trs.append(
            f'<tr><td>{L(pz, pe)}</td>'
            f'<td><a href="{url}">{html.escape(name)}</a><br><span class="note">{mb(a["size"])} · {L(nz, ne)}</span></td>'
            f'<td class="sum">{h}<br><button data-copy="{h}" data-done="{L("已复制", "Copied")}">{L("复制", "Copy")}</button></td></tr>')
    th = (L('平台', 'Platform'), L('文件', 'File'), 'SHA-256')
    pre = L('预览版', 'preview')
    return f'''<section id="download">
  <div class="wrap">
    <h2>{L('下载', 'Download')} {tag}</h2>
    <p class="sub">{L(f'{pre}，GitHub Release 托管；也可以在 <a href="{rel["url"]}">Release 页面</a>查看更新说明。',
                      f'{pre} on GitHub Releases. See the <a href="{rel["url"]}">release page</a> for notes.')}</p>
    <div class="warn">{L('这些安装包<b>没有经过完整的真机验收，也没有代码签名或公证</b>，系统会弹出安全警告，请只从本页或 GitHub Release 下载，并核对下方 SHA-256。',
                          'These packages are <b>not fully verified on real devices and are not code-signed or notarized</b>, so your OS will warn you. Download only from this page or GitHub Releases and compare the SHA-256 below.')}</div>
    <div class="dlwrap"><table class="dl">
      <thead><tr><th>{th[0]}</th><th>{th[1]}</th><th>{th[2]}</th></tr></thead>
      <tbody>
        {chr(10).join('        ' + t for t in trs).strip()}
      </tbody>
    </table></div>
    <p class="note">{L('校验：<code>shasum -a 256 文件名</code>（Linux 用 <code>sha256sum</code>，Windows 用 <code>Get-FileHash 文件名</code>），结果应与上表一致；也可以下载 Release 里的 <code>SHA256SUMS</code> 统一校验。',
                       'Verify: <code>shasum -a 256 file</code> (<code>sha256sum</code> on Linux, <code>Get-FileHash file</code> on Windows) and compare with the table; or use the <code>SHA256SUMS</code> asset on the release.')}</p>
    <p class="note"><b>{L('安装包默认连接维护者的预览中继 b517.com', 'The packages connect to the maintainer’s preview relay b517.com by default')}</b>{L('：开放邮箱注册，不承诺可用性，数据可能被清除。它看不到终端内容，但会收到你的邮箱地址（发验证码用，库里只存哈希与掩码）、设备公钥和连接 IP。要长期使用请自建中继并自行打包，见下方“开始使用”。',
                         ': open email sign-up, no availability guarantee, data may be wiped. It cannot read terminal content, but receives your email address (to send codes; only a hash and mask are stored), device public keys and connection IPs. For long-term use run your own relay and build your own packages; see Getting started below.')}</p>
  </div>
</section>'''

for lang, path in (('zh', root + '/website/zh/index.html'), ('en', root + '/website/index.html')):
    s = open(path, encoding='utf-8').read()
    a, b = '<!-- downloads:start -->', '<!-- downloads:end -->'
    if s.count(a) != 1 or s.count(b) != 1:
        sys.exit(f'{path} 里没有恰好一对 downloads 标记')
    i, j = s.index(a) + len(a), s.index(b)
    s = s[:i] + '\n' + build(lang) + '\n' + s[j:]
    open(path, 'w', encoding='utf-8').write(s)
    print('已更新', path)
