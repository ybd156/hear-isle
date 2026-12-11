// 以真实用户方式驱动浏览器：坐标点击（真命中测试）、键入、回车、拖动、刷新。
// 目的不是"断言接口通"，而是抓真实使用中的问题（点不动、遮挡、状态丢失）。
// 用法: node tools/user_journey.mjs [baseURL]
import { spawn, spawnSync } from 'node:child_process';
import { mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9224;
const profile = join(tmpdir(), 'tingyu-journey-' + Date.now());
const shots = join(process.cwd(), 'shots');
mkdirSync(shots, { recursive: true });

const chrome = spawn(CHROME, [
  '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--no-default-browser-check', '--disable-gpu', '--hide-scrollbars',
  '--autoplay-policy=no-user-gesture-required', '--window-size=1440,900', 'about:blank',
], { stdio: 'ignore' });

const sleep = (ms) => new Promise(r => setTimeout(r, ms));
const issues = [];
const note = (m) => console.log(m);

async function waitVersion() {
  for (let i = 0; i < 60; i++) {
    try {
      const r = await fetch(`http://127.0.0.1:${PORT}/json/version`);
      if (r.ok) return await r.json();
    } catch { }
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
    } else if (msg.method) events.push(msg);
  });
  const ready = new Promise((res, rej) => { ws.addEventListener('open', res); ws.addEventListener('error', rej); });
  const send = (method, params = {}) => new Promise((resolve, reject) => {
    const mid = ++id;
    pending.set(mid, { resolve, reject });
    ws.send(JSON.stringify({ id: mid, method, params }));
  });
  return { ready, send, events };
}

async function ev(cdp, expression, awaitPromise = true) {
  const r = await cdp.send('Runtime.evaluate', { expression, awaitPromise, returnByValue: true });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.text + ' ' + (r.exceptionDetails.exception?.description || ''));
  return r.result.value;
}

async function rect(cdp, sel) {
  return ev(cdp, `(() => {
    const el = document.querySelector(${JSON.stringify(sel)});
    if (!el) return null;
    const r = el.getBoundingClientRect();
    if (r.width === 0 || r.height === 0) return null;
    return { x: r.left + r.width / 2, y: r.top + r.height / 2, w: r.width, h: r.height, top: r.top };
  })()`);
}

// 真坐标点击：先看命中的是不是目标元素，被遮挡直接记问题
// t51：目标在视口外时先滚动到位，否则 CDP 坐标点击会静默落空 —— 视口外的坐标 elementFromPoint
// 返回 null，会被误记成「点击被遮挡」且点击根本没发生（后续断言失真 / 假绿）。滚动后重新量 rect。
async function scrollIntoViewIfNeeded(cdp, sel) {
  await ev(cdp, `(() => {
    const el = document.querySelector(${JSON.stringify(sel)});
    if (!el) return;
    const b = el.getBoundingClientRect();
    if (b.top < 0 || b.bottom > innerHeight || b.left < 0 || b.right > innerWidth) el.scrollIntoView({ block: 'center', inline: 'nearest' });
  })()`);
}

async function click(cdp, sel, label = sel) {
  await scrollIntoViewIfNeeded(cdp, sel);
  const r = await rect(cdp, sel);
  if (!r) { issues.push(`找不到可见元素: ${label} (${sel})`); return false; }
  const hit = await ev(cdp, `(() => {
    const el = document.elementFromPoint(${r.x}, ${r.y});
    const t = document.querySelector(${JSON.stringify(sel)});
    return el ? (el === t || t.contains(el) || el.contains(t)) : false;
  })()`);
  if (!hit) {
    issues.push(`点击被遮挡: ${label} (${sel})`);
  }
  await cdp.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: r.x, y: r.y });
  await cdp.send('Input.dispatchMouseEvent', { type: 'mousePressed', x: r.x, y: r.y, button: 'left', clickCount: 1 });
  await cdp.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: r.x, y: r.y, button: 'left', clickCount: 1 });
  return true;
}

async function typeInto(cdp, sel, text) {
  await scrollIntoViewIfNeeded(cdp, sel);
  const r = await rect(cdp, sel);
  if (!r) { issues.push(`输入框不可见: ${sel}`); return; }
  await cdp.send('Input.dispatchMouseEvent', { type: 'mousePressed', x: r.x, y: r.y, button: 'left', clickCount: 1 });
  await cdp.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: r.x, y: r.y, button: 'left', clickCount: 1 });
  await ev(cdp, `(() => { const el = document.querySelector(${JSON.stringify(sel)}); el.focus(); el.select?.(); })()`);
  await cdp.send('Input.insertText', { text });
}

