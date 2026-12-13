/* 听屿 · lyrics —— 由 app.js 拆分而来，行为与原实现一致 */
(() => {
  'use strict';
  const { $, $$, BRAND_SVG, S, api, audio, closeQueueDrawer, coverURL, esc, fmtDur, icon, nextTrack, on, prevTrack, scrollBehavior, setPlayIcon, smooth, syncSeekAria, toast, trapFocus } = window.TY;

function parseLRC(text) {
  const out = [];
  // LRC 里的 [offset:±毫秒] 是全局偏移：正值=歌词整体提前，负值=延后。
  // 以前直接丢掉它，带 offset 的歌词就会整段偏几百毫秒，看起来「不同步」。
  const om = text.match(/\[offset:\s*([+-]?\d+)\s*\]/i);
  const shift = om ? -parseInt(om[1], 10) / 1000 : 0;
  text.split(/\r?\n/).forEach(line => {
    const m = line.match(/\[(\d{1,2}):(\d{1,2})(?:[.:](\d{1,3}))?\](.*)/);
    if (m) {
      const t = parseInt(m[1]) * 60 + parseInt(m[2]) + (m[3] ? parseInt(m[3].padEnd(3, '0')) / 1000 : 0);
      const txt = m[4].trim();
      if (txt) out.push({ t: Math.max(0, t + shift), txt });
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
      if ($('#seek') && audio.duration && !window.TY.state.seekDragging) {
        $('#seek').value = String((audio.currentTime / audio.duration) * 1000);
      }
      syncSeekAria($('#seek'), audio.currentTime, audio.duration);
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
  body.scrollTo({ top, behavior: scrollBehavior() });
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
      if (window.TY.onlineOpt('lyric') !== 'auto') q.set('prefer', window.TY.onlineOpt('lyric'));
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
      if (window.TY.onlineOpt('lyric') !== 'auto') q2.set('prefer', window.TY.onlineOpt('lyric'));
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
  if (n.seek && audio.duration && !window.TY.state.seekDragging) {
    const v = String((audio.currentTime / audio.duration) * 1000);
    if (n.seek.value !== v) n.seek.value = v;
  }
  syncSeekAria(n.seek, audio.currentTime, audio.duration);
  setPlayIcon(n.play, audio.paused);
}

// index.html 已声明 role="dialog" aria-modal="true"：打开要移焦、Tab 要锁在页内、
// Esc 关闭、关闭后焦点回到 #lyricBtn。焦点管理统一交给 core 的 trapFocus。
let lyRelease = null;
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
    ? `<img src="${esc(cover)}" referrerpolicy="no-referrer" alt="">`
    : `<span class="cover-ph">${BRAND_SVG}</span>`;
  // 封面地址来自服务端数据，拼进 url("…") 前把引号与反斜杠转义掉：
  // 否则一个含 `")` 的地址能闭掉 url()，往这条声明后面接任意 CSS。
  $('#lyBg').style.backgroundImage = cover ? `url("${cover.replace(/["\\]/g, '\\$&')}")` : 'none';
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
  if (!lyRelease) lyRelease = trapFocus(page, { onEsc: closeLyrics, initial: '#lyClose', defer: 60 });
}

function closeLyrics() {
  $('#lyricsPage').classList.remove('open');
  lyUserScrollUntil = 0;
  resetLyScroll();
  if (lyRelease) { const r = lyRelease; lyRelease = null; r(); }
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

$('#lyricBtn').onclick = () => { openLyrics(); closeQueueDrawer(); };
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
  if (b) b.innerHTML = icon(document.fullscreenElement ? 'collapse' : 'expand');
});
$('#lyPlay').onclick = () => $('#playBtn').click();
$('#lyPrev').onclick = () => prevTrack();
$('#lyNext').onclick = () => nextTrack(false);
$('#lySeek').addEventListener('input', (e) => {
  if (audio.duration) audio.currentTime = (parseInt(e.target.value) / 1000) * audio.duration;
  syncSeekAria(e.target, audio.currentTime, audio.duration);
});

  Object.assign(window.TY, {
    LY,
    centerLine,
    cleanSongName,
    closeLyrics,
    loadLyric,
    lyEls,
    lyNodes,
    lyUserScrollUntil,
    openLyrics,
    parseLRC,
    renderLyric,
    renderPlayerLyric,
    resetLyScroll,
    syncLyric,
    updateLyProgress
  });
})();
