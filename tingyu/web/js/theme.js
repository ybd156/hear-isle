/* 听屿 · theme —— 由 app.js 拆分而来，行为与原实现一致 */
(() => {
  'use strict';
  const { $, $$, icon, on, store } = window.TY;

// roving tabindex（ARIA APG radiogroup）：选中项 tabindex="0"、其余 "-1"，Tab 进组时焦点落在
// 选中项上；一组都没选中时兜底第一项，避免整组不可 Tab。只动 tabindex，不动任何 class，
// 所以视觉零变化。设置页控件不存在时（首屏未渲染设置视图）items 为空，直接跳过。
// 声明在所有 paint 之前：本模块加载时 applyTheme → applyAccent / syncThemeSeg 就会走到它。
function syncRadioTabindex(items, isOn) {
  if (!items.length) return;
  const active = items.find(isOn) || items[0];
  items.forEach(b => b.setAttribute('tabindex', b === active ? '0' : '-1'));
}

// 四档强调色的 key 与显示名。色值（浅/暗两档、ink）全部由 style.css 的
// html[data-accent] / html.dark[data-accent] 提供，JS 只负责切属性。
// 必须声明在 accentKey / applyAccent 之前：模块加载时
// 「if ($('#themeBtn')) applyTheme(currentTheme())」就会走到 applyAccent。
const ACCENT_KEYS = ['cyan', 'blue', 'purple', 'orange'];
const ACCENT_NAMES = { cyan: '青', blue: '蓝', purple: '紫', orange: '橙' };

function accentKey() {
  try {
    const v = store.getItem('ty_accent');
    return ACCENT_KEYS.includes(v) ? v : 'cyan';
  } catch (_) { return 'cyan'; }
}

// 写 CSS 变量而不是换样式表：切换是即时的，不需要重新加载任何东西。
// 深浅两套值在这里算，所以 applyTheme 每次切完都要再调一次本函数。
function applyAccent(key) {
  const k = ACCENT_KEYS.includes(key) ? key : 'cyan';
  const root = document.documentElement;
  // 强调色的全部色值都由 style.css 的 html[data-accent] / html.dark[data-accent] 提供；
  // JS 只负责切属性，不再往内联样式里写任何颜色。
  root.setAttribute('data-accent', k);
  const dots = $$('#setAccentDots [data-accent-key]');
  dots.forEach(b => {
    const on = b.dataset.accentKey === k;
    b.classList.toggle('on', on);
    b.setAttribute('aria-checked', on ? 'true' : 'false');
    const t = b.querySelector('.acc-tick');
    if (on && !t) b.insertAdjacentHTML('beforeend', `<span class="acc-tick" aria-hidden="true">${icon('check')}</span>`);
    else if (!on && t) t.remove();
  });
  syncRadioTabindex(dots, b => b.dataset.accentKey === k);
}

function setAccent(key) {
  const k = ACCENT_KEYS.includes(key) ? key : 'cyan';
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

/* 界面字号三档：small / normal / large，存 ty_fontsize。
   取值只对应 CSS 侧的 html[data-fontsize="…"] 三档块，JS 这里不出现任何字号数值 ——
   每个档位对应的 --fs-* 由 tokens.css 决定（TYPO-SPEC §1.1 / §1.2）。
   与 ty_density / ty_theme / ty_motion 正交：切字号不动它们，切它们不动字号。 */
const FONTSIZE_KEYS = ['small', 'normal', 'large'];
const FONTSIZE_LABEL = { small: '小（兼容旧版）', normal: '标准', large: '大' };
function fontSize() {
  try {
    const v = store.getItem('ty_fontsize');
    return FONTSIZE_KEYS.includes(v) ? v : 'normal';
  } catch (_) { return 'normal'; }
}
// 只写属性、不碰内联 style：内联 --fs-* 会赢过 CSS 的档位块（TYPO-SPEC §1.2）。
function applyFontSize(k) {
  document.documentElement.dataset.fontsize = k;
}
function setFontSize(v) {
  const k = FONTSIZE_KEYS.includes(v) ? v : 'normal';
  // 非法值只回落 normal、不写回 localStorage，避免把脏值固化（TYPO-SPEC §1.2）。
  // 这里刻意与 setDensity 不同：setDensity 任何值都会写回。
  if (k === v) { try { store.setItem('ty_fontsize', k); } catch (_) { } }
  applyFontSize(k);
  return k;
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

/* 主题：auto、light、dark 三态循环，存在 store 的 ty_theme 键。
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
  // 地址栏颜色直接读 --surface，和页面底同色，不再在 JS 里写死色值
  if (meta) { const c = getComputedStyle(root).getPropertyValue('--surface').trim(); if (c) meta.setAttribute('content', c); }
  const btn = $('#themeBtn');
  if (btn) {
    btn.innerHTML = (mode === 'dark' ? icon('theme-dark') : mode === 'light' ? icon('theme-light') : icon('theme-auto')) + ' ' + THEME_LABEL[mode];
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
  const items = $$('#setThemeSeg [data-seg]');
  items.forEach(b => {
    const on = b.dataset.seg === mode;
    b.classList.toggle('on', on);
    b.setAttribute('aria-checked', on ? 'true' : 'false');
    const mark = b.querySelector('.seg-mark');
    if (mark) mark.innerHTML = on ? icon('check') : '';
  });
  syncRadioTabindex(items, b => b.dataset.seg === mode);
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
// 界面字号同理：模块加载即套上，早于 boot()，避免首屏闪动。
// 走 applyFontSize 而不是 setFontSize：启动只读不写，脏值不会被固化。
applyFontSize(fontSize());

  Object.assign(window.TY, {
    ACCENT_KEYS,
    ACCENT_NAMES,
    DENSITY_LABEL,
    FONTSIZE_KEYS,
    FONTSIZE_LABEL,
    HOME_CARD_IDS,
    HOME_CARD_LABEL,
    THEME_LABEL,
    THEME_MODES,
    accentKey,
    applyAccent,
    applyFontSize,
    applyTheme,
    currentTheme,
    densityMode,
    fontSize,
    homeCardsConfig,
    homeCardsDefault,
    motionMode,
    prefersDark,
    saveHomeCards,
    setAccent,
    setDensity,
    setFontSize,
    setMotion,
    syncThemeSeg,
    themeCycle
  });
})();
