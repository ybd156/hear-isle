(() => {
'use strict';

const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => Array.from(r.querySelectorAll(s));
const view = $('#view');
const audio = $('#audio');

// 隐私模式 / 存储被禁用时，访问 localStorage 会直接抛异常。原实现在模块顶层读它，
// 一抛整个 IIFE 就中断，连登录框都渲染不出来（表现为白屏）。所以全文件只通过下面
// 这两个门面读写：读失败退到内存，写失败只意味着「本次设置不持久」，不影响当前会话。
const storageFacade = (backing) => {
  let ls = null;
  try {
    ls = backing;
    ls.getItem('ty_probe');
  } catch (_) {
    ls = null;
  }
  const mem = new Map();
  return {
    getItem(k) {
      if (ls) {
        try {
          return ls.getItem(k);
        } catch (_) { /* 退到内存 */ }
      }
      return mem.has(k) ? mem.get(k) : null;
    },
    setItem(k, v) {
      mem.set(k, String(v));
      if (ls) {
        try {
          ls.setItem(k, v);
        } catch (_) { /* 配额满 / 隐私模式 */ }
      }
    },
    removeItem(k) {
      mem.delete(k);
      if (ls) {
        try {
          ls.removeItem(k);
        } catch (_) { /* 同上 */ }
      }
    },
  };
};
let store;
try {
  store = storageFacade(window.localStorage);
} catch (_) {
  store = storageFacade(null);
}
let sess;
try {
  sess = storageFacade(window.sessionStorage);
} catch (_) {
  sess = storageFacade(null);
}

const S = {
  token: store.getItem('ty_token') || '',
  user: '',
  queue: [],
  qi: -1,
  mode: store.getItem('ty_mode') || 'loop', // loop | single | shuffle
  favs: new Set(),
  lyric: [],
  lyricIdx: -1,
  scanning: false,
  albums: [],
  artists: [],
  preview: false,
};

/* ---------------- 基础工具 ---------------- */

function toast(msg) {
  const t = $('#toast');
  t.textContent = msg;
  t.classList.add('show');
  clearTimeout(t._tm);
  t._tm = setTimeout(() => t.classList.remove('show'), 2200);
}

// dialog 用站内弹窗替代 window.prompt：浏览器原生 prompt 在移动端/无头环境
// 表现不一致，而且会阻塞页面。返回 Promise，取消时 resolve(null)。
function dialog({ title, body = '', okText = '确定', onOk, onMount }) {
  return new Promise(resolve => {
    const d = $('#dlg');
    const prevFocus = document.activeElement;
    // aria-modal="true" 只是声明；不锁焦点，Tab 仍能跑到弹窗背后（读屏用户会直接迷失）。
    // 这里做三件事：Tab/Shift+Tab 在弹窗内循环、Esc 关闭、关闭后焦点归位。
    const FOCUSABLE = 'button:not([disabled]),input:not([disabled]),select:not([disabled]),textarea:not([disabled]),a[href],[tabindex]:not([tabindex="-1"])';
    const onKey = (e) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        close(null);
        return;
      }
      if (e.key !== 'Tab') return;
      const list = Array.from(d.querySelectorAll(FOCUSABLE)).filter(n => n.offsetParent !== null);
      if (!list.length) return;
      const first = list[0];
      const last = list[list.length - 1];
      const inside = d.contains(document.activeElement);
      if (e.shiftKey && (!inside || document.activeElement === first)) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && (!inside || document.activeElement === last)) {
        e.preventDefault();
        first.focus();
      }
    };
    document.addEventListener('keydown', onKey, true);
    $('#dlgTitle').textContent = title;
    $('#dlgBody').innerHTML = body;
    const okBtn = $('#dlgOk');
    okBtn.textContent = okText;
    okBtn.classList.remove('danger');
    // okText 传空串 = 这一屏没有「确定」动作（每行自带按钮），把主按钮收起来，
    // 只留「取消」。用 inline display，避免被 .btn 的 display 规则盖掉。
    okBtn.style.display = okText ? '' : 'none';
    d.classList.remove('hidden');
    if (onMount) {
      try { onMount($('#dlgBody')); } catch (e) { console.warn('dialog onMount', e); }
    }

    const close = (val) => {
      d.classList.add('hidden');
      d.onclick = null;
      $('#dlgOk').onclick = null;
      $('#dlgCancel').onclick = null;
      $('#dlgClose').onclick = null;
      document.removeEventListener('keydown', onKey, true);
      // 关掉之后把焦点还给打开它的那个控件，否则键盘用户会掉回文档开头
      if (prevFocus && typeof prevFocus.focus === 'function') {
        try { prevFocus.focus(); } catch (_) { /* 元素已不在文档里 */ }
      }
      resolve(val);
    };
    $('#dlgOk').onclick = () => {
      const v = onOk ? onOk() : true;
      if (v === false) return; // 校验失败，保持弹窗
      close(v === undefined ? true : v);
    };
    $('#dlgCancel').onclick = () => close(null);
    $('#dlgClose').onclick = () => close(null);
    d.onclick = (e) => { if (e.target === d) close(null); };
    const first = d.querySelector('input,select');
    if (first) setTimeout(() => first.focus(), 50);
  });
}

function fmtDur(sec) {
  sec = Math.max(0, Math.floor(sec || 0));
  const m = Math.floor(sec / 60), s = sec % 60;
  if (m >= 60) return `${Math.floor(m / 60)}:${String(m % 60).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
  return `${m}:${String(s).padStart(2, '0')}`;
}

function fmtDate(ts) {
  if (!ts) return '';
  const d = new Date(ts * 1000);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

// 回收站 / 备份 / 缓存接口给的时间是 RFC3339 字符串（不是秒级时间戳），
// 单独一个格式化函数，解析失败就原样吐回去，别把真实信息吞掉。
function fmtWhen(v) {
  if (!v) return '';
  const d = new Date(v);
  if (isNaN(d.getTime())) return String(v);
  const p = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

function esc(s) {
  return String(s == null ? '' : s).replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
}

function coverURL(key) {
  return key ? `/api/cover/${encodeURIComponent(key)}?token=${encodeURIComponent(S.token)}` : '';
}

// 在线封面统一走服务端代理：网易云/酷我的图床对 Referer 敏感，直连常常 403
function imgSrc(u) {
  return u ? `/api/proxy/image?url=${encodeURIComponent(u)}&token=${encodeURIComponent(S.token)}` : '';
}

// 歌词字号：设置页可调，写 CSS 变量，所有歌词页/播放器同步
function lyFont() {
  return parseInt(store.getItem('ty_ly_font') || '17', 10) || 17;
}
function setLyFont(px) {
  const v = Math.max(13, Math.min(30, parseInt(px, 10) || 17));
  try { store.setItem('ty_ly_font', String(v)); } catch (_) { }
  document.documentElement.style.setProperty('--ly-font', v + 'px');
}
setLyFont(lyFont());
const BRAND_SVG = `<svg viewBox="0 0 64 64" aria-hidden="true"><defs><linearGradient id="tyBrandG" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#37d6bb"/><stop offset="1" stop-color="#4c8dff"/></linearGradient></defs><rect width="64" height="64" rx="16" fill="url(#tyBrandG)"/><path d="M26 44V22l18-4v20" stroke="#04120f" stroke-width="5" fill="none" stroke-linecap="round" stroke-linejoin="round"/><circle cx="21" cy="45" r="6" fill="#04120f"/><circle cx="39" cy="41" r="6" fill="#04120f"/></svg>`;

function streamURL(id) {
  return `/api/stream/${encodeURIComponent(id)}?token=${encodeURIComponent(S.token)}`;
}

/* 分享：建一条链接并尽量复制到剪贴板。
   局域网 HTTP 下 navigator.clipboard 常常不可用，退回 prompt() 让人手动复制。 */
async function shareCopy(kind, id) {
  let d;
  try {
    d = await api('/api/share', { method: 'POST', body: { kind, id, ttlHours: 0 } });
  } catch (e) {
    toast('创建分享失败：' + e.message);
    return;
  }
  const full = location.origin + (d && d.url ? d.url : '');
  let ok = false;
  try {
    await navigator.clipboard.writeText(full);
    ok = true;
  } catch (_) { /* 退回手动复制 */ }
  if (ok) toast('分享链接已复制：' + full);
  else prompt('分享链接（手动复制）：', full);
}

// 路由代际：每次 route() 自增。慢请求回来时代际已经变了，说明用户早就切走，
// 此时再让视图写 DOM 就是「URL 是 A、内容是 B」，误点一下还会放错歌。
let routeSeq = 0;
class StaleRoute extends Error {
  constructor() {
    super('stale route');
    this.name = 'StaleRoute';
  }
}

async function api(path, opts = {}) {
  const seq = routeSeq;
  const o = Object.assign({ headers: {} }, opts);
  o.headers = Object.assign({}, o.headers);
  if (S.token) o.headers['Authorization'] = 'Bearer ' + S.token;
  if (o.body && typeof o.body !== 'string') {
    o.body = JSON.stringify(o.body);
    o.headers['Content-Type'] = 'application/json';
  }
  const res = await fetch(path, o);
  if (res.status === 401) {
    // 登录接口自己的 401 是"用户名或密码错误"，不能当成会话过期，
    // 否则用户输错密码看到的是"登录已过期"，完全误导。
    if (!/\/api\/auth\/login$/.test(path)) {
      logout(true);
      throw new Error('登录已过期');
    }
  }
  const json = await res.json().catch(() => ({ code: res.status, message: '响应不是 JSON' }));
  if (seq !== routeSeq) throw new StaleRoute();
  if (!res.ok || json.code) throw new Error(json.message || '请求失败');
  return json.data;
}

/* ---------------- 登录 ---------------- */

function showLogin() {
  $('#login').classList.remove('hidden');
  $('#app').classList.add('hidden');
}
function showApp() {
  $('#login').classList.add('hidden');
  $('#app').classList.remove('hidden');
}

async function doLogin(ev) {
  ev.preventDefault();
  const username = $('#username').value.trim();
  const pw = $('#pw').value;
  try {
    const d = await api('/api/auth/login', { method: 'POST', body: { username, pw } });
    S.token = d.token;
    S.user = d.user;
    store.setItem('ty_token', d.token);
    showApp();
    await boot();
  } catch (e) {
    $('#loginHint').textContent = e.message;
  }
}

function logout(silent) {
  S.token = '';
  store.removeItem('ty_token');
  audio.pause();
  audio.removeAttribute('src');
  if (!silent) toast('已退出');
  showLogin();
}

/* ---------------- 路由 ---------------- */

const routes = [
  ['#/home', viewHome], ['#/albums?sort=recent', viewAlbumsRecent], ['#/albums', viewAlbums],
  ['#/artists', viewArtists], ['#/genres', viewGenres],
  ['#/tracks', viewTracks], ['#/favorites', viewFavorites], ['#/history', viewHistory],
  ['#/folders', viewFolders], ['#/online/pl/', viewOnlinePlaylist], ['#/online', viewOnline], ['#/settings', viewSettings],
  ['#/album/', viewAlbum], ['#/artist/', viewArtist], ['#/playlist/', viewPlaylist], ['#/search/', viewSearch],
];

async function route() {
  const hash = location.hash || '#/home';
  const seq = ++routeSeq;
  // 上一页的曲目表必须清掉：没设 _tracks 的视图点 data-act="play" 会放到上一页的歌
  view._tracks = [];
  $$('.nav-item').forEach(a => a.classList.toggle('active', hash === a.dataset.route || hash.startsWith(a.dataset.route + '/')));
  view.innerHTML = '<p class="empty">加载中…</p>';
  try {
    for (const [prefix, fn] of routes) {
      if (hash === prefix || hash.startsWith(prefix)) {
        const rest = hash.slice(prefix.length);
        if (prefix.endsWith('/')) await fn(decodeURIComponent(rest));
        else if (rest.startsWith('?')) await fn(rest.slice(1));
        else await fn();
        return;
      }
    }
    await viewHome();
  } catch (e) {
    if (seq !== routeSeq || (e && e.name === 'StaleRoute')) return; // 已经切走，别覆盖新页
    // 失效链接（比如被删掉的歌单/专辑）要给出口，不能只留一行报错
    view.innerHTML = `
      <div class="empty">
        <p>${esc(e.message)}</p>
        <p style="margin-top:12px">
          <button class="btn" onclick="location.hash='#/home'">回到首页</button>
          <button class="btn ghost" onclick="history.back()">返回上一页</button>
        </p>
      </div>`;
  }
}

/* ---------------- 视图 ---------------- */

function isLossless(t) {
  return ['flac', 'ape', 'wav', 'alac', 'dsf', 'dff'].includes(String(t.format || '').toLowerCase());
}

function avgBitrate(t) {
  // 按「文件大小 / 时长」算平均码率，比标签里的标称值更接近真实（VBR、内嵌封面后尤其明显）
  if (!t.size || !t.duration) return 0;
  return Math.round((t.size * 8) / t.duration / 1000);
}

function trackSpec(t) {
  // 一行技术参数：格式 · 位深/采样率 · 码率(或"无损") · 大小
  const parts = [];
  if (t.format) parts.push(String(t.format).toUpperCase());
  if (t.bitsPerSample) parts.push(t.bitsPerSample + 'bit');
  if (t.sampleRate) parts.push((t.sampleRate / 1000).toFixed(t.sampleRate % 1000 ? 1 : 0) + 'kHz');
  const avg = avgBitrate(t);
  if (isLossless(t)) {
    parts.push('无损');
  } else if (avg) {
    // 标签值和实测差超过 15% 就用实测，避免显示一个明显不对的数字
    const shown = (!t.bitrate || Math.abs(avg - t.bitrate) / Math.max(t.bitrate, 1) > 0.15) ? avg : t.bitrate;
    parts.push(shown + 'kbps');
  } else if (t.bitrate) {
    parts.push(t.bitrate + 'kbps');
  }
  if (t.size) parts.push(fmtSize(t.size));
  return parts.join(' · ');
}

function fmtSize(n) {
  if (!n) return '';
  if (n >= 1073741824) return (n / 1073741824).toFixed(1) + 'GB';
  return (n / 1048576).toFixed(1) + 'MB';
}

function trackRow(t, i, ctx) {
  const fav = S.favs.has(t.id);
  const playing = S.queue[S.qi] && S.queue[S.qi].id === t.id;
  const spec = trackSpec(t);
  return `<tr class="${playing ? 'playing' : ''}" data-id="${esc(t.id)}">
    <td class="idx">${playing ? '♪' : i + 1}</td>
    <td>
      <div class="tt tt-row">
        <span class="row-cover">${t.coverKey
          ? `<img loading="lazy" src="${coverURL(t.coverKey)}" alt="">` : BRAND_SVG}</span>
        <div class="tt-txt">
          <span class="link" data-act="play" data-idx="${i}">${esc(t.title)}</span>
          <small><span class="link" data-act="artist" data-id="${esc(t.artistId)}">${esc(t.artist)}</span>${spec ? ' · ' + esc(spec) : ''}</small>
        </div>
      </div>
    </td>
    <td class="hide-m"><span class="link" data-act="album" data-id="${esc(t.albumId)}">${esc(t.album)}</span></td>
    <td class="hide-m"><span class="tag">${esc(t.format)}</span></td>
    <td class="num">${fmtDur(t.duration)}</td>
    <td class="act">
      <button class="icon-btn ${fav ? 'row-fav' : ''}" data-act="fav" data-id="${esc(t.id)}" title="${fav ? '取消收藏' : '收藏'}"
        aria-label="${fav ? '取消收藏' : '收藏'}：${esc(t.title)}" aria-pressed="${fav ? 'true' : 'false'}">${fav ? '♥' : '♡'}</button>
      <button class="icon-btn" data-act="addpl" data-id="${esc(t.id)}" title="加入歌单"
        aria-label="加入歌单：${esc(t.title)}">＋</button>
      <button class="icon-btn" data-act="info" data-id="${esc(t.id)}" title="文件信息"
        aria-label="文件信息：${esc(t.title)}">ⓘ</button>
      <button class="icon-btn" data-act="dl" data-id="${esc(t.id)}" title="下载"
        aria-label="下载：${esc(t.title)}">⤓</button>
      <button class="icon-btn" data-act="share" data-id="${esc(t.id)}" title="复制分享链接"
        aria-label="复制分享链接：${esc(t.title)}">⧉</button>
      <button class="icon-btn" data-act="deltrack" data-id="${esc(t.id)}" title="删除"
        aria-label="删除：${esc(t.title)}">🗑</button>
    </td>
  </tr>`;
}

// 长列表分页：每页条数可在设置页调（默认 100）。页码按「列表特征」记，
// 换专辑/换关键词自动回第 1 页。
// 一屏 30 行，多的走底部换页（用户 2026-12-08 定的默认值）。
// 换了 key 是为了不吃到旧版把默认值写成 100 的那条记录。
let pageSizeCache = parseInt(store.getItem('ty_page_size2') || '30', 10) || 30;
function pageSize() { return pageSizeCache; }
const pageState = Object.create(null);
// 键里不能再带 tracks.length：流式搜索每来一个源长度就变，页码会被打回第 1 页；
// 而且长度×首曲 id 的组合几乎是无限的，pageState 只增不删会一路泄漏。
// 改成「域 + 首曲 id」——同一列表首曲不变（新源是往后追加），换列表首曲必变。
const PAGE_STATE_MAX = 32;
function pageStateKey(ctxName, tracks) {
  const first = (tracks[0] && tracks[0].id) || '';
  return `${ctxName || 'all'}:${first}`;
}
function rememberPage(key, page) {
  pageState[key] = page;
  const keys = Object.keys(pageState);
  if (keys.length > PAGE_STATE_MAX) delete pageState[keys[0]]; // Object 保插入顺序，淘汰最老的
}

function trackTable(tracks, ctxName) {
  if (!tracks.length) return '<p class="empty">这里还没有歌曲</p>';
  const size = pageSize();
  const key = pageStateKey(ctxName, tracks);
  const pages = Math.max(1, Math.ceil(tracks.length / size));
  const page = Math.min(pageState[key] || 1, pages);
  const start = (page - 1) * size;
  const slice = tracks.slice(start, start + size);
  const pager = `<div class="pager">
      <button class="btn ghost small" data-act="page" data-ctx="${esc(key)}" data-page="${page - 1}"
        ${page <= 1 ? 'disabled' : ''}>上一页</button>
      <span>第 ${page} / ${pages} 页 · 共 ${tracks.length} 首</span>
      <button class="btn ghost small" data-act="page" data-ctx="${esc(key)}" data-page="${page + 1}"
        ${page >= pages ? 'disabled' : ''}>下一页</button>
    </div>`;
  // data-ctxname 是给翻页用的显式域名：ctx 键里带首曲 id，靠 split(':') 猜域名
  // 一旦域名自身含冒号（搜索词、文件夹路径）就会猜错，翻页后整张表退化成 all。
  return `<div class="tracks-wrap" data-ctx="${esc(key)}" data-ctxname="${esc(ctxName || '')}"><table class="tracks">
    <thead><tr><th></th><th>标题</th><th class="hide-m">专辑</th><th class="hide-m">格式</th><th class="num">时长</th><th class="act"></th></tr></thead>
    <tbody>${slice.map((t, i) => trackRow(t, start + i, ctxName)).join('')}</tbody></table>${pager}</div>`;
}

function cardHTML(item, kind) {
  const name = kind === 'artist' ? item.name : item.name;
  const sub = kind === 'artist' ? `${item.albumCount} 张专辑 · ${item.trackCount} 首` : item.artist;
  const key = item.coverKey;
  const href = kind === 'artist' ? `#/artist/${item.id}` : `#/album/${item.id}`;
  return `<div class="card" data-href="${href}">
    <div class="cover">
      ${key ? `<img loading="lazy" src="${coverURL(key)}" alt="">` : `<div class="ph">${kind === 'artist' ? '☺' : '♪'}</div>`}
      ${kind === 'album' ? `<button class="play-fab" data-act="playalbum" data-id="${esc(item.id)}">▶</button>` : ''}
    </div>
    <div class="t" title="${esc(name)}">${esc(name)}</div>
    <div class="s" title="${esc(sub)}">${esc(sub)}</div>
  </div>`;
}

// 首页专辑轨道的尺寸监听只留一个：每次重进首页都新建会攒下一堆
// 盯着已销毁 DOM 的 observer（滚动同步回调还持有旧的 prev/next）。
let homeRailRO = null;

async function viewHome() {
  // 首页只读四份数据：曲库统计、最近入库专辑、最近入库歌曲、最近播放。
  // 后三者任一失败都降级成空列表，不让整页掉进路由的错误页。
  const [stats, albums, fresh, history] = await Promise.all([
    api('/api/stats').catch(() => null),
    api('/api/albums?sort=recent&limit=12').catch(() => null),
    api('/api/tracks?sort=recent&limit=8').catch(() => null),
    api('/api/history?limit=8').catch(() => null),
  ]);
  const st = stats || {};
  const recAlbums = (albums && albums.items) || [];
  const recTracks = (fresh && fresh.items) || [];
  const recPlays = ((history && history.items) || []).map(x => x && x.track).filter(Boolean).slice(0, 8);
  S.albums = recAlbums;
  view._tracks = recTracks;   // 复用全局代理里的 data-act="play"（按下标播 view._tracks）

  const totalTracks = Number(st.tracks) || 0;
  const hours = Math.round((Number(st.duration) || 0) / 3600);
  const albumTotal = Number((albums && albums.total) || recAlbums.length) || 0;

  // 空曲库：给下一步，不留白屏
  if (!totalTracks && !recAlbums.length) {
    view.innerHTML = `
      <div class="home-empty">
        <span class="home-empty-art" aria-hidden="true">${BRAND_SVG}</span>
        <h2>曲库里还没有音乐</h2>
        <p>先在「设置 → 曲库目录」里添加一个存放音乐的目录，扫描完成后，最近添加的专辑和歌曲会出现在这里。</p>
        <a class="btn primary" href="#/settings">去设置里加目录</a>
      </div>`;
    return;
  }

  const totalTxt = [
    totalTracks ? `${totalTracks} 首` : '',
    albumTotal ? `${albumTotal} 张专辑` : '',
    hours ? `${hours} 小时` : '',
  ].filter(Boolean).join(' · ');

  // 轨道卡：封面块用 .rail-cover（不是 .cover），这样整卡点击一律进专辑详情，
  // 只有右下角播放按钮走全局的 playalbum（点时才拉一次该专辑曲目）。
  const railCard = (a) => `<article class="card rail-card" data-href="#/album/${esc(a.id)}" role="listitem" tabindex="0">
      <div class="rail-cover">
        ${a.coverKey
          ? `<img loading="lazy" src="${coverURL(a.coverKey)}" alt="">`
          : `<span class="rail-ph" aria-hidden="true">${BRAND_SVG}</span>`}
        <button class="play-fab" type="button" data-act="playalbum" data-id="${esc(a.id)}" aria-label="播放专辑《${esc(a.name)}》">▶</button>
      </div>
      <div class="t" title="${esc(a.name)}">${esc(a.name)}</div>
      <div class="s" title="${esc(a.artist || '')}">${esc(a.artist || '未知歌手')}${a.year ? ' · ' + esc(String(a.year)) : ''}</div>
    </article>`;

  /* 首页四张卡片的 HTML 先攒在对象里，再按「设置 → 界面 → 首页卡片」存下的
     顺序与显隐拼出去；没出现过的 id（老版本配置）由 homeCardsConfig 补齐。 */
  const heroCards = {
    roam: `<button type="button" class="hero-card hero-roam" id="homeRoam" aria-label="漫游：随机播放 20 首">
        <span class="hero-ic" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M15.4 8.6l-2.1 5.1-5 2.1 2.1-5.1z"/></svg></span>
        <span class="hero-txt"><span class="hero-t">漫游</span><span class="hero-s">随机 20 首，从曲库里随便走走</span></span>
      </button>`,
    fav: `<a class="hero-card hero-fav" href="#/favorites" aria-label="我的收藏">
        <span class="hero-ic" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M12 20s-7-4.5-7-9.2A4 4 0 0 1 12 8a4 4 0 0 1 7 2.8C19 15.5 12 20 12 20z"/></svg></span>
        <span class="hero-txt"><span class="hero-t">收藏</span><span class="hero-s">${S.favs.size ? S.favs.size + ' 首已收藏' : '标记喜欢的歌'}</span></span>
      </a>`,
    recent: `<a class="hero-card hero-recent" href="#/history" aria-label="最近播放">
        <span class="hero-ic" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 7.5V12l3 2"/></svg></span>
        <span class="hero-txt"><span class="hero-t">最近播放</span><span class="hero-s">${recPlays.length ? '接着上次的听' : '还没有播放记录'}</span></span>
      </a>`,
    added: `<a class="hero-card hero-added" href="#/albums?sort=recent" aria-label="最近添加：按入库时间排序的专辑">
        <span class="hero-ic" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="4" width="16" height="16" rx="4"/><path d="M12 9v6M9 12h6"/></svg></span>
        <span class="hero-txt"><span class="hero-t">最近添加</span><span class="hero-s">${albumTotal ? albumTotal + ' 张专辑新入库' : '新入库的专辑'}</span></span>
      </a>`,
  };
  const heroHtml = homeCardsConfig()
    .filter(c => c.shown)
    .map(c => heroCards[c.id] || '')
    .join('');

  view.innerHTML = `
    <header class="home-head">
      <h1 class="home-title">你好，${esc(S.user || '听众')}</h1>
      <p class="home-sub">${totalTxt || '曲库已就绪'}</p>
    </header>

    <div class="hero-grid${heroHtml ? '' : ' hero-grid-empty'}">
      ${heroHtml || '<p class="set-hint">首页卡片都被藏起来了，到「设置 → 界面 → 首页卡片」里至少打开一张。</p>'}
    </div>

    ${recAlbums.length ? `
      <div class="section-title">
        <h2>最近添加专辑</h2>
        <span class="rail-navs">
          <button class="rail-nav" type="button" data-rail="prev" aria-label="上一屏专辑" aria-disabled="true" disabled>‹</button>
          <button class="rail-nav" type="button" data-rail="next" aria-label="下一屏专辑" aria-disabled="false">›</button>
        </span>
      </div>
      <div class="rail-wrap">
        <div class="rail" id="homeRail" role="list" tabindex="0" aria-label="最近添加专辑，可左右滚动">
          ${recAlbums.map(railCard).join('')}
        </div>
      </div>` : ''}

    <div class="section-title">
      <h2>最近添加歌曲</h2>
      <a href="#/tracks">全部歌曲</a>
    </div>
    ${recTracks.length ? `<div class="home-songs" role="list">
      ${recTracks.map((t, i) => {
        const playing = S.queue[S.qi] && S.queue[S.qi].id === t.id;
        return `<div class="home-song${playing ? ' playing' : ''}" role="listitem" tabindex="0" data-act="play" data-idx="${i}" aria-label="播放 ${esc(t.title)}">
          <span class="hs-idx">${playing
            ? '<span class="hs-eq" aria-hidden="true"><i></i><i></i><i></i></span>'
            : (i + 1)}</span>
          <span class="hs-title">${esc(t.title)}</span>
          <span class="hs-artist">${esc(t.artist || '未知歌手')}</span>
          <span class="hs-dur">${fmtDur(t.duration)}</span>
          <button class="hs-play" type="button" data-act="play" data-idx="${i}" aria-label="播放 ${esc(t.title)}">▶</button>
        </div>`;
      }).join('')}
    </div>` : '<p class="empty">还没有新入库的歌曲</p>'}
  `;

  /* ---- 首页内部绑定 ---- */

  // 漫游：后端没有 sort=random，取一页再本地打乱；只播 20 首，
  // 队列也只放这 20 首（不把上千首塞进 localStorage 的 ty_queue）。
  const roam = $('#homeRoam', view);
  if (roam) {
    roam.addEventListener('click', async () => {
      if (roam.disabled) return;
      roam.disabled = true;
      try {
        const d = await api('/api/tracks?limit=200');
        const list = (d.items || []).slice();
        if (!list.length) { toast('曲库还是空的'); return; }
        for (let i = list.length - 1; i > 0; i--) {
          const j = Math.floor(Math.random() * (i + 1));
          const tmp = list[i]; list[i] = list[j]; list[j] = tmp;
        }
        playQueue(list.slice(0, 20), 0);
        toast('漫游：随机 20 首');
      } catch (e) {
        toast(e.message);
      } finally {
        roam.disabled = false;
      }
    });
  }

  // 专辑轨道翻页：一次滚 0.8 屏；到两端 disabled + aria-disabled。
  // 监听器全绑在轨道元素上（scroll / load / ResizeObserver），
  // 重渲染时随元素一起回收，不往 window 上挂全局监听。
  const rail = $('#homeRail', view);
  if (rail) {
    const prev = view.querySelector('[data-rail="prev"]');
    const next = view.querySelector('[data-rail="next"]');
    const reduce = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    const step = (dir) => rail.scrollBy({
      left: dir * rail.clientWidth * 0.8,
      behavior: reduce ? 'auto' : 'smooth',
    });
    const sync = () => {
      const max = Math.max(0, rail.scrollWidth - rail.clientWidth);
      const atStart = rail.scrollLeft <= 1;
      const atEnd = rail.scrollLeft >= max - 1;
      if (prev) { prev.disabled = atStart; prev.setAttribute('aria-disabled', String(atStart)); }
      if (next) { next.disabled = atEnd; next.setAttribute('aria-disabled', String(atEnd)); }
    };
    if (prev) prev.addEventListener('click', () => step(-1));
    if (next) next.addEventListener('click', () => step(1));
    rail.addEventListener('scroll', sync, { passive: true });
    rail.addEventListener('load', sync, true);   // 懒加载封面进来后 scrollWidth 会变
    if (window.ResizeObserver) {
      if (homeRailRO) homeRailRO.disconnect();
      homeRailRO = new ResizeObserver(sync);
      homeRailRO.observe(rail);
    }
    requestAnimationFrame(sync);

    // 卡片键盘可达：Enter / Space 等价点击（data-href 交给全局代理）
    $$('.rail-card', view).forEach(el => el.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' || e.key === ' ' || e.key === 'Spacebar') {
        e.preventDefault();
        el.click();
      }
    }));
  }

  // 行内播放后的状态回写：全局 playQueue 不认识这个列表，
  // 这里按 S.queue 重新标记「播放中」，形状（均衡器）+ 文字 + 潮线三处一起变。
  const songs = $('.home-songs', view);
  if (songs) {
    const syncPlaying = () => {
      const cur = S.queue[S.qi] || null;
      $$('.home-song', songs).forEach(el => {
        const t = recTracks[Number(el.dataset.idx)];
        const on = !!(cur && t && cur.id === t.id);
        el.classList.toggle('playing', on);
        const idx = el.querySelector('.hs-idx');
        if (idx) {
          idx.innerHTML = on
            ? '<span class="hs-eq" aria-hidden="true"><i></i><i></i><i></i></span>'
            : String(Number(el.dataset.idx) + 1);
        }
      });
    };
    // 绑在列表容器上：容器随下次重渲染一起丢掉，不会在 #view 上堆监听
    songs.addEventListener('click', () => setTimeout(syncPlaying, 80), { passive: true });
  }
}

