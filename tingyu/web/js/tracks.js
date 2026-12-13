/* 听屿 · tracks —— 由 app.js 拆分而来，行为与原实现一致 */
(() => {
  'use strict';
  const { $, BRAND_SVG, S, albumCoverSrc, coverURL, esc, favIcon, fmtDur, icon, pageState, pageStateKey, trackCoverSrc, trackSpec } = window.TY;

// 勾选批量删：选中状态存在模块里，翻页/换路由重画后仍然保留，
// 只有真正删完或点「取消选择」才清空。
const sel = new Set();

function selBar() {
  return `<div class="sel-bar" data-selbar${sel.size ? '' : ' hidden'}>
    <span data-selcnt>已选 ${sel.size} 首</span>
    <span class="grow"></span>
    <button class="btn ghost small danger" type="button" data-act="batchdeltracks">删除选中</button>
    <button class="btn ghost small" type="button" data-act="selclear">取消选择</button>
  </div>`;
}

// 勾选框和「全选」的状态同步：表格每次 route() 都会重建，所以靠委托监听，
// 不逐行绑事件（列表 300 行时逐行绑会明显拖慢渲染）。
function paintSel(wrap) {
  if (!wrap) return;
  const cnt = wrap.querySelector('[data-selcnt]');
  const bar = wrap.querySelector('[data-selbar]');
  if (cnt) cnt.textContent = `已选 ${sel.size} 首`;
  if (bar) bar.hidden = sel.size === 0;
  const all = wrap.querySelector('[data-sel-all]');
  if (all) {
    const boxes = Array.from(wrap.querySelectorAll('[data-sel-id]'));
    const on = boxes.filter(b => b.checked).length;
    all.checked = boxes.length > 0 && on === boxes.length;
    all.indeterminate = on > 0 && on < boxes.length;
  }
}

document.addEventListener('change', (ev) => {
  const t = ev.target;
  if (!t || !t.closest) return;
  const all = t.closest('[data-sel-all]');
  if (all) {
    const wrap = all.closest('.tracks-wrap');
    if (!wrap) return;
    wrap.querySelectorAll('[data-sel-id]').forEach((cb) => {
      cb.checked = all.checked;
      if (all.checked) sel.add(cb.dataset.selId); else sel.delete(cb.dataset.selId);
    });
    paintSel(wrap);
    return;
  }
  const one = t.closest('[data-sel-id]');
  if (!one) return;
  if (one.checked) sel.add(one.dataset.selId); else sel.delete(one.dataset.selId);
  paintSel(one.closest('.tracks-wrap'));
});

function trackRow(t, i, ctx) {
  const fav = S.favs.has(t.id);
  const playing = S.queue[S.qi] && S.queue[S.qi].id === t.id;
  const spec = trackSpec(t);
  return `<tr class="${playing ? 'playing' : ''}" data-id="${esc(t.id)}">
    <td class="sel"><input type="checkbox" class="row-sel" data-sel-id="${esc(t.id)}"
      aria-label="选择：${esc(t.title)}"${sel.has(t.id) ? ' checked' : ''}></td>
    <td class="idx" data-num="${i + 1}">${playing ? icon('music') : i + 1}</td>
    <td>
      <div class="tt tt-row">
      <span class="row-cover">${trackCoverSrc(t)
        ? `<img loading="lazy" src="${esc(trackCoverSrc(t))}" alt="">` : BRAND_SVG}</span>
        <div class="tt-txt">
          <span class="link" data-act="play" data-idx="${i}">${esc(t.title)}</span>
          ${spec ? `<small>${esc(spec)}</small>` : ''}
        </div>
      </div>
    </td>
    <td class="hide-m art"><span class="link" data-act="artist" data-id="${esc(t.artistId)}"
      title="${esc(t.artist)}">${esc(t.artist)}</span></td>
    <td class="hide-m"><span class="link" data-act="album" data-id="${esc(t.albumId)}">${esc(t.album)}</span></td>
    <td class="hide-m">${t.onlineSource
      ? `<span class="tag src" title="在线播放：音频实时取自 ${esc(window.TY.srcLabel(t.onlineSource))}">${esc(window.TY.srcLabel(t.onlineSource))}</span>`
      : `<span class="tag">${esc(t.format)}</span>`}</td>
    <td class="num">${fmtDur(t.duration)}</td>
    <td class="act">
      <button class="icon-btn ${fav ? 'row-fav' : ''}" data-act="fav" data-id="${esc(t.id)}" title="${fav ? '取消收藏' : '收藏'}"
        aria-label="${fav ? '取消收藏' : '收藏'}：${esc(t.title)}" aria-pressed="${fav ? 'true' : 'false'}">${favIcon(fav)}</button>
      <button class="icon-btn" data-act="addpl" data-id="${esc(t.id)}" title="加入歌单"
        aria-label="加入歌单：${esc(t.title)}">${icon('plus')}</button>
      <button class="icon-btn" data-act="info" data-id="${esc(t.id)}" title="文件信息"
        aria-label="文件信息：${esc(t.title)}">${icon('info')}</button>
      <button class="icon-btn" data-act="dl" data-id="${esc(t.id)}" title="下载"
        aria-label="下载：${esc(t.title)}">${icon('download')}</button>
      <button class="icon-btn" data-act="share" data-id="${esc(t.id)}" title="复制分享链接"
        aria-label="复制分享链接：${esc(t.title)}">${icon('share')}</button>
      <button class="icon-btn" data-act="deltrack" data-id="${esc(t.id)}" title="删除"
        aria-label="删除：${esc(t.title)}">${icon('trash')}</button>
    </td>
  </tr>`;
}

// 长列表分页：每页条数可在设置页调（默认 100）。页码按「列表特征」记，
// 换专辑/换关键词自动回第 1 页。
// 一屏 30 行，多的走底部换页（用户 2026-12-08 定的默认值）。
// 换了 key 是为了不吃到旧版把默认值写成 100 的那条记录。
function trackTable(tracks, ctxName) {
  if (!tracks.length) return '<p class="empty">这里还没有歌曲</p>';
  const size = window.TY.pageSize();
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
  return `<div class="tracks-wrap" data-ctx="${esc(key)}" data-ctxname="${esc(ctxName || '')}">${selBar()}<table class="tracks">
    <thead><tr><th class="sel"><input type="checkbox" class="sel-all" data-sel-all aria-label="全选本页"></th><th></th><th>标题</th><th class="hide-m art">歌手</th><th class="hide-m">专辑</th><th class="hide-m">格式</th><th class="num">时长</th><th class="act"></th></tr></thead>
    <tbody>${slice.map((t, i) => trackRow(t, start + i, ctxName)).join('')}</tbody></table>${pager}</div>`;
}

function cardHTML(item, kind) {
  const name = kind === 'artist' ? item.name : item.name;
  const sub = kind === 'artist' ? `${item.albumCount} 张专辑 · ${item.trackCount} 首` : item.artist;
  const key = item.coverKey;
  // 在线虚拟曲目组成的专辑没有本地 CoverKey，服务端给了 cover 兜底地址。
  const coverSrc = kind === 'album' ? albumCoverSrc(item) : (key ? coverURL(key) : '');
  const href = kind === 'artist' ? `#/artist/${item.id}` : `#/album/${item.id}`;
  return `<div class="card" data-href="${esc(href)}">
    <div class="cover">
      ${coverSrc ? `<img loading="lazy" src="${esc(coverSrc)}" alt="">` : `<div class="ph">${kind === 'artist' ? icon('artist') : icon('music')}</div>`}
      ${kind === 'album' ? `<button class="play-fab" data-act="playalbum" data-id="${esc(item.id)}" aria-label="播放专辑">${icon('play')}</button>` : ''}
    </div>
    <div class="t" title="${esc(name)}">${esc(name)}</div>
    <div class="s" title="${esc(sub)}">${esc(sub)}</div>
  </div>`;
}

// 首页专辑轨道的尺寸监听只留一个：每次重进首页都新建会攒下一堆
// 盯着已销毁 DOM 的 observer（滚动同步回调还持有旧的 prev/next）。

  Object.assign(window.TY, {
    cardHTML,
    trackRow,
    trackTable,
    selTracks: sel,
    clearSel() { sel.clear(); },
    paintSel
  });
})();