async function enter(cdp) {
  await cdp.send('Input.dispatchKeyEvent', { type: 'rawKeyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13, nativeVirtualKeyCode: 13 });
  await cdp.send('Input.dispatchKeyEvent', { type: 'char', text: '\r', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
  await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
}

async function shot(cdp, name) {
  const r = await cdp.send('Page.captureScreenshot', { format: 'png' });
  writeFileSync(join(shots, name), Buffer.from(r.data, 'base64'));
}

function check(cond, msg) {
  if (!cond) { issues.push(msg); note('  ✗ ' + msg); } else note('  ✓ ' + msg);
}

try {
  await waitVersion();
  const tab = await (await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })).json();
  const cdp = connect(tab.webSocketDebuggerUrl);
  await cdp.ready;
  for (const m of ['Page.enable', 'Runtime.enable', 'Log.enable', 'Network.enable']) await cdp.send(m);
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });

  note('1) 打开首页并登录（模拟用户键入）');
  await cdp.send('Page.navigate', { url: BASE + '/' });
  await sleep(1200);
  check(await ev(cdp, `!!document.querySelector('#login:not(.hidden)')`), '登录页可见');
  await typeInto(cdp, '#username', 'admin');
  await typeInto(cdp, '#pw', 'admin');
  await enter(cdp);
  await sleep(1800);
  check(await ev(cdp, `!!document.querySelector('#app:not(.hidden)')`), '登录后进入主界面');
  check(await ev(cdp, `document.querySelectorAll('.card').length > 0`), '首页有专辑卡片');
  await shot(cdp, 'j01-home.png');

  note('2) 侧栏点击（用户反馈点不动的地方）');
  await click(cdp, `.nav-item[data-route="#/albums"]`, '侧栏-专辑');
  await sleep(1000);
  check(await ev(cdp, `location.hash === '#/albums'`), '侧栏点击切换了路由');
  check(await ev(cdp, `document.querySelectorAll('.card').length > 0`), '专辑页有内容');
  await shot(cdp, 'j02-albums.png');

  note('3) 点开专辑 → 点歌播放');
  await click(cdp, '.card', '专辑卡片');
  await sleep(1200);
  check(await ev(cdp, `!!document.querySelector('.album-head h1')`), '进入专辑详情');
  await click(cdp, '.tracks tbody tr [data-act="play"]', '歌曲标题');
  await sleep(3000);
  const playing = await ev(cdp, `({paused: document.querySelector('#audio').paused, t: document.querySelector('#audio').currentTime, title: document.querySelector('#pTitle').textContent})`);
  check(!playing.paused, '点击歌曲开始播放');
  check(playing.t > 0.5, `播放进度在走（${playing.t.toFixed(1)}s）`);
  check(playing.title && playing.title !== '未在播放', `播放器显示曲名（${playing.title}）`);
  await shot(cdp, 'j03-playing.png');

  note('4) 播放器：暂停 / 拖动进度');
  await click(cdp, '#playBtn', '播放/暂停');
  await sleep(600);
  check(await ev(cdp, `document.querySelector('#audio').paused`), '再次点击暂停');
  // t51：进度条在视口外时先滚动到位，否则 CDP 坐标点击会静默落空（断言误红 / 误判）。
  await scrollIntoViewIfNeeded(cdp, '#seek');
  const seekRect = await rect(cdp, '#seek');
  if (seekRect) {
    const x = seekRect.x + seekRect.w * 0.25;
    await cdp.send('Input.dispatchMouseEvent', { type: 'mousePressed', x, y: seekRect.y, button: 'left', clickCount: 1 });
    await cdp.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x, y: seekRect.y, button: 'left', clickCount: 1 });
    await sleep(800);
    const t2 = await ev(cdp, `document.querySelector('#audio').currentTime`);
    check(t2 > 5, `拖动进度条生效（${t2.toFixed(1)}s）`);
  }

  note('5) 收藏 → 我的收藏');
  await click(cdp, '.tracks tbody tr [data-act="fav"]', '收藏按钮');
  await sleep(900);
  check(await ev(cdp, `document.querySelector('#toast').textContent.includes('收藏')`), '收藏有反馈提示');
  await click(cdp, `.nav-item[data-route="#/favorites"]`, '侧栏-我的收藏');
  await sleep(900);
  check(await ev(cdp, `document.querySelectorAll('.tracks tbody tr').length >= 1`), '收藏页能看到刚收藏的歌');
  await shot(cdp, 'j04-favorites.png');

  note('6) 加入歌单（应弹站内对话框，不是浏览器 prompt）');
  await click(cdp, `.nav-item[data-route="#/tracks"]`, '侧栏-歌曲');
  await sleep(900);
  await click(cdp, '.tracks tbody tr [data-act="addpl"]', '加入歌单按钮');
  await sleep(600);
  const dlgVisible = await ev(cdp, `!!document.querySelector('#dlg:not(.hidden)')`);
  check(dlgVisible, '弹出站内「加入歌单」对话框');
  if (dlgVisible) {
    // 已有歌单就选它，避免每次跑测试都新建一个重名歌单
    const hasExisting = await ev(cdp, `!!document.querySelector('#dlgPl')`);
    if (!hasExisting) await typeInto(cdp, '#dlgPlNew', '通勤歌单');
    await click(cdp, '#dlgOk', '对话框-加入');
    await sleep(1200);
    check(await ev(cdp, `document.querySelector('#toast').textContent.includes('歌单')`), '加入歌单成功提示');
    check(await ev(cdp, `document.querySelectorAll('#sidePlaylists a').length > 0`), '侧栏有歌单入口');
  }
  await shot(cdp, 'j05-playlist.png');

  note('7) 搜索');
  await typeInto(cdp, '#searchInput', '稻香');
  await enter(cdp);
  await sleep(1200);
  check(await ev(cdp, `location.hash.startsWith('#/search/')`), '搜索跳转到结果页');
  check(await ev(cdp, `document.querySelectorAll('.tracks tbody tr').length > 0`), '搜索结果非空');

  note('8) 文件夹浏览');
  await click(cdp, `.nav-item[data-route="#/folders"]`, '侧栏-文件夹');
  await sleep(1000);
  const dirCount = await ev(cdp, `document.querySelectorAll('.dir').length`);
  check(dirCount > 0, `文件夹页有 ${dirCount} 个目录`);
  if (dirCount > 0) {
    await click(cdp, '.dir', '目录项');
    await sleep(900);
    check(await ev(cdp, `document.querySelectorAll('.crumbs a').length >= 2`), '进入子目录有面包屑');
  }
  await shot(cdp, 'j06-folders.png');

  note('9) 设置页');
  await click(cdp, `.nav-item[data-route="#/settings"]`, '侧栏-设置');
  await sleep(1200);
  const st = await ev(cdp, `({hash: location.hash, blocks: document.querySelectorAll('.block').length, badges: [...document.querySelectorAll('.badge')].map(b=>b.textContent.trim())})`);
  check(st.hash === '#/settings', '设置页路由正确');
  check(st.blocks >= 5, `设置页有 ${st.blocks} 个分区`);
  note('  状态徽标: ' + JSON.stringify(st.badges));
  // t51：音量滑条同理，先滚动到位再量 rect。
  await scrollIntoViewIfNeeded(cdp, '#setVol');
  const volRect = await rect(cdp, '#setVol');
  if (volRect) {
    const x = volRect.x + volRect.w * 0.4;
    await cdp.send('Input.dispatchMouseEvent', { type: 'mousePressed', x, y: volRect.y, button: 'left', clickCount: 1 });
    await cdp.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x, y: volRect.y, button: 'left', clickCount: 1 });
    await sleep(400);
    const v = await ev(cdp, `localStorage.getItem('ty_volume')`);
    check(v !== null, `音量偏好已保存（${v}）`);
  }
  await click(cdp, '#setScan', '设置-立即扫描');
  await sleep(1500);
  check(await ev(cdp, `document.querySelector('#setScanState').textContent.length > 0`), '扫描状态有反馈');
  await shot(cdp, 'j07-settings.png');

  note('10) 在线搜歌');
  await click(cdp, `.nav-item[data-route="#/online"]`, '侧栏-在线搜歌');
  await sleep(900);
  const onlineErr = await ev(cdp, `document.querySelector('.errbox')?.textContent || ''`);
  if (onlineErr) {
    note('  在线服务不可用，跳过搜索: ' + onlineErr.slice(0, 60));
  } else {
    await typeInto(cdp, '#onlineQ', '晴天');
    await click(cdp, '#onlineSearch', '搜索按钮');
    await sleep(30000);
    const rows = await ev(cdp, `document.querySelectorAll('[data-act="odl"]').length`);
    check(rows > 0, `在线搜索有 ${rows} 条结果`);
    if (rows > 0) {
      await click(cdp, '[data-act="odl"]', '第一条-下载');
      await sleep(20000);
      const toastTxt = await ev(cdp, `document.querySelector('#toast').textContent`);
      check(toastTxt.includes('下载'), '下载有反馈：' + toastTxt.slice(0, 40));
    }
    await shot(cdp, 'j08-online.png');
  }

  note('11) 刷新页面：登录态与队列是否还在');
  const before = await ev(cdp, `({q: localStorage.getItem('ty_queue') ? JSON.parse(localStorage.getItem('ty_queue')).q.length : 0})`);
  await cdp.send('Page.reload', { ignoreCache: true });
  await sleep(2500);
  check(await ev(cdp, `!!document.querySelector('#app:not(.hidden)')`), '刷新后仍保持登录');
  const after = await ev(cdp, `({q: localStorage.getItem('ty_queue') ? JSON.parse(localStorage.getItem('ty_queue')).q.length : 0, title: document.querySelector('#pTitle').textContent})`);
  check(after.q === before.q, `队列恢复（${after.q} 首）`);
  note('  刷新后播放器显示: ' + after.title);

  note('12) 移动端：汉堡菜单与侧栏');
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true });
  await cdp.send('Page.reload', { ignoreCache: true });
  await sleep(2200);
  await click(cdp, '#menuBtn', '汉堡按钮');
  await sleep(600);
  check(await ev(cdp, `document.querySelector('.sidebar').classList.contains('open')`), '移动端侧栏打开');
  await shot(cdp, 'j09-mobile-menu.png');
  await click(cdp, `.nav-item[data-route="#/albums"]`, '移动端-专辑');
  await sleep(900);
  check(await ev(cdp, `!document.querySelector('.sidebar').classList.contains('open')`), '点导航后侧栏自动收起');
  check(await ev(cdp, `location.hash === '#/albums'`), '移动端导航生效');
  // 手机上播放键必须还在（之前 CSS 把整个控制区隐藏了）
  const playVisible = await ev(cdp, `(() => {
    const b = document.querySelector('#playBtn');
    const r = b.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && getComputedStyle(b).display !== 'none';
  })()`);
  check(playVisible, '移动端播放键可见');
  if (playVisible) {
    const wasPaused = await ev(cdp, `document.querySelector('#audio').paused`);
    await click(cdp, '#playBtn', '移动端播放键');
    await sleep(800);
    check(await ev(cdp, `document.querySelector('#audio').paused`) !== wasPaused, '移动端播放键可切换播放状态');
  }
  await shot(cdp, 'j10-mobile-albums.png');

  note('13) 控制台与网络异常');
  const consoleErrors = cdp.events
    .filter(e => (e.method === 'Runtime.consoleAPICalled' && e.params.type === 'error') || e.method === 'Runtime.exceptionThrown')
    .map(e => e.method === 'Runtime.exceptionThrown'
      ? e.params.exceptionDetails.text + ' ' + (e.params.exceptionDetails.exception?.description || '')
      : e.params.args.map(a => a.value ?? a.description ?? '').join(' '));
  // ERR_ABORTED 是切歌/刷新时主动取消的请求，属正常；其余才算问题
  const aborted = cdp.events.filter(e => e.method === 'Network.loadingFailed' && e.params.errorText === 'net::ERR_ABORTED').length;
  const failed = cdp.events.filter(e => e.method === 'Network.loadingFailed' && e.params.errorText !== 'net::ERR_ABORTED').map(e => e.params.errorText);
  if (consoleErrors.length) issues.push('控制台错误: ' + JSON.stringify(consoleErrors.slice(0, 5)));
  if (failed.length) issues.push('失败请求: ' + JSON.stringify(failed.slice(0, 5)));
  note('  控制台错误: ' + (consoleErrors.length || '无'));
  note('  失败请求: ' + (failed.length || '无') + '（另有 ' + aborted + ' 个主动取消）');

} catch (e) {
  issues.push('脚本异常: ' + e.message);
  console.error('JOURNEY FAILED:', e.message);
} finally {
  killChrome();
  await sleep(300);
  try { rmSync(profile, { recursive: true, force: true }); } catch { }
}

console.log('\n==== 发现的问题 (' + issues.length + ') ====');
issues.forEach((x, i) => console.log(`${i + 1}. ${x}`));
process.exitCode = issues.length ? 1 : 0;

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
