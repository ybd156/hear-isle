/* 听屿 · router —— 由 app.js 拆分而来，行为与原实现一致 */
(() => {
  'use strict';
  const { $, $$, S, StaleRoute, api, askDeleteMode, audio, bindRootsModal, checkWeakPassword, closeLyrics, deleteToast, dialog, doLogin, downloadItem, dropFromQueue, enrichMeta, errorState, esc, favIcon, fmtDur, fmtSize, loadSidePlaylists, logout, nextTrack, on, onlinePageRender, openAltPicker, openArtistRules, playPreview, playQueue, pollScan, prevTrack, pruneQueue, refreshAfterPlaylistChange, rememberPage, renderQueue, scrollBehavior, setNowPlaying, shareCopy, showApp, showLogin, smooth, store, streamURL, syncFavBtn, syncModeBtn, syncSeekAria, syncVolAria, toast, trackTable, view, viewAlbum, viewAlbums, viewAlbumsRecent, viewArtist, viewArtists, viewDownloads, viewFavorites, viewFolders, viewGenres, viewHistory, viewHome, viewLogs, viewOnline, viewOnlinePlaylist, viewPlaylist, viewScrape, viewSearch, viewSettings, viewTracks } = window.TY;

const routes = [
  ['#/home', viewHome], ['#/albums?sort=recent', viewAlbumsRecent], ['#/albums', viewAlbums],
  ['#/artists', viewArtists], ['#/genres', viewGenres],
  ['#/tracks', viewTracks], ['#/favorites', viewFavorites], ['#/history', viewHistory],
  ['#/folders', viewFolders], ['#/scrape', viewScrape], ['#/online/pl/', viewOnlinePlaylist], ['#/online', viewOnline], ['#/settings', viewSettings],
  ['#/downloads', viewDownloads], ['#/logs', viewLogs],
  ['#/album/', viewAlbum], ['#/artist/', viewArtist], ['#/playlist/', viewPlaylist], ['#/search/', viewSearch],
];

async function route() {
  const hash = location.hash || '#/home';
  const seq = (window.TY.state.routeSeq = (window.TY.state.routeSeq || 0) + 1);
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
    if (seq !== (window.TY.state.routeSeq || 0) || (e && e.name === 'StaleRoute')) return; // 已经切走，别覆盖新页
    // 失效链接（比如被删掉的歌单/专辑）要给出口，不能只留一行报错
    view.innerHTML = errorState({
      title: '这个页面打不开',
        desc: e.message,
        actions: [
          { label: '回到首页', attrs: 'onclick="location.hash=\'#/home\'"' },
          { label: '返回上一页', attrs: 'onclick="history.back()"', ghost: true },
        ],
      });
  }
}

/* ---------------- 视图 ---------------- */

view.addEventListener('click', async (ev) => {
  // 在线结果整行可点：没点到按钮/链接时，等价于点这一行的试听
  const row = ev.target.closest('#onlineList tr, #plTracks tr');
  if (row && !ev.target.closest('button, a, input')) {
    const prev = row.querySelector('[data-act="oprev"]');
    if (prev) { prev.click(); return; }
  }
  // 点在线结果的封面 = 试听（和点播放按钮等价）
  const cov = ev.target.closest('img.o-cover');
  if (cov) {
    const row = cov.closest('tr');
    const prev = row && row.querySelector('[data-act="oprev"]');
    if (prev) { prev.click(); return; }
  }
  const card = ev.target.closest('[data-href]');
  if (card && !ev.target.closest('[data-act]')) {
    // 整张卡片（封面和标题都算）进详情页；想「直接听整张」用封面右下角的播放按钮（带 data-act）。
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
  el.innerHTML = favIcon(on); el.setAttribute('aria-pressed', on ? 'true' : 'false');
      el.classList.toggle('row-fav', on);
      const cur = S.queue[S.qi];
  if (cur && cur.id === id) syncFavBtn(on);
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
      // 在线结果行没有本地文件，得把源信息一起交给后端登记成虚拟曲目；
      // 只发 trackId 的话后端建完索引查不到这个 id，会静默剪掉（歌单里什么也没有）。
      const addBody = { trackId: el.dataset.id };
      if (el.dataset.src) {
        addBody.track = {
          source: el.dataset.src, id: el.dataset.id, name: el.dataset.name || '',
          singer: el.dataset.singer || '', album: el.dataset.album || '',
          // 封面一起带上：虚拟曲目没有本地文件，服务端只能靠它记住封面。
          cover: el.dataset.cover || '',
          duration_s: Number(el.dataset.dur) || 0,
        };
      }
      const r = await api(`/api/playlist/${encodeURIComponent(pid)}/tracks`, { method: 'POST', body: addBody });
      toast((r && r.added) ? '已加入歌单' : '这首本来就在歌单里');
      await refreshAfterPlaylistChange(pid);
    } else if (act === 'oprev') {
      // 解析可能要几秒（尤其要走别的源兜底），按钮先进入忙碌态，别让人以为没反应
      S.clipAutoTries = 0; // 用户主动点的这首：自动接力额度重置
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
        window.scrollTo({ top: Math.max(0, top), behavior: scrollBehavior() });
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
    } else if (act === 'batchdeltracks') {
      const ids = Array.from(window.TY.selTracks || []);
      if (!ids.length) { toast('先勾选要删的歌曲'); return; }
      // 与单曲删除同一套三选一，避免「批量」和「单条」语义不一致
      const mode = await askDeleteMode(`删除 ${ids.length} 首歌`,
        `<p class="hint" style="margin-top:0">已勾选 ${ids.length} 首，全部按下面的方式处理。</p>`);
      if (!mode) return;
      const d = await api('/api/tracks/batch-delete?mode=' + encodeURIComponent(mode), {
        method: 'POST',
        body: { ids },
      });
      toast(deleteToast(mode, d));
      ids.forEach(dropFromQueue);
      window.TY.clearSel();
      route();
    } else if (act === 'selclear') {
      window.TY.clearSel();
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
    } else if (act === 'artistrules') {
      await openArtistRules();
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
      }, { mode: 'play', manual: true });
    } else if (act === 'goDir') {
      const root = el.dataset.root || '';
      const p = el.dataset.path || '';
      location.hash = `#/folders?root=${encodeURIComponent(root)}&path=${encodeURIComponent(p)}`;
    } else if (act === 'delpl') {
      if (!confirm('确定删除这个歌单？')) return;
      await api('/api/playlist/' + encodeURIComponent(el.dataset.id), { method: 'DELETE' });
      toast('已删除');
      location.hash = '#/home';
      // 已经在首页时 hashchange 不会触发，侧栏和首页计数都要手动重画一次
      await refreshAfterPlaylistChange();
      if (location.hash === '#/home') route();
    }
  } catch (e) { toast(e.message); }
});

