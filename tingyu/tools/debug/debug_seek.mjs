// 进度条点击映射探针（桌面 + 手机）
import { spawn, spawnSync } from 'node:child_process';
import { join } from 'node:path';
import { tmpdir } from 'node:os';

const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const PASS = process.env.SY_PASS || 'admin';
const MODE = process.argv[3] || '';
const MOBILE = MODE.startsWith('mobile');
const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = MOBILE ? 9233 : 9232;
const profile = join(tmpdir(), 'ty-seek-' + Date.now());
const chrome = spawn(CHROME, ['--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--disable-gpu', '--autoplay-policy=no-user-gesture-required', '--window-size=1440,900', '--mute-audio', 'about:blank'], { stdio: 'ignore' });
const sleep = (ms) => new Promise(r => setTimeout(r, ms));
// t52：观测失败必须反映到退出码（原脚本无论观测是否完成都 process.exit(0)，空转绿灯）。
// 只记录「观测对象缺失 / 观测未完成」，不新增阈值断言，已打印的输出保持原样。
const fails = [];
async function waitVer() { for (let i = 0; i < 80; i++) { try { const r = await fetch(`http://127.0.0.1:${PORT}/json/version`); if (r.ok) return; } catch { } await sleep(200); } throw new Error('no cdp'); }
function connect(url) {
  const ws = new WebSocket(url); let id = 0; const pending = new Map();
  ws.addEventListener('message', (ev) => { const m = JSON.parse(ev.data); if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.reject(new Error(m.error.message)) : p.resolve(m.result); } });
  const ready = new Promise((res, rej) => { ws.addEventListener('open', res); ws.addEventListener('error', rej); });
  const send = (method, params = {}) => new Promise((resolve, reject) => { const mid = ++id; pending.set(mid, { resolve, reject }); ws.send(JSON.stringify({ id: mid, method, params })); });
  return { ready, send };
}
await waitVer();
const t = await (await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })).json();
const { ready, send } = connect(t.webSocketDebuggerUrl); await ready;
await send('Page.enable'); await send('Runtime.enable');
const ev = async (e) => { const r = await send('Runtime.evaluate', { expression: e, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.text); return r.result.value; };
if (MOBILE) await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 3, mobile: MODE === 'mobile' });
await send('Page.navigate', { url: BASE + '/' }); await sleep(2000);
await ev(`(()=>{document.querySelector('#pw').value='${PASS}';})()`);
// t51：目标在视口外时先滚动到位，否则 CDP 坐标点击会静默落空。
const b = await ev(`(()=>{const e=document.querySelector('#loginForm button[type=submit]'); const q=e.getBoundingClientRect(); if(q.top<0||q.bottom>innerHeight||q.left<0||q.right>innerWidth) e.scrollIntoView({block:'center',inline:'nearest'}); const r=e.getBoundingClientRect(); return {x:r.x+r.width/2,y:r.y+r.height/2};})()`);
await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: b.x, y: b.y, button: 'left', buttons: 1, clickCount: 1 });
await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: b.x, y: b.y, button: 'left', buttons: 1, clickCount: 1 });
await sleep(3000);

// 播放一首：走 #/tracks 第一行
await ev(`location.hash='#/tracks'`); await sleep(1500);
// t51：目标在视口外时先滚动到位，否则 CDP 坐标点击会静默落空。
const pb = await ev(`(()=>{const e=document.querySelector('#view tr[data-id] [data-act=play]'); const q=e.getBoundingClientRect(); if(q.top<0||q.bottom>innerHeight||q.left<0||q.right>innerWidth) e.scrollIntoView({block:'center',inline:'nearest'}); const r=e.getBoundingClientRect(); return {x:r.x+r.width/2,y:r.y+r.height/2};})()`);
await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: pb.x, y: pb.y, button: 'left', buttons: 1, clickCount: 1 });
await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: pb.x, y: pb.y, button: 'left', buttons: 1, clickCount: 1 });
await sleep(3000);
const playing = await ev(`({t: document.querySelector('#audio').currentTime, d: document.querySelector('#audio').duration, seekVal: document.querySelector('#seek').value})`);
console.log('playing:', playing);
if (!playing || !Number.isFinite(playing.d)) fails.push('音频时长无效（duration 非有限数），进度映射无法观测');

// t51：进度条在视口外时先滚动到位，否则 CDP 坐标点击会静默落空。
const box = await ev(`(()=>{const e=document.querySelector('#seek'); const q=e.getBoundingClientRect(); if(q.top<0||q.bottom>innerHeight||q.left<0||q.right>innerWidth) e.scrollIntoView({block:'center',inline:'nearest'}); const r=e.getBoundingClientRect(); return {x:r.x, y:r.y, w:r.width, h:r.height};})()`);
console.log('seek box:', box);
if (!box || !(box.w > 0)) fails.push('#seek 宽度为 0，无法点击');
for (const frac of [0.8, 0.5]) {
  const x = box.x + box.w * frac, y = box.y + box.h / 2;
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y });
  await send('Input.dispatchMouseEvent', { type: 'mousePressed', x, y, button: 'left', buttons: 1, clickCount: 1 });
  await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', buttons: 1, clickCount: 1 });
  await sleep(1200);
  const st = await ev(`(()=>{const a=document.querySelector('#audio'); return {seekVal: document.querySelector('#seek').value, t: a.currentTime, d: a.duration, ratio: a.duration? a.currentTime/a.duration : null};})()`);
  console.log(`click@${frac}:`, st);
  if (!st || !Number.isFinite(st.ratio)) fails.push(`点击 ${frac} 后 ratio 无效（无法观测进度映射）`);
}
killChrome();
if (fails.length) { console.error('观测未完成 ' + fails.length + ' 项：'); fails.forEach(f => console.error(' - ' + f)); }
process.exit(fails.length ? 1 : 0);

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
