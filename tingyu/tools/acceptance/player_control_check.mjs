// 验收：试听时播放/暂停可控、在线封面能加载、歌单"加入我的歌单"入口
import { spawn } from 'node:child_process';
import { mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const BASE = 'http://127.0.0.1:52100';
const PORT = 9235;
const profile = join(tmpdir(), 'tingyu-ctl-' + Date.now());
const shots = join(process.cwd(), 'shots');
mkdirSync(shots, { recursive: true });
const chrome = spawn('C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe', [
  '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--disable-gpu', '--hide-scrollbars', '--window-size=1440,900',
  '--autoplay-policy=no-user-gesture-required', 'about:blank',
], { stdio: 'ignore' });
const sleep = ms => new Promise(r => setTimeout(r, ms));
const issues = [];
const check = (ok, msg) => { console.log((ok ? '  ✓ ' : '  ✗ ') + msg); if (!ok) issues.push(msg); };

for (let i = 0; i < 60; i++) { try { const r = await fetch(`http://127.0.0.1:${PORT}/json/version`); if (r.ok) break; } catch { } await sleep(200); }
const tab = await (await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })).json();
const ws = new WebSocket(tab.webSocketDebuggerUrl);
let id = 0; const pend = new Map(); const evs = [];
ws.addEventListener('message', e => {
  const m = JSON.parse(e.data);
  if (m.id && pend.has(m.id)) { const { res, rej } = pend.get(m.id); pend.delete(m.id); m.error ? rej(new Error(m.error.message)) : res(m.result); }
  else if (m.method) evs.push(m);
});
await new Promise(r => ws.addEventListener('open', r));
const send = (method, params = {}) => new Promise((res, rej) => { const i = ++id; pend.set(i, { res, rej }); ws.send(JSON.stringify({ id: i, method, params })); });
for (const m of ['Page.enable', 'Runtime.enable', 'Network.enable']) await send(m);
const ev = async x => (await send('Runtime.evaluate', { expression: x, awaitPromise: true, returnByValue: true })).result.value;
const rect = async sel => ev(`(()=>{const el=document.querySelector(${JSON.stringify(sel)});if(!el)return null;const r=el.getBoundingClientRect();return{x:r.left+r.width/2,y:r.top+r.height/2};})()`);
const click = async sel => { const r = await rect(sel); if (!r) return false; await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: r.x, y: r.y, button: 'left', clickCount: 1 }); await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: r.x, y: r.y, button: 'left', clickCount: 1 }); return true; };
const typeInto = async (sel, text) => { await click(sel); await ev(`(()=>{const e=document.querySelector(${JSON.stringify(sel)});e.focus();e.select?.();})()`); await send('Input.insertText', { text }); };
const shot = async name => { const r = await send('Page.captureScreenshot', { format: 'png' }); writeFileSync(join(shots, name), Buffer.from(r.data, 'base64')); };

try {
  await send('Page.navigate', { url: BASE + '/' });
  await sleep(1200);
  await ev(`(async()=>{const r=await fetch('/api/auth/login',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({username:'admin',pw:'admin'})});const j=await r.json();localStorage.setItem('ty_token',j.data.token);})()`);
  await send('Page.reload'); await sleep(2200);

  console.log('1) 在线搜歌 → 试听 → 暂停/继续');
  await ev(`location.hash='#/online'`); await sleep(1200);
  await typeInto('#onlineQ', '稻香');
  await click('#onlineSearch');
  let rows = 0;
  for (let i = 0; i < 40; i++) { await sleep(700); rows = await ev(`document.querySelectorAll('[data-act="oprev"]').length`); if (rows > 0) break; }
  check(rows > 0, `搜索出 ${rows} 条`);

  // 封面是否真的加载出来
  await sleep(2500);
  const img = await ev(`(() => {
    const im = document.querySelector('img.o-cover');
    return im ? { ok: im.complete && im.naturalWidth > 0, src: im.getAttribute('src').slice(0, 60) } : { ok: false, src: '' };
  })()`);
  check(img.ok, '在线封面已加载（代理）' + (img.ok ? '' : '：' + img.src));

  await ev(`document.querySelector('[data-act="oprev"]').click()`);
  let playing = null;
  for (let i = 0; i < 40; i++) {
    await sleep(1000);
    playing = await ev(`(()=>{const a=document.querySelector('#audio');return{paused:a.paused,t:a.currentTime};})()`);
    if (!playing.paused && playing.t > 0.3) break;
  }
  check(!playing.paused && playing.t > 0, `试听在播（${playing.t.toFixed(1)}s）`);

  await click('#playBtn'); await sleep(700);
  const paused = await ev(`document.querySelector('#audio').paused`);
  check(paused, '试听中可以暂停');

  await click('#playBtn'); await sleep(900);
  const resumed = await ev(`(()=>{const a=document.querySelector('#audio');return{paused:a.paused,t:a.currentTime};})()`);
  check(!resumed.paused, `可以继续播放（${resumed.t.toFixed(1)}s）`);
  await shot('c01-preview-control.png');

  console.log('2) 歌单：加入我的歌单入口 + 封面');
  await ev(`location.hash='#/online?tab=pl'`); await sleep(1200);
  await typeInto('#onlineQ', '周杰伦');
  await click('#onlineSearch');
  await sleep(9000);
  const cards = await ev(`document.querySelectorAll('[data-plid]').length`);
  check(cards > 0, `歌单卡片 ${cards} 个`);
  await ev(`document.querySelector('[data-plid]').click()`);
  await sleep(7000);
  const hasImport = await ev(`!!document.querySelector('#plImport')`);
  check(hasImport, '歌单页有「加入我的歌单」');
  const covers = await ev(`[...document.querySelectorAll('#plBox img.o-cover')].filter(i => i.complete && i.naturalWidth > 0).length`);
  check(covers > 0, `歌单曲目封面加载 ${covers} 张`);
  await shot('c02-playlist-import.png');

  const errs = evs.filter(e => e.method === 'Runtime.exceptionThrown').map(e => e.params.exceptionDetails.text);
  check(errs.length === 0, '无 JS 异常' + (errs.length ? '：' + errs[0] : ''));
} catch (e) {
  console.error('FAILED:', e.message);
  issues.push(e.message);
} finally {
  chrome.kill();
  await sleep(300);
  try { rmSync(profile, { recursive: true, force: true }); } catch { }
}
console.log('\n==== 问题 (' + issues.length + ') ====');
issues.forEach((x, i) => console.log(`${i + 1}. ${x}`));
process.exitCode = issues.length ? 1 : 0;
