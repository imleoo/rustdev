'use strict';
// 所有来自服务端的文字（设备名、审计详情等由用户输入）一律以文本节点写入，绝不当作标记解析。

const $ = (id) => document.getElementById(id);
// 界面语言跟随浏览器：中文浏览器显示中文，其他显示英文
const zh = (navigator.language || '').toLowerCase().startsWith('zh');
const tr = (cn, en) => (zh ? cn : en);
if (!zh) {
  document.documentElement.lang = 'en';
  document.title = 'RustDev Ops Console';
  for (const el of document.querySelectorAll('[data-en]')) el.textContent = el.dataset.en;
}
let token = sessionStorage.getItem('rd-admin-token') || '';
let timer = null;

function h(tag, props, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (k === 'class') el.className = v;
    else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else el.setAttribute(k, v);
  }
  for (const k of kids.flat()) if (k != null) el.append(k.nodeType ? k : document.createTextNode(String(k)));
  return el;
}

function toast(t) {
  const m = $('msg');
  m.textContent = t;
  m.style.display = 'block';
  clearTimeout(toast.t);
  toast.t = setTimeout(() => (m.style.display = 'none'), 3500);
}

async function api(method, path, body) {
  const r = await fetch('api' + path, {
    method,
    headers: { Authorization: 'Bearer ' + token, ...(body ? { 'Content-Type': 'application/json' } : {}) },
    body: body ? JSON.stringify(body) : undefined,
  });
  if (r.status === 401) { logout(); throw new Error(tr('令牌无效', 'Invalid token')); }
  const j = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(j.error || ('HTTP ' + r.status));
  return j;
}

const fmt = (ts) => (ts ? new Date(ts * 1000).toLocaleString() : '—');

function logout() {
  token = '';
  sessionStorage.removeItem('rd-admin-token');
  clearInterval(timer);
  $('app').classList.add('hide');
  $('login').classList.remove('hide');
}

// 参数是已存的令牌（刷新页面时自动登录）；不带参数就取输入框。不能总是读输入框：刷新后它是空的，会把已存的令牌覆盖掉。
async function login(saved) {
  token = saved ?? $('tok').value.trim();
  $('lerr').textContent = '';
  try {
    await api('GET', '/overview');
    sessionStorage.setItem('rd-admin-token', token);
    start();
  } catch (e) {
    $('lerr').textContent = e.message;
  }
}

const tabs = { overview: [tr('概览', 'Overview'), viewOverview], users: [tr('用户', 'Users'), viewUsers], audit: [tr('审计', 'Audit'), viewAudit], settings: [tr('设置', 'Settings'), viewSettings] };
let tab = 'overview';

function start() {
  $('login').classList.add('hide');
  $('app').classList.remove('hide');
  const nav = $('nav');
  nav.replaceChildren(...Object.entries(tabs).map(([k, [name]]) => h('button', { class: k === tab ? 'on' : '', onclick: () => { tab = k; start(); } }, name)));
  clearInterval(timer);
  render();
  if (tab === 'overview') timer = setInterval(render, 10000);
}

async function render() {
  try { await tabs[tab][1]($('view')); } catch (e) { toast(e.message); }
}

function card(label, value, extra) {
  return h('div', { class: 'card' }, h('div', { class: 'n' }, value), h('div', { class: 'l' }, label), extra);
}

function meter(used, cap) {
  const pct = cap ? Math.min(100, Math.round((used / cap) * 100)) : 0;
  return h('div', { class: 'meter' }, h('i', { class: pct >= 80 ? 'hot' : '', style: 'width:' + pct + '%' }));
}

async function viewOverview(root) {
  const o = await api('GET', '/overview');
  root.replaceChildren(
    h('div', { class: 'cards' },
      card(tr('账号', 'Accounts'), o.users),
      card(tr('已停用账号', 'Suspended accounts'), o.suspended_users),
      card(tr('设备（宿主机 / 手机）', 'Devices (hosts / phones)'), o.devices + tr('（', ' (') + o.hosts + ' / ' + o.phones + tr('）', ')')),
      card(tr('当前在线设备', 'Devices online'), o.online_devices),
      card(tr('24 小时短信 / 上限', 'SMS in 24 h / cap'), o.sms_sent_24h + ' / ' + o.sms_daily_cap, meter(o.sms_sent_24h, o.sms_daily_cap)),
      card(tr('24 小时邮件 / 上限', 'Emails in 24 h / cap'), o.email_sent_24h + ' / ' + o.email_daily_cap, meter(o.email_sent_24h, o.email_daily_cap)),
      card(tr('等待认领的宿主机', 'Hosts awaiting claim'), o.pending_enrollments),
      card(tr('注册策略', 'Registration'), { open: tr('开放注册', 'Open'), allowlist: tr('仅名单', 'Allowlist'), closed: tr('已关闭', 'Closed') }[o.registration] || o.registration)),
    h('p', { class: 'l', style: 'color:var(--mute)' }, tr('每 10 秒自动刷新。发送量到达上限后所有验证码发送会被拒绝，这是防刷的最后一道防线。', 'Refreshes every 10 s. Once a cap is reached every code send is refused: the last line of defence against abuse.')));
}

