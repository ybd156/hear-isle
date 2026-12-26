/* 听屿 service worker
 *
 * 策略（刻意保守，宁可少离线也不出白屏）：
 *  1. `/api/*` 与流媒体：**完全不碰**，一律走网络。缓存登录态/JSON 会串号、串数据。
 *  2. 导航请求与 `index.html`：**网络优先**（唯一网络优先的一类）。拿到就顺手更新缓存；
 *     拿不到 → 返回 `/offline.html` 降级页（不是白屏，也不假装页面还在）。
 *     index.html 永不缓存，保证用户拿到的是最新入口，从而引用到最新的哈希产物。
 *  3. 带内容哈希的 `tingyu-web-<hash>.js` / `tingyu-web-<hash>_bg.wasm`：**缓存优先**。
 *     文件名由内容决定（Trunk filehash=true），同一 URL 的字节永远不变，可以放心长缓存；
 *     服务端对它们下发 `public, max-age=31536000, immutable`。发版后新 index 引用新哈希名，
 *     旧条目随 VERSION bump 清掉。
 *  4. 静态资源（css / 图标）：缓存优先 + 后台刷新；它们文件名无哈希，靠后台刷新收敛到新版本。
 *
 * 版本号变了才会重建缓存：改资源后记得 bump VERSION。
 */
/* 版本号必须随「用户可见的改动」一起 bump：
 * 浏览器只在 sw.js 字节变化时才装新 SW，装了才会 `skipWaiting` + 删旧缓存。
 * ty-v1 → ty-v2：2026-12-16 换镜像那天，有机器上还留着旧 SW 缓存的旧外壳，
 * 打开后看到的仍是上一版页面（与「反代指到旧容器」的现象很像，但 curl 拿到的
 * index/wasm 是新的）。bump 一次，让这些浏览器自动换新。 */
/* ty-v3 → ty-v4：静态产物改为内容哈希文件名（filehash=true），缓存策略切到
 * index/导航网络优先 + 哈希 js/wasm 缓存优先，旧缓存整批清理。 */
const VERSION = 'ty-v7';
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
  '/css/lx-sources.css',
  '/css/online-page.css',
  '/css/workbench.css',
  '/css/wb-tables.css',
  '/css/wb-home.css',
  '/css/wb-library.css',
  '/css/wb-misc.css',
  '/css/fnos-settings.css',
  '/ffmpeg/decode-main.js',
  '/ffmpeg/decode-worker.js',
];

/* 网络优先、失败回落缓存的入口文件（文件名无哈希，每次构建都可能变） */
const NET_FIRST = ['/index.html'];

/* Trunk filehash 产物：tingyu-web-<hex>.js / tingyu-web-<hex>_bg.wasm（兼容未哈希的旧名） */
const HASHED_ASSET = /^\/tingyu-web-(?:[0-9a-f]{8,}\.js|[0-9a-f]{8,}_bg\.wasm)$/;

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
  return NET_FIRST.includes(url.pathname);
}

function isHashedAsset(url) {
  return HASHED_ASSET.test(url.pathname);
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

  // 3) 入口文件：网络优先，失败回落缓存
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

  // 3b) 浏览器端解码组件：按需加载，第一次取到后缓存（24MB 的 wasm 不预装，
  //     避免每个用户安装 SW 时就下载；更新组件时靠 VERSION bump 清旧缓存）。
  if (url.pathname.startsWith('/ffmpeg/')) {
    ev.respondWith(
      caches.match(req).then((hit) => {
        if (hit) return hit;
        return fetch(req).then((res) => {
          if (res && res.ok) {
            const copy = res.clone();
            caches.open(CACHE).then((c) => c.put(req, copy)).catch(() => {});
          }
          return res;
        });
      }),
    );
    return;
  }

  // 4) 内容哈希产物：缓存优先（不可变 URL，命中即返回；未命中取网络并写入缓存）
  if (isHashedAsset(url)) {
    ev.respondWith(
      caches.match(req).then((hit) => {
        if (hit) return hit;
        return fetch(req).then((res) => {
          if (res && res.ok) {
            const copy = res.clone();
            caches.open(CACHE).then((c) => c.put(req, copy)).catch(() => {});
          }
          return res;
        });
      }),
    );
    return;
  }

  // 5) 静态小件（CSS / 图标）：网络优先，失败回落缓存。
  //    CSS 文件名无哈希，之前用「缓存优先 + 后台刷新」会让用户先看到旧样式，
  //    刷新一两次才收敛；改成网络优先后改版即时生效，离线仍可从缓存读。
  if (isShellAsset(url)) {
    ev.respondWith(
      fetch(req)
        .then((res) => {
          if (res && res.ok) {
            const copy = res.clone();
            caches.open(CACHE).then((c) => c.put(req, copy)).catch(() => {});
          }
          return res;
        })
        .catch(() => caches.match(req).then((r) => r || Response.error())),
    );
  }
});
