// 真实用户视角的整站体检：坐标点击/键入/拖动，抓"点不动、状态丢、加载不出、报错"这类问题。
// 用法: node tools/realuser_check.mjs [baseURL]
import { spawn, spawnSync } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const USER = process.env.SY_USER || 'admin';
const PASS = process.env.SY_PASS || 'admin';
const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9226;
const profile = join(tmpdir(), 'tingyu-real-' + Date.now());
const shots = join(process.cwd(), 'shots', 'real');
mkdirSync(shots, { recursive: true });

const chrome = spawn(CHROME, [
  '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--no-default-browser-check', '--disable-gpu', '--hide-scrollbars',
  '--autoplay-policy=no-user-gesture-required', '--window-size=1440,900', '--mute-audio', 'about:blank',
], { stdio: 'ignore' });

const sleep = (ms) => new Promise(r => setTimeout(r, ms));
const results = [];
const rec = (name, ok, detail = '') => {
  results.push({ name, ok, detail });
  console.log(`${ok ? '  ✓' : '  ✗'} ${name}${detail ? ' — ' + detail : ''}`);
};

async function waitVersion() {
  for (let i = 0; i < 80; i++) {
    try { const r = await fetch(`http://127.0.0.1:${PORT}/json/version`); if (r.ok) return await r.json(); } catch { }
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

async function main() {
  const ver = await waitVersion();
  const t = await (await fetch(`http://127.0.0.1:${PORT}/json/new?${encodeURIComponent('about:blank')}`, { method: 'PUT' })).json();
  const cdp = connect(t.webSocketDebuggerUrl);
  await cdp.ready;
  const { send } = cdp;

  const consoleErrors = [];
  const netFails = [];
  await send('Page.enable'); await send('Runtime.enable'); await send('Network.enable'); await send('Log.enable');
  const drain = () => {
    while (cdp.events.length) {
      const e = cdp.events.shift();
      if (e.method === 'Runtime.consoleAPICalled' && e.params.type === 'error')
        consoleErrors.push(e.params.args.map(a => a.value ?? a.description ?? '').join(' ').slice(0, 300));
      if (e.method === 'Runtime.exceptionThrown')
        consoleErrors.push('EXC ' + (e.params.exceptionDetails?.exception?.description || e.params.exceptionDetails?.text || '').slice(0, 300));
      if (e.method === 'Log.entryAdded' && e.params.entry.level === 'error')
        consoleErrors.push('LOG ' + (e.params.entry.text || '').slice(0, 300));
      if (e.method === 'Network.responseReceived') {
        const r = e.params.response;
        if (r.status >= 400 && !/favicon/.test(r.url)) netFails.push(`${r.status} ${r.url.slice(0, 120)}`);
      }
      if (e.method === 'Network.loadingFailed' && !e.params.canceled)
        netFails.push(`FAIL ${e.params.errorText} ${e.params.type}`);
    }
  };
  const ev = async (expression) => {
    const r = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.text + ' ' + (r.exceptionDetails.exception?.description || ''));
    return r.result.value;
  };
  const rect = (sel, idx = 0) => ev(`(() => { const e = document.querySelectorAll(${JSON.stringify(sel)})[${idx}]; if (!e) return null; e.scrollIntoView({block:'center'}); const r = e.getBoundingClientRect(); return {x:r.x+r.width/2, y:r.y+r.height/2, w:r.width, h:r.height}; })()`);
  const mouse = async (x, y, type) => send('Input.dispatchMouseEvent', { type, x, y, button: 'left', buttons: type === 'mouseMoved' ? 0 : 1, clickCount: 1 });
  const clickAt = async (x, y) => { await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y }); await mouse(x, y, 'mousePressed'); await mouse(x, y, 'mouseReleased'); };
  const click = async (sel, idx = 0) => {
    const r = await rect(sel, idx);
    if (!r) throw new Error('找不到元素: ' + sel + '#' + idx);
    await clickAt(r.x, r.y);
    return r;
  };
  const typeInto = async (sel, text) => {
    await click(sel);
    await ev(`(() => { const e = document.querySelector(${JSON.stringify(sel)}); e.value = ''; e.focus(); })()`);
    await send('Input.insertText', { text });
  };
  const press = async (key, code, vk) => {
    await send('Input.dispatchKeyEvent', { type: 'rawKeyDown', key, code, windowsVirtualKeyCode: vk });
    await send('Input.dispatchKeyEvent', { type: 'keyUp', key, code, windowsVirtualKeyCode: vk });
  };
  const shot = async (name) => {
    const r = await send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(join(shots, name + '.png'), Buffer.from(r.data, 'base64'));
  };
  const waitFor = async (expr, ms = 10000, step = 200) => {
    const t0 = Date.now();
    while (Date.now() - t0 < ms) { try { if (await ev(expr)) return true; } catch { } await sleep(step); }
    return false;
  };
  const step = async (name, fn) => {
    drain();
    try { const d = await fn(); rec(name, true, typeof d === 'string' ? d : ''); }
    catch (e) { rec(name, false, String(e.message || e).slice(0, 220)); }
    drain();
  };

  // 原生 confirm 自动接受（下载记录清空等流程会用到）
  const dialogs = [];
  send('Page.setInterceptFileChooserDialog', { enabled: false }).catch(() => { });

  await send('Page.navigate', { url: BASE + '/' });
  await sleep(1500);

  // ---------- 桌面端 ----------
  await step('打开首页出现登录页', async () => {
    if (!(await waitFor(`!document.querySelector('#login').classList.contains('hidden')`, 8000)))
      throw new Error('登录页没出现');
    return 'login 可见';
  });

  await step('错误密码有明确提示', async () => {
    await typeInto('#pw', 'definitely-wrong');
    await click('#loginForm button[type=submit]');
    await sleep(1200);
    const txt = await ev(`(document.querySelector('#loginHint')?.textContent || '') + '|' + (document.querySelector('#toast')?.textContent || '')`);
    if (!/错误|失败|不正确|wrong|401/.test(txt)) throw new Error('提示未体现错误: ' + txt.slice(0, 80));
    return txt.trim().slice(0, 40);
  });

  await step('正确密码登录进入应用', async () => {
    await typeInto('#pw', PASS);
    await click('#loginForm button[type=submit]');
    if (!(await waitFor(`!document.querySelector('#app').classList.contains('hidden')`, 10000)))
      throw new Error('未进入应用');
    const tok = await ev(`localStorage.getItem('ty_token') || ''`);
    if (!tok) throw new Error('token 未落 localStorage');
    return 'token 已保存';
  });

  await step('首页渲染专辑卡片', async () => {
    await waitFor(`document.querySelectorAll('#view .card').length > 0`, 12000);
    const n = await ev(`document.querySelectorAll('#view .card').length`);
    if (!n) throw new Error('首页没有卡片');
    await shot('r01-home');
    return `${n} 张卡片`;
  });

  await step('专辑封面能加载（前 6 张）', async () => {
    const bad = await ev(`(async () => {
      const imgs = [...document.querySelectorAll('#view .card img')].slice(0, 6);
      await new Promise(r => setTimeout(r, 1500));
      return imgs.filter(i => i.complete && i.naturalWidth === 0).map(i => i.src.slice(-40));
    })()`);
    if (bad.length) throw new Error('封面空: ' + bad.join(','));
    const cnt = await ev(`document.querySelectorAll('#view .card img').length`);
    return `${cnt} 张封面 ok`;
  });

  await step('点专辑进入详情并看到曲目', async () => {
    await click('#view .card');
    if (!(await waitFor(`document.querySelectorAll('#view tr[data-id]').length > 0`, 10000)))
      throw new Error('专辑详情没有曲目行');
    await shot('r02-album');
    return `${await ev(`document.querySelectorAll('#view tr[data-id]').length`)} 行`;
  });

  await step('点播放开始出声（进度在走）', async () => {
    await click('#view tr[data-id] [data-act=play]');
    const ok = await waitFor(`(() => { const a = document.querySelector('#audio'); return a && !a.paused && a.currentTime > 0.6; })()`, 12000);
    if (!ok) {
      const st = await ev(`(() => { const a = document.querySelector('#audio'); return {paused:a.paused, t:a.currentTime, src:(a.currentSrc||'').slice(-60), err:a.error && a.error.code}; })()`);
      throw new Error(JSON.stringify(st));
    }
    await sleep(800);
    const info = await ev(`({t: document.querySelector('#pTitle').textContent, cur: document.querySelector('#audio').currentTime.toFixed(1)})`);
    await shot('r03-playing');
    return `${info.t} @${info.cur}s`;
  });

  await step('暂停 / 继续', async () => {
    await click('#playBtn');
    if (!(await waitFor(`document.querySelector('#audio').paused`, 4000))) throw new Error('点暂停没停');
    await click('#playBtn');
    if (!(await waitFor(`!document.querySelector('#audio').paused`, 5000))) throw new Error('点继续没播');
    return '双向 ok';
  });

  await step('点进度条跳到中段', async () => {
    const r = await rect('#seek');
    await clickAt(r.x + r.w * 0.25, r.y);   // range 元素点击位置换算由浏览器处理
    await sleep(1200);
    const p = await ev(`(() => { const a = document.querySelector('#audio'); return {t:a.currentTime, d:a.duration}; })()`);
    if (!p.d) throw new Error('duration 为 0');
    const ratio = p.t / p.d;
    if (ratio < 0.05) throw new Error(`跳转无效 ratio=${ratio.toFixed(3)} t=${p.t.toFixed(1)} d=${p.d.toFixed(1)}`);
    return `跳到 ${(ratio * 100).toFixed(0)}%`;
  });

  await step('下一首 / 上一首', async () => {
    const t1 = await ev(`document.querySelector('#pTitle').textContent`);
    await click('#nextBtn');
    await sleep(1500);
    const t2 = await ev(`document.querySelector('#pTitle').textContent`);
    if (t1 === t2) throw new Error('下一首没换歌: ' + t1);
    await click('#prevBtn');
    await sleep(1500);
    return `${t1} → ${t2}`;
  });

  await step('音量滑杆生效', async () => {
    await ev(`(() => { const v = document.querySelector('#volume'); v.value = 30; v.dispatchEvent(new Event('input', {bubbles:true})); })()`);
    await sleep(400);
    const vol = await ev(`document.querySelector('#audio').volume`);
    if (Math.abs(vol - 0.3) > 0.02) throw new Error('音量未生效: ' + vol);
    return '0.30';
  });

  await step('收藏当前歌曲并出现在收藏页', async () => {
    await click('#favBtn');
    await sleep(900);
    await click('.nav-item[data-route="#/favorites"]');
    if (!(await waitFor(`document.querySelectorAll('#view tr[data-id]').length > 0`, 8000)))
      throw new Error('收藏页为空');
    await shot('r04-favorites');
    return `${await ev(`document.querySelectorAll('#view tr[data-id]').length`)} 首`;
  });

  await step('新建歌单', async () => {
    await click('#newPlaylist');
    await waitFor(`!document.querySelector('#dlg').classList.contains('hidden')`, 4000);
    const hasInput = await ev(`!!document.querySelector('#dlgBody input')`);
    if (!hasInput) throw new Error('弹窗里没有输入框');
    await typeInto('#dlgBody input', '真实用户歌单');
    await click('#dlgOk');
    await sleep(900);
    const names = await ev(`[...document.querySelectorAll('#sidePlaylists *')].map(e=>e.textContent).join('|')`);
    if (!/真实用户歌单/.test(names)) throw new Error('侧栏没有新歌单: ' + names.slice(0, 80));
    return '已建';
  });

  await step('把歌曲加入歌单', async () => {
    await click('.nav-item[data-route="#/tracks"]');
    await waitFor(`document.querySelectorAll('#view tr[data-id]').length > 0`, 8000);
    await click('#view tr[data-id] [data-act=addpl]');
    await waitFor(`!document.querySelector('#dlg').classList.contains('hidden')`, 4000);
    const body = await ev(`document.querySelector('#dlgBody').textContent`);
    // 弹窗可能是列表：点第一个可选项
    const clickable = await ev(`document.querySelectorAll('#dlgBody [data-plid], #dlgBody .row, #dlgBody li, #dlgBody button').length`);
    if (!clickable) throw new Error('加入歌单弹窗没有可选项: ' + body.slice(0, 60));
    await click('#dlgBody [data-plid], #dlgBody .row, #dlgBody li, #dlgBody button');
    await sleep(600);
    if (!(await ev(`document.querySelector('#dlg').classList.contains('hidden')`))) { await click('#dlgOk'); }
    await sleep(900);
    return '已加入';
  });

  await step('打开歌单看到曲目并能播放', async () => {
    const ok = await ev(`(() => { const a = [...document.querySelectorAll('#sidePlaylists a, #sidePlaylists [data-href]')].find(x => /真实用户歌单/.test(x.textContent)); if (!a) return false; a.click(); return true; })()`);
    if (!ok) throw new Error('侧栏点不到歌单');
    if (!(await waitFor(`document.querySelectorAll('#view tr[data-id]').length > 0`, 8000)))
      throw new Error('歌单页没有曲目');
    await click('#view tr[data-id] [data-act=play]');
    if (!(await waitFor(`!document.querySelector('#audio').paused`, 8000))) throw new Error('歌单曲目播不了');
    await shot('r05-playlist');
    return '播放 ok';
  });

  await step('搜索框搜歌手', async () => {
    await typeInto('#searchInput', '周杰伦');
    await press('Enter', 'Enter', 13);
    if (!(await waitFor(`document.querySelectorAll('#view tr[data-id], #view .card').length > 0`, 10000)))
      throw new Error('搜索结果为空');
    await shot('r06-search');
    return `${await ev(`document.querySelectorAll('#view tr[data-id], #view .card').length`)} 条`;
  });

  await step('文件夹浏览能进子目录', async () => {
    await click('.nav-item[data-route="#/folders"]');
    await waitFor(`document.querySelectorAll('#view .dir').length > 0`, 8000);
    const n = await ev(`document.querySelectorAll('#view .dir').length`);
    await click('#view .dir');
    await sleep(900);
    const inside = await ev(`document.querySelectorAll('#view .dir, #view tr[data-id]').length`);
    if (!inside) throw new Error('子目录为空');
    return `${n} 个根目录 → 进入后有 ${inside} 项`;
  });

  await step('在线搜歌有结果', async () => {
    await click('.nav-item[data-route="#/online"]');
    await waitFor(`!!document.querySelector('#onlineQ')`, 8000);
    await typeInto('#onlineQ', '晴天 周杰伦');
    await click('#onlineSearch');
    const ok = await waitFor(`document.querySelectorAll('#onlineList tr').length > 0`, 45000);
    const status = await ev(`document.querySelector('#onlineStatus')?.textContent || ''`);
    if (!ok) throw new Error('无结果 status=' + status.slice(0, 100));
    await shot('r07-online');
    return `${await ev(`document.querySelectorAll('#onlineList tr').length`)} 行 · ${status.slice(0, 40)}`;
  });

  await step('在线试听能播放', async () => {
    const hasPreview = await ev(`document.querySelectorAll('#onlineList tr [data-act=preview], #onlineList tr .pv').length`);
    if (!hasPreview) throw new Error('结果行没有试听入口');
    await click('#onlineList tr [data-act=preview], #onlineList tr .pv');
    const ok = await waitFor(`(() => { const a = document.querySelector('#audio'); return a && !a.paused; })()`, 15000);
    if (!ok) throw new Error('试听没播起来');
    return '播放中';
  });

  await step('设置页能打开且在线状态可见', async () => {
    await click('.nav-item[data-route="#/settings"]');
    await waitFor(`document.querySelectorAll('#view .row').length > 0`, 8000);
    const txt = await ev(`document.querySelector('#view').textContent`);
    await shot('r08-settings');
    if (!/在线|musicdl|ffmpeg/.test(txt)) throw new Error('设置页信息缺失');
    return /在线/.test(txt) ? '在线服务可见' : '设置可见';
  });

  await step('刷新后仍保持登录且恢复上次页面', async () => {
    const before = await ev(`location.hash`);
    await send('Page.reload', { ignoreCache: false });
    await sleep(2500);
    if (!(await waitFor(`!document.querySelector('#app').classList.contains('hidden')`, 12000)))
      throw new Error('刷新后掉登录');
    const after = await ev(`location.hash`);
    if (before !== after) throw new Error(`路由丢失 ${before} → ${after}`);
    return after;
  });

  // ---------- 移动端 ----------
  await step('移动端 390x844 无横向溢出', async () => {
    await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 3, mobile: true });
    await send('Page.reload', {});
    await sleep(2500);
    await waitFor(`!document.querySelector('#app').classList.contains('hidden')`, 12000);
    const over = await ev(`({sw: document.documentElement.scrollWidth, iw: window.innerWidth})`);
    await shot('r09-mobile');
    if (over.sw > over.iw + 1) throw new Error(`横向溢出 ${over.sw} > ${over.iw}`);
    return `${over.sw}/${over.iw}`;
  });

  await step('移动端汉堡菜单能打开侧栏', async () => {
    const vis = await ev(`getComputedStyle(document.querySelector('#menuBtn')).display !== 'none'`);
    if (!vis) throw new Error('菜单按钮不可见');
    await click('#menuBtn');
    await sleep(600);
    const opened = await ev(`document.querySelector('.sidebar').getBoundingClientRect().left >= -1`);
    await shot('r10-mobile-menu');
    if (!opened) throw new Error('侧栏没滑出');
    return '侧栏已打开';
  });

  await step('移动端能进专辑并播放', async () => {
    await click('#menuBtn'); await sleep(400);
    await click('.nav-item[data-route="#/albums"]');
    await waitFor(`document.querySelectorAll('#view .card').length > 0`, 10000);
    await click('#view .card');
    await waitFor(`document.querySelectorAll('#view tr[data-id]').length > 0`, 10000);
    await click('#view tr[data-id] [data-act=play]');
    if (!(await waitFor(`!document.querySelector('#audio').paused`, 12000))) throw new Error('移动端播放失败');
    await shot('r11-mobile-play');
    return '播放 ok';
  });

  await step('移动端在线搜歌页可用', async () => {
    await click('#menuBtn'); await sleep(400);
    await click('.nav-item[data-route="#/online"]');
    await waitFor(`!!document.querySelector('#onlineQ')`, 8000);
    const over = await ev(`({sw: document.documentElement.scrollWidth, iw: window.innerWidth})`);
    if (over.sw > over.iw + 1) throw new Error(`在线页横向溢出 ${over.sw}`);
    return 'ok';
  });

  drain();
  await shot('r12-end');

  // ---------- 汇总 ----------
  const bad = results.filter(r => !r.ok);
  console.log('\n=== 结果汇总 ===');
  console.log(`通过 ${results.length - bad.length}/${results.length}`);
  if (bad.length) { console.log('失败项：'); bad.forEach(b => console.log(' - ' + b.name + ' :: ' + b.detail)); }
  const uniqConsole = [...new Set(consoleErrors)].slice(0, 15);
  const uniqNet = [...new Set(netFails)].slice(0, 15);
  console.log('\n控制台错误 ' + consoleErrors.length + '：'); uniqConsole.forEach(x => console.log('  · ' + x));
  console.log('网络异常 ' + netFails.length + '：'); uniqNet.forEach(x => console.log('  · ' + x));
  writeFileSync(join(shots, 'report.json'), JSON.stringify({ results, consoleErrors: uniqConsole, netFails: uniqNet }, null, 2));
  killChrome();
  // t52：失败已收集（bad）必须反映到退出码。原为无条件 process.exit(0)，
  // 即 bad.length > 0 也报绿灯（空转绿灯）。断言与阈值一律不改：
  // 仍然只按 bad.length 判定，控制台错误 / 网络异常依旧只打印、不参与判定。
  process.exit(bad.length > 0 ? 1 : 0);
}

main().catch(e => { console.error('FATAL', e); killChrome(); process.exit(1); });

// t51：清理必须定向 —— 只杀本脚本自己拉起的 chrome：先按 spawn 出来的 PID 杀整棵进程树，
// 再兜底清掉命令行里带本脚本独有 --user-data-dir=<完整路径> 的残留进程，逐个按 PID 杀树。
// 绝不按 chrome.exe 进程名批量 taskkill，也不按 profile 名模糊匹配（t37 实测误杀 9222/9253/9254）。
// 注意：main() 末尾的退出码已由 t52 修正为 process.exit(bad.length > 0 ? 1 : 0)
// （原为无条件 process.exit(0)，bad.length > 0 也绿灯）；断言语义与阈值未改动。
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
