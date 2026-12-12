/* 听屿 · views-online —— 由 app.js 拆分而来，行为与原实现一致 */
(() => {
  'use strict';
  const { $, $$, BRAND_SVG, S, a11yToggles, api, applyPlayRate, audio, desktopNotify, dialog, esc, fmtDur, humanBytes, humanErr, icon, imgSrc, loadLyric, loadSidePlaylists, on, optSelectHTML, pageSize, pageState, playQueue, renderQueue, saveQueue, sess, shortClipLimit, shortClipOff, store, toast, view } = window.TY;

let pageSizeCache = parseInt(store.getItem('ty_page_size2') || '30', 10) || 30;
const ONLINE_SOURCES = [
  ['netease', '网易云'], ['qq', 'QQ音乐'], ['kugou', '酷狗'], ['kuwo', '酷我'],
  ['migu', '咪咕'], ['qianqian', '千千'], ['fivesing', '5sing'], ['joox', 'JOOX'],
  ['bodian', '波点'], ['streetvoice', '街声'], ['soda', '汽水'], ['bilibili', 'B站'],
  ['moov', 'MOOV'], ['jiosaavn', 'JioSaavn'], ['audius', 'Audius'], ['jamendo', 'Jamendo'],
  ['fma', 'FMA'], ['ccmixter', 'ccMixter'], ['opengameart', 'OpenGameArt'], ['wikimediacommons', '维基共享'],
  ['soundcloud', 'SoundCloud', 1], ['youtube', 'YouTube', 1], ['spotify', 'Spotify', 1],
  ['tidal', 'Tidal', 1], ['qobuz', 'Qobuz', 1], ['deezer', 'Deezer', 1], ['apple', 'Apple Music', 1],
  ['suno', 'Suno', 1],
];
const CRED_SOURCES = new Set(ONLINE_SOURCES.filter(s => s[2]).map(([k]) => k));
const COMMON_SOURCES = ONLINE_SOURCES.slice(0, 8);
const EXTRA_SOURCES = ONLINE_SOURCES.slice(8);
// 「更多源」展开状态，跨切换页面保留
let srcExpanded = store.getItem('ty_src_more') === '1';

function onlineSources() {
  const raw = store.getItem('ty_src') || 'netease,kuwo,migu,qq';
  return new Set(raw.split(',').filter(Boolean));
}

function saveOnlineSources(set) {
  store.setItem('ty_src', Array.from(set).join(','));
}

// 「只看可播」开关：隐藏探活结果为不可播的行，状态跨刷新保留
// 这两个开关会被 views-settings.js 跨模块读写，所以直接挂在 window.TY 上
// （局部 let 经 Object.assign 只给快照，别的模块写不进来也读不到最新值）。
window.TY.state.onlyPlayable = store.getItem('ty_only_playable') === '1';

// 「边听边存」开关：以服务端 settings.autosave_preview 为准，localStorage 只是离线镜像
window.TY.state.autoSavePreview = store.getItem('ty_autosave') === '1';

// 源 key -> 中文名；认不出来的原样显示，别让用户看到一串英文 key
function srcLabel(k) {
  const hit = ONLINE_SOURCES.find(([key]) => key === k);
  return hit ? hit[1] : (k || '未知源');
}

// 音质三档：直接改服务端 settings.preferFormat（兜底换源时按它挑格式）
const QFMT = [['flac', '无损优先'], ['mp3-320', '高码率'], ['mp3-128', '省流量']];
let preferFormatCache = (() => {
  try { return store.getItem('ty_prefer_format') || 'flac'; } catch (_) { return 'flac'; }
})();
// 回填竞态：进页面时发的 /api/settings 可能比用户点选更晚回来，
// 用序号挡掉过期回包，别让旧值盖掉刚选中的档位。
let qfmtSeq = 0;

function qfmtName(v) {
  const hit = QFMT.find(([k]) => k === v);
  return hit ? hit[1] : (v || '不限');
}

// 实际格式标注：无损容器直接写「无损」，其余原样大写（MP3 / M4A / AAC…）
function fmtLabel(ext) {
  const e = String(ext || '').toLowerCase().replace(/^\./, '');
  if (!e) return '';
  return ['flac', 'ape', 'wav', 'alac', 'dsf', 'dff'].includes(e) ? '无损' : e.toUpperCase();
}

// sidecar/后端的错误是写给机器看的（timeout after 25s / cooling down 31s /
// TimeoutError: ...），这里翻成一句人话。认不出来的原样返回，
// 保证任何真实原因都不会被吞掉（调用方还会把原文挂到 title 上）。
let onlineTab = 'song';

let onlineCache = null;      // {key, items} 最近一次歌曲搜索结果
let searching = false;       // 是否有一轮搜索在跑（同一时刻只允许一轮）
let forceSearch = false;     // 点「搜索」时置位：跳过缓存强制重新拉
// 搜索结果落盘缓存：刷新页面/重开浏览器都还在，30 分钟过期
const SEARCH_CACHE_TTL = 30 * 60 * 1000;
function loadSearchCache(key) {
  try {
    const c = JSON.parse(store.getItem('ty_search_cache') || 'null');
    if (c && c.key === key && Date.now() - c.ts < SEARCH_CACHE_TTL && Array.isArray(c.items) && c.items.length) return c;
  } catch (_) { }
  return null;
}
function saveSearchCache(key, items) {
  try {
    store.setItem('ty_search_cache', JSON.stringify({ key, ts: Date.now(), items: items.slice(0, 100) }));
  } catch (_) { /* 配额满了就算了 */ }
}
let onlineRestored = false;  // 只自动恢复一次，避免来回跳

/* ---- 在线搜索选项：匹配方式 / 音质 / 歌词源，统一存 ty_online_opts ---- */
const ONLINE_OPTS_DEF = { match: 'smart', quality: 'auto', lyric: 'auto' };
const ONLINE_MATCH_OPTS = [['smart', '智能'], ['title', '歌名精确'], ['contains', '歌名包含'], ['singer', '歌手'], ['album', '专辑']];
const ONLINE_QUALITY_OPTS = [['auto', '跟随设置'], ['lossless', '无损'], ['320k', '320k'], ['128k', '128k']];
const ONLINE_LYRIC_OPTS = [['auto', '自动'], ['netease', '网易云'], ['qq', 'QQ音乐'], ['kugou', '酷狗'], ['kuwo', '酷我'], ['migu', '咪咕']];
function loadOnlineOpts() {
  let raw = null;
  try { raw = JSON.parse(store.getItem('ty_online_opts') || 'null'); } catch (_) { }
  const valid = (k, list) => (raw && list.some(([v]) => v === raw[k])) ? raw[k] : ONLINE_OPTS_DEF[k];
  return { match: valid('match', ONLINE_MATCH_OPTS), quality: valid('quality', ONLINE_QUALITY_OPTS), lyric: valid('lyric', ONLINE_LYRIC_OPTS) };
}
const onlineOpts = loadOnlineOpts();
function onlineOpt(k) { return onlineOpts[k] || ONLINE_OPTS_DEF[k]; }
function saveOnlineOpts() {
  try { store.setItem('ty_online_opts', JSON.stringify(onlineOpts)); } catch (_) { }
}
function songCacheKey(kw) {
  // 前缀带缓存版本：改后端字段（比如给结果补封面）后升一下，免得页面还在用旧的空封面结果
    return 'v4|song|' + kw + '|' + Array.from(onlineSources()).sort().join(',') + '|m:' + onlineOpt('match');
}

function saveOnlineState(tab, q) {
  try { sess.setItem('ty_online_state', JSON.stringify({ tab, q })); } catch (_) { }
}
function loadOnlineState() {
  try { return JSON.parse(sess.getItem('ty_online_state') || 'null'); } catch (_) { return null; }
}

// 在线页的 tab / 源 chip / 画质 chip / 「只看可播」全是 <span>：没有 role、没有 tabindex，
// 键盘永远 Tab 不到，读屏也不知道它们是可切换的开关。渲染后统一补语义与可达性，
// 再配合下面全局的 Enter/Space 转 click，键盘才真的能用。
let onlineViewSeq = 0;
const chartState = { list: [], cur: null, seq: 0 };
// 记住上次看的榜：每次进「排行榜」都从第一个（网易云热歌）开始，
// 用惯了酷狗/QQ 的人会觉得「怎么又跳回网易云了」。
const CHART_LAST = 'ty_chart_last';
function chartLast() {
  try { return JSON.parse(store.getItem(CHART_LAST) || 'null'); } catch (_) { return null; }
}
function setChartLast(source, id) {
  try { store.setItem(CHART_LAST, JSON.stringify({ source, id })); } catch (_) {}
}

async function loadCharts() {
  const box = $('#chartChips');
  if (!box) return;
  try {
    const d = await api('/api/online/charts');
    chartState.list = d.items || [];
  } catch (e) {
    box.innerHTML = `<span class="sub">榜单目录取不到：${esc(humanErr(e))}</span>`;
    return;
  }
  box.innerHTML = chartState.list.map(c =>
    `<span class="chip ${chartState.cur && chartState.cur.id === c.id && chartState.cur.source === c.source ? 'on' : ''}"
       data-chart="${esc(c.id)}" data-chart-src="${esc(c.source)}"
       title="${esc(srcLabel(c.source))} · ${esc(c.name)}${c.count ? ' · ' + c.count + ' 首' : ''}">${esc(srcLabel(c.source))} · ${esc(c.name)}</span>`).join('');
  $$('#chartChips [data-chart]').forEach(el => {
    el.onclick = () => openChart(el.dataset.chartSrc, el.dataset.chart);
  });
  if (!chartState.cur && chartState.list.length) {
    // 优先回到上次看的那张榜；它已经不在目录里（改版/下架）就退回第一个
    const last = chartLast();
    const hit = last && chartState.list.find(c => c.source === last.source && c.id === last.id);
    const first = hit || chartState.list[0];
    openChart(first.source, first.id);
  }
}

async function openChart(source, id) {
  const head = $('#chartHead'), list = $('#onlineList');
  if (!head || !list) return;
  const seq = ++chartState.seq;
  chartState.cur = { source, id };
  setChartLast(source, id);
  // 开榜单同样让在途搜索失效（用户可能从搜索结果直接点进排行榜）
  onlineViewSeq++;
  $$('#chartChips [data-chart]').forEach(x => x.classList.toggle('on', x.dataset.chart === id && x.dataset.chartSrc === source));
  head.innerHTML = '<span class="sub">取榜单中…</span>';
  list.innerHTML = '';
  try {
  // fresh=1：界面上承诺「打开即实时取」，别把 10 分钟前的缓存当实时榜单。
  const d = await api(`/api/online/chart?source=${encodeURIComponent(source)}&id=${encodeURIComponent(id)}&fresh=1`);
    if (seq !== chartState.seq) return; // 用户已经点了别的榜
    const items = d.items || [];
    const name = (d.name ? d.name : '榜单') + ' · ' + srcLabel(source || d.source || '');
    head.innerHTML = `<div class="chart-title"><b>${esc(name)}</b>
      <span class="sub">${items.length} 首 · 打开即实时取</span>
      <button class="btn ghost small" id="chartSave" style="margin-left:auto">存为我的歌单</button></div>
      <div class="sub" id="chartSaveState"></div>`;
    list.innerHTML = onlineTable(items, 'chart', { playlist: true });
    // 榜单同样要补「格式 / 音质 / 大小」：这些列是懒加载的，
    // 搜索结果里有、榜单里没有，用户看到的就是一排「-」。
    enrichMeta(list);
    const save = $('#chartSave');
    if (save) save.onclick = () => saveChartAsPlaylist(name, d.cover || '', items);
  } catch (e) {
    if (seq !== chartState.seq) return;
    head.innerHTML = `<div class="errbox">${esc(humanErr(e))}</div>`;
  }
}

// 把整榜存成自己的歌单：只登记虚拟曲目（不下载），播放时实时取流——
// 与「在线歌单」页的「收藏歌单（不下载）」同一条链路。整单下载是另一条路
// （/api/online/playlist/import），点一次要下 200 首，慢且占盘。
async function saveChartAsPlaylist(name, cover, items) {
  const btn = $('#chartSave');
  if (!items.length) { toast('这个榜没有曲目'); return; }
  if (btn) { btn.disabled = true; btn.textContent = '提交中…'; }
  try {
    const r = await api('/api/online/playlist/favorite', {
      method: 'POST',
      body: {
        name: `${name}（${new Date().toLocaleDateString('zh-CN')}）`,
        cover: cover || (items[0] && items[0].cover) || '',
        tracks: items.slice(0, 200).map(x => ({
          source: x.source, id: x.id, name: x.name, singer: x.singer,
          album: x.album, cover: x.cover || '',
          duration_s: Number(x.duration_s) || Number(x.duration) || 0,
        })),
      },
    });
    const el = $('#chartSaveState');
    if (el) el.textContent = '';
    toast(`已存成歌单（${(r && r.count) || 0} 首，播放时实时取流），左侧「歌单」里可打开`);
    refreshAfterPlaylistChange((r && r.playlistId) || '');
  } catch (e) {
    toast('保存失败：' + humanErr(e));
  } finally {
    if (btn) { btn.disabled = false; btn.textContent = '存为我的歌单'; }
  }
}

// 歌单增删后统一刷新：侧栏（数量、缩略图）和「当前正停在这个歌单页」的列表都要重画，
// 否则用户会以为没生效、只能按 F5。
function refreshAfterPlaylistChange(pid) {
  const p = loadSidePlaylists();
  const m = (location.hash || '').match(/^#\/playlist\/([^/?]+)/);
  if (m && (!pid || decodeURIComponent(m[1]) === pid)) window.TY.route();
  return p;
}

async function viewOnline(query) {
  // 换页签/换页面：让还在跑的流式搜索立刻失效，别把结果画到别的列表里
  onlineViewSeq++;
  const p = new URLSearchParams(query || '');
  const tab = p.get('tab') || onlineTab;
  onlineTab = tab;
  const kw = p.get('q') || '';
  const picked = onlineSources();

  // 从别的页面切回「在线搜歌」（含浏览器后退）时，恢复上次的关键词与标签
  if (!kw && !p.get('tab')) {
    const saved = loadOnlineState();
    if (saved && (saved.q || saved.tab === 'dl')) {
      onlineRestored = true;
      return viewOnline('q=' + encodeURIComponent(saved.q || '') + '&tab=' + (saved.tab || 'song'));
    }
  }
  saveOnlineState(tab, kw);

  let health = null, herr = '';
  try {
    health = await api('/api/online/health');
  } catch (e) {
    herr = e.message;
  }

  view.innerHTML = `
    <div class="page-head">
      <h1>在线搜歌</h1>
      <span class="sub">${health ? '服务在线 · ' + esc(health.musicdl || '') : '服务未连接'}</span>
    </div>
    <div class="tabs">
      <span class="tab ${tab === 'song' ? 'on' : ''}" data-tab="song">搜歌曲</span>
      <span class="tab ${tab === 'artist' ? 'on' : ''}" data-tab="artist">搜歌手</span>
      <span class="tab ${tab === 'pl' ? 'on' : ''}" data-tab="pl">搜歌单</span>
      <span class="tab ${tab === 'chart' ? 'on' : ''}" data-tab="chart">排行榜</span>
      <span class="tab ${tab === 'dl' ? 'on' : ''}" data-tab="dl">下载记录</span>
    </div>
    ${tab === 'pl' ? `<div class="chips">${PL_SOURCES.map(([k, n]) =>
      `<span class="chip ${plSrc() === k ? 'on' : ''}" data-plsrc="${k}">${n}</span>`).join('')}</div>` : ''}
    ${tab === 'dl' || tab === 'chart' ? '' : `<div class="online-bar">
      <input id="onlineQ" placeholder="${tab === 'artist' ? '搜歌手，例如：周杰伦、邓紫棋' : (tab === 'pl' ? '搜索歌单，例如：周杰伦 精选' : '搜索全网歌曲，例如：稻香 周杰伦')}" value="${esc(kw)}">
      <select id="onlineLimit" title="每个源取多少条" style="width:auto;padding:6px 8px"><option value="20">20 条/源</option><option value="50" selected>50 条/源</option><option value="100">100 条/源</option></select>${tab === 'song' ? `
      <label class="lbl">匹配${optSelectHTML('optMatch', ONLINE_MATCH_OPTS, onlineOpt('match'))}</label>
      <label class="lbl">音质${optSelectHTML('optQuality', ONLINE_QUALITY_OPTS, onlineOpt('quality'))}</label>
      <label class="lbl">歌词${optSelectHTML('optLyric', ONLINE_LYRIC_OPTS, onlineOpt('lyric'))}</label>` : ''}<button class="btn primary" id="onlineSearch">搜索</button>
    </div>`}
    ${tab === 'song' ? `<div class="chips">${COMMON_SOURCES.map(([k, n, cred]) =>
      `<span class="chip ${picked.has(k) ? 'on' : ''}" data-src="${esc(k)}"${cred ? ' title="需要登录/凭据，未配置时无结果"' : ''}>${n}${cred ? '<i class="cred">凭据</i>' : ''}</span>`).join('')}
      <span class="chip more" id="moreSrc">${srcExpanded ? '收起源' : '更多源 ' + EXTRA_SOURCES.length}</span>
      <span class="chip only-playable ${window.TY.state.onlyPlayable ? 'on' : ''}" id="onlyPlayable"
        title="隐藏探活判定为不可播的结果">只看可播</span></div>
      ${srcExpanded ? `<div class="chips chips-more">${EXTRA_SOURCES.map(([k, n, cred]) =>
        `<span class="chip ${picked.has(k) ? 'on' : ''}" data-src="${esc(k)}"${cred ? ' title="需要登录/凭据，未配置时无结果"' : ''}>${n}${cred ? '<i class="cred">凭据</i>' : ''}</span>`).join('')}</div>` : ''}` : ''}
    ${tab === 'song' ? `<div class="chips chips-qfmt">${QFMT.map(([v, n]) =>
      `<span class="chip qfmt ${preferFormatCache === v ? 'on' : ''}" data-qfmt="${v}"
        title="跨源兜底时优先要这种格式（同时写入下载音质偏好）">${n}</span>`).join('')}
      <span class="qfmt-note" id="qfmtNote">兜底格式：${qfmtName(preferFormatCache)}</span></div>` : ''}
    <div class="online-status" id="onlineStatus"></div>
    ${herr ? `<div class="errbox">${esc(herr)}（检查 SY_ONLINE_URL 与 sidecar 状态）</div>` : ''}
    ${tab === 'chart' ? `<div class="chips" id="chartChips">加载中…</div>
      <div class="chart-head" id="chartHead"></div>` : ''}
    <div id="onlineList"></div>
    <div class="only-note" id="onlyNote" hidden></div>
  `;
  a11yToggles(view);

  // 排行榜：目录常驻，点一个榜就把曲目铺到下面的列表里（与搜索结果同一个渲染器）
  if (tab === 'chart') loadCharts();

  // 非搜歌页签不需要搜索状态条；清空并隐藏，避免上一轮的残留文案挂在这里
  if (tab !== 'song') {
    const st0 = $('#onlineStatus');
    if (st0) { st0.textContent = ''; st0.title = ''; st0.hidden = true; }
  }

  $$('#view .tab').forEach(el => {
    el.onclick = () => viewOnline((kw ? 'q=' + encodeURIComponent(kw) + '&' : '') + 'tab=' + el.dataset.tab);
  });
  $$('#view [data-plsrc]').forEach(c => {
    c.onclick = () => {
      store.setItem('ty_pl_src', c.dataset.plsrc);
      viewOnline((kw ? 'q=' + encodeURIComponent(kw) + '&' : '') + 'tab=pl');
    };
  });
  $$('#view .chip[data-src]').forEach(c => {
    c.onclick = () => {
      const s = onlineSources();
      const k = c.dataset.src;
      if (s.has(k)) s.delete(k); else s.add(k);
      saveOnlineSources(s);
      viewOnline((kw ? 'q=' + encodeURIComponent(kw) + '&' : '') + 'tab=song');
    };
  });
  const onlyChip = $('#onlyPlayable');
  if (onlyChip) onlyChip.onclick = () => setOnlyPlayable(!window.TY.state.onlyPlayable);
  // 音质三档：写服务端 settings.preferFormat，兜底换源时按它挑格式
  $$('#view [data-qfmt]').forEach(c => {
    c.onclick = async () => {
      const v = c.dataset.qfmt;
      const seq = ++qfmtSeq;
      try {
        // PUT 的字段都是指针语义，只发 preferFormat 不会覆盖其它设置
        await api('/api/settings', { method: 'PUT', body: { preferFormat: v } });
        if (seq !== qfmtSeq) return;
        preferFormatCache = v;
        try { store.setItem('ty_prefer_format', v); } catch (_) { }
        $$('#view [data-qfmt]').forEach(x => x.classList.toggle('on', x.dataset.qfmt === v));
        const note = $('#qfmtNote');
        if (note) note.textContent = '兜底格式：' + qfmtName(v);
        toast('音质偏好：' + qfmtName(v));
      } catch (e) { toast('设置失败：' + e.message); }
    };
  });
  // 首次进来把服务端真实偏好同步到 chips（本地缓存可能落后）
  if (tab === 'song') {
    const seq = qfmtSeq;
    api('/api/settings').then(s => {
      if (seq !== qfmtSeq) return;            // 用户已经点过，回包过期
      const v = s && s.settings && s.settings.preferFormat;
      if (!v || v === preferFormatCache) return;
      preferFormatCache = v;
      try { store.setItem('ty_prefer_format', v); } catch (_) { }
      $$('#view [data-qfmt]').forEach(x => x.classList.toggle('on', x.dataset.qfmt === v));
      const note = $('#qfmtNote');
      if (note) note.textContent = '兜底格式：' + qfmtName(v);
    }).catch(() => { });
  }
  const moreChip = $('#moreSrc');
  if (moreChip) moreChip.onclick = () => {
    srcExpanded = !srcExpanded;
    store.setItem('ty_src_more', srcExpanded ? '1' : '0');
    viewOnline((kw ? 'q=' + encodeURIComponent(kw) + '&' : '') + 'tab=song');
  };
  const go = () => {
    const el = $('#onlineQ');
    if (!el) return;
    const q = el.value.trim();
    if (!q) return;
    forceSearch = true;
    viewOnline('q=' + encodeURIComponent(q) + '&tab=' + onlineTab);
  };
  if ($('#onlineSearch')) $('#onlineSearch').onclick = go;
  // 每源条数记住上次选择（设置页也读这个值）
  const limSel = $('#onlineLimit');
  if (limSel) {
    const saved = store.getItem('ty_online_limit');
    if (saved) limSel.value = saved;
    limSel.onchange = () => {
      try { store.setItem('ty_online_limit', limSel.value); } catch (_) { }
    };
  }
  if ($('#onlineQ')) $('#onlineQ').addEventListener('keydown', e => { if (e.key === 'Enter') go(); });
  // 切「按歌曲 / 按歌手」：记住选择，有词就立刻按新口径重搜
  const scopeSel = $('#onlineScope');
  if (scopeSel) {
    scopeSel.onchange = () => {
      setScope(scopeSel.value);
      const el = $('#onlineQ');
      const q = el ? el.value.trim() : kw;
      if (!q) { viewOnline('tab=song'); return; }
      forceSearch = true;
      viewOnline('q=' + encodeURIComponent(q) + '&tab=song');
    };
  }

  // 三个选项切换后立即落盘；有搜索结果就按当前关键词重搜一遍
  [['optMatch', 'match'], ['optQuality', 'quality'], ['optLyric', 'lyric']].forEach(([id, key]) => {
    const sel = $('#' + id);
    if (!sel) return;
    sel.onchange = () => {
      onlineOpts[key] = sel.value;
      saveOnlineOpts();
      if (tab === 'song' && kw) {
        forceSearch = true;
        viewOnline('q=' + encodeURIComponent(kw) + '&tab=song');
      }
    };
  });

  if (tab === 'dl') { await renderDownloads(); return; }

  // 按歌手口径没有「流式多源」这回事：一次聚合请求出结果，也不吃歌曲缓存。
  const artistMode = tab === 'artist';
  const cacheKey = tab === 'song' ? songCacheKey(kw) : tab + '|' + kw + '|' + Array.from(picked).sort().join(',');
  if (!artistMode && tab === 'song' && kw && !forceSearch) {
    // 先看内存缓存，再看落盘的（刷新页面/重开浏览器都还在）
    const mem = (onlineCache && onlineCache.key === cacheKey) ? onlineCache.items : null;
    const disk = mem ? null : loadSearchCache(cacheKey);
    const items = mem || (disk && disk.items);
    if (items && items.length) {
      $('#onlineList').innerHTML = onlineTable(items, '');
      const ago = disk ? Math.max(0, Math.round((Date.now() - disk.ts) / 60000)) : 0;
      $('#onlineStatus').textContent = `${disk ? '缓存' : '本次结果'} · ${items.length} 条`
        + (disk ? ` · ${ago} 分钟前` : '') + '（点「搜索」重新拉取）';
      applyProbeMarks();
      // 缓存回显同样要补「格式/音质/大小」：这些列不跟着 items 一起存，
      // 不补的话从缓存打开就是一排「-」（刷新后重新搜又有了，最容易被当成随机 bug）。
      enrichMeta($('#onlineList'));
      probeItems(items);
      return;
    }
  }

  if (!kw) {
    $('#onlineList').innerHTML = tab === 'pl'
      ? '<p class="empty">输入关键词搜歌单；点开歌单可整单试听/下载</p>'
      : '<p class="empty">输入关键词开始搜索；点 ' + icon('play') + ' 可以先试听，满意再下载</p>';
    return;
  }
  if (tab === 'pl') {
    await searchPlaylists(kw);
  } else if (tab === 'artist') {
    await searchArtists(kw);
  } else {
    await streamSearch(kw, picked);
  }
}

// 流式搜索：sidecar 每个源一返回就写一行，这里收到就渲染，
// 不用等 QQ/酷狗 那 25 秒超时。
// 搜索按钮的禁用状态必须在「任何」出口复位：早先只有 done 分支复位，
// 网络失败 / 非 2xx / 读流中断三条 return 路径会把 searching 和 disabled 永久留下，
// 表现为搜索按钮再也点不动（只能刷新页面）。所以外层统一兜 finally。
// 在线搜索的两种口径：按歌曲（默认）/ 按歌手。歌手口径由后端把一次歌曲搜索
// 的结果按演唱者聚合，点歌手名再落回歌曲口径按名字搜 —— 等于现拼一个歌手页。
function scopeNow() {
  try { return store.getItem('ty_online_scope') === 'artist' ? 'artist' : 'song'; } catch (_) { return 'song'; }
}
function setScope(v) {
  try { store.setItem('ty_online_scope', v === 'artist' ? 'artist' : 'song'); } catch (_) { }
}

async function searchArtists(kw) {
  const box = $('#onlineList');
  const st = $('#onlineStatus');
  const btn = $('#onlineSearch');
  if (btn) btn.disabled = true;
  box.innerHTML = '<p class="empty">搜索中…</p>';
  if (st) st.textContent = '';
  try {
    const getArtists = () => api('/api/online/artists?q=' + encodeURIComponent(kw) +
      '&sources=' + encodeURIComponent(Array.from(onlineSources ? onlineSources() : []).join(',')));
    let d = await getArtists();
    let items = (d && d.items) || [];
    // 源站偶发超时（各家接口时快时慢）：空结果且错在超时，就自动再打一次，
    // 免得用户对着「没搜到歌手」自己点第二遍。
    const timedOut = (r) => ((r && r.errors) || []).some(e => /timeout|timed out|deadline|超时/i.test(String(e.error || '')));
    if (!items.length && timedOut(d)) {
      if (st) st.textContent = '源站这次没应答，正在重试…';
      await new Promise(r => setTimeout(r, 600));
      d = await getArtists();
      items = (d && d.items) || [];
    }
    if (!items.length) {
      const errs = (d && d.errors) || [];
      box.innerHTML = `<p class="empty">没搜到歌手。${errs.length
        ? '（' + errs.slice(0, 3).map(e => esc(srcLabel(e.source)) + '：' + esc(humanErr(e.error || '超时'))).join('；') + '）'
        : '换个更短的名字试试，或者切到「按歌曲」直接搜歌名。'}</p>`;
      if (st) st.textContent = '0 位歌手';
      return;
    }
    box.innerHTML = `<div class="artist-grid">${items.map((a, i) => `
      <button type="button" class="artist-card" data-artist="${i}">
        <span class="artist-face">${a.cover
          ? `<img src="${esc(a.cover)}" alt="" loading="lazy">`
          : '<span class="artist-face-ph">' + icon('music') + '</span>'}</span>
        <span class="artist-meta"><b>${esc(a.name)}</b>
          <small>${a.count} 首${a.source ? ' · ' + esc(srcLabel(a.source)) : ''}</small></span>
      </button>`).join('')}</div>`;
    if (st) st.textContent = `${items.length} 位歌手（点名字看他的歌）`;
    box.querySelectorAll('[data-artist]').forEach(el => {
      el.onclick = () => {
        const a = items[Number(el.dataset.artist)];
        if (!a) return;
        setScope('song');
        forceSearch = true;
        viewOnline('q=' + encodeURIComponent(a.name) + '&tab=song');
      };
    });
  } catch (e) {
    box.innerHTML = `<p class="empty">搜歌手失败：${esc(e.message)}</p>`;
    if (st) st.textContent = '';
  } finally {
    if (btn) btn.disabled = false;
  }
}

async function streamSearch(kw, picked) {
  const btn = $('#onlineSearch');
  searching = true;
  if (btn) btn.disabled = true;
  try {
    await streamSearchInner(kw, picked);
  } finally {
    searching = false;
    if (btn) btn.disabled = false;
  }
}

async function streamSearchInner(kw, picked) {
  // 只服务「搜歌曲」页签：切到排行榜/下载记录后迟到的搜索请求直接作废，
  // 否则它会把状态条写进榜单页（用户看到「正在并行搜索…」挂在不相关的页上）。
  if (onlineTab && onlineTab !== 'song') return;
  const box = $('#onlineList');
  const status = $('#onlineStatus');
  const btn = $('#onlineSearch');
  // 视图代次：切页签/开榜单都会 ++，正在跑的搜索一发现代次变了就停手。
  // 不加这个，「在线搜歌」搜到一半切到「排行榜」，慢源回来的那几帧会把
  // 榜单列表整块替换成搜索结果（用户看到的「排行榜里出现我搜的歌」）。
  const seq = ++onlineViewSeq;
  const alive = () => seq === onlineViewSeq;
  // 旧视图的节点可能已被 viewOnline 重画换掉，写之前确认还挂在文档上
  const say = (t) => {
    if (!alive() || !status || !status.isConnected) return;
    status.textContent = t;
    status.title = '';
  };
  const doneSrc = new Set();
  const errSrc = new Set();
  const pendingHint = () => {
    const left = Array.from(picked).filter(k => !doneSrc.has(k) && !errSrc.has(k)).map(srcLabel);
    return left.length ? ' · 仍在搜索：' + left.join('、') : '';
  };
  box.innerHTML = '<p class="empty">搜索中…</p>';
  say('正在并行搜索 ' + Array.from(picked).length + ' 个源…');

  const url = `/api/online/search/stream?fresh=1&q=${encodeURIComponent(kw)}&keyword=${encodeURIComponent(kw)}&sources=${Array.from(picked).join(',')}&limit=${$('#onlineLimit') ? $('#onlineLimit').value : 50}&match=${encodeURIComponent(onlineOpt('match'))}`;
  let resp;
  try {
    resp = await fetch(url, { headers: { Authorization: 'Bearer ' + S.token } });
  } catch (e) {
    box.innerHTML = `<div class="errbox">${esc(e.message)}</div>`;
    return;
  }
  if (!resp.ok || !resp.body) {
    box.innerHTML = '<div class="errbox">搜索失败：' + resp.status + '</div>';
    return;
  }

  const items = [];
  const errs = [];
  const tally = {}; // 每个源实际贡献了多少条
  const reader = resp.body.getReader();
  const dec = new TextDecoder();
  let buf = '';
  let first = true;

  // 每个源一到就整表重画 + 全量探活标记 + 全量补元数据，4 个源就是 4 次全量
  // 重绘；快源几乎同帧返回，这里合并到下一帧只画一次。
  let paintTimer = 0;
  const paintNow = () => {
    paintTimer = 0;
    if (!alive()) return;
    box.innerHTML = onlineTable(items, '');
    bindOnlineTable(box);
    applyProbeMarks();
    // 音质/大小：每来一个源重画一次，这里跟着补；命中缓存的直接填，不重复请求
    enrichMeta(box);
  };
  const paint = () => {
    if (paintTimer) return;
    if (!alive()) return;
    paintTimer = requestAnimationFrame(paintNow);
  };

  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    if (!alive()) { try { reader.cancel(); } catch (_) {} return; }
    buf += dec.decode(value, { stream: true });
    let idx;
    while ((idx = buf.indexOf('\n')) >= 0) {
      const line = buf.slice(0, idx).trim();
      buf = buf.slice(idx + 1);
      if (!line) continue;
      let msg;
      try { msg = JSON.parse(line); } catch (_) { continue; }
      if (msg.type === 'source') {
        items.push(...(msg.items || []));
        tally[msg.source] = (tally[msg.source] || 0) + (msg.items || []).length;
        say(`已收到 ${items.length} 条 · ${srcLabel(msg.source)} ${(msg.items || []).length} 首（${msg.ms}ms）`);
        paint();
        // 每到一个源就更新缓存：用户可能在慢源返回前就切走了，
        // 只等 done 才存会导致回来时“结果没了”。
        onlineCache = {
          key: songCacheKey(kw),
          items: items.slice(),
        };
        if (first) { first = false; }
      } else if (msg.type === 'error') {
        errs.push(msg);
        // 原文别丢：翻译成中文短句，同时把 sidecar 的原始报错挂到 title 上
        say(`已收到 ${items.length} 条 · ${srcLabel(msg.source)}${humanErr(msg.error)}`);
        if (alive() && status.isConnected) status.title = errs.map(e => `${srcLabel(e.source)}: ${e.error}`).join('\n');
      } else if (msg.type === 'done') {
        const bad = errs.map(e => srcLabel(e.source) + humanErr(e.error));
        const mix = Object.entries(tally).map(([k, v]) => srcLabel(k) + ' ' + v).join(' / ');
        say(`共 ${items.length} 条` + (mix ? `（${mix}）` : '') + `，用时 ${((msg.ms || 0) / 1000).toFixed(1)}s` +
          (bad.length ? `；${bad.slice(0, 3).join('；')}${bad.length > 3 ? '…' : ''}` : ''));
        status.title = errs.map(e => `${srcLabel(e.source)}: ${e.error}`).join('\n');
        onlineCache = {
          key: songCacheKey(kw),
          items: items.slice(),
        };
        saveSearchCache(onlineCache.key, onlineCache.items);
        forceSearch = false; // 复位由外层 finally 负责
        // 收尾时把还没画的那一帧补上，再统一探活
        if (paintTimer) { cancelAnimationFrame(paintTimer); paintTimer = 0; paintNow(); }
        // 搜完再统一探活：标出点了也放不出来的那些
        probeItems(items);
        enrichMeta(box);
      }
    }
  }
  if (!items.length) {
    if (paintTimer) { cancelAnimationFrame(paintTimer); paintTimer = 0; }
    const why = errs.map(e => srcLabel(e.source) + ' ' + humanErr(e.error)).join('；');
    box.innerHTML = `<p class="empty">没有搜到结果${why ? '（' + esc(why) + '）' : ''}</p>`;
  }
}

async function renderDownloads() {
  const box = $('#onlineList');
  box.innerHTML = '<p class="empty">加载中…</p>';
  let d;
  try {
    d = await api('/api/online/downloads?limit=100');
  } catch (e) {
    box.innerHTML = `<div class="errbox">${esc(e.message)}</div>`;
    return;
  }
  const items = d.items || [];
  if (!items.length) {
    box.innerHTML = '<p class="empty">还没有下载记录；下载成功后这里会留一条，可以直接回放</p>';
    return;
  }
  box.innerHTML = `
    <div class="section-title"><h2>下载记录</h2><span class="sub">${items.length} 条</span>
      <span class="grow"></span><button class="btn ghost" id="dlClear">清空</button></div>
    <table class="tracks">
      <thead><tr><th></th><th>歌曲</th><th class="hide-m">专辑</th><th class="hide-m">源</th><th class="num">大小</th><th class="act"></th></tr></thead>
      <tbody>${items.map(it => `<tr>
        <td class="idx"><span role="img" aria-label="${it.ok ? '成功' : '失败'}">${it.ok ? icon('check') : icon('close')}</span></td>
        <td><div class="tt">
          <span>${esc(it.name || '(未命名)')}</span>
          <small>${esc(it.singer || '')}${it.ok ? '' : ' · ' + esc(it.error || '失败')}</small>
        </div></td>
        <td class="hide-m">${esc(it.album || '')}</td>
        <td class="hide-m"><span class="src">${esc(it.source || '')}</span></td>
        <td class="num">${it.bytes ? (it.bytes / 1048576).toFixed(1) + 'M' : '-'}</td>
        <td class="act">${it.trackId
          ? `<button class="icon-btn" data-dlplay="${esc(it.trackId)}" title="播放" aria-label="播放">${icon('play')}</button>`
          : '<span style="color:var(--muted);font-size:var(--fs-caption)">未入库</span>'}</td>
      </tr>`).join('')}</tbody></table>`;

  $('#dlClear').onclick = async () => {
    if (!confirm('清空下载记录？（不影响已经下载的文件）')) return;
    await api('/api/online/downloads', { method: 'DELETE' });
    renderDownloads();
  };
  box.querySelectorAll('[data-dlplay]').forEach(b => {
    b.onclick = async () => {
      try {
        const tr = await api('/api/track/' + encodeURIComponent(b.dataset.dlplay));
        playQueue([tr], 0);
      } catch (e) { toast(e.message); }
    };
  });
}

const PL_SOURCES = [['netease', '网易云'], ['kuwo', '酷我'], ['kugou', '酷狗']];

function plSrc() {
  return store.getItem('ty_pl_src') || 'netease';
}

async function searchPlaylists(kw) {
  const box = $('#onlineList');
  box.innerHTML = '<p class="empty">搜索歌单中…</p>';
  try {
    const d = await api('/api/online/playlist/search?q=' + encodeURIComponent(kw) + '&limit=24&source=' + plSrc());
    const items = d.items || [];
    if (!items.length) {
      box.innerHTML = '<p class="empty">没有找到歌单</p>';
      return;
    }
    box.innerHTML = `<div class="grid">${items.map(pl => `
      <div class="card" data-plid="${esc(pl.id)}" data-plname="${esc(pl.name)}" data-plcover="${esc(pl.cover || '')}" data-plsrc="${esc(plSrc())}">
        <div class="cover">${pl.cover ? `<img loading="lazy" src="${esc(imgSrc(pl.cover))}" data-raw="${esc(pl.cover)}" alt=""
          onerror="if(!this.dataset.fb){this.dataset.fb=1;this.src=this.dataset.raw}else{this.style.display='none'}">` : '<div class="ph">' + window.TY.iconInline('music') + '</div>'}</div>
        <div class="t" title="${esc(pl.name)}">${esc(pl.name)}</div>
        <div class="s">${pl.track_count} 首 · ${esc(pl.creator || '')}</div>
      </div>`).join('')}</div>`;
    box.querySelectorAll('[data-plid]').forEach(c => {
      c.onclick = () => {
        // 酷狗的详情接口不返回歌单名与封面，把列表里已有的信息带过去，详情页不至于只剩「歌单」两个字
        try {
          sess.setItem('ty_pl_meta', JSON.stringify({
            id: c.dataset.plid, src: c.dataset.plsrc, name: c.dataset.plname, cover: c.dataset.plcover || '',
          }));
        } catch (e) {}
        openPlaylist(c.dataset.plid, c.dataset.plsrc);
      };
    });
  } catch (e) {
    box.innerHTML = `<div class="errbox">${esc(e.message)}</div>`;
  }
}

// 点歌单卡片：切到独立视图，不再把曲目表插到搜索结果下面。
function openPlaylist(id, source) {
  const src = source || plSrc();
  location.hash = '#/online/pl/' + encodeURIComponent(src) + '/' + encodeURIComponent(id);
}

// 在线歌单独立视图：#/online/pl/<source>/<id>
async function viewOnlinePlaylist() {
  // hash 里的 id 可能含 /，先按 / 切开再逐段解码
  const tail = (location.hash || '').slice('#/online/pl/'.length);
  const cut = tail.indexOf('/');
  const source = decodeURIComponent(cut >= 0 ? tail.slice(0, cut) : '');
  const id = decodeURIComponent(cut >= 0 ? tail.slice(cut + 1) : '');
  // 回在线页时让 viewOnline 重新按 sessionStorage 恢复上次关键词/标签
  const back = () => { onlineRestored = false; location.hash = '#/online'; };
  view.innerHTML = `
    <div class="page-head">
      <button class="btn ghost" id="plBack">${icon('arrow-left')} 返回</button>
      <h1>歌单</h1><span class="sub">加载中…</span>
    </div>`;
  if ($('#plBack')) $('#plBack').onclick = back;
  let d;
  try {
    d = await api('/api/online/playlist?id=' + encodeURIComponent(id) + '&source=' + encodeURIComponent(source));
  } catch (e) {
    view.innerHTML = `
      <div class="page-head">
        <button class="btn ghost" id="plBack">${icon('arrow-left')} 返回</button>
        <h1>歌单</h1>
      </div>
      <div class="errbox">${esc(e.message)}</div>`;
    if ($('#plBack')) $('#plBack').onclick = back;
    return;
  }
  const tracks = d.tracks || [];
  let plName = d.name || '', plCover = d.cover || '';
  if (!plName || !plCover) {
    try {
      const meta = JSON.parse(sess.getItem('ty_pl_meta') || 'null');
      if (meta && String(meta.id) === String(id) && String(meta.src) === String(source)) {
        plName = plName || meta.name || '';
        plCover = plCover || meta.cover || '';
      }
    } catch (e) {}
  }
  // 歌单动辄上百首：先画 50 行，剩下的按需展开
  const PAGE = 50;
  let shown = Math.min(PAGE, tracks.length);
  const totalSec = tracks.reduce((s, t) => s + (Number(t.duration_s) || 0), 0);
  view.innerHTML = `
    <div class="page-head">
      <button class="btn ghost" id="plBack">${icon('arrow-left')} 返回</button>
      <h1>${esc(plName || '歌单')}</h1>
      <span class="sub">${tracks.length || d.count || 0} 首${totalSec ? ' · 总时长 ' + fmtDur(totalSec) : ''} · 来自 ${esc(srcLabel(source))}</span>
    </div>
    <div class="pl-head">
      <div class="pl-cover">${plCover ? `<img src="${esc(imgSrc(plCover))}" data-raw="${esc(plCover)}" alt=""
        onerror="if(!this.dataset.fb){this.dataset.fb=1;this.src=this.dataset.raw}else{this.style.display='none'}">` : '<span>' + window.TY.iconInline('music') + '</span>'}</div>
      <div class="pl-meta"><div class="sub" id="plImportState"></div></div>
      <span class="grow"></span>
      <button class="btn" id="plFav">收藏歌单（不下载）</button>
      <button class="btn" id="plImport">加入我的歌单</button>
      <button class="btn primary" id="plDlAll">全部下载</button>
    </div>
    <div id="plTracks"></div>`;
  if ($('#plBack')) $('#plBack').onclick = back;

  const paintTracks = () => {
    const part = tracks.slice(0, shown);
    const rest = tracks.length - part.length;
    $('#plTracks').innerHTML = onlineTable(part, 'pl', { playlist: true, start: 0 }) +
      (rest > 0
        ? `<div class="more-row"><button class="btn ghost small" id="plMore">显示更多（还有 ${rest} 首）</button>
           <span class="sub">已显示 ${part.length} / ${tracks.length}</span></div>`
        : (tracks.length > PAGE ? `<div class="more-row"><span class="sub">已显示全部 ${tracks.length} 首</span></div>` : ''));
    const more = $('#plMore');
    if (more) more.onclick = () => { shown = Math.min(tracks.length, shown + PAGE); paintTracks(); };
    // 歌单行同样补音质/大小（前 10 行、只补空的）
    enrichMeta($('#plTracks'));
  };
  paintTracks();
  bindOnlineTable(view);
  $('#plDlAll').onclick = () => downloadAll(tracks.slice(0, 50));

  // 整单加入"我的歌单"：后台逐首下载、入库、建歌单，这里轮询进度
  // 收藏（不下载）：只登记在线虚拟曲目，点播放时才取流。歌单瞬间建好。
  $('#plFav').onclick = async () => {
    const btn = $('#plFav');
    if (!tracks.length) { toast('没有可收藏的曲目'); return; }
    btn.disabled = true;
    btn.textContent = '收藏中…';
    try {
      const payload = tracks.map(x => ({
        source: x.source, id: x.id, name: x.name, singer: x.singer, album: x.album,
        duration_s: x.duration_s || x.duration || 0,
        // 顺带把封面带过去：虚拟曲目没有本地文件，服务端只能靠这个字段记住封面，
        // 否则「我的歌单」里每一行都是灰占位。
        cover: x.cover || x.pic || '',
      }));
      const r = await api('/api/online/playlist/favorite', {
        method: 'POST',
        body: { name: d.name || '在线歌单', cover: plCover || '', source, tracks: payload },
      });
      toast(`已收藏 ${r.count} 首到「${r.name}」，可在我的歌单里直接播放`);
      btn.textContent = '已收藏';
      // 收藏完左侧「歌单」列表要立刻多一条：不刷新侧栏，用户会以为没收藏成功，
      // 非得手动 F5 才看见（这就是「还是要刷新页面才有」）。
      refreshAfterPlaylistChange(r.playlistId || '');
    } catch (e) {
      toast('收藏失败：' + humanErr(e));
      btn.textContent = '收藏歌单（不下载）';
      btn.disabled = false;
    }
  };

  $('#plImport').onclick = async () => {
    const btn = $('#plImport');
    if (!tracks.length) { toast('没有要导入的曲目'); return; }
    btn.disabled = true;
    btn.textContent = '提交中…';
    try {
      const payload = tracks.slice(0, 200).map(x => ({
        source: x.source, id: x.id, name: x.name, singer: x.singer, album: x.album,
        duration_s: x.duration_s || x.duration || 0,
        cover: x.cover || x.pic || '',
      }));
      const job = await api('/api/online/playlist/import', {
        method: 'POST',
        // 源歌单封面一起带过去：导入完成后卡片和详情页就有图了；
        // 源站没给封面时退到第一首的封面（网易/QQ 歌单封面≈首曲封面）。
        body: {
          name: d.name || '在线歌单',
          cover: d.cover || (d.items && d.items[0] && d.items[0].cover) || '',
          tracks: payload,
        },
      });
      const tick = async () => {
        let s;
        try {
          s = await api('/api/online/playlist/import/' + job.id);
        } catch (e) {
          // 轮询失败（断网/服务端重启）不能就这么算了：按钮会永远停在「提交中…」，
          // 用户只能刷新页面。这里复位并说清楚。
          btn.disabled = false;
          btn.textContent = '加入我的歌单';
          const st = $('#plImportState');
          if (st) st.textContent = '';
          toast('查询导入进度失败：' + humanErr(e));
          return;
        }
        const el = $('#plImportState');
        if (el) el.textContent = s.running ? `导入中 ${s.done}/${s.total}（失败 ${s.failed}）` : '';
        if (s.running) { setTimeout(tick, 1500); return; }
        btn.disabled = false;
        btn.textContent = '加入我的歌单';
        if (s.playlistId) {
          const bad = Number(s.failed) || 0;
          toast(bad
            ? `已加入我的歌单：${Math.max(0, (Number(s.total) || 0) - bad)} 首入库、${bad} 首没取到（换个源再存一次）`
            : '已加入我的歌单，可在左侧「歌单」里打开');
          refreshAfterPlaylistChange(s.playlistId);
        } else {
          toast('导入失败：' + (s.error || '没有可入库的曲目'));
        }
      };
      tick();
    } catch (e) {
      btn.disabled = false;
      btn.textContent = '加入我的歌单';
      toast(humanErr(e));
    }
  };
}

function probeKey(it) {
  return (it && (it.token || ((it.source || '') + ':' + (it.id || '')))) || '';
}

// 把已知的探测结果画到当前列表上（不重排 DOM，避免列表跳动）
function applyProbeMarks() {
  const rows = document.querySelectorAll('#onlineList tr[data-key]');
  rows.forEach(tr => {
    const r = window.TY.probeMap[tr.dataset.key];
    const tag0 = tr.querySelector('[data-probe]');
    // 结果被清掉（软失败 90 秒到期）时要把画上去的标记撤回，
    // 否则这一行会永远灰着、按钮永远是禁用的——比不标更糟。
    const undo = () => {
      if (tr.dataset.probeBad !== '1') return;
      tr.classList.remove('unplayable');
      tr.querySelectorAll('button').forEach(b => {
        b.disabled = false;
        // 恢复原来的原生提示，别把「不可播」以外的说明也一并抹掉
        if (b.dataset.probeOldTitle !== undefined) {
          b.title = b.dataset.probeOldTitle;
          delete b.dataset.probeOldTitle;
        }
      });
      delete tr.dataset.probeBad;
    };
    if (!r) {
      undo();
      if (tag0) { tag0.textContent = ''; tag0.title = ''; tag0.classList.remove('soft'); }
      return;
    }
    // 只有「真的试过并且播不出来」才标灰：
    // unknown = 后端没拿到 sidecar token，没探测过（点开才知道），不能判死；
    // soft    = 一次播放失败（源站抖动），90 秒后自动解除，期间还能再点。
    const bad = r.playable === false && !r.unknown && !r.soft;
    const soft = r.playable === false && !!r.soft && !r.unknown;
    if (!bad) undo();
    tr.classList.toggle('unplayable', bad);
    const tag = tr.querySelector('[data-probe]');
    if (tag) {
      tag.textContent = bad ? '不可播' : (soft ? '刚才失败' : '');
      tag.title = r.reason || '';
      tag.classList.toggle('soft', soft);
    }
    if (r.size > 0) {
      const cell = tr.querySelector('[data-size]');
      if (cell && (cell.textContent === '-' || !cell.textContent)) cell.textContent = (r.size / 1048576).toFixed(1) + 'M';
    }
    // 列表里没有 ext 时，用探活拿到的真实 Content-Type 兜底「格式」列
    const cq = ctypeLabel(r.ctype);
    if (cq) {
      const cell = tr.querySelector('[data-fmt]');
      if (cell && (cell.textContent === '-' || !cell.textContent)) cell.textContent = cq;
    }
    if (bad) {
      tr.dataset.probeBad = '1';
      tr.querySelectorAll('button').forEach(b => {
        if (b.dataset.probeOldTitle === undefined) b.dataset.probeOldTitle = b.title;
        b.disabled = true;
        b.title = r.reason || '不可播';
      });
    }
  });
  // 探活是异步回来的，每次结果落地都要让「只看可播」重新过一遍当前列表
  applyOnlyPlayable();
}

// 开关状态写进 localStorage，刷新后保留
function setOnlyPlayable(on) {
  window.TY.state.onlyPlayable = !!on;
  try { store.setItem('ty_only_playable', window.TY.state.onlyPlayable ? '1' : '0'); } catch (_) { }
  const chip = $('#onlyPlayable');
  if (chip) chip.classList.toggle('on', window.TY.state.onlyPlayable);
  applyOnlyPlayable();
}

// 按 window.TY.probeMap 隐藏不可播行，并在列表下方报出隐藏了几首。
// 只动 hidden 属性，不重排 DOM，序号保持稳定（隐藏行留空档）。
function applyOnlyPlayable() {
  const rows = document.querySelectorAll('#onlineList tr[data-key]');
  let hidden = 0;
  rows.forEach(tr => {
    const r = window.TY.probeMap[tr.dataset.key];
    // 同 applyProbeMarks：unknown / soft 都不算不可播，否则「只看可播」会把整屏藏掉
    const bad = !!(r && r.playable === false && !r.unknown && !r.soft);
    const hide = window.TY.state.onlyPlayable && bad;
    tr.hidden = hide;
    if (hide) hidden++;
  });
  const note = $('#onlyNote');
  if (!note) return;
  note.textContent = hidden ? `已隐藏 ${hidden} 首不可播` : '';
  note.hidden = !hidden;
}

// 批量探活：拿到结果后标灰不可播的行。失败不影响列表本身。
async function probeItems(items) {
  const want = (items || []).filter(it => {
    const k = probeKey(it);
    return k && window.TY.probeMap[k] === undefined;
  }).slice(0, 40);
  if (!want.length) { applyProbeMarks(); return; }
  want.forEach(it => { window.TY.probeMap[probeKey(it)] = { playable: null, pending: true }; });
  applyProbeMarks();
  try {
    const d = await api('/api/online/probe', {
      method: 'POST',
      body: {
        budget: 12,
        items: want.map(it => ({
          key: probeKey(it), token: it.token || '', source: it.source || '',
          id: it.id || '', name: it.name || '', singer: it.singer || '',
        })),
      },
    });
    (d.items || []).forEach(r => { if (r && r.key) window.TY.probeMap[r.key] = r; });
  } catch (e) {
    want.forEach(it => { delete window.TY.probeMap[probeKey(it)]; });
  }
  applyProbeMarks();
}

// mode 为真值时表示"搜过但没结果"；opts.playlist 打开歌单模式：
// 行内用文字「试听」按钮（歌单条目没有 token，点下去 playPreview 会先 resolve），
// 序号从 opts.start 开始，便于分页接续。
// 在线结果也分页：多源各 100 条很容易几百行，一次全渲染既卡又难翻。
// 用闭包存"怎么重新渲染"，翻页时整块换掉，不用重跑搜索。
const onlinePageRender = Object.create(null);

function onlineTable(items, mode, opts) {
  const o = opts || {};
  const playlist = !!o.playlist;
  const start = o.start || 0;
  if (!items.length) {
    return mode ? '<p class="empty">没有搜到结果</p>' : '';
  }
  const attrs = it => `data-src="${esc(it.source)}" data-id="${esc(it.id)}"
          data-token="${esc(it.token || '')}" data-name="${esc(it.name)}" data-singer="${esc(it.singer || '')}"
          data-album="${esc(it.album || '')}" data-cover="${esc(it.cover || '')}"
          data-dur="${Number(it.duration_s) || Number(it.duration) || 0}"`;
  const key = `online:${mode || ''}:${start}:${items.length}:${(items[0] || {}).id || ''}`;
  onlinePageRender[key] = () => onlineTable(items, mode, opts);
  const size = pageSize();
  const pages = Math.max(1, Math.ceil(items.length / size));
  const page = Math.min(pageState[key] || 1, pages);
  const from = (page - 1) * size;
  const slice = items.slice(from, from + size);
  const pager = pages > 1 ? `<div class="pager">
      <button class="btn ghost small" data-act="page" data-ctx="${esc(key)}" data-page="${page - 1}"
        ${page <= 1 ? 'disabled' : ''}>上一页</button>
      <span>第 ${page} / ${pages} 页 · 共 ${items.length} 条</span>
      <button class="btn ghost small" data-act="page" data-ctx="${esc(key)}" data-page="${page + 1}"
        ${page >= pages ? 'disabled' : ''}>下一页</button>
    </div>` : '';
  return `<div class="tracks-wrap" data-kind="online" data-ctx="${esc(key)}">
  <table class="tracks${playlist ? ' tracks-pl' : ''}">
    <thead><tr><th></th><th>歌曲</th><th class="hide-m">歌手</th><th class="hide-m">专辑</th><th class="hide-m">音源</th><th class="hide-m">格式</th><th class="hide-num">音质</th><th class="num">大小</th><th class="act"></th></tr></thead>
    <tbody>${slice.map((it, i) => `<tr data-key="${esc(probeKey(it))}">
      <td class="idx">${start + from + i + 1}</td>
      <td><div class="tt" style="flex-direction:row;align-items:center;gap:10px">
        ${it.cover ? `<img class="o-cover" src="${esc(imgSrc(it.cover))}" data-raw="${esc(it.cover)}" loading="lazy"
          onerror="if(!this.dataset.fb){this.dataset.fb=1;this.src=this.dataset.raw}else{this.style.display='none'}">` : '<span class="o-cover o-cover-ph">' + icon('music') + '</span>'}
        <div style="min-width:0"><span>${esc(it.name)}</span></div>
      </div></td>
      <td class="hide-m">${esc(it.singer || '')}</td>
      <td class="hide-m">${esc(it.album || '')}</td>
      <td class="hide-m"><span class="src">${esc(srcLabel(it.source))}</span></td>
      <td class="hide-m" data-col="fmt"><span data-fmt>${esc(itemFmt(it))}</span></td>
      <td class="hide-num" data-col="quality"><span data-quality>${esc(itemQuality(it))}</span></td>
      <td class="num" data-col="size"><span data-size>${it.size ? (it.size / 1048576).toFixed(1) + 'M' : '-'}</span><em class="probe" data-probe></em></td>
      <td class="act">${playlist
        ? `<button class="btn ghost small" data-act="oprev" ${attrs(it)}>试听</button>
        <button class="icon-btn" data-act="oalt" ${attrs(it)} title="换源试听" aria-label="换源试听">${icon('swap')}</button>
        <button class="btn ghost small" data-act="odl" ${attrs(it)}>下载</button>`
        : `<button class="icon-btn" data-act="oprev" ${attrs(it)} title="试听" aria-label="试听">${icon('play')}</button>
        <button class="icon-btn" data-act="oalt" ${attrs(it)} title="换源试听" aria-label="换源试听">${icon('swap')}</button>
        <button class="btn ghost" data-act="odl" ${attrs(it)}>下载</button>`}</td>
    </tr>`).join('')}</tbody></table>${pager}</div>`;
}

// 音质列只放档位：128k / 320k / 无损。格式是单独的「格式」列，
// 老数据里酷我把两者拼成 "mp3 320k"，这里只取最后一段。
function itemQuality(it) {
  const q = (it && it.quality) ? String(it.quality).trim() : '';
  if (!q) return '-';
  const f = q.split(/\s+/);
  return f.length > 1 ? f[f.length - 1] : q;
}

// 格式列：源站声明的容器格式（mp3 / flac / m4a…），没有就留 '-'。
function itemFmt(it) {
  const ext = (it && it.ext) ? String(it.ext).replace(/^\./, '').trim() : '';
  if (!ext) return '-';
  return (fmtLabel(ext) || ext).toUpperCase();
}

// probe 回来的 ctype 当音质兜底：列表里没标格式时，用服务端探到的真实 MIME。
function ctypeLabel(ctype) {
  const t = String(ctype || '').toLowerCase();
  if (!t) return '';
  if (/flac/.test(t)) return 'FLAC';
  if (/mpeg|mp3/.test(t)) return 'MP3';
  if (/mp4|aac|m4a/.test(t)) return 'AAC';
  if (/wav/.test(t)) return 'WAV';
  if (/ogg|opus/.test(t)) return 'OGG';
  return '';
}

// —— 音质 / 大小懒补全 ——
// 列表里只有部分源（酷我）搜索阶段就带 quality/size，其余行是空的。
// 渲染稳定后挑前 10 行里还空着的，批量问一次 /api/online/meta；结果进 Map，
// 翻页 / 重画直接命中缓存，不重复打接口。整条链路尽力而为：失败静默，
// 不留 toast、不标灰行——这两列原本就是「有就显示」。
const metaCache = new Map();      // "src:id" -> {size,quality,ext,lx,at}
const metaInflight = new Set();
const metaTry = new Map();              // "src:id" -> 本次补全循环里失败过几次（冷启动重试用）
const META_TTL_HIT = 30 * 60 * 1000;   // 解析成功：跟后端缓存同步，30 分钟
const META_TTL_MISS = 5 * 60 * 1000;   // 解析不出/接口报错：5 分钟后再试
const metaToken = new WeakMap();       // 每张表一个轮次号：表格重画后旧的补全循环自动退出
const META_BATCH = 12;                 // 后端单次上限，硬约束
const META_MAX_ROWS = 40;              // 一屏 30 行（pageSize 默认 30），留点余量
const META_ROUNDS = 4;                 // 4 轮各 12 条 = 48 条，整页都能补满

function metaSlot(tr, which) {
  return tr.querySelector(`td[data-col="${which}"] [data-${which}], [data-${which}]`);
}

function metaEmptyCell(el) {
  const t = el ? String(el.textContent || '').trim() : '';
  return !t || t === '-';
}

// 行上的动作按钮带着 src/id/name/singer/token（data-key 可能是整条 token URL，
// 不适合当接口 key），这里统一用 src:id 跟后端对齐。
function metaIdOf(tr) {
  const b = tr.querySelector('[data-act]');
  if (!b || !b.dataset.src || !b.dataset.id) return null;
  return {
    key: b.dataset.src + ':' + b.dataset.id,
    source: b.dataset.src,
    id: b.dataset.id,
    name: b.dataset.name || '',
    singer: b.dataset.singer || '',
    token: b.dataset.token || '',
    // 时长给后端按「体积 ÷ 时长」估码率：拿不到码率的条目全靠它才有一档音质
    duration: Number(b.dataset.dur) || 0,
  };
}

function fillMetaRow(tr, m) {
  if (!m || !tr.isConnected) return;
  const raw = String(m.quality || '').trim();
  // 老接口可能把格式拼在档位前面（"mp3 320k"），拆开分别填两列
  const parts = raw.split(/\s+/);
  const q = parts.length > 1 ? parts[parts.length - 1] : raw;
  const qExt = parts.length > 1 ? parts[0] : '';
  const qe = metaSlot(tr, 'quality');
  if (qe && metaEmptyCell(qe)) qe.textContent = q || '-';
  const fe = metaSlot(tr, 'fmt');
  if (fe && metaEmptyCell(fe)) {
    const ext = String(m.ext || qExt || '').replace(/^\./, '');
    if (ext) fe.textContent = (fmtLabel(ext) || ext).toUpperCase();
  }
  const se = metaSlot(tr, 'size');
  const sz = Number(m.size) || 0;
  if (se && sz > 0 && metaEmptyCell(se)) se.textContent = humanBytes(sz);
  // lx:true = 这条直链是洛雪自定义源给的，音质格上加个小角标说明来路
  if (m.lx && qe && !qe.querySelector('.meta-lx')) {
    const em = document.createElement('em');
    em.className = 'meta-lx';
    em.title = '来自洛雪自定义源';
    em.textContent = 'LX';
    qe.appendChild(em);
  }
}

async function enrichMeta(root) {
  const wrap = root || document;
  if (!wrap || !wrap.querySelectorAll) return;
  // 同一张表已经有一轮在跑就别重启：流式搜索每来一批就 paint 一次，
  // 每次都从第 0 行重来会让尾部的行永远轮不到（100 行的表只补完前几十行）。
  // 循环每轮都重查 DOM，新画出来的行会被自动带上。
  if (wrap.__metaLoop) return;
  wrap.__metaLoop = true;
  // 同一张表只留一轮：重画后旧循环发现自己票号变了就直接退出，不会往新表上乱填
  const token = (metaToken.get(wrap) || 0) + 1;
  metaToken.set(wrap, token);
  metaTry.clear();
  try {
    for (let round = 0; round < META_ROUNDS; round++) {
      if (!wrap.isConnected) return;   // 表被整块换掉了，别再往墓碑上填
      if (metaToken.get(wrap) !== token) return;
      const rows = Array.from(wrap.querySelectorAll('tr[data-key]')).slice(0, META_MAX_ROWS);
      if (!rows.length) return;
      const need = [];
      const now = Date.now();
      rows.forEach(tr => {
        const id = metaIdOf(tr);
        if (!id) return;
        const hit = metaCache.get(id.key);
        if (hit) {
          const ttl = (hit.size > 0 || hit.quality) ? META_TTL_HIT : META_TTL_MISS;
          if (now - hit.at < ttl) { fillMetaRow(tr, hit); return; }
          metaCache.delete(id.key);
        }
        if (metaInflight.has(id.key)) return;
        if (!metaEmptyCell(metaSlot(tr, 'quality')) && !metaEmptyCell(metaSlot(tr, 'size'))) return;
        need.push({ tr, id });
      });
      if (!need.length) return;
      // 分批发：上一批回来再发下一批，别一次塞满把后端预算打空
      const batch = need.slice(0, META_BATCH);
      batch.forEach(x => metaInflight.add(x.id.key));
      let got = [];
      try {
        const d = await api('/api/online/meta', { method: 'POST', body: { items: batch.map(x => x.id) } });
        got = ((d && d.items) || []).filter(m => m && m.key);
      } catch (_) {
        // 接口未上线 / 超时 / 没权限：整批按 miss 记下，5 分钟后再试，别重画一次打一次
      }
      const at = Date.now();
      batch.forEach(x => metaInflight.delete(x.id.key));
      // 回包的 key 正常就是 "src:id"，但解析失败时后端会拼出 "src:id:undefined"。
      // 一律按「我发出去的 key」归位，免得脏 key 把成功结果挤掉。
      const want = new Set(batch.map(x => x.id.key));
      const index = new Map();
      got.forEach(m => {
        const k = String(m.key || '');
        const cut = k.lastIndexOf(':');
        const base = cut > 0 ? k.slice(0, cut) : '';
        if (want.has(k)) index.set(k, m);
        else if (base && want.has(base) && !index.has(base)) index.set(base, m);
      });
      batch.forEach(x => {
        const m = index.get(x.id.key);
        if (m) {
          metaCache.set(x.id.key, {
            size: Number(m.size) || 0, quality: m.quality || '', ext: m.ext || '',
            lx: !!m.lx, at,
          });
        } else if (!metaCache.has(x.id.key)) {
          // 冷启动时后端要现解析直链，前一两轮常有超时/源站限流：
          // 先别把「失败」写进缓存，同一次循环里最多重试 3 轮，
          // 真的解析不出来才落 5 分钟 miss，避免整列长期空着。
          const tries = (metaTry.get(x.id.key) || 0) + 1;
          metaTry.set(x.id.key, tries);
          if (tries >= 3) {
            metaCache.set(x.id.key, { size: 0, quality: '', at });
          }
        }
        fillMetaRow(x.tr, metaCache.get(x.id.key));
      });
      // 让出线程：连续请求别把滚动/点击挤掉
      await new Promise(r => setTimeout(r, 180));
    }
  } finally {
    wrap.__metaLoop = false;
  }
}

// 原曲播不了/下不了时，跨源找同名/近似版本让用户自己挑。
// 每行两个动作：播放按钮就地试听（不关弹窗）、「用这首」= 关窗并播放/下载。
// 数据优先走后端聚合接口 /api/online/alternatives（带 token，能直接播）；
// 接口还没上线/报错时退回老的 /api/online/search + 同名过滤。
const ALT_SOURCES = 'kuwo,migu,qianqian,netease';

// 歌名主干：抹掉 (0.8xDJ版) / 【伴奏】 这类括号后缀。
// 歌单里这类改版常常只有原源有，换源时得退一步按主干再找一遍。
function altBareName(s) {
  return String(s || '')
    .replace(/[（(\[【〔].*?[)）\]】〕]/g, '')
    .replace(/\s+/g, ' ')
    .trim();
}

// onUpdate：每回来一批就回调一次，弹窗据此「边找边填」；
// 以前是串行 await 四轮，最坏要二三十秒，用户看到的就是「一直加载中」。
async function fetchAlternatives(it, limit = 12, onUpdate) {
  const name = String((it && it.name) || '').trim();
  const singer = String((it && it.singer) || '').trim();
  const src = String((it && it.source) || '').trim();
  if (!name && !singer) return [];
  const bare = altBareName(name);
  const out = [];
  const seen = new Set();
  const room = () => limit - out.length;
  const push = (items) => {
    (items || []).forEach(x => {
      if (!x || !x.id) return;                                   // 没有 id 没法 resolve/播放
      const k = String(x.source || '') + ':' + String(x.id);
      if (seen.has(k)) return;
      // 原条目本身不再端上来：用户已经试过它放不出/下不了
      if (src && String(x.source || '') === src && String(x.id) === String(it.id || '')) return;
      seen.add(k);
      out.push(x);
    });
    if (onUpdate) { try { onUpdate(out.slice()); } catch (_) { } }
  };

  // 1) 聚合接口：结果自带 token，能直接播
  const alt = async (nm, exclude) => {
    if (!nm || room() <= 0) return;
    try {
      const q = new URLSearchParams({ name: nm, singer, limit: String(limit) });
      if (exclude) q.set('exclude', exclude);
      const d = await api('/api/online/alternatives?' + q.toString());
      push((d && d.items) || []);
    } catch (_) { /* 接口未实现 / 超时：交给下一轮 */ }
  };
  // 2) 老接口兜底：普通搜索（token 常为空，试听时会现 resolve）
  const search = async (kw) => {
    if (!kw || room() <= 0) return;
    try {
      const d = await api('/api/online/search?q=' + encodeURIComponent(kw) +
        '&limit=30&fresh=1&sources=' + ALT_SOURCES);
      push((d && d.items) || []);
    } catch (_) { /* 搜索失败：交给下一轮 */ }
  };

  // 五轮一起发：别的源、含原源（同源不同版本也算）、去掉括号后缀、普通搜索。
  // 并发是刻意的：早先串行跑完要二三十秒，弹窗里只剩「加载中」。
  const jobs = [alt(name, src), alt(name, '')];
  if (bare && bare !== name) jobs.push(alt(bare, ''));
  jobs.push(search((name + ' ' + singer).trim()));
  if (bare && bare !== name) jobs.push(search((bare + ' ' + singer).trim()));
  await Promise.all(jobs);

  // 同名、歌名含主干、歌手命中、其余；同档保持接口给的顺序
  const norm = s => String(s || '').replace(/[（(\[【].*?[)）\]】]/g, '').replace(/\s+/g, '').toLowerCase();
  const want = norm(name);
  const core = norm(bare) || want;
  const singerNorm = norm(singer);
  const rankOf = (x) => {
    const n = norm(x.name);
    if (n && n === want) return 0;
    if (core && n.indexOf(core) >= 0) return 1;
    if (singerNorm && norm(x.singer).indexOf(singerNorm) >= 0) return 2;
    return 3;
  };
  return out.map((x, i) => ({ x, i, r: rankOf(x) }))
    .sort((a, b) => (a.r - b.r) || (a.i - b.i))
    .slice(0, limit)
    .map(v => v.x);
}

async function openAltPicker(it, opts) {
  const o = opts || {};
  const mode = o.mode === 'download' ? 'download' : 'play';
  const src = it || {};
  if (!src.name && !src.id) {
    toast('这首歌在源站没有可播版本');
    return;
  }
  // 弹窗先出来，候选在里面加载：问四个源要十几秒，让人盯着空白页面等不如
  // 先把框摆出来，结果到了再往里填（用户原话「先直接弹出列表然后里面加载」）。
  let pool = [];
  let errText = '';
  let loading = true;
  const headHtml = () => `<p class="hint" style="margin-top:0">原曲：<b>${esc(src.name || '')}${
    src.singer ? ' - ' + esc(src.singer) : ''}</b>${
    loading ? '<br><span style="opacity:.75">正在问其他源找可换的版本…</span>'
      : '<br><span style="opacity:.75">点 ' + icon('play') + ' 试听，听着对再点「用这首」</span>'}</p>`;
  const rowsHtml = () => pool.map((x, i) => {
    const bits = [
      x.singer ? esc(x.singer) : '',
      Number(x.duration) > 0 ? fmtDur(Number(x.duration)) : '',
      esc(srcLabel(x.source)),
      x.ext ? esc(fmtLabel(x.ext)) : '',
      x.size ? (x.size / 1048576).toFixed(1) + 'M' : '',
    ].filter(Boolean).join(' · ');
    // 片段检测触发时，把同样偏短的候选标出来，省得用户挑了半天还是片段
    const alsoShort = (o.clipSec && Number(x.duration) > 0 && Number(x.duration) <= o.clipSec + 5)
      ? ' <span class="alt-diff" title="这一版也偏短，可能还是片段">也偏短</span>' : '';
    // 兜底那一轮是拿「去掉括号后缀」的歌名搜的，命中的可能是别的改版：
    // 明确标出来，让用户自己听一耳朵判断，别把不同版本当成同一首
    const nmDiff = String(x.name || '').trim() !== String(src.name || '').trim();
    return `<div class="alt-row" data-alt="${i}">
      <button type="button" class="alt-play" data-alt-play="${i}" title="试听这一版" aria-label="试听这一版">${icon('play')}</button>
      <div class="alt-nm"><b>${esc(x.name)}</b>${nmDiff
        ? ' <span class="alt-diff" title="与原曲歌名不同，听一下再决定">歌名不同</span>' : ''}
        ${alsoShort}
        <small>${bits}</small></div>
      <button type="button" class="btn ghost small alt-pick" data-alt-pick="${i}">用这首</button>
    </div>`;
  }).join('');
  const doneHtml = () => (pool.length ? rowsHtml() : `<p class="hint" style="margin-top:0">${
    errText || '「' + esc(src.name || '') + (src.singer ? ' - ' + esc(src.singer) : '') +
    '」在其它源、原源其它版本，以及去掉括号后缀（DJ版 / 0.8x 这类）重查之后都没有结果。'}</p>
    <p class="hint">可以到「在线搜歌」用更短的关键词自己挑一版，比如只留歌名主干。</p>`);
  // 关弹窗：dialog 只暴露按钮，点「取消」等价于 close(null)，这里复用它
  const closeDlg = () => { const b = $('#dlgCancel'); if (b) b.click(); };

  await dialog({
    // manual：用户自己点换源按钮主动换源，别再用「放不出来」吓他
    title: mode === 'download' ? '换个可下载的版本'
      : (o.clipSec ? `当前源只有 ${o.clipSec} 秒片段，挑一个完整版本`
        : (o.manual ? '换个版本试听' : '这首歌放不出来，换个版本')),
    body: headHtml() + (loading ? '<p class="empty">加载中…</p>' : doneHtml()),
    okText: '',
    onMount: (el) => {
      const bind = () => {
        const plays = Array.from(el.querySelectorAll('[data-alt-play]'));
        const resetPlays = () => plays.forEach(b => {
          b.innerHTML = icon('play');
          b.classList.remove('on');
          const r = b.closest('.alt-row');
          if (r) r.classList.remove('on');
        });
        plays.forEach(btn => {
          btn.onclick = async (ev) => {
            ev.preventDefault();
            ev.stopPropagation();
            const row = pool[Number(btn.dataset.altPlay)];
            if (!row) return;
            resetPlays();
            btn.innerHTML = icon('pause');
            btn.classList.add('on');
            const rowEl = btn.closest('.alt-row');
            if (rowEl) rowEl.classList.add('on');
            btn.disabled = true;
            try {
              await playPreview(row, false);
            } catch (e) {
              toast('试听失败：' + e.message);
              resetPlays();
            } finally {
              btn.disabled = false;
            }
          };
        });
        el.querySelectorAll('[data-alt-pick]').forEach(btn => {
          btn.onclick = async (ev) => {
            ev.preventDefault();
            ev.stopPropagation();
            const row = pool[Number(btn.dataset.altPick)];
            if (!row) return;
            closeDlg();
            if (mode === 'download') await downloadItem(row);
            else await playPreview(row, false);
          };
        });
      };
      bind();
      // 片段触发时（o.autoPick）：候选一到就先自动换成完整版，让声音续上，
      // 弹窗保留在这里供用户改选——「点了歌只弹一句提示就没声」就是这么来的。
      let autoPicked = false;
      const maybeAutoPick = () => {
        if (!o.autoPick || autoPicked || !pool.length) return;
        const limit = Number(o.clipSec) || 0;
        const fits = (x) => Number(x.duration) > 0 && Number(x.duration) > limit + 15;
        const i = pool.findIndex(fits);
        if (i < 0) return;
        autoPicked = true;
        const row = pool[i];
        const rowEl = el.querySelector(`[data-alt="${i}"]`);
        if (rowEl) rowEl.classList.add('on');
        toast(`已自动换成 ${fmtDur(Number(row.duration))} 的版本，列表里还能换`);
        playPreview(row, false).catch(() => { });
      };
      // 候选到了只重画这一块：弹窗一直是开着的，用户看到的是「框先出、行后到」。
      // 每回来一批就刷一次，先到的先能点，别让他等到五个源全部跑完。
      (async () => {
        try {
          pool = await fetchAlternatives(src, 12, (partial) => {
            if (!el.isConnected || !partial.length) return;
            pool = partial;
            loading = false;
            el.innerHTML = headHtml() + doneHtml();
            bind();
            maybeAutoPick();
          });
        } catch (e) {
          errText = '找替代版本失败：' + e.message;
        }
        loading = false;
        if (!el.isConnected) return;
        el.innerHTML = headHtml() + doneHtml();
        bind();
        maybeAutoPick();
      })();
    },
  });
}

// 薄壳：老的调用点还按 pickAlternative 这个名字调，行为已换成新弹窗
function pickAlternative(it, opts) {
  return openAltPicker(it, opts);
}

// 下载一首在线歌（成功会落盘、补标签/歌词/封面并触发扫描）。
async function downloadItem(it, btn) {
  const hadBtn = !!btn;
  if (hadBtn) {
    btn.disabled = true;
    btn.dataset.label = btn.textContent;
    btn.textContent = '下载中…';
  } else {
    toast('开始下载：' + (it.name || ''));
  }
  try {
    const d = await api('/api/online/download', {
      method: 'POST',
      body: {
        source: it.source, id: it.id, token: it.token, name: it.name,
        singer: it.singer, album: it.album || '', cover: it.cover || '',
      },
    });
    const extra = [];
    if (d.lyric) extra.push('歌词');
    if (d.cover) extra.push('封面');
    if (d.tags) extra.push('标签');
    toast('已下载：' + ((d.path || '').split(/[\\/]/).pop() || '完成') +
      (extra.length ? '（含' + extra.join('+') + '）' : ''));
    desktopNotify('下载完成', (it.name || '') + (it.singer ? ' · ' + it.singer : ''));
    window.TY.pollScan();
    return d;
  } catch (e) {
    if (hadBtn) {
      btn.disabled = false;
      btn.textContent = btn.dataset.label || '下载';
    }
    // 直链失效/无版权：弹候选列表让用户挑别的源
    toast('下载失败：' + e.message);
    await pickAlternative(it, { mode: 'download' });
    return null;
  }
}

// 试听：走服务端代理（sidecar 解析直链并转发），避免跨域/防盗链，支持 Range。
// 后台预检当前试听地址：服务端 502/404 时浏览器只会「没声音」，这里先问一个字节，
// 拿到错就把候选列表弹出来并自动接力（不阻塞起播，play() 仍在点击手势内）。
let previewPrecheckSeq = 0;
async function previewPrecheck(url, it, allowAlt) {
  const mine = ++previewPrecheckSeq;
  try {
    const r = await fetch(url, { headers: { Authorization: 'Bearer ' + S.token, Range: 'bytes=0-0' } });
    if (r.body && r.body.cancel) r.body.cancel().catch(() => { });
    if (r.status === 200 || r.status === 206 || mine !== previewPrecheckSeq) return;
    const j = await r.json().catch(() => null);
    const msg = (j && (j.message || j.error)) || ('HTTP ' + r.status);
    toast(/片段|只有片段|试听/.test(msg) ? '这个源只给到片段：' + msg : '这个源放不出来：' + msg);
    if (!allowAlt) return;
    await openAltPicker(it, { mode: 'play', autoPick: true });
  } catch (_) { /* 预检失败不影响正常起播路径 */ }
}
async function playPreview(it, allowAlt = true, exclude = '') {
  // 歌单接口只给元数据，没有 token；试听前先解析成可播条目
  // 试听前先解析一次：既能拿新 token（旧直链会过期），也能发现「换源了」。
  // 换源时给出明确提示，避免用户以为还是在放原来那一首。
  if (it.source && it.id) {
    if (!it.token) toast('正在准备试听…');
    try {
      const q = new URLSearchParams({
        source: it.source || '', id: it.id || '', name: it.name || '', singer: it.singer || '',
      });
      // 音质只在用户明确选了档位时下传，auto 让服务端按设置走
      if (onlineOpt('quality') !== 'auto') q.set('quality', onlineOpt('quality'));
      // exclude：上一轮发现这个源只给了几十秒的试听片段，重解析时点名跳过它
      if (exclude) q.set('exclude', exclude);
      const d = await api('/api/online/resolve?' + q.toString());
      if (d && d.item) {
        const item = d.item;
        // 直链和 sidecar token 都没有，才算这个版本放不了
        if (!item.url && !item.token) {
          // 边听边存只在拿到直链时才入库，这里明确告诉用户「这首不会存」
          if (window.TY.state.autoSavePreview) toast('边听边存已开启，但这首没有可播版本，不会自动入库');
          desktopNotify('播放失败', '「' + (it.name || '这首') + '」没有可播版本');
          // 换源也没找到可播版本：列出其他源的近似版本让用户自己挑
          if (allowAlt) await openAltPicker(it, { mode: 'play' });
          else toast('这个版本也播不了，换一首吧');
          return false;
        }
        const srcChanged = item.source && it.source && item.source !== it.source;
        // 自定义源为什么没顶上：把服务端记的 lx_error 一并说出来，
        // 否则「洛雪明明启用了却没用」在界面上完全不可见，只能翻日志。
        const lxNote = item.lx_error ? `（自定义源没用上：${item.lx_error}）` : '';
        if (srcChanged || d.fallback) {
          toast(`已换到 ${srcLabel(item.source)} 播放：${item.name}${lxNote}`);
        } else if (item.name && it.name && item.name !== it.name) {
          toast(`实际播放：${item.name}（${srcLabel(item.source)}）${lxNote}`);
        }
        // 解析回来的条目经常只有直链：cover/album 是空串。直接 assign 会把
        // 列表里明明有的封面冲掉，播放条就变空白——空值一律保留原条目。
        const prevCover = it.cover || '';
        const prevAlbum = it.album || '';
        const prevDur = it.duration || 0;
        it = Object.assign({}, it, item);
        if (!it.cover) it.cover = prevCover;
        if (!it.album) it.album = prevAlbum;
        if (!it.duration) it.duration = prevDur;
      }
    } catch (e) {
      const msg = String((e && e.message) || '');
      // 服务端 502 且明说「只有片段 / 没有完整版本」：别只丢一句报错，
      // 直接把别的源列出来让用户挑（allowAlt 关掉的场景保持静默）。
      if (allowAlt && /片段|没有完整版本/.test(msg)) {
        toast('这个源只给了片段，换个版本试试');
        await openAltPicker(it, { mode: 'play' });
        return false;
      }
      if (!it.token) {
        toast('试听准备失败：' + e.message);
        desktopNotify('播放失败', '「' + (it.name || '这首') + '」试听准备失败：' + e.message);
        const st = $('#onlineStatus');
        if (st) st.textContent = '试听失败：' + e.message
          + (window.TY.state.autoSavePreview ? '（边听边存已开启，这首不会自动入库）' : '');
        return false;
      }
    }
  }
  S.preview = true;
  // 记下列表里声明的时长：源站有时只给 20~30 秒的试听片段，
  // 拿到真实时长后和它对一下，差太多就换源（见 loadedmetadata 里的检查）。
  S.previewExpectDur = Number(it.duration) || 0;
  S.queue = [];
  S.qi = -1;
  renderQueue();
  saveQueue();
  const q = new URLSearchParams({
    token: S.token, stoken: it.token || '', source: it.source || '', id: it.id || '',
    name: it.name || '', singer: it.singer || '',
  });
  // Go 音源给的是直链（没有 sidecar token）：带上 url，服务端直接转发，
  // 不再让 sidecar 拿 (source,id) 重搜——那条路在 sidecar 没这个源时必失败。
  if (it.direct && it.url) q.set('url', it.url);
  const nextSrc = '/api/online/preview?' + q.toString();
  audio.src = nextSrc;
  // 预检（后台跑，不阻塞起播）：服务端取不到直链会回 502/404，浏览器对这种情况
  // 只会「没声音 + 一句 toast」，用户看到的就是点了没反应。这里自己问 1 个字节，
  // 非 2xx 就当场把候选列表端上来并自动接力。
  previewPrecheck(nextSrc, it, allowAlt);
  applyPlayRate();
  audio.play().catch(() => toast('浏览器拦截了自动播放，点一下播放键'));
  $('#pTitle').textContent = '试听 · ' + (it.name || '');
  $('#pSub').textContent = [(it.singer || ''), (it.album || ''), it.source ? '来自 ' + it.source : '']
    .filter(Boolean).join(' · ');
  const proxied = imgSrc(it.cover);
  let coverTried = false;
  // 封面统一从这里画：播放条 #pCover 和歌词页 #lyCover 都读 S.previewCover
  const paintCover = (url) => {
    S.previewCover = url || '';
    $('#pCover').innerHTML = url
      ? `<img src="${esc(url)}" alt="">`
      : `<span class="cover-ph">${BRAND_SVG}</span>`;
    const img = $('#pCover').querySelector('img');
    // 图床抽风/防盗链 403 时别留一个破图标，同样去补一张
    if (img) img.onerror = () => { img.onerror = null; fillCoverFromSource(); };
  };
  // 没有封面（或图挂了）就多源补一张（酷狗/网易/酷我），别让播放条一直空着
  const fillCoverFromSource = () => {
    if (coverTried || !it.name) return;
    coverTried = true;
    api('/api/online/enrich?name=' + encodeURIComponent(it.name) + '&singer=' + encodeURIComponent(it.singer || ''))
      .then(d => { if (d && d.cover) paintCover(imgSrc(d.cover)); })
      .catch(() => { });
  };
  paintCover(proxied);
  if (!proxied) fillCoverFromSource();
  S.previewTrack = { title: it.name, artist: it.singer };
  S.lastPreviewItem = it;
  S.previewKey = probeKey(it);
  loadLyric(null, { stoken: it.token, source: it.source, id: it.id, name: it.name, singer: it.singer });
  return true;
}

// 源站偶尔只给 20~30 秒的「试听片段」（酷我/咪咕的会员曲常见）：真实时长比列表里
// 标的短一大截，用户拖动就变成「刚拖到头就结束」。发现后点名跳过这个源重解析一次。
const previewClipTried = new Set();
function rescueShortClip() {
  // 开关关掉时整条换源逻辑不参与：直接按源站给的地址播
  if (shortClipOff()) return;
  if (!S.preview || !S.lastPreviewItem) return;
  const it = S.lastPreviewItem;
  const expect = Number(S.previewExpectDur) || 0;
  const dur = Number(audio.duration) || 0;
  if (!isFinite(dur) || dur <= 0) return;
  // 阈值来自设置页（30/45/60/90 秒），默认 45 秒
  const limit = shortClipLimit();
  // 列表没标时长（咪咕常见 0）时无法比对，只在这个片段短得不像一首歌时才试一次；
  // 名字里本来就带「片段 / 伴奏 / 铃声」的，是源站的正常条目，不要换。
  const looksClip = /片段|伴奏|铃声|试听/.test((it.name || '') + (it.singer || ''));
  if (expect > 0) {
    if (dur + 10 >= expect && dur >= limit) return;
  } else {
    if (looksClip || dur >= limit) return;
  }
  const key = (it.source || '') + ':' + (it.id || '');
  if (previewClipTried.has(key)) return;
  previewClipTried.add(key);
  // 自动接力最多两跳：片段、完整版、还短就停手，别在几个短片源之间来回跳。
  S.clipAutoTries = (S.clipAutoTries || 0) + 1;
  if (S.clipAutoTries > 2) return;
  // 检测到只有片段：不再偷偷换源（用户听得到曲子变了却看不到任何列表），
  // 直接把各源的可选版本端上来，题干写明「当前源只有 N 秒片段」。
  toast(`当前源只有 ${Math.round(dur)} 秒的试听片段，正在找完整版本…`);
  openAltPicker(it, { mode: 'play', clipSec: Math.round(dur), autoPick: true }).catch(() => { });
}

async function downloadAll(list) {
  if (!list.length) return;
  let ok = 0, fail = 0;
  for (let i = 0; i < list.length; i++) {
    const it = list[i];
    toast(`下载中 ${i + 1}/${list.length}：${it.name}`);
    try {
      await api('/api/online/download', {
        method: 'POST',
        body: { source: it.source, id: it.id, token: it.token, name: it.name, singer: it.singer, album: it.album, cover: it.cover || '' },
      });
      ok++;
    } catch (e) {
      fail++;
    }
  }
  toast(`完成：成功 ${ok} 首${fail ? '，失败 ' + fail : ''}`);
  window.TY.pollScan();
}

// 在线结果的按钮统一由 #view 的点击代理处理，这里保持空实现（避免重复绑定）。
function bindOnlineTable() { /* no-op */ }

// pickDir 目录选择器：直接列服务器上的真实目录（含空目录），
// 省得用户手打路径打错。取消返回 null。
function pickDir(start) {
  return new Promise(async (resolve) => {
    const d = $('#dlg');
    $('#dlgTitle').textContent = '选择目录';
    $('#dlgOk').textContent = '用这个目录';
    d.classList.remove('hidden');
    let cur = start || '';

    const done = (val) => {
      d.classList.add('hidden');
      d.onclick = null;
      $('#dlgOk').onclick = null;
      $('#dlgCancel').onclick = null;
      $('#dlgClose').onclick = null;
      resolve(val);
    };

    const render = async (path) => {
      let data;
      try {
        data = await api('/api/fs/dirs?path=' + encodeURIComponent(path));
      } catch (e) {
        $('#dlgBody').innerHTML = `<div class="errbox">${esc(e.message)}</div>`;
        return;
      }
      cur = data.path;
      $('#dlgBody').innerHTML = `
        <div class="crumbs">
          ${data.parent ? `<a data-go="${esc(data.parent)}">${icon('arrow-up')} 上一级</a>` : ''}
          <span style="color:var(--muted)">${esc(data.path)}</span>
        </div>
        <div class="dirlist" style="grid-template-columns:repeat(auto-fill,minmax(180px,1fr))">
          ${(data.dirs || []).map(x => `<div class="dir" data-go="${esc(x.path)}">
            <span class="ic">${icon('chevron-right')}</span><div class="nm">${esc(x.name)}</div></div>`).join('')
            || '<p class="empty">没有子目录</p>'}
        </div>`;
      $('#dlgBody').querySelectorAll('[data-go]').forEach(el => {
        el.onclick = () => render(el.dataset.go);
      });
    };

    $('#dlgOk').onclick = () => done(cur);
    $('#dlgCancel').onclick = () => done(null);
    $('#dlgClose').onclick = () => done(null);
    d.onclick = (e) => { if (e.target === d) done(null); };
    await render(cur);
  });
}

/* ---------------- 刮削（上传 + 扫描 + 补封面） ---------------- */


  window.TY.state.pageSizeCache = pageSizeCache;
  const setPageSize = (n) => { pageSizeCache = n; window.TY.state.pageSizeCache = n; };
  const probeMap = window.TY.probeMap = {};

  Object.assign(window.TY, {
    ALT_SOURCES,
    CHART_LAST,
    COMMON_SOURCES,
    CRED_SOURCES,
    EXTRA_SOURCES,
    META_BATCH,
    META_MAX_ROWS,
    META_ROUNDS,
    META_TTL_HIT,
    META_TTL_MISS,
    ONLINE_LYRIC_OPTS,
    ONLINE_MATCH_OPTS,
    ONLINE_OPTS_DEF,
    ONLINE_QUALITY_OPTS,
    ONLINE_SOURCES,
    PL_SOURCES,
    QFMT,
    SEARCH_CACHE_TTL,
    altBareName,
    applyOnlyPlayable,
    applyProbeMarks,
    bindOnlineTable,
    chartLast,
    chartState,
    ctypeLabel,
    downloadAll,
    downloadItem,
    enrichMeta,
    fetchAlternatives,
    fillMetaRow,
    fmtLabel,
    forceSearch,
    itemFmt,
    itemQuality,
    loadCharts,
    loadOnlineOpts,
    loadOnlineState,
    loadSearchCache,
    metaCache,
    metaEmptyCell,
    metaIdOf,
    metaInflight,
    metaSlot,
    metaToken,
    metaTry,
    onlineCache,
    onlineOpt,
    onlineOpts,
    onlinePageRender,
    onlineRestored,
    onlineSources,
    onlineTab,
    onlineTable,
    onlineViewSeq,
    openAltPicker,
    openChart,
    openPlaylist,
    pageSizeCache,
    pickAlternative,
    pickDir,
    plSrc,
    playPreview,
    preferFormatCache,
    previewClipTried,
    previewPrecheck,
    previewPrecheckSeq,
    probeItems,
    probeKey,
    probeMap,
    qfmtName,
    qfmtSeq,
    refreshAfterPlaylistChange,
    renderDownloads,
    rescueShortClip,
    saveChartAsPlaylist,
    saveOnlineOpts,
    saveOnlineSources,
    saveOnlineState,
    saveSearchCache,
    scopeNow,
    searchArtists,
    searchPlaylists,
    searching,
    setChartLast,
    setOnlyPlayable,
    setPageSize,
    setScope,
    songCacheKey,
    srcExpanded,
    srcLabel,
    streamSearch,
    streamSearchInner,
    viewOnline,
    viewOnlinePlaylist
  });
})();
