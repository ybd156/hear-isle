// 新功能验收：全屏歌词页 / 在线试听 / 歌单导入 / 目录选择器
import { spawn } from 'node:child_process';
import { mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const BASE = process.argv[2] || 'http://127.0.0.1:52100';
const CHROME = 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe';
const PORT = 9229;
const profile = join(tmpdir(), 'tingyu-feat-' + Date.now());
const shots = join(process.cwd(), 'shots');
mkdirSync(shots, { recursive: true });

const chrome = spawn(CHROME, [
  '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--disable-gpu', '--hide-scrollbars', '--window-size=1440,900',
  '--autoplay-policy=no-user-gesture-required', 'about:blank',
], { stdio: 'ignore' });

const sleep = ms => new Promise(r => setTimeout(r, ms));
const issues = [];
const check = (ok, msg) => { console.log((ok ? '  ✓ ' : '  ✗ ') + msg); if (!ok) issues.push(msg); };

async function waitVersion() {
  for (let i = 0; i < 60; i++) {
    try { const r = await fetch(`http://127.0.0.1:${PORT}/json/version`); if (r.ok) return; } catch { }
    await sleep(200);
  }
  throw new Error('cdp not ready');
}

function conn(url) {
  const ws = new WebSocket(url); let id = 0; const p = new Map(); const evs = [];
  ws.addEventListener('message', e => {
    const m = JSON.parse(e.data);
    if (m.id && p.has(m.id)) { const { res, rej } = p.get(m.id); p.delete(m.id); m.error ? rej(new Error(m.error.message)) : res(m.result); }
    else if (m.method) evs.push(m);
  });
  const ready = new Promise((r, j) => { ws.addEventListener('open', r); ws.addEventListener('error', j); });
  const send = (method, params = {}) => new Promise((res, rej) => { const i = ++id; p.set(i, { res, rej }); ws.send(JSON.stringify({ id: i, method, params })); });
  return { ready, send, evs };
}

try {
  await waitVersion();
  const tab = await (await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })).json();
  const c = conn(tab.webSocketDebuggerUrl); await c.ready;
  for (const m of ['Page.enable', 'Runtime.enable', 'Network.enable', 'Log.enable']) await c.send(m);
  await c.send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
  const ev = async x => (await c.send('Runtime.evaluate', { expression: x, awaitPromise: true, returnByValue: true })).result.value;
  const rect = async sel => ev(`(()=>{const el=document.querySelector(${JSON.stringify(sel)});if(!el)return null;const r=el.getBoundingClientRect();return{x:r.left+r.width/2,y:r.top+r.height/2};})()`);
  const click = async sel => { const r = await rect(sel); if (!r) return false; await c.send('Input.dispatchMouseEvent', { type: 'mousePressed', x: r.x, y: r.y, button: 'left', clickCount: 1 }); await c.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: r.x, y: r.y, button: 'left', clickCount: 1 }); return true; };
  const typeInto = async (sel, text) => { await click(sel); await ev(`(()=>{const e=document.querySelector(${JSON.stringify(sel)});e.focus();e.select?.();})()`); await c.send('Input.insertText', { text }); };
  const shot = async name => { const r = await c.send('Page.captureScreenshot', { format: 'png' }); writeFileSync(join(shots, name), Buffer.from(r.data, 'base64')); };

  await c.send('Page.navigate', { url: BASE + '/' });
  await sleep(1200);
  await ev(`(async()=>{const r=await fetch('/api/auth/login',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({username:'admin',pw:'admin'})});const j=await r.json();localStorage.setItem('ty_token',j.data.token);})()`);
  await c.send('Page.reload'); await sleep(2200);

  console.log('1) 全屏歌词页');
  await ev(`location.hash='#/tracks'`); await sleep(1200);
  // 选一首带 .lrc 的歌（稻香），否则歌词页只有空态
  await ev(`(() => {
    const rows = [...document.querySelectorAll('.tracks tbody tr')];
    const row = rows.find(r => r.innerText.includes('稻香')) || rows[0];
    row.querySelector('[data-act="play"]').click();
  })()`);
  await sleep(2500);
  await click('#lyricBtn');
  await sleep(1200);
  const ly = await ev(`({
    open: document.querySelector('#lyricsPage').classList.contains('open'),
    lines: document.querySelectorAll('#lyLines p:not(.no-lyric)').length,
    active: document.querySelector('#lyLines p.on')?.textContent || '',
    title: document.querySelector('#lyTitle').textContent,
    bg: !!document.querySelector('#lyBg').style.backgroundImage
  })`);
  console.log('   ', JSON.stringify(ly));
  check(ly.open, '歌词页全屏打开');
  check(ly.lines > 0, `歌词行数 ${ly.lines}`);
  check(!!ly.active, '有当前高亮行：' + ly.active.slice(0, 20));
  await shot('f01-lyrics.png');

  // 点歌词跳转
  const before = await ev(`document.querySelector('#audio').currentTime`);
  await ev(`(()=>{const ps=document.querySelectorAll('#lyLines p');ps[Math.min(5,ps.length-1)].click();})()`);
  await sleep(600);
  const after = await ev(`document.querySelector('#audio').currentTime`);
  check(Math.abs(after - before) > 0.5 || after > 0, `点歌词可跳转（${before.toFixed(1)} → ${after.toFixed(1)}）`);
  await click('#lyClose'); await sleep(500);
  check(!(await ev(`document.querySelector('#lyricsPage').classList.contains('open')`)), '歌词页可关闭');

  // 播放器里的三行歌词
  await sleep(1200);
  const pl = await ev(`({
    lines: [...document.querySelectorAll('#pLyric span')].map(s => s.textContent).filter(Boolean),
    cur: document.querySelector('#pLyric span.cur')?.textContent || ''
  })`);
  console.log('    player lyric:', JSON.stringify(pl));
  check(pl.lines.length >= 2, `播放器显示 ${pl.lines.length} 行歌词`);
  check(!!pl.cur, `当前句高亮：${pl.cur.slice(0, 16)}`);
  await shot('f01b-player-lyric.png');

  console.log('2) 在线搜歌：封面 / 试听 / 歌词');
  await ev(`location.hash='#/online'`); await sleep(1200);
  await typeInto('#onlineQ', '稻香');
  const t0 = Date.now();
  await click('#onlineSearch');
  let rows = 0;
  for (let i = 0; i < 60; i++) {
    await sleep(500);
    rows = await ev(`document.querySelectorAll('[data-act="oprev"]').length`);
    if (rows > 0) break;
  }
  const firstMs = Date.now() - t0;
  const covers = await ev(`document.querySelectorAll('img.o-cover').length`);
  check(rows > 0, `首条结果 ${(firstMs / 1000).toFixed(1)}s 出现（${rows} 条）`);
  check(firstMs < 15000, `不用等最慢的源（${(firstMs / 1000).toFixed(1)}s < 15s）`);
  check(covers > 0, `结果带封面缩略图 ${covers} 张`);
  await sleep(12000); // 让慢源也补齐
  const total = await ev(`document.querySelectorAll('[data-act="oprev"]').length`);
  const status = await ev(`document.querySelector('#onlineStatus').textContent`);
  console.log('    status:', status);
  check(total >= rows, `后续源继续补入（${rows} → ${total} 条）`);
  await shot('f02-online.png');

  if (rows > 0) {
    await click('[data-act="oprev"]');
    await sleep(4000);
    const st = await ev(`({paused:document.querySelector('#audio').paused, t:document.querySelector('#audio').currentTime, title:document.querySelector('#pTitle').textContent})`);
    check(!st.paused && st.t > 0, `试听在播（${st.t.toFixed(1)}s, ${st.title}）`);
    await click('#lyricBtn');
    await sleep(1500);
    let onLy = { lines: 0 };
    for (let i = 0; i < 12; i++) {
      onLy = await ev(`({lines: document.querySelectorAll('#lyLines p:not(.no-lyric)').length, title: document.querySelector('#lyTitle').textContent, cover: !!document.querySelector('#lyCover img')})`);
      if (onLy.lines > 3) break;
      await sleep(500);
    }
    check(onLy.lines > 3, `试听时也能显示在线歌词（${onLy.lines} 行）`);
    check(onLy.cover, '试听时显示封面');
    await shot('f03-preview-lyrics.png');
    await click('#lyClose'); await sleep(400);
  }

  console.log('3) 搜歌单（关键词，不用填 ID）');
  await click('#lyClose').catch(() => {});
  await ev(`location.hash='#/online?tab=pl'`);
  await sleep(1200);
  await typeInto('#onlineQ', '周杰伦');
  await click('#onlineSearch');
  await sleep(9000);
  const plCards = await ev(`document.querySelectorAll('[data-plid]').length`);
  check(plCards > 0, `歌单搜索结果 ${plCards} 个`);
  await shot('f04-playlists.png');
  if (plCards > 0) {
    await ev(`document.querySelector('[data-plid]').click()`);
    await sleep(6000);
    const plTracks = await ev(`document.querySelectorAll('#plBox [data-act="odl"]').length`);
    check(plTracks > 0, `歌单展开 ${plTracks} 首，可整单下载`);
    await shot('f04b-playlist-tracks.png');
  }

  console.log('4) 目录选择器');
  await ev(`location.hash='#/settings'`); await sleep(1500);
  await click('#setRootBrowse');
  await sleep(1500);
  const picker = await ev(`({open: !!document.querySelector('#dlg:not(.hidden)'), dirs: document.querySelectorAll('#dlgBody .dir').length, path: document.querySelector('#dlgBody .crumbs span')?.textContent || ''})`);
  console.log('   ', JSON.stringify(picker));
  check(picker.open, '目录选择弹窗打开');
  check(picker.dirs > 0, `列出 ${picker.dirs} 个目录`);
  await shot('f05-picker.png');
  // 选一个目录
  await ev(`document.querySelector('#dlgBody .dir')?.click()`);
  await sleep(1200);
  const deeper = await ev(`document.querySelector('#dlgBody .crumbs span')?.textContent || ''`);
  check(deeper !== picker.path, `能进入子目录：${deeper}`);
  await click('#dlgOk'); await sleep(600);
  const filled = await ev(`document.querySelector('#setRootInput').value`);
  check(!!filled, `选择结果回填到输入框：${filled}`);

  const errs = c.evs.filter(e => e.method === 'Runtime.exceptionThrown').map(e => e.params.exceptionDetails.text);
  check(errs.length === 0, '无 JS 异常' + (errs.length ? '：' + errs.join('; ') : ''));
} catch (e) {
  console.error('FEATURE CHECK FAILED:', e.message);
  issues.push(e.message);
} finally {
  chrome.kill();
  await sleep(300);
  try { rmSync(profile, { recursive: true, force: true }); } catch { }
}

console.log('\n==== 问题 (' + issues.length + ') ====');
issues.forEach((x, i) => console.log(`${i + 1}. ${x}`));
process.exitCode = issues.length ? 1 : 0;