const inEditable = (el) => {
  if (!el || !el.tagName) return false;
  const t = el.tagName;
  return t === 'INPUT' || t === 'TEXTAREA' || t === 'SELECT' || el.isContentEditable === true;
};
// 移动端侧栏抽屉：开合要同步 #menuBtn 的 aria-expanded（初值与 aria-controls
// 由 index.html 给，JS 只负责切换）。
const syncMenuBtn = (open) => {
  const b = $('#menuBtn');
  if (b) b.setAttribute('aria-expanded', open ? 'true' : 'false');
};
const closeSidebar = () => {
  const sb = $('.sidebar');
  if (!sb || !sb.classList.contains('open')) return;
  // 关闭态会把侧栏移出焦点顺序与无障碍树（visibility:hidden），焦点还停在里面的话
  // 会被浏览器静默丢到 body，键盘用户得从头 Tab 起。先把焦点挪回开关按钮——
  // 所以这步必须排在摘掉 .open 之前（摘掉之后再 focus 就已经晚了）。
  const ae = document.activeElement;
  if (ae && sb.contains(ae)) {
    const b = $('#menuBtn');
    if (b) b.focus();
  }
  sb.classList.remove('open');
  syncMenuBtn(false);
};
document.addEventListener('keydown', (e) => {
  if (e.key !== 'Escape') return;
  // 洛雪自定义源那些 textarea 里按 Esc 是在取消输入，不该把歌词页一起关掉
  if (inEditable(e.target)) return;
  // 抽屉开着先关抽屉；歌词页的 Esc 由它自己的 trapFocus 接管
  if ($('.sidebar') && $('.sidebar').classList.contains('open')) { closeSidebar(); return; }
  closeLyrics();
});
// <span role="tab|button|link"> 拿到焦点后，Enter/Space 要等价于点击。
// 这里不跳过原生 BUTTON / A / INPUT：只有带显式 role 的元素才会走到这一步，
// 而 preventDefault() 会顶掉浏览器自己那一次激活（Enter 在 keydown、Space 在 keyup
// 触发合成 click），所以对「自己没绑 keydown」的元素，同一次按键只触发一次 click。
// 但元素自带 keydown 时（#upZone、.rail-card）结论相反：preventDefault() 只能顶掉
// 浏览器的默认动作，顶不掉别的 JS 监听器，自带 handler 已经 click 过一遍了。
// 所以默认动作已被取消时直接收手，再补一次合成 click 就是真·双发。
document.addEventListener('keydown', (e) => {
  if (e.key !== 'Enter' && e.key !== ' ' && e.key !== 'Spacebar') return;
  const t = e.target;
  if (!t || !t.matches || !t.matches('[role="tab"],[role="button"],[role="switch"],[role="link"]')) return;
  // 元素自带 keydown 先于 document 冒泡阶段跑完，它 preventDefault() 过就是它自己处理了
  if (e.defaultPrevented) return;
  e.preventDefault();
  t.click();
});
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