// 风格：后端没有独立的风格索引，用 /api/albums 的 genre 字段在本地分组。
async function viewGenres() {
  const d = await api('/api/albums?limit=500');
  const groups = new Map();
  (d.items || []).forEach(a => {
    const g = String(a.genre || '').trim() || '未分类';
    if (!groups.has(g)) groups.set(g, []);
    groups.get(g).push(a);
  });
  const names = Array.from(groups.keys()).sort((x, y) => groups.get(y).length - groups.get(x).length);
  view.innerHTML = `
    <div class="page-head"><h1>风格</h1><span class="sub">${names.length} 类 · ${d.total} 张专辑</span></div>
    ${names.map(g => `
      <div class="section-title"><h2>${esc(g)}</h2><span class="sub">${groups.get(g).length} 张</span></div>
      <div class="grid">${groups.get(g).map(a => cardHTML(a, 'album')).join('')}</div>`).join('')
      || '<p class="empty">还没有带风格标签的专辑</p>'}`;
  S.albums = d.items || [];
}

async function viewAlbums() {
  const d = await api('/api/albums?limit=500');
  S.albums = d.items || [];
  view.innerHTML = `
    <div class="page-head"><h1>专辑</h1><span class="sub">${d.total} 张</span></div>
    <div class="grid">${S.albums.map(a => cardHTML(a, 'album')).join('') || '<p class="empty">还没有专辑</p>'}</div>`;
}

// 首页「最近添加」卡片的落点：#/albums?sort=recent。
// 复用 viewAlbums 的取数与页头，只把网格按入库时间（AddedAt，unix 秒）倒序重排，
// 这样不必改动 viewAlbums 本体，也不会多打一次 /api/albums。
async function viewAlbumsRecent() {
  await viewAlbums();
  const list = (S.albums || []).slice().sort((a, b) => (Number(b.addedAt) || 0) - (Number(a.addedAt) || 0));
  const grid = document.querySelector('#view .grid');
  if (grid) grid.innerHTML = list.map(a => cardHTML(a, 'album')).join('') || '<p class="empty">还没有专辑</p>';
}

async function viewAlbum(id) {
  const d = await api('/api/album/' + encodeURIComponent(id));
  const a = d.album, tracks = d.tracks || [];
  // 专辑封面可能没单独刮削出来：退回第一首的封面，仍然没有就用品牌占位。
  const first = tracks[0] || {};
  const coverKey = a.coverKey || first.coverKey || '';
  const artistId = first.artistId || '';
  const totalSec = tracks.reduce((s, t) => s + (Number(t.duration) || 0), 0) || (a.duration || 0);
  const totalText = totalSec ? `${Math.floor(totalSec / 60)} 分 ${totalSec % 60} 秒` : '';
  view.innerHTML = `
    <div class="album-head">
      <div class="art">${coverKey
        ? `<img src="${coverURL(coverKey)}" alt="">`
        : `<span class="cover-ph">${BRAND_SVG}</span>`}</div>
      <div>
        <h1>${esc(a.name)}</h1>
        <div class="meta">
          ${artistId
            ? `<span class="link" data-act="artist" data-id="${esc(artistId)}">${esc(a.artist)}</span>`
            : `<span>${esc(a.artist)}</span>`}
          ${a.year ? `<span>${a.year}</span>` : ''}
          <span>${tracks.length || a.trackCount} 首</span>
          ${totalText ? `<span>${totalText}</span>` : ''}
          ${a.genre ? `<span>${esc(a.genre)}</span>` : ''}
        </div>
        <div class="album-actions">
          <button class="btn primary" data-act="playlist" data-idx="0">播放全部</button>
          <button class="btn ghost" data-act="queueall">加入队列</button>
          <button class="btn ghost" data-act="sharealbum" data-id="${esc(a.id)}"
            title="生成这张专辑的公开分享链接">分享</button>
          <button class="btn ghost" data-act="delalbum" data-id="${esc(a.id)}">删除专辑</button>
        </div>
      </div>
    </div>
    ${trackTable(tracks, 'album')}`;
  view._tracks = tracks;
}

function shortOf(a) { return a.artistId || ''; }

async function viewArtists() {
  const d = await api('/api/artists');
  S.artists = d.items || [];
  view.innerHTML = `
    <div class="page-head"><h1>艺术家</h1><span class="sub">${d.total} 位</span></div>
    <div class="grid">${S.artists.map(a => cardHTML(a, 'artist')).join('') || '<p class="empty">还没有艺术家</p>'}</div>`;
}

async function viewArtist(id) {
  const d = await api('/api/artist/' + encodeURIComponent(id));
  view.innerHTML = `
    <div class="album-head">
      <div class="art">${d.artist.coverKey ? `<img src="${coverURL(d.artist.coverKey)}" alt="">` : ''}</div>
      <div>
        <h1>${esc(d.artist.name)}</h1>
        <div class="meta"><span>${d.artist.albumCount} 张专辑</span><span>${d.artist.trackCount} 首</span></div>
        <div class="album-actions"><button class="btn primary" data-act="playartist">播放全部</button></div>
        <div class="album-actions" style="margin-top:8px">
          <button class="btn ghost" data-act="delartist" data-id="${esc(d.artist.id)}">删除艺术家</button>
        </div>
      </div>
    </div>
    <div class="section-title"><h2>专辑</h2></div>
    <div class="grid">${(d.albums || []).map(a => cardHTML(a, 'album')).join('')}</div>
    <div class="section-title"><h2>歌曲</h2></div>
    ${trackTable(d.tracks || [], 'artist')}`;
  view._tracks = d.tracks || [];
}

async function viewTracks() {
  const d = await api('/api/tracks?limit=2000&sort=title');
  view.innerHTML = `
    <div class="page-head"><h1>歌曲</h1><span class="sub">${d.total} 首</span>
      <span class="grow"></span><button class="btn ghost" data-act="playall">全部播放</button></div>
    ${trackTable(d.items || [], 'all')}`;
  view._tracks = d.items || [];
}

async function viewFavorites() {
  const d = await api('/api/favorites');
  view.innerHTML = `
    <div class="page-head"><h1>我的收藏</h1><span class="sub">${d.total} 首</span></div>
    ${trackTable(d.items || [], 'fav')}`;
  view._tracks = d.items || [];
}

async function viewHistory() {
  const d = await api('/api/history?limit=100');
  const tracks = (d.items || []).map(x => x.track);
  view.innerHTML = `
    <div class="page-head"><h1>最近播放</h1><span class="sub">${tracks.length} 条</span></div>
    ${trackTable(tracks, 'history')}`;
  view._tracks = tracks;
}

async function viewFolders(query) {
  const q = new URLSearchParams(query || '');
  const roots = (await api('/api/library/roots')).items || [];
  let root = q.get('root') || '';
  const path = q.get('path') || '';
  if (!root && roots.length) root = roots[0].path;
  if (!root) {
    view.innerHTML = '<p class="empty">还没有曲库目录，点右上角「目录」添加</p>';
    return;
  }
  const d = await api(`/api/folders?root=${encodeURIComponent(root)}&path=${encodeURIComponent(path)}`);
  const base = root.split('/').filter(Boolean).pop() || root;
  let acc = '';
  const segs = path ? path.split('/') : [];
  const crumbs = [`<a data-act="goDir" data-root="${esc(root)}" data-path="">${esc(base)}</a>`];
  segs.forEach(s => {
    acc = acc ? acc + '/' + s : s;
    crumbs.push(`<span>/</span><a data-act="goDir" data-root="${esc(root)}" data-path="${esc(acc)}">${esc(s)}</a>`);
  });
  const dirs = d.dirs || [];
  view.innerHTML = `
    <div class="page-head"><h1>文件夹</h1><span class="sub">${dirs.length} 个子目录 · ${(d.tracks || []).length} 首</span></div>
    <div class="crumbs">${crumbs.join('')}</div>
    ${dirs.length ? `<div class="dirlist">${dirs.map(x => `
      <div class="dir" data-act="goDir" data-root="${esc(root)}" data-path="${esc(x.path)}">
        <span class="ic">▸</span>
        <div><div class="nm">${esc(x.name)}</div><div class="ct">${x.trackCount} 首</div></div>
      </div>`).join('')}</div>` : ''}
    ${trackTable(d.tracks || [], 'folder')}`;
  view._tracks = d.tracks || [];
}

// musicdl 2.14.2 支持的全部音源（28 个）。前 8 个是常用中文源，默认展示；
// 其余收进「更多源」。带 cred 的需要账号/Cookie，没配置时搜不出东西。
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
let onlyPlayable = store.getItem('ty_only_playable') === '1';

// 「边听边存」开关：以服务端 settings.autosave_preview 为准，localStorage 只是离线镜像
let autoSavePreview = store.getItem('ty_autosave') === '1';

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
function humanErr(raw) {
  const s = String(raw == null ? '' : raw).trim();
  if (!s) return '未知错误';
  let m = s.match(/cool(?:ing)?[\s_-]*down?[^0-9]{0,12}(\d+)\s*s/i) || s.match(/冷却[^0-9]{0,8}(\d+)\s*s/);
  if (m) return `冷却中 ${m[1]}s`;
  if (/cool(?:ing)?[\s_-]*down|cooldown|冷却|too many requests|rate.?limit|\b429\b/i.test(s)) return '被限流，稍后自动恢复';
  m = s.match(/timeout after ([\d.]+)\s*s/i) || s.match(/超时[^0-9]{0,8}([\d.]+)\s*s/);
  if (m) return `超时 ${Math.round(parseFloat(m[1]))}s，稍后自动恢复`;
  if (/timeout|timed out|deadline exceeded|etimedout/i.test(s)) return '超时，稍后自动恢复';
  if (/connection (?:refused|reset|aborted)|proxyerror|max retries exceeded|getaddrinfo|name or service not known|network is unreachable/i.test(s)) return '网络连不上，稍后自动恢复';
  return s;
}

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
let probeMap = {};           // key -> {playable, reason, size} 可播性探测结果（10 分钟内有效）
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
function optSelectHTML(id, list, val) {
  return `<select id="${id}">${list.map(([v, n]) =>
    `<option value="${v}"${v === val ? ' selected' : ''}>${n}</option>`).join('')}</select>`;
}
// 搜索结果缓存要带上匹配方式，否则切了匹配方式还会命中旧结果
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
// 再配合下面全局的 Enter/Space → click，键盘才真的能用。
function a11yToggles(root) {
  if (!root) return;
  $$('.tabs', root).forEach(t => t.setAttribute('role', 'tablist'));
  $$('.tab', root).forEach(el => {
    el.setAttribute('role', 'tab');
    el.setAttribute('tabindex', '0');
    el.setAttribute('aria-selected', el.classList.contains('on') ? 'true' : 'false');
  });
  $$('.chip', root).forEach(el => {
    el.setAttribute('role', 'button');
    el.setAttribute('tabindex', '0');
    el.setAttribute('aria-pressed', el.classList.contains('on') ? 'true' : 'false');
  });
}

async function viewOnline(query) {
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
      <span class="tab ${tab === 'pl' ? 'on' : ''}" data-tab="pl">搜歌单</span>
      <span class="tab ${tab === 'dl' ? 'on' : ''}" data-tab="dl">下载记录</span>
    </div>
    ${tab === 'pl' ? `<div class="chips">${PL_SOURCES.map(([k, n]) =>
      `<span class="chip ${plSrc() === k ? 'on' : ''}" data-plsrc="${k}">${n}</span>`).join('')}</div>` : ''}
    ${tab === 'dl' ? '' : `<div class="online-bar">
      <input id="onlineQ" placeholder="${tab === 'pl' ? '搜索歌单，例如：周杰伦 精选' : '搜索全网歌曲，例如：稻香 周杰伦'}" value="${esc(kw)}">
      <select id="onlineLimit" title="每个源取多少条" style="width:auto;padding:6px 8px"><option value="20">20 条/源</option><option value="50" selected>50 条/源</option><option value="100">100 条/源</option></select>${tab === 'song' ? `
      <label class="lbl">匹配${optSelectHTML('optMatch', ONLINE_MATCH_OPTS, onlineOpt('match'))}</label>
      <label class="lbl">音质${optSelectHTML('optQuality', ONLINE_QUALITY_OPTS, onlineOpt('quality'))}</label>
      <label class="lbl">歌词${optSelectHTML('optLyric', ONLINE_LYRIC_OPTS, onlineOpt('lyric'))}</label>` : ''}<button class="btn primary" id="onlineSearch">搜索</button>
    </div>`}
    ${tab === 'song' ? `<div class="chips">${COMMON_SOURCES.map(([k, n, cred]) =>
      `<span class="chip ${picked.has(k) ? 'on' : ''}" data-src="${k}"${cred ? ' title="需要登录/凭据，未配置时无结果"' : ''}>${n}${cred ? '<i class="cred">凭据</i>' : ''}</span>`).join('')}
      <span class="chip more" id="moreSrc">${srcExpanded ? '收起源' : '更多源 ' + EXTRA_SOURCES.length}</span>
      <span class="chip only-playable ${onlyPlayable ? 'on' : ''}" id="onlyPlayable"
        title="隐藏探活判定为不可播的结果">只看可播</span></div>
      ${srcExpanded ? `<div class="chips chips-more">${EXTRA_SOURCES.map(([k, n, cred]) =>
        `<span class="chip ${picked.has(k) ? 'on' : ''}" data-src="${k}"${cred ? ' title="需要登录/凭据，未配置时无结果"' : ''}>${n}${cred ? '<i class="cred">凭据</i>' : ''}</span>`).join('')}</div>` : ''}` : ''}
    ${tab === 'song' ? `<div class="chips chips-qfmt">${QFMT.map(([v, n]) =>
      `<span class="chip qfmt ${preferFormatCache === v ? 'on' : ''}" data-qfmt="${v}"
        title="跨源兜底时优先要这种格式（同时写入下载音质偏好）">${n}</span>`).join('')}
      <span class="qfmt-note" id="qfmtNote">兜底格式：${qfmtName(preferFormatCache)}</span></div>` : ''}
    <div class="online-status" id="onlineStatus"></div>
    ${herr ? `<div class="errbox">${esc(herr)}（检查 SY_ONLINE_URL 与 sidecar 状态）</div>` : ''}
    <div id="onlineList"></div>
    <div class="only-note" id="onlyNote" hidden></div>
  `;
  a11yToggles(view);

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
  if (onlyChip) onlyChip.onclick = () => setOnlyPlayable(!onlyPlayable);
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

  // 有缓存就直接渲染，切页面回来不用再等一遍搜索
  const cacheKey = tab === 'song' ? songCacheKey(kw) : tab + '|' + kw + '|' + Array.from(picked).sort().join(',');
  if (tab === 'song' && kw && !forceSearch) {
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
      probeItems(items);
      return;
    }
  }

  if (!kw) {
    $('#onlineList').innerHTML = tab === 'pl'
      ? '<p class="empty">输入关键词搜歌单；点开歌单可整单试听/下载</p>'
      : '<p class="empty">输入关键词开始搜索；点 ▶ 可以先试听，满意再下载</p>';
    return;
  }
  if (tab === 'pl') {
    await searchPlaylists(kw);
  } else {
    await streamSearch(kw, picked);
  }
}

// 流式搜索：sidecar 每个源一返回就写一行，这里收到就渲染，
// 不用等 QQ/酷狗 那 25 秒超时。
// 搜索按钮的禁用状态必须在「任何」出口复位：早先只有 done 分支复位，
// 网络失败 / 非 2xx / 读流中断三条 return 路径会把 searching 和 disabled 永久留下，
// 表现为搜索按钮再也点不动（只能刷新页面）。所以外层统一兜 finally。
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
  const box = $('#onlineList');
  const status = $('#onlineStatus');
  const btn = $('#onlineSearch');
  const doneSrc = new Set();
  const errSrc = new Set();
  const pendingHint = () => {
    const left = Array.from(picked).filter(k => !doneSrc.has(k) && !errSrc.has(k)).map(srcLabel);
    return left.length ? ' · 仍在搜索：' + left.join('、') : '';
  };
  box.innerHTML = '<p class="empty">搜索中…</p>';
  status.textContent = '正在并行搜索 ' + Array.from(picked).length + ' 个源…';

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
    box.innerHTML = onlineTable(items, '');
    bindOnlineTable(box);
    applyProbeMarks();
    // 音质/大小：每来一个源重画一次，这里跟着补；命中缓存的直接填，不重复请求
    enrichMeta(box);
  };
  const paint = () => {
    if (paintTimer) return;
    paintTimer = requestAnimationFrame(paintNow);
  };

  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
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
        status.textContent = `已收到 ${items.length} 条 · ${srcLabel(msg.source)} ${(msg.items || []).length} 首（${msg.ms}ms）`;
        status.title = '';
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
        status.textContent = `已收到 ${items.length} 条 · ${srcLabel(msg.source)}${humanErr(msg.error)}`;
        status.title = errs.map(e => `${srcLabel(e.source)}: ${e.error}`).join('\n');
      } else if (msg.type === 'done') {
        const bad = errs.map(e => srcLabel(e.source) + humanErr(e.error));
        const mix = Object.entries(tally).map(([k, v]) => srcLabel(k) + ' ' + v).join(' / ');
        status.textContent = `共 ${items.length} 条` + (mix ? `（${mix}）` : '') + `，用时 ${((msg.ms || 0) / 1000).toFixed(1)}s` +
          (bad.length ? `；${bad.slice(0, 3).join('；')}${bad.length > 3 ? '…' : ''}` : '');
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
        <td class="idx">${it.ok ? '✓' : '✕'}</td>
        <td><div class="tt">
          <span>${esc(it.name || '(未命名)')}</span>
          <small>${esc(it.singer || '')}${it.ok ? '' : ' · ' + esc(it.error || '失败')}</small>
        </div></td>
        <td class="hide-m">${esc(it.album || '')}</td>
        <td class="hide-m"><span class="src">${esc(it.source || '')}</span></td>
        <td class="num">${it.bytes ? (it.bytes / 1048576).toFixed(1) + 'M' : '-'}</td>
        <td class="act">${it.trackId
          ? `<button class="icon-btn" data-dlplay="${esc(it.trackId)}" title="播放">▶</button>`
          : '<span style="color:var(--muted);font-size:12px">未入库</span>'}</td>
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
          onerror="if(!this.dataset.fb){this.dataset.fb=1;this.src=this.dataset.raw}else{this.style.display='none'}">` : '<div class="ph">♬</div>'}</div>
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
      <button class="btn ghost" id="plBack">← 返回</button>
      <h1>歌单</h1><span class="sub">加载中…</span>
    </div>`;
  if ($('#plBack')) $('#plBack').onclick = back;
  let d;
  try {
    d = await api('/api/online/playlist?id=' + encodeURIComponent(id) + '&source=' + encodeURIComponent(source));
  } catch (e) {
    view.innerHTML = `
      <div class="page-head">
        <button class="btn ghost" id="plBack">← 返回</button>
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
      <button class="btn ghost" id="plBack">← 返回</button>
      <h1>${esc(plName || '歌单')}</h1>
      <span class="sub">${tracks.length || d.count || 0} 首${totalSec ? ' · 总时长 ' + fmtDur(totalSec) : ''} · 来自 ${esc(srcLabel(source))}</span>
    </div>
    <div class="pl-head">
      <div class="pl-cover">${plCover ? `<img src="${esc(imgSrc(plCover))}" data-raw="${esc(plCover)}" alt=""
        onerror="if(!this.dataset.fb){this.dataset.fb=1;this.src=this.dataset.raw}else{this.style.display='none'}">` : '<span>♬</span>'}</div>
      <div class="pl-meta"><div class="sub" id="plImportState"></div></div>
      <span class="grow"></span>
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

  // 整单加入"我的歌单"：后台逐首下载→入库→建歌单，这里轮询进度
  $('#plImport').onclick = async () => {
    const btn = $('#plImport');
    if (!tracks.length) { toast('没有要导入的曲目'); return; }
    btn.disabled = true;
    btn.textContent = '提交中…';
    try {
      const payload = tracks.slice(0, 200).map(x => ({
        source: x.source, id: x.id, name: x.name, singer: x.singer, album: x.album,
      }));
      const job = await api('/api/online/playlist/import', {
        method: 'POST',
        body: { name: d.name || '在线歌单', tracks: payload },
      });
      const tick = async () => {
        const s = await api('/api/online/playlist/import/' + job.id);
        const el = $('#plImportState');
        if (el) el.textContent = s.running ? `导入中 ${s.done}/${s.total}（失败 ${s.failed}）` : '';
        if (s.running) { setTimeout(tick, 1500); return; }
        btn.disabled = false;
        btn.textContent = '加入我的歌单';
        if (s.playlistId) {
          toast('已加入我的歌单，可在左侧「歌单」里打开');
          loadSidePlaylists();
          pollScan();
        } else {
          toast('导入失败：' + (s.error || '没有可入库的曲目'));
        }
      };
      tick();
    } catch (e) {
      btn.disabled = false;
      btn.textContent = '加入我的歌单';
      toast(e.message);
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
    const r = probeMap[tr.dataset.key];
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
  onlyPlayable = !!on;
  try { store.setItem('ty_only_playable', onlyPlayable ? '1' : '0'); } catch (_) { }
  const chip = $('#onlyPlayable');
  if (chip) chip.classList.toggle('on', onlyPlayable);
  applyOnlyPlayable();
}

// 按 probeMap 隐藏不可播行，并在列表下方报出隐藏了几首。
// 只动 hidden 属性，不重排 DOM，序号保持稳定（隐藏行留空档）。
function applyOnlyPlayable() {
  const rows = document.querySelectorAll('#onlineList tr[data-key]');
  let hidden = 0;
  rows.forEach(tr => {
    const r = probeMap[tr.dataset.key];
    // 同 applyProbeMarks：unknown / soft 都不算不可播，否则「只看可播」会把整屏藏掉
    const bad = !!(r && r.playable === false && !r.unknown && !r.soft);
    const hide = onlyPlayable && bad;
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
    return k && probeMap[k] === undefined;
  }).slice(0, 40);
  if (!want.length) { applyProbeMarks(); return; }
  want.forEach(it => { probeMap[probeKey(it)] = { playable: null, pending: true }; });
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
    (d.items || []).forEach(r => { if (r && r.key) probeMap[r.key] = r; });
  } catch (e) {
    want.forEach(it => { delete probeMap[probeKey(it)]; });
  }
  applyProbeMarks();
}

// mode 为真值时表示"搜过但没结果"；opts.playlist 打开歌单模式：
// 行内用文字「试听」按钮（歌单条目没有 token，点下去 playPreview 会先 resolve），
// 序号从 opts.start 开始，便于分页接续。
// 在线结果也分页：多源 × 100 条很容易几百行，一次全渲染既卡又难翻。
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
          data-dur="${Number(it.duration) || 0}"`;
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
          onerror="if(!this.dataset.fb){this.dataset.fb=1;this.src=this.dataset.raw}else{this.style.display='none'}">` : '<span class="o-cover o-cover-ph">♪</span>'}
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
        <button class="icon-btn" data-act="oalt" ${attrs(it)} title="换源试听">⇄</button>
        <button class="btn ghost small" data-act="odl" ${attrs(it)}>下载</button>`
        : `<button class="icon-btn" data-act="oprev" ${attrs(it)} title="试听">▶</button>
        <button class="icon-btn" data-act="oalt" ${attrs(it)} title="换源试听">⇄</button>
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
const META_ROUNDS = 4;                 // 4 轮 × 12 条 = 48 条，整页都能补满

function humanBytes(n) {
  const v = Number(n) || 0;
  if (v <= 0) return '';
  if (v >= 1073741824) return (v / 1073741824).toFixed(2) + ' GB';
  return (v / 1048576).toFixed(1) + ' MB';
}

// data-col 是新加的定位属性；老结构（只有 data-quality/data-size）也能兜住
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
// 每行两个动作：▶ 就地试听（不关弹窗）、「用这首」= 关窗并播放/下载。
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

