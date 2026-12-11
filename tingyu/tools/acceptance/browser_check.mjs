// 无依赖的 Chrome CDP 冒烟测试：真实浏览器渲染 + 控制台错误采集 + 截图。
// 用法: node tools/browser_check.mjs [baseURL]
import { spawn, spawnSync } from 'node:child_process';
import { mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9223;
const profile = join(tmpdir(), 'tingyu-cdp-' + Date.now());
const shots = join(process.cwd(), 'shots');
mkdirSync(shots, { recursive: true });

const chrome = spawn(CHROME, [
  '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--no-default-browser-check', '--disable-gpu', '--hide-scrollbars',
  '--autoplay-policy=no-user-gesture-required', 'about:blank',
], { stdio: 'ignore' });

const sleep = (ms) => new Promise(r => setTimeout(r, ms));

async function waitVersion() {
  for (let i = 0; i < 50; i++) {
    try {
      const r = await fetch(`http://127.0.0.1:${PORT}/json/version`);
      if (r.ok) return await r.json();
    } catch { /* 还没起来 */ }
    await sleep(200);
  }
  throw new Error('Chrome CDP 未就绪');
}

function connect(url) {
  const ws = new WebSocket(url);
  let id = 0;
  const pending = new Map();
  const events = [];
  ws.addEventListener('message', (ev) => {
    const msg = JSON.parse(ev.data);
    if (msg.id && pending.has(msg.id)) {
      const { resolve, reject } = pending.get(msg.id);
      pending.delete(msg.id);
      msg.error ? reject(new Error(msg.error.message)) : resolve(msg.result);
    } else if (msg.method) {
      events.push(msg);
    }
  });
  const ready = new Promise((res, rej) => {
    ws.addEventListener('open', res);
    ws.addEventListener('error', rej);
  });
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    const mid = ++id;
    pending.set(mid, { resolve, reject });
    ws.send(JSON.stringify({ id: mid, method, params }));
  });
  return { ws, ready, send, events };
}

async function evaluate(cdp, expression, awaitPromise = true) {
  const r = await cdp.send('Runtime.evaluate', { expression, awaitPromise, returnByValue: true });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.text + ' ' + (r.exceptionDetails.exception?.description || ''));
  return r.result.value;
}

async function shot(cdp, name) {
  const r = await cdp.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false });
  const p = join(shots, name);
  writeFileSync(p, Buffer.from(r.data, 'base64'));
  return p;
}

const errors = [];

