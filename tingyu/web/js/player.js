/* 听屿 · player —— 由 app.js 拆分而来，行为与原实现一致 */
(() => {
  'use strict';
  const { $, $$, BRAND_SVG, S, api, esc, fmtDur, icon, on, setPlayIcon, store, streamURL, syncFavBtn, syncModeBtn, syncSeekAria, syncVolAria, toast, trackCoverSrc } = window.TY;

const audio = $('#audio');

// 隐私模式 / 存储被禁用时，访问 localStorage 会直接抛异常。原实现在模块顶层读它，
// 一抛整个 IIFE 就中断，连登录框都渲染不出来（表现为白屏）。所以全文件只通过下面
// 这两个门面读写：读失败退到内存，写失败只意味着「本次设置不持久」，不影响当前会话。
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
  $('#pCover').innerHTML = trackCoverSrc(t)
    ? `<img src="${esc(trackCoverSrc(t))}" alt="">`
    : `<span class="cover-ph">${BRAND_SVG}</span>`;
  syncFavBtn(!!(t && S.favs.has(t.id)));
  $$('.tracks tr').forEach(tr => tr.classList.toggle('playing', !!t && tr.dataset.id === t.id));
  $$('.tracks tr').forEach(tr => {
    const idx = tr.querySelector('.idx');
    if (!idx || !tr.dataset.id) return;
    if (idx.dataset.num === undefined) idx.dataset.num = idx.textContent;
    if (tr.classList.contains('playing')) { idx.dataset.ico = '1'; idx.innerHTML = icon('music'); }
    else if (idx.dataset.ico) { delete idx.dataset.ico; idx.textContent = idx.dataset.num; }
  });
}

function playQueue(list, idx) {
  if (!list || !list.length) return;
  S.queue = list.slice();
  S.qi = Math.max(0, Math.min(idx || 0, list.length - 1));
  window.TY.renderQueue();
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
  setPlayIcon(playBtn, true);
  const seek = $('#seek');
  if (seek) seek.value = '0';
  syncSeekAria(seek, 0, 0);
  const ct = $('#curTime');
  if (ct) ct.textContent = '0:00';
  const dt = $('#durTime');
  if (dt) dt.textContent = '0:00';
  // 歌词区一起清空，否则全屏歌词页还留着上一首的词
  window.TY.renderLyric([], '');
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
  window.TY.renderQueue();
  saveQueue();
}

function playCurrent() {
  const t = S.queue[S.qi];
  if (!t) return;
  S.preview = false;
  audio.src = streamURL(t.id);
  audio.play().catch(() => toast('浏览器拦截了自动播放，点一下播放键'));
  setNowPlaying(t);
  window.TY.loadLyric(t);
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
  window.TY.renderQueue();
}

function prevTrack() {
  if (!S.queue.length) return;
  if (audio.currentTime > 3) { audio.currentTime = 0; return; }
  S.qi = S.qi <= 0 ? S.queue.length - 1 : S.qi - 1;
  playCurrent();
  window.TY.renderQueue();
}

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
audio.addEventListener('play', () => { setPlayIcon($('#playBtn'), false); });
audio.addEventListener('pause', () => { setPlayIcon($('#playBtn'), true); });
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
  setPlayIcon($('#playBtn'), true);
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
      window.TY.probeMap[k] = { playable: false, soft: true, reason: msg, at: Date.now() };
      window.TY.applyProbeMarks();
      setTimeout(() => {
        const cur = window.TY.probeMap[k];
        if (cur && cur.soft) { delete window.TY.probeMap[k]; window.TY.applyProbeMarks(); }
      }, 90000);
    }
    // 试听失败就当场把其他源的候选端上来（用户原话：点了歌要换源，得能看见列表）。
    // 只有「整网不通」这种明显不是这首歌的问题时不弹，免得每个源都白列一遍。
    const netDown = /网络|离线|fetch|Failed to fetch|ERR_INTERNET/i.test(msg);
    // 只有「整网不通」才不弹：片段/失效/上游 5xx 都该把候选端出来让用户实际选
    if (S.lastPreviewItem && !netDown) {
      await window.TY.pickAlternative(S.lastPreviewItem);
    }
    return;
  }
  if (code === 4) {
    toast(`无法播放「${t ? t.title : '当前歌曲'}」：文件可能已被移动或删除，正在重新扫描`);
    desktopNotify('播放失败', '「' + (t ? t.title : '当前歌曲') + '」文件可能已被移动或删除');
    api('/api/scan', { method: 'POST' }).then(() => window.TY.pollScan()).catch(() => {});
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
  window.TY.rescueShortClip();
});
audio.addEventListener('timeupdate', () => {
  $('#curTime').textContent = fmtDur(audio.currentTime);
  if (audio.duration && !window.TY.state.seekDragging) $('#seek').value = String((audio.currentTime / audio.duration) * 1000);
  syncSeekAria($('#seek'), audio.currentTime, audio.duration);
  window.TY.syncLyric(audio.currentTime);
  window.TY.updateLyProgress();
});
// 拖动期间不回写 value：否则 timeupdate 会把拇指弹回旧位置，观感就是「拉不动」
// 这个标志被 lyrics.js 跨模块读取，所以直接挂在 window.TY 上（局部 let 只会给快照）。
window.TY.state.seekDragging = false;
function bindSeekDrag(el) {
  if (!el) return;
  const on = () => { window.TY.state.seekDragging = true; };
  const off = () => { window.TY.state.seekDragging = false; el.blur(); };
  ['pointerdown', 'touchstart', 'mousedown'].forEach(t => el.addEventListener(t, on, { passive: true }));
  ['pointerup', 'pointercancel', 'touchend', 'mouseup', 'change', 'blur'].forEach(t => el.addEventListener(t, off));
}
bindSeekDrag($('#seek'));
bindSeekDrag($('#lySeek'));
$('#seek').addEventListener('input', (e) => {
  if (audio.duration) audio.currentTime = (parseInt(e.target.value) / 1000) * audio.duration;
  syncSeekAria(e.target, audio.currentTime, audio.duration);
});
$('#volume').addEventListener('input', (e) => {
  audio.volume = parseInt(e.target.value) / 100;
  syncVolAria(e.target);
});
$('#nextBtn').onclick = () => nextTrack(false);
$('#prevBtn').onclick = () => prevTrack();
$('#modeBtn').onclick = () => {
  S.mode = S.mode === 'loop' ? 'single' : S.mode === 'single' ? 'shuffle' : 'loop';
  store.setItem('ty_mode', S.mode);
  // title 与 aria-label 都由 syncModeBtn 一起写，避免两处文案各走各的
  syncModeBtn();
};
$('#favBtn').onclick = async () => {
  const t = S.queue[S.qi];
  if (!t) return;
  const on = !S.favs.has(t.id);
  await api('/api/favorite', { method: 'POST', body: { trackId: t.id, on } });
  if (on) S.favs.add(t.id); else S.favs.delete(t.id);
  syncFavBtn(on);
  toast(on ? '已收藏' : '已取消收藏');
};

  Object.assign(window.TY, {
    RATE_STEPS,
    SHORT_CLIP_DEFAULT,
    SLEEP_MODES,
    applyPlayRate,
    armSleepTimer,
    audio,
    bindSeekDrag,
    clearSleepTimer,
    desktopNotify,
    dropFromQueue,
    lastScanNotify,
    nextTrack,
    notifyOn,
    notifyScanDone,
    notifySupported,
    playCurrent,
    playQueue,
    playRate,
    prevTrack,
    resetPlayerBar,
    saveQueue,
    setNowPlaying,
    setSleepMode,
    shortClipLimit,
    shortClipOff,
    sleepMode,
    sleepOnTrackEnded,
    sleepRemainText,
    sleepTimerId,
    sleepUIRefresh,
    sleepUntilTs,
    stopForSleep
  });
})();
