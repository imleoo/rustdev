'use strict';
// 所有来自服务端的文字（设备名、审计详情等由用户输入）一律以文本节点写入，绝不当作标记解析。

const $ = (id) => document.getElementById(id);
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
  if (r.status === 401) { logout(); throw new Error('令牌无效'); }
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

const tabs = { overview: ['概览', viewOverview], users: ['用户', viewUsers], audit: ['审计', viewAudit], settings: ['设置', viewSettings] };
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
      card('账号', o.users),
      card('已停用账号', o.suspended_users),
      card('设备（宿主机 / 手机）', o.devices + '（' + o.hosts + ' / ' + o.phones + '）'),
      card('当前在线设备', o.online_devices),
      card('24 小时短信 / 上限', o.sms_sent_24h + ' / ' + o.sms_daily_cap, meter(o.sms_sent_24h, o.sms_daily_cap)),
      card('24 小时邮件 / 上限', o.email_sent_24h + ' / ' + o.email_daily_cap, meter(o.email_sent_24h, o.email_daily_cap)),
      card('等待认领的宿主机', o.pending_enrollments),
      card('注册策略', { open: '开放注册', allowlist: '仅名单', closed: '已关闭' }[o.registration] || o.registration)),
    h('p', { class: 'l', style: 'color:var(--mute)' }, '每 10 秒自动刷新。发送量到达上限后所有验证码发送会被拒绝，这是防刷的最后一道防线。'));
}

let userQuery = '';

function table(cols, rows) {
  return h('div', { class: 'tblwrap' }, h('div', { class: 'tblscroll' },
    h('table', {}, h('thead', {}, h('tr', {}, cols.map((t) => h('th', {}, t)))), h('tbody', {}, rows))));
}

async function viewUsers(root) {
  const d = await api('GET', '/users?limit=100&q=' + encodeURIComponent(userQuery));
  const q = h('input', { placeholder: '手机号、邮箱、账号编号或掩码片段', value: userQuery, style: 'width:320px' });
  const run = () => { userQuery = q.value.trim(); render(); };
  q.addEventListener('keydown', (e) => { if (e.key === 'Enter') run(); });
  const detail = h('div', { id: 'detail' });
  const rows = d.users.map((u) => h('tr', {},
    h('td', { class: 'mono num' }, u.id),
    h('td', {}, u.contact),
    h('td', {}, fmt(u.created)),
    h('td', {}, fmt(u.last_login)),
    h('td', { class: 'num' }, u.online + ' / ' + u.devices),
    h('td', {}, u.suspended ? h('span', { class: 'tag bad', title: u.suspended }, '已停用') : h('span', { class: 'tag ok' }, '正常')),
    h('td', { class: 'act' }, h('button', { class: 'b', onclick: () => showUser(u.id, detail) }, '详情'))));
  root.replaceChildren(
    h('div', { class: 'row' }, q, h('button', { class: 'b', onclick: run }, '搜索'), h('span', { style: 'color:var(--mute)' }, '共 ' + d.total + ' 个，显示最近 ' + d.users.length + ' 个')),
    table(['编号', '登录标识', '注册时间', '最近登录', '在线 / 设备', '状态', ''], rows),
    detail);
}

async function showUser(id, box) {
  const u = await api('GET', '/users/' + id);
  const act = (label, cls, fn) => h('button', { class: 'b ' + cls, onclick: async () => { try { await fn(); await showUser(id, box); } catch (e) { toast(e.message); } } }, label);
  const devs = u.device_list.map((v) => h('tr', {},
    h('td', {}, v.name), h('td', {}, v.kind === 'host' ? '宿主机' : '手机'), h('td', { class: 'mono wrap' }, v.fingerprint),
    h('td', {}, v.online ? h('span', { class: 'tag ok' }, '在线') : h('span', { class: 'tag' }, '离线')), h('td', {}, fmt(v.added)),
    h('td', { class: 'act' }, act('移除', 'danger', async () => { if (confirm('移除设备“' + v.name + '”？它会被立即断开。')) { await api('DELETE', '/devices/' + v.id); toast('已移除'); } }))));
  box.replaceChildren(h('div', { class: 'panel' },
    h('h3', {}, '账号 ' + u.id + '　' + u.contact),
    h('div', { class: 'row' },
      u.suspended
        ? [h('span', { class: 'tag bad' }, '已停用：' + u.suspended), act('恢复', '', async () => { await api('POST', '/users/' + id + '/unsuspend'); toast('已恢复'); })]
        : act('停用', 'danger', async () => { const r = prompt('停用原因（会记入审计）：', ''); if (r !== null) { await api('POST', '/users/' + id + '/suspend', { reason: r }); toast('已停用，设备已断开'); } }),
      act('删除账号', 'danger', async () => { if (confirm('永久删除账号 ' + u.contact + ' 及其全部设备？此操作不可恢复。') && prompt('请输入账号编号 ' + id + ' 确认：') === String(id)) { await api('DELETE', '/users/' + id + '?confirm=' + id); toast('账号已删除'); userQuery = ''; render(); } })),
    table(['设备名', '类型', '公钥指纹', '状态', '登记时间', ''], devs)));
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
    h('div', { class: 'row' }, h('button', { class: 'b', onclick: render }, '刷新'), h('span', { style: 'color:var(--mute)' }, '最近 300 条；事件只记录掩码后的手机号与邮箱，保留期限由服务配置决定。')),
    table(['时间', '事件', '来源', '账号', '标识', 'IP', '说明'], rows));
}

async function viewSettings(root) {
  const s = await api('GET', '/settings');
  const reg = h('select', {}, [['open', '开放注册'], ['allowlist', '仅名单内可注册'], ['closed', '关闭注册']].map(([v, t]) => h('option', { value: v, ...(v === s.registration ? { selected: '' } : {}) }, t)));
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
      toast('已保存，立即生效'); allow.value = t.allowlist.join('\n');
    } catch (e) { toast(e.message); }
  };
  root.replaceChildren(h('div', { class: 'panel' },
    h('h3', {}, '运行中可调的配置'),
    h('label', {}, '注册策略'), reg,
    h('label', {}, '允许注册的名单（每行一个邮箱；仅“仅名单”策略使用；已有账号不受影响）'), allow,
    h('label', {}, '短信每日上限（滚动 24 小时，全站）'), sms,
    h('label', {}, '邮件每日上限（滚动 24 小时，全站）'), email,
    h('label', {}, '每个 IP 每小时最多发送验证码次数'), ip,
    h('label', {}, '允许的手机号国家码（逗号分隔，如 86,1）'), cc,
    h('div', { class: 'row', style: 'margin-top:14px' }, h('button', { class: 'b', onclick: save }, '保存'),
      h('button', { class: 'b', onclick: async () => { try { const r = await api('POST', '/backup'); toast('备份完成：' + r.path); } catch (e) { toast(e.message); } } }, '立即备份')),
    h('div', { style: 'color:var(--mute);font-size:12px' }, '保存后写入账号库，重启后仍然有效，并优先于启动参数。')));
}

$('go').addEventListener('click', () => login());
$('tok').addEventListener('keydown', (e) => { if (e.key === 'Enter') login(); });
$('out').addEventListener('click', logout);
if (token) login(token);
