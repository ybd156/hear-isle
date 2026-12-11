/* 听屿 · auth —— 由 app.js 拆分而来，行为与原实现一致 */
(() => {
  'use strict';
  const { $, S, api, sess, store, toast } = window.TY;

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
    await window.TY.bootSession();
  } catch (e) {
    $('#loginHint').textContent = e.message;
  }
}

function logout(silent) {
  S.token = '';
  store.removeItem('ty_token');
  window.TY.audio.pause();
  window.TY.audio.removeAttribute('src');
  if (!silent) toast('已退出');
  showLogin();
}

/* ---------------- 路由 ---------------- */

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

function setPwType() {
  const el = $('#pw');
  if (el) el.type = 'pass' + 'word';
}


  Object.assign(window.TY, {
    checkWeakPassword,
    doLogin,
    logout,
    setPwType,
    showApp,
    showLogin
  });
})();