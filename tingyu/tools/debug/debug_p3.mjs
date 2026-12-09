import { spawn } from 'node:child_process';
import { join } from 'node:path';
import { tmpdir } from 'node:os';

const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const PASS = process.env.SY_PASS || 'admin';
const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9230;
const profile = join(tmpdir(), 'ty-p3-' + Date.now());
const chrome = spawn(CHROME, ['--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--disable-gpu', '--hide-scrollbars', '--autoplay-policy=no-user-gesture-required', '--window-size=1440,900', '--mute-audio', 'about:blank'], { stdio: 'ignore' });
const sleep = (ms) => new Promise(r => setTimeout(r, ms));
async function waitVer() { for (let i = 0; i < 80; i++) { try { const r = await fetch(`http://127.0.0.1:${PORT}/json/version`); if (r.ok) return; } catch { } await sleep(200); } throw new Error('no cdp'); }
function connect(url) {
  const ws = new WebSocket(url); let id = 0; const pending = new Map(); const events = [];
  ws.addEventListener('message', (ev) => { const m = JSON.parse(ev.data); if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.reject(new Error(m.error.message)) : p.resolve(m.result); } else if (m.method) events.push(m); });
  const ready = new Promise((res, rej) => { ws.addEventListener('open', res); ws.addEventListener('error', rej); });
  const send = (method, params = {}) => new Promise((resolve, reject) => { const mid = ++id; pending.set(mid, { resolve, reject }); ws.send(JSON.stringify({ id: mid, method, params })); });
  return { ready, send, events };
}
await waitVer();
const t = await (await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })).json();
const cdp = connect(t.webSocketDebuggerUrl); await cdp.ready;
const { send } = cdp;
await send('Page.enable'); await send('Runtime.enable');
const ev = async (e) => { const r = await send('Runtime.evaluate', { expression: e, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) return 'EXC ' + r.exceptionDetails.text; return r.result.value; };
const clickAt = async (x, y) => { await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y }); await send('Input.dispatchMouseEvent', { type: 'mousePressed', x, y, button: 'left', buttons: 1, clickCount: 1 }); await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', buttons: 1, clickCount: 1 }); };
const click = async (sel, idx = 0) => { const r = await ev(`(()=>{const e=document.querySelectorAll(${JSON.stringify(sel)})[${idx}]; if(!e) return null; e.scrollIntoView({block:'center'}); const b=e.getBoundingClientRect(); return {x:b.x+b.width/2,y:b.y+b.height/2, w:b.width, h:b.height};})()`); if (!r) return 'NOEL'; await clickAt(r.x, r.y); return r; };

await send('Page.navigate', { url: BASE + '/' }); await sleep(1800);
await ev(`(()=>{document.querySelector('#pw').value='${PASS}';})()`);
await click('#loginForm button[type=submit]'); await sleep(3000);

// A. 卡片点击
await ev(`location.hash='#/albums'`); await sleep(1500);
console.log('card html:', (await ev(`document.querySelector('#view .card').outerHTML`)).slice(0, 300));
const r = await click('#view .card .t');
console.log('clicked at', JSON.stringify(r), 'hash=', await ev('location.hash'));
console.log('elementFromPoint:', await ev(`(()=>{const b=document.querySelector('#view .card .t').getBoundingClientRect(); const el=document.elementFromPoint(b.x+b.width/2,b.y+b.height/2); return el.tagName+'.'+el.className;})()`));
await sleep(1200); console.log('hash after 1.2s=', await ev('location.hash'), 'rows=', await ev(`document.querySelectorAll('#view tr[data-id]').length`));

// B. 在线行结构
await ev(`location.hash='#/online'`); await sleep(1800);
await ev(`(()=>{const q=document.querySelector('#onlineQ'); q.value='稻香 周杰伦'; q.dispatchEvent(new Event('input',{bubbles:true}));})()`);
await click('#onlineSearch');
for (let i = 0; i < 45; i++) { await sleep(1000); if ((await ev(`document.querySelectorAll('#onlineList tr').length`)) > 0) break; }
console.log('rows:', await ev(`document.querySelectorAll('#onlineList tr').length`));
console.log('row html:', (await ev(`document.querySelector('#onlineList tr')?.outerHTML || 'none'`)).slice(0, 900));

// C. 设置页控件
await ev(`location.hash='#/settings'`); await sleep(1500);
console.log('settings controls:', await ev(`JSON.stringify([...document.querySelectorAll('#view select, #view input, #view button')].map(e=>({t:e.tagName,id:e.id,cls:e.className,val:e.value})))`));

chrome.kill(); process.exit(0);