$('#logoutBtn').onclick = () => logout(false);

// 删除弹窗的默认选中项要跟着设置里的 deleteMode 走。
// 用户可能没进过设置页就直接删歌，所以这里懒加载一次并缓存，保存设置时再刷新缓存。
$('#menuBtn').onclick = () => {
  const sb = $('.sidebar');
  const open = !sb.classList.contains('open');
  sb.classList.toggle('open', open);
  syncMenuBtn(open);
};
// 遮罩不是独立元素（.sidebar.open 用 box-shadow 铺满 100vmax），所以「点遮罩」
// 等价于点在侧栏与菜单按钮之外的任何地方。
document.addEventListener('click', (e) => {
  const sb = $('.sidebar');
  if (!sb || !sb.classList.contains('open')) return;
  if (e.target && e.target.closest && e.target.closest('.sidebar, #menuBtn')) return;
  closeSidebar();
});
$('#loginForm').addEventListener('submit', doLogin);

// 焦点落在可激活控件上时，空格属于那个控件：抢走它，键盘用户就再也按不动任何按钮。
const ACTIVATABLE_SEL = 'button,a[href],[role="button"],[role="tab"],[role="switch"],[role="link"],summary';
document.addEventListener('keydown', (e) => {
  // 在输入框/下拉框/可编辑区域里打字时不要抢空格和方向键
  if (e.target && e.target.closest && e.target.closest('input, textarea, select, [contenteditable]')) return;
  if (e.code === 'Space') {
    if (e.target && e.target.closest && e.target.closest(ACTIVATABLE_SEL)) return;
    e.preventDefault();
    $('#playBtn').click();
  }
  if (e.code === 'ArrowRight' && e.shiftKey) nextTrack(false);
  if (e.code === 'ArrowLeft' && e.shiftKey) prevTrack();
});

window.addEventListener('hashchange', route);

/* ---------------- 侧栏 / 启动 ---------------- */

async function bootSession() {
  const me = await api('/api/auth/me');
  S.user = me.user;
  // 管理员标记必须在这里就落定：以前只在「设置」页读一次，
  // 于是 F5 后直接进「刮削」页，上传/扫描/刮削按钮会误判成非管理员而全部禁用。
  S.admin = !!me.admin;
  const fav = await api('/api/favorites');
  S.favs = new Set((fav.items || []).map(t => t.id));
  const vol = parseFloat(store.getItem('ty_volume') || '0.9');
  audio.volume = isNaN(vol) ? 0.9 : Math.min(1, Math.max(0, vol));
  $('#volume').value = String(Math.round(audio.volume * 100));
  syncVolAria($('#volume'));
  // 两条进度条开场就先把 aria-valuetext 写成中文时长，别让读屏念 index.html 里的占位串
  syncSeekAria($('#seek'), 0, 0);
  syncSeekAria($('#lySeek'), 0, 0);
  syncModeBtn();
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
  // 左下角这行说明的是「上一次扫描扫了多少个文件」，不是曲库曲目数：
  // media-test 里有 13 个文件，去重后入库 5 首，写成「13 首」会让人以为曲库有 13 首。
  $('#scanState').textContent = st.running
    ? `扫描中 ${st.done}/${st.total}`
    : `上次扫描 ${st.total || 0} 个文件 · 入库 ${st.added || 0} 首`;
  if (st.running) pollScan();
}

// 侧栏导航：a 标签没有 href，必须自己接管点击，否则点了没反应。
function bindNav() {
  $$('.nav-item').forEach(a => {
    a.addEventListener('click', (e) => {
      e.preventDefault();
      const route = a.dataset.route;
      if (route) location.hash = route;
      closeSidebar();
    });
  });
}

async function boot() {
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
          await bootSession();
          return;
        }
      }
    } catch (_) { /* 没 cookie 就正常显示登录页 */ }
    showLogin();
    return;
  }
  try {
    showApp();
    await bootSession();
  } catch (e) {
    showLogin();
    $('#loginHint').textContent = '登录状态失效，请重新登录';
  }
}

  Object.assign(window.TY, {
    bindNav,
    boot,
    bootSession,
    doSearch,
    inEditable,
    route,
    routes
  });
})();
