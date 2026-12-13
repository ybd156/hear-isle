/* 听屿 · views-settings —— 由 app.js 拆分而来，行为与原实现一致 */
(() => {
  'use strict';
  const { $, $$, ACCENT_KEYS, ACCENT_NAMES, DENSITY_LABEL, FONTSIZE_LABEL, HOME_CARD_LABEL, ONLINE_SOURCES, RATE_STEPS, S, accentKey, api, applyAccent, applyPlayRate, applyTheme, audio, checkWeakPassword, currentTheme, densityMode, dialog, esc, fmtDate, fmtWhen, fontSize, homeCardsConfig, homeCardsDefault, icon, loadSidePlaylists, logout, lyFont, motionMode, notifyOn, notifyScanDone, notifySupported, on, onlineSources, pageSize, pickDir, playRate, pollScan, pruneQueue, saveHomeCards, saveOnlineSources, setAccent, setDensity, setFontSize, setLyFont, setMotion, setNowPlaying, setOnlyPlayable, setPageSize, setSleepMode, shortClipLimit, shortClipOff, sleepMode, sleepRemainText, store, syncModeBtn, toast, view } = window.TY;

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
    && listenState.saved.addr !== ((listenState.running && listenState.running.addr) || ''));
  const st = s.settings || {};
  // 边听边存：服务端有布尔值就以它为准，并回写本机镜像；拿不到时才退回 localStorage。
  const autoSave = (typeof st.autosave_preview === 'boolean')
    ? st.autosave_preview
    : store.getItem('ty_autosave') === '1';
  window.TY.state.autoSavePreview = autoSave;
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
      title="拖拽或用上移、下移按钮调整 ${esc(CROSS_LABEL[k])} 的位置">
      <span class="co-idx" aria-hidden="true">${i + 1}</span>
      <span class="co-name">${esc(CROSS_LABEL[k])}</span>
      <button class="co-mv" type="button" data-co-up="${esc(k)}"
        title="上移 ${esc(CROSS_LABEL[k])}" aria-label="上移 ${esc(CROSS_LABEL[k])}" ${i === 0 ? 'disabled' : ''}>${icon('arrow-up')}</button>
      <button class="co-mv" type="button" data-co-down="${esc(k)}"
        title="下移 ${esc(CROSS_LABEL[k])}" aria-label="下移 ${esc(CROSS_LABEL[k])}" ${i === n - 1 ? 'disabled' : ''}>${icon('arrow-down')}</button>
    </span>`;

  /* 7 组是固定的顶层结构。组切换只切 hidden，不重渲染：
     handler 只绑一次，切完永远有效；URL 用 replaceState 记住当前组，刷新能停在原处。 */
const GROUPS = [['server', '服务器'], ['tools', '组件'], ['lib', '曲库'], ['quality', '音质'],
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
     顺序先看取链成功率（后端算好的 stats），再看 rank（手动优先级），
     两边算法必须一致，否则列表显示的顺序和实际取链顺序会对不上。 */
  const LX_ORD_RANK = 9999;
  const lxOrdRank = (sc, src) => {
    const r = Number(((sc && sc.rank) || {})[src]) || 0;
    return r > 0 ? r : LX_ORD_RANK;
  };
  // 与后端 lxRate 同一套拉普拉斯平滑：新脚本 0.5，样本越多越可信。
  const lxStatOf = (sc, src) => {
    const st = ((sc && sc.stats) || {})[src] || {};
    const ok = Number(st.ok) || 0;
    const fail = Number(st.fail) || 0;
    return { ok, fail, n: ok + fail, rate: (ok + 1) / (ok + fail + 2) };
  };
  // list: /api/lx/scripts 的 scripts 数组；返回该源已启用脚本的有序列表
  const lxOrderOf = (list, src) => (list || [])
    .filter(sc => sc && sc.enabled && sc.enabled[src])
    .map((sc, i) => {
      const st = lxStatOf(sc, src);
      return { id: sc.id, name: sc.name || '未命名脚本', rank: lxOrdRank(sc, src), rate: st.rate, ok: st.ok, fail: st.fail, i };
    })
    .sort((a, b) => (b.rate - a.rate) || (a.rank - b.rank) || (a.i - b.i))
    .map(x => ({ id: x.id, name: x.name, rank: x.rank === LX_ORD_RANK ? 0 : x.rank, ok: x.ok, fail: x.fail }));

  const LX_CIRC = '①②③④⑤⑥⑦⑧⑨⑩⑪⑫';

  // 成功率按「成功/总次数」显示；一次没试过就说没试过，别写 0%。
  const lxRateText = (it) => {
    const ok = Number(it && it.ok) || 0;
    const fail = Number(it && it.fail) || 0;
    const n = ok + fail;
    if (!n) return '未试过';
    return Math.round((ok / n) * 100) + '%（' + ok + '/' + n + '）';
  };

  /* 卡片默认折叠，摘要行就要把「按成功率排」的结果写出来：
     不然不展开卡片的人根本看不出有这个机制（用户反馈「没看出成功率优选」）。 */
  let lxData = lxState;
  const lxSummaryText = () => {
    const list = (lxData && lxData.scripts) || [];
    if (!list.length) return '还没导入脚本';
    const n = list.length;
    // 挑「尝试次数最多」的源举例：次数越多越说明问题，也避免拿只试过一次的源吹牛
    let best = null;
    LX_SRC_ORDER.filter(k => k !== 'local').forEach(src => {
      const items = lxOrderOf(list, src);
      const top = items[0];
      if (!top) return;
      const att = (Number(top.ok) || 0) + (Number(top.fail) || 0);
      if (!att) return;
      if (!best || att > best.att) best = { src, top, att };
    });
    if (!best) return n + ' 个脚本 · 还没有战绩，取一次链就出现';
    return n + ' 个脚本 · ' + lxLabel(best.src) + '首选「' + (best.top.name || '未命名脚本') + '」' + lxRateText(best.top);
  };
  const lxPaintSummary = () => {
    const el = $('#lxSum');
    if (el) el.textContent = lxSummaryText();
  };

  // 一个音乐源一行「优先顺序」：序号 + 脚本名 + 上移/下移（触屏不小于 28x28，见 style.css）
  const lxOrderRow = (src, items) => {
    const no = i => LX_CIRC[i] || (i + 1) + '.';
    // 一个源只启用了一个脚本时也照样显示：不然「按成功率优选」在界面上根本看不见
    const anyTried = items.some(it => (Number(it.ok) || 0) + (Number(it.fail) || 0) > 0);
    const lis = items.map((it, i) => `<li class="lx-order-item" data-lx-oid="${esc(it.id)}">
            <span class="lx-order-no" aria-hidden="true">${no(i)}</span>
            <span class="lx-order-name" title="${esc(it.name)}">${esc(it.name)}${i === 0
        ? ' <span class="lx-order-pick" title="取链时先试这个">首选</span>' : ''}</span>
            <span class="lx-order-rate" title="取链成功率：成功次数 / 尝试次数">${esc(lxRateText(it))}</span>
            <span class="lx-order-btns">
              <button type="button" class="lx-order-btn" data-lx-omove="-1" data-lx-osrc="${esc(src)}"
                data-lx-oid="${esc(it.id)}" title="上移" aria-label="上移 ${esc(it.name)}"${i === 0 ? ' disabled' : ''}>${icon('arrow-up')}</button>
              <button type="button" class="lx-order-btn" data-lx-omove="1" data-lx-osrc="${esc(src)}"
                data-lx-oid="${esc(it.id)}" title="下移" aria-label="下移 ${esc(it.name)}"${i === items.length - 1 ? ' disabled' : ''}>${icon('arrow-down')}</button>
            </span>
          </li>`).join('');
    return `<div class="lx-order" data-lx-order="${esc(src)}"
        data-lx-order-ids="${esc(JSON.stringify(items.map(x => x.id)))}">
        <div class="lx-order-head">${esc(lxLabel(src))} · 优先顺序</div>
        <ol class="lx-order-list">${lis}</ol>
        <p class="lx-order-hint">${anyTried
        ? '按取链成功率自动排（高的先试），第一个换到能播的直链就停、不再试后面的；成功率相同才按手动顺序。上移/下移会清掉该源的战绩，让新顺序立刻生效。'
        : '还没有战绩：搜一首歌取一次链，成功率就会出现在这里。在那之前按手动顺序试，第一个成功即停。'}</p>
      </div>`;
  };

  // 只重画某一源的顺序块：整卡重渲染会把用户粘了一半的脚本正文清掉
  const lxPaintOrder = (src, order) => {
    const card = $('#lxCard');
    if (!card) return;
    // 不用拼选择器：源 key 里出现引号或反斜杠就会把选择器拼坏（转义一个还会漏另一个）
    const box = Array.from(card.querySelectorAll('.lx-order'))
      .find(el => el.dataset.lxOrder === src) || null;
    const items = (order || []).map(x => ({
      id: x.id, name: x.name || '未命名脚本', rank: Number(x.rank) || 0,
      ok: Number(x.ok) || 0, fail: Number(x.fail) || 0,
    }));
    if (items.length < 1) { if (box) box.remove(); return; }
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
          // 拖顺序会清掉该源的战绩（见 lx.go SetOrder），摘要行得跟着重算
          await lxRefresh();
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
    // 需要显示「优先顺序」的源：只要该源启用了脚本就显示（1 个也要显示成功率与首选）
    const orders = LX_SRC_ORDER
      .filter(k => k !== 'local')
      .map(k => ({ src: k, items: lxOrderOf(list, k) }))
      .filter(o => o.items.length >= 1)
      .map(o => lxOrderRow(o.src, o.items))
      .join('');
    return `<div class="set-sec-title">洛雪自定义源</div>
      <p class="set-hint lx-intro">自定义源是洛雪音乐格式的 JS 脚本，用来补前面这些内置源取不到的歌。启用后在取链时优先走脚本，脚本失败会自动回落内置源。</p>
    <div class="lx-host">
      ${host.running ? '<span class="badge ok" id="lxHostBadge">运行中</span>'
    : `<span class="badge ${host.canStart ? 'mid' : 'bad'}" id="lxHostBadge">未启动</span>`}
      ${host.running ? '' : `<button class="btn sm" id="lxHostStart" ${host.canStart ? '' : 'disabled'}>启动宿主</button>`}
      <span class="lx-host-note">${esc(host.reason || '')}</span>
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
    lxData = d;
    card.innerHTML = lxCardInner(d);
    const ta2 = $('#lxScript');
    const nm2 = $('#lxName');
    if (ta2 && keep.script) ta2.value = keep.script;
    if (nm2 && keep.name) nm2.value = keep.name;
    lxBind();
  };