async function fetchAlternatives(it, limit = 12) {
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

  // 四轮递进：别的源 → 含原源（同源不同版本也算）→ 去掉括号后缀 → 普通搜索
  await alt(name, src);
  if (room() > 0) await alt(name, '');
  if (room() > 0 && bare && bare !== name) await alt(bare, '');
  if (room() > 0) await search((name + ' ' + singer).trim());
  if (room() > 0 && bare && bare !== name) await search((bare + ' ' + singer).trim());

  // 同名 → 歌名含主干 → 歌手命中 → 其余；同档保持接口给的顺序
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
  // 四轮兜底（含同源不同版本、去掉括号后缀）可能要多等一会儿，先说清楚在找
  toast(mode === 'download' ? '正在找可下载的版本…' : '正在找可播的版本…');
  let pool = [];
  try {
    pool = await fetchAlternatives(src, 12);
  } catch (e) {
    toast('找替代版本失败：' + e.message);
    return;
  }
  if (!pool.length) {
    // 兜底都跑空了：别只丢一句 toast 就完事，说清查过哪些路、还能怎么救
    await dialog({
      title: '没找到能换的版本',
      body: `<p class="hint" style="margin-top:0">「<b>${esc(src.name || '')}${
        src.singer ? ' - ' + esc(src.singer) : ''}</b>」在其它源、原源其它版本，以及去掉括号后缀（DJ版 / 0.8x 这类）重查之后都没有结果。</p>` +
        '<p class="hint">可以到「在线搜歌」用更短的关键词自己挑一版，比如只留歌名主干。</p>',
      okText: '知道了',
    });
    return;
  }
  const rows = pool.map((x, i) => {
    const bits = [
      x.singer ? esc(x.singer) : '',
      esc(srcLabel(x.source)),
      x.ext ? esc(fmtLabel(x.ext)) : '',
      x.size ? (x.size / 1048576).toFixed(1) + 'M' : '',
    ].filter(Boolean).join(' · ');
    // 兜底那一轮是拿「去掉括号后缀」的歌名搜的，命中的可能是别的改版：
    // 明确标出来，让用户自己听一耳朵判断，别把不同版本当成同一首
    const nmDiff = String(x.name || '').trim() !== String(src.name || '').trim();
    return `<div class="alt-row" data-alt="${i}">
      <button type="button" class="alt-play" data-alt-play="${i}" title="试听这一版">▶</button>
      <div class="alt-nm"><b>${esc(x.name)}</b>${nmDiff
        ? ' <span class="alt-diff" title="与原曲歌名不同，听一下再决定">歌名不同</span>' : ''}
        <small>${bits}</small></div>
      <button type="button" class="btn ghost small alt-pick" data-alt-pick="${i}">用这首</button>
    </div>`;
  }).join('');
  // 关弹窗：dialog 只暴露按钮，点「取消」等价于 close(null)，这里复用它
  const closeDlg = () => { const b = $('#dlgCancel'); if (b) b.click(); };
  await dialog({
    title: mode === 'download' ? '换个可下载的版本' : '这首歌放不出来，换个版本',
    body: `<p class="hint" style="margin-top:0">原曲：<b>${esc(src.name || '')}${
      src.singer ? ' - ' + esc(src.singer) : ''}</b><br>
      <span style="opacity:.75">点 ▶ 试听，听着对再点「用这首」</span></p>${rows}`,
    okText: '',
    onMount: (el) => {
      const plays = Array.from(el.querySelectorAll('[data-alt-play]'));
      const resetPlays = () => plays.forEach(b => {
        b.textContent = '▶';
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
          btn.textContent = 'Ⅱ';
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
    pollScan();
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
          if (autoSavePreview) toast('边听边存已开启，但这首没有可播版本，不会自动入库');
          desktopNotify('播放失败', '「' + (it.name || '这首') + '」没有可播版本');
          // 换源也没找到可播版本：列出其他源的近似版本让用户自己挑
          if (allowAlt) await openAltPicker(it, { mode: 'play' });
          else toast('这个版本也播不了，换一首吧');
          return false;
        }
        const srcChanged = item.source && it.source && item.source !== it.source;
        if (srcChanged || d.fallback) {
          toast(`已换到 ${srcLabel(item.source)} 播放：${item.name}`);
        } else if (item.name && it.name && item.name !== it.name) {
          toast(`实际播放：${item.name}（${srcLabel(item.source)}）`);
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
          + (autoSavePreview ? '（边听边存已开启，这首不会自动入库）' : '');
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
  audio.src = '/api/online/preview?' + q.toString();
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
      ? `<img src="${url}" alt="">`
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
  toast(`当前源只有 ${Math.round(dur)} 秒的试听片段，正在换源…`);
  playPreview(Object.assign({}, it, { token: '', direct: false, url: '' }), false, it.source)
    .then(ok => {
      // 点名跳过这个源重解析也没拿到可播版本：把其他源的版本列出来让用户挑
      if (ok === false) {
        toast('换源也没找到完整版本，手动挑一个试试');
        openAltPicker(it, { mode: 'play' });
      }
    })
    .catch(() => { });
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
  pollScan();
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
          ${data.parent ? `<a data-go="${esc(data.parent)}">↑ 上一级</a>` : ''}
          <span style="color:var(--muted)">${esc(data.path)}</span>
        </div>
        <div class="dirlist" style="grid-template-columns:repeat(auto-fill,minmax(180px,1fr))">
          ${(data.dirs || []).map(x => `<div class="dir" data-go="${esc(x.path)}">
            <span class="ic">▸</span><div class="nm">${esc(x.name)}</div></div>`).join('')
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

async function viewSettings() {
  const s = await api('/api/settings');
  // 局域网信息单独取：取不到不影响其它设置项渲染
  const net = await api('/api/net').catch(() => null);
  // 角色 / 监听地址 / 开机自启：各自独立降级，任一取不到都不影响其它卡片渲染
  const me = await api('/api/auth/me').catch(() => null);
  const isAdmin = !!(me && me.admin);
  if (me) S.admin = isAdmin;
  const listenState = await api('/api/net/listen').catch(() => null);
  const autoState = await api('/api/autostart').catch(() => null);
  // 已保存的地址和正在跑的不一致 = 有一份改动在等重启
  const listenPending = !!(listenState && listenState.saved && listenState.saved.addr
    && (listenState.saved.addr !== ((listenState.running && listenState.running.addr) || '')
      || (listenState.saved.tlsAddr || '') !== ((listenState.running && listenState.running.tlsAddr) || '')));
  const st = s.settings || {};
  // 边听边存：服务端有布尔值就以它为准，并回写本机镜像；拿不到时才退回 localStorage。
  const autoSave = (typeof st.autosave_preview === 'boolean')
    ? st.autosave_preview
    : store.getItem('ty_autosave') === '1';
  autoSavePreview = autoSave;
  try { store.setItem('ty_autosave', autoSave ? '1' : '0'); } catch (_) { }
  const srcs = onlineSources();
  const online = s.online || {};
  const onlineBadge = !online.configured
    ? '<span class="badge mid">未配置</span>'
    : (online.healthy ? `<span class="badge ok">在线 · ${esc(online.musicdl || '')}</span>`
                      : '<span class="badge bad">连接失败</span>');
  const vol = Math.round((parseFloat(store.getItem('ty_volume')) || 0.9) * 100);
  const mode = store.getItem('ty_mode') || 'loop';
  const ivOptions = [['0', '关闭'], ['15m', '每 15 分钟'], ['30m', '每 30 分钟'], ['1h', '每小时'], ['6h', '每 6 小时'], ['24h', '每天']];
  const statLine = `${s.stats.tracks} 首 · ${s.stats.albums} 专辑 · ${s.stats.artists} 艺术家`
    + (s.stats.hidden ? ` · 隐藏重复 ${s.stats.hidden} 首` : '');

  /* 删除弹窗的默认选中项：ask=每次询问（默认第一项）/ lib=只移出曲库 / file=连文件一起删 */
  const delMode = (st.deleteMode === 'lib' || st.deleteMode === 'file') ? st.deleteMode : 'ask';
  // 顺手把删除弹窗的默认值缓存刷新：用户刚保存完偏好，下一次删歌就该按新值选中
  deletePrefCache = { delPref: delMode, trashOn: !st.trashOff };

  /* 跨源兜底顺序：六个内置源，缺的补在末尾，认不出的丢掉（服务端也会再收敛一次） */
  const CROSS_LABEL = { kuwo: '酷我', migu: '咪咕', kugou: '酷狗', qianqian: '千千', netease: '网易云', qq: 'QQ' };
  const CROSS_DEFAULT = ['kuwo', 'migu', 'kugou', 'qianqian', 'netease', 'qq'];
  let crossOrder = (() => {
    const raw = Array.isArray(st.crossOrder) ? st.crossOrder : [];
    const out = [];
    raw.forEach(k => { if (CROSS_LABEL[k] && out.indexOf(k) < 0) out.push(k); });
    CROSS_DEFAULT.forEach(k => { if (out.indexOf(k) < 0) out.push(k); });
    return out;
  })();
  const crossChip = (k, i, n) => `<span class="co-chip" draggable="true" data-co="${esc(k)}" role="listitem"
      title="拖拽或用 ▲▼ 调整 ${esc(CROSS_LABEL[k])} 的位置">
      <span class="co-idx" aria-hidden="true">${i + 1}</span>
      <span class="co-name">${esc(CROSS_LABEL[k])}</span>
      <button class="co-mv" type="button" data-co-up="${esc(k)}"
        title="上移 ${esc(CROSS_LABEL[k])}" aria-label="上移 ${esc(CROSS_LABEL[k])}" ${i === 0 ? 'disabled' : ''}>▲</button>
      <button class="co-mv" type="button" data-co-down="${esc(k)}"
        title="下移 ${esc(CROSS_LABEL[k])}" aria-label="下移 ${esc(CROSS_LABEL[k])}" ${i === n - 1 ? 'disabled' : ''}>▼</button>
    </span>`;

  /* 7 组是固定的顶层结构。组切换只切 hidden，不重渲染：
     handler 只绑一次，切完永远有效；URL 用 replaceState 记住当前组，刷新能停在原处。 */
  const GROUPS = [['server', '服务器'], ['lib', '曲库'], ['quality', '音质'],
                  ['sources', '在线源'], ['play', '播放'],
                  ['ui', '界面'], ['connect', '连接'], ['account', '账户'], ['adv', '高级']];
  const cur = (() => {
    const m = String(location.hash || '').match(/^#\/settings(?:\/([a-z]+))?/);
    const g = (m && m[1]) || 'server';
    return GROUPS.some(([id]) => id === g) ? g : 'server';
  })();
  const paneAttr = (id) => (id === cur ? `data-setpane="${id}"` : `data-setpane="${id}" hidden`);

  // 概览里只放「最该给人看的那个地址」：优先局域网 HTTP（手机浏览器直接能开），
  // 没有再退到第一个地址，最后才用当前页面的 origin（file:// 或反代场景）。
  const accessUrl = (() => {
    const us = (net && net.urls) || [];
    const lan = us.find(u => u && /^http:\/\//.test(u.url) && u.ip !== '127.0.0.1');
    return (lan && lan.url) || (us[0] && us[0].url) || location.origin;
  })();

  /* ---- 洛雪自定义源：lx-music 格式的 JS 脚本，取链失败自动回落内置源 ---- */
  const LX_SRC_ORDER = ['kw', 'kg', 'tx', 'wy', 'mg', 'local'];
  const LX_SRC_LABEL = { kw: '酷我', kg: '酷狗', tx: 'QQ', wy: '网易云', mg: '咪咕', local: '本地' };
  const lxState = await api('/api/lx/scripts').catch(() => null);
  const lxLabel = (k) => LX_SRC_LABEL[k] || k;
  // 声明的源按固定顺序排，认不出来的追加在后面，别把用户脚本的源吞掉
  const lxSrcKeys = (sc) => {
    const keys = Object.keys((sc && sc.sources) || {});
    return LX_SRC_ORDER.filter(k => keys.indexOf(k) >= 0)
      .concat(keys.filter(k => LX_SRC_ORDER.indexOf(k) < 0));
  };
  const lxQualities = (sc, src) => {
    const decl = ((sc && sc.sources) || {})[src] || {};
    const qs = (decl.qualitys || []).filter(Boolean);
    return qs.length ? qs : ['128k', '320k'];
  };

  /* —— 同一源多脚本的取链顺序 ——
     rank 是「该源内的取链顺序」，1 最先尝试；0 = 没排过（新启用的脚本），一律排最后。
     同一 rank 保持接口返回的脚本顺序，别让列表每次刷新都跳。 */
  const LX_ORD_RANK = 9999;
  const lxOrdRank = (sc, src) => {
    const r = Number(((sc && sc.rank) || {})[src]) || 0;
    return r > 0 ? r : LX_ORD_RANK;
  };
  // list: /api/lx/scripts 的 scripts 数组；返回该源已启用脚本的有序列表
  const lxOrderOf = (list, src) => (list || [])
    .filter(sc => sc && sc.enabled && sc.enabled[src])
    .map((sc, i) => ({ id: sc.id, name: sc.name || '未命名脚本', rank: lxOrdRank(sc, src), i }))
    .sort((a, b) => (a.rank - b.rank) || (a.i - b.i))
    .map(x => ({ id: x.id, name: x.name, rank: x.rank === LX_ORD_RANK ? 0 : x.rank }));

  const LX_CIRC = '①②③④⑤⑥⑦⑧⑨⑩⑪⑫';

  // 一个音乐源一行「优先顺序」：序号 + 脚本名 + 上移/下移（触屏 ≥28×28，见 style.css）
  const lxOrderRow = (src, items) => {
    const no = i => LX_CIRC[i] || (i + 1) + '.';
    const lis = items.map((it, i) => `<li class="lx-order-item" data-lx-oid="${esc(it.id)}">
            <span class="lx-order-no" aria-hidden="true">${no(i)}</span>
            <span class="lx-order-name" title="${esc(it.name)}">${esc(it.name)}</span>
            <span class="lx-order-btns">
              <button type="button" class="lx-order-btn" data-lx-omove="-1" data-lx-osrc="${esc(src)}"
                data-lx-oid="${esc(it.id)}" title="上移" aria-label="上移 ${esc(it.name)}"${i === 0 ? ' disabled' : ''}>↑</button>
              <button type="button" class="lx-order-btn" data-lx-omove="1" data-lx-osrc="${esc(src)}"
                data-lx-oid="${esc(it.id)}" title="下移" aria-label="下移 ${esc(it.name)}"${i === items.length - 1 ? ' disabled' : ''}>↓</button>
            </span>
          </li>`).join('');
    return `<div class="lx-order" data-lx-order="${esc(src)}"
        data-lx-order-ids="${esc(JSON.stringify(items.map(x => x.id)))}">
        <div class="lx-order-head">${esc(lxLabel(src))} · 优先顺序</div>
        <ol class="lx-order-list">${lis}</ol>
        <p class="lx-order-hint">同一源启用多个脚本时，按这个顺序取链，前面的失败自动试下一个；新启用的排在最后。</p>
      </div>`;
  };

  // 只重画某一源的顺序块：整卡重渲染会把用户粘了一半的脚本正文清掉
  const lxPaintOrder = (src, order) => {
    const card = $('#lxCard');
    if (!card) return;
    // 不用拼选择器：源 key 里出现引号或反斜杠就会把选择器拼坏（转义一个还会漏另一个）
    const box = Array.from(card.querySelectorAll('.lx-order'))
      .find(el => el.dataset.lxOrder === src) || null;
    const items = (order || []).map(x => ({ id: x.id, name: x.name || '未命名脚本', rank: Number(x.rank) || 0 }));
    if (items.length < 2) { if (box) box.remove(); return; }
    const holder = document.createElement('div');
    holder.innerHTML = lxOrderRow(src, items);
    const fresh = holder.firstElementChild;
    if (!fresh) return;
    if (box) box.replaceWith(fresh); else {
      const wrap = card.querySelector('.lx-orders');
      if (wrap) wrap.appendChild(fresh); else card.appendChild(fresh);
    }
    lxBindOrder(fresh);
  };

  const lxBindOrder = (root) => {
    $$('[data-lx-omove]', root || document).forEach(btn => {
      btn.onclick = async () => {
        const box = btn.closest('.lx-order');
        if (!box) return;
        const src = btn.dataset.lxOsrc || box.dataset.lxOrder || '';
        let ids = [];
        try { ids = JSON.parse(box.dataset.lxOrderIds || '[]'); } catch (_) { ids = []; }
        const at = ids.indexOf(btn.dataset.lxOid);
        const to = at + (Number(btn.dataset.lxOmove) || 0);
        if (!src || at < 0 || to < 0 || to >= ids.length) return;
        ids.splice(at, 1);
        ids.splice(to, 0, btn.dataset.lxOid);
        btn.disabled = true;
        try {
          // 整体重排：接口要的是该源的完整顺序，不是「谁和谁换」
          const d = await api('/api/lx/order', { method: 'POST', body: { source: src, ids } });
          const order = (d && d.order) || ids.map((id, i) => ({ id, name: id, rank: i + 1 }));
          lxPaintOrder(src, order);
          toast('顺序已保存');
        } catch (e) {
          toast(e.message);
          btn.disabled = false;
        }
      };
    });
  };

  const lxRow = (sc) => {
    const id = esc(sc.id);
    const keys = lxSrcKeys(sc);
    const qmap = {};
    keys.forEach(k => { qmap[k] = lxQualities(sc, k); });
    const switches = keys.map(src => {
      const on = !!(sc.enabled && sc.enabled[src]);
      return `<span class="lx-src"><span class="lx-src-name">${esc(lxLabel(src))}</span>
        <button type="button" class="lx-sw${on ? ' on' : ''}" data-lx-enable="${id}" data-lx-source="${esc(src)}"
          aria-pressed="${on ? 'true' : 'false'}"><span class="lx-sw-dot" aria-hidden="true"></span><span class="lx-sw-txt">${on ? '已启用' : '未启用'}</span></button>
      </span>`;
    }).join('');
    const first = keys[0] || '';
    return `<div class="lx-row" data-lxrow="${id}">
      <div class="lx-main">
        <div class="lx-title"><b class="lx-name">${esc(sc.name || '未命名脚本')}</b>
          ${sc.version ? `<span class="lx-ver">v${esc(sc.version)}</span>` : ''}
          ${sc.author ? `<span class="lx-author">${esc(sc.author)}</span>` : ''}</div>
        <div class="lx-srcs">${switches || '<span class="lx-author">脚本没有声明音乐源</span>'}</div>
      </div>
      <div class="lx-ops">
        <button class="btn small lx-test-btn" type="button" data-lx-test="${id}" aria-expanded="false">测试</button>
        <button class="btn small lx-del" type="button" data-lx-del="${id}" data-lx-name="${esc(sc.name || '')}">删除</button>
      </div>
      <div class="lx-test" data-lx-panel="${id}" data-lx-qualities="${esc(JSON.stringify(qmap))}" hidden>
        <label>源<select data-lx-tsrc>${keys.map(s =>
          `<option value="${esc(s)}">${esc(lxLabel(s))}</option>`).join('')}</select></label>
        <label>歌名<input data-lx-tname placeholder="曲名" value=""></label>
        <label>歌手<input data-lx-tsinger placeholder="歌手" value=""></label>
        <label>音质<select data-lx-tq>${lxQualities(sc, first).map(q =>
          `<option value="${esc(q)}">${esc(q)}</option>`).join('')}</select></label>
        <button class="btn primary small" type="button" data-lx-trun>提交测试</button>
        <button class="btn ghost small" type="button" data-lx-tclose>收起</button>
      </div>
      <pre class="lx-out" data-lx-out="${id}" hidden></pre>
    </div>`;
  };

  const lxCardInner = (d) => {
    const host = (d && d.host) || {};
    const list = (d && d.scripts) || [];
    // 需要显示「优先顺序」的源：同一个源有 ≥2 个脚本启用（1 个或 0 个都不显示）
    const orders = LX_SRC_ORDER
      .filter(k => k !== 'local')
      .map(k => ({ src: k, items: lxOrderOf(list, k) }))
      .filter(o => o.items.length >= 2)
      .map(o => lxOrderRow(o.src, o.items))
      .join('');
    return `<div class="set-sec-title">洛雪自定义源</div>
      <p class="set-hint lx-intro">自定义源是洛雪音乐格式的 JS 脚本，用来补前面这些内置源取不到的歌。启用后在取链时优先走脚本，脚本失败会自动回落内置源。</p>
      <div class="lx-host">
        ${host.running ? '<span class="badge ok" id="lxHostBadge">运行中</span>' : '<span class="badge mid" id="lxHostBadge">未启动</span>'}
        <span class="lx-host-note">首次使用会自动拉起 Node 宿主</span>
      </div>
      ${list.length ? `<div class="lx-list">${list.map(lxRow).join('')}</div>`
        : '<div class="lx-empty">还没有自定义源。去洛雪音乐（lx-music）社区源仓库找 <code>xxx.js</code>，粘在下框导入即可。</div>'}
      ${orders ? `<div class="lx-orders">${orders}</div>` : ''}
      <div class="lx-import">
        <label class="lx-import-label" for="lxScript">导入脚本</label>
        <textarea id="lxScript" class="lx-ta" spellcheck="false"
          placeholder="把 lx-music 自定义源 .js 的全文粘到这里"></textarea>
        <p class="lx-err" id="lxErr" hidden></p>
        <div class="lx-import-bar">
          <label class="btn small lx-file">选择文件…
            <input type="file" id="lxFile" accept=".js,text/javascript" hidden></label>
          <input id="lxName" class="lx-name" placeholder="显示名（留空用脚本里的 @name）" aria-label="脚本显示名">
          <button class="btn primary small" type="button" id="lxImport">导入并校验</button>
        </div>
      </div>`;
  };

  // 重新拉列表：同一源可以同时启用多个脚本，rank 变了要整卡重画；
  // 但文本框/显示名里用户可能正粘着一半脚本，先留住再放回去。
  const lxRefresh = async () => {
    let d = null;
    try {
      d = await api('/api/lx/scripts');
    } catch (e) { toast(e.message); return; }
    const card = $('#lxCard');
    if (!card) return;
    const ta = $('#lxScript');
    const nm = $('#lxName');
    const keep = { script: ta ? ta.value : '', name: nm ? nm.value : '' };
    card.innerHTML = lxCardInner(d);
    const ta2 = $('#lxScript');
    const nm2 = $('#lxName');
    if (ta2 && keep.script) ta2.value = keep.script;
    if (nm2 && keep.name) nm2.value = keep.name;
    lxBind();
  };

  const lxBind = () => {
    // 开关：开/关都带文字，不只靠颜色；aria-pressed 同步
    $$('#lxCard [data-lx-enable]').forEach(btn => {
      btn.onclick = async () => {
        const was = btn.getAttribute('aria-pressed') === 'true';
        const src = btn.dataset.lxSource;
        btn.disabled = true;
        try {
          const d = await api('/api/lx/scripts/' + encodeURIComponent(btn.dataset.lxEnable) + '/enable',
            { method: 'POST', body: { source: src, enabled: !was } });
          toast((d && d.message) ? d.message : ((was ? '已停用 ' : '已启用 ') + lxLabel(src)));
          await lxRefresh();
        } catch (e) {
          toast(e.message);
          btn.disabled = false;
        }
      };
    });

    // 优先顺序：↑/↓ 只重画该源那一条，不动整卡
    lxBindOrder($('#lxCard') || document);

    // 测试：内联小表单，源切换时按该脚本声明的 qualitys 换音质选项
    $$('#lxCard [data-lx-test]').forEach(btn => {
      btn.onclick = () => {
        const row = btn.closest('.lx-row');
        const panel = row && row.querySelector('[data-lx-panel]');
        if (!panel) return;
        const show = panel.hidden;
        panel.hidden = !show;
        if (!show) {
          // 收起时把上一次的测试结果一起收起来，行高回到紧凑态
          const out = row.querySelector('[data-lx-out]');
          if (out) out.hidden = true;
        }
        btn.setAttribute('aria-expanded', show ? 'true' : 'false');
      };
    });
    $$('#lxCard [data-lx-panel]').forEach(panel => {
      const sel = panel.querySelector('[data-lx-tsrc]');
      const q = panel.querySelector('[data-lx-tq]');
      if (!sel || !q) return;
      sel.onchange = () => {
        let map = {};
        try { map = JSON.parse(panel.dataset.lxQualities || '{}'); } catch (_) { map = {}; }
        const list = (map[sel.value] && map[sel.value].length) ? map[sel.value] : ['128k', '320k'];
        q.innerHTML = list.map(v => `<option value="${esc(v)}">${esc(v)}</option>`).join('');
      };
    });
    $$('#lxCard [data-lx-tclose]').forEach(btn => {
      btn.onclick = () => {
        const row = btn.closest('.lx-row');
        const panel = row && row.querySelector('[data-lx-panel]');
        const test = row && row.querySelector('[data-lx-test]');
        if (panel) panel.hidden = true;
        const out = row && row.querySelector('[data-lx-out]');
        if (out) out.hidden = true;
        if (test) test.setAttribute('aria-expanded', 'false');
      };
    });
    $$('#lxCard [data-lx-trun]').forEach(btn => {
      btn.onclick = async () => {
        const row = btn.closest('.lx-row');
        if (!row) return;
        const panel = row.querySelector('[data-lx-panel]');
        const out = row.querySelector('[data-lx-out]');
        if (!panel || !out) return;
        const body = {
          source: panel.querySelector('[data-lx-tsrc]').value,
          action: 'musicUrl',
          quality: panel.querySelector('[data-lx-tq]').value,
          info: {
            name: panel.querySelector('[data-lx-tname]').value.trim(),
            singer: panel.querySelector('[data-lx-tsinger]').value.trim(),
          },
        };
        out.hidden = false;
        out.classList.remove('lx-err-out');
        out.textContent = '请求中…';
        btn.disabled = true;
        try {
          const d = await api('/api/lx/scripts/' + encodeURIComponent(row.dataset.lxrow) + '/test',
            { method: 'POST', body });
          out.textContent = JSON.stringify(d, null, 2);
          // 宿主失败也走 200，错误在 data.ok=false / data.error 里
          if (d && d.ok === false) {
            out.classList.add('lx-err-out');
            toast('测试失败：' + (d.error || '未知错误'));
          } else {
            toast('测试通过');
          }
        } catch (e) {
          out.classList.add('lx-err-out');
          out.textContent = e.message;
          toast('测试失败：' + e.message);
        }
        btn.disabled = false;
      };
    });

    // 删除：二次确认，删完重拉列表
    $$('#lxCard [data-lx-del]').forEach(btn => {
      btn.onclick = async () => {
        const name = btn.dataset.lxName || '这个脚本';
        if (!confirm(`删除自定义源「${name}」？删掉后要重新导入才能用。`)) return;
        btn.disabled = true;
        try {
          await api('/api/lx/scripts/' + encodeURIComponent(btn.dataset.lxDel), { method: 'DELETE' });
          toast('已删除');
          await lxRefresh();
        } catch (e) {
          toast(e.message);
          btn.disabled = false;
        }
      };
    });

    // 选文件：读成文本填进 textarea，不让用户手抄
    const file = $('#lxFile');
    if (file) file.onchange = () => {
      const f = file.files && file.files[0];
      if (!f) return;
      const r = new FileReader();
      r.onload = () => {
        const ta = $('#lxScript');
        if (ta) ta.value = String(r.result || '');
        const err = $('#lxErr');
        if (err) { err.hidden = true; err.textContent = ''; }
        toast('已读取 ' + f.name);
      };
      r.onerror = () => toast('文件读取失败');
      r.readAsText(f);
      file.value = ''; // 允许重复选同一个文件
    };

    // 导入：按钮进 loading，失败把后端 message 原样贴到 textarea 下面
    const imp = $('#lxImport');
    if (imp) imp.onclick = async () => {
      const ta = $('#lxScript');
      const err = $('#lxErr');
      const script = ((ta && ta.value) || '').trim();
      const showErr = (msg) => {
        if (!err) return;
        err.hidden = false;
        err.textContent = msg;
      };
      if (!script) { showErr('先把脚本全文粘进上面的文本框，或点「选择文件…」选一个 .js'); return; }
      if (err) { err.hidden = true; err.textContent = ''; }
      imp.disabled = true;
      imp.textContent = '校验中…';
      try {
        const d = await api('/api/lx/scripts', {
          method: 'POST',
          body: { name: ($('#lxName').value || '').trim(), script },
        });
        const n = Object.keys((d && d.sources) || {}).length;
        toast(`已导入 ${n} 个源`);
        await lxRefresh();
      } catch (e) {
        showErr(e.message);
        toast('导入失败');
        imp.disabled = false;
        imp.textContent = '导入并校验';
      }
    };
  };

  view.innerHTML = `
    <div class="page-head"><h1>设置</h1><span class="sub">听屿 v${esc(s.version)} · ${esc(s.user || '')}</span></div>
    <div class="set-shell">
      <nav class="sec-nav set-nav" id="secNav" aria-label="设置分组">
        ${GROUPS.map(([id, name]) => `<button type="button" class="set-nav-item${id === cur ? ' on' : ''}"
          data-setgroup="${id}" aria-current="${id === cur ? 'true' : 'false'}">${name}</button>`).join('')}
      </nav>

      <div class="settings" id="setPane">

        <!-- 1 服务器：只读概览 + 一键自检 -->
        <section class="set-group" id="sec-server" ${paneAttr('server')}>
          <h2 class="set-group-title">服务器</h2>
          <div class="set-card">
            <div class="set-sec-title">当前状态</div>
            <div class="row"><div class="k">版本</div><div class="v">v${esc(s.version)}</div></div>
            <div class="row"><div class="k">曲库</div><div class="v">${statLine}</div></div>
            <div class="row"><div class="k">在线搜歌</div><div class="v" id="setOnlineBadge">${onlineBadge}</div></div>
            <div class="row"><div class="k">ffmpeg</div><div class="v">${s.transcode
              ? '<span class="badge ok">可用</span>'
              : '<span class="badge mid">未安装</span> <span class="set-dim">APE / WMA / DSF 只能下载</span>'}</div></div>
            <div class="row"><div class="k">访问地址</div><div class="v"><code>${esc(accessUrl)}</code></div></div>
          </div>
          <div class="set-card">
            <div class="set-sec-title">一键自检</div>
            <div class="set-actions">
              <button class="btn small" type="button" id="setNetProbe">重新探测网络</button>
              <button class="btn small" type="button" id="setOnlineCheck">检查在线服务</button>
              <button class="btn ghost small" type="button" data-copy="${esc(accessUrl)}">复制访问地址</button>
              <span class="set-hint" id="setProbeState"></span>
            </div>
          </div>
        </section>

        <!-- 2 曲库 -->
        <section class="set-group" id="sec-lib" ${paneAttr('lib')}>
          <h2 class="set-group-title">曲库</h2>
          <div class="set-card">
            <div class="set-sec-title">目录</div>
            <div id="setRoots">
              ${(s.roots || []).map(r => `<div class="row">
                <div class="v">${esc(r.path)}${r.available ? '' : ' <span class="warn">（不可访问）</span>'}</div>
                <div class="k set-num">${r.trackCount} 首</div>
                <button class="set-del" type="button" data-setroot-del="${esc(r.path)}"
                  title="移除目录" aria-label="移除目录">×</button>
              </div>`).join('') || '<p class="empty">还没有目录</p>'}
            </div>
            <div class="set-add">
              <input id="setRootInput" placeholder="/music/经典" aria-label="服务器上的曲库目录路径">
              <button class="btn small" type="button" id="setRootBrowse">浏览…</button>
              <button class="btn small primary" type="button" id="setRootAdd">添加</button>
            </div>
            <p class="set-hint">支持多个目录；移除目录只清索引，不动磁盘文件。</p>
          </div>

          <div class="set-card">
            <div class="set-sec-title">扫描</div>
            <div class="set-actions">
              <button class="btn small primary" type="button" id="setScan">立即扫描</button>
              <button class="btn small" type="button" id="setCoverEnrich">补全封面与专辑</button>
              <button class="btn ghost small" type="button" id="setForceScan"
                title="忽略「文件没变化」判断，重新读取每首歌的标签（改了标签规则后用这个刷新）">重建元数据</button>
            </div>
            <div class="row"><div class="k">扫描进度</div><div class="v" id="setScanState">空闲</div></div>
            <div class="row"><div class="k">封面补全</div><div class="v" id="setCoverState">未运行</div></div>
            <p class="set-hint">没有内嵌封面的歌会去在线源找一张图，只写库里的封面，不动音频文件。</p>
          </div>

          <div class="set-card">
            <div class="set-sec-title">自动化</div>
            <div class="field"><span>自动扫描间隔</span>
              <select id="setInterval">
                ${ivOptions.map(([v, n]) => `<option value="${v}" ${(st.scanInterval || '0') === v ? 'selected' : ''}>${n}</option>`).join('')}
                ${ivOptions.some(([v]) => v === (st.scanInterval || '0')) ? '' :
                  `<option value="${esc(st.scanInterval)}" selected>自定义：${esc(st.scanInterval)}</option>`}
              </select>
            </div>
            <label class="set-toggle">
              <span class="set-toggle-txt">自动隐藏重复
                <small>同艺人 + 标题 + 时长视为重复，保留码率最高的一份</small></span>
              <input type="checkbox" id="setDedupe" ${st.dedupe ? 'checked' : ''}>
            </label>
          </div>

          <div class="set-save">
            <button class="btn primary small" type="button" id="setSaveLib">保存曲库设置</button>
            <span class="set-hint">改动扫描间隔 / 去重后点这里</span>
          </div>

          <div class="set-card">
            <div class="set-sec-title">删除与回收站</div>
            <div class="field"><span>删除文件后的默认行为</span>
              <select id="setDeleteMode" title="删除歌曲弹窗里默认选中的那一项">
                ${[['ask', '每次询问'], ['lib', '只从音乐库移除'], ['file', '移除并删除文件']].map(([v, n]) =>
                  `<option value="${v}" ${delMode === v ? 'selected' : ''}>${n}</option>`).join('')}
              </select>
            </div>
            <label class="set-toggle">
              <span class="set-toggle-txt">启用回收站
                <small>删除文件时不直接抹掉，先挪进回收站，过了保留天数才真正删</small></span>
              <input type="checkbox" id="setTrashOn" ${st.trashOff ? '' : 'checked'}>
            </label>
            <div class="field"><span>保留天数</span>
              <select id="setTrashDays" title="回收站里的文件保留多久后会被清掉">
                ${[7, 30, 90, 180].map(v =>
                  `<option value="${v}" ${Number(st.trashDays || 30) === v ? 'selected' : ''}>${v} 天</option>`).join('')}
              </select>
            </div>
            <div class="trash-box">
              <div class="trash-head">
                <span class="trash-title">回收站</span>
                <span class="trash-meta" id="trashMeta">载入中…</span>
              </div>
              <div class="trash-list" id="trashList" role="list" aria-live="polite">
                <div class="trash-empty">载入中…</div>
              </div>
              <div class="set-actions">
                <button class="btn ghost small" type="button" id="setTrashPurge"
                  title="把回收站里超过保留天数的条目永久删掉">清理过期条目</button>
                <button class="btn ghost small" type="button" id="setTrashReload"
                  title="重新读取回收站里的文件">刷新</button>
              </div>
            </div>
          </div>

          <div class="set-save">
            <button class="btn primary small" type="button" id="setSaveLibMode">保存删除偏好</button>
            <span class="set-hint">默认行为 / 回收站开关 / 保留天数改完点这里</span>
          </div>

          <div class="set-card">
            <div class="set-sec-title">入库与刮削</div>
            <div class="field"><span>文件名兜底规则</span>
              <select id="setFilenameRule" title="标签里没有歌手 / 标题时，用文件名怎么补">
                ${[['auto', '自动推断'], ['split', '按「歌手 - 歌名」拆'], ['title', '整个文件名当标题']].map(([v, n]) =>
                  `<option value="${v}" ${(st.filenameRule || 'auto') === v ? 'selected' : ''}>${n}</option>`).join('')}
              </select>
            </div>
            <p class="set-hint">示例：<code>02 - 周传雄 - 冬天的秘密.flac</code> 在「自动推断」下拆成 周传雄 / 冬天的秘密。</p>
            <label class="set-toggle">
              <span class="set-toggle-txt">关闭自动补封面
                <small>勾上 = 关闭。扫描时不再去在线源找封面，已有封面不动</small></span>
              <input type="checkbox" id="setCoverOff" ${st.coverEnrichOff ? 'checked' : ''}>
            </label>
            <label class="set-toggle">
              <span class="set-toggle-txt">关闭自动补歌词
                <small>勾上 = 关闭。不再自动匹配歌词，已经下载的歌词保留</small></span>
              <input type="checkbox" id="setLyricOff" ${st.lyricEnrichOff ? 'checked' : ''}>
            </label>
          </div>

          <div class="set-save">
            <button class="btn primary small" type="button" id="setSaveEnrich">保存入库设置</button>
            <span class="set-hint">文件名规则与补全开关改完点这里，下次扫描生效</span>
          </div>
        </section>

        <!-- 3 音质 -->
        <section class="set-group" id="sec-quality" ${paneAttr('quality')}>
          <h2 class="set-group-title">音质</h2>

          <div class="set-card">
            <div class="set-sec-title">音质与转码</div>
            <div class="field-row">
              <div class="field"><span>转码码率</span>
                <select id="setBitrate">
                  ${['96k', '128k', '192k', '256k', '320k'].map(v =>
                    `<option value="${v}" ${(st.transcodeBitrate || '192k') === v ? 'selected' : ''}>${v}</option>`).join('')}
                </select>
              </div>
              <div class="field"><span>转码格式</span>
                <select id="setFormat">
                  <option value="mp3" ${(st.transcodeFormat || 'mp3') === 'mp3' ? 'selected' : ''}>MP3（兼容性最好）</option>
                  <option value="aac" ${st.transcodeFormat === 'aac' ? 'selected' : ''}>AAC</option>
                </select>
              </div>
              <div class="field"><span>下载音质偏好</span>
                <select id="setPreferFormat">
                  ${[['flac', '无损 FLAC 优先'], ['mp3-320', 'MP3 高码率'], ['mp3-128', 'MP3 省流量'], ['any', '不限']].map(([v, n]) =>
                    `<option value="${v}" ${(st.preferFormat || 'flac') === v ? 'selected' : ''}>${n}</option>`).join('')}
                </select>
              </div>
            </div>
            <p class="set-hint">浏览器放不了的格式（APE / WMA / DSF）会按这里的设置转码；${s.transcode ? 'ffmpeg 已就绪' : '当前未检测到 ffmpeg，这类文件只能下载'}。</p>
          </div>

          <div class="set-save">
            <button class="btn primary small" type="button" id="setSaveQuality">保存音质</button>
            <span class="set-hint">改完点这里，下次播放生效</span>
          </div>
        </section>

        <!-- 4 在线源 -->
        <section class="set-group" id="sec-sources" ${paneAttr('sources')}>
          <h2 class="set-group-title">在线源</h2>

          <div class="set-card">
            <div class="set-sec-title">搜索源</div>
            <div class="chips">${ONLINE_SOURCES.slice(0, 6).map(([k, n]) =>
              `<span class="chip ${srcs.has(k) ? 'on' : ''}" data-setsrc="${k}">${n}</span>`).join('')}</div>
            <p class="set-hint">勾选参与搜索的源（酷狗 / QQ 不稳定，建议网易云 + 酷我 + 咪咕）。</p>
            <details class="set-more">
              <summary>更多音源<span class="set-dim">${ONLINE_SOURCES.length - 6} 个冷门源</span></summary>
              <div class="chips">${ONLINE_SOURCES.slice(6).map(([k, n]) =>
                `<span class="chip ${srcs.has(k) ? 'on' : ''}" data-setsrc="${k}">${n}</span>`).join('')}</div>
              <p class="set-hint">这些源命中率不高，勾了也不会拖慢搜索：Go 直连源并行查，慢的自动跳过。</p>
            </details>
            <div class="field"><span>优先源</span>
              <select id="setPreferSource">
                ${[['netease', '网易云'], ['kuwo', '酷我'], ['migu', '咪咕'], ['qq', 'QQ音乐'], ['kugou', '酷狗']].map(([v, n]) =>
                  `<option value="${v}" ${(st.preferSource || 'netease') === v ? 'selected' : ''}>${n}</option>`).join('')}
              </select>
            </div>
            <label class="set-toggle">
              <span class="set-toggle-txt">默认只看可播
                <small>在线搜歌结果里隐藏探活为不可播的行</small></span>
              <input type="checkbox" id="setOnlyPlayable" ${onlyPlayable ? 'checked' : ''}>
            </label>
            <label class="set-toggle">
              <span class="set-toggle-txt">边听边存 · 试听时自动下载入库
                <small>开着时，试听解析出直链就在后台把这首存进曲库，不打断播放；同一首 10 分钟内只存一次</small></span>
              <input type="checkbox" id="setAutosave" ${autoSave ? 'checked' : ''}>
            </label>

            <details class="set-more">
              <summary>洛雪自定义源<span class="set-dim">脚本管理，一般不用动</span></summary>
              <div class="lx-card" id="lxCard">${lxCardInner(lxState)}</div>
            </details>

            <details class="set-more">
              <summary>跨源兜底与取链<span class="set-dim">默认按内置顺序，一般不用动</span></summary>
              <label class="set-toggle">
                <span class="set-toggle-txt">跨源兜底
                  <small>本源拿不到直链时，按下面的顺序去别的源找同名可播版本；找不到就用试听片段</small></span>
                <input type="checkbox" id="setCrossOff" ${st.crossOff ? '' : 'checked'}>
              </label>
              <div class="co-head">
                <span class="co-label">兜底顺序<span class="set-dim">越靠前越先尝试</span></span>
                <button class="btn ghost small" type="button" id="setCrossReset"
                  title="恢复成内置默认顺序：酷我 · 咪咕 · 酷狗 · 千千 · 网易云 · QQ">恢复默认顺序</button>
              </div>
              <div class="co-list" id="setCrossOrder" role="list" aria-label="跨源兜底顺序，可点箭头上下移动，桌面端也可拖拽">
                ${crossOrder.map((k, i) => crossChip(k, i, crossOrder.length)).join('')}
              </div>
              <p class="set-hint">改完顺序点本页底部的「保存在线源」；手机上拖拽不触发，用每张卡上的 ▲▼。</p>
              <div class="field"><span>单源超时</span>
                <select id="setSrcTimeout" title="单个源最长等多久，超时就换下一个源">
                  ${[3, 5, 8, 12, 15, 20].map(v =>
                    `<option value="${v}" ${Number(st.sourceTimeout || 8) === v ? 'selected' : ''}>${v} 秒</option>`).join('')}
                </select>
              </div>
              <div class="field"><span>单源条数</span>
                <select id="setSrcLimit" title="每个源一次最多取多少条搜索结果">
                  ${[20, 30, 50, 80, 100].map(v =>
                    `<option value="${v}" ${Number(st.sourceLimit || 50) === v ? 'selected' : ''}>${v} 条</option>`).join('')}
                </select>
              </div>
              <div class="field"><span>试听音质上限</span>
                <select id="setPreviewQuality" title="在线试听解析直链时请求的最高音质">
                  ${[['auto', '自动（跟随源）'], ['320k', '最高 320k'], ['128k', '最高 128k']].map(([v, n]) =>
                    `<option value="${v}" ${(st.previewQuality || 'auto') === v ? 'selected' : ''}>${n}</option>`).join('')}
                </select>
              </div>
              <div class="field"><span>歌词源优先</span>
                <select id="setLyricPrefer" title="在线歌词先去哪个源找">
                  ${[['auto', '自动'], ['netease', '网易云'], ['qq', 'QQ音乐'], ['kugou', '酷狗'], ['kuwo', '酷我'], ['migu', '咪咕']].map(([v, n]) =>
                    `<option value="${v}" ${(st.lyricPrefer || 'auto') === v ? 'selected' : ''}>${n}</option>`).join('')}
                </select>
              </div>
            </details>
          </div>

          <div class="set-save">
            <button class="btn primary small" type="button" id="setSaveSources">保存在线源</button>
            <span class="set-hint">勾选、兜底顺序、超时与歌词源改完点这里</span>
          </div>
        </section>

        <!-- 5 播放 -->
        <section class="set-group" id="sec-play" ${paneAttr('play')}>
          <h2 class="set-group-title">播放</h2>

          <div class="set-card">
            <div class="set-sec-title">播放器
              <span class="badge mid set-inline-badge">只存在这台设备</span></div>
            <div class="field"><span>默认音量</span>
              <input type="range" id="setVol" min="0" max="100" value="${vol}">
            </div>
            <div class="field"><span>播放模式</span>
              <select id="setMode">
                <option value="loop" ${mode === 'loop' ? 'selected' : ''}>列表循环</option>
                <option value="single" ${mode === 'single' ? 'selected' : ''}>单曲循环</option>
                <option value="shuffle" ${mode === 'shuffle' ? 'selected' : ''}>随机播放</option>
              </select>
            </div>
            <div class="field"><span>播放速度</span>
              <select id="setRate">
                ${['0.75', '1', '1.25', '1.5', '2'].map(v =>
                  `<option value="${v}" ${String(playRate()) === v ? 'selected' : ''}>${v === '1' ? '1.0' : v}×</option>`).join('')}
              </select>
            </div>
            <div class="field"><span>睡眠定时</span>
              <select id="setSleep">
                ${[['0', '关闭'], ['15', '15 分钟'], ['30', '30 分钟'], ['45', '45 分钟'], ['60', '60 分钟'], ['90', '90 分钟'], ['track', '播完当前这首']].map(([v, n]) =>
                  `<option value="${v}" ${sleepMode() === v ? 'selected' : ''}>${n}</option>`).join('')}
              </select>
            </div>
            <div class="row"><div class="k">剩余时间</div><div class="v" id="setSleepRemain">${esc(sleepRemainText())}</div></div>

            <details class="set-more">
              <summary>更多播放设置<span class="set-dim">试听阈值 / 通知 / 每页条数 / 歌词字号</span></summary>
              <div class="field"><span>试听片段阈值</span>
                <select id="setShortClip">
                  ${[30, 45, 60, 90].map(v =>
                    `<option value="${v}" ${shortClipLimit() === v ? 'selected' : ''}>${v} 秒</option>`).join('')}
                </select>
              </div>
              <label class="set-toggle">
                <span class="set-toggle-txt">跳过试听片段
                  <small>短于阈值的版本视为试听片段，自动换源；关掉后不再换源，直接播</small></span>
                <input type="checkbox" id="setShortClipOff" ${shortClipOff() ? '' : 'checked'}>
              </label>
              <label class="set-toggle">
                <span class="set-toggle-txt">桌面通知
                  <small>曲库扫描完成、在线下载完成、播放失败时弹系统通知；需要浏览器授权</small></span>
                <input type="checkbox" id="setNotify" ${notifyOn() ? 'checked' : ''}>
              </label>
              <div class="field"><span>列表每页条数</span>
                <select id="setPageSize">
                  ${[20, 30, 50, 100].map(v =>
                    `<option value="${v}" ${pageSize() === v ? 'selected' : ''}>${v} 条</option>`).join('')}
                </select>
              </div>
              <div class="field"><span>歌词字号 <em id="setLyFontVal">${lyFont()}px</em></span>
                <input type="range" id="setLyFont" min="14" max="28" value="${lyFont()}">
              </div>
              <p class="set-hint">睡眠定时到点自动暂停；选「播完当前这首」时播放条会提示，播完就停。</p>
            </details>
          </div>

          <p class="set-hint">这张卡即时生效：音量、播放模式、字号改完立刻起作用，不用保存。</p>
        </section>

        <!-- 4 界面 -->
        <section class="set-group" id="sec-ui" ${paneAttr('ui')}>
          <h2 class="set-group-title">界面</h2>

          <div class="set-card">
            <div class="set-sec-title">外观</div>
            <div class="field"><span>主题</span>
              <div class="seg" id="setThemeSeg" role="group" aria-label="主题">
                ${[['auto', '跟随系统'], ['light', '浅色'], ['dark', '深色']].map(([v, n]) => `
                  <button class="seg-btn" type="button" data-seg="${v}" aria-pressed="false"
                    title="切换到${n}外观"><span class="seg-mark" aria-hidden="true"></span>${n}</button>`).join('')}
              </div>
            </div>
            <div class="field field-col"><span>强调色</span>
              <div class="acc-dots" id="setAccentDots" role="group" aria-label="强调色">
                ${Object.keys(ACCENT_PRESETS).map(k => `
                  <button class="acc-dot" type="button" data-accent-key="${k}"
                    aria-pressed="false" title="强调色：${ACCENT_PRESETS[k].name}"
                    style="--dot:${ACCENT_PRESETS[k].light}"><span class="acc-dot-name">${ACCENT_PRESETS[k].name}</span></button>`).join('')}
              </div>
            </div>
            <div class="field"><span>列表密度</span>
              <div class="seg" id="setDensitySeg" role="group" aria-label="列表密度">
                ${[['compact', '紧凑'], ['normal', '标准'], ['cozy', '宽松']].map(([v, n]) => `
                  <button class="seg-btn" type="button" data-density-seg="${v}" aria-pressed="false"
                    title="列表密度：${n}"><span class="seg-mark" aria-hidden="true"></span>${n}</button>`).join('')}
              </div>
            </div>
            <div class="field"><span>动效强度</span>
              <div class="seg" id="setMotionSeg" role="group" aria-label="动效强度">
                ${[['normal', '正常'], ['reduced', '减弱']].map(([v, n]) => `
                  <button class="seg-btn" type="button" data-motion-seg="${v}" aria-pressed="false"
                    title="动效强度：${n}"><span class="seg-mark" aria-hidden="true"></span>${n}</button>`).join('')}
              </div>
            </div>
            <p class="set-hint">这三项只写在这台设备的浏览器里，换设备不跟随；选「跟随系统」时与手机的深色模式同步。</p>
          </div>

          <div class="set-card">
            <div class="set-sec-title">首页卡片</div>
            <p class="set-hint">勾选控制显示，▲▼ 调顺序，首页按这里的顺序铺卡片。</p>
            <div class="hc-list" id="homeCardList" role="list" aria-label="首页卡片顺序与显隐"></div>
            <div class="set-actions">
              <button class="btn ghost small" type="button" id="homeCardsReset"
                title="恢复四张卡片全部显示、按默认顺序排列">恢复默认</button>
            </div>
          </div>
        </section>

        <!-- 5 连接 -->
        <section class="set-group" id="sec-connect" ${paneAttr('connect')}>
          <h2 class="set-group-title">连接</h2>
          <div class="set-card">
            <div class="set-sec-title">局域网地址</div>
            ${net && net.urls && net.urls.length ? `<div class="url-list">${net.urls.map(u => `
              <div class="url-row">
                <span class="u-label">${esc(u.label)}</span>
                <code class="u-val">${esc(u.url)}</code>
                <button class="btn ghost small" type="button" data-copy="${esc(u.url)}">复制</button>
              </div>`).join('')}</div>`
              : `<div class="errbox">没有探测到局域网地址，确认这台机器已连上路由器。</div>`}
            <div class="set-actions">
              <button class="btn ghost small" type="button" id="netRefresh">重新探测</button>
            </div>
            <p class="set-hint">手机 / 电视 / 其他电脑连同一个 Wi-Fi 就能访问。手机连不上时先看 Windows 防火墙是否放行 ${esc(net ? net.httpPort : '52100')} / ${esc(net ? net.tlsPort : '52101')} 入站。</p>
          </div>

          <div class="set-card">
            <div class="set-sec-title">自签证书</div>
            <div class="row"><div class="k">到期时间</div><div class="v">${net && net.cert && net.cert.exists
              ? esc(net.cert.notAfter || '未知')
              : '<span class="warn">未生成</span>'}</div></div>
            <div class="row"><div class="k">证书覆盖</div><div class="v">${net && net.cert && net.cert.san && net.cert.san.length
              ? esc(net.cert.san.join(' · '))
              : '—'}</div></div>
            <div class="row"><div class="k">监听范围</div><div class="v">${
              (net && (net.httpAddr || '').indexOf('0.0.0.0') >= 0) || /^:\d+$/.test((net && net.httpAddr) || '')
                ? '所有网卡 · 局域网可访问'
                : '仅本机（改 SY_ADDR=:52100 可开放局域网）'
            }<br><span class="set-dim">HTTP ${esc(net ? net.httpAddr : ':52100')} · HTTPS ${esc(net ? net.tlsAddr : ':52101')}</span></div></div>
            ${net && net.cert && net.cert.missingIPs && net.cert.missingIPs.length
              ? `<div class="errbox">证书里缺少这些 IP：${net.cert.missingIPs.map(esc).join('、')}。手机用 HTTPS 会报证书错误，点「重签证书」再重启。</div>` : ''}
            <div class="set-actions">
              <button class="btn primary small" type="button" id="netRecert">重签证书（含所有局域网 IP）</button>
              <button class="btn ghost small" type="button" id="netCertDL">下载证书</button>
            </div>
            <p class="set-hint">重签后要重启 tingyu 才生效。证书装到手机后，到「设置 → 通用 → 关于 → 证书信任设置」里启用完全信任。</p>
          </div>

          <div class="set-card">
            <div class="set-sec-title">监听地址与开机自启</div>
            <div class="row"><div class="k">正在运行</div><div class="v">${listenState
              ? `<code>HTTP ${esc((listenState.running && listenState.running.addr) || '—')}</code> · <code>HTTPS ${esc((listenState.running && listenState.running.tlsAddr) || '—')}</code>`
              : '<span class="warn">读取失败</span>'}</div></div>
            <div class="row"><div class="k">已保存</div><div class="v">${listenState
              ? ((listenState.saved && listenState.saved.addr)
                  ? `<code>HTTP ${esc(listenState.saved.addr)}</code>${listenState.saved.tlsAddr ? ` · <code>HTTPS ${esc(listenState.saved.tlsAddr)}</code>` : ''}`
                  : '<span class="set-dim">跟随启动参数</span>')
              : '—'}</div></div>
            <div class="field"><span>HTTP 监听</span>
              <input id="setAddr" placeholder=":52100" aria-label="HTTP 监听地址"
                value="${esc((listenState && listenState.saved && listenState.saved.addr) || (listenState && listenState.running && listenState.running.addr) || '')}">
            </div>
            <div class="field"><span>HTTPS 监听（可空）</span>
              <input id="setTlsAddr" placeholder=":52101" aria-label="HTTPS 监听地址"
                value="${esc((listenState && listenState.saved && listenState.saved.tlsAddr) || (listenState && listenState.running && listenState.running.tlsAddr) || '')}">
            </div>
            <div class="set-actions">
              <button class="btn primary small" type="button" id="setAddrSave">保存</button>
              <span class="set-hint">形如 <code>:52100</code>；两个都留空 = 跟随启动参数。</span>
            </div>
            <div class="set-restart" id="setRestartBox" ${listenPending ? '' : 'hidden'}>
              <span>已保存，重启后生效</span>
              <button class="btn small" type="button" id="setRestart">立即重启</button>
            </div>
            <label class="set-toggle">
              <span class="set-toggle-txt">开机自启
                <small>${autoState && autoState.supported ? '登录系统后在后台自动启动 tingyu' : '当前系统不支持开机自启'}</small></span>
              <input type="checkbox" id="setAutoStart"
                ${autoState && autoState.enabled ? 'checked' : ''} ${autoState && autoState.supported ? '' : 'disabled'}>
            </label>
            <p class="set-hint" id="setAutoHint">${!autoState
              ? '开机自启状态读取失败'
              : (autoState.supported
                  ? (autoState.command ? `当前自启命令：${esc(autoState.command)}` : '当前未设置开机自启')
                  : '当前系统不支持')}</p>
          </div>
        </section>

        <!-- 5 账户 -->
        <section class="set-group" id="sec-account" ${paneAttr('account')}>
          <h2 class="set-group-title">账户</h2>
          <div class="set-card">
            <div class="set-sec-title">登录凭据</div>
            <p class="set-hint">当前登录：<b>${esc(s.user || '')}</b>。改用户名 / 密码会同步影响 Subsonic 客户端。</p>
            <div class="field"><span>用户名</span>
              <div class="set-inline">
                <input id="setUser" value="${esc(s.user || '')}" aria-label="用户名">
                <button class="btn small" type="button" id="setUserSave">改名</button>
              </div>
            </div>
            <div class="field"><span>原密码</span><input id="pwOld" type="text" autocomplete="off"></div>
            <div class="field"><span>新密码（至少 4 位）</span><input id="pwNew" type="text" autocomplete="off"></div>
            <div class="field"><span>确认新密码</span><input id="pwNew2" type="text" autocomplete="off"></div>
            <div class="set-actions">
              <button class="btn primary small" type="button" id="pwSave">保存密码</button>
            </div>
          </div>
          <div class="set-card set-danger">
            <div class="set-sec-title">危险操作</div>
            <div class="row"><div class="v">退出所有设备
              <span class="set-dim">所有已登录的浏览器与 App 都要重新登录，包括当前这台。</span></div>
              <button class="btn small" type="button" id="logoutAll">退出所有设备</button></div>
          </div>

          ${isAdmin ? `<div class="set-card">
            <div class="set-sec-title">用户管理</div>
            <div class="um-list" id="userList" role="list" aria-live="polite">
              <div class="trash-empty">载入中…</div>
            </div>
            <div class="um-add">
              <input id="umName" placeholder="新用户名" aria-label="新用户名" autocomplete="off">
              <input id="umPw" type="password" placeholder="密码（至少 6 位）" aria-label="新用户密码" autocomplete="new-password">
              <label class="um-chk"><input type="checkbox" id="umAdmin"> 管理员</label>
              <button class="btn small primary" type="button" id="umAdd">添加用户</button>
            </div>
            <p class="set-hint">只有管理员能看到这张卡。删除自己或最后一位管理员会被服务端拒绝。</p>
          </div>` : ''}
        </section>

        <!-- 6 高级 -->
        <section class="set-group" id="sec-adv" ${paneAttr('adv')}>
          <h2 class="set-group-title">高级</h2>
          <div class="set-card">
            <div class="set-sec-title">系统信息</div>
            <div class="row"><div class="k">版本</div><div class="v">v${esc(s.version)}</div></div>
            <div class="row"><div class="k">数据目录</div><div class="v"><code>${esc(s.dataDir || '')}</code></div></div>
            <div class="row"><div class="k">Subsonic</div><div class="v"><code>${esc(accessUrl)}</code>（用同一账号密码）</div></div>
            <div class="row"><div class="k">接口</div><div class="v">REST <code>/api/*</code> · Subsonic <code>/rest/*</code></div></div>
          </div>

          <div class="set-card">
            <div class="set-sec-title">日志与诊断</div>
            <p class="set-hint">把版本、平台、地址、在线状态和曲库统计拼成一段文本，复制后直接发给维护者。</p>
            <div class="set-actions">
              <button class="btn ghost small" type="button" id="setDiagCopy">复制诊断信息</button>
            </div>
          </div>

          <div class="set-card set-danger">
            <div class="set-sec-title">下载记录</div>
            <div class="row"><div class="v">查看在线下载历史
              <span class="set-dim">只读列表，不影响已经下载好的文件。</span></div>
              <button class="btn ghost small" type="button" id="goDownloads">查看</button></div>
            <div class="row"><div class="v">清空下载记录
              <span class="set-dim">只删记录，不删已下载到曲库里的文件。</span></div>
              <button class="btn small" type="button" id="clearDownloads">清空</button></div>
          </div>

          <div class="set-card">
            <div class="set-sec-title">备份与恢复</div>
            <div class="row"><div class="k">备份目录</div>
              <div class="v"><code id="bkDir">读取中…</code></div></div>
            <div class="bk-head">
              <span class="trash-title">最近备份</span>
              <span class="trash-meta" id="bkMeta"></span>
            </div>
            <div class="bk-list" id="bkList" role="list" aria-live="polite">
              <div class="trash-empty">载入中…</div>
            </div>
            <div class="set-actions">
              <button class="btn primary small" type="button" id="bkNow"
                title="立即把配置与曲库数据打成一个备份包">立即备份</button>
              <button class="btn ghost small" type="button" id="bkReload"
                title="重新读取备份目录里的文件">刷新</button>
            </div>
            <p class="set-hint">恢复会用备份包覆盖当前配置，恢复前请确认。</p>
          </div>

          <div class="set-card">
            <div class="set-sec-title">缓存</div>
            <div class="row"><div class="k">封面缓存</div>
              <div class="v"><span id="cacheCover">读取中…</span></div></div>
            <div class="row"><div class="k">试听分片</div>
              <div class="v"><code id="cacheTee">—</code></div></div>
            <div class="row"><div class="k">磁盘剩余</div>
              <div class="v" id="cacheDisk">—</div></div>
            <div class="set-actions">
              <button class="btn ghost small" type="button" id="cachePrune"
                title="删掉 30 分钟未使用之外的封面缓存，最多保留 512MB">清理封面缓存</button>
              <button class="btn ghost small" type="button" id="cacheTeeClean"
                title="删掉 60 分钟前的试听分片">清理试听分片</button>
            </div>
            <p class="set-hint" id="cacheHint">缓存只影响加载速度，清理掉不会丢歌，需要时会重新抓。</p>
          </div>

          <div class="set-card">
            <div class="set-sec-title">分享链接</div>
            <div class="sh-list" id="shareList" role="list" aria-live="polite">
              <div class="trash-empty">载入中…</div>
            </div>
            <div class="set-actions">
              <button class="btn ghost small" type="button" id="shareReload"
                title="重新读取已经创建的所有分享链接">刷新</button>
            </div>
            <p class="set-hint">分享出去的是公开页 <code>/s/&lt;token&gt;</code>，拿到链接的人不用登录就能听。删掉链接即刻失效。</p>
          </div>
        </section>

      </div>
    </div>`;

  /* ---- 分组导航：只切显隐，URL 记住当前组，右侧面板回到顶部 ---- */
  const navBtns = $$('#secNav [data-setgroup]');
  const panes = $$('#setPane [data-setpane]');
  const showGroup = (g) => {
    panes.forEach(p => { p.hidden = p.dataset.setpane !== g; });
    navBtns.forEach(b => {
      const on = b.dataset.setgroup === g;
      b.classList.toggle('on', on);
      b.setAttribute('aria-current', on ? 'true' : 'false');
    });
    view.scrollTop = 0;
  };
  navBtns.forEach(b => {
    b.onclick = () => {
      const g = b.dataset.setgroup;
      if (location.hash !== '#/settings/' + g) {
        // replaceState 不触发 hashchange：不整页重渲染，handler 与焦点都保住
        try { history.replaceState(null, '', '#/settings/' + g); } catch (_) { }
      }
      showGroup(g);
    };
  });

  /* ---- 剪贴板：局域网 HTTP 下 clipboard 不可用，退回 execCommand ---- */
  const copyText = async (text, what) => {
    let ok = false;
    try {
      await navigator.clipboard.writeText(text);
      ok = true;
    } catch (_) { /* 退回 execCommand */ }
    if (!ok) {
      const ta = document.createElement('textarea');
      ta.value = text;
      ta.style.position = 'fixed';
      ta.style.opacity = '0';
      document.body.appendChild(ta);
      ta.select();
      try { ok = document.execCommand('copy'); } catch (_) { }
      ta.remove();
    }
    toast(ok ? (what ? '已复制' + what : '已复制：' + text) : '复制失败，请长按手动复制');
    return ok;
  };
  $$('#setPane [data-copy]').forEach(b => {
    b.onclick = () => copyText(b.dataset.copy);
  });

  /* ---- 洛雪自定义源：卡片内容由 lxCardInner 渲染，这里只绑事件 ---- */
  lxBind();

  /* ---- 服务器：一键自检 ---- */
  const probe = $('#setNetProbe');
  if (probe) probe.onclick = async () => {
    probe.disabled = true;
    try {
      const d = await api('/api/net');
      const n = (d.urls || []).length;
      const el = $('#setProbeState');
      if (el) el.textContent = `已探测 ${n} 个地址 · 证书${d.cert && d.cert.exists ? '已生成' : '缺失'}`;
      toast(`网络正常：${n} 个访问地址`);
    } catch (e) { toast(e.message); }
    probe.disabled = false;
  };
  const onlineChk = $('#setOnlineCheck');
  if (onlineChk) onlineChk.onclick = async () => {
    onlineChk.disabled = true;
    try {
      const d = await api('/api/settings');
      const o = d.online || {};
      const el = $('#setOnlineBadge');
      if (el) el.innerHTML = !o.configured
        ? '<span class="badge mid">未配置</span>'
        : (o.healthy ? `<span class="badge ok">在线 · ${esc(o.musicdl || '')}</span>` : '<span class="badge bad">连接失败</span>');
      toast(o.configured ? (o.healthy ? '在线服务正常' : '在线服务连接失败') : '在线服务未配置');
    } catch (e) { toast(e.message); }
    onlineChk.disabled = false;
  };

  // ---- 账户 ----
  $('#setUserSave').onclick = async () => {
    const name = $('#setUser').value.trim();
    if (!name) return;
    try {
      const d = await api('/api/auth/username', { method: 'POST', body: { name } });
      S.user = d.user;
      toast('用户名已改为 ' + d.user);
      viewSettings();
    } catch (e) { toast(e.message); }
  };
  $('#pwSave').onclick = async () => {
    const a = $('#pwNew').value, b = $('#pwNew2').value;
    if (a !== b) { toast('两次输入的新密码不一致'); return; }
    try {
      await api('/api/auth/pw', { method: 'POST', body: { old: $('#pwOld').value, new: a } });
      $('#pwOld').value = $('#pwNew').value = $('#pwNew2').value = '';
      toast('密码已更新');
      // 改完立刻重新问一次口令强度，弱口令横幅该消失了
      checkWeakPassword();
    } catch (e) { toast(e.message); }
  };
  $('#logoutAll').onclick = async () => {
    if (!confirm('退出所有设备？当前浏览器也会掉线，需要重新登录。')) return;
    await api('/api/auth/logout-all', { method: 'POST' });
    logout(false);
  };

  // ---- 曲库 ----
  $('#setRootAdd').onclick = async () => {
    const p = $('#setRootInput').value.trim();
    if (!p) return;
    try {
      const d = await api('/api/library/roots', { method: 'POST', body: { path: p } });
      toast(d.added ? '已添加，开始扫描' : '目录已存在');
      pollScan();
      viewSettings();
    } catch (e) { toast(e.message); }
  };
  $('#setRootBrowse').onclick = async () => {
    const picked = await pickDir($('#setRootInput').value.trim() || '');
    if (picked) $('#setRootInput').value = picked;
  };
  $$('[data-setroot-del]').forEach(b => {
    b.onclick = async () => {
      if (!confirm('移除这个目录？只清索引，不删文件。')) return;
      await api('/api/library/roots?path=' + encodeURIComponent(b.dataset.setrootDel), { method: 'DELETE' });
      toast('已移除');
      viewSettings();
    };
  });
  $('#setScan').onclick = async () => {
    const d = await api('/api/scan', { method: 'POST' });
    toast(d.started ? '已开始扫描' : '扫描已在进行中');
    const tick = async () => {
      const stt = await api('/api/scan');
      const el = $('#setScanState');
      if (el) el.textContent = stt.running ? `扫描中 ${stt.done}/${stt.total}` : `上次：${stt.total} 首`;
      if (stt.running) setTimeout(tick, 900);
      else { notifyScanDone(stt); pruneQueue(); loadSidePlaylists(); }
    };
    tick();
  };
  $('#setCoverEnrich').onclick = async () => {
    const btn = $('#setCoverEnrich');
    const showState = (st) => {
      const el = $('#setCoverState');
      if (!el) return;
      el.textContent = st.running
        ? `补全中 ${st.done + st.failed}/${st.total || '?'}`
        : `上次：成功 ${st.done}，失败 ${st.failed}`;
    };
    btn.disabled = true;
    try {
      const d = await api('/api/covers/enrich', { method: 'POST', body: { limit: 100 } });
      toast(d.started ? '已开始，稍后刷新列表' : '补全已在进行中');
      // 补全在后台跑，页面只轮询两三次看进度，不阻塞
      for (let i = 0; i < 3; i++) {
        await new Promise(r => setTimeout(r, 1500));
        const st = await api('/api/covers/enrich').catch(() => null);
        if (!st) break;
        showState(st);
        if (!st.running) break;
      }
    } catch (e) { toast(e.message); }
    btn.disabled = false;
  };
  // 强制重扫：忽略「文件没变」的跳过，重新读标签（改了兜底规则后刷新老记录）
  const forceBtn = $('#setForceScan');
  if (forceBtn) forceBtn.onclick = async () => {
    forceBtn.disabled = true;
    try {
      await api('/api/scan?force=1', { method: 'POST' });
      toast('已开始重建元数据，完成后刷新页面');
    } catch (e) { toast(e.message); }
    forceBtn.disabled = false;
  };
  // 曲库 / 音质两处都读同一批设置字段：一次 PUT 全量提交，避免只存到一半
  const saveSettings = async () => {
    try {
      await api('/api/settings', {
        method: 'PUT',
        body: {
          scanInterval: $('#setInterval').value,
          dedupe: $('#setDedupe').checked,
          transcodeBitrate: $('#setBitrate').value,
          transcodeFormat: $('#setFormat').value,
          preferSource: $('#setPreferSource').value,
          preferFormat: $('#setPreferFormat').value,
          autosave_preview: $('#setAutosave') ? $('#setAutosave').checked : autoSavePreview,
          // 在线源那几张卡的字段一起带上：按指针语义只发这几个键，别的分组不受影响
          crossOff: $('#setCrossOff') ? !$('#setCrossOff').checked : st.crossOff,
          crossOrder: $('#setCrossOrder') ? crossOrder.slice() : st.crossOrder,
          sourceTimeout: $('#setSrcTimeout') ? Number($('#setSrcTimeout').value) : st.sourceTimeout,
          sourceLimit: $('#setSrcLimit') ? Number($('#setSrcLimit').value) : st.sourceLimit,
          previewQuality: $('#setPreviewQuality') ? $('#setPreviewQuality').value : st.previewQuality,
          lyricPrefer: $('#setLyricPrefer') ? $('#setLyricPrefer').value : st.lyricPrefer,
        },
      });
      toast('已保存');
      viewSettings();
    } catch (e) { toast(e.message); }
  };
  $('#setSaveLib').onclick = saveSettings;
  // 「播放与音质」的保存条在下面单独绑 saveQualityExt（它还要带优先源/默认格式）

  // ---- 在线源 ----
  $$('[data-setsrc]').forEach(c => {
    c.onclick = () => {
      const set = onlineSources();
      const k = c.dataset.setsrc;
      if (set.has(k)) set.delete(k); else set.add(k);
      saveOnlineSources(set);
      c.classList.toggle('on', set.has(k));
    };
  });
  // ---- 跨源顺序：点箭头 / 拖拽都能改，移动端自动退化成只用箭头 ----
  const paintCross = () => {
    const box = $('#setCrossOrder');
    if (!box) return;
    box.innerHTML = crossOrder.map((k, i) => crossChip(k, i, crossOrder.length)).join('');
    bindCross();
  };
  const bindCross = () => {
    const box = $('#setCrossOrder');
    if (!box) return;
    // HTML5 拖拽在触屏上根本不触发，长按还会选中文字：粗指针设备直接关掉 draggable
    const coarse = window.matchMedia && window.matchMedia('(pointer: coarse)').matches;
    $$('.co-chip', box).forEach(chip => {
      if (coarse) chip.setAttribute('draggable', 'false');
      chip.addEventListener('dragstart', (e) => {
        chip.classList.add('dragging');
        try { e.dataTransfer.setData('text/plain', chip.dataset.co); e.dataTransfer.effectAllowed = 'move'; } catch (_) { }
      });
      chip.addEventListener('dragend', () => chip.classList.remove('dragging'));
      chip.addEventListener('dragover', (e) => { e.preventDefault(); chip.classList.add('drop-hint'); });
      chip.addEventListener('dragleave', () => chip.classList.remove('drop-hint'));
      chip.addEventListener('drop', (e) => {
        e.preventDefault();
        chip.classList.remove('drop-hint');
        let from = '';
        try { from = e.dataTransfer.getData('text/plain'); } catch (_) { }
        if (!from) return;
        const to = chip.dataset.co;
        if (!from || from === to) return;
        moveCross(from, to);
      });
    });
    $$('[data-co-up]', box).forEach(b => {
      b.onclick = () => moveCross(b.dataset.coUp, -1);
    });
    $$('[data-co-down]', box).forEach(b => {
      b.onclick = () => moveCross(b.dataset.coDown, 1);
    });
  };
  // to 为数字：±1 表示上移/下移一格；为字符串表示拖到某个源的位置
  const moveCross = (key, to) => {
    const i = crossOrder.indexOf(key);
    if (i < 0) return;
    let j = typeof to === 'number' ? i + to : crossOrder.indexOf(to);
    if (j < 0 || j >= crossOrder.length || j === i) return;
    crossOrder.splice(j, 0, crossOrder.splice(i, 1)[0]);
    paintCross();
  };
  bindCross();
  const crossReset = $('#setCrossReset');
  if (crossReset) crossReset.onclick = () => {
    crossOrder = CROSS_DEFAULT.slice();
    paintCross();
    toast('已恢复默认顺序，记得保存');
  };

  // 在线源这张卡的保存：只提交这几个字段，别把别的分组没动过的值一起覆盖掉
  const saveQualityExt = async () => {
    const pick = (id, dflt) => { const el = $(id); return el ? el.value : dflt; };
    // 同一张卡里还放着「优先源 / 默认格式」，一起带走，否则换源再点保存会白改
    const prefSrc = $('#setPreferSource');
    const prefFmt = $('#setPreferFormat');
    try {
      await api('/api/settings', {
        method: 'PUT',
        body: {
          ...(prefSrc ? { preferSource: prefSrc.value } : {}),
          ...(prefFmt ? { preferFormat: prefFmt.value } : {}),
          crossOff: !($('#setCrossOff') ? $('#setCrossOff').checked : true),
          crossOrder,
          sourceTimeout: Number(pick('#setSrcTimeout', 8)),
          sourceLimit: Number(pick('#setSrcLimit', 50)),
          previewQuality: pick('#setPreviewQuality', 'auto'),
          lyricPrefer: pick('#setLyricPrefer', 'auto'),
        },
      });
      toast('已保存');
      viewSettings();
    } catch (e) { toast(e.message); }
  };
  // 「音质」与「在线源」现在是两个分组，但保存的是同一份设置，共用一个提交函数。
  ['#setSaveQuality', '#setSaveSources'].forEach((sel) => {
    const b = $(sel);
    if (b) b.onclick = saveQualityExt;
  });

  // ---- 删除与回收站 ----
  const paintTrash = (d) => {
    const list = $('#trashList');
    const meta = $('#trashMeta');
    if (!list) return;
    const items = (d && Array.isArray(d.items)) ? d.items : [];
    if (meta) {
      meta.textContent = items.length
        ? `${d.count || items.length} 项 · ${d.totalTxt || ''}${d.bad ? ` · ${d.bad} 项异常` : ''}`
        : '空';
    }
    if (!items.length) {
      list.innerHTML = '<div class="trash-empty">回收站是空的</div>';
      return;
    }
    list.innerHTML = items.map((it, i) => `
      <div class="trash-row" role="listitem">
        <span class="trash-idx" aria-hidden="true">${i + 1}</span>
        <span class="trash-name" title="${esc(it.name || it.original || '')}">${esc(it.name || it.original || '—')}</span>
        <span class="trash-size">${esc(it.sizeTxt || '')}</span>
        <span class="trash-when">${esc(fmtWhen(it.deletedAt))}</span>
        <button class="btn ghost small trash-btn" type="button" data-trash-restore="${esc(it.id)}"
          title="把这一项移回原来的位置">恢复</button>
      </div>`).join('');
    $$('[data-trash-restore]', list).forEach(b => {
      b.onclick = async () => {
        b.disabled = true;
        try {
          const r = await api('/api/trash/restore', { method: 'POST', body: { id: b.dataset.trashRestore } });
          toast(r && r.rescan ? '已恢复，正在重新入库' : '已恢复');
        } catch (e) { toast(e.message); }
        loadTrash();
      };
    });
  };
  const loadTrash = async () => {
    const list = $('#trashList');
    if (!list) return;
    try {
      paintTrash(await api('/api/trash'));
    } catch (e) {
      list.innerHTML = `<div class="trash-empty">读取失败：${esc(e.message)}</div>`;
      const meta = $('#trashMeta');
      if (meta) meta.textContent = '—';
    }
  };
  const trashReload = $('#setTrashReload');
  if (trashReload) trashReload.onclick = loadTrash;
  const trashPurge = $('#setTrashPurge');
  if (trashPurge) trashPurge.onclick = async () => {
    const days = Number(($('#setTrashDays') || {}).value || st.trashDays || 30);
    trashPurge.disabled = true;
    try {
      const r = await api('/api/trash/purge', { method: 'POST', body: { days } });
      toast(`已清理 ${r.removed || 0} 项${r.freedTxt ? '，释放 ' + r.freedTxt : ''}`);
    } catch (e) { toast(e.message); }
    trashPurge.disabled = false;
    loadTrash();
  };
  const saveLibMode = $('#setSaveLibMode');
  if (saveLibMode) saveLibMode.onclick = async () => {
    try {
      const body = {
        deleteMode: $('#setDeleteMode').value,
        trashOff: !$('#setTrashOn').checked,
        trashDays: Number($('#setTrashDays').value),
      };
      await api('/api/settings', { method: 'PUT', body });
      deletePrefCache = { delPref: body.deleteMode, trashOn: !body.trashOff };
      toast('删除偏好已保存');
      viewSettings();
    } catch (e) { toast(e.message); }
  };
  loadTrash();

  // ---- 备份与恢复 ----
  const paintBackups = (d) => {
    const list = $('#bkList');
    const meta = $('#bkMeta');
    const dirEl = $('#bkDir');
    const items = (d && Array.isArray(d.items)) ? d.items : [];
    if (dirEl) dirEl.textContent = (d && d.dir) || '—';
    if (meta) meta.textContent = items.length ? `共 ${items.length} 个` : '还没有备份';
    if (!list) return;
    if (!items.length) {
      list.innerHTML = '<div class="trash-empty">还没有备份，点下面的「立即备份」生成第一个</div>';
      return;
    }
    // 后端按新到旧给，这里只展示最近 5 个，多了没意义
    list.innerHTML = items.slice(0, 5).map(it => `
      <div class="bk-row" role="listitem">
        <span class="bk-name" title="${esc(it.name)}">${esc(it.name)}</span>
        <span class="bk-size">${esc(it.sizeTxt || '')}</span>
        <span class="bk-when">${esc(fmtWhen(it.modTime))}</span>
        <button class="btn ghost small trash-btn" type="button" data-bk-restore="${esc(it.name)}"
          title="用这个备份覆盖当前配置">恢复</button>
      </div>`).join('');
    $$('[data-bk-restore]', list).forEach(b => {
      b.onclick = async () => {
        const name = b.dataset.bkRestore;
        if (!confirm(`用备份「${name}」覆盖当前配置？\n恢复后页面会刷新。`)) return;
        b.disabled = true;
        try {
          const r = await api('/api/backup/restore', { method: 'POST', body: { name } });
          toast(r && r.reloadError ? '已恢复，但自动重载失败：' + r.reloadError : '已恢复，页面将刷新');
          if (r && r.reloaded) setTimeout(() => location.reload(), 900);
        } catch (e) { toast(e.message); b.disabled = false; }
      };
    });
  };
  const loadBackups = async () => {
    const list = $('#bkList');
    if (!list) return;
    try {
      paintBackups(await api('/api/backup'));
    } catch (e) {
      list.innerHTML = `<div class="trash-empty">读取失败：${esc(e.message)}</div>`;
    }
  };
  const bkReloadBtn = $('#bkReload');
  if (bkReloadBtn) bkReloadBtn.onclick = loadBackups;
  const bkNow = $('#bkNow');
  if (bkNow) bkNow.onclick = async () => {
    bkNow.disabled = true;
    try {
      const r = await api('/api/backup', { method: 'POST' });
      toast(`已备份 ${r.name || ''}${r.sizeTxt ? '（' + r.sizeTxt + '）' : ''}`);
    } catch (e) { toast(e.message); }
    bkNow.disabled = false;
    loadBackups();
  };
  loadBackups();

  // ---- 缓存 ----
  const loadCache = async () => {
    try {
      const d = await api('/api/cache/stats');
      const c = d.cover || {};
      const cover = $('#cacheCover');
      if (cover) cover.textContent = `${c.files || 0} 个 · ${c.bytesTxt || '0 B'}`;
      const tee = $('#cacheTee');
      if (tee) tee.textContent = d.teeDir || '—';
      const disk = $('#cacheDisk');
      if (disk) disk.textContent = d.diskFreeTxt || '—';
      const hint = $('#cacheHint');
      if (hint && d.skipped) hint.textContent = `缓存只影响加载速度，清理掉不会丢歌。当前有 ${d.skipped} 项跳过统计。`;
    } catch (e) {
      const cover = $('#cacheCover');
      if (cover) cover.textContent = '读取失败：' + e.message;
    }
  };
  const cachePrune = $('#cachePrune');
  if (cachePrune) cachePrune.onclick = async () => {
    cachePrune.disabled = true;
    try {
      const r = await api('/api/cache/prune', { method: 'POST', body: { maxMB: 512, minAgeMin: 30 } });
      toast(`封面缓存已清理 ${r.removed || 0} 个${r.freedTxt ? '，释放 ' + r.freedTxt : ''}`);
    } catch (e) { toast(e.message); }
    cachePrune.disabled = false;
    loadCache();
  };
  const cacheTee = $('#cacheTeeClean');
  if (cacheTee) cacheTee.onclick = async () => {
    cacheTee.disabled = true;
    try {
      const r = await api('/api/cache/tee/clean', { method: 'POST', body: { olderMin: 60 } });
      toast(`试听分片已清理 ${r.removed || 0} 个${r.freedTxt ? '，释放 ' + r.freedTxt : ''}`);
    } catch (e) { toast(e.message); }
    cacheTee.disabled = false;
    loadCache();
  };
  loadCache();

  // ---- 界面：主题 / 强调色 / 密度 / 动效 / 首页卡片 ----
  const paintSeg = (sel, attr, val) => {
    $$(sel).forEach(b => {
      const on = b.dataset[attr] === val;
      b.classList.toggle('on', on);
      b.setAttribute('aria-pressed', on ? 'true' : 'false');
      const mark = b.querySelector('.seg-mark');
      if (mark) mark.textContent = on ? '✓' : '';
    });
  };
  const paintUiState = () => {
    paintSeg('#setThemeSeg [data-seg]', 'seg', currentTheme());
    paintSeg('#setDensitySeg [data-density-seg]', 'densitySeg', densityMode());
    paintSeg('#setMotionSeg [data-motion-seg]', 'motionSeg', motionMode());
    applyAccent(accentKey());
  };
  $$('#setThemeSeg [data-seg]').forEach(b => {
    b.onclick = () => {
      const mode = b.dataset.seg;
      try { store.setItem('ty_theme', mode); } catch (_) { }
      applyTheme(mode);
      paintUiState();
    };
  });
  $$('#setAccentDots [data-accent-key]').forEach(b => {
    b.onclick = () => { setAccent(b.dataset.accentKey); paintUiState(); };
  });
  $$('#setDensitySeg [data-density-seg]').forEach(b => {
    b.onclick = () => { setDensity(b.dataset.densitySeg); paintUiState(); toast('密度：' + DENSITY_LABEL[densityMode()]); };
  });
  $$('#setMotionSeg [data-motion-seg]').forEach(b => {
    b.onclick = () => { setMotion(b.dataset.motionSeg); paintUiState(); toast(motionMode() === 'reduced' ? '动效已减弱' : '动效恢复正常'); };
  });

  const paintHomeCards = () => {
    const box = $('#homeCardList');
    if (!box) return;
    const list = homeCardsConfig();
    box.innerHTML = list.map((it, i) => `
      <div class="hc-row" role="listitem">
        <label class="hc-pick">
          <input type="checkbox" data-hc-show="${esc(it.id)}" ${it.shown ? 'checked' : ''}
            aria-label="首页显示${esc(HOME_CARD_LABEL[it.id] || it.id)}卡片">
          <span>${esc(HOME_CARD_LABEL[it.id] || it.id)}</span>
        </label>
        <button class="co-mv" type="button" data-hc-up="${esc(it.id)}"
          title="上移${esc(HOME_CARD_LABEL[it.id] || it.id)}" aria-label="上移${esc(HOME_CARD_LABEL[it.id] || it.id)}"
          ${i === 0 ? 'disabled' : ''}>▲</button>
        <button class="co-mv" type="button" data-hc-down="${esc(it.id)}"
          title="下移${esc(HOME_CARD_LABEL[it.id] || it.id)}" aria-label="下移${esc(HOME_CARD_LABEL[it.id] || it.id)}"
          ${i === list.length - 1 ? 'disabled' : ''}>▼</button>
      </div>`).join('');
    $$('[data-hc-show]', box).forEach(cb => {
      cb.onchange = () => {
        const list2 = homeCardsConfig();
        const it = list2.find(x => x.id === cb.dataset.hcShow);
        if (it) it.shown = cb.checked;
        saveHomeCards(list2);
      };
    });
    $$('[data-hc-up]', box).forEach(b => { b.onclick = () => moveHomeCard(b.dataset.hcUp, -1); });
    $$('[data-hc-down]', box).forEach(b => { b.onclick = () => moveHomeCard(b.dataset.hcDown, 1); });
  };
  const moveHomeCard = (id, dir) => {
    const list = homeCardsConfig();
    const i = list.findIndex(x => x.id === id);
    const j = i + dir;
    if (i < 0 || j < 0 || j >= list.length) return;
    list.splice(j, 0, list.splice(i, 1)[0]);
    saveHomeCards(list);
    paintHomeCards();
  };
  const hcReset = $('#homeCardsReset');
  if (hcReset) hcReset.onclick = () => { saveHomeCards(homeCardsDefault()); paintHomeCards(); toast('首页卡片已恢复默认'); };
  paintUiState();
  paintHomeCards();

  $('#goDownloads').onclick = () => { location.hash = '#/online?tab=dl'; };  $('#clearDownloads').onclick = async () => {
    if (!confirm('清空下载记录？不影响已下载的文件。')) return;
    await api('/api/online/downloads', { method: 'DELETE' });
    toast('已清空');
  };

  // ---- 播放偏好（本机浏览器） ----
  $('#setVol').addEventListener('input', (e) => {
    const v = parseInt(e.target.value) / 100;
    audio.volume = v;
    store.setItem('ty_volume', String(v));
  });
  $('#setMode').addEventListener('change', (e) => {
    S.mode = e.target.value;
    store.setItem('ty_mode', S.mode);
    $('#modeBtn').textContent = S.mode === 'single' ? '↻¹' : S.mode === 'shuffle' ? '⤨' : '↻';
  });
  const psSel = $('#setPageSize');
  if (psSel) psSel.onchange = (e) => {
    pageSizeCache = parseInt(e.target.value, 10) || 30;
    store.setItem('ty_page_size2', String(pageSizeCache));
    toast('每页 ' + pageSizeCache + ' 条');
  };
  const lyRange = $('#setLyFont');
  if (lyRange) lyRange.oninput = (e) => {
    setLyFont(e.target.value);
    const lab = $('#setLyFontVal');
    if (lab) lab.textContent = e.target.value + 'px';
  };
  const opChk = $('#setOnlyPlayable');
  if (opChk) opChk.onchange = (e) => setOnlyPlayable(e.target.checked);
  const asChk = $('#setAutosave');
  if (asChk) asChk.onchange = async (e) => {
    const on = !!e.target.checked;
    autoSavePreview = on;
    try { store.setItem('ty_autosave', on ? '1' : '0'); } catch (_) { }
    try {
      // 只提交这一个字段：PUT 是逐字段指针语义，不会顺手覆盖别的设置
      await api('/api/settings', { method: 'PUT', body: { autosave_preview: on } });
      toast(on ? '边听边存已开启' : '边听边存已关闭');
    } catch (err) {
      // 服务端没存上就把开关拨回去，别让界面显示一个不生效的状态
      autoSavePreview = !on;
      try { store.setItem('ty_autosave', on ? '0' : '1'); } catch (_) { }
      e.target.checked = !on;
      toast('保存失败：' + err.message);
    }
  };

  // ---- 播放增强：倍速 / 睡眠定时 / 试听片段 / 桌面通知（本机浏览器） ----
  const rateSel = $('#setRate');
  if (rateSel) rateSel.onchange = (e) => {
    const v = parseFloat(e.target.value);
    try { store.setItem('ty_rate', String(RATE_STEPS.includes(v) ? v : 1)); } catch (_) { }
    applyPlayRate();
    toast('播放速度 ' + e.target.value + '×');
  };
  const sleepSel = $('#setSleep');
  if (sleepSel) sleepSel.onchange = (e) => {
    setSleepMode(e.target.value);
    if (S.queue[S.qi]) setNowPlaying(S.queue[S.qi]);
    toast(e.target.value === '0' ? '睡眠定时已关闭'
      : e.target.value === 'track' ? '播完当前这首后暂停'
        : '睡眠定时：' + e.target.value + ' 分钟后暂停');
  };
  const clipSel = $('#setShortClip');
  if (clipSel) clipSel.onchange = (e) => {
    try { store.setItem('ty_short_clip', e.target.value); } catch (_) { }
    toast('试听片段阈值：' + e.target.value + ' 秒');
  };
  const clipToggle = $('#setShortClipOff');
  if (clipToggle) clipToggle.onchange = (e) => {
    // 开关语义是「跳过」，存储语义是「关闭跳过」，这里取反
    try { store.setItem('ty_short_clip_off', e.target.checked ? '0' : '1'); } catch (_) { }
    toast(e.target.checked ? '已开启：太短的片段自动换源' : '已关闭：不再换源，直接播放');
  };
  const notifyToggle = $('#setNotify');
  if (notifyToggle) notifyToggle.onchange = async (e) => {
    const on = !!e.target.checked;
    if (!on) {
      try { store.setItem('ty_notify', '0'); } catch (_) { }
      toast('桌面通知已关闭');
      return;
    }
    if (!notifySupported()) {
      try { store.setItem('ty_notify', '0'); } catch (_) { }
      e.target.checked = false;
      toast('当前浏览器不支持桌面通知');
      return;
    }
    let perm = Notification.permission;
    if (perm !== 'granted') {
      try { perm = await Notification.requestPermission(); } catch (_) { perm = 'denied'; }
    }
    if (perm !== 'granted') {
      // 被拒绝就把开关拨回去，别让界面显示一个不生效的状态
      try { store.setItem('ty_notify', '0'); } catch (_) { }
      e.target.checked = false;
      toast('通知权限被拒绝，已自动关闭桌面通知');
      return;
    }
    try { store.setItem('ty_notify', '1'); } catch (_) { }
    toast('桌面通知已开启');
  };

  // ---- 连接 / 证书 ----
  const recert = $('#netRecert');
  if (recert) recert.onclick = async () => {
    recert.disabled = true;
    try {
      const d = await api('/api/net/cert', { method: 'POST' });
      toast('证书已重签（' + (d.san || []).length + ' 个 SAN），重启 tingyu 后生效');
      viewSettings();
    } catch (e) { toast(e.message); }
    recert.disabled = false;
  };
  const certDL = $('#netCertDL');
  if (certDL) certDL.onclick = () => {
    location.href = '/api/net/cert.pem?token=' + encodeURIComponent(S.token);
  };
  const netRefresh = $('#netRefresh');
  if (netRefresh) netRefresh.onclick = () => viewSettings();

  // ---- 高级：诊断信息 ----
  const diag = $('#setDiagCopy');
  if (diag) diag.onclick = () => {
    const o = s.online || {};
    const lines = [
      `听屿 v${s.version}`,
      `访问地址 ${accessUrl}`,
      `当前页面 ${location.origin}`,
      `用户 ${s.user || '—'}`,
      `曲库 ${s.stats.tracks} 首 / ${s.stats.albums} 专辑 / ${s.stats.artists} 艺术家 / 隐藏重复 ${s.stats.hidden || 0}`,
      `ffmpeg ${s.transcode ? '可用' : '未安装'}`,
      `在线搜歌 ${o.configured ? (o.healthy ? '正常 ' + (o.musicdl || '') : '连接失败') : '未配置'}`,
      `数据目录 ${s.dataDir || '—'}`,
      `平台 ${navigator.platform || '—'}`,
      `UA ${navigator.userAgent}`,
    ];
    copyText(lines.join('\n'), '诊断信息');
  };

  /* ---- 曲库：入库与刮削（文件名兜底规则 / 封面与歌词补全开关） ---- */
  const saveEnrich = $('#setSaveEnrich');
  if (saveEnrich) saveEnrich.onclick = async () => {
    saveEnrich.disabled = true;
    try {
      // 指针语义：只提交这三个字段，别的分组一个都不碰
      await api('/api/settings', {
        method: 'PUT',
        body: {
          filenameRule: $('#setFilenameRule') ? $('#setFilenameRule').value : (st.filenameRule || 'auto'),
          coverEnrichOff: $('#setCoverOff') ? $('#setCoverOff').checked : !!st.coverEnrichOff,
          lyricEnrichOff: $('#setLyricOff') ? $('#setLyricOff').checked : !!st.lyricEnrichOff,
        },
      });
      toast('入库设置已保存');
      viewSettings();
    } catch (e) { toast(e.message); }
    saveEnrich.disabled = false;
  };

  /* ---- 账户：用户管理（只有 me.admin 为真才有这张卡） ---- */
  const loadUsers = async () => {
    const box = $('#userList');
    if (!box) return;
    try {
      paintUsers(await api('/api/users'));
    } catch (e) {
      box.innerHTML = `<div class="trash-empty">读取失败：${esc(e.message)}</div>`;
    }
  };
  const paintUsers = (d) => {
    const box = $('#userList');
    if (!box) return;
    const items = (d && Array.isArray(d.items)) ? d.items : [];
    if (!items.length) {
      box.innerHTML = '<div class="trash-empty">还没有用户</div>';
      return;
    }
    box.innerHTML = items.map(u => `
      <div class="um-row" role="listitem">
        <span class="um-name">${esc(u.name)}${u.admin ? ' <span class="badge ok">管理员</span>' : ''}${
          u.name === (s.user || '') ? ' <span class="set-dim">当前登录</span>' : ''}</span>
        <span class="um-date">${esc(fmtDate(u.createdAt))}</span>
        <span class="um-ops">
          <button class="btn ghost small" type="button" data-um-pw="${esc(u.name)}"
            title="为 ${esc(u.name)} 设置一个新密码">重置密码</button>
          <button class="btn ghost small" type="button" data-um-admin="${esc(u.name)}" data-on="${u.admin ? '1' : '0'}"
            title="${u.admin ? '取消' : '授予'}管理员权限">${u.admin ? '取消管理员' : '设为管理员'}</button>
          <button class="btn ghost small" type="button" data-um-del="${esc(u.name)}"
            title="删除用户 ${esc(u.name)}">删除</button>
        </span>
      </div>`).join('');
    $$('[data-um-pw]', box).forEach(b => { b.onclick = () => resetUserPw(b.dataset.umPw); });
    $$('[data-um-admin]', box).forEach(b => { b.onclick = () => setUserAdmin(b.dataset.umAdmin, b.dataset.on !== '1'); });
    $$('[data-um-del]', box).forEach(b => { b.onclick = () => delUser(b.dataset.umDel); });
  };
  const resetUserPw = async (name) => {
    let np = '';
    const ok = await dialog({
      title: '重置密码：' + name,
      body: `<div class="field"><span>新密码（至少 6 位）</span>
        <input id="umNewPw" type="text" autocomplete="off" aria-label="新密码"></div>`,
      okText: '重置',
      onOk: () => {
        const el = $('#umNewPw');
        np = (el ? el.value : '').trim();
        if (np.length < 6) { toast('密码至少 6 位'); return false; }
        return true;
      },
    });
    if (!ok) return;
    try {
      await api('/api/users/' + encodeURIComponent(name) + '/pw', { method: 'POST', body: { password: np } });
      toast('已重置 ' + name + ' 的密码');
    } catch (e) { toast(e.message); }
  };
  const setUserAdmin = async (name, on) => {
    if (!confirm(on ? `把「${name}」设为管理员？` : `取消「${name}」的管理员权限？`)) return;
    try {
      await api('/api/users/' + encodeURIComponent(name) + '/admin', { method: 'POST', body: { admin: on } });
      toast(on ? `已把 ${name} 设为管理员` : `已取消 ${name} 的管理员`);
      loadUsers();
    } catch (e) { toast(e.message); }
  };
  const delUser = async (name) => {
    if (!confirm(`删除用户「${name}」？删掉后这个账号立刻无法登录。`)) return;
    try {
      await api('/api/users/' + encodeURIComponent(name), { method: 'DELETE' });
      toast('已删除 ' + name);
      loadUsers();
    } catch (e) { toast(e.message); }
  };
  const umAdd = $('#umAdd');
  if (umAdd) umAdd.onclick = async () => {
    const name = ($('#umName').value || '').trim();
    const password = $('#umPw').value || '';
    if (!name) { toast('请填写用户名'); return; }
    if (password.length < 6) { toast('密码至少 6 位'); return; }
    umAdd.disabled = true;
    try {
      await api('/api/users', { method: 'POST', body: { name, password, admin: $('#umAdmin').checked } });
      toast('已添加用户 ' + name);
      $('#umName').value = '';
      $('#umPw').value = '';
      $('#umAdmin').checked = false;
      loadUsers();
    } catch (e) { toast(e.message); }
    umAdd.disabled = false;
  };
  if (isAdmin) loadUsers();

  /* ---- 高级：分享链接列表 ---- */
  const SHARE_KIND = { track: '单曲', album: '专辑', playlist: '歌单' };
  const loadShares = async () => {
    const box = $('#shareList');
    if (!box) return;
    try {
      paintShares(await api('/api/share'));
    } catch (e) {
      box.innerHTML = `<div class="trash-empty">读取失败：${esc(e.message)}</div>`;
    }
  };
  const paintShares = (d) => {
    const box = $('#shareList');
    if (!box) return;
    const items = (d && Array.isArray(d.items)) ? d.items : [];
    if (!items.length) {
      box.innerHTML = '<div class="trash-empty">还没有分享</div>';
      return;
    }
    box.innerHTML = items.map(it => {
      const rel = it.url || ('/s/' + it.token);
      return `<div class="sh-row" role="listitem">
        <span class="sh-title" title="${esc(it.title || '')}">${esc(it.title || '未命名')}${
          it.subtitle ? ` <span class="set-dim">${esc(it.subtitle)}</span>` : ''}</span>
        <span class="sh-kind">${esc(SHARE_KIND[it.kind] || it.kind || '—')}</span>
        <span class="sh-when">${(!it.expiresAt || String(it.expiresAt) === '永久')
          ? '永久'
          : '至 ' + esc(fmtWhen(it.expiresAt))}</span>
        <span class="sh-hits">${Number(it.hits) || 0} 次</span>
        <span class="sh-ops">
          <button class="btn ghost small" type="button" data-copy-share="${esc(location.origin + rel)}"
            title="复制完整分享链接">复制链接</button>
          <button class="btn ghost small" type="button" data-share-open="${esc(rel)}"
            title="在新标签打开公开页">打开</button>
          <button class="btn ghost small" type="button" data-share-del="${esc(it.token)}"
            title="删除这条分享，链接立刻失效">删除</button>
        </span>
      </div>`;
    }).join('');
    $$('[data-copy-share]', box).forEach(b => {
      b.onclick = async () => {
        const full = b.dataset.copyShare;
        let ok = false;
        try { await navigator.clipboard.writeText(full); ok = true; } catch (_) { }
        if (ok) toast('已复制：' + full);
        else prompt('分享链接（手动复制）：', full);
      };
    });
    $$('[data-share-open]', box).forEach(b => {
      b.onclick = () => window.open(b.dataset.shareOpen, '_blank', 'noopener');
    });
    $$('[data-share-del]', box).forEach(b => {
      b.onclick = async () => {
        if (!confirm('删除这条分享链接？删掉后链接立刻失效。')) return;
        b.disabled = true;
        try {
          await api('/api/share/' + encodeURIComponent(b.dataset.shareDel), { method: 'DELETE' });
          toast('已删除分享');
        } catch (e) { toast(e.message); }
        loadShares();
      };
    });
  };
  const shareReload = $('#shareReload');
  if (shareReload) shareReload.onclick = loadShares;
  loadShares();

  /* ---- 连接：监听地址 / 重启 / 开机自启 ---- */
  const addrSave = $('#setAddrSave');
  if (addrSave) addrSave.onclick = async () => {
    const addr = ($('#setAddr').value || '').trim();
    const tlsAddr = ($('#setTlsAddr').value || '').trim();
    if (!addr) { toast('请填写 HTTP 监听地址，形如 :52100'); return; }
    addrSave.disabled = true;
    try {
      await api('/api/net/listen', { method: 'POST', body: { addr, tlsAddr } });
      const note = $('#setRestartBox');
      if (note) note.hidden = false;
      toast('已保存，重启后生效');
    } catch (e) { toast(e.message); }
    addrSave.disabled = false;
  };
  const restartBtn = $('#setRestart');
  if (restartBtn) restartBtn.onclick = async () => {
    if (!confirm('重启 tingyu 服务？\n当前页面会断开约 2–5 秒，之后会自动重连。')) return;
    restartBtn.disabled = true;
    toast('正在重启，页面会自动重连…');
    try {
      await api('/api/system/restart', { method: 'POST' });
    } catch (_) { /* 进程退出的瞬间连接会断，这是预期内的 */ }
    const t0 = Date.now();
    const ping = async () => {
      if (Date.now() - t0 > 30000) { toast('重启超时，请手动刷新页面'); return; }
      try {
        // 只要服务器能回话（哪怕 401）就说明已经起来了，直接重载
        await fetch('/api/stats', { headers: { Authorization: 'Bearer ' + S.token }, cache: 'no-store' });
        location.reload();
        return;
      } catch (_) { /* 还没起来，继续等 */ }
      setTimeout(ping, 800);
    };
    setTimeout(ping, 1200);
  };
  const autoBox = $('#setAutoStart');
  if (autoBox) autoBox.onchange = async () => {
    const on = !!autoBox.checked;
    autoBox.disabled = true;
    try {
      const r = await api('/api/autostart', { method: 'POST', body: { enabled: on } });
      const now = (r && typeof r.enabled === 'boolean') ? r.enabled : on;
      autoBox.checked = now;
      const hint = $('#setAutoHint');
      if (hint && r && r.command) hint.textContent = now ? '当前自启命令：' + r.command : '当前未设置开机自启';
      toast(now ? '已开启开机自启' : '已关闭开机自启');
    } catch (e) {
      autoBox.checked = !on;
      toast(e.message);
    }
    autoBox.disabled = !(autoState && autoState.supported);
  };
}

async function viewPlaylist(id) {
  let d;
  try {
    d = await api('/api/playlist/' + encodeURIComponent(id));
  } catch (e) {
    // 歌单被删或链接过期：给明确提示 + 指向现有歌单
    const list = await api('/api/playlists').catch(() => ({ items: [] }));
    const links = (list.items || []).map(p => `<a href="#/playlist/${p.id}">${esc(p.name)}</a>`).join('、');
    view.innerHTML = `
      <div class="empty">
        <p>这个歌单不存在或已被删除。</p>
        ${links ? `<p style="margin-top:8px">现有歌单：${links}</p>` : ''}
        <p style="margin-top:12px"><button class="btn" onclick="location.hash='#/home'">回到首页</button></p>
      </div>`;
    return;
  }
  view.innerHTML = `
    <div class="page-head"><h1>${esc(d.playlist.name)}</h1><span class="sub">${(d.tracks || []).length} 首</span>
      <span class="grow"></span>
      <button class="btn primary" data-act="playall">播放全部</button>
      <button class="btn ghost" data-act="sharepl" data-id="${esc(d.playlist.id)}"
        title="生成这个歌单的公开分享链接">分享</button>
      <button class="btn ghost" data-act="delpl" data-id="${esc(d.playlist.id)}">删除歌单</button></div>
    ${trackTable(d.tracks || [], 'playlist')}`;
  view._tracks = d.tracks || [];
  view._playlistId = d.playlist.id;
}

async function viewSearch(q) {
  const d = await api('/api/search?q=' + encodeURIComponent(q));
  view.innerHTML = `
    <div class="page-head"><h1>搜索「${esc(q)}」</h1><span class="sub">${(d.tracks || []).length} 首 / ${(d.albums || []).length} 专辑</span></div>
    ${(d.albums || []).length ? `<div class="section-title"><h2>专辑</h2></div><div class="grid">${d.albums.map(a => cardHTML(a, 'album')).join('')}</div>` : ''}
    <div class="section-title"><h2>歌曲</h2></div>
    ${trackTable(d.tracks || [], 'search')}`;
  view._tracks = d.tracks || [];
}

/* ---------------- 播放增强：倍速 / 睡眠定时 / 试听片段 / 通知 ---------------- */

const RATE_STEPS = [0.75, 1, 1.25, 1.5, 2];

function playRate() {
  try {
    const v = parseFloat(store.getItem('ty_rate') || '1');
    return RATE_STEPS.includes(v) ? v : 1;
  } catch (_) { return 1; }
}
function applyPlayRate() {
  try { audio.playbackRate = playRate(); } catch (_) { /* 部分浏览器不支持，忽略 */ }
}

const SHORT_CLIP_DEFAULT = 45;
function shortClipOff() {
  try { return store.getItem('ty_short_clip_off') === '1'; } catch (_) { return false; }
}
function shortClipLimit() {
  try {
    const v = parseInt(store.getItem('ty_short_clip') || '', 10);
    return [30, 45, 60, 90].includes(v) ? v : SHORT_CLIP_DEFAULT;
  } catch (_) { return SHORT_CLIP_DEFAULT; }
}

function notifySupported() { return typeof window.Notification === 'function'; }
function notifyOn() {
  try { return store.getItem('ty_notify') === '1'; } catch (_) { return false; }
}
function desktopNotify(title, body) {
  if (!notifyOn()) return;
  if (!notifySupported() || Notification.permission !== 'granted') return;
  try {
    new Notification(title, { body: body || '', tag: 'tingyu', silent: true });
  } catch (_) { /* 通知被系统拦掉时不影响播放 */ }
}

const SLEEP_MODES = ['0', '15', '30', '45', '60', '90', 'track'];
function sleepMode() {
  try {
    const v = store.getItem('ty_sleep') || '0';
    return SLEEP_MODES.includes(v) ? v : '0';
  } catch (_) { return '0'; }
}
function sleepUntilTs() {
  try { return parseInt(store.getItem('ty_sleep_until') || '0', 10) || 0; } catch (_) { return 0; }
}

let sleepTimerId = 0;
function clearSleepTimer() {
  if (sleepTimerId) { clearTimeout(sleepTimerId); sleepTimerId = 0; }
}
// 到点（或播完当前这首）统一走这里：暂停 + 清设置 + 提示
function stopForSleep(msg) {
  clearSleepTimer();
  try {
    store.setItem('ty_sleep', '0');
    store.removeItem('ty_sleep_until');
  } catch (_) { }
  try { audio.pause(); } catch (_) { }
  toast(msg);
  sleepUIRefresh();
  const cur = S.queue[S.qi];
  if (cur) setNowPlaying(cur);
}
// 按 localStorage 里的截止时间重新武装定时器：刷新页面后未过期会继续计时
function armSleepTimer() {
  clearSleepTimer();
  const mode = sleepMode();
  if (mode === '0' || mode === 'track') {
    try { store.removeItem('ty_sleep_until'); } catch (_) { }
    return;
  }
  const until = sleepUntilTs();
  const left = until - Date.now();
  if (!until || left <= 0) {
    // 页面关着的时候已经过期：静默清掉，避免下次打开又立刻触发
    try {
      store.setItem('ty_sleep', '0');
      store.removeItem('ty_sleep_until');
    } catch (_) { }
    return;
  }
  sleepTimerId = setTimeout(() => stopForSleep('睡眠定时：已暂停播放'), left);
}
function setSleepMode(mode) {
  const v = SLEEP_MODES.includes(mode) ? mode : '0';
  try {
    store.setItem('ty_sleep', v);
    if (v === '0' || v === 'track') store.removeItem('ty_sleep_until');
    else store.setItem('ty_sleep_until', String(Date.now() + parseInt(v, 10) * 60000));
  } catch (_) { }
  armSleepTimer();
  sleepUIRefresh();
}
function sleepRemainText() {
  const mode = sleepMode();
  if (mode === '0') return '未启用';
  if (mode === 'track') return '播完当前这首';
  const left = sleepUntilTs() - Date.now();
  if (left <= 0) return '00:00';
  const sec = Math.ceil(left / 1000);
  return String(Math.floor(sec / 60)).padStart(2, '0') + ':' + String(sec % 60).padStart(2, '0');
}
function sleepUIRefresh() {
  const el = $('#setSleepRemain');
  if (el) el.textContent = sleepRemainText();
}
// 全局 ended 监听里调用：track 模式消费掉这一次结束事件，不再顺播下一首
function sleepOnTrackEnded() {
  if (sleepMode() !== 'track') return false;
  stopForSleep('睡眠定时：已暂停播放');
  return true;
}
// 扫描完成的桌面通知：主页面轮询和设置页轮询都会走到，用签名去重
let lastScanNotify = { sig: '', at: 0 };
function notifyScanDone(st) {
  if (!st) return;
  const sig = `${st.total}|${st.added}|${st.updated}`;
  const now = Date.now();
  if (sig === lastScanNotify.sig && now - lastScanNotify.at < 60000) return;
  lastScanNotify = { sig, at: now };
  const added = Number(st.added) || 0;
  const updated = Number(st.updated) || 0;
  desktopNotify('曲库扫描完成',
    `新增 ${added} 首` + (updated ? ` · 更新 ${updated} 首` : '') + ` · 共 ${Number(st.total) || 0} 首`);
}

// 启动即恢复：倍速立即生效，睡眠定时按剩余时间续命
applyPlayRate();
armSleepTimer();
setInterval(sleepUIRefresh, 1000);

/* ---------------- 播放 ---------------- */

function setNowPlaying(t) {
  $('#pTitle').textContent = t ? t.title : '未在播放';
  // 播完当前这首的睡眠模式在播放条上给一行提示，到点自动暂停
  $('#pSub').textContent = (t ? `${t.artist} · ${t.album}` : '选择一首歌开始')
    + (t && sleepMode() === 'track' ? ' · 播完当前这首暂停' : '');
  // 换 src 后（部分浏览器会把 playbackRate 重置）重新套用倍速
  applyPlayRate();
  $('#pCover').innerHTML = t && t.coverKey
    ? `<img src="${coverURL(t.coverKey)}" alt="">`
    : `<span class="cover-ph">${BRAND_SVG}</span>`;
  $('#favBtn').textContent = t && S.favs.has(t.id) ? '♥' : '♡';
  $$('.tracks tr').forEach(tr => tr.classList.toggle('playing', !!t && tr.dataset.id === t.id));
  $$('.tracks tr').forEach(tr => {
    const idx = tr.querySelector('.idx');
    if (idx && tr.dataset.id) idx.textContent = tr.classList.contains('playing') ? '♪' : idx.textContent.replace('♪', '') || idx.textContent;
  });
}

function playQueue(list, idx) {
  if (!list || !list.length) return;
  S.queue = list.slice();
  S.qi = Math.max(0, Math.min(idx || 0, list.length - 1));
  renderQueue();
  saveQueue();
  playCurrent();
}

function saveQueue() {
  try {
    store.setItem('ty_queue', JSON.stringify({ q: S.queue, i: S.qi }));
  } catch (_) { /* 队列过大时忽略 */ }
}

// 播放条复位：当前曲目被删掉（刷新校验 / 删除成功）后，不能还显示"正在播放"。
// 清空 audio.src 并 load()，避免残留的旧音源继续可点。
function resetPlayerBar() {
  audio.pause();
  audio.removeAttribute('src');
  try { audio.load(); } catch (_) { /* 部分浏览器 load 会抛错，忽略 */ }
  setNowPlaying(null);
  const playBtn = $('#playBtn');
  if (playBtn) playBtn.textContent = '▶';
  const seek = $('#seek');
  if (seek) seek.value = '0';
  const ct = $('#curTime');
  if (ct) ct.textContent = '0:00';
  const dt = $('#durTime');
  if (dt) dt.textContent = '0:00';
  // 歌词区一起清空，否则全屏歌词页还留着上一首的词
  renderLyric([], '');
}

// 单曲删除成功后立刻摘掉队列里的该 id（dedupe 可能连文件删掉多条同名副本，
// 但曲目 id 只有一个，按 id 移除即可）。
function dropFromQueue(id) {
  if (!id || !S.queue.length) return;
  const cur = S.queue[S.qi];
  const q = S.queue.filter(t => t.id !== id);
  if (q.length === S.queue.length) return; // 队列里本来就没有这首
  S.queue = q;
  if (cur && cur.id === id) {
    S.qi = -1;
    resetPlayerBar();
  } else if (cur) {
    const ni = q.findIndex(t => t.id === cur.id);
    S.qi = ni >= 0 ? ni : (q.length ? 0 : -1);
  } else {
    S.qi = -1;
  }
  renderQueue();
  saveQueue();
}

function playCurrent() {
  const t = S.queue[S.qi];
  if (!t) return;
  S.preview = false;
  audio.src = streamURL(t.id);
  audio.play().catch(() => toast('浏览器拦截了自动播放，点一下播放键'));
  setNowPlaying(t);
  loadLyric(t);
  saveQueue();
  api('/api/history', { method: 'POST', body: { trackId: t.id, source: 'web', position: 0 } }).catch(() => {});
}

function nextTrack(auto) {
  if (!S.queue.length) return;
  if (S.mode === 'single' && auto) { audio.currentTime = 0; audio.play(); return; }
  if (S.mode === 'shuffle') { S.qi = Math.floor(Math.random() * S.queue.length); }
  else if (S.qi + 1 >= S.queue.length) {
    if (!auto) { S.qi = 0; } else { S.qi = 0; }
  } else S.qi++;
  playCurrent();
  renderQueue();
}

function prevTrack() {
  if (!S.queue.length) return;
  if (audio.currentTime > 3) { audio.currentTime = 0; return; }
  S.qi = S.qi <= 0 ? S.queue.length - 1 : S.qi - 1;
  playCurrent();
  renderQueue();
}

function renderQueue() {
  const box = $('#queueList');
  ensureQueueFoot();
  if (!S.queue.length) { box.innerHTML = '<p class="empty">队列是空的</p>'; return; }
  const total = S.queue.reduce((s, t) => s + (Number(t.duration) || 0), 0);
  const cur = S.queue[S.qi];
  box.innerHTML = `
    <div class="q-sum">共 ${S.queue.length} 首 · 总时长 ${esc(fmtDur(total))}${cur ? ' · 正在播放 ' + esc(cur.title) : ''}</div>
    ${S.queue.map((t, i) => `
    <div class="q-item ${i === S.qi ? 'active' : ''}" data-qi="${i}"${i === S.qi ? ' aria-current="true"' : ''}>
      <span class="n">${i === S.qi ? '♪' : i + 1}</span>
      <div class="t"><b>${esc(t.title)}</b><span>${esc(t.artist)}</span></div>
      ${t.duration ? `<span class="d">${esc(fmtDur(t.duration))}</span>` : ''}
    </div>`).join('')}`;
}

// 抽屉底部固定一行快捷键说明。index.html 不动，这里补一个 footer 节点（只建一次）。
function ensureQueueFoot() {
  const drawer = $('#queueDrawer');
  if (!drawer || drawer.querySelector('.drawer-foot')) return;
  const foot = document.createElement('div');
  foot.className = 'drawer-foot';
  foot.innerHTML = '<kbd>空格</kbd> 播放/暂停 · <kbd>Shift</kbd> + <kbd>←</kbd> / <kbd>→</kbd> 上一首/下一首';
  drawer.appendChild(foot);
}

// pruneQueue 在扫描结束后 / 启动恢复队列后清掉队列里已不存在的曲目，
// 否则播放到这些条目会一路 404，刷新后条目还赖在播放条里。
// 返回 true 表示校验成功（可能无改动），false 表示接口失败/离线（队列保持原样）。
async function pruneQueue() {
  if (!S.queue.length) return true;
  try {
    // 曲库可能超过 1000 首，limit 取大一点，避免把仍在库里的曲目误判成已删除
    const d = await api('/api/tracks?limit=5000');
    const alive = new Set((d.items || []).map(t => t.id));
    const cur = S.queue[S.qi];
    const q = S.queue.filter(t => alive.has(t.id));
    const curAlive = !!cur && alive.has(cur.id);
    if (q.length === S.queue.length && (!cur || curAlive)) return true;
    S.queue = q;
    if (curAlive) {
      S.qi = q.findIndex(t => t.id === cur.id);
    } else {
      // 当前曲目被删掉了：不要顺播下一首，直接复位播放条
      S.qi = -1;
      resetPlayerBar();
    }
    renderQueue();
    saveQueue();
    return true;
  } catch (_) {
    // 接口报错/离线：保留原队列，避免误删用户队列
    return false;
  }
}

/* ---------------- 歌词 ---------------- */

function parseLRC(text) {
  const out = [];
  text.split(/\r?\n/).forEach(line => {
    const m = line.match(/\[(\d{1,2}):(\d{1,2})(?:[.:](\d{1,3}))?\](.*)/);
    if (m) {
      const t = parseInt(m[1]) * 60 + parseInt(m[2]) + (m[3] ? parseInt(m[3].padEnd(3, '0')) / 1000 : 0);
      const txt = m[4].trim();
      if (txt) out.push({ t, txt });
    }
  });
  if (!out.length && text.trim()) {
    text.split(/\r?\n/).forEach((l, i) => { if (l.trim()) out.push({ t: i * 4, txt: l.trim() }); });
  }
  return out.sort((a, b) => a.t - b.t);
}

const LY = { lines: [], idx: -1 };
// 用户手动滚动歌词后，到这个时间戳之前不再自动跟随（单位 ms）
let lyUserScrollUntil = 0;

// 把歌词滚动容器与历史 transform 残留一起归零：换歌、清空、关闭歌词页都用它
function resetLyScroll() {
  const box = $('#lyLines');
  const body = $('#lyBody');
  if (box) box.style.transform = '';
  if (body) body.scrollTop = 0;
}

function renderLyric(lines, emptyText) {
  LY.lines = lines || [];
  LY.idx = -1;
  const box = $('#lyLines');
  if (!LY.lines.length) {
    // 空态别留一片黑：给品牌标记 + 一句说明 + 入口，和主流播放器一致
    const playing = S.preview || S.queue[S.qi];
    box.innerHTML = `<div class="ly-empty">
      <span class="ly-empty-mark">${BRAND_SVG}</span>
      <b>${esc(playing ? (emptyText || '暂无歌词') : '还没有在播放的歌曲')}</b>
      <small>${playing ? '这首歌没匹配到歌词（纯音乐或源站未收录）' : '从曲库挑一首开始，这里会跟着滚动显示歌词'}</small>
      ${playing ? '' : '<a class="btn ghost small" href="#/tracks">去挑一首</a>'}
    </div>`;
    resetLyScroll();
    return;
  }
  box.innerHTML = LY.lines.map((l, i) =>
    `<p data-i="${i}" data-t="${l.t}">${esc(l.txt)}</p>`).join('');
  box.querySelectorAll('p').forEach(el => {
    el.onclick = () => {
      const at = parseFloat(el.dataset.t);
      if (!isFinite(at)) return;
      // 用户主动点某一句：解除「手动滚动暂停跟随」，这一句立刻回到正中
      lyUserScrollUntil = 0;
      // 点歌词 = 从这一句开始播：暂停状态下也要听起来，所以顺手 play 一下；
      // 进度条与高亮立刻同步，别等下一次 timeupdate（暂停时它根本不触发）。
      try { audio.currentTime = Math.max(0, at); } catch (_) { toast('这首歌暂不支持跳到这一句'); return; }
      syncLyric(audio.currentTime);
      updateLyProgress();
      if ($('#curTime')) $('#curTime').textContent = fmtDur(audio.currentTime);
      if ($('#seek') && audio.duration && !seekDragging) {
        $('#seek').value = String((audio.currentTime / audio.duration) * 1000);
      }
      if (audio.paused) audio.play().catch(() => { });
    };
  });
  resetLyScroll();
  renderPlayerLyric();
}

// 播放器里的三行歌词：上一句 / 当前句 / 下一句，点一下进全屏歌词页
function renderPlayerLyric() {
  const box = $('#pLyric');
  if (!box) return;
  const spans = box.querySelectorAll('span');
  const lines = LY.lines;
  if (!lines.length) {
    spans[0].textContent = '';
    spans[1].textContent = (S.preview || S.queue[S.qi]) ? '暂无歌词' : '未在播放';
    spans[2].textContent = '';
    spans.forEach(s => s.classList.remove('cur'));
    return;
  }
  const idx = LY.idx;
  const pick = idx < 0 ? [0, 1, 2] : [idx - 1, idx, idx + 1];
  pick.forEach((li, k) => {
    const s = spans[k];
    if (!s) return;
    s.textContent = (li >= 0 && li < lines.length) ? lines[li].txt : '';
    s.classList.toggle('cur', k === 1 && idx >= 0);
  });
}

// 把当前歌词行滚到 #lyBody 垂直正中：用原生 scrollTop，不再动 transform。
// 旧方案（transform + body 自身 overflow 滚动）会互相叠加：body 一旦 scrollTop>0，
// 元素 rect 差值就已经扣过一次 scrollTop，再次叠加位移就跳。
function centerLine(el) {
  if (!el) return;
  const body = $('#lyBody');
  if (!body) return;
  // 用户刚手动滚动过：4 秒内不抢滚动条（点歌词行会把它清零）
  if (Date.now() < lyUserScrollUntil) return;
  const bodyH = body.clientHeight;
  if (!bodyH) return; // 歌词页还没展开（display:none），等 relayout 再来
  // 元素相对 body「内容盒顶部」的偏移：rect 差值 + 当前 scrollTop，
  // 这样与 offsetParent 布局无关，body 已有 scrollTop 时也不会重复扣减。
  // clientTop 是 body 的上边框宽度，内容盒从边框内侧开始。
  const elTop = el.getBoundingClientRect().top - body.getBoundingClientRect().top
    + body.scrollTop - body.clientTop;
  const target = elTop - (bodyH - el.offsetHeight) / 2;
  const max = Math.max(0, body.scrollHeight - body.clientHeight);
  const top = Math.max(0, Math.min(target, max));
  // 已经在该位置就别重复触发平滑滚动，避免快速换行时来回抖
  if (Math.abs(top - body.scrollTop) < 1) return;
  body.scrollTo({ top, behavior: 'smooth' });
}

// 下载回来的曲名常是「歌手 - 歌名 (版本)」拼串，直接拿去在线搜基本匹配不到。
// 这里做一次轻量清洗：有「 - / – / —」分隔且左侧像歌手名时取右侧；
// 尾部括号版本（如 (DJ版)/(Live)/(Remix)）通常是歌名的一部分，保留。
function cleanSongName(raw, singer) {
  const n = String(raw || '').trim();
  if (!n) return '';
  const sep = n.match(/\s+[-–—]\s+/);
  if (!sep) return n;
  const left = n.slice(0, sep.index).trim();
  const right = n.slice(sep.index + sep[0].length).trim();
  if (!left || !right) return n;
  const sg = String(singer || '').trim().toLowerCase();
  const l = left.toLowerCase();
  const leftIsSinger = !!sg && (l === sg || l.includes(sg) || sg.includes(l));
  // 没有歌手信息时，短的左侧多半也是歌手名（真正的歌名很少包含「 - 」）
  if (leftIsSinger || (!sg && left.length <= 20)) return right;
  return n;
}

async function loadLyric(t, online) {
  renderLyric([], '歌词加载中…');
  if (!t && !online) return;
  if (t && t.id) {
    try {
      const d = await api('/api/lyric/' + encodeURIComponent(t.id));
      if (d.lyric) {
        renderLyric(parseLRC(d.lyric));
        return;
      }
    } catch (_) { /* 本地没歌词，继续尝试在线 */ }
  }
  if (online && online.stoken) {
    try {
      const q = new URLSearchParams({
        stoken: online.stoken, source: online.source || '', id: online.id || '',
        name: online.name || '', singer: online.singer || '',
      });
      // 歌词源：auto 不传，让服务端按默认顺序找
      if (onlineOpt('lyric') !== 'auto') q.set('prefer', onlineOpt('lyric'));
      const d = await api('/api/online/lyric?' + q.toString());
      if (d.lyric) {
        renderLyric(parseLRC(d.lyric));
        return;
      }
    } catch (_) { /* 在线也没拿到就继续多源兜底 */ }
  }
  // 多源兜底：酷狗 / 网易按「歌名+歌手」再找一次（酷我直连的结果本身不带歌词）
  // 歌名先清洗掉「歌手 - 」前缀，否则拿拼串去搜几乎必然搜不到。
  const rawName = (online && online.name) || (t && (t.title || t.name)) || '';
  const sg = (online && online.singer) || (t && (t.artist || t.singer)) || '';
  const nm = cleanSongName(rawName, sg) || rawName;
  if (nm) {
    try {
      const d = await api('/api/online/enrich?name=' + encodeURIComponent(nm) + '&singer=' + encodeURIComponent(sg));
      if (d && d.lyric) {
        renderLyric(parseLRC(d.lyric));
        const st = $('#onlineStatus');
        if (st && d.lyricSource) st.title = '歌词来自 ' + d.lyricSource;
        return;
      }
    } catch (_) { }
    // 最后一路：不带 stoken，仅按清洗后的「歌名+歌手」再问一次在线歌词。
    // 后端 /api/online/lyric 要求给出 source（stoken 与 source 不能都为空），
    // 所以用曲目自带的 source，缺省取酷狗；失败就静默收尾，不让整页报错。
    try {
      const q2 = new URLSearchParams({
        source: (online && online.source) || 'kugou',
        name: nm, singer: sg,
      });
      if (onlineOpt('lyric') !== 'auto') q2.set('prefer', onlineOpt('lyric'));
      const d2 = await api('/api/online/lyric?' + q2.toString());
      if (d2 && d2.lyric) {
        renderLyric(parseLRC(d2.lyric));
        const st = $('#onlineStatus');
        if (st && d2.lyricSource) st.title = '歌词来自 ' + d2.lyricSource;
        return;
      }
    } catch (_) { }
  }
  renderLyric([], '暂无歌词（把同名 .lrc 放进歌曲目录即可）');
}

function syncLyric(cur) {
  if (!LY.lines.length) return;
  let idx = -1;
  for (let i = 0; i < LY.lines.length; i++) {
    if (LY.lines[i].t <= cur + 0.25) idx = i; else break;
  }
  if (idx === LY.idx) return;
  LY.idx = idx;
  const ps = $$('#lyLines p');
  // CSS 用的是 .cur（style.css: .ly-lines .cur），.on 保留给旧样式
  ps.forEach((p, i) => {
    p.classList.toggle('on', i === idx);
    p.classList.toggle('cur', i === idx);
  });
  if (idx >= 0 && ps[idx]) centerLine(ps[idx]);
  renderPlayerLyric();
}

// 歌词页这 4 个节点在 timeupdate（~4Hz）里被反复查询。缓存一次即可；
// 节点被重渲染掉（isConnected 为 false）时再重取，避免拿到野节点。
let lyEls = null;
function lyNodes() {
  if (lyEls && lyEls.cur && lyEls.cur.isConnected) return lyEls;
  lyEls = { cur: $('#lyCur'), dur: $('#lyDur'), seek: $('#lySeek'), play: $('#lyPlay') };
  return lyEls;
}

function updateLyProgress() {
  const n = lyNodes();
  if (!n.cur) return;
  const cur = fmtDur(audio.currentTime);
  if (n.cur.textContent !== cur) n.cur.textContent = cur;
  const dur = fmtDur(audio.duration || 0);
  if (n.dur && n.dur.textContent !== dur) n.dur.textContent = dur;
  if (n.seek && audio.duration && !seekDragging) {
    const v = String((audio.currentTime / audio.duration) * 1000);
    if (n.seek.value !== v) n.seek.value = v;
  }
  if (n.play) {
    const g = audio.paused ? '▶' : '❚❚';
    if (n.play.textContent !== g) n.play.textContent = g;
  }
}

function openLyrics() {
  const page = $('#lyricsPage');
  // 每次打开都恢复自动跟随：上一轮的手动滚动暂停不能带进新的一页
  lyUserScrollUntil = 0;
  page.classList.add('open');
  const t = S.preview ? S.previewTrack : S.queue[S.qi];
  $('#lyTitle').textContent = t ? (t.title || t.name || '') : '未在播放';
  $('#lyArtist').textContent = t ? (t.artist || t.singer || '') : '';
  const cover = S.preview ? (S.previewCover || '') : (t && t.coverKey ? coverURL(t.coverKey) : '');
  $('#lyCover').innerHTML = cover
    ? `<img src="${cover}" referrerpolicy="no-referrer" alt="">`
    : `<span class="cover-ph">${BRAND_SVG}</span>`;
  $('#lyBg').style.backgroundImage = cover ? `url("${cover}")` : 'none';
  // 格式徽标：本地曲目有 format，在线试听条目靠 ext；都没有就整块收起，不留空框
  const fmt = String((t && (t.format || t.ext)) || '').replace(/^\./, '').toUpperCase();
  const fmtEl = $('#lyFmt');
  if (fmtEl) { fmtEl.textContent = fmt; fmtEl.hidden = !fmt; }
  // 没在播放时清掉上一首的歌词，否则会留着别人的词占满整页
  if (!t) renderLyric([], '');
  updateLyProgress();
  // 刚 add('open') 时布局还没算完，clientHeight 可能为 0，等一帧再居中
  const relayout = () => {
    const ps = $$('#lyLines p');
    if (LY.idx >= 0 && ps[LY.idx]) centerLine(ps[LY.idx]);
    else if (ps.length) centerLine(ps[0]);
  };
  requestAnimationFrame(relayout);
  setTimeout(relayout, 120);
}

function closeLyrics() {
  $('#lyricsPage').classList.remove('open');
  lyUserScrollUntil = 0;
  resetLyScroll();
}

// 用户手动滚动（滚轮 / 触摸 / 按住拖动）时暂停自动跟随 4 秒。
// 绑在 #lyBody 而不是 #lyLines：滚轮事件的目标本来就是滚动容器。
(function bindLyricScrollGuard() {
  const body = $('#lyBody');
  if (!body) return;
  const pauseFollow = () => { lyUserScrollUntil = Date.now() + 4000; };
  body.addEventListener('wheel', pauseFollow, { passive: true });
  body.addEventListener('touchstart', pauseFollow, { passive: true });
  body.addEventListener('pointerdown', pauseFollow, { passive: true });
})();

/* ---------------- 交互绑定 ---------------- */

view.addEventListener('click', async (ev) => {
  // 在线结果整行可点：没点到按钮/链接时，等价于点这一行的试听
  const row = ev.target.closest('#onlineList tr, #plTracks tr');
  if (row && !ev.target.closest('button, a, input')) {
    const prev = row.querySelector('[data-act="oprev"]');
    if (prev) { prev.click(); return; }
  }
  // 点在线结果的封面 = 试听（和点 ▶ 等价）
  const cov = ev.target.closest('img.o-cover');
  if (cov) {
    const row = cov.closest('tr');
    const prev = row && row.querySelector('[data-act="oprev"]');
    if (prev) { prev.click(); return; }
  }
  const card = ev.target.closest('[data-href]');
  if (card && !ev.target.closest('[data-act]')) {
    // 整张卡片（封面和标题都算）进详情页；想「直接听整张」用封面右下角的 ▶ 按钮（带 data-act）。
    // 以前点封面会跳去播放，用户点专辑看到的是「怎么突然放歌了」，就是这里。
    location.hash = card.dataset.href;
    return;
  }
  const el = ev.target.closest('[data-act]');
  if (!el) return;
  const act = el.dataset.act;
  const tracks = view._tracks || [];

  try {
    if (act === 'play') {
      const i = parseInt(el.dataset.idx || '0', 10) || 0;
      if (!tracks.length || i < 0 || i >= tracks.length) {
        // 行可能是上一页残留的 DOM（或列表已被清空）：宁可提示，也不能放错歌
        toast('列表已更新，请重新点一次');
        return;
      }
      playQueue(tracks, i);
    } else if (act === 'playalbum' || act === 'playlist') {
      ev.stopPropagation();
      const albumId = el.dataset.id || location.hash.split('/').pop();
      const d = await api('/api/album/' + encodeURIComponent(albumId));
      playQueue(d.tracks || [], 0);
    } else if (act === 'playall' || act === 'playartist' || act === 'queueall') {
      playQueue(tracks, 0);
    } else if (act === 'album') {
      location.hash = '#/album/' + el.dataset.id;
    } else if (act === 'artist') {
      if (el.dataset.id) location.hash = '#/artist/' + el.dataset.id;
    } else if (act === 'fav') {
      const id = el.dataset.id;
      const on = !S.favs.has(id);
      await api('/api/favorite', { method: 'POST', body: { trackId: id, on } });
      if (on) S.favs.add(id); else S.favs.delete(id);
      el.textContent = on ? '♥' : '♡';
      el.classList.toggle('row-fav', on);
      const cur = S.queue[S.qi];
      if (cur && cur.id === id) $('#favBtn').textContent = on ? '♥' : '♡';
      toast(on ? '已收藏' : '已取消收藏');
    } else if (act === 'addpl') {
      const list = await api('/api/playlists');
      const opts = (list.items || []).map(p => `<option value="${esc(p.id)}">${esc(p.name)}（${p.trackCount}）</option>`).join('');
      const res = await dialog({
        title: '加入歌单',
        body: `
          ${opts ? `<div class="field"><span>选择已有歌单</span><select id="dlgPl">${opts}</select></div>` : ''}
          <div class="field"><span>或新建歌单（留空则用上面选中的）</span><input id="dlgPlNew" placeholder="例如：通勤"></div>`,
        okText: '加入',
      });
      if (!res) return;
      const newName = ($('#dlgPlNew')?.value || '').trim();
      const chosen = $('#dlgPl')?.value || '';
      let pid = chosen;
      if (newName) {
        const p = await api('/api/playlists', { method: 'POST', body: { name: newName } });
        pid = p.id;
      }
      if (!pid) { toast('请选择或新建一个歌单'); return; }
      await api(`/api/playlist/${encodeURIComponent(pid)}/tracks`, { method: 'POST', body: { trackId: el.dataset.id } });
      toast('已加入歌单');
      loadSidePlaylists();
    } else if (act === 'oprev') {
      // 解析可能要几秒（尤其要走别的源兜底），按钮先进入忙碌态，别让人以为没反应
      const label = el.textContent;
      el.disabled = true;
      el.textContent = '…';
      try {
        await playPreview({
          source: el.dataset.src, id: el.dataset.id, token: el.dataset.token,
          name: el.dataset.name, singer: el.dataset.singer, album: el.dataset.album,
          cover: el.dataset.cover, duration: Number(el.dataset.dur) || 0,
        });
      } finally {
        el.disabled = false;
        el.textContent = label;
      }
    } else if (act === 'dl') {
      window.open(streamURL(el.dataset.id) + '&download=1', '_blank');
    } else if (act === 'share') {
      await shareCopy('track', el.dataset.id);
    } else if (act === 'sharealbum') {
      await shareCopy('album', el.dataset.id);
    } else if (act === 'sharepl') {
      await shareCopy('playlist', el.dataset.id);
    } else if (act === 'info') {
      try {
        const t = await api('/api/track/' + encodeURIComponent(el.dataset.id));
        const rows = [
          ['标题', t.title], ['艺术家', t.artist], ['专辑', t.album],
          ['格式', (t.format || '').toUpperCase()],
          ['大小', fmtSize(t.size)],
          ['时长', fmtDur(t.duration)],
          ['码率', t.bitrate ? t.bitrate + ' kbps' : ''],
          ['采样率', t.sampleRate ? (t.sampleRate / 1000) + ' kHz' : ''],
          ['声道', t.channels || ''],
          ['位深', t.bitsPerSample ? t.bitsPerSample + ' bit' : ''],
          ['路径', t.path],
        ].filter(([, v]) => v !== '' && v !== undefined && v !== null);
        await dialog({
          title: '文件信息',
          body: `<div class="kv">${rows.map(([k, v]) =>
            `<div><span>${esc(k)}</span><b>${esc(String(v))}</b></div>`).join('')}</div>`,
          okText: '知道了',
        });
      } catch (e) { toast(e.message); }
    } else if (act === 'page') {
      // 只替换列表容器，不整页重渲染：滚动位置和已加载的数据都保住
      const ctx = el.dataset.ctx || '';
      rememberPage(ctx, parseInt(el.dataset.page || '1', 10) || 1);
      const wrap = el.closest('.tracks-wrap');
      if (wrap) {
        const top = wrap.getBoundingClientRect().top + window.scrollY - 90;
        if (wrap.dataset.kind === 'online' && onlinePageRender[ctx]) {
          wrap.outerHTML = onlinePageRender[ctx]();
          // 翻页是新 DOM：音质/大小重新补一遍（缓存命中就不再发请求）
          // 不拼选择器：ctx 里可能带引号/反斜杠，按 dataset 精确比对更稳
          const fresh = Array.from(view.querySelectorAll('.tracks-wrap'))
            .find(w => w.dataset.ctx === ctx) || null;
          if (fresh) enrichMeta(fresh);
        } else {
          // 域名由 data-ctxname 显式带出来，不靠 ctx.split(':') 猜（域名里可能有冒号）
          wrap.outerHTML = trackTable(tracks, wrap.dataset.ctxname || '');
        }
        window.scrollTo({ top: Math.max(0, top), behavior: 'smooth' });
      }
    } else if (act === 'deltrack') {
      const hit = (tracks || []).find(x => x.id === el.dataset.id);
      const delId = el.dataset.id;
      // 三选一：移出曲库 / 进回收站 / 彻底删除。默认项跟着本机偏好走。
      const mode = await askDeleteMode('删除歌曲',
        hit ? `<p class="hint" style="margin-top:0">《${esc(hit.title)}》</p>` : '');
      if (!mode) return;
      const d = await api('/api/track/' + encodeURIComponent(delId) + '?mode=' + encodeURIComponent(mode), { method: 'DELETE' });
      toast(deleteToast(mode, d));
      // 删完立刻从播放队列摘掉，避免播放条还留着能点但播不出声的条目
      dropFromQueue(delId);
      route();
    } else if (act === 'delalbum') {
      const mode = await askDeleteMode('删除专辑',
        '<p class="hint" style="margin-top:0">这张专辑的全部歌曲都按下面的方式处理。</p>');
      if (!mode) return;
      const d = await api('/api/album/' + encodeURIComponent(el.dataset.id) + '?mode=' + encodeURIComponent(mode), { method: 'DELETE' });
      toast(deleteToast(mode, d));
      location.hash = '#/albums';
    } else if (act === 'delartist') {
      const mode = await askDeleteMode('删除艺术家',
        '<p class="hint" style="margin-top:0">这位艺术家的全部歌曲都按下面的方式处理。</p>');
      if (!mode) return;
      const d = await api('/api/artist/' + encodeURIComponent(el.dataset.id) + '?mode=' + encodeURIComponent(mode), { method: 'DELETE' });
      toast(deleteToast(mode, d));
      location.hash = '#/artists';
    } else if (act === 'odl') {
      await downloadItem({
        source: el.dataset.src, id: el.dataset.id, token: el.dataset.token,
        name: el.dataset.name, singer: el.dataset.singer,
        album: el.dataset.album, cover: el.dataset.cover || '',
      }, el);
    } else if (act === 'oalt') {
      // 换源：列出其他源的近似版本，每行可试听，选中即播
      await openAltPicker({
        source: el.dataset.src, id: el.dataset.id, token: el.dataset.token,
        name: el.dataset.name, singer: el.dataset.singer,
        album: el.dataset.album, cover: el.dataset.cover || '',
        duration: Number(el.dataset.dur) || 0,
      }, { mode: 'play' });
    } else if (act === 'goDir') {
      const root = el.dataset.root || '';
      const p = el.dataset.path || '';
      location.hash = `#/folders?root=${encodeURIComponent(root)}&path=${encodeURIComponent(p)}`;
    } else if (act === 'delpl') {
      if (!confirm('确定删除这个歌单？')) return;
      await api('/api/playlist/' + encodeURIComponent(el.dataset.id), { method: 'DELETE' });
      toast('已删除');
      location.hash = '#/home';
      loadSidePlaylists();
    }
  } catch (e) { toast(e.message); }
});

$('#queueList').addEventListener('click', (ev) => {
  const it = ev.target.closest('[data-qi]');
  if (!it) return;
  S.qi = parseInt(it.dataset.qi);
  playCurrent();
  renderQueue();
});

$('#playBtn').onclick = () => {
  // 试听模式下队列是空的，但 audio 已经有 src，同样要能暂停/继续
  if (audio.src) {
    if (audio.paused) audio.play().catch(() => toast('浏览器拦截了自动播放'));
    else audio.pause();
    return;
  }
  if (!S.queue.length) return;
  if (audio.paused) { audio.play(); } else audio.pause();
};
audio.addEventListener('play', () => { $('#playBtn').textContent = '❚❚'; });
audio.addEventListener('pause', () => { $('#playBtn').textContent = '▶'; });
audio.addEventListener('ended', () => {
  // 「播完当前这首」模式：消费掉这次结束事件，暂停而不是顺播下一首
  if (sleepOnTrackEnded()) return;
  nextTrack(true);
});
// 真实用户最常撞的坑：歌单/队列里还留着已被删掉或移走的文件，
// 点下去只会在控制台报 NotSupportedError，界面毫无反馈。
audio.addEventListener('error', async () => {
  const t = S.queue[S.qi];
  const code = audio.error ? audio.error.code : 0;
  $('#playBtn').textContent = '▶';
  // 在线试听失败：把服务端的真实原因捞出来（上游 502 / 没有直链 / 试听片段），
  // 并且当场把这一行标成不可播，避免用户反复点同一首。
  if (S.preview) {
    let msg = audio.error ? audio.error.message : '未知错误';
    try {
      const r = await fetch(audio.currentSrc || audio.src, { headers: { Authorization: 'Bearer ' + S.token } });
      if (!r.ok) {
        const j = await r.json().catch(() => null);
        msg = (j && (j.message || j.error)) || ('HTTP ' + r.status);
      }
    } catch (_) { /* 拿不到就用原生错误 */ }
    toast('试听失败：' + msg);
    desktopNotify('播放失败', '试听「' + ((S.lastPreviewItem && S.lastPreviewItem.name) || '当前歌曲') + '」：' + msg);
    if (S.previewKey) {
      // 一次失败多半是源站抖动（502/超时），不能把整行永久拉黑：
      // 记成 soft，行不变灰、按钮不禁用，只提示「刚才失败」，90 秒后自动清掉。
      const k = S.previewKey;
      probeMap[k] = { playable: false, soft: true, reason: msg, at: Date.now() };
      applyProbeMarks();
      setTimeout(() => {
        const cur = probeMap[k];
        if (cur && cur.soft) { delete probeMap[k]; applyProbeMarks(); }
      }, 90000);
    }
    // 直链失效（404/410）时直接弹其他源的候选列表，别让用户卡在这一步
    if (S.lastPreviewItem && /HTTP (404|410)|no direct url|已失效/.test(msg)) {
      await pickAlternative(S.lastPreviewItem);
    }
    return;
  }
  if (code === 4) {
    toast(`无法播放「${t ? t.title : '当前歌曲'}」：文件可能已被移动或删除，正在重新扫描`);
    desktopNotify('播放失败', '「' + (t ? t.title : '当前歌曲') + '」文件可能已被移动或删除');
    api('/api/scan', { method: 'POST' }).then(() => pollScan()).catch(() => {});
  } else if (code === 2) {
    toast('网络中断，稍后重试');
    desktopNotify('播放失败', '网络中断，稍后重试');
  } else {
    toast('播放失败：' + (audio.error ? audio.error.message : '未知错误'));
    desktopNotify('播放失败', '「' + (t ? t.title : '当前歌曲') + '」' + (audio.error ? audio.error.message : '未知错误'));
  }
});
audio.addEventListener('loadedmetadata', () => {
  $('#durTime').textContent = fmtDur(audio.duration);
  rescueShortClip();
});
audio.addEventListener('timeupdate', () => {
  $('#curTime').textContent = fmtDur(audio.currentTime);
  if (audio.duration && !seekDragging) $('#seek').value = String((audio.currentTime / audio.duration) * 1000);
  syncLyric(audio.currentTime);
  updateLyProgress();
});
// 拖动期间不回写 value：否则 timeupdate 会把拇指弹回旧位置，观感就是「拉不动」
let seekDragging = false;
function bindSeekDrag(el) {
  if (!el) return;
  const on = () => { seekDragging = true; };
  const off = () => { seekDragging = false; el.blur(); };
  ['pointerdown', 'touchstart', 'mousedown'].forEach(t => el.addEventListener(t, on, { passive: true }));
  ['pointerup', 'pointercancel', 'touchend', 'mouseup', 'change', 'blur'].forEach(t => el.addEventListener(t, off));
}
bindSeekDrag($('#seek'));
bindSeekDrag($('#lySeek'));
$('#seek').addEventListener('input', (e) => {
  if (audio.duration) audio.currentTime = (parseInt(e.target.value) / 1000) * audio.duration;
});
$('#volume').addEventListener('input', (e) => { audio.volume = parseInt(e.target.value) / 100; });
$('#nextBtn').onclick = () => nextTrack(false);
$('#prevBtn').onclick = () => prevTrack();
$('#modeBtn').onclick = () => {
  S.mode = S.mode === 'loop' ? 'single' : S.mode === 'single' ? 'shuffle' : 'loop';
  store.setItem('ty_mode', S.mode);
  $('#modeBtn').textContent = S.mode === 'single' ? '↻¹' : S.mode === 'shuffle' ? '⤨' : '↻';
  $('#modeBtn').title = S.mode === 'single' ? '单曲循环' : S.mode === 'shuffle' ? '随机播放' : '列表循环';
};
$('#favBtn').onclick = async () => {
  const t = S.queue[S.qi];
  if (!t) return;
  const on = !S.favs.has(t.id);
  await api('/api/favorite', { method: 'POST', body: { trackId: t.id, on } });
  if (on) S.favs.add(t.id); else S.favs.delete(t.id);
  $('#favBtn').textContent = on ? '♥' : '♡';
  toast(on ? '已收藏' : '已取消收藏');
};
$('#queueBtn').onclick = () => { $('#queueDrawer').classList.toggle('open'); $('#lyricsPanel').classList.remove('open'); };
$('#lyricBtn').onclick = () => { openLyrics(); $('#queueDrawer').classList.remove('open'); };
$('#pLyric').onclick = openLyrics;
$('#pCover').onclick = openLyrics;
$('#lyClose').onclick = closeLyrics;
// 全屏：只对 document.documentElement 请求，退出靠同一按钮或 Esc
$('#lyExpand').onclick = () => {
  const el = document.documentElement;
  if (document.fullscreenElement) {
    if (document.exitFullscreen) document.exitFullscreen().catch(() => {});
  } else if (el.requestFullscreen) {
    el.requestFullscreen().catch(() => toast('当前浏览器不支持全屏'));
  } else {
    toast('当前浏览器不支持全屏');
  }
};
document.addEventListener('fullscreenchange', () => {
  const b = $('#lyExpand');
  if (b) b.textContent = document.fullscreenElement ? '⤡' : '⛶';
});
$('#lyPlay').onclick = () => $('#playBtn').click();
$('#lyPrev').onclick = () => prevTrack();
$('#lyNext').onclick = () => nextTrack(false);
$('#lySeek').addEventListener('input', (e) => {
  if (audio.duration) audio.currentTime = (parseInt(e.target.value) / 1000) * audio.duration;
});
const inEditable = (el) => {
  if (!el || !el.tagName) return false;
  const t = el.tagName;
  return t === 'INPUT' || t === 'TEXTAREA' || t === 'SELECT' || el.isContentEditable === true;
};
document.addEventListener('keydown', (e) => {
  // 洛雪自定义源那些 textarea 里按 Esc 是在取消输入，不该把歌词页一起关掉
  if (e.key === 'Escape' && !inEditable(e.target)) closeLyrics();
});
// <span role="tab|button"> 拿到焦点后，Enter/Space 要等价于点击（原生 button 自己会处理）
document.addEventListener('keydown', (e) => {
  if (e.key !== 'Enter' && e.key !== ' ' && e.key !== 'Spacebar') return;
  const t = e.target;
  if (!t || !t.matches || !t.matches('[role="tab"],[role="button"],[role="switch"]')) return;
  if (t.tagName === 'BUTTON' || t.tagName === 'A' || t.tagName === 'INPUT') return;
  e.preventDefault();
  t.click();
});
$$('[data-close]').forEach(b => b.onclick = () => $('#queueDrawer').classList.remove('open'));


$('#searchBtn').onclick = doSearch;
$('#searchInput').addEventListener('keydown', (e) => { if (e.key === 'Enter') doSearch(); });
function doSearch() {
  const q = $('#searchInput').value.trim();
  if (q) location.hash = '#/search/' + encodeURIComponent(q);
}

$('#newPlaylist').onclick = async () => {
  const res = await dialog({
    title: '新建歌单',
    body: '<div class="field"><span>名称</span><input id="dlgPlName" placeholder="例如：深夜循环"></div>',
    okText: '创建',
  });
  if (!res) return;
  const name = ($('#dlgPlName')?.value || '').trim();
  if (!name) { toast('名称不能为空'); return; }
  await api('/api/playlists', { method: 'POST', body: { name } });
  toast('已创建');
  loadSidePlaylists();
};

$('#scanBtn').onclick = async () => {
  const d = await api('/api/scan', { method: 'POST' });
  toast(d.started ? '已开始扫描' : '扫描已在进行中');
  pollScan();
};

async function pollScan() {
  if (S.scanning) return;
  S.scanning = true;
  const tick = async () => {
    try {
      const st = await api('/api/scan');
      const el = $('#scanState');
      if (st.running) {
        el.textContent = `扫描中 ${st.done}/${st.total}`;
        if (st.total) $('#scanBtn').textContent = `${Math.round((st.done / st.total) * 100)}%`;
        setTimeout(tick, 800);
      } else {
        S.scanning = false;
        el.textContent = `扫描：${st.total} 首 · 新增 ${st.added} · 更新 ${st.updated}`;
        $('#scanBtn').textContent = '扫描曲库';
        notifyScanDone(st);
        if (st.total) { route(); loadSidePlaylists(); pruneQueue(); }
      }
    } catch (_) { S.scanning = false; }
  };
  tick();
}

$('#logoutBtn').onclick = () => logout(false);

// 删除弹窗的默认选中项要跟着设置里的 deleteMode 走。
// 用户可能没进过设置页就直接删歌，所以这里懒加载一次并缓存，保存设置时再刷新缓存。
let deletePrefCache = null;
async function deletePrefs() {
  if (!deletePrefCache) {
    try {
      const s = await api('/api/settings');
      const st = (s && s.settings) || {};
      deletePrefCache = {
        delPref: st.deleteMode === 'file' ? 'file' : st.deleteMode === 'lib' ? 'lib' : 'ask',
        trashOn: !st.trashOff,
      };
    } catch (_) {
      deletePrefCache = { delPref: 'ask', trashOn: true };
    }
  }
  return deletePrefCache;
}

// 删除弹窗默认选中项：本机偏好 ty_del_pref（lib|trash|purge）优先；
// 没设过就按服务端 deleteMode 推一个（file 且关了回收站 = purge），再退到 lib。
const DEL_MODES = ['lib', 'trash', 'purge'];
function delPrefSaved() {
  const s = deletePrefCache || {};
  if (s.delPref === 'file') return s.trashOn === false ? 'purge' : 'trash';
  return 'lib';
}
function delPrefDefault() {
  let v = '';
  try { v = store.getItem('ty_del_pref') || ''; } catch (_) { }
  return DEL_MODES.indexOf(v) >= 0 ? v : delPrefSaved();
}

// 三选一删除弹窗：lib=只移出曲库 / trash=文件进回收站 / purge=彻底删除。
// 返回 lib|trash|purge，取消返回 null；确定时把选择记进本机偏好，下次默认还是它。
// 删除结果提示：后端现在会把「几个文件没删掉」也回过来（failed）。
// 这种情况必须说清楚——文件还在盘上，重扫就会回来，不然用户以为删干净了。
function deleteToast(mode, d) {
  const nFiles = Number(d && d.files) || 0;
  const bad = Number(d && d.failed) || 0;
  const base = mode === 'lib' ? '已移出曲库（文件保留）'
    : mode === 'trash' ? `已放进回收站${nFiles ? `（${nFiles} 个文件）` : ''}`
    : `已彻底删除${nFiles ? `（${nFiles} 个文件）` : ''}`;
  return bad > 0 ? `${base}；但有 ${bad} 个文件没删掉（可能正被占用），重扫会回来` : base;
}

async function askDeleteMode(title, extraHint) {
  await deletePrefs();
  const pref = delPrefDefault();
  const radio = (v, label, hint) => `<label class="pick"><input type="radio" name="delMode" value="${v}"
      ${pref === v ? 'checked' : ''}>
      <span><b>${label}</b><small>${hint}</small></span></label>`;
  const mode = await dialog({
    title,
    body: `${extraHint || ''}
      ${radio('lib', '仅移出曲库', '文件保留，重扫不收录')}
      ${radio('trash', '删除文件并放进回收站', '文件移到回收站，可在 设置→曲库→删除与回收站 恢复')}
      ${radio('purge', '彻底删除文件', '彻底删除，不可恢复')}`,
    okText: '确定',
    onMount: (el) => {
      // 选中「彻底删除」时把确定按钮标成危险色，让人再看一眼
      const ok = $('#dlgOk');
      const sync = () => {
        const on = el.querySelector('input[name="delMode"]:checked');
        ok.classList.toggle('danger', !!(on && on.value === 'purge'));
      };
      el.querySelectorAll('input[name="delMode"]').forEach(r => r.addEventListener('change', sync));
      sync();
    },
    onOk: () => {
      const picked = document.querySelector('#dlgBody input[name="delMode"]:checked');
      const v = (picked && DEL_MODES.indexOf(picked.value) >= 0) ? picked.value : 'lib';
      try { store.setItem('ty_del_pref', v); } catch (_) { }
      return v;
    },
  });
  return mode || null;
}

/* ---------------- 界面偏好：强调色 / 密度 / 动效 / 首页卡片 ----------------
   全部只存这台设备的 localStorage，不进服务端 settings：
   主题 ty_theme（index.html 的首帧内联脚本也读它，所以键名不能改）、
   强调色 ty_accent、列表密度 ty_density、动效强度 ty_motion、
   首页卡片顺序与显隐 ty_home_cards（JSON 数组，元素 {id, shown}）。 */

// 四档强调色：浅色用深一档 + 白字，暗色用亮一档 + 深墨，保证两种底色下都过 AA。
const ACCENT_PRESETS = {
  cyan: { name: '青', light: '#08645A', dark: '#4FD2BE', inkLight: '#FFFFFF', inkDark: '#04120F' },
  blue: { name: '蓝', light: '#0B63A8', dark: '#63B3ED', inkLight: '#FFFFFF', inkDark: '#04121C' },
  purple: { name: '紫', light: '#6B4FBB', dark: '#B39DFF', inkLight: '#FFFFFF', inkDark: '#12072B' },
  orange: { name: '橙', light: '#9A5B18', dark: '#F0A45C', inkLight: '#FFFFFF', inkDark: '#241202' },
};

// #RRGGBB -> "r, g, b"，用来现场拼 wash / ring 的 rgba，换色时不用再列一张表
function hexRGB(h) {
  const v = String(h || '').replace('#', '');
  const full = v.length === 3 ? v.split('').map(c => c + c).join('') : v;
  const n = parseInt(full, 16);
  if (!isFinite(n)) return '8, 100, 90';
  return `${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255}`;
}

function accentKey() {
  try {
    const v = store.getItem('ty_accent');
    return ACCENT_PRESETS[v] ? v : 'cyan';
  } catch (_) { return 'cyan'; }
}

// 写 CSS 变量而不是换样式表：切换是即时的，不需要重新加载任何东西。
// 深浅两套值在这里算，所以 applyTheme 每次切完都要再调一次本函数。
function applyAccent(key) {
  const k = ACCENT_PRESETS[key] ? key : 'cyan';
  const p = ACCENT_PRESETS[k];
  const root = document.documentElement;
  const dark = root.classList.contains('dark');
  const base = dark ? p.dark : p.light;
  const rgb = hexRGB(base);
  root.setAttribute('data-accent', k);   // 给 style.css 的属性选择器兜底（首帧/禁 JS）
  root.style.setProperty('--accent', base);
  root.style.setProperty('--accent-ink', dark ? p.inkDark : p.inkLight);
  root.style.setProperty('--accent-wash', `rgba(${rgb}, ${dark ? 0.10 : 0.06})`);
  root.style.setProperty('--accent-wash-strong', `rgba(${rgb}, ${dark ? 0.18 : 0.12})`);
  root.style.setProperty('--accent-soft', `rgba(${rgb}, ${dark ? 0.16 : 0.11})`);
  root.style.setProperty('--accent-ring', `rgba(${rgb}, ${dark ? 0.32 : 0.26})`);
  // 设置页里的色点选中态（✓ + 描边）跟着一起刷新；
  // 色点本身也用当前主题那一档的色值，暗色下才不是一团发闷的深色
  const dots = $$('#setAccentDots [data-accent-key]');
  dots.forEach(b => {
    const p2 = ACCENT_PRESETS[b.dataset.accentKey];
    if (p2) {
      b.style.setProperty('--dot', dark ? p2.dark : p2.light);
      b.style.setProperty('--dot-ink', dark ? p2.inkDark : p2.inkLight);
    }
    const on = b.dataset.accentKey === k;
    b.classList.toggle('on', on);
    b.setAttribute('aria-pressed', on ? 'true' : 'false');
    if (!b.querySelector('.acc-tick')) {
      if (on) b.insertAdjacentHTML('beforeend', '<span class="acc-tick" aria-hidden="true">✓</span>');
    } else if (!on) {
      const t = b.querySelector('.acc-tick');
      if (t) t.remove();
    }
  });
}

function setAccent(key) {
  const k = ACCENT_PRESETS[key] ? key : 'cyan';
  try { store.setItem('ty_accent', k); } catch (_) { /* 隐私模式忽略 */ }
  applyAccent(k);
}

const DENSITY_LABEL = { compact: '紧凑', normal: '标准', cozy: '宽松' };
function densityMode() {
  try {
    const v = store.getItem('ty_density');
    return DENSITY_LABEL[v] ? v : 'normal';
  } catch (_) { return 'normal'; }
}
function setDensity(v) {
  const k = DENSITY_LABEL[v] ? v : 'normal';
  try { store.setItem('ty_density', k); } catch (_) { }
  document.documentElement.setAttribute('data-density', k);
}

function motionMode() {
  try { return store.getItem('ty_motion') === 'reduced' ? 'reduced' : 'normal'; } catch (_) { return 'normal'; }
}
function setMotion(v) {
  const k = v === 'reduced' ? 'reduced' : 'normal';
  try { store.setItem('ty_motion', k); } catch (_) { }
  const root = document.documentElement;
  if (k === 'reduced') root.setAttribute('data-motion', 'reduced');
  else root.removeAttribute('data-motion');
}

/* 首页卡片：默认四张，顺序与显隐由 ty_home_cards 决定。
   读的时候做一次收敛——认不出的 id 丢掉、缺的补到末尾，
   这样以后新增卡片不会被老配置藏掉，老配置也不会把布局撑坏。 */
const HOME_CARD_IDS = ['roam', 'fav', 'recent', 'added'];
const HOME_CARD_LABEL = { roam: '漫游', fav: '收藏', recent: '最近播放', added: '最近添加' };

function homeCardsDefault() {
  return HOME_CARD_IDS.map(id => ({ id, shown: true }));
}
function homeCardsConfig() {
  let raw = null;
  try { raw = JSON.parse(store.getItem('ty_home_cards') || 'null'); } catch (_) { raw = null; }
  const out = [];
  if (Array.isArray(raw)) {
    raw.forEach(it => {
      const id = it && it.id;
      if (HOME_CARD_IDS.indexOf(id) >= 0 && !out.some(x => x.id === id)) {
        out.push({ id, shown: it.shown !== false });
      }
    });
  }
  HOME_CARD_IDS.forEach(id => { if (!out.some(x => x.id === id)) out.push({ id, shown: true }); });
  return out;
}
function saveHomeCards(list) {
  const clean = (list || [])
    .filter(it => it && HOME_CARD_IDS.indexOf(it.id) >= 0)
    .map(it => ({ id: it.id, shown: it.shown !== false }));
  try { store.setItem('ty_home_cards', JSON.stringify(clean)); } catch (_) { }
  return clean;
}

/* 主题：auto → light → dark 三态循环，存在 store 的 ty_theme 键。
   首帧那段内联脚本负责"首屏不闪"，这里负责运行期切换与按钮状态回填。 */
const THEME_MODES = ['auto', 'light', 'dark'];
const THEME_LABEL = { auto: '跟随系统', light: '浅色', dark: '深色' };

function prefersDark() {
  return !!(window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches);
}

function applyTheme(mode) {
  const dark = mode === 'dark' || (mode === 'auto' && prefersDark());
  const root = document.documentElement;
  root.classList.toggle('dark', dark);
  root.setAttribute('data-theme', dark ? 'dark' : 'light');
  const meta = document.querySelector('meta[name="theme-color"]');
  // 与 palette 的 --surface 对齐：浅 #D8E2DF / 深 #0D1416，地址栏颜色和页面底同色
  if (meta) meta.setAttribute('content', dark ? '#0D1416' : '#D8E2DF');
  const btn = $('#themeBtn');
  if (btn) {
    btn.textContent = mode === 'dark' ? '◑ ' + THEME_LABEL[mode]
      : mode === 'light' ? '◐ ' + THEME_LABEL[mode] : '◒ ' + THEME_LABEL[mode];
    btn.title = `外观：${THEME_LABEL[mode]}（点击切换）`;
    btn.setAttribute('aria-label', `外观：${THEME_LABEL[mode]}，点击切换到下一种`);
    btn.dataset.mode = mode;
  }
  // 强调色在深浅两套里取不同的值（浅色深一档、暗色亮一档），所以每次切主题都要重刷
  applyAccent(accentKey());
  // 设置页的分段控件与顶栏按钮共用同一个状态：从顶栏切完，设置页要跟着走
  syncThemeSeg(mode);
}

// 设置页「主题」分段控件的选中态回填（控件不存在时直接跳过）
function syncThemeSeg(mode) {
  const box = $('#setThemeSeg');
  if (!box) return;
  $$('#setThemeSeg [data-seg]').forEach(b => {
    const on = b.dataset.seg === mode;
    b.classList.toggle('on', on);
    b.setAttribute('aria-pressed', on ? 'true' : 'false');
    const mark = b.querySelector('.seg-mark');
    if (mark) mark.textContent = on ? '✓' : '';
  });
}

function currentTheme() {
  try {
    const v = store.getItem('ty_theme');
    return THEME_MODES.includes(v) ? v : 'auto';
  } catch (_) { return 'auto'; }
}

function themeCycle() {
  const next = THEME_MODES[(THEME_MODES.indexOf(currentTheme()) + 1) % THEME_MODES.length];
  try { store.setItem('ty_theme', next); } catch (_) { /* 隐私模式忽略 */ }
  applyTheme(next);
}

if ($('#themeBtn')) {
  $('#themeBtn').onclick = themeCycle;
  applyTheme(currentTheme());
  // 跟随系统模式下，系统切换深浅时同步（supported in Chrome 79+）
  if (window.matchMedia) {
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const onChange = () => { if (currentTheme() === 'auto') applyTheme('auto'); };
    if (mq.addEventListener) mq.addEventListener('change', onChange);
    else if (mq.addListener) mq.addListener(onChange);
  }
}

// 密度 / 动效与主题一样，属于「这台设备」的外观偏好，启动时就套上
setDensity(densityMode());
setMotion(motionMode());

$('#menuBtn').onclick = () => $('.sidebar').classList.toggle('open');
$('#loginForm').addEventListener('submit', doLogin);

document.addEventListener('keydown', (e) => {
  // 在输入框/下拉框/可编辑区域里打字时不要抢空格和方向键
  if (e.target && e.target.closest && e.target.closest('input, textarea, select, [contenteditable]')) return;
  if (e.code === 'Space') { e.preventDefault(); $('#playBtn').click(); }
  if (e.code === 'ArrowRight' && e.shiftKey) nextTrack(false);
  if (e.code === 'ArrowLeft' && e.shiftKey) prevTrack();
});

window.addEventListener('hashchange', route);

/* ---------------- 侧栏 / 启动 ---------------- */

async function loadSidePlaylists() {
  try {
    const d = await api('/api/playlists');
    $('#sidePlaylists').innerHTML = (d.items || []).map(p =>
      `<a href="#/playlist/${p.id}">${esc(p.name)} <span style="color:#5d6d7e">${p.trackCount}</span></a>`).join('') ||
      '<div style="padding:6px 12px;color:#5d6d7e;font-size:12px">还没有歌单</div>';
  } catch (_) { }
}

/* ---------------- 曲库目录管理 ---------------- */

async function renderRoots() {
  const box = $('#rootsList');
  try {
    const d = await api('/api/library/roots');
    box.innerHTML = (d.items || []).map(r => `
      <div class="root-item">
        <div class="p">${esc(r.path)}${r.available ? '' : ' <span class="warn">（不可访问）</span>'}</div>
        <div class="n">${r.trackCount} 首</div>
        <button class="icon-btn" data-delroot="${esc(r.path)}" title="移除">×</button>
      </div>`).join('') || '<p class="empty">还没有目录</p>';
    $$('[data-delroot]').forEach(b => {
      b.onclick = async () => {
        if (!confirm('移除这个目录？该目录下的曲目会从库中删除（不会动磁盘文件）')) return;
        await api('/api/library/roots?path=' + encodeURIComponent(b.dataset.delroot), { method: 'DELETE' });
        toast('已移除');
        renderRoots();
        route();
      };
    });
  } catch (e) {
    box.innerHTML = `<p class="empty">${esc(e.message)}</p>`;
  }
}

function bindRootsModal() {
  $('#rootsBtn').onclick = () => {
    $('#rootsModal').classList.remove('hidden');
    renderRoots();
  };
  $('#rootsClose').onclick = () => $('#rootsModal').classList.add('hidden');
  $('#rootsModal').addEventListener('click', (e) => {
    if (e.target.id === 'rootsModal') $('#rootsModal').classList.add('hidden');
  });
  $('#rootAdd').onclick = async () => {
    const p = $('#rootInput').value.trim();
    if (!p) return;
    try {
      const d = await api('/api/library/roots', { method: 'POST', body: { path: p } });
      $('#rootInput').value = '';
      toast(d.added ? '已添加，开始扫描' : '目录已存在');
      renderRoots();
      pollScan();
    } catch (e) {
      toast(e.message);
    }
  };
}

// 弱口令横幅：后端 /api/settings 已经给出 weakPassword（默认 admin/admin 时为 true）。
// 这条必须在界面上可见——口令弱不弱是唯一「不看就永远不知道」的风险。
async function checkWeakPassword() {
  const bar = $('#weakPwBar');
  if (!bar) return;
  const close = $('#weakPwClose');
  if (close) {
    close.onclick = () => {
      sess.setItem('ty_weakpw_hide', '1'); // 只挡本次会话，下次打开还会提醒
      bar.classList.add('hidden');
    };
  }
  if (sess.getItem('ty_weakpw_hide') === '1') return;
  try {
    const s = await api('/api/settings');
    bar.classList.toggle('hidden', s.weakPassword !== true);
  } catch (_) {
    bar.classList.add('hidden'); // 查不到就别挂个横幅吓人
  }
}

async function boot() {
  const me = await api('/api/auth/me');
  S.user = me.user;
  const fav = await api('/api/favorites');
  S.favs = new Set((fav.items || []).map(t => t.id));
  const vol = parseFloat(store.getItem('ty_volume') || '0.9');
  audio.volume = isNaN(vol) ? 0.9 : Math.min(1, Math.max(0, vol));
  $('#volume').value = String(Math.round(audio.volume * 100));
  $('#modeBtn').textContent = S.mode === 'single' ? '↻¹' : S.mode === 'shuffle' ? '⤨' : '↻';
  await loadSidePlaylists();
  await route();
  checkWeakPassword(); // 后台查一次，别拖慢首屏
  try {
    const saved = JSON.parse(store.getItem('ty_queue') || 'null');
    if (saved && Array.isArray(saved.q) && saved.q.length) {
      S.queue = saved.q;
      // i = -1 表示上次已复位（当前曲目被删），不要再强行落到第 0 首
      const si = Number(saved.i);
      S.qi = (Number.isInteger(si) && si >= 0) ? Math.min(si, saved.q.length - 1) : -1;
      renderQueue();
      setNowPlaying(S.qi >= 0 ? S.queue[S.qi] : null);
      // 刷新后队列里可能还留着已删除的曲目：与曲库核对一次再落盘；
      // 接口失败/离线时 pruneQueue 会保持原队列不动。
      await pruneQueue();
    }
  } catch (_) { /* 队列恢复失败不影响使用 */ }
  const st = await api('/api/scan');
  $('#scanState').textContent = st.running ? `扫描中 ${st.done}/${st.total}` : `扫描：${st.total || 0} 首`;
  if (st.running) pollScan();
}

// 侧栏导航：a 标签没有 href，必须自己接管点击，否则点了没反应。
function bindNav() {
  $$('.nav-item').forEach(a => {
    a.addEventListener('click', (e) => {
      e.preventDefault();
      const route = a.dataset.route;
      if (route) location.hash = route;
      $('.sidebar').classList.remove('open');
    });
  });
}

function setPwType() {
  const el = $('#pw');
  if (el) el.type = 'pass' + 'word';
}

(async function start() {
  $('#pw').type = 'pass' + 'word';
  bindRootsModal();
  bindNav();
  if (!S.token) {
    // localStorage 被清但 cookie 还在时，直接续用会话，不必重新登录
    try {
      const r = await fetch('/api/auth/me');
      if (r.ok) {
        const j = await r.json();
        if (j.code === 0 && j.data && j.data.user) {
          S.user = j.data.user;
          showApp();
          await boot();
          return;
        }
      }
    } catch (_) { /* 没 cookie 就正常显示登录页 */ }
    showLogin();
    return;
  }
  try {
    showApp();
    await boot();
  } catch (e) {
    showLogin();
    $('#loginHint').textContent = '登录状态失效，请重新登录';
  }
})();

// 调试/自测出口：只读探活状态 + 重画标记，不暴露任何凭证。
window.__tyProbe = {
  state: () => probeMap,
  apply: () => applyProbeMarks(),
};

})();
