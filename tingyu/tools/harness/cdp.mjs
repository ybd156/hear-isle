// 真后端联调：headless Chrome + CDP，跑 52109 静态壳（/api 反代 52100 真后端）
import fs from 'node:fs';
import path from 'node:path';

const TOKEN = process.env.LX_TOKEN || '';
const BASE = 'http://127.0.0.1:52109';
const CDP = 'http://127.0.0.1:9333';
const OUT = 'D:\\Documents\\飞牛音乐\\.tmp\\lxui';

const TEST_SCRIPT = [
  '/*!',
  ' * @name LXUI自测源',
  ' * @description 联调用的极简源，只回 musicUrl',
  ' * @version 1.0.0',
  ' * @author lxui',
  ' */',
  'lx.on(lx.EVENT_NAMES.request, ({ source, action }) => {',
  "  if (action !== 'musicUrl') throw new Error('only musicUrl');",
  "  return 'https://example.com/a.mp3';",
  '});',
  'lx.send(lx.EVENT_NAMES.inited, {',
  '  openDevTools: false,',
  "  sources: { tx: { name: '自测', actions: ['musicUrl'], qualitys: ['320k'] } },",
  '});',
].join('\n');

const sleep = (ms) => new Promise(r => setTimeout(r, ms));

const targets = await (await fetch(CDP + '/json/list')).json();
const page = targets.find(t => t.type === 'page');
if (!page) throw new Error('no page target');
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((res, rej) => { ws.onopen = res; ws.onerror = rej; });

let seq = 0;
const pend = new Map();
ws.onmessage = (ev) => {
  const m = JSON.parse(ev.data);
  if (m.id && pend.has(m.id)) {
    const { res, rej } = pend.get(m.id);
    pend.delete(m.id);
    if (m.error) rej(new Error(JSON.stringify(m.error))); else res(m.result);
  }
};
const send = (method, params = {}) => new Promise((res, rej) => {
  const id = ++seq;
  pend.set(id, { res, rej });
  ws.send(JSON.stringify({ id, method, params }));
});

const evalJs = async (expression, awaitPromise = false) => {
  const r = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise, userGesture: true });
  if (r.exceptionDetails) {
    throw new Error('evaluate: ' + JSON.stringify(r.exceptionDetails.exception ? r.exceptionDetails.exception.description : r.exceptionDetails.text));
  }
  return r.result.value;
};

const shot = async (file, w, h) => {
  await send('Emulation.setDeviceMetricsOverride', { width: w, height: h, deviceScaleFactor: 1, mobile: w < 500 });
  await sleep(400);
  const r = await send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
  fs.writeFileSync(path.join(OUT, file), Buffer.from(r.data, 'base64'));
  return path.join(OUT, file);
};

const results = {};
await send('Page.enable');
await send('Runtime.enable');
await send('Emulation.setDeviceMetricsOverride', { width: 1280, height: 900, deviceScaleFactor: 1, mobile: false });

// 1. 先落到同源页面写 token
await send('Page.navigate', { url: BASE + '/favicon.svg' });
await sleep(800);
await evalJs(`localStorage.setItem('ty_token', ${JSON.stringify(TOKEN)}); 'ok'`);

// 2. 打开设置 → 播放与音质
await send('Page.navigate', { url: BASE + '/#/settings/quality' });
await sleep(1800);

results.beforeImport = await evalJs(`(() => {
  const card = document.querySelector('#lxCard');
  return {
    hash: location.hash,
    card: !!card,
    lxNodes: document.querySelectorAll('.lx-card, .lx-card *').length,
    empty: (document.querySelector('.lx-empty') || {}).textContent ? document.querySelector('.lx-empty').textContent.trim().slice(0, 40) : null,
    hostBadge: (document.querySelector('#lxHostBadge') || {}).textContent,
    prefSourceVisible: (() => { const e = document.querySelector('#setPreferSource'); return !!e && e.offsetParent !== null; })(),
    chips: document.querySelectorAll('[data-setsrc]').length,
  };
})()`);

// 3. 用真实接口塞一个极简合法脚本
results.import = await evalJs(`(async () => {
  const token = localStorage.getItem('ty_token');
  const res = await fetch('/api/lx/scripts', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', 'Authorization': 'Bearer ' + token },
    body: JSON.stringify({ name: 'LXUI自测源', script: ${JSON.stringify(TEST_SCRIPT)} }),
  });
  const json = await res.json();
  return { status: res.status, json };
})()`, true);

