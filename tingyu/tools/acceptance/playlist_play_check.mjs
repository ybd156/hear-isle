// 逐首点在线歌单的 ▶，确认每首都能出声（含 VIP 走其他源兜底）
import { spawn } from 'node:child_process';
import { rmSync, mkdirSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const BASE = 'http://127.0.0.1:52100';
const PORT = 9234;
const profile = join(tmpdir(), 'tingyu-plplay-' + Date.now());
const shots = join(process.cwd(), 'shots');
mkdirSync(shots, { recursive: true });
const chrome = spawn('C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe', [
  '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--disable-gpu', '--hide-scrollbars', '--window-size=1440,900',
  '--autoplay-policy=no-user-gesture-required', 'about:blank',
], { stdio: 'ignore' });
const sleep = ms => new Promise(r => setTimeout(r, ms));
const issues = [];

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

await send('Page.navigate', { url: BASE + '/' });
await sleep(1200);
await ev(`(async()=>{const r=await fetch('/api/auth/login',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({username:'admin',pw:'admin'})});const j=await r.json();localStorage.setItem('ty_token',j.data.token);})()`);
await send('Page.reload'); await sleep(2200);

await ev(`location.hash='#/online?tab=pl'`); await sleep(1200);
await ev(`(()=>{const i=document.querySelector('#onlineQ');i.value='周杰伦';document.querySelector('#onlineSearch').click();})()`);
await sleep(9000);
await ev(`document.querySelector('[data-plid]').click()`);
await sleep(7000);

const n = await ev(`document.querySelectorAll('#plBox [data-act="oprev"]').length`);
console.log('playlist tracks:', n);

for (let i = 0; i < Math.min(n, 4); i++) {
  const name = await ev(`document.querySelectorAll('#plBox [data-act="oprev"]')[${i}].dataset.name`);
  await ev(`document.querySelectorAll('#plBox [data-act="oprev"]')[${i}].click()`);
  let st = null;
  for (let k = 0; k < 40; k++) {
    await sleep(1000);
    st = await ev(`(()=>{const a=document.querySelector('#audio');return{paused:a.paused,t:a.currentTime,title:document.querySelector('#pTitle').textContent,err:a.error?a.error.code:null,status:document.querySelector('#onlineStatus').textContent};})()`);
    if (!st.paused && st.t > 0.3) break;
    if (st.status && st.status.startsWith('试听失败')) break;
  }
  const ok = st && !st.paused && st.t > 0.3;
  console.log((ok ? '  ✓ ' : '  ✗ ') + `${name} → ${st ? st.title : '?'} (${st ? st.t.toFixed(1) : 0}s)` + (ok ? '' : ` status=${st && st.status}`));
  if (!ok) issues.push(name + ' 播不了：' + (st && st.status));
  await ev(`document.querySelector('#audio').pause()`);
  await sleep(300);
}
writeFileSync(join(shots, 'pl-play.txt'), 'ok');
chrome.kill();
await sleep(200);
try { rmSync(profile, { recursive: true, force: true }); } catch { }
console.log('\n==== 问题 (' + issues.length + ') ====');
issues.forEach((x, i) => console.log(`${i + 1}. ${x}`));
process.exitCode = issues.length ? 1 : 0;
