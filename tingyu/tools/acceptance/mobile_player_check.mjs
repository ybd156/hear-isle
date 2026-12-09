// 手机端播放条专项：上一首/下一首/进度条是否真的可点可用
import { spawn } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const PASS = process.env.SY_PASS || 'admin';
const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9231;
const profile = join(tmpdir(), 'ty-mp-' + Date.now());
const shots = join(process.cwd(), 'shots', 'mobile'); mkdirSync(shots, { recursive: true });
const chrome = spawn(CHROME, ['--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--disable-gpu', '--autoplay-policy=no-user-gesture-required', '--mute-audio', 'about:blank'], { stdio: 'ignore' });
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
const rect = (sel) => ev(`(()=>{const e=document.querySelector(${JSON.stringify(sel)}); if(!e) return null; const b=e.getBoundingClientRect(); const cs=getComputedStyle(e); return {x:b.x+b.width/2,y:b.y+b.height/2,w:b.width,h:b.height,vis: cs.display!=='none'&&cs.visibility!=='hidden'&&b.width>0};})()`);
const tap = async (sel) => { const r = await rect(sel); if (!r || !r.vis) throw new Error('不可见: ' + sel); await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: r.x, y: r.y }); await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: r.x, y: r.y, button: 'left', buttons: 1, clickCount: 1 }); await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: r.x, y: r.y, button: 'left', buttons: 1, clickCount: 1 }); return r; };
const waitFor = async (expr, ms = 10000) => { const t0 = Date.now(); while (Date.now() - t0 < ms) { try { if (await ev(expr)) return true; } catch { } await sleep(250); } return false; };
const shot = async (n) => { const r = await send('Page.captureScreenshot', { format: 'png' }); writeFileSync(join(shots, n + '.png'), Buffer.from(r.data, 'base64')); };
const out = [];
const ok = (n, d = '') => { out.push([true, n, d]); console.log('  ✓ ' + n + (d ? ' — ' + d : '')); };
const no = (n, d = '') => { out.push([false, n, d]); console.log('  ✗ ' + n + (d ? ' — ' + d : '')); };

await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 3, mobile: true });
await send('Page.navigate', { url: BASE + '/' }); await sleep(2000);
await ev(`(()=>{document.querySelector('#pw').value='${PASS}';})()`);
await tap('#loginForm button[type=submit]');
await waitFor(`!document.querySelector('#app').classList.contains('hidden')`, 12000);

// 进专辑并播放
await tap('#menuBtn'); await sleep(500);
await tap('.nav-item[data-route="#/tracks"]');
await waitFor(`document.querySelectorAll('#view tr[data-id]').length > 0`, 10000);
await sleep(700);
await tap('#view [data-act=playall]');
const playing = await waitFor(`!document.querySelector('#audio').paused`, 12000);
playing ? ok('点封面开始播放') : no('点封面开始播放');
await sleep(800);

// 控件可见性
const prev = await rect('#prevBtn'), next = await rect('#nextBtn'), seek = await rect('#seek'), play = await rect('#playBtn');
(prev?.vis ? ok : no)('手机端显示上一首按钮', prev ? `${Math.round(prev.w)}x${Math.round(prev.h)}` : 'null');
(next?.vis ? ok : no)('手机端显示下一首按钮', next ? `${Math.round(next.w)}x${Math.round(next.h)}` : 'null');
(seek?.vis ? ok : no)('手机端显示进度条', seek ? `${Math.round(seek.w)}x${Math.round(seek.h)}` : 'null');

// 点下一首
const t1 = await ev(`document.querySelector('#pTitle').textContent`);
await tap('#nextBtn'); await sleep(1600);
const t2 = await ev(`document.querySelector('#pTitle').textContent`);
t1 !== t2 ? ok('下一首切歌', `${t1} → ${t2}`) : no('下一首切歌', `仍是 ${t1}`);
await tap('#prevBtn'); await sleep(1600);
const t3 = await ev(`document.querySelector('#pTitle').textContent`);
t3 === t1 ? ok('上一首回到原曲', t3) : no('上一首回到原曲', `${t3} != ${t1}`);

// 拖进度条
const before = await ev(`document.querySelector('#audio').currentTime`);
const s = await rect('#seek');
await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: s.x + s.w * 0.3, y: s.y, button: 'left', buttons: 1, clickCount: 1 });
await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: s.x + s.w * 0.3, y: s.y, button: 'left', buttons: 1, clickCount: 1 });
await sleep(1500);
const st = await ev(`(()=>{const a=document.querySelector('#audio'); return {t:a.currentTime, d:a.duration};})()`);
if (st.d && st.t / st.d > 0.05) ok('点进度条能跳转', `${(st.t / st.d * 100).toFixed(0)}%（之前 ${before.toFixed(1)}s）`);
else no('点进度条能跳转', JSON.stringify(st));

// 播放器不遮挡内容 & 无横向滚动
const m = await ev(`({sw: document.documentElement.scrollWidth, cw: document.documentElement.clientWidth, playerH: document.querySelector('#player').getBoundingClientRect().height, viewPad: getComputedStyle(document.querySelector('#view')).paddingBottom})`);
(m.sw <= m.cw + 1) ? ok('无横向滚动', `${m.sw}/${m.cw}`) : no('无横向滚动', `${m.sw}/${m.cw}`);
ok('播放器高度', `${Math.round(m.playerH)}px, view padding-bottom=${m.viewPad}`);
await shot('m01-player');

// 手机端曲目行操作按钮可见（收藏/加入歌单/删除）
await tap('#menuBtn'); await sleep(400);
await tap('.nav-item[data-route="#/tracks"]');
await waitFor(`document.querySelectorAll('#view tr[data-id]').length > 0`, 8000);
const acts = await ev(`(()=>{const row=document.querySelector('#view tr[data-id]'); return [...row.querySelectorAll('.act .icon-btn')].map(b=>{const r=b.getBoundingClientRect(); return {t:b.dataset.act, w:Math.round(r.width), h:Math.round(r.height), vis: r.width>0};});})()`);
const hidden = acts.filter(a => !a.vis || a.w < 20);
hidden.length ? no('手机端行内操作按钮可见', JSON.stringify(hidden)) : ok('手机端行内操作按钮可见', acts.map(a => a.t).join(','));
await shot('m02-tracks');

  console.log('\n通过 ' + out.filter(o => o[0]).length + '/' + out.length);
  writeFileSync(join(shots, 'report.json'), JSON.stringify(out, null, 2));
  const bad = out.filter(o => !o[0]);
  chrome.kill();
  if (bad.length) { console.error('未通过: ' + bad.map(b => b[1]).join(' | ')); process.exitCode = 1; }