// 4. 刷新页面确认列表出现
await send('Page.reload');
await sleep(1800);
results.afterReload = await evalJs(`(() => {
  const row = document.querySelector('#lxCard .lx-row');
  return {
    rows: document.querySelectorAll('#lxCard .lx-row').length,
    name: row ? row.querySelector('.lx-name').textContent : null,
    ver: row ? (row.querySelector('.lx-ver') || {}).textContent : null,
    author: row ? (row.querySelector('.lx-author') || {}).textContent : null,
    srcLabels: Array.from(document.querySelectorAll('#lxCard .lx-src-name')).map(e => e.textContent),
    switchText: (document.querySelector('#lxCard .lx-sw-txt') || {}).textContent,
    pressed: (document.querySelector('#lxCard [data-lx-enable]') || {}).getAttribute ? document.querySelector('#lxCard [data-lx-enable]').getAttribute('aria-pressed') : null,
    outHidden: (document.querySelector('#lxCard .lx-out') || {}).hidden,
  };
})()`);

// 5. 点开关 → aria-pressed / toast
await evalJs(`document.querySelector('#lxCard [data-lx-enable]').click(); 'clicked'`);
await sleep(1600);
results.afterEnable = await evalJs(`(() => {
  const btn = document.querySelector('#lxCard [data-lx-enable]');
  const toast = document.querySelector('#toast');
  return {
    pressed: btn.getAttribute('aria-pressed'),
    switchText: btn.querySelector('.lx-sw-txt').textContent,
    className: btn.className,
    toastShow: toast.classList.contains('show'),
    toastText: toast.textContent,
  };
})()`);

// 6. 点测试 → 填表 → 提交 → 断言输出里有 example.com
await evalJs(`document.querySelector('#lxCard [data-lx-test]').click(); 'opened'`);
await sleep(300);
results.testForm = await evalJs(`(() => {
  const p = document.querySelector('#lxCard [data-lx-panel]');
  return { visible: !p.hidden, sources: Array.from(p.querySelectorAll('[data-lx-tsrc] option')).map(o => o.value), qualitys: Array.from(p.querySelectorAll('[data-lx-tq] option')).map(o => o.value) };
})()`);
await evalJs(`(() => {
  const p = document.querySelector('#lxCard [data-lx-panel]');
  p.querySelector('[data-lx-tname]').value = '测试曲';
  p.querySelector('[data-lx-tsinger]').value = '测试歌手';
  p.querySelector('[data-lx-trun]').click();
  return 'submitted';
})()`);
await sleep(2500);
results.afterTest = await evalJs(`(() => {
  const out = document.querySelector('#lxCard .lx-out');
  return { hidden: out.hidden, text: out.textContent.slice(0, 600), hasExample: out.textContent.includes('example.com'), toast: document.querySelector('#toast').textContent };
})()`);

// 7. 截图 1280x900
results.shotDesktop = await shot('settings-lx-1280x900.png', 1280, 900);
// 8. 截图 390x844
results.shotMobile = await shot('settings-lx-390x844.png', 390, 844);

// 9. 删除自测脚本，清现场
results.del = await evalJs(`(async () => {
  const token = localStorage.getItem('ty_token');
  const h = { 'Authorization': 'Bearer ' + token };
  const list = await (await fetch('/api/lx/scripts', { headers: h })).json();
  const ids = (list.data.scripts || []).map(s => s.id);
  const out = [];
  for (const id of ids) {
    const res = await fetch('/api/lx/scripts/' + encodeURIComponent(id), { method: 'DELETE', headers: h });
    out.push({ id, status: res.status, body: await res.json() });
  }
  const after = await (await fetch('/api/lx/scripts', { headers: h })).json();
  return { deleted: out, remaining: (after.data.scripts || []).length };
})()`, true);

// 10. 页面回到空态再确认一次既有控件还在
await send('Page.reload');
await sleep(1500);
await send('Emulation.setDeviceMetricsOverride', { width: 1280, height: 900, deviceScaleFactor: 1, mobile: false });
results.cleanState = await evalJs(`(() => ({
  rows: document.querySelectorAll('#lxCard .lx-row').length,
  empty: !!document.querySelector('.lx-empty'),
  prefSourceVisible: (() => { const e = document.querySelector('#setPreferSource'); return !!e && e.offsetParent !== null; })(),
  bitrateVisible: (() => { const e = document.querySelector('#setBitrate'); return !!e && e.offsetParent !== null; })(),
  saveVisible: (() => { const e = document.querySelector('#setSaveQuality'); return !!e && e.offsetParent !== null; })(),
  chips: document.querySelectorAll('[data-setsrc]').length,
  navOn: (document.querySelector('.set-nav-item.on') || {}).textContent,
}))()`);

console.log(JSON.stringify(results, null, 2));
ws.close();
