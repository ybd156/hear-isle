/* 听屿 service worker
 *
 * 策略（刻意保守，宁可少离线也不出白屏）：
 *  1. `/api/*` 与流媒体：**完全不碰**，一律走网络。缓存登录态/JSON 会串号、串数据。
 *  2. 导航请求：网络优先。拿到就顺手更新缓存；拿不到 → 返回 `/offline.html` 降级页
 *     （不是白屏，也不假装页面还在）。
 *  3. `index.html` 与带 SRI 的 `tingyu-web.js` / `tingyu-web_bg.wasm`：**网络优先**。
 *     原因：wasm 的完整性由 index.html 里的 `integrity=sha384-...` 校验（见服务端
 *     `web.rs`，wasm 走 no-cache + SRI）。若这里用缓存优先，旧 wasm 配上新 index
 *     会直接 SRI 失败 → 整页白屏。网络优先能保证「拿到的 wasm 一定配得上拿到的 index」。
 *  4. 静态资源（css / 图标）：缓存优先 + 后台刷新，它们没有 SRI，且有版本号文件名不变。
 *
 * 版本号变了才会重建缓存：改资源后记得 bump VERSION。
 */
/* 版本号必须随「用户可见的改动」一起 bump：
 * 浏览器只在 sw.js 字节变化时才装新 SW，装了才会 `skipWaiting` + 删旧缓存。
 * ty-v1 → ty-v2：2026-12-16 换镜像那天，有机器上还留着旧 SW 缓存的旧外壳，
 * 打开后看到的仍是上一版页面（与「反代指到旧容器」的现象很像，但 curl 拿到的
 * index/wasm 是新的）。bump 一次，让这些浏览器自动换新。 */
const VERSION = 'ty-v3';
const CACHE = `tingyu-${VERSION}`;

/* 预缓存：只放「离线降级也需要」和「没有 SRI 的小文件」 */
const SHELL = [
  '/offline.html',
  '/manifest.json',
  '/favicon.svg',
  '/icon-192.png',
  '/icon-512.png',
  '/css/tokens.css',
  '/css/themes.css',
  '/css/base.css',
  '/css/layout.css',
  '/css/components.css',
  '/css/views.css',
  '/css/responsive.css',
  '/css/app.css',
  '/css/ios.css',
];

/* 网络优先、失败回落缓存的「会变」资源（有 SRI 或每次构建都变） */
const NET_FIRST = ['/index.html', '/tingyu-web.js', '/tingyu-web_bg.wasm'];

self.addEventListener('install', (ev) => {
  ev.waitUntil(
    caches
      .open(CACHE)
      .then((c) => c.addAll(SHELL))
      .catch(() => {}) // 任一文件缺失不该让整个安装失败
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener('activate', (ev) => {
  ev.waitUntil(
    caches
      .keys()
      .then((keys) => Promise.all(keys.filter((k) => k !== CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  );
});

function isShellAsset(url) {
  return SHELL.includes(url.pathname);
}

function isNetFirst(url) {
  // CSS 也走网络优先：改版时样式文件名不变（Trunk filehash=false），
  // 缓存优先会让用户长期看到上一版的色板/间距（2026-12-16 线上真实发生过：
  // 服务端已是新色，浏览器里还是旧的暖色外壳）。CSS 一共约 60 KB，
  // 网络优先的代价远小于「用户以为没改」。失败仍回落缓存。
  return NET_FIRST.includes(url.pathname) || url.pathname.startsWith('/css/');
}

self.addEventListener('fetch', (ev) => {
  const req = ev.request;
  if (req.method !== 'GET') return;

  const url = new URL(req.url);
  if (url.origin !== self.location.origin) return;

  // 1) 接口与流：不缓存、不拦截
  if (
    url.pathname.startsWith('/api/') ||
    url.pathname.startsWith('/subsonic') ||
    url.pathname.startsWith('/lx/')
  ) {
    return;
  }

  // 2) 导航：网络优先 → 离线降级页
  if (req.mode === 'navigate') {
    ev.respondWith(
      fetch(req)
        .then((res) => {
          const copy = res.clone();
          caches.open(CACHE).then((c) => c.put('/index.html', copy)).catch(() => {});
          return res;
        })
        .catch(() => caches.match('/offline.html').then((r) => r || Response.error())),
    );
    return;
  }

  // 3) 会变的大件：网络优先，失败回落缓存
  if (isNetFirst(url)) {
    ev.respondWith(
      fetch(req)
        .then((res) => {
          const copy = res.clone();
          caches.open(CACHE).then((c) => c.put(req, copy)).catch(() => {});
          return res;
        })
        .catch(() => caches.match(req).then((r) => r || Response.error())),
    );
    return;
  }

  // 4) 静态小件：缓存优先 + 后台刷新
  if (isShellAsset(url)) {
    ev.respondWith(
      caches.match(req).then((hit) => {
        const net = fetch(req)
          .then((res) => {
            const copy = res.clone();
            caches.open(CACHE).then((c) => c.put(req, copy)).catch(() => {});
            return res;
          })
          .catch(() => hit);
        return hit || net;
      }),
    );
  }
});
