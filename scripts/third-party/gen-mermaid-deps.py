#!/usr/bin/env python3
"""从 `npm install mermaid@<版本>` 得到的 node_modules 生成 Mermaid 依赖的第三方声明（Markdown）。

用法：scripts/third-party/gen-mermaid-deps.sh <版本>，不要直接调用本脚本。
列出的是 mermaid 的全部生产依赖闭包，比实际被打进 mermaid.min.js 的多（类型包、未用到的分支），
宁多勿漏。许可证文本取自各包自带的 LICENSE 文件，按文本去重。
"""
import json, os, sys, re
from collections import defaultdict

root = sys.argv[1]
version = sys.argv[2]

pkgs = {}
for dp, dn, fn in os.walk(root):
    parent = os.path.basename(os.path.dirname(dp))
    grand = os.path.basename(os.path.dirname(os.path.dirname(dp)))
    if not (parent == 'node_modules' or (parent.startswith('@') and grand == 'node_modules')):
        continue
    p = os.path.join(dp, 'package.json')
    if not os.path.exists(p):
        continue
    try:
        d = json.load(open(p, encoding='utf-8'))
    except Exception:
        continue
    if d.get('name'):
        pkgs[(d['name'], d.get('version', '?'))] = (dp, d)

def spdx(d):
    l = d.get('license')
    if isinstance(l, dict):
        l = l.get('type')
    if not l and d.get('licenses'):
        l = ' OR '.join(x.get('type', '?') for x in d['licenses'])
    return l or '(not declared in package.json, see license file)'

def repo(d):
    r = d.get('repository')
    if isinstance(r, dict):
        r = r.get('url')
    r = r or d.get('homepage') or ''
    r = re.sub(r'^git\+', '', r)
    r = re.sub(r'^git://', 'https://', r)
    r = re.sub(r'^github:', 'https://github.com/', r)
    return re.sub(r'\.git$', '', r)

def lic_text(dp):
    for f in sorted(os.listdir(dp)):
        if f.lower().startswith(('license', 'licence', 'copying')) and os.path.isfile(os.path.join(dp, f)):
            return open(os.path.join(dp, f), encoding='utf-8', errors='replace').read().strip()
    return None

# 标准 MIT 条款（SPDX 文本，不含版权行）
MIT_TERMS = """Permission is hereby granted, free of charge, to any person obtaining a copy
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
SOFTWARE."""
groups = defaultdict(list)   # 文本 -> 包
missing = []
rows = []
for (name, ver), (dp, d) in sorted(pkgs.items()):
    if name == 'mermaid':
        continue
    rows.append((name, ver, spdx(d), repo(d)))
    t = lic_text(dp)
    if t is None:
        missing.append((name, ver, d))
        continue
    t = t.replace('\r\n', '\n')
    groups[t].append(f'{name} {ver}')

for name, ver, d in missing:
    a = d.get('author')
    holder = a.get('name') if isinstance(a, dict) else (a or 'see package.json for author')
    if spdx(d) != 'MIT':
        raise SystemExit(f'{name} has no license file and is not MIT（{spdx(d)}), handle manually')
    # 声明为 MIT、但包里没有许可证文件：用标准 MIT 条款，版权人取自 package.json，并注明这一点
    t = (f'(This package ships no license file; package.json declares MIT. Below are the standard MIT terms with the copyright holder taken from package.json.)\n\n'
         f'Copyright (c) {holder}\n\n' + MIT_TERMS)
    groups[t].append(f'{name} {ver}')

out = []
out.append(f'### Dependencies of Mermaid {version}\n')
out.append(f'The table lists all production dependencies of `mermaid@{version}` on npm ({len(rows)} packages, including transitive ones). `mermaid.min.js` is a bundle that includes only part of them; the full set is listed, erring on the side of inclusion.\n')
out.append('| Package | Version | License | Upstream |\n|---|---|---|---|')
for n, v, l, r in rows:
    out.append(f'| {n} | {v} | {l} | {r} |')
out.append('')
out.append('License texts of the packages (identical texts merged, different copyright lines kept apart):\n')
for t, names in sorted(groups.items(), key=lambda kv: kv[1][0]):
    out.append('#### ' + '、'.join(names) + '\n')
    out.append('````text\n' + t + '\n````\n')
sys.stdout.write('\n'.join(out))
