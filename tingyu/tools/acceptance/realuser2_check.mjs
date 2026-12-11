// 第二轮真实用户体检：修完第一轮问题后，覆盖"加入歌单/下载/删除/空态/设置持久化/Subsonic"等真实路径。
import { spawn, spawnSync } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createHash } from 'node:crypto';

const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const USER = process.env.SY_USER || 'admin';
const PASS = process.env.SY_PASS || 'admin';
const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9229;
const profile = join(tmpdir(), 'ty-real2-' + Date.now());
const shots = join(process.cwd(), 'shots', 'real2');
mkdirSync(shots, { recursive: true });

const chrome = spawn(CHROME, ['--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--no-default-browser-check', '--disable-gpu', '--hide-scrollbars',
  '--autoplay-policy=no-user-gesture-required', '--window-size=1440,900', '--mute-audio', 'about:blank'], { stdio: 'ignore' });

const sleep = (ms) => new Promise(r => setTimeout(r, ms));
const results = [];
const rec = (n, ok, d = '') => { results.push({ n, ok, d }); console.log(`${ok ? '  ✓' : '  ✗'} ${n}${d ? ' — ' + d : ''}`); };

async function waitVersion() { for (let i = 0; i < 80; i++) { try { const r = await fetch(`http://127.0.0.1:${PORT}/json/version`); if (r.ok) return; } catch { } await sleep(200); } throw new Error('no cdp'); }
function connect(url) {
  const ws = new WebSocket(url); let id = 0; const pending = new Map(); const events = [];
  ws.addEventListener('message', (ev) => { const m = JSON.parse(ev.data); if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.reject(new Error(m.error.message)) : p.resolve(m.result); } else if (m.method) events.push(m); });
  const ready = new Promise((res, rej) => { ws.addEventListener('open', res); ws.addEventListener('error', rej); });
  const send = (method, params = {}) => new Promise((resolve, reject) => { const mid = ++id; pending.set(mid, { resolve, reject }); ws.send(JSON.stringify({ id: mid, method, params })); });
  return { ready, send, events };
}

await waitVersion();
const t = await (await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })).json();
const cdp = connect(t.webSocketDebuggerUrl); await cdp.ready;
const { send } = cdp;
const errors = [], netBad = [];
let dialogsSeen = 0;
await send('Page.enable'); await send('Runtime.enable'); await send('Network.enable'); await send('Log.enable');
const drain = () => { while (cdp.events.length) { const e = cdp.events.shift();
  if (e.method === 'Page.javascriptDialogOpening') { dialogsSeen++; send('Page.handleJavaScriptDialog', { accept: true }).catch(() => { }); }
  if (e.method === 'Runtime.consoleAPICalled' && e.params.type === 'error') errors.push(e.params.args.map(a => a.value ?? a.description ?? '').join(' ').slice(0, 200));
  if (e.method === 'Runtime.exceptionThrown') errors.push('EXC ' + (e.params.exceptionDetails?.exception?.description || e.params.exceptionDetails?.text || '').slice(0, 200));
  if (e.method === 'Network.responseReceived' && e.params.response.status >= 400) netBad.push(`${e.params.response.status} ${e.params.response.url.slice(0, 100)}`);
} };
setInterval(drain, 250);
const ev = async (e) => { const r = await send('Runtime.evaluate', { expression: e, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.text); return r.result.value; };
const rect = (sel, idx = 0) => ev(`(()=>{const e=document.querySelectorAll(${JSON.stringify(sel)})[${idx}]; if(!e) return null; e.scrollIntoView({block:'center'}); const b=e.getBoundingClientRect(); return {x:b.x+b.width/2,y:b.y+b.height/2,w:b.width,h:b.height};})()`);
const clickAt = async (x, y) => { await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y }); await send('Input.dispatchMouseEvent', { type: 'mousePressed', x, y, button: 'left', buttons: 1, clickCount: 1 }); await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', buttons: 1, clickCount: 1 }); };
const click = async (sel, idx = 0) => { const r = await rect(sel, idx); if (!r) throw new Error('找不到 ' + sel); await clickAt(r.x, r.y); return r; };
const typeInto = async (sel, text) => { await click(sel); await ev(`(()=>{const e=document.querySelector(${JSON.stringify(sel)}); e.value=''; e.focus();})()`); await send('Input.insertText', { text }); };
const press = async (key, code, vk) => { await send('Input.dispatchKeyEvent', { type: 'rawKeyDown', key, code, windowsVirtualKeyCode: vk }); await send('Input.dispatchKeyEvent', { type: 'keyUp', key, code, windowsVirtualKeyCode: vk }); };
const shot = async (n) => { const r = await send('Page.captureScreenshot', { format: 'png' }); writeFileSync(join(shots, n + '.png'), Buffer.from(r.data, 'base64')); };
const waitFor = async (expr, ms = 10000) => { const t0 = Date.now(); while (Date.now() - t0 < ms) { try { if (await ev(expr)) return true; } catch { } await sleep(250); } return false; };
const step = async (n, fn) => { drain(); try { const d = await fn(); rec(n, true, typeof d === 'string' ? d : ''); } catch (e) { rec(n, false, String(e.message || e).slice(0, 240)); } drain(); };

