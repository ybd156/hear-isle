// 进度条点击映射探针（桌面 + 手机）
import { spawn } from 'node:child_process';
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
const b = await ev(`(()=>{const e=document.querySelector('#loginForm button[type=submit]'); const r=e.getBoundingClientRect(); return {x:r.x+r.width/2,y:r.y+r.height/2};})()`);
await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: b.x, y: b.y, button: 'left', buttons: 1, clickCount: 1 });
await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: b.x, y: b.y, button: 'left', buttons: 1, clickCount: 1 });
await sleep(3000);

// 播放一首：走 #/tracks 第一行
await ev(`location.hash='#/tracks'`); await sleep(1500);
const pb = await ev(`(()=>{const e=document.querySelector('#view tr[data-id] [data-act=play]'); const r=e.getBoundingClientRect(); return {x:r.x+r.width/2,y:r.y+r.height/2};})()`);
await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: pb.x, y: pb.y, button: 'left', buttons: 1, clickCount: 1 });
await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: pb.x, y: pb.y, button: 'left', buttons: 1, clickCount: 1 });
await sleep(3000);
console.log('playing:', await ev(`({t: document.querySelector('#audio').currentTime, d: document.querySelector('#audio').duration, seekVal: document.querySelector('#seek').value})`));

const box = await ev(`(()=>{const e=document.querySelector('#seek'); const r=e.getBoundingClientRect(); return {x:r.x, y:r.y, w:r.width, h:r.height};})()`);
console.log('seek box:', box);
for (const frac of [0.8, 0.5]) {
  const x = box.x + box.w * frac, y = box.y + box.h / 2;
  await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y });
  await send('Input.dispatchMouseEvent', { type: 'mousePressed', x, y, button: 'left', buttons: 1, clickCount: 1 });
  await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', buttons: 1, clickCount: 1 });
  await sleep(1200);
  const st = await ev(`(()=>{const a=document.querySelector('#audio'); return {seekVal: document.querySelector('#seek').value, t: a.currentTime, d: a.duration, ratio: a.duration? a.currentTime/a.duration : null};})()`);
  console.log(`click@${frac}:`, st);
}
chrome.kill(); process.exit(0);
