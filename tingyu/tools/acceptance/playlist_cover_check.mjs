// 验收：在线歌单封面/试听、点专辑封面播放、歌单播放全部
import { spawn } from 'node:child_process';
import { mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const PORT = 9231;
const profile = join(tmpdir(), 'tingyu-pc-' + Date.now());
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

for (let i = 0; i < 60; i++) {
  try { const r = await fetch(`http://127.0.0.1:${PORT}/json/version`); if (r.ok) break; } catch { }
  await sleep(200);
}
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
for (const m of ['Page.enable', 'Runtime.enable', 'Network.enable', 'Log.enable']) await send(m);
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

  console.log('1) 在线歌单：封面 + 试听');
  await ev(`location.hash='#/online?tab=pl'`); await sleep(1200);
  await typeInto('#onlineQ', '周杰伦');
  await click('#onlineSearch');
  await sleep(9000);
  check((await ev(`document.querySelectorAll('[data-plid]').length`)) > 0, '歌单卡片有结果');
  await ev(`document.querySelector('[data-plid]').click()`);
  await sleep(7000);
  const pl = await ev(`({
    rows: document.querySelectorAll('#plBox [data-act="oprev"]').length,
    covers: document.querySelectorAll('#plBox img.o-cover').length,
    title: document.querySelector('#plBox .section-title h2')?.textContent || ''
  })`);
  console.log('   ', JSON.stringify(pl));
  check(pl.rows > 0, `歌单曲目 ${pl.rows} 首`);
  check(pl.covers > 0, `曲目带封面 ${pl.covers} 张`);
  await shot('p01-playlist-tracks.png');

  if (pl.rows > 0) {
    await ev(`document.querySelector('#plBox [data-act="oprev"]').click()`);
    let playing = null;
    for (let i = 0; i < 30; i++) {
      await sleep(1000);
      playing = await ev(`(()=>{const a=document.querySelector('#audio');return{paused:a.paused,t:a.currentTime,title:document.querySelector('#pTitle').textContent,err:a.error?{code:a.error.code}:null};})()`);
      if (!playing.paused && playing.t > 0.3) break;
    }
    console.log('   ', JSON.stringify(playing));
    check(!playing.paused && playing.t > 0, `歌单曲目可试听（${playing.t?.toFixed(1)}s）`);
    await shot('p02-playlist-playing.png');
  }

  console.log('2) 点专辑封面直接播放');
  await ev(`location.hash='#/albums'`); await sleep(1500);
  const before = await ev(`document.querySelector('#audio').currentSrc`);
  await click('.card .cover');
  await sleep(3000);
  const st = await ev(`(()=>{const a=document.querySelector('#audio');return{paused:a.paused,t:a.currentTime,src:a.currentSrc,title:document.querySelector('#pTitle').textContent,hash:location.hash};})()`);
  console.log('   ', JSON.stringify(st));
  check(st.hash === '#/albums', '点封面没有跳走（仍停在专辑列表）');
  check(!st.paused && st.t > 0, `点封面开始播放（${st.title}）`);
  await shot('p03-cover-play.png');

  console.log('3) 本地歌单播放全部');
  const pid = await ev(`(async()=>{const r=await fetch('/api/playlists',{headers:{Authorization:'Bearer '+localStorage.getItem('ty_token')}});const j=await r.json();return j.data.items[0]?.id||'';})()`);
  await ev(`location.hash='#/playlist/${pid}'`); await sleep(1500);
  const hasAll = await ev(`!!document.querySelector('[data-act="playall"]')`);
  check(hasAll, '歌单页有「播放全部」');
  if (hasAll) {
    await click('[data-act="playall"]');
    await sleep(2500);
    const s2 = await ev(`(()=>{const a=document.querySelector('#audio');return{paused:a.paused,t:a.currentTime,title:document.querySelector('#pTitle').textContent};})()`);
    check(!s2.paused && s2.t > 0, `播放全部生效（${s2.title}）`);
    await shot('p04-playlist-playall.png');
  }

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