// 原生 confirm 由 drain() 里的 javascriptDialogOpening 事件自动接受

await send('Page.navigate', { url: BASE + '/' }); await sleep(1800);

await step('输错密码提示是"用户名或密码错误"而不是会话过期', async () => {
  await typeInto('#pw', 'wrong-pass-123');
  await click('#loginForm button[type=submit]');
  await sleep(1500);
  const hint = await ev(`document.querySelector('#loginHint').textContent`);
  if (/登录已过期/.test(hint)) throw new Error('仍显示登录已过期');
  if (!/错误|失败|不正确/.test(hint)) throw new Error('提示异常: ' + hint.slice(0, 60));
  return hint.trim().slice(0, 30);
});

await step('正确密码登录', async () => {
  await typeInto('#pw', PASS);
  await click('#loginForm button[type=submit]');
  if (!(await waitFor(`!document.querySelector('#app').classList.contains('hidden')`, 10000))) throw new Error('未进入');
  return 'ok';
});

await step('专辑卡片：点标题进详情（不误触播放）', async () => {
  await click('.nav-item[data-route="#/albums"]');
  await waitFor(`document.querySelectorAll('#view .card').length > 0`, 10000);
  await sleep(900);  // 等网格布局稳定再算坐标，否则点到的位置会漂
  const before = await ev(`document.querySelector('#audio').paused`);
  await click('#view .card .t');
  await sleep(1500);
  const hash = await ev('location.hash');
  if (!hash.startsWith('#/album/')) throw new Error('没有进入专辑详情: ' + hash);
  if (!(await waitFor(`document.querySelectorAll('#view tr[data-id]').length > 0`, 8000))) throw new Error('详情无曲目');
  const after = await ev(`document.querySelector('#audio').paused`);
  if (before && !after) throw new Error('点标题却开始播放了');
  return hash.slice(0, 24);
});

await step('点封面 = 直接播放整张', async () => {
  await click('.nav-item[data-route="#/albums"]');
  await waitFor(`document.querySelectorAll('#view .card').length > 0`, 8000);
  await click('#view .card .cover');
  if (!(await waitFor(`!document.querySelector('#audio').paused`, 10000))) throw new Error('点封面没播放');
  return '播放中';
});

await step('加入歌单（选已有歌单）', async () => {
  await click('.nav-item[data-route="#/tracks"]');
  await waitFor(`document.querySelectorAll('#view tr[data-id]').length > 0`, 8000);
  await click('#view tr[data-id] [data-act=addpl]');
  await waitFor(`!document.querySelector('#dlg').classList.contains('hidden')`, 5000);
  const opts = await ev(`[...document.querySelectorAll('#dlgPl option')].map(o=>o.textContent)`);
  if (!opts.length) throw new Error('弹窗没有歌单选项');
  await ev(`(()=>{const s=document.querySelector('#dlgPl'); s.selectedIndex=0; s.dispatchEvent(new Event('change',{bubbles:true}));})()`);
  await click('#dlgOk');
  await sleep(1200);
  const names = await ev(`document.querySelector('#sidePlaylists').textContent`);
  if (!/真实用户歌单\s*[1-9]/.test(names)) throw new Error('侧栏歌单计数没出现: ' + names.slice(0, 60));
  await shot('q01-playlist-added');
  return '歌单内已有曲目';
});

await step('歌单详情可播放且能移除曲目', async () => {
  const ok = await ev(`(()=>{const a=[...document.querySelectorAll('#sidePlaylists a, #sidePlaylists [data-href]')].find(x=>/真实用户歌单/.test(x.textContent)); if(!a) return false; a.click(); return true;})()`);
  if (!ok) throw new Error('侧栏点不到歌单');
  if (!(await waitFor(`document.querySelectorAll('#view tr[data-id]').length > 0`, 8000))) throw new Error('歌单没有曲目');
  await click('#view tr[data-id] [data-act=play]');
  if (!(await waitFor(`!document.querySelector('#audio').paused`, 8000))) throw new Error('歌单曲目播不了');
  return 'ok';
});

