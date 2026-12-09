// 验收：设置持久化、在线搜索状态保留、下载记录
import { spawn } from 'node:child_process';
import { mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const PORT = 9233;
const profile = join(tmpdir(), 'tingyu-set-' + Date.now());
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

  console.log('1) 设置页：改间隔 / 去重 / 码率并保存');
  await ev(`location.hash='#/settings'`); await sleep(1500);
  check((await ev(`document.querySelectorAll('.block').length`)) >= 6, '设置页分区齐全');
  await ev(`(()=>{const s=document.querySelector('#setInterval');s.value='30m';s.dispatchEvent(new Event('change'));const b=document.querySelector('#setBitrate');b.value='320k';b.dispatchEvent(new Event('change'));})()`);
  await click('#setSaveLib');
  await sleep(1500);
  const saved = await ev(`(async()=>{const r=await fetch('/api/settings',{headers:{Authorization:'Bearer '+localStorage.getItem('ty_token')}});const j=await r.json();return j.data.settings;})()`);
  console.log('   ', JSON.stringify(saved));
  check(saved.scanInterval === '30m', `扫描间隔已保存（${saved.scanInterval}）`);
  check(saved.transcodeBitrate === '320k', `转码码率已保存（${saved.transcodeBitrate}）`);
  await shot('s01-settings.png');

  console.log('2) 在线搜索：切页回来结果还在');
  await ev(`location.hash='#/online'`); await sleep(1200);
  await typeInto('#onlineQ', '稻香');
  await click('#onlineSearch');
  let rows = 0;
  for (let i = 0; i < 40; i++) { await sleep(700); rows = await ev(`document.querySelectorAll('[data-act="oprev"]').length`); if (rows > 0) break; }
  check(rows > 0, `搜索出 ${rows} 条`);
  await sleep(4000);
  await ev(`location.hash='#/home'`); await sleep(1200);
  await ev(`location.hash='#/online'`); await sleep(1500);
  const back = await ev(`({q: document.querySelector('#onlineQ')?.value || '', rows: document.querySelectorAll('[data-act="oprev"]').length, status: document.querySelector('#onlineStatus')?.textContent || ''})`);
  console.log('   ', JSON.stringify(back));
  check(back.q === '稻香', '回到在线页关键词还在');
  check(back.rows > 0, `结果还在（${back.rows} 条）`);
  await shot('s02-online-restored.png');

  console.log('3) 下载一首 → 下载记录');
  await ev(`document.querySelector('[data-act="odl"]').click()`);
  await sleep(25000);
  await ev(`location.hash='#/online?tab=dl'`); await sleep(2500);
  const dl = await ev(`({rows: document.querySelectorAll('[data-dlplay]').length, text: document.querySelector('#onlineList').innerText.slice(0, 120)})`);
  console.log('   ', JSON.stringify(dl));
  check(dl.rows > 0, `下载记录里有 ${dl.rows} 条可回放`);
  await shot('s03-downloads.png');
  if (dl.rows > 0) {
    await ev(`document.querySelector('[data-dlplay]').click()`);
    await sleep(2500);
    const st = await ev(`(()=>{const a=document.querySelector('#audio');return{paused:a.paused,t:a.currentTime,title:document.querySelector('#pTitle').textContent};})()`);
    check(!st.paused && st.t > 0, `下载记录可回放（${st.title}）`);
  }

  console.log('4) 清空下载记录');
  await ev(`window.confirm = () => true`);
  await ev(`document.querySelector('#dlClear').click()`);
  await sleep(1500);
  check((await ev(`document.querySelectorAll('[data-dlplay]').length`)) === 0, '清空后列表为空');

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
