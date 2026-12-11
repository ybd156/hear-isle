// 验收：酷我切换不跳页、歌单封面、图片、删除曲目、偏好设置、导入失败可重试
import { spawn, spawnSync } from 'node:child_process';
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
// 目标在视口外时先滚动到位，否则 CDP 坐标点击会静默落空（点击不生效 → 后续断言失真）
const click = async sel => { await ev(`(()=>{const el=document.querySelector(${JSON.stringify(sel)});if(!el)return;const b=el.getBoundingClientRect();if(b.top<0||b.bottom>innerHeight||b.left<0||b.right>innerWidth)el.scrollIntoView({block:'center',inline:'nearest'});})()`); const r = await rect(sel); if (!r) return false; await send('Input.dispatchMouseEvent', { type: 'mousePressed', x: r.x, y: r.y, button: 'left', clickCount: 1 }); await send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: r.x, y: r.y, button: 'left', clickCount: 1 }); return true; };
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
  // 目标元素缺失必须显式 FAIL（t37）：#plBox 是规范 §12.6 冻结的幻影 id（git 全历史零命中），
  // 在线歌单详情的真实曲目容器是 #plTracks（views-online.js:807）；歌单名在 .page-head h1
  // （.pl-meta 里只有 #plImportState，没有 h2）。选择器按真实 DOM 重定向，断言语义不变。
  const hasPlBox = await ev(`!!document.querySelector('#plTracks')`);
  check(hasPlBox, '在线歌单详情渲染出曲目容器' + (hasPlBox ? ' #plTracks' : '（缺少目标元素 #plTracks）'));
  const head = await ev(`({cover: !!document.querySelector('.pl-cover img'), name: document.querySelector('.page-head h1')?.textContent || '', rows: document.querySelectorAll('#plTracks [data-act="oprev"]').length})`);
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
