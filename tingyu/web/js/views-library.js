/* 听屿 · views-library —— 由 app.js 拆分而来，行为与原实现一致 */
(() => {
  'use strict';
  const { $, $$, BRAND_SVG, S, albumCoverSrc, api, cardHTML, coverURL, dialog, esc, fmtDur, homeCardsConfig, icon, mediaURL, on, playQueue, scrollBehavior, smooth, toast, trackCoverSrc, trackTable, view } = window.TY;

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
        <p>先在「设置 ${icon('chevron-right')} 曲库目录」里添加一个存放音乐的目录，扫描完成后，最近添加的专辑和歌曲会出现在这里。</p>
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
  // 整卡可激活（点/回车都进专辑详情），所以读屏该播报「按钮」而不是「列表项」。
  // 显式 aria-label：名字不能从内容算，否则会把里面播放按钮的 aria-label 一起念进去。
  const railCard = (a) => `<article class="card rail-card" data-href="#/album/${esc(a.id)}" role="button" tabindex="0" aria-label="查看专辑《${esc(a.name)}》">
      <div class="rail-cover">
        ${albumCoverSrc(a)
          ? `<img loading="lazy" src="${esc(albumCoverSrc(a))}" alt="">`
          : `<span class="rail-ph" aria-hidden="true">${BRAND_SVG}</span>`}
        <button class="play-fab" type="button" data-act="playalbum" data-id="${esc(a.id)}" aria-label="播放专辑《${esc(a.name)}》">${icon('play')}</button>
      </div>
      <div class="t" title="${esc(a.name)}">${esc(a.name)}</div>
      <div class="s" title="${esc(a.artist || '')}">${esc(a.artist || '未知歌手')}${a.year ? ' · ' + esc(String(a.year)) : ''}</div>
    </article>`;

  /* 首页四张卡片的 HTML 先攒在对象里，再按「设置 / 界面 / 首页卡片」存下的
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
      ${heroHtml || '<p class="set-hint">首页卡片都被藏起来了，到「设置 › 界面 › 首页卡片」里至少打开一张。</p>'}
    </div>

    ${recAlbums.length ? `
      <div class="section-title">
        <h2>最近添加专辑</h2>
        <span class="rail-navs">
          <button class="rail-nav" type="button" data-rail="prev" aria-label="上一屏专辑" aria-disabled="true" disabled>${icon('chevron-left')}</button>
          <button class="rail-nav" type="button" data-rail="next" aria-label="下一屏专辑" aria-disabled="false">${icon('chevron-right')}</button>
        </span>
      </div>
      <div class="rail-wrap">
        <div class="rail" id="homeRail" role="group" tabindex="0" aria-label="最近添加专辑，可左右滚动">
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
        // 行本身不给 tabindex、也不给 aria-label：整行只有一个动作，而且已经由内层
        // .hs-play 这个原生按钮承担。行可聚焦时它是个假控件 —— Enter 什么都不发生
        // （角色兜底只认显式 role="button|tab|switch|link"，listitem 不在其中），
        // 空格还会被全局空格处理器劫持去切播放/暂停；aria-label 又和内层按钮同名，
        // 读屏会重复播报。鼠标点整行仍走 data-act="play"，键盘走内层按钮。
        return `<div class="home-song${playing ? ' playing' : ''}" role="listitem" data-act="play" data-idx="${i}">
          <span class="hs-idx">${playing
            ? '<span class="hs-eq" aria-hidden="true"><i></i><i></i><i></i></span>'
            : (i + 1)}</span>
          <span class="hs-title">${esc(t.title)}</span>
          <span class="hs-artist">${esc(t.artist || '未知歌手')}</span>
          <span class="hs-dur">${fmtDur(t.duration)}</span>
          <button class="hs-play" type="button" data-act="play" data-idx="${i}" aria-label="播放 ${esc(t.title)}">${icon('play')}</button>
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
    const step = (dir) => rail.scrollBy({
      left: dir * rail.clientWidth * 0.8,
      behavior: scrollBehavior(),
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
  // 全是在线虚拟曲目的专辑：本地没有 CoverKey，服务端 cover 或首曲的源站封面顶上。
  const coverSrc = albumCoverSrc(a) || trackCoverSrc(first) || (coverKey ? coverURL(coverKey) : '');
  const artistId = first.artistId || '';
  const totalSec = tracks.reduce((s, t) => s + (Number(t.duration) || 0), 0) || (a.duration || 0);
  const totalText = totalSec ? `${Math.floor(totalSec / 60)} 分 ${totalSec % 60} 秒` : '';
  view.innerHTML = `
    <div class="album-head">
      <div class="art">${coverSrc
        ? `<img src="${esc(coverSrc)}" alt="">`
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
    <div class="page-head"><h1>艺术家</h1><span class="sub">${d.total} 位</span>
      <span class="grow"></span>
      <button class="btn ghost" data-act="artistrules" title="合并同一人的别名、剥掉「(退网中)」这类括注">合并规则</button></div>
    <div class="grid">${S.artists.map(a => cardHTML(a, 'artist')).join('') || '<p class="empty">还没有艺术家</p>'}</div>`;
}

/* 艺术家合并规则：在线源的 singer 常是「A/B/C/D/E」整串，
   直接入库会让同一个人在列表里出现好几条。这里把服务端生效的规则
   原样摊成 JSON 给用户改，保存后立刻重跑归一化，不用重启。 */
async function openArtistRules() {
  const r = await api('/api/artists/rules');
  const aliases = r.aliases || {};
  const row = (name, list) => `
    <div class="ar-row" style="display:flex;gap:6px;align-items:center;margin-bottom:6px">
      <input class="ar-canon" value="${esc(name || '')}" placeholder="规范名，例如 周杰伦"
        style="flex:0 0 30%;min-width:110px">
      <span style="color:var(--ink-3)">${icon('arrow-left')}</span>
      <input class="ar-alias" value="${esc((list || []).join(', '))}" placeholder="别名，用逗号隔开，例如 周杰倫, Jay Chou"
        style="flex:1;min-width:160px">
      <button class="icon-btn" data-ardel title="删掉这条" aria-label="删掉这条">${icon('close')}</button>
    </div>`;
  const body = `
    <p class="hint" style="margin-top:0">
      左边写规范名，右边写它的别名（逗号隔开）。保存后立即对全库重跑。
    </p>
    <div class="field"><span>合并成同一位艺术家</span></div>
    <div id="arRows">${Object.entries(aliases).map(([k, v]) => row(k, v)).join('')}</div>
    <button class="btn ghost small" id="arAdd" style="margin:2px 0 14px">+ 添加一组</button>
    <div class="field"><span>这些名字统一并进「${esc(r.unknown)}」（逗号隔开）</span>
      <input id="arDrop" value="${esc((r.drop || []).join(', '))}" placeholder="群星, Various Artists, 佚名"></div>
    <div class="field"><span>括注里出现这些词就剥掉（逗号隔开）</span>
      <input id="arStrip" value="${esc((r.strip || []).join(', '))}" placeholder="官方, 退网, 翻唱"></div>
    <p class="hint">只影响展示与归并，不改文件、不动原始标签。规则文件：<code>${esc(r.path)}</code></p>`;
  const dlg = dialog({
    title: '艺术家合并规则',
    body,
    okText: '保存并应用',
    onOk: async () => {
      const next = {};
      document.querySelectorAll('#arRows .ar-row').forEach(el => {
        const canon = (el.querySelector('.ar-canon').value || '').trim();
        const list = (el.querySelector('.ar-alias').value || '')
          .split(/[,，;；]/).map(s => s.trim()).filter(Boolean);
        if (!canon || !list.length) return;
        next[canon] = list;
      });
      const split = id => (document.querySelector(id)?.value || '')
        .split(/[,，;；]/).map(s => s.trim()).filter(Boolean);
      // 在原文件文本上只改三个字段：整份重建会把手写的其它键悄悄吃掉
      // （后端只收整份 JSON 文本，见 handleArtistRulesSave）。
      let base = {};
      if (r.content) {
        try { base = JSON.parse(r.content) || {}; } catch (e) { base = {}; }
      }
      if (typeof base !== 'object' || Array.isArray(base)) base = {};
      base.aliases = next;
      base.drop = split('#arDrop');
      base.strip = split('#arStrip');
      const content = JSON.stringify(base, null, 2);
      const res = await api('/api/artists/rules', { method: 'POST', body: { content } });
      toast(`已应用：改写 ${res.changed} 处，现在 ${res.artists} 位艺术家`);
      return true;
    },
  });
  // 弹窗里的增删行必须在 dialog 渲染之后、等用户点确定之前绑定：
  // dialog() 是同步插入 body 再返回 Promise，所以这里不 await，先绑再等。
  const bindRows = () => {
    const add = document.querySelector('#arAdd');
    if (add && !add.dataset.bound) {
      add.dataset.bound = '1';
      add.onclick = () => {
        const box = document.querySelector('#arRows');
        if (!box) return;
        box.insertAdjacentHTML('beforeend', row('', []));
        bindRows();
      };
    }
    document.querySelectorAll('#arRows [data-ardel]').forEach(b => {
      if (b.dataset.bound) return;
      b.dataset.bound = '1';
      b.onclick = () => b.closest('.ar-row')?.remove();
    });
  };
  bindRows();
  setTimeout(bindRows, 30); // dialog 的 body 若是异步插入，补一次绑定
  const ok = await dlg;
  if (ok) viewArtists();
}

async function viewArtist(id) {
  const d = await api('/api/artist/' + encodeURIComponent(id));
  view.innerHTML = `
    <div class="album-head">
      <div class="art">${d.artist.coverKey ? `<img src="${esc(coverURL(d.artist.coverKey))}" alt="">` : ''}</div>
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
        <span class="ic">${icon('chevron-right')}</span>
        <div><div class="nm">${esc(x.name)}</div><div class="ct">${x.trackCount} 首</div></div>
      </div>`).join('')}</div>` : ''}
    ${trackTable(d.tracks || [], 'folder')}`;
  view._tracks = d.tracks || [];
}

