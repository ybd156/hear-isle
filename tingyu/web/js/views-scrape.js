/* 听屿 · views-scrape —— 由 app.js 拆分而来，行为与原实现一致 */
(() => {
  'use strict';
  const { $, S, StaleRoute, api, esc, icon, loadSidePlaylists, notifyScanDone, on, pruneQueue, toast, view } = window.TY;

const UP_ACCEPT = '.mp3,.flac,.m4a,.aac,.wav,.ogg,.opus,.ape,.wma,.dsf,.aiff,.aif,.lrc,.cue,.jpg,.jpeg,.png,.webp,.txt';

async function viewScrape() {
  const roots = (await api('/api/library/roots').catch(() => ({ items: [] }))).items || [];
  const root = roots[0] || null;
  const st = await api('/api/scan').catch(() => null);
  const cv = await api('/api/covers/enrich').catch(() => null);
  // 上次勾的字段记在服务端设置里（覆盖开关属于一次性决定，不记）
  const stg = (await api('/api/settings').catch(() => null)) || {};
  const savedFields = (stg.settings && stg.settings.scrapeFields) || [];
  // 上传/扫描/补封面都是管理员的活：普通账号只看不改，免得点下去全是 403。
  const isAdmin = !!S.admin;
  const scanTxt = (x) => {
    if (!x) return '未知';
    if (x.running) return x.total ? `扫描中 ${x.done}/${x.total}` : '扫描中…';
    if (x.error) return `上次失败：${x.error}`;
    return x.total ? `空闲（上次共 ${x.total} 首）` : '空闲';
  };
  const lastTxt = (x) => {
    if (!x || !x.total) return '—';
    const at = x.endedAt ? new Date(x.endedAt * 1000).toLocaleString('zh-CN', { hour12: false }) : '';
    return `共 ${x.total} 首 · 新增 ${x.added} · 更新 ${x.updated} · 移除 ${x.removed}${x.failed ? ` · 失败 ${x.failed}` : ''}${at ? ' · ' + at : ''}`;
  };
  const cvTxt = (x) => {
    if (!x || (!x.total && !x.running)) return '空闲';
    return x.running ? `补全中 ${x.done + x.failed}/${x.total || '?'}` : `上次：成功 ${x.done}，失败 ${x.failed}`;
  };

  view.innerHTML = `
    <div class="page-head"><h1>刮削</h1>
      <span class="sub">${root ? `上传去向：${esc(root.path)}\\上传\\<日期>` : '还没有曲库目录，先去「设置 › 曲库」加一个'}</span>
    </div>
    <div class="settings scrape-page">
      <section class="set-card">
        <div class="set-sec-title">上传音乐</div>
        ${isAdmin ? '' : '<p class="set-hint">当前账号不是管理员：这里只能看，上传、扫描、补封面要用管理员账号。</p>'}
        <div class="dropzone" id="upZone" tabindex="0" role="button" aria-label="上传音乐文件">
          <div class="dz-main">把文件拖到这里</div>
          <div class="dz-row">
            <button class="btn small" type="button" id="upPick">选择文件</button>
            <button class="btn ghost small" type="button" id="upPickDir">选择文件夹</button>
          </div>
          <div class="set-hint">mp3 / flac / m4a / aac / wav / ogg / ape / wma / dsf / aiff，可顺带传 lrc 与封面图；单文件 ≤ 1 GB，同名不覆盖</div>
        </div>
        <input type="file" id="upInput" multiple hidden accept="${UP_ACCEPT}">
        <input type="file" id="upDir" hidden webkitdirectory>
        <div class="up-prog" id="upProg" hidden>
          <div class="up-bar"><i id="upBar"></i></div>
          <div class="up-txt" id="upTxt"></div>
        </div>
        <ul class="up-list" id="upList" hidden></ul>
      </section>

      <section class="set-card">
        <div class="set-sec-title">扫描入库</div>
        <div class="row"><div class="k">扫描</div><div class="v" id="scState">${esc(scanTxt(st))}</div></div>
        <div class="row"><div class="k">上次结果</div><div class="v" id="scLast">${esc(lastTxt(st))}</div></div>
        <div class="set-save">
          <button class="btn primary small" type="button" id="scStart">开始扫描</button>
          <button class="btn ghost small" type="button" id="scForce">强制重读标签</button>
          <span class="set-hint">扫描在后台跑，进度自动刷新；上传完会自动扫一次</span>
        </div>
      </section>

      <section class="set-card">
        <div class="set-sec-title">补封面与专辑信息</div>
        <div class="row"><div class="k">补全</div><div class="v" id="cvState">${esc(cvTxt(cv))}</div></div>
        <div class="set-save">
          <button class="btn primary small" type="button" id="cvStart">补全缺封面</button>
          <label class="lbl">本次上限 <input id="cvLimit" type="number" min="1" max="2000" step="10" value="100"></label>
          <span class="set-hint">按「设置 ${icon('chevron-right')} 在线源」里的优先级抓，失败会留在下次重试</span>
        </div>
      </section>

      <section class="set-card">
        <div class="set-sec-title">按字段刮削</div>
        <p class="set-hint">勾几项就只写几项：没勾的字段一律不动；默认只补空字段，勾上「覆盖已有值」才改写。</p>
        <div class="scr-pick">
          <input class="scr-q" id="scrQ" type="search" placeholder="按歌名 / 歌手 / 专辑过滤" aria-label="过滤曲目">
          <button class="btn ghost small" type="button" id="scrAll">全选匹配项</button>
          <button class="btn ghost small" type="button" id="scrNone">清空选择</button>
          <span class="set-hint" id="scrCnt">正在读曲库…</span>
        </div>
        <div class="scr-mfilt" id="scrMiss" role="group" aria-label="按缺失字段筛选"></div>
        <div class="scr-list" id="scrList" role="group" aria-label="曲目列表"></div>
        <div class="scr-fields" role="group" aria-label="要刮的信息">
          <label class="scr-f"><input type="checkbox" id="scr-f-cover" checked> 封面</label>
          <label class="scr-f"><input type="checkbox" id="scr-f-album" checked> 专辑</label>
          <label class="scr-f"><input type="checkbox" id="scr-f-artist"> 歌手</label>
          <label class="scr-f"><input type="checkbox" id="scr-f-year"> 年份</label>
          <label class="scr-f"><input type="checkbox" id="scr-f-genre"> 曲风</label>
          <label class="scr-f"><input type="checkbox" id="scr-f-lyric"> 歌词</label>
        </div>
        <label class="lbl"><input type="checkbox" id="scrOvr"> 覆盖已有值</label>
        <div class="set-save">
          <button class="btn primary small" type="button" id="scrGo">开始刮削</button>
          <button class="btn ghost small" type="button" id="scrDry">先预检</button>
          <span class="set-hint">一次最多 50 首；年份 / 曲风源里没有时会标「源未提供」，不猜。</span>
        </div>
        <ul class="scr-res-list" id="scrRes" hidden></ul>
      </section>

      <section class="set-card">
        <div class="set-sec-title">其它刮削选项</div>
        <p class="set-hint">自动扫描间隔、文件名兜底规则、封面归属、歌词来源都在 <a href="#/settings/lib">设置 ${icon('chevron-right')} 曲库</a> 与 <a href="#/settings/sources">设置 ${icon('chevron-right')} 在线源</a>。</p>
      </section>
    </div>`;

  /* ---- 上传 ---- */
  const zone = $('#upZone');
  const input = $('#upInput');
  const dirInput = $('#upDir');
  const prog = $('#upProg');
  const bar = $('#upBar');
  const txt = $('#upTxt');
  const list = $('#upList');

  const renderResult = (d) => {
    const saved = d.saved || [];
    const skipped = d.skipped || [];
    if (!saved.length && !skipped.length) { list.hidden = true; return; }
    list.hidden = false;
    list.innerHTML = `
      ${saved.map(x => `<li class="up-item ok"><span class="ic">${icon('check')}</span><span class="nm">${esc(x.name)}</span><span class="sz">${esc(x.sizeTxt || '')}</span></li>`).join('')}
      ${skipped.map(x => `<li class="up-item bad"><span class="ic">!</span><span class="nm">${esc(x.name)}</span><span class="sz">${esc(x.reason || '跳过')}</span></li>`).join('')}
      <li class="up-sum">写入 ${saved.length} 个，跳过 ${skipped.length} 个，写入到 ${esc(d.dir || '')}</li>`;
  };

  const pollScan = async () => {
    for (let i = 0; i < 600; i++) {
      const x = await api('/api/scan').catch(() => null);
      if (!x) return;
      const a = $('#scState'), b = $('#scLast');
      if (a) a.textContent = scanTxt(x);
      if (b) b.textContent = lastTxt(x);
      if (!x.running) return;
      await new Promise(r => setTimeout(r, 1000));
    }
  };

  const upload = (fileList) => {
    const files = [...fileList];
    if (!files.length) return;
    if (!isAdmin) { toast('只有管理员能上传'); return; }
    if (!root) { toast('先加一个曲库目录'); return; }
    const fd = new FormData();
    files.forEach(f => fd.append('files', f, f.webkitRelativePath || f.name));
    prog.hidden = false;
    bar.style.width = '0%';
    txt.textContent = `准备上传 ${files.length} 个文件…`;
    list.hidden = true;
    const xhr = new XMLHttpRequest();
    xhr.open('POST', '/api/upload');
    if (S.token) xhr.setRequestHeader('Authorization', 'Bearer ' + S.token);
    xhr.upload.onprogress = (e) => {
      if (!e.lengthComputable) return;
      const pct = Math.round(e.loaded / e.total * 100);
      bar.style.width = pct + '%';
      txt.textContent = `上传中 ${pct}%（${(e.loaded / 1048576).toFixed(1)} / ${(e.total / 1048576).toFixed(1)} MB）`;
    };
    xhr.onerror = () => { txt.textContent = '网络中断，上传失败'; };
    xhr.onload = () => {
      let d = null;
      try { d = JSON.parse(xhr.responseText); } catch (_) { }
      if (xhr.status !== 200 || !d || d.code !== 0) {
        bar.style.width = '100%';
        txt.textContent = `上传失败（${xhr.status}）：${(d && d.message) || xhr.statusText}`;
        return;
      }
      const data = d.data || {};
      bar.style.width = '100%';
      txt.textContent = `上传完成：写入 ${(data.saved || []).length} 个，跳过 ${(data.skipped || []).length} 个`;
      renderResult(data);
      if (data.started) { toast('已开始扫描'); pollScan(); }
      else toast('已上传');
    };
    xhr.send(fd);
  };

  $('#upPick').onclick = () => input.click();
  $('#upPickDir').onclick = () => dirInput.click();
  input.onchange = () => { upload(input.files); input.value = ''; };
  dirInput.onchange = () => { upload(dirInput.files); dirInput.value = ''; };
  zone.onclick = (e) => { if (e.target === zone || e.target.classList.contains('dz-main')) input.click(); };
  // 自己处理键盘激活（全局兜底见到 defaultPrevented 就不会再补一次 click），
  // 键名要把旧浏览器的 'Spacebar' 别名一起认上。
  zone.onkeydown = (e) => { if (e.key === 'Enter' || e.key === ' ' || e.key === 'Spacebar') { e.preventDefault(); input.click(); } };
  zone.ondragover = (e) => { e.preventDefault(); zone.classList.add('drag'); };
  zone.ondragleave = () => zone.classList.remove('drag');
  zone.ondrop = (e) => {
    e.preventDefault();
    zone.classList.remove('drag');
    if (e.dataTransfer && e.dataTransfer.files) upload(e.dataTransfer.files);
  };

  /* ---- 扫描 / 补封面 ---- */
  $('#scStart').onclick = async () => {
    try {
      const d = await api('/api/scan', { method: 'POST' });
      toast(d.started ? '已开始扫描' : '扫描已在进行中');
      pollScan();
    } catch (e) { toast(e.message); }
  };
  $('#scForce').onclick = async () => {
    if (!confirm('强制重读所有文件的标签？大曲库会慢一些。')) return;
    try {
      await api('/api/scan?force=1', { method: 'POST' });
      toast('已开始重读标签');
      pollScan();
    } catch (e) { toast(e.message); }
  };
  $('#cvStart').onclick = async () => {
    const btn = $('#cvStart');
    btn.disabled = true;
    try {
      const limit = Math.max(1, Math.min(2000, Number($('#cvLimit').value) || 100));
      const d = await api('/api/covers/enrich', { method: 'POST', body: { limit } });
      toast(d.started ? '已开始补全' : '补全已在进行中');
      for (let i = 0; i < 4; i++) {
        await new Promise(r => setTimeout(r, 1500));
        const x = await api('/api/covers/enrich').catch(() => null);
        if (!x) break;
        const el = $('#cvState');
        if (el) el.textContent = cvTxt(x);
        if (!x.running) break;
      }
    } catch (e) { toast(e.message); }
    btn.disabled = false;
  };

  /* ---- 按字段刮削 ---- */
  const SCR_LABELS = { cover: '封面', album: '专辑', artist: '歌手', year: '年份', genre: '曲风', lyric: '歌词' };
  // 刮削结果的来源名：内置源 token 换成人看得懂的名字；未知的（第三方站）原样显示。
  const SCR_SRC = {
    kugou: '酷狗', netease: '网易云', qq: 'QQ音乐', kuwo: '酷我', migu: '咪咕',
    qianqian: '千千', gdstudio: 'GD工作室', gequbao: '歌曲宝', gequke: '歌曲阁',
    twot58: '58听', sidecar: '在线服务', enrich: '在线补全', local: '本地',
  };
  const SCR_ORDER = ['cover', 'album', 'artist', 'year', 'genre', 'lyric'];
  const scrList = $('#scrList');
  const scrQ = $('#scrQ');
  const scrCnt = $('#scrCnt');
  const scrRes = $('#scrRes');
  const picked = new Set();
  let scrTracks = null;   // 全量曲目只取一次；过滤在本地做
  let scrShown = [];      // 当前列表里显示出来的那些，全选只作用于它们
  let scrMissFilter = ''; // 缺失字段筛选：'' = 全部

  const scrFields = () => SCR_ORDER.filter(k => { const el = $(`#scr-f-${k}`); return el && el.checked; });

  // 上次勾过的字段：有就沿用（服务端存的是清洗后的已知字段，这里直接照抄）
  if (savedFields.length) {
    SCR_ORDER.forEach(k => {
      const el = $(`#scr-f-${k}`);
      if (el) el.checked = savedFields.includes(k);
    });
  }

  // 每首歌缺哪些字段：只判「空」，不做任何猜测；「未知」「无」这类占位词算缺
  const blank = (v) => { const s = String(v == null ? '' : v).trim(); return !s || s === '未知' || s === '无'; };
  const scrMissing = (t) => SCR_ORDER.filter(k => {
    if (k === 'cover') return !t.hasCover;
    if (k === 'lyric') return !t.lyricPath;
    if (k === 'year') return !(Number(t.year) > 0);
    return blank(t[k]);
  });

  const scrRow = (t) => {
    const miss = scrMissing(t);
    const tags = miss.length
      ? `<span class="scr-miss">${miss.map(k => `<i>缺${SCR_LABELS[k]}</i>`).join('')}</span>`
      : '<span class="scr-ok">齐全</span>';
    return `<label class="scr-row">
      <input type="checkbox" data-scr-id="${esc(t.id)}"${picked.has(t.id) ? ' checked' : ''}>
      <span class="scr-nm" title="${esc(t.title || '')}">${esc(t.title || '未命名')}</span>
      <span class="scr-ar">${esc(t.artist || '')}</span>
      <span class="scr-al">${esc(t.album || '未填专辑')}</span>
      ${tags}
    </label>`;
  };

  const scrCount = (hit, shown) => {
    const tail = hit > shown ? ` · 匹配 ${hit} 首，列表只显示前 ${shown} 首（用搜索缩小范围）` : ` · 共 ${hit} 首`;
    scrCnt.textContent = `已选 ${picked.size} 首${tail}`;
  };

  // 缺失汇总条：一眼看出整库缺什么、点一下只看缺这一项的歌
  const scrMissBar = () => {
    const bar = $('#scrMiss');
    if (!bar) return;
    const all = scrTracks || [];
    const cnt = {};
    SCR_ORDER.forEach(k => { cnt[k] = 0; });
    all.forEach(t => scrMissing(t).forEach(k => { cnt[k]++; }));
    const chip = (key, label, n) => `<button type="button" class="chip scr-mchip${scrMissFilter === key ? ' on' : ''}" data-miss="${key}">${label}<b>${n}</b></button>`;
    bar.innerHTML = chip('', '全部', all.length) + SCR_ORDER.filter(k => cnt[k]).map(k => chip(k, '缺' + SCR_LABELS[k], cnt[k])).join('');
    bar.querySelectorAll('[data-miss]').forEach(b => {
      b.onclick = () => { scrMissFilter = b.dataset.miss || ''; scrPaint(); };
    });
  };

  const scrPaint = () => {
    const kw = (scrQ.value || '').trim().toLowerCase();
    const all = scrTracks || [];
    let hit = kw
      ? all.filter(t => `${t.title || ''} ${t.artist || ''} ${t.album || ''}`.toLowerCase().includes(kw))
      : all.slice();
    if (scrMissFilter) hit = hit.filter(t => scrMissing(t).includes(scrMissFilter));
    scrShown = hit.slice(0, 300);
    scrList.innerHTML = scrShown.map(scrRow).join('') || '<p class="set-hint">没有匹配的曲目</p>';
    scrMissBar();
    scrCount(hit.length, scrShown.length);
    scrList.querySelectorAll('[data-scr-id]').forEach(cb => {
      cb.onchange = () => {
        if (cb.checked) picked.add(cb.dataset.scrId); else picked.delete(cb.dataset.scrId);
        scrCnt.textContent = `已选 ${picked.size} 首`;
      };
    });
  };

  const scrLoad = async () => {
    if (scrTracks) return;
    try {
      const d = await api('/api/tracks?limit=5000&sort=title');
      scrTracks = d.items || [];
    } catch (e) {
      scrTracks = [];
      scrList.innerHTML = `<p class="set-hint">读曲库失败：${esc(e.message)}</p>`;
      return;
    }
    scrPaint();
  };

  if (isAdmin) scrLoad(); else scrList.innerHTML = '<p class="set-hint">用管理员账号才能刮削。</p>';
  let scrTimer = 0;
  scrQ.oninput = () => { clearTimeout(scrTimer); scrTimer = setTimeout(scrPaint, 120); };
  $('#scrAll').onclick = () => { scrShown.forEach(t => picked.add(t.id)); scrPaint(); };
  $('#scrNone').onclick = () => { picked.clear(); scrPaint(); };

  const scrResultRow = (r) => {
    const NAME = (f) => SCR_LABELS[f] || f;
    const fmt = (arr, sep) => (arr || []).map(([f, v]) => `${NAME(f)}${sep}${v}`).join('，');
    // 每条改动后面标出这个值是哪个源给的：内置源翻成中文名，
    // 洛雪自定义源脚本记成 lx:<脚本名>，显示成「洛雪·脚本名」。
    const srcName = (s) => {
      if (!s) return '';
      if (s.startsWith('lx:')) return '洛雪·' + s.slice(3);
      return SCR_SRC[s] || s;
    };
    const ap = (r.applied || []).map(([f, v]) => {
      const s = srcName((r.sources || {})[f]);
      return `${esc(NAME(f))}${icon('arrow-left')}${esc(String(v))}${s ? `（${esc(s)}）` : ''}`;
    }).join('，');
    const sk = fmt(r.skipped, '：');
    const er = fmt(r.errors, '：');
    const cls = er ? ' bad' : (ap ? ' ok' : '');
    const candSrc = srcName(r.source);
    return `<li class="scr-res${cls}">
      <span class="nm">${esc(r.title || r.id || '')}${r.artist ? ' · ' + esc(r.artist) : ''}</span>
      ${ap ? `<span class="ap">${ap}</span>` : ''}
      ${sk ? `<span class="sk">${esc(sk)}</span>` : ''}
      ${er ? `<span class="er">${esc(er)}</span>` : ''}
      ${r.candidate ? `<span class="cd">候选：${esc(r.candidate)}${candSrc ? ' · 来自 ' + esc(candSrc) : ''}</span>` : ''}
    </li>`;
  };

  // 「预检」和「真跑」共用一个结果区：每次请求记一个序号，过期回包直接丢弃，
  // 并且跑的时候两个按钮都禁用——否则同时点会互相覆盖结果。
  let scrSeq = 0;
  const scrRun = async (dryRun) => {
    if (!isAdmin) { toast('只有管理员能刮削'); return; }
    // 后端一次最多 50 首（scrapeMaxTracks），前端「全选匹配项」会勾到 300 条，
    // 不裁剪的话按 UI 提示操作必然吃 400。超出的部分直接截断并提示分批。
    const pickedAll = [...picked];
    const ids = pickedAll.slice(0, 50);
    if (!ids.length) { toast('先勾几首歌'); return; }
    if (pickedAll.length > ids.length) {
      toast(`一次最多 50 首，已只取前 50 首（还剩 ${pickedAll.length - ids.length} 首，请分批）`);
    }
    const fields = scrFields();
    if (!fields.length) { toast('至少选一项要刮的信息'); return; }
    // 记住这次的选择；写设置失败不该挡住刮削本身，所以不 await、不弹错
    api('/api/settings', { method: 'PUT', body: { scrapeFields: fields } }).catch(() => { });
    const seq = ++scrSeq;
    const goBtn = $('#scrGo'), dryBtn = $('#scrDry');
    if (goBtn) goBtn.disabled = true;
    if (dryBtn) dryBtn.disabled = true;
    scrRes.hidden = false;
    scrRes.innerHTML = '<li class="set-hint">逐首找候选，每首最多几秒；50 首要等一会儿…</li>';
    try {
      const d = await api('/api/scrape', { method: 'POST', body: { ids, fields, overwrite: !!$('#scrOvr').checked, dryRun } });
      if (seq !== scrSeq) return; // 后一次点击已经接管结果区
      // 预检时 touched 表示「照这样跑会改几首」，别写成「改动 0 首」让人以为没戏
      const head = `${dryRun ? '预检' : '完成'}：${d.total} 首，${dryRun ? '会改' : '改动'} ${d.touched} 首，字段 ${esc((d.fields || []).map(f => SCR_LABELS[f] || f).join('、'))}`;
      scrRes.innerHTML = `<li class="set-hint">${head}</li>` + (d.results || []).map(scrResultRow).join('');
      if (!dryRun && d.touched) {
        // 专辑/歌手分组在服务端已重建；这里的曲库缓存要重取，否则列表还显示旧专辑
        scrTracks = null;
        await scrLoad();
        scrPaint();
      }
    } catch (e) {
      if (seq !== scrSeq) return;
      scrRes.innerHTML = `<li class="set-hint">失败：${esc(e.message)}</li>`;
    }
    if (seq !== scrSeq) return;
    if (goBtn) goBtn.disabled = false;
    if (dryBtn) dryBtn.disabled = false;
  };
  $('#scrGo').onclick = () => scrRun(false);
  $('#scrDry').onclick = () => scrRun(true);

  if (st && st.running) pollScan();
  if (!isAdmin) {
    ['#upPick', '#upPickDir', '#scStart', '#scForce', '#cvStart', '#scrGo', '#scrDry', '#scrAll', '#scrNone'].forEach((sel) => {
      const b = $(sel);
      if (b) b.disabled = true;
    });
    zone.classList.add('off');
  }
}

async function pollScan() {
  if (S.scanning) return;
  S.scanning = true;
  const tick = async () => {
    try {
      // 扫描进度跟当前路由无关：用 anyRoute 免得切页时被 StaleRoute 打断，
      // 打断后 S.scanning 会被置 false，进度条就永远停在「扫描中 x/y」。
      const st = await api('/api/scan', {}, { anyRoute: true });
      const el = $('#scanState');
      if (st.running) {
        el.textContent = `扫描中 ${st.done}/${st.total}`;
        if (st.total) $('#scanBtn').textContent = `${Math.round((st.done / st.total) * 100)}%`;
        setTimeout(tick, 800);
      } else {
        S.scanning = false;
      // total 是「这次扫描走了多少个文件」，不等于曲库曲目数（去重/未变的不入库），
      // 所以这里写「个文件」，别让人以为库里只有这么多首。
      el.textContent = `上次扫描：${st.total} 个文件 · 新增 ${st.added} · 更新 ${st.updated}`;
        $('#scanBtn').textContent = '扫描曲库';
        notifyScanDone(st);
        if (st.total) { window.TY.route(); loadSidePlaylists(); pruneQueue(); }
      }
    } catch (_) { S.scanning = false; }
  };
  tick();
}


  Object.assign(window.TY, {
    UP_ACCEPT,
    pollScan,
    viewScrape
  });
})();
