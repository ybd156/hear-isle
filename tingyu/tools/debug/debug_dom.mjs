import { spawn } from 'node:child_process';
import { join } from 'node:path';
import { tmpdir } from 'node:os';

const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const PASS = process.env.SY_PASS || 'admin';
const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9227;
const profile = join(tmpdir(), 'ty-dbg-' + Date.now());
const chrome = spawn(CHROME, ['--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--disable-gpu', '--hide-scrollbars', '--autoplay-policy=no-user-gesture-required',
  '--window-size=1440,900', '--mute-audio', 'about:blank'], { stdio: 'ignore' });
const sleep = (ms) => new Promise(r => setTimeout(r, ms));

async function ver() { for (let i = 0; i < 80; i++) { try { const r = await fetch(`http://127.0.0.1:${PORT}/json/version`); if (r.ok) return; } catch { } await sleep(200); } throw new Error('no cdp'); }

function connect(url) {
  const ws = new WebSocket(url); let id = 0; const pending = new Map(); const events = [];
  ws.addEventListener('message', (ev) => { const m = JSON.parse(ev.data); if (m.id && pending.has(m.id)) { const p = pending.get(m.id); pending.delete(m.id); m.error ? p.reject(new Error(m.error.message)) : p.resolve(m.result); } else if (m.method) events.push(m); });
  const ready = new Promise((res, rej) => { ws.addEventListener('open', res); ws.addEventListener('error', rej); });
  const send = (method, params = {}) => new Promise((resolve, reject) => { const mid = ++id; pending.set(mid, { resolve, reject }); ws.send(JSON.stringify({ id: mid, method, params })); });
  return { ready, send, events };
}

await ver();
const t = await (await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })).json();
const cdp = connect(t.webSocketDebuggerUrl); await cdp.ready;
const { send } = cdp;
await send('Page.enable'); await send('Runtime.enable'); await send('Network.enable');
const ev = async (e) => { const r = await send('Runtime.evaluate', { expression: e, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) return 'EXC: ' + r.exceptionDetails.text; return r.result.value; };
const click = async (sel, idx = 0) => { const r = await ev(`(()=>{const e=document.querySelectorAll(${JSON.stringify(sel)})[${idx}]; if(!e) return null; e.scrollIntoView({block:'center'}); const b=e.getBoundingClientRect(); return {x:b.x+b.width/2,y:b.y+b.height/2};})()`); if (!r) return 'NOEL ' + sel; await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: r.x, y: r.y }); await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: r.x, y: r.y, button: 'left', buttons: 1, clickCount: 1 }); await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: r.x, y: r.y, button: 'left', buttons: 1, clickCount: 1 }); return 'clicked'; };

await send('Page.navigate', { url: BASE + '/' }); await sleep(1500);
// 登录
await ev(`(()=>{document.querySelector('#pw').value='${PASS}';})()`);
await click('#loginForm button[type=submit]');
await sleep(3000);
console.log('hash after login:', await ev('location.hash'));

// 1) 点卡片
console.log('cards:', await ev(`document.querySelectorAll('#view .card').length`));
console.log('card0 href:', await ev(`document.querySelector('#view .card')?.dataset.href`));
console.log('click result:', await click('#view .card'));
await sleep(1500);
console.log('hash after card click:', await ev('location.hash'));
console.log('rows:', await ev(`document.querySelectorAll('#view tr[data-id]').length`));
console.log('view head:', (await ev(`document.querySelector('#view').textContent.slice(0,180)`)));

// 2) 直接访问专辑路由
const aid = await ev(`(document.querySelector('#view .card')||{}).dataset ? document.querySelector('#view .card').dataset.href : ''`);
console.log('navigate direct', aid);
await ev(`location.hash='${'#'}/albums'`); await sleep(1200);
const href = await ev(`document.querySelector('#view .card')?.dataset.href || ''`);
if (href) { await ev(`location.hash=${JSON.stringify(href)}`); await sleep(1500); }
console.log('direct rows:', await ev(`document.querySelectorAll('#view tr[data-id]').length`));
console.log('direct html:', (await ev(`document.querySelector('#view').innerHTML.slice(0,400)`)));

// 3) 封面：列出所有 coverKey 与其图片加载情况
await ev(`location.hash='#/albums'`); await sleep(1500);
console.log('covers:', await ev(`JSON.stringify([...document.querySelectorAll('#view .card img')].map(i=>({src:i.getAttribute('src'), w:i.naturalWidth, c:i.complete})).slice(0,14))`));
console.log('placeholder count:', await ev(`document.querySelectorAll('#view .card .ph').length`));

// 4) 加入歌单弹窗结构
await ev(`location.hash='#/tracks'`); await sleep(1500);
await click('#view tr[data-id] [data-act=addpl]'); await sleep(800);
console.log('dlg html:', await ev(`document.querySelector('#dlgBody').innerHTML.slice(0,500)`));

// 5) 在线结果行结构
await ev(`location.hash='#/online'`); await sleep(1500);
await ev(`(()=>{const q=document.querySelector('#onlineQ'); q.value='晴天 周杰伦';})()`);
await click('#onlineSearch');
for (let i = 0; i < 40; i++) { await sleep(1000); if ((await ev(`document.querySelectorAll('#onlineList tr').length`)) > 0) break; }
console.log('online rows:', await ev(`document.querySelectorAll('#onlineList tr').length`));
console.log('online row html:', await ev(`document.querySelector('#onlineList tr')?.outerHTML.slice(0,700)`));

chrome.kill(); process.exit(0);
