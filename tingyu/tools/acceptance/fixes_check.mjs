// 验收：酷我切换不跳页、歌单封面、图片、删除曲目、偏好设置、导入失败可重试
import { spawn } from 'node:child_process';
import { mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const BASE = 'http://127.0.0.1:52100';
const PORT = 9236;
const profile = join(tmpdir(), 'tingyu-fix-' + Date.now());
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

  console.log('1) 左侧 logo / favicon');
  check(await ev(`!!document.querySelector('.brand-dot svg')`), '侧栏 logo 是 SVG');
  check(await ev(`!!document.querySelector('link[rel="icon"][href="/favicon.svg"]')`), 'favicon 指向 /favicon.svg');

  console.log('2) 搜歌单：酷我切换不跳页 + 封面');
  await ev(`location.hash='#/online?tab=pl'`); await sleep(1200);
  await typeInto('#onlineQ', '周杰伦');
  await click('#onlineSearch');
  await sleep(9000);
  const before = await ev(`document.querySelectorAll('[data-plid]').length`);
  await ev(`document.querySelector('[data-plsrc="kuwo"]').click()`);
  await sleep(9000);
  const after = await ev(`({tab: new URLSearchParams(location.hash.split('?')[1]||'').get('tab'), cards: document.querySelectorAll('[data-plid]').length, src: document.querySelector('[data-plsrc].on')?.dataset.plsrc})`);
  console.log('   ', JSON.stringify({ before, after }));
  check(after.tab === 'pl', '切酷我仍停在「搜歌单」');
  check(after.src === 'kuwo', '酷我已选中');
  check(after.cards > 0, `酷我歌单 ${after.cards} 个`);
  await shot('x01-kuwo-playlists.png');

  await ev(`document.querySelector('[data-plid]').click()`);
  await sleep(7000);
  const head = await ev(`({cover: !!document.querySelector('.pl-cover img'), name: document.querySelector('.pl-meta h2')?.textContent || '', rows: document.querySelectorAll('#plBox [data-act="oprev"]').length})`);
  check(head.cover, '歌单头部有封面');
  check(head.rows > 0, `歌单曲目 ${head.rows} 首`);
  await shot('x02-playlist-header.png');

  console.log('3) 删除曲目 + 重扫不复活');
  const del = await ev(`(async () => {
    const r = await fetch('/api/tracks?limit=1', {headers:{Authorization:'Bearer '+localStorage.getItem('ty_token')}});
    const j = await r.json();
    const t = j.data.items[0];
    const d = await fetch('/api/track/' + t.id, {method:'DELETE', headers:{Authorization:'Bearer '+localStorage.getItem('ty_token')}});
    return { id: t.id, title: t.title, status: d.status };
  })()`);
  console.log('   ', JSON.stringify(del));
  check(del.status === 200, `删除接口 200（${del.title}）`);
  const scan = await ev(`(async () => {
    await fetch('/api/scan', {method:'POST', headers:{Authorization:'Bearer '+localStorage.getItem('ty_token')}});
    await new Promise(r => setTimeout(r, 6000));
    const r = await fetch('/api/track/' + ${JSON.stringify(del.id)}, {headers:{Authorization:'Bearer '+localStorage.getItem('ty_token')}});
    return r.status;
  })()`);
  check(scan === 404, `重扫后不会复活（查询返回 ${scan}）`);

  console.log('4) 设置：优先源 / 音质偏好');
  await ev(`location.hash='#/settings'`); await sleep(1500);
  await ev(`(()=>{const s=document.querySelector('#setPreferSource');s.value='kuwo';const f=document.querySelector('#setPreferFormat');f.value='flac';})()`);
  await click('#setSaveLib'); await sleep(1500);
  const st = await ev(`(async()=>{const r=await fetch('/api/settings',{headers:{Authorization:'Bearer '+localStorage.getItem('ty_token')}});return (await r.json()).data.settings;})()`);
  check(st.preferSource === 'kuwo' && st.preferFormat === 'flac', `偏好已保存（${st.preferSource}/${st.preferFormat}）`);

  console.log('5) 导入失败可重试（塞一条不存在的 id）');
  const imp = await ev(`(async () => {
    const h = {Authorization:'Bearer '+localStorage.getItem('ty_token'), 'Content-Type':'application/json'};
    const r = await fetch('/api/online/playlist/import', {method:'POST', headers:h, body: JSON.stringify({
      name:'失败重试测试',
      tracks:[{source:'netease', id:'999999999999', name:'不存在的歌', singer:'测试', album:'测试'}]
    })});
    const job = (await r.json()).data;
    let s = null;
    for (let i=0;i<80;i++){ await new Promise(x=>setTimeout(x,1500));
      s = (await (await fetch('/api/online/playlist/import/'+job.id,{headers:h})).json()).data;
      if(!s.running) break; }
    return s;
  })()`);
  console.log('   ', JSON.stringify(imp));
  check(imp.failed === 1, '失败计数正确');
  check((imp.failedNames || []).length === 1, `失败名单可见：${(imp.failedNames || [])[0]}`);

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