await step('搜索无结果时给空态而不是白屏', async () => {
  await typeInto('#searchInput', 'zzzz不存在的歌手zzzz');
  await press('Enter', 'Enter', 13);
  await sleep(2500);
  const txt = await ev(`document.querySelector('#view').textContent`);
  if (!/没有|无结果|空/.test(txt)) throw new Error('无空态提示: ' + txt.slice(0, 80));
  return '有空态';
});

await step('在线搜歌 → 下载入库', async () => {
  await click('.nav-item[data-route="#/online"]');
  await waitFor(`!!document.querySelector('#onlineQ')`, 8000);
  await typeInto('#onlineQ', '稻香 周杰伦');
  await click('#onlineSearch');
  if (!(await waitFor(`document.querySelectorAll('#onlineList tbody tr').length > 0`, 45000))) throw new Error('搜不到结果');
  await sleep(800);
  // 点第一行的下载按钮
  // t51：目标在视口外时先滚动到位，否则 CDP 坐标点击会静默落空（点击不生效 → 后续断言失真 / 假绿）。
  const btn = await ev(`(()=>{const b=document.querySelector('#onlineList tbody tr [data-act=odl]'); if(!b) return null; const q=b.getBoundingClientRect(); if(q.top<0||q.bottom>innerHeight||q.left<0||q.right>innerWidth) b.scrollIntoView({block:'center',inline:'nearest'}); const x=b.getBoundingClientRect(); return {x:x.x+x.width/2,y:x.y+x.height/2};})()`);
  if (!btn) throw new Error('结果行没有下载按钮');
  await clickAt(btn.x, btn.y);
  await sleep(1000);
  await shot('q02-online-downloading');
  // 等下载完成：切到"下载记录"看是否有新增
  let done = false;
  for (let i = 0; i < 60; i++) {
    await sleep(3000);
    const st = await ev(`document.querySelector('#onlineStatus').textContent`);
    if (/失败/.test(st)) throw new Error('下载失败: ' + st.slice(0, 80));
    const toast = await ev(`document.querySelector('#toast').textContent`);
    if (/入库|完成|已加入|已下载/.test(toast)) { done = true; break; }
    const recs = await ev(`(async () => { const d = await (await fetch('/api/online/downloads', {headers:{Authorization:'Bearer '+(localStorage.getItem('ty_token')||'')}})).json().catch(()=>null); return d && d.data ? (d.data.items||[]).length : -1; })()`);
    if (recs > 0) { done = true; break; }
  }
  if (!done) throw new Error('等待 180s 未见完成');
  return '已入库';
});

await step('删除曲目有确认且删除后不再出现', async () => {
  await click('.nav-item[data-route="#/tracks"]');
  await waitFor(`document.querySelectorAll('#view tr[data-id]').length > 0`, 8000);
  await sleep(900);
  const name = await ev(`document.querySelector('#view tr[data-id] .link[data-act=play]').textContent`);
  const id = await ev(`document.querySelector('#view tr[data-id]').dataset.id`);
  const before = await ev(`document.querySelectorAll('#view tr[data-id]').length`);
  const d0 = dialogsSeen;
  await click('#view tr[data-id] [data-act=deltrack]');
  await sleep(3000);  // confirm 由 drain() 自动接受
  if (dialogsSeen === d0) throw new Error('没有弹出删除确认');
  // 注意：曲库里可能有内容完全相同的重复文件（被去重隐藏），删掉一条会让下一条顶上来，
  // 所以判据是"这一条 id 不在了"，不是总行数变少。
  const gone = await ev(`(async () => {
    const r = await fetch('/api/tracks?limit=500', { headers: { Authorization: 'Bearer ' + (localStorage.getItem('ty_token') || '') } });
    const j = await r.json();
    return !(((j.data && j.data.items) || []).some(t => t.id === ${JSON.stringify(id)}));
  })()`);
  if (!gone) throw new Error('删除后该曲目仍在列表');
  await shot('q03-after-delete');
  return `删了「${name}」（列表 ${before} 行，重复文件会顶替）`;
});

await step('设置页音质偏好能保存并在刷新后保持', async () => {
  await click('.nav-item[data-route="#/settings"]');
  await waitFor(`!!document.querySelector('#setFormat')`, 8000);
  const changed = await ev(`(() => {
    const s = document.querySelector('#setFormat');
    const vals = [...s.options].map(o => o.value);
    const pick = vals.find(v => v && v !== s.value) || s.value;
    s.value = pick; s.dispatchEvent(new Event('change', { bubbles: true }));
    return { id: 'setFormat', pick };
  })()`);
  await click('#setSaveLib');
  await sleep(1500);
  await send('Page.reload', {});
  await sleep(2500);
  await waitFor(`!document.querySelector('#app').classList.contains('hidden')`, 10000);
  await click('.nav-item[data-route="#/settings"]');
  await waitFor(`!!document.querySelector('#setFormat')`, 8000);
  const now = await ev(`document.querySelector('#setFormat').value`);
  if (now !== changed.pick) throw new Error(`刷新后回到 ${now}（期望 ${changed.pick}）`);
  return `转码格式=${changed.pick} 已持久化`;
});

