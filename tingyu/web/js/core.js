/* 听屿 · core —— 由 app.js 拆分而来，行为与原实现一致 */
(() => {
  'use strict';

const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => Array.from(r.querySelectorAll(s));
const view = $('#view');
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
// 焦点管理（移焦 / Tab 循环 / Esc / 关闭归位）交给共用的 trapFocus，
// #rootsModal、#lyricsPage、#queueDrawer 三处复用同一份实现。
function dialog({ title, body = '', okText = '确定', onOk, onMount }) {
  return new Promise(resolve => {
    const d = $('#dlg');
    const okBtn = $('#dlgOk');
    $('#dlgTitle').textContent = title;
    $('#dlgBody').innerHTML = body;
    okBtn.textContent = okText;
    okBtn.classList.remove('danger');
    // okText 传空串 = 这一屏没有「确定」动作（每行自带按钮），把主按钮收起来，
    // 只留「取消」。用 inline display，避免被 .btn 的 display 规则盖掉。
    okBtn.style.display = okText ? '' : 'none';
    d.classList.remove('hidden');
    if (onMount) {
      try { onMount($('#dlgBody')); } catch (e) { console.warn('dialog onMount', e); }
    }

    let release = () => {};
    const close = (val) => {
      d.classList.add('hidden');
      d.onclick = null;
      okBtn.onclick = null;
      $('#dlgCancel').onclick = null;
      $('#dlgClose').onclick = null;
      // 关掉之后把焦点还给打开它的那个控件，否则键盘用户会掉回文档开头
      release();
      resolve(val);
    };
    release = trapFocus(d, { onEsc: () => close(null), initial: 'input,select', defer: 50 });
    okBtn.onclick = () => {
      const v = onOk ? onOk() : true;
      if (v === false) return; // 校验失败，保持弹窗
      close(v === undefined ? true : v);
    };
    $('#dlgCancel').onclick = () => close(null);
    $('#dlgClose').onclick = () => close(null);
    d.onclick = (e) => { if (e.target === d) close(null); };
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
  return key ? `/api/cover/${encodeURIComponent(key)}` : '';
}

// 在线封面统一走服务端代理：网易云/酷我的图床对 Referer 敏感，直连常常 403
function imgSrc(u) {
  return u ? `/api/proxy/image?url=${encodeURIComponent(u)}` : '';
}

// 一条曲目该用哪张封面：本地有 CoverKey 就用本地抽取出来的图；
// 在线虚拟曲目没有本地文件（CoverKey 必然为空），用收藏/导入时记下的源站封面。
// 只认 coverKey 的话，虚拟曲目在库里的每一行都是灰占位——用户看到的就是「封面没同步」。
function trackCoverSrc(t) {
  if (!t) return '';
  if (t.coverKey) return coverURL(t.coverKey);
  if (t.onlineCover) return imgSrc(t.onlineCover);
  return '';
}

// 专辑封面同一条道理：本地抽得出图就用 /api/cover/，全是在线虚拟曲目的专辑
// 没有本地文件，服务端会回一个 cover（源站图经 /api/proxy/image 中转）。
function albumCoverSrc(a) {
  if (!a) return '';
  if (a.coverKey) return coverURL(a.coverKey);
  if (a.cover) return mediaURL(a.cover);
  return '';
}

// 服务端已经拼好的媒体地址（/api/cover/…、/api/proxy/image?…）。
// 这些请求由 <img>/<audio> 自己发出，带不了 Authorization 头——但它们会带 cookie：
// 登录时服务端已经种下 HttpOnly 的 ty_token（SameSite=Lax，同源子资源请求会带上），
// 所以地址里**不再拼 token**。以前把真 token 拼进查询串，等于把 30 天有效的凭证
// 写进浏览历史、Referer、反代访问日志和截图里，一条 <img> 就漏一次。
// 服务端 tokenFrom() 仍兼容 ?token=（老书签/分享链接不断），但新生成的地址不再带。
function mediaURL(u) {
  const s = String(u || '');
  return s;
}

// 歌词字号：设置页可调，写 CSS 变量，所有歌词页/播放器同步
function lyFont() {
  return parseInt(store.getItem('ty_ly_font') || '17', 10) || 17;
}
function setLyFont(px) {
  // 钳位与设置页滑块的 min/max 保持一致（14–28）：滑块是用户可见契约，钳位是内部实现。
  // 存得进却滑不出来的值（13 / 29 / 30）用户永远回不去，所以以滑块为准。
  const v = Math.max(14, Math.min(28, parseInt(px, 10) || 17));
  try { store.setItem('ty_ly_font', String(v)); } catch (_) { }
  document.documentElement.style.setProperty('--ly-font', v + 'px');
}
setLyFont(lyFont());
// 颜色一律走 style="" 而不是 presentation attribute：属性值按受限 CSS 解析器处理，
// var() 会被判为无效而整条丢弃（stroke 退回 none、fill/stop-color 退回 black）。
const BRAND_SVG = `<svg viewBox="0 0 64 64" aria-hidden="true"><defs><linearGradient id="tyBrandG" x1="0" y1="0" x2="1" y2="1"><stop offset="0" style="stop-color:var(--brand-a)"/><stop offset="1" style="stop-color:var(--brand-b)"/></linearGradient></defs><rect width="64" height="64" rx="16" fill="url(#tyBrandG)"/><path d="M26 44V22l18-4v20" style="stroke:var(--brand-ink)" stroke-width="5" fill="none" stroke-linecap="round" stroke-linejoin="round"/><circle cx="21" cy="45" r="6" style="fill:var(--brand-ink)"/><circle cx="39" cy="41" r="6" style="fill:var(--brand-ink)"/></svg>`;

function streamURL(id) {
  return `/api/stream/${encodeURIComponent(id)}`;
}

/* 分享：建一条链接并尽量复制到剪贴板。
   局域网 HTTP 下 navigator.clipboard 常常不可用，退回 prompt() 让人手动复制。
   有效期默认 7 天（168 小时）：分享页是免登录的，永久链接一旦被转发出去就收不回来。
   真要永久，得显式传 permanent:true（目前只给「设置 → 分享管理」里的手动操作留口子）。 */
async function shareCopy(kind, id) {
  let d;
  try {
    d = await api('/api/share', { method: 'POST', body: { kind, id, ttlHours: 168 } });
  } catch (e) {
    toast('创建分享失败：' + e.message);
    return;
  }
  const full = location.origin + (d && d.url ? d.url : '');
  const until = (d && d.expiresAt) ? String(d.expiresAt) : '7 天';
  let ok = false;
  try {
    await navigator.clipboard.writeText(full);
    ok = true;
  } catch (_) { /* 退回手动复制 */ }
  if (ok) toast('分享链接已复制（' + until + ' 有效）：' + full);
  else prompt('分享链接（' + until + ' 有效，手动复制）：', full);
}

// 路由代际：每次 route() 自增。慢请求回来时代际已经变了，说明用户早就切走，
// 此时再让视图写 DOM 就是「URL 是 A、内容是 B」，误点一下还会放错歌。
class StaleRoute extends Error {
  constructor() {
    super('stale route');
    this.name = 'StaleRoute';
  }
}

// anyRoute: 侧栏计数这类「跟当前路由无关」的请求用它，避免切换路由时被
// StaleRoute 误杀 —— 删完歌单跳首页，routeSeq 一变，正在飞的 /api/playlists
// 就被当成过期响应丢掉，侧栏于是停在旧列表（用户得手动刷新才消失）。
async function api(path, opts = {}, opt2 = {}) {
  const seq = window.TY.state.routeSeq || 0;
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
      window.TY.logout(true);
      throw new Error('登录已过期');
    }
  }
  const json = await res.json().catch(() => ({ code: res.status, message: '响应不是 JSON' }));
  if (!opt2.anyRoute && seq !== (window.TY.state.routeSeq || 0)) throw new StaleRoute();
  if (!res.ok || json.code) throw new Error(json.message || '请求失败');
  return json.data;
}

/* ---------------- 登录 ---------------- */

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

const pageState = Object.create(null);
// 键里不能再带 tracks.length：流式搜索每来一个源长度就变，页码会被打回第 1 页；
// 而且长度与首曲 id 的组合几乎是无限的，pageState 只增不删会一路泄漏。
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

function optSelectHTML(id, list, val) {
  return `<select id="${id}">${list.map(([v, n]) =>
    `<option value="${v}"${v === val ? ' selected' : ''}>${n}</option>`).join('')}</select>`;
}
// 搜索结果缓存要带上匹配方式，否则切了匹配方式还会命中旧结果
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

/* ---------------- 排行榜（热歌/新歌/飙升/原创） ---------------- */

// 榜单一进来就先铺第一个，省一次点击；点别的榜复用同一个列表渲染器。
// 在线搜歌页的视图代次：切页签、开榜单、重新搜索都会 +1，
// 在途的流式搜索靠它判断「我是不是已经被换掉了」，避免慢源回包覆盖当前列表。
function humanBytes(n) {
  const v = Number(n) || 0;
  if (v <= 0) return '';
  if (v >= 1073741824) return (v / 1073741824).toFixed(2) + ' GB';
  return (v / 1048576).toFixed(1) + ' MB';
}

// data-col 是新加的定位属性；老结构（只有 data-quality/data-size）也能兜住

  const state = window.TY.state = window.TY.state || {};
  const icon = (name, cls) =>
    `<svg class="ico${cls ? ' ' + cls : ''}" aria-hidden="true" focusable="false"><use href="#i-${name}"></use></svg>`;
  // 给内联 onerror 之类「属性值里不能再出现双引号」的场合用：属性名不带引号，HTML5 同样合法
  const iconInline = (name) =>
    `<svg class=ico aria-hidden=true focusable=false><use href=#i-${name}></use></svg>`;
  const handlers = {};
  const on = (name, fn) => { (handlers[name] = handlers[name] || []).push(fn); return fn; };
  const dispatch = (name, arg) => {
    (handlers[name] || []).forEach(fn => { try { fn(arg); } catch (e) { console.error(e); } });
  };
  // 系统「减少动态效果」与应用内「动效减弱」（html[data-motion="reduced"]）任一成立，
  // JS 侧的滚动就瞬时到位：CSS 的 scroll-behavior 管不到 JS 显式指定的 behavior。
  const motionOK = () => {
    try {
      if (document.documentElement.dataset.motion === 'reduced') return false;
      return !(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
    } catch (_) { return true; }
  };
  const scrollBehavior = () => (motionOK() ? 'smooth' : 'auto');
  const smooth = (el) => { if (el && el.scrollIntoView) el.scrollIntoView({ behavior: scrollBehavior(), block: 'nearest' }); };
  // 读屏会把 <input type=range> 念成「滑块，500」，aria-valuetext 才是人话。
  const ariaTime = (sec) => {
    const s = Math.max(0, Math.floor(Number(sec) || 0));
    const m = Math.floor(s / 60);
    return m > 0 ? `${m} 分 ${s % 60} 秒` : `${s % 60} 秒`;
  };
  const syncSeekAria = (el, cur, dur) => {
    if (el) el.setAttribute('aria-valuetext', `${ariaTime(cur)}，共 ${ariaTime(dur)}`);
  };
  const syncVolAria = (el) => {
    if (el) el.setAttribute('aria-valuetext', `音量 ${Math.round(Number(el.value) || 0)}%`);
  };
  // 对话框焦点管理：打开移焦、Tab / Shift+Tab 在容器内循环、Esc 关闭、关闭后焦点归位。
  // dialog() / #rootsModal / #lyricsPage / #queueDrawer 共用这一份实现。
  // 返回 release()：解绑监听并把焦点还给打开它的那个控件。
  const FOCUSABLE_SEL = 'a[href],button:not([disabled]),input:not([disabled]),select:not([disabled]),textarea:not([disabled]),summary,[tabindex]:not([tabindex="-1"])';
  const traps = [];
  const trapFocus = (root, opts = {}) => {
    if (!root) return () => {};
    const prevFocus = document.activeElement;
    const trap = { root };
    const list = () => Array.from(root.querySelectorAll(FOCUSABLE_SEL)).filter(el => el.offsetParent !== null);
    const onKey = (e) => {
      // 只让最上层那个对话框接管按键：两个同时开着时不会互相抢 Tab / Esc
      if (traps[traps.length - 1] !== trap) return;
      if (e.key === 'Escape') {
        if (!opts.onEsc) return;
        e.preventDefault();
        e.stopPropagation();
        opts.onEsc();
        return;
      }
      if (e.key !== 'Tab') return;
      const items = list();
      if (!items.length) return;
      const first = items[0];
      const last = items[items.length - 1];
      const inside = root.contains(document.activeElement);
      if (e.shiftKey && (!inside || document.activeElement === first)) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && (!inside || document.activeElement === last)) {
        e.preventDefault();
        first.focus();
      }
    };
    document.addEventListener('keydown', onKey, true);
    traps.push(trap);
    const focusIn = () => {
      const t = (opts.initial && root.querySelector(opts.initial)) || list()[0];
      if (t && typeof t.focus === 'function') { try { t.focus(); } catch (_) { /* 元素已不在文档里 */ } }
    };
    // 刚打开时布局可能还没算完（offsetParent 为 null），按需等一帧再移焦
    if (opts.defer) setTimeout(focusIn, opts.defer); else focusIn();
    let released = false;
    return () => {
      if (released) return;
      released = true;
      const i = traps.indexOf(trap);
      if (i >= 0) traps.splice(i, 1);
      document.removeEventListener('keydown', onKey, true);
      // 上面还压着别的对话框时不要抢焦点：那个对话框自己会把焦点接回去。
      // 典型场景是 #lyricBtn 先开歌词页、再关队列抽屉。
      if (traps.length) return;
      if (prevFocus && typeof prevFocus.focus === 'function') {
        try { prevFocus.focus(); } catch (_) { /* 元素已不在文档里 */ }
      }
    };
  };
  const emptyState = (o = {}) => `
    <div class="empty ty-state">
      ${o.icon ? `<div class="ty-state-ico">${icon(o.icon)}</div>` : ''}
      <p class="ty-state-title">${esc(o.title || '这里还没有内容')}</p>
      ${o.desc ? `<p class="ty-state-desc">${esc(o.desc)}</p>` : ''}
      ${o.next ? `<p class="ty-state-next">${esc(o.next)}</p>` : ''}
    </div>`;
  const errorState = (o = {}) => `
    <div class="empty ty-state ty-state-error" role="alert">
      <p class="ty-state-title">${esc(o.title || '出了点问题')}</p>
      ${o.desc ? `<p class="ty-state-desc">${esc(o.desc)}</p>` : ''}
      ${(o.actions || []).length ? `<p class="ty-state-actions">${o.actions.map(a =>
        `<button class="btn${a.ghost ? ' ghost' : ''}" type="button" ${a.attrs || ''}>${esc(a.label)}</button>`).join('')}</p>` : ''}
    </div>`;
  const pageSize = () => window.TY.state.pageSizeCache || 30;
  const favIcon = (on) => icon(on ? 'heart-fill' : 'heart');
  const syncFavBtn = (on) => {
    const b = $('#favBtn'); if (!b) return;
    b.innerHTML = favIcon(on);
    b.setAttribute('aria-pressed', on ? 'true' : 'false');
  };
  const setPlayIcon = (el, paused) => {
    if (!el) return;
    const g = paused ? 'play' : 'pause';
    if (el.dataset.ico === g) return;
    el.dataset.ico = g;
    el.innerHTML = icon(g);
    // 读屏名与可见 tooltip 一起换，否则读屏永远播报「播放」
    const label = paused ? '播放' : '暂停';
    el.setAttribute('aria-label', label);
    el.title = label;
  };
  const syncModeBtn = () => {
    const b = $('#modeBtn'); if (!b) return;
    const m = S.mode === 'single' ? 'mode-one' : S.mode === 'shuffle' ? 'mode-shuffle' : 'mode-loop';
    b.innerHTML = icon(m);
    const label = S.mode === 'single' ? '播放模式：单曲循环'
      : S.mode === 'shuffle' ? '播放模式：随机播放' : '播放模式：列表循环';
    b.setAttribute('aria-label', label);
    b.title = label;
  };

  Object.assign(window.TY, {
    $,
    $$,
    BRAND_SVG,
    PAGE_STATE_MAX,
    S,
    StaleRoute,
    a11yToggles,
    albumCoverSrc,
    api,
    ariaTime,
    avgBitrate,
    coverURL,
    dialog,
    dispatch,
    emptyState,
    errorState,
    esc,
    favIcon,
    fmtDate,
    fmtDur,
    fmtSize,
    fmtWhen,
    humanBytes,
    humanErr,
    icon,
    iconInline,
    imgSrc,
    isLossless,
    lyFont,
    mediaURL,
    motionOK,
    on,
    optSelectHTML,
    pageSize,
    pageState,
    pageStateKey,
    rememberPage,
    scrollBehavior,
    sess,
    setLyFont,
    setPlayIcon,
    shareCopy,
    smooth,
    state,
    storageFacade,
    store,
    streamURL,
    syncFavBtn,
    syncModeBtn,
    syncSeekAria,
    syncVolAria,
    toast,
    trackCoverSrc,
    trackSpec,
    trapFocus,
    view
  });
})();