try {
  await waitVersion();
  const tab = await (await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })).json();
  const cdp = connect(tab.webSocketDebuggerUrl);
  await cdp.ready;
  await cdp.send('Page.enable');
  await cdp.send('Runtime.enable');
  await cdp.send('Log.enable');
  await cdp.send('Network.enable');
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });

  await cdp.send('Page.navigate', { url: BASE + '/' });
  await sleep(1200);

  // 登录页应可见
  const loginVisible = await evaluate(cdp, `!!document.querySelector('#login:not(.hidden)')`);
  console.log('login page visible:', loginVisible);
  await shot(cdp, '01-login.png');

  // 用页面内 fetch 登录并写入 localStorage，再刷新
  const ok = await evaluate(cdp, `(async () => {
    const r = await fetch('/api/auth/login', {method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({username:'admin',pw:'admin'})});
    const j = await r.json();
    if (!j.data || !j.data.token) return 'no-token:' + JSON.stringify(j);
    localStorage.setItem('ty_token', j.data.token);
    return 'ok';
  })()`);
  console.log('login api:', ok);
  if (ok !== 'ok') throw new Error('登录失败: ' + ok);

  await cdp.send('Page.reload', { ignoreCache: true });
  await sleep(1800);

  const home = await evaluate(cdp, `({
    cards: document.querySelectorAll('.card').length,
    stats: [...document.querySelectorAll('.stat b')].map(e => e.textContent),
    nav: [...document.querySelectorAll('.nav-item')].map(e => e.textContent.trim()),
    playerVisible: !!document.querySelector('#player'),
    title: document.title,
    bodyText: document.body.innerText.slice(0, 200)
  })`);
  console.log('home:', JSON.stringify(home));
  await shot(cdp, '02-home.png');

  // 专辑页 → 播放 → 检查播放器状态与音频请求
  await evaluate(cdp, `[...document.querySelectorAll('.nav-item')].find(a => a.dataset.route === '#/albums').click()`);
  await sleep(1200);
  console.log('nav click ->', await evaluate(cdp, `location.hash`));
  const albumCount = await evaluate(cdp, `document.querySelectorAll('.card').length`);
  console.log('albums rendered:', albumCount);
  await shot(cdp, '03-albums.png');

  await evaluate(cdp, `document.querySelector('.card').click()`);
  await sleep(1200);
  const albumPage = await evaluate(cdp, `({h1: document.querySelector('.album-head h1')?.textContent, rows: document.querySelectorAll('.tracks tbody tr').length})`);
  console.log('album page:', JSON.stringify(albumPage));
  await shot(cdp, '04-album.png');

  // 播放第一首，验证 audio 真的拿到流
  await evaluate(cdp, `document.querySelector('[data-act="play"]')?.click()`);
  await sleep(2500);
  const player = await evaluate(cdp, `({
    title: document.querySelector('#pTitle').textContent,
    paused: document.querySelector('#audio').paused,
    src: document.querySelector('#audio').currentSrc.slice(0, 80),
    duration: document.querySelector('#audio').duration,
    err: document.querySelector('#audio').error ? document.querySelector('#audio').error.code : null
  })`);
  console.log('player:', JSON.stringify(player));
  await shot(cdp, '05-playing.png');

  // 文件夹 / 在线搜歌 / 目录弹窗
  await evaluate(cdp, `location.hash = '#/folders'`);
  await sleep(1200);
  console.log('folders dirs:', await evaluate(cdp, `document.querySelectorAll('.dir').length`));
  await shot(cdp, '06-folders.png');

  await evaluate(cdp, `location.hash = '#/online'`);
  await sleep(1200);
  console.log('online page:', await evaluate(cdp, `({chips: document.querySelectorAll('.chip').length, err: document.querySelector('.errbox')?.textContent?.slice(0,60) || ''})`));
  await shot(cdp, '07-online.png');

  // 在线搜歌：真实打 sidecar（若未配置会显示 errbox，跳过后续）
  const onlineReady = await evaluate(cdp, `!document.querySelector('.errbox')`);
  if (onlineReady) {
    await evaluate(cdp, `(() => { const i = document.querySelector('#onlineQ'); i.value = '晴天'; document.querySelector('#onlineSearch').click(); })()`);
    await sleep(32000);
    const rows = await evaluate(cdp, `document.querySelectorAll('[data-act="odl"]').length`);
    console.log('online results:', rows);
    await shot(cdp, '10-online-results.png');
    if (rows > 0) {
      await evaluate(cdp, `document.querySelector('[data-act="odl"]').click()`);
      await sleep(18000);
      const toast = await evaluate(cdp, `document.querySelector('#toast')?.textContent || ''`);
      console.log('download toast:', toast);
      await shot(cdp, '11-online-downloaded.png');
    }
  }

  await evaluate(cdp, `document.querySelector('#rootsBtn').click()`);
  await sleep(800);
  console.log('roots modal items:', await evaluate(cdp, `document.querySelectorAll('.root-item').length`));
  await shot(cdp, '08-roots.png');
  await evaluate(cdp, `document.querySelector('#rootsClose').click()`);

  // 设置页（含导航点击）
  await evaluate(cdp, `[...document.querySelectorAll('.nav-item')].find(a => a.dataset.route === '#/settings').click()`);
  await sleep(1500);
  const settings = await evaluate(cdp, `({
    hash: location.hash,
    blocks: document.querySelectorAll('.block').length,
    badges: [...document.querySelectorAll('.badge')].map(b => b.textContent.trim())
  })`);
  console.log('settings:', JSON.stringify(settings));
  await shot(cdp, '12-settings.png');

  // 移动端视口
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
  await evaluate(cdp, `document.querySelector('#rootsClose').click(); location.hash='#/home'`);
  await sleep(1200);
  await shot(cdp, '09-mobile.png');

  const consoleErrors = cdp.events
    .filter(e => (e.method === 'Runtime.consoleAPICalled' && e.params.type === 'error') || e.method === 'Runtime.exceptionThrown')
    .map(e => e.method === 'Runtime.exceptionThrown'
      ? e.params.exceptionDetails.text + ' ' + (e.params.exceptionDetails.exception?.description || '')
      : e.params.args.map(a => a.value ?? a.description ?? '').join(' '));
  console.log('console errors:', consoleErrors.length ? JSON.stringify(consoleErrors) : 'none');
  if (consoleErrors.length) errors.push(...consoleErrors);

  const failed = cdp.events
    .filter(e => e.method === 'Network.loadingFailed')
    .map(e => e.params.errorText);
  console.log('failed requests:', failed.length ? JSON.stringify(failed) : 'none');
} catch (e) {
  console.error('CHECK FAILED:', e.message);
  process.exitCode = 1;
} finally {
  killChrome();
  await sleep(300);
  try { rmSync(profile, { recursive: true, force: true }); } catch { /* 忽略 */ }
}
if (errors.length) process.exitCode = 1;

// t51：清理必须定向 —— 只杀本脚本自己拉起的 chrome：先按 spawn 出来的 PID 杀整棵进程树，
// 再兜底清掉命令行里带本脚本独有 --user-data-dir=<完整路径> 的残留进程，逐个按 PID 杀树。
// 绝不按 chrome.exe 进程名批量 taskkill，也不按 profile 名模糊匹配（t37 实测误杀 9222/9253/9254）。
function killChrome() {
  try {
    if (process.platform === 'win32') {
      spawnSync('powershell', ['-NoProfile', '-Command',
      // t51 修正：Chrome 在命令行里给 profile 路径加引号（--user-data-dir="C:\...\ty-xxx"），且
      // chrome.pid 可能只是短命启动器（Chrome 会再起真正的浏览器主进程），所以 PID 树只是第一道；
      // 兜底用「含 --user-data-dir= 且含本脚本完整 profile 路径」双条件逐个按 PID 杀树
      // （绝不按进程名 / profile 名批量 taskkill）。
        `taskkill /F /T /PID ${chrome.pid} 2>$null | Out-Null; Get-CimInstance Win32_Process -Filter "Name='chrome.exe'" | Where-Object { $_.CommandLine -like '*--user-data-dir=*' -and $_.CommandLine -like '*${profile}*' } | ForEach-Object { taskkill /F /T /PID $_.ProcessId 2>$null | Out-Null }`],
        { stdio: 'ignore' });
    }
  } catch { }
  try { chrome.kill(); } catch { }
}
// t51：显式退出 —— 调试 WebSocket / 子进程句柄会让 node 事件循环不退出，脚本永远不返回退出码。
process.exit(process.exitCode || 0);