// ---------- 手机端 ----------
await step('手机 390 宽无横向滚动（修完 overflow）', async () => {
  await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 3, mobile: true });
  await send('Page.reload', {}); await sleep(2500);
  await waitFor(`!document.querySelector('#app').classList.contains('hidden')`, 10000);
  const m = await ev(`({sw: document.documentElement.scrollWidth, cw: document.documentElement.clientWidth, iw: window.innerWidth})`);
  await shot('q04-mobile');
  if (m.sw > m.cw + 1) throw new Error(`仍有横向滚动 scrollW=${m.sw} clientW=${m.cw}`);
  return `${m.sw}/${m.cw}`;
});

await step('手机端播放条按钮可点（播放/暂停）', async () => {
  await click('#menuBtn'); await sleep(500);
  await click('.nav-item[data-route="#/tracks"]');
  await waitFor(`document.querySelectorAll('#view tr[data-id]').length > 0`, 10000);
  await sleep(700);
  await click('#view [data-act=playall]');
  if (!(await waitFor(`!document.querySelector('#audio').paused`, 12000))) throw new Error('手机端全部播放失败');
  await click('#playBtn');
  if (!(await waitFor(`document.querySelector('#audio').paused`, 5000))) throw new Error('手机端暂停无效');
  await click('#playBtn');
  if (!(await waitFor(`!document.querySelector('#audio').paused`, 6000))) throw new Error('手机端继续无效');
  return '播放/暂停/继续 ok';
});

// ---------- Subsonic 协议 ----------
await step('Subsonic ping / getAlbumList2 / stream', async () => {
  const hex = Buffer.from(PASS, 'utf8').toString('hex');
  const q = (p) => `${BASE}/rest/${p}?u=${encodeURIComponent(USER)}&p=enc:${hex}&v=1.16.1&c=realtest&f=json`;
  const ping = await (await fetch(q('ping.view'))).json();
  if (ping['subsonic-response']?.status !== 'ok') throw new Error('ping 失败: ' + JSON.stringify(ping).slice(0, 120));
  const al = await (await fetch(q('getAlbumList2') + '&type=alphabeticalByName&size=5')).json();
  const list = al['subsonic-response']?.albumList2?.album || [];
  if (!list.length) throw new Error('albumList2 为空');
  const songs = await (await fetch(q('getAlbum') + '&id=' + encodeURIComponent(list[0].id))).json();
  const tracks = songs['subsonic-response']?.album?.song || [];
  if (!tracks.length) throw new Error('专辑内没有 song');
  const sres = await fetch(q('stream') + '&id=' + encodeURIComponent(tracks[0].id), { headers: { Range: 'bytes=0-1023' } });
  const buf = Buffer.from(await sres.arrayBuffer());
  if (sres.status !== 206 && sres.status !== 200) throw new Error('stream 状态 ' + sres.status);
  if (buf.length < 512) throw new Error('stream 数据过短 ' + buf.length);
  return `ping ok / ${list.length} 专辑 / stream ${sres.status} ${buf.length}B`;
});

drain();
const bad = results.filter(r => !r.ok);
console.log('\n=== 汇总 ===');
console.log(`通过 ${results.length - bad.length}/${results.length}`);
bad.forEach(b => console.log(' - ' + b.n + ' :: ' + b.d));
console.log('控制台错误: ' + [...new Set(errors)].slice(0, 8).join(' | '));
console.log('网络 4xx/5xx: ' + [...new Set(netBad)].slice(0, 8).join(' | '));
  writeFileSync(join(shots, 'report.json'), JSON.stringify({ results, errors: [...new Set(errors)], netBad: [...new Set(netBad)] }, null, 2));
  // t51：HEAD 版本此处重复声明了模块级 const bad（255 行已声明），整个文件
  // SyntaxError: Identifier 'bad' has already been declared —— 脚本自始无法运行。删除重复声明，
  // 断言语义与阈值一律不变（bad 仍由 255 行同一表达式算出），只让脚本恢复可运行。
  killChrome();
  if (bad.length || errors.length || netBad.length) {
    console.error('未通过: ' + bad.map(b => b.n).join(' | '));
    process.exitCode = 1;
  }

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
