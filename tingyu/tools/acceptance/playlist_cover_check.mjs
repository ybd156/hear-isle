// 验收：在线歌单封面/试听、点专辑封面播放、歌单播放全部
import { spawn, spawnSync } from 'node:child_process';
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
// 目标在视口外时先滚动到位，否则 CDP 坐标点击会静默落空（点击不生效 → 后续断言失真）
const click = async sel => { await ev(`(()=>{const el=document.querySelector(${JSON.stringify(sel)});if(!el)return;const b=el.getBoundingClientRect();if(b.top<0||b.bottom>innerHeight||b.left<0||b.right>innerWidth)el.scrollIntoView({block:'center',inline:'nearest'});})()`); const r = await rect(sel); if (!r) return false; await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: r.x, y: r.y, button: 'left', clickCount: 1 }); await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: r.x, y: r.y, button: 'left', clickCount: 1 }); return true; };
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
  // 目标元素缺失必须显式 FAIL（t37）：#plBox 是规范 §12.6 冻结的幻影 id（git 全历史零命中），
  // 在线歌单详情的真实曲目容器是 #plTracks（views-online.js:807）。选择器按真实 DOM 重定向，
  // 断言语义不变；容器缺失时显式记一条指明缺哪个元素的问题，不再静默返回 0。
  const hasPlBox = await ev(`!!document.querySelector('#plTracks')`);
  check(hasPlBox, '在线歌单详情渲染出曲目容器' + (hasPlBox ? ' #plTracks' : '（缺少目标元素 #plTracks）'));
  const pl = await ev(`({
    rows: document.querySelectorAll('#plTracks [data-act="oprev"]').length,
    covers: document.querySelectorAll('#plTracks img.o-cover').length,
    title: document.querySelector('.page-head h1')?.textContent || ''
  })`);
  console.log('   ', JSON.stringify(pl));
  check(pl.rows > 0, `歌单曲目 ${pl.rows} 首`);
  check(pl.covers > 0, `曲目带封面 ${pl.covers} 张`);
  await shot('p01-playlist-tracks.png');

  if (pl.rows > 0) {
    await ev(`document.querySelector('#plTracks [data-act="oprev"]').click()`);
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
  // 本地歌单详情真实结构是 .pl-head(.pl-cover + .pl-meta)（views-library.js:496），无容器 id。
  const hasHead = await ev(`!!document.querySelector('.pl-head')`);
  check(hasHead, '本地歌单详情渲染出歌单头' + (hasHead ? ' .pl-head' : '（缺少目标元素 .pl-head）'));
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
  killChrome();
  await sleep(300);
  try { rmSync(profile, { recursive: true, force: true }); } catch { }
}

console.log('\n==== 问题 (' + issues.length + ') ====');
issues.forEach((x, i) => console.log(`${i + 1}. ${x}`));
process.exitCode = issues.length ? 1 : 0;

// t37：收尾必须确定。实测 chrome.kill() 在 Windows 上杀不掉整棵进程树（每次运行残留 9 个 chrome
// 进程），子进程句柄与调试 WebSocket 让 node 事件循环不退出 → 脚本永远不返回退出码，「缺元素 →
// exit 1」落不到 CI 上。这里按本脚本自己的 profile 精确清掉自己拉起的 chrome 树（不触碰其他脚本
// 或其他 agent 的浏览器），再显式退出。函数声明会被提升，尾部/finally 里调用时 chrome、profile
// 均已初始化。
function killChrome() {
  try {
    if (process.platform === 'win32') {
      // t51：先按 spawn 出来的 PID 杀整棵进程树（renderer/gpu/utility 都是它的子孙），再按本脚本
      // 独有的 --user-data-dir=<完整路径> 精确匹配兜底，逐个按 PID 杀树。禁止按 chrome.exe 进程名
      // 或 profile 名批量 taskkill —— 那会误杀其它脚本 / 其它 agent 的监听进程（t37 实测误杀
      // 9222/9253/9254）。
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
await new Promise(r => setTimeout(r, 100));
process.exit(process.exitCode);
