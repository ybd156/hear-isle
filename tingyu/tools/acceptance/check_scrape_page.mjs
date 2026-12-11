// check_scrape_page.mjs —— 刮削页「按字段刮削」的界面验收。
//
// 验什么：
//   1. 管理员进 #/scrape，能看到六个字段勾选框（少一个就是模板漏了）；
//   2. 曲目列表真的装上了（rows > 0）——这条同时守「管理员标记只在设置页赋值」那个老 bug：
//      修之前 F5 直接进刮削页，S.admin 还是 undefined，列表会被判成非管理员而不渲染；
//   3. 勾一首歌后计数会变；
//   4. /api/scrape 少传字段会被 400 拒掉（前端不该能把空字段提交上去）。
//   5. 上次勾选过的字段会沿用（设置里存着 scrapeFields，进页面自动回勾）。
//   6. 列表里每首歌都标出「缺什么」，且标注与服务端 /api/tracks 的原值逐行一致；
//   7. 顶部有按缺失字段的汇总，点一下能筛出对应的歌（只显示缺这一项的行）。
//
// 用法：TY_TOKEN=<管理员 token> node tools/acceptance/check_scrape_page.mjs
// 需要 --remote-debugging-port=9282 的 headless Chrome（与其它界面验收脚本同一套）。
const BASE = 'http://127.0.0.1:52100';
const CDP = 'http://127.0.0.1:9282';
const TOKEN = process.env.TY_TOKEN || '';

const results = [];
const ok = (name, pass, detail) => {
  results.push({ name, pass, detail });
  console.log(`${pass ? 'ok  ' : 'FAIL'} ${name}${detail ? ' — ' + detail : ''}`);
};

if (!TOKEN) {
  console.error('缺少 TY_TOKEN：先用管理员账号拿一个 token 再跑');
  process.exit(2);
}

const ver = await (await fetch(CDP + '/json/version')).json();
const ws = new WebSocket(ver.webSocketDebuggerUrl);
let seq = 0;
const waits = new Map();
const send = (method, params = {}, sessionId) => new Promise((res, rej) => {
  const id = ++seq;
  waits.set(id, { res, rej });
  ws.send(JSON.stringify({ id, method, params, sessionId }));
});
ws.addEventListener('message', (ev) => {
  const m = JSON.parse(ev.data.toString());
  if (m.id && waits.has(m.id)) {
    const { res, rej } = waits.get(m.id);
    waits.delete(m.id);
    m.error ? rej(new Error(JSON.stringify(m.error))) : res(m.result);
  }
});
await new Promise(r => ws.addEventListener('open', r, { once: true }));