let userQuery = '';

function table(cols, rows) {
  return h('div', { class: 'tblwrap' }, h('div', { class: 'tblscroll' },
    h('table', {}, h('thead', {}, h('tr', {}, cols.map((t) => h('th', {}, t)))), h('tbody', {}, rows))));
}

async function viewUsers(root) {
  const d = await api('GET', '/users?limit=100&q=' + encodeURIComponent(userQuery));
  const q = h('input', { placeholder: tr('手机号、邮箱、账号编号或掩码片段', 'Phone, email, account ID or part of a mask'), value: userQuery, style: 'width:320px' });
  const run = () => { userQuery = q.value.trim(); render(); };
  q.addEventListener('keydown', (e) => { if (e.key === 'Enter') run(); });
  const detail = h('div', { id: 'detail' });
  const rows = d.users.map((u) => h('tr', {},
    h('td', { class: 'mono num' }, u.id),
    h('td', {}, u.contact),
    h('td', {}, fmt(u.created)),
    h('td', {}, fmt(u.last_login)),
    h('td', { class: 'num' }, u.online + ' / ' + u.devices),
    h('td', {}, u.suspended ? h('span', { class: 'tag bad', title: u.suspended }, tr('已停用', 'Suspended')) : h('span', { class: 'tag ok' }, tr('正常', 'Active'))),
    h('td', { class: 'act' }, h('button', { class: 'b', onclick: () => showUser(u.id, detail) }, tr('详情', 'Details')))));
  root.replaceChildren(
    h('div', { class: 'row' }, q, h('button', { class: 'b', onclick: run }, tr('搜索', 'Search')), h('span', { style: 'color:var(--mute)' }, tr('共 ' + d.total + ' 个，显示最近 ' + d.users.length + ' 个', d.total + ' in total, showing the latest ' + d.users.length))),
    table([tr('编号', 'ID'), tr('登录标识', 'Sign-in'), tr('注册时间', 'Registered'), tr('最近登录', 'Last sign-in'), tr('在线 / 设备', 'Online / devices'), tr('状态', 'Status'), ''], rows),
    detail);
}

async function showUser(id, box) {
  const u = await api('GET', '/users/' + id);
  const act = (label, cls, fn) => h('button', { class: 'b ' + cls, onclick: async () => { try { await fn(); await showUser(id, box); } catch (e) { toast(e.message); } } }, label);
  const devs = u.device_list.map((v) => h('tr', {},
    h('td', {}, v.name), h('td', {}, v.kind === 'host' ? tr('宿主机', 'Host') : tr('手机', 'Phone')), h('td', { class: 'mono wrap' }, v.fingerprint),
    h('td', {}, v.online ? h('span', { class: 'tag ok' }, tr('在线', 'Online')) : h('span', { class: 'tag' }, tr('离线', 'Offline'))), h('td', {}, fmt(v.added)),
    h('td', { class: 'act' }, act(tr('移除', 'Remove'), 'danger', async () => { if (confirm(tr('移除设备“' + v.name + '”？它会被立即断开。', 'Remove device "' + v.name + '"? It is disconnected at once.'))) { await api('DELETE', '/devices/' + v.id); toast(tr('已移除', 'Removed')); } }))));
  box.replaceChildren(h('div', { class: 'panel' },
    h('h3', {}, tr('账号 ', 'Account ') + u.id + '　' + u.contact),
    h('div', { class: 'row' },
      u.suspended
        ? [h('span', { class: 'tag bad' }, tr('已停用：', 'Suspended: ') + u.suspended), act(tr('恢复', 'Restore'), '', async () => { await api('POST', '/users/' + id + '/unsuspend'); toast(tr('已恢复', 'Restored')); })]
        : act(tr('停用', 'Suspend'), 'danger', async () => { const r = prompt(tr('停用原因（会记入审计）：', 'Reason for suspension (recorded in the audit log):'), ''); if (r !== null) { await api('POST', '/users/' + id + '/suspend', { reason: r }); toast(tr('已停用，设备已断开', 'Suspended; devices disconnected')); } }),
      act(tr('删除账号', 'Delete account'), 'danger', async () => { if (confirm(tr('永久删除账号 ' + u.contact + ' 及其全部设备？此操作不可恢复。', 'Permanently delete ' + u.contact + ' and all its devices? This cannot be undone.')) && prompt(tr('请输入账号编号 ' + id + ' 确认：', 'Type the account ID ' + id + ' to confirm:')) === String(id)) { await api('DELETE', '/users/' + id + '?confirm=' + id); toast(tr('账号已删除', 'Account deleted')); userQuery = ''; render(); } })),
    table([tr('设备名', 'Device'), tr('类型', 'Type'), tr('公钥指纹', 'Key fingerprint'), tr('状态', 'Status'), tr('登记时间', 'Added'), ''], devs)));
}