const lxBind = () => {
  lxPaintSummary();
  // 宿主状态：以前只有「未启动」三个字，看不出是坏了还是没轮到。
  // 现在给出原因，并给一个「启动宿主」按钮，点了立刻拉起并刷新状态。
  const hostBtn = $('#lxHostStart');
  if (hostBtn) hostBtn.onclick = async () => {
    hostBtn.disabled = true;
    hostBtn.textContent = '启动中…';
    try {
      const d = await api('/api/lx/host/start', { method: 'POST' });
      toast(d && d.running ? '自定义源宿主已启动' : ('没能启动：' + (d && (d.error || d.reason) || '未知原因')));
    } catch (e) {
      toast(e.message);
    }
    await lxRefresh();
    // lxRefresh 成功会整卡重画（按钮自然复位）；它失败时卡片还是旧的，
    // 按钮就永远停在「启动中…」——这里兜底复位。
    if (hostBtn.isConnected && hostBtn.disabled) {
      hostBtn.disabled = false;
      hostBtn.textContent = '启动宿主';
    }
  };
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

    // 优先顺序：上移、下移只重画该源那一条，不动整卡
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

        <!-- 1.5 组件：ffmpeg / 内置源都是「按需安装」，镜像里不带 -->
        <section class="set-group" id="sec-tools" ${paneAttr('tools')}>
          <h2 class="set-group-title">组件</h2>

          <div class="set-card">
            <div class="set-sec-title">内置源组件（musicdl）
              <span class="badge mid set-inline-badge" id="setMusicdlBadge">检查中…</span></div>
            <p class="set-hint">搜歌、下载、歌词、封面补全都靠它。它按 PolyForm 非商业许可发布，不随镜像分发，
              需要在这里装一次（约 1 分钟）。装在数据目录里，升级镜像不会丢。</p>
            <div class="set-actions">
              <button class="btn small primary" type="button" id="setMusicdlInstall">安装 / 修复</button>
              <span class="set-hint" id="setMusicdlState"></span>
            </div>
            <pre class="set-log" id="setMusicdlLog" hidden></pre>
          </div>

          <div class="set-card">
            <div class="set-sec-title">转码组件（ffmpeg）
              <span class="badge mid set-inline-badge" id="setFfmpegBadge">检查中…</span></div>
            <p class="set-hint">APE / WMA / DSF 这类浏览器放不了的格式要靠它转码；不装也能听 flac / mp3。
              同样不随镜像分发，装了落在数据目录的 tools 里。</p>
            <div class="set-actions">
              <button class="btn small primary" type="button" id="setFfmpegInstall">安装</button>
              <span class="set-hint" id="setFfmpegState"></span>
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
                  title="移除目录" aria-label="移除目录">${icon('close')}</button>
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
              <input type="checkbox" id="setOnlyPlayable" ${window.TY.state.onlyPlayable ? 'checked' : ''}>
            </label>
            <label class="set-toggle">
              <span class="set-toggle-txt">边听边存 · 试听时自动下载入库
                <small>开着时，试听解析出直链就在后台把这首存进曲库，不打断播放；同一首 10 分钟内只存一次</small></span>
              <input type="checkbox" id="setAutosave" ${autoSave ? 'checked' : ''}>
            </label>

            <details class="set-more">
              <summary>洛雪自定义源<span class="set-dim" id="lxSum">脚本管理，一般不用动</span></summary>
              <div class="lx-card" id="lxCard">${lxCardInner(lxState)}</div>
            </details>

            <details class="set-more">
              <summary>跨源兜底与取链<span class="set-dim">默认按内置顺序，一般不用动</span></summary>
              <label class="set-toggle">
                <span class="set-toggle-txt">跨源兜底
                  <small>本源拿不到直链时，按下面的顺序去别的源找同名可播版本；找不到就用试听片段</small></span>
                <input type="checkbox" id="setCrossOff" ${st.crossOff ? '' : 'checked'}>
              </label>
              <label class="set-toggle">
                <span class="set-toggle-txt">只用自定义源取链
                  <small>开了以后，启用了洛雪脚本的源只认脚本给的直链：不再回落 Go 原生源、跨源兜底和内置解析，脚本全挂就直接报错。只想用自己挑的脚本时打开</small></span>
                <input type="checkbox" id="setLXOnly" ${st.lxOnly ? 'checked' : ''}>
              </label>
              <div class="co-head">
                <span class="co-label">兜底顺序<span class="set-dim">越靠前越先尝试</span></span>
                <button class="btn ghost small" type="button" id="setCrossReset"
                  title="恢复成内置默认顺序：酷我 · 咪咕 · 酷狗 · 千千 · 网易云 · QQ">恢复默认顺序</button>
              </div>
              <div class="co-list" id="setCrossOrder" role="list" aria-label="跨源兜底顺序，可点箭头上下移动，桌面端也可拖拽">
                ${crossOrder.map((k, i) => crossChip(k, i, crossOrder.length)).join('')}
              </div>
              <p class="set-hint">改完顺序点本页底部的「保存在线源」；手机上拖拽不触发，用每张卡上的上移、下移按钮。</p>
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
<small>短于阈值的版本视为试听片段，弹出候选版本让你挑；关掉后不再提示，直接播</small></span>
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
              <div class="seg" id="setThemeSeg" role="radiogroup" aria-label="主题">
                ${[['auto', '跟随系统'], ['light', '浅色'], ['dark', '深色']].map(([v, n]) => `
                  <button class="seg-btn" type="button" role="radio" data-seg="${v}" aria-checked="false"
                    title="切换到${n}外观"><span class="seg-mark" aria-hidden="true"></span>${n}</button>`).join('')}
              </div>
            </div>
            <div class="field field-col"><span>强调色</span>
              <div class="acc-dots" id="setAccentDots" role="radiogroup" aria-label="强调色">
                ${ACCENT_KEYS.map(k => `
                  <button class="acc-dot" type="button" role="radio" data-accent-key="${k}"
                    aria-checked="false" title="强调色：${ACCENT_NAMES[k]}">
<span class="acc-dot-name">${ACCENT_NAMES[k]}</span></button>`).join('')}
              </div>
            </div>
            <div class="field"><span>列表密度</span>
              <div class="seg" id="setDensitySeg" role="radiogroup" aria-label="列表密度">
                ${[['compact', '紧凑'], ['normal', '标准'], ['cozy', '宽松']].map(([v, n]) => `
                  <button class="seg-btn" type="button" role="radio" data-density-seg="${v}" aria-checked="false"
                    title="列表密度：${n}"><span class="seg-mark" aria-hidden="true"></span>${n}</button>`).join('')}
              </div>
            </div>
            <div class="field"><span>动效强度</span>
              <div class="seg" id="setMotionSeg" role="radiogroup" aria-label="动效强度">
                ${[['normal', '正常'], ['reduced', '减弱']].map(([v, n]) => `
                  <button class="seg-btn" type="button" role="radio" data-motion-seg="${v}" aria-checked="false"
                    title="动效强度：${n}"><span class="seg-mark" aria-hidden="true"></span>${n}</button>`).join('')}
              </div>
            </div>
            <div class="field"><span>界面字号</span>
              <div class="seg" id="setFontSizeSeg" role="radiogroup" aria-label="字号">
                ${[['small', '小（兼容旧版）'], ['normal', '标准'], ['large', '大']].map(([v, n]) => `
                  <button class="seg-btn" type="button" role="radio" data-fontsize-seg="${v}" aria-checked="false"
                    title="界面字号：${n}"><span class="seg-mark" aria-hidden="true"></span>${n}</button>`).join('')}
              </div>
            </div>
            <p class="hint set-hint">兼容旧版字号，正文 13px，低于推荐的可读下限；仅在需要与旧版一致时使用。</p>
            <p class="set-hint">这五项只写在这台设备的浏览器里，换设备不跟随；选「跟随系统」时与手机的深色模式同步。</p>
          </div>

          <div class="set-card">
            <div class="set-sec-title">首页卡片</div>
            <p class="set-hint">勾选控制显示，上移、下移按钮调顺序，首页按这里的顺序铺卡片。</p>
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
            <div class="row"><div class="k">监听范围</div><div class="v">${
              (net && (net.httpAddr || '').indexOf('0.0.0.0') >= 0) || /^:\d+$/.test((net && net.httpAddr) || '')
                ? '所有网卡 · 局域网可访问'
                : '仅本机（改 SY_ADDR=:52100 可开放局域网）'
            }<br><span class="set-dim">HTTP ${esc(net ? net.httpAddr : ':52100')}</span></div></div>
            <p class="set-hint">手机 / 电视 / 其他电脑连同一个 Wi-Fi 就能访问。手机连不上时先看 Windows 防火墙是否放行 ${esc(net ? net.httpPort : '52100')} 入站。</p>
            <p class="set-hint">外网访问交给反向代理：程序只监听明文 HTTP，HTTPS 在反代那侧终结（证书、域名、端口都在反代里配）。</p>
          </div>

          <div class="set-card">
            <div class="set-sec-title">监听地址与开机自启</div>
            <div class="row"><div class="k">正在运行</div><div class="v">${listenState
              ? `<code>HTTP ${esc((listenState.running && listenState.running.addr) || '—')}</code>`
              : '<span class="warn">读取失败</span>'}</div></div>
            <div class="row"><div class="k">已保存</div><div class="v">${listenState
              ? ((listenState.saved && listenState.saved.addr)
                  ? `<code>HTTP ${esc(listenState.saved.addr)}</code>`
                  : '<span class="set-dim">跟随启动参数</span>')
              : '—'}</div></div>
            <div class="field"><span>HTTP 监听</span>
              <input id="setAddr" placeholder=":52100" aria-label="HTTP 监听地址"
                value="${esc((listenState && listenState.saved && listenState.saved.addr) || (listenState && listenState.running && listenState.running.addr) || '')}">
            </div>
            <div class="set-actions">
              <button class="btn primary small" type="button" id="setAddrSave">保存</button>
              <span class="set-hint">形如 <code>:52100</code>；留空 = 跟随启动参数。</span>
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
              <button class="btn ghost small" type="button" id="goLogs">打开日志页</button>
            </div>
          </div>

          <div class="set-card set-danger">
            <div class="set-sec-title">下载记录</div>
            <div class="row"><div class="v">在线下载任务
              <span class="set-dim">进度、失败原因、删除记录或连同文件一起删，都在「下载」页。</span></div>
              <button class="btn ghost small" type="button" id="goDownloads">打开下载页</button></div>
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
      if (el) el.textContent = `已探测 ${n} 个地址`;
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
  // 扫描按钮一钮两用：空闲时「立即扫描」，扫描中变「停止扫描」。
  // 大库全量扫描要几分钟，此前只能干等；后端 POST /api/scan/stop 会扫到哪算哪
  // （不做删除清理，不会因为停一次就把没扫到的歌清掉）。
  const scanBtn = $('#setScan');
  const startScan = async () => {
    const d = await api('/api/scan', { method: 'POST' });
    toast(d.started ? '已开始扫描' : '扫描已在进行中');
    tick();
  };
  const stopScan = async () => {
    scanBtn.disabled = true;
    try {
      const d = await api('/api/scan/stop', { method: 'POST' });
      if (!d.stopping) toast('当前没有扫描在跑');
    } catch (e) { toast(e.message); }
    scanBtn.disabled = false;
  };
  const tick = async () => {
    const stt = await api('/api/scan');
    const el = $('#setScanState');
    if (el) {
      if (stt.running) el.textContent = `扫描中 ${stt.done}/${stt.total}`;
      else if (stt.cancelled) el.textContent = `已停止：扫到 ${stt.done}/${stt.total}`;
      else el.textContent = `上次：${stt.total} 首`;
    }
    scanBtn.textContent = stt.running ? (stt.stopping ? '停止中…' : '停止扫描') : '立即扫描';
    scanBtn.disabled = !!stt.stopping;
    scanBtn.onclick = stt.running ? stopScan : startScan;
    if (stt.running) setTimeout(tick, 900);
    else if (!stt.cancelled) { notifyScanDone(stt); pruneQueue(); loadSidePlaylists(); }
  };
  scanBtn.onclick = startScan;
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
          autosave_preview: $('#setAutosave') ? $('#setAutosave').checked : window.TY.state.autoSavePreview,
          // 在线源那几张卡的字段一起带上：按指针语义只发这几个键，别的分组不受影响
          crossOff: $('#setCrossOff') ? !$('#setCrossOff').checked : st.crossOff,
          crossOrder: $('#setCrossOrder') ? crossOrder.slice() : st.crossOrder,
          sourceTimeout: $('#setSrcTimeout') ? Number($('#setSrcTimeout').value) : st.sourceTimeout,
          sourceLimit: $('#setSrcLimit') ? Number($('#setSrcLimit').value) : st.sourceLimit,
          previewQuality: $('#setPreviewQuality') ? $('#setPreviewQuality').value : st.previewQuality,
          lyricPrefer: $('#setLyricPrefer') ? $('#setLyricPrefer').value : st.lyricPrefer,
          lxOnly: $('#setLXOnly') ? $('#setLXOnly').checked : st.lxOnly,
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
          lxOnly: $('#setLXOnly') ? $('#setLXOnly').checked : st.lxOnly,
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
  // roving tabindex（ARIA APG radiogroup）：选中项 tabindex="0"、其余 "-1"，Tab 进组时焦点落在
  // 选中项上；一组都没选中时兜底第一项，避免整组不可 Tab。只动 tabindex，不动任何 class，
  // 所以视觉零变化。
  const syncRadioTabindex = (items, isOn) => {
    if (!items.length) return;
    const active = items.find(isOn) || items[0];
    items.forEach(b => b.setAttribute('tabindex', b === active ? '0' : '-1'));
  };
  const paintSeg = (sel, attr, val) => {
    const items = $$(sel);
    items.forEach(b => {
      const on = b.dataset[attr] === val;
      b.classList.toggle('on', on);
      b.setAttribute('aria-checked', on ? 'true' : 'false');
      const mark = b.querySelector('.seg-mark');
      if (mark) mark.innerHTML = on ? icon('check') : '';
    });
    syncRadioTabindex(items, b => b.dataset[attr] === val);
  };
  // 字号三档与另外四组同构（role="radio" + aria-checked + roving tabindex，见 DESIGN.md §3），
  // 直接复用 paintSeg，不再单独维护一套。
  // 声明在 paintUiState 之前：paintUiState 会调它，顺序反过来会踩 const 的 TDZ。
  const paintFontSizeSeg = () => paintSeg('#setFontSizeSeg [data-fontsize-seg]', 'fontsizeSeg', fontSize());
  const paintUiState = () => {
    paintSeg('#setThemeSeg [data-seg]', 'seg', currentTheme());
    paintSeg('#setDensitySeg [data-density-seg]', 'densitySeg', densityMode());
    paintSeg('#setMotionSeg [data-motion-seg]', 'motionSeg', motionMode());
    paintFontSizeSeg();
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
  $$('#setFontSizeSeg [data-fontsize-seg]').forEach(b => {
    b.onclick = () => { setFontSize(b.dataset.fontsizeSeg); paintUiState(); toast('界面字号：' + FONTSIZE_LABEL[fontSize()]); };
  });

  // ARIA APG radiogroup 键盘契约：方向键在组内移动并选中（首尾循环），Home / End 到首尾。
  // 选中态与 roving tabindex 都由各组自己的 paint 维护，所以这里只做「移动 + 触发点击 + 带焦点」。
  // 五组共用同一套，不逐组复制。强调色是横向色点排布，这里按 APG 允许的线性顺序处理
  // （ArrowRight/ArrowDown 下一项，ArrowLeft/ArrowUp 上一项），不做二维按行跳转。
  const bindRadioKeys = (boxSel, itemSel) => {
    const box = $(boxSel);
    if (!box) return;
    box.addEventListener('keydown', e => {
      const cur = e.target.closest(itemSel);
      if (!cur || !box.contains(cur)) return;
      const items = $$(itemSel, box);
      const i = items.indexOf(cur);
      if (i < 0 || !items.length) return;
      let next = null;
      if (e.key === 'ArrowRight' || e.key === 'ArrowDown') next = items[(i + 1) % items.length];
      else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') next = items[(i - 1 + items.length) % items.length];
      else if (e.key === 'Home') next = items[0];
      else if (e.key === 'End') next = items[items.length - 1];
      if (!next) return;
      e.preventDefault();
      next.click();
      next.focus();
    });
  };
  bindRadioKeys('#setThemeSeg', '[data-seg]');
  bindRadioKeys('#setAccentDots', '[data-accent-key]');
  bindRadioKeys('#setDensitySeg', '[data-density-seg]');
  bindRadioKeys('#setMotionSeg', '[data-motion-seg]');
  bindRadioKeys('#setFontSizeSeg', '[data-fontsize-seg]');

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
          ${i === 0 ? 'disabled' : ''}>${icon('arrow-up')}</button>
        <button class="co-mv" type="button" data-hc-down="${esc(it.id)}"
          title="下移${esc(HOME_CARD_LABEL[it.id] || it.id)}" aria-label="下移${esc(HOME_CARD_LABEL[it.id] || it.id)}"
          ${i === list.length - 1 ? 'disabled' : ''}>${icon('arrow-down')}</button>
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

  $('#goDownloads').onclick = () => { location.hash = '#/downloads'; };  $('#clearDownloads').onclick = async () => {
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
  syncModeBtn();
  });
  const psSel = $('#setPageSize');
  if (psSel) psSel.onchange = (e) => {
    window.TY.setPageSize(parseInt(e.target.value, 10) || 30);
    store.setItem('ty_page_size2', String(window.TY.state.pageSizeCache));
    toast('每页 ' + window.TY.state.pageSizeCache + ' 条');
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
    window.TY.state.autoSavePreview = on;
    try { store.setItem('ty_autosave', on ? '1' : '0'); } catch (_) { }
    try {
      // 只提交这一个字段：PUT 是逐字段指针语义，不会顺手覆盖别的设置
      await api('/api/settings', { method: 'PUT', body: { autosave_preview: on } });
      toast(on ? '边听边存已开启' : '边听边存已关闭');
    } catch (err) {
      // 服务端没存上就把开关拨回去，别让界面显示一个不生效的状态
      window.TY.state.autoSavePreview = !on;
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
    toast(e.target.checked ? '已开启：太短的片段会弹出候选版本' : '已关闭：不再提示，直接播放');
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

  // ---- 连接 ----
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

  // ---- 高级：服务端日志已独立成页（#/logs），这里只留一个入口 ----
  const goLogs = $('#goLogs');
  if (goLogs) goLogs.onclick = () => { location.hash = '#/logs'; };

  // ---- 组件：内置源（musicdl）/ ffmpeg 都是按需安装，镜像里不带 ----
  const mBadge = $('#setMusicdlBadge'), mBtn = $('#setMusicdlInstall');
  const mState = $('#setMusicdlState'), mLog = $('#setMusicdlLog');
  const fBadge = $('#setFfmpegBadge'), fBtn = $('#setFfmpegInstall'), fState = $('#setFfmpegState');
  let toolsTimer = 0;
  const setToolBadge = (el, ok, txt) => {
    if (!el) return;
    el.className = `badge ${ok ? 'ok' : 'mid'} set-inline-badge`;
    el.textContent = txt;
  };
  const refreshTools = async () => {
    if (toolsTimer) { clearTimeout(toolsTimer); toolsTimer = 0; }
    const [tools, setup] = await Promise.all([
      api('/api/tools').catch(() => null),
      api('/api/online/setup').catch(() => null),
    ]);

    const ff = (tools && tools.ffmpeg) || {};
    setToolBadge(fBadge, !!ff.installed, ff.installed ? '已安装' : (ff.installing ? '安装中…' : '未安装'));
    if (fState) fState.textContent = ff.installed ? (ff.version || '') : (ff.error || '');
    if (fBtn) fBtn.disabled = !!ff.installing;

    const ok = !!(setup && setup.installed);
    setToolBadge(mBadge, ok, setup
      ? (ok ? `已安装 ${setup.version || ''}` : (setup.installing ? '安装中…' : '未安装'))
      : '在线服务未配置');
    if (mState) mState.textContent = setup ? (setup.error || (ok ? `源 ${setup.sources} 个` : '搜歌前必须装')) : '';
    if (mBtn) mBtn.disabled = !!(setup && setup.installing);
    if (mLog) {
      const log = setup && setup.log ? String(setup.log).slice(-3000) : '';
      mLog.hidden = !log;
      mLog.textContent = log;
      if (log) mLog.scrollTop = mLog.scrollHeight;
    }

    // 装的过程中每 2 秒刷一次，装完自然停
    if ((setup && setup.installing) || ff.installing) toolsTimer = setTimeout(refreshTools, 2000);
  };

  if (mBtn) mBtn.onclick = async () => {
    mBtn.disabled = true;
    try {
      await api('/api/online/setup/install', { method: 'POST' });
      toast('开始安装内置源组件，约 1 分钟');
    } catch (e) { toast(e.message); }
    refreshTools();
  };
  if (fBtn) fBtn.onclick = async () => {
    fBtn.disabled = true;
    try {
      await api('/api/tools/install', { method: 'POST' });
      toast('开始下载 ffmpeg（约 28MB）');
    } catch (e) { toast(e.message); }
    refreshTools();
  };
  if (mBadge || fBadge) refreshTools();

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
    if (!addr) { toast('请填写 HTTP 监听地址，形如 :52100'); return; }
    addrSave.disabled = true;
    try {
      await api('/api/net/listen', { method: 'POST', body: { addr } });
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
      ${radio('trash', '删除文件并放进回收站', '文件移到回收站，可在 设置 › 曲库 › 删除与回收站 恢复')}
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
   强调色 ty_accent、列表密度 ty_density、动效强度 ty_motion、界面字号 ty_fontsize、
   首页卡片顺序与显隐 ty_home_cards（JSON 数组，元素 {id, shown}）。 */

  Object.assign(window.TY, {
    DEL_MODES,
    askDeleteMode,
    delPrefDefault,
    delPrefSaved,
    deletePrefCache,
    deletePrefs,
    deleteToast,
    viewSettings
  });
})();