const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
const call = (method, params) => send(method, params, sessionId);
const evalJs = async (expr) => {
  const r = await call('Runtime.evaluate', { expression: expr, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.text + ' ' + (r.exceptionDetails.exception?.description || ''));
  return r.result.value;
};

try {
  await call('Page.enable');
  await call('Runtime.enable');
  // 登录态必须在文档脚本执行前注入，否则模块加载时读到空 token 会停在登录页
  await call('Page.addScriptToEvaluateOnNewDocument', {
    source: `localStorage.setItem('ty_token', ${JSON.stringify(TOKEN)})`,
  });
  await call('Page.navigate', { url: BASE + '/#/scrape' });
  await new Promise(r => setTimeout(r, 4000));

  const chips = await evalJs(`document.querySelectorAll('#scrList, .scr-f').length && document.querySelectorAll('.scr-f').length`);
  ok('六个字段勾选框都在', chips === 6, `实得 ${chips} 个`);

  // 列表装不上时 scrCnt 会停在初始的「正在读曲库…」，这条就红
  let rows = 0;
  for (let i = 0; i < 20; i++) {
    rows = await evalJs(`document.querySelectorAll('#scrList .scr-row').length`);
    if (rows > 0) break;
    await new Promise(r => setTimeout(r, 500));
  }
  const cnt = await evalJs(`document.querySelector('#scrCnt').textContent`);
  ok('曲目列表装上了', rows > 0, `rows=${rows}, 计数=「${cnt}」`);

  const picked = await evalJs(`(() => {
    const cb = document.querySelector('#scrList [data-scr-id]');
    if (!cb) return '';
    cb.checked = true;
    cb.dispatchEvent(new Event('change'));
    return document.querySelector('#scrCnt').textContent;
  })()`);
  ok('勾选后计数变成「已选 1 首」', /已选\s*1\s*首/.test(picked), `实得「${picked}」`);

  // 4. 每行都要标出「缺什么」：拿服务端 /api/tracks 的原值算出应有标注，与 DOM 逐行比对。
  //    这条能挡住「只看有没有图/词两个字母」那种退化，也能挡住 year 当字符串判空、未知当有值之类的口径错。
  const badges = await evalJs(`(async () => {
    const tok = localStorage.getItem('ty_token') || '';
    const r0 = await fetch('/api/tracks?limit=5000&sort=title', { headers: { Authorization: 'Bearer ' + tok } });
    const raw = await r0.text();
    let d = {};
    try { d = JSON.parse(raw); } catch (e) { d = {}; }
    const LAB = ${JSON.stringify({ cover: '封面', album: '专辑', artist: '歌手', year: '年份', genre: '曲风', lyric: '歌词' })};
    const ORDER = ['cover','album','artist','year','genre','lyric'];
    const blank = v => { const s = String(v == null ? '' : v).trim(); return !s || s === '未知' || s === '无'; };
    const miss = t => ORDER.filter(k => k === 'cover' ? !t.hasCover : k === 'lyric' ? !t.lyricPath : k === 'year' ? !(Number(t.year) > 0) : blank(t[k]));
    // 接口是包了一层的：{code:0,data:{items:[...]}}
    const items = (d.data && d.data.items) || d.items || [];
    const byId = new Map(items.map(t => [t.id, t]));
    const rows = [...document.querySelectorAll('#scrList .scr-row')];
    let bad = 0, sample = '', compared = 0;
    for (const r of rows) {
      const id = r.querySelector('[data-scr-id]').dataset.scrId;
      const t = byId.get(id); if (!t) continue;
      compared++;
      const exp = miss(t).map(k => '缺' + LAB[k]).join('|') || '齐全';
      const got = [...r.querySelectorAll('.scr-miss i')].map(el => el.textContent).join('|') || (r.querySelector('.scr-ok') ? '齐全' : '');
      if (got !== exp) { bad++; if (!sample) sample = id + ' 期望「' + exp + '」实得「' + got + '」'; }
    }
    const chips = [...document.querySelectorAll('#scrMiss .scr-mchip')].map(b => (b.dataset.miss || 'all') + '=' + b.textContent.trim());
    return { rows: rows.length, items: items.length, compared, bad, sample, chips, status: r0.status, peek: raw.slice(0, 120) };
  })()`);
  // 逐行比对必须真的比过：取不到曲目数据时 byId 为空会让「不一致 0」变成假绿
  ok('每行都标出缺什么（与服务端数据逐行一致）', badges.rows > 0 && badges.compared === badges.rows && badges.bad === 0,
    `rows=${badges.rows}, 比过=${badges.compared}, 接口曲目=${badges.items}(${badges.status}), 不一致=${badges.bad}${badges.sample ? '，例 ' + badges.sample : ''}`);
  if (badges.compared !== badges.rows) console.log('    接口返回：' + badges.peek);
  ok('顶部有按缺失字段的汇总', badges.chips.length >= 1 && badges.chips[0].startsWith('all='),
    `条=${JSON.stringify(badges.chips)}`);

  // 点「缺某一项」应只剩含该标记的行（筛不住就说明筛选没接上过滤）
  const filt = await evalJs(`(() => {
    const b = [...document.querySelectorAll('#scrMiss .scr-mchip')].find(x => x.dataset.miss);
    if (!b) return { skip: true };
    const key = b.dataset.miss, label = '缺' + b.textContent.replace(/[0-9]+$/, '').replace(/^缺/, '');
    b.click();
    const rows = [...document.querySelectorAll('#scrList .scr-row')];
    const leak = rows.filter(r => ![...r.querySelectorAll('.scr-miss i')].some(i => i.textContent === label)).length;
    const all = document.querySelector('#scrMiss .scr-mchip.on');
    const on = all ? all.dataset.miss : '';
    // 复位，别把筛选状态留给后面
    document.querySelector('#scrMiss .scr-mchip[data-miss=""]').click();
    return { key, on, rows: rows.length, leak };
  })()`);
  ok('点缺失项能筛出对应的歌', filt.skip || (filt.on === filt.key && filt.rows > 0 && filt.leak === 0),
    filt.skip ? '库里没有缺失项，跳过' : `筛=${filt.key}, 命中=${filt.rows}, 混入=${filt.leak}`);

  // 必须带上页面里的 token：不带 token 会先被 a.auth 拦成 401，测不到「空字段」这一层。
  const rejected = await evalJs(`fetch('/api/scrape', {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        'Authorization': 'Bearer ' + (localStorage.getItem('ty_token') || ''),
      },
      body: JSON.stringify({ ids: ['x'] }),
    }).then(r => r.status).catch(() => -1)`);
  ok('空字段被 400 拒掉', rejected === 400, `实得 ${rejected}`);

  // 5. 记住上次的勾选：写进设置、刷新页面，勾选状态应照着设置来
  const auth = `{'Content-Type':'application/json','Authorization':'Bearer ' + (localStorage.getItem('ty_token') || '')}`;
  const put = await evalJs(`fetch('/api/settings', {
      method: 'PUT',
      headers: ${auth},
      body: JSON.stringify({ scrapeFields: ['year', 'genre'] }),
    }).then(r => r.status).catch(() => -1)`);
  await call('Page.reload');
  await new Promise(r => setTimeout(r, 3500));
  const checkedIds = await evalJs(`[...document.querySelectorAll('.scr-f input')]
      .filter(el => el.checked).map(el => el.id.replace('scr-f-', ''))`);
  ok('上次勾选的字段沿用了', put === 200 && checkedIds.join(',') === 'year,genre',
    `PUT=${put}, 勾中=「${checkedIds.join(',')}」`);

  // 验收跑完把选择清回默认，别把测试状态留在用户设置里
  await evalJs(`fetch('/api/settings', {
      method: 'PUT',
      headers: ${auth},
      body: JSON.stringify({ scrapeFields: [] }),
    }).then(r => r.status).catch(() => -1)`);
} finally {
  await send('Target.closeTarget', { targetId }).catch(() => {});
  ws.close();
}

const failed = results.filter(r => !r.pass);
console.log(`\n${results.length - failed.length}/${results.length} 通过`);
if (failed.length) process.exit(1);