async function viewAudit(root) {
  const d = await api('GET', '/audit?limit=300');
  const rows = d.events.map((e) => h('tr', {},
    h('td', { class: 'num' }, fmt(e.ts)),
    h('td', {}, h('span', { class: 'tag' }, e.kind)),
    h('td', {}, e.actor),
    h('td', { class: 'mono' }, e.user || ''),
    h('td', {}, e.contact),
    h('td', { class: 'mono' }, e.ip),
    h('td', { class: 'wrap' }, e.detail)));
  root.replaceChildren(
    h('div', { class: 'row' }, h('button', { class: 'b', onclick: render }, tr('刷新', 'Refresh')), h('span', { style: 'color:var(--mute)' }, tr('最近 300 条；事件只记录掩码后的手机号与邮箱，保留期限由服务配置决定。', 'Latest 300 events. Only masked phone numbers and emails are recorded; retention is set by the server configuration.'))),
    table([tr('时间', 'Time'), tr('事件', 'Event'), tr('来源', 'Actor'), tr('账号', 'Account'), tr('标识', 'Sign-in'), 'IP', tr('说明', 'Detail')], rows));
}

async function viewSettings(root) {
  const s = await api('GET', '/settings');
  const reg = h('select', {}, [['open', tr('开放注册', 'Open')], ['allowlist', tr('仅名单内可注册', 'Allowlist only')], ['closed', tr('关闭注册', 'Closed')]].map(([v, t]) => h('option', { value: v, ...(v === s.registration ? { selected: '' } : {}) }, t)));
  const num = (v) => h('input', { type: 'number', min: '0', max: '1000000', value: v });
  const sms = num(s.sms_daily_cap), email = num(s.email_daily_cap), ip = num(s.per_ip_per_hour);
  const cc = h('input', { value: s.country_codes.join(','), placeholder: '86,1' });
  const allow = h('textarea', { rows: '6', style: 'width:100%' });
  allow.value = s.allowlist.join('\n');
  const save = async () => {
    try {
      const t = await api('PUT', '/settings', {
        registration: reg.value,
        allowlist: allow.value.split('\n').map((x) => x.trim()).filter(Boolean),
        sms_daily_cap: +sms.value, email_daily_cap: +email.value, per_ip_per_hour: +ip.value,
        country_codes: cc.value.split(',').map((x) => x.trim()).filter(Boolean),
      });
      toast(tr('已保存，立即生效', 'Saved and in effect')); allow.value = t.allowlist.join('\n');
    } catch (e) { toast(e.message); }
  };
  root.replaceChildren(h('div', { class: 'panel' },
    h('h3', {}, tr('运行中可调的配置', 'Settings adjustable while running')),
    h('label', {}, tr('注册策略', 'Registration')), reg,
    h('label', {}, tr('允许注册的名单（每行一个邮箱；仅“仅名单”策略使用；已有账号不受影响）', 'Allowlist (one email per line; used only by "Allowlist only"; existing accounts are unaffected)')), allow,
    h('label', {}, tr('短信每日上限（滚动 24 小时，全站）', 'Daily SMS cap (rolling 24 h, site-wide)')), sms,
    h('label', {}, tr('邮件每日上限（滚动 24 小时，全站）', 'Daily email cap (rolling 24 h, site-wide)')), email,
    h('label', {}, tr('每个 IP 每小时最多发送验证码次数', 'Max code sends per IP per hour')), ip,
    h('label', {}, tr('允许的手机号国家码（逗号分隔，如 86,1）', 'Allowed phone country codes (comma separated, e.g. 86,1)')), cc,
    h('div', { class: 'row', style: 'margin-top:14px' }, h('button', { class: 'b', onclick: save }, tr('保存', 'Save')),
      h('button', { class: 'b', onclick: async () => { try { const r = await api('POST', '/backup'); toast(tr('备份完成：', 'Backup written: ') + r.path); } catch (e) { toast(e.message); } } }, tr('立即备份', 'Back up now'))),
    h('div', { style: 'color:var(--mute);font-size:12px' }, tr('保存后写入账号库，重启后仍然有效，并优先于启动参数。', 'Saved to the account store; survives restarts and overrides command-line flags.'))));
}

$('go').addEventListener('click', () => login());
$('tok').addEventListener('keydown', (e) => { if (e.key === 'Enter') login(); });
$('out').addEventListener('click', logout);
if (token) login(token);