// musicdl 2.14.2 支持的全部音源（28 个）。前 8 个是常用中文源，默认展示；
// 其余收进「更多源」。带 cred 的需要账号/Cookie，没配置时搜不出东西。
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
  // 歌单封面：在线导入的歌单用源封面（经服务端图片代理），本地歌单用第一首曲目的封面。
  // 以前这里只有文字标题，看起来就像「图片没同步」。
  const plCover = mediaURL(d.cover || '');
  view.innerHTML = `
    <div class="pl-head">
      <div class="pl-cover">${plCover
        ? `<img src="${esc(plCover)}" alt="" onerror="this.parentNode.innerHTML='<span>' + window.TY.iconInline('music') + '</span>'">`
        : '<span>' + window.TY.iconInline('music') + '</span>'}</div>
      <div class="pl-meta">
        <h1>${esc(d.playlist.name)}</h1>
        <div class="sub">${(d.tracks || []).length} 首${d.playlist.comment ? ' · ' + esc(d.playlist.comment) : ''}</div>
      </div>
      <span class="grow"></span>
      <button class="btn primary" data-act="playall">播放全部</button>
      <button class="btn ghost" data-act="sharepl" data-id="${esc(d.playlist.id)}"
        title="生成这个歌单的公开分享链接">分享</button>
      <button class="btn ghost" data-act="delpl" data-id="${esc(d.playlist.id)}">删除歌单</button>
    </div>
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

async function loadSidePlaylists() {
  try {
    // 侧栏计数跟当前路由无关：不参与 routeSeq 竞态判定，否则切页面时被丢弃
    const d = await api('/api/playlists', {}, { anyRoute: true });
    $('#sidePlaylists').innerHTML = (d.items || []).map(p =>
      `<a href="#/playlist/${p.id}" style="display:flex;align-items:center;gap:8px">
         ${p.cover
           ? `<img src="${esc(mediaURL(p.cover))}" alt="" loading="lazy"
                style="width:22px;height:22px;border-radius:4px;object-fit:cover;flex:0 0 22px">`
          : `<span style="width:22px;height:22px;border-radius:4px;background:rgba(255,255,255,.08);
                 display:inline-flex;align-items:center;justify-content:center;flex:0 0 22px">${icon('music')}</span>`}
         <span style="flex:1;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(p.name)}</span>
          <span style="color:var(--ink-3)">${p.trackCount}</span></a>`).join('') ||
      '<div style="padding:6px 12px;color:var(--ink-3);font-size:var(--fs-label)">还没有歌单</div>';
  } catch (_) { }
}

/* ---------------- 曲库目录管理 ---------------- */


  Object.assign(window.TY, {
    homeRailRO,
    loadSidePlaylists,
    openArtistRules,
    shortOf,
    viewAlbum,
    viewAlbums,
    viewAlbumsRecent,
    viewArtist,
    viewArtists,
    viewFavorites,
    viewFolders,
    viewGenres,
    viewHistory,
    viewHome,
    viewPlaylist,
    viewSearch,
    viewTracks
  });
})();
