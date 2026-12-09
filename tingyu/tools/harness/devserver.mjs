// 本地联调用的静态壳：/ 从磁盘读 tingyu\web（等价于 embed 后的资源），/api 反代到真实 52100。
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = 'D:\\Documents\\飞牛音乐\\tingyu\\web';
const UP_HOST = '127.0.0.1';
const UP_PORT = 52100;
const PORT = 52109;

const TYPES = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.ico': 'image/x-icon',
};

// index.html 里写的是 ?v=__ASSET_V__，正式服务由 main.go 的 serveIndex 替换；
// 这份静态壳也要替换，否则 dev 模式会去请求 app.js?v=__ASSET_V__（能拿但缓存键失真）。
const ASSET_V = 'dev-' + Date.now().toString(36);
const readIndex = () => fs.readFileSync(path.join(ROOT, 'index.html'), 'utf8')
  .replaceAll('__ASSET_V__', ASSET_V);

http.createServer((req, res) => {
  const u = new URL(req.url, 'http://x');
  if (/^\/(api|rest|music)\//.test(u.pathname)) {
    const p = http.request({
      host: UP_HOST, port: UP_PORT, path: req.url, method: req.method,
      headers: Object.assign({}, req.headers, { host: UP_HOST + ':' + UP_PORT }),
    }, r => {
      res.writeHead(r.statusCode || 502, r.headers);
      r.pipe(res);
    });
    p.on('error', e => { res.writeHead(502, { 'content-type': 'text/plain' }); res.end('proxy error: ' + e.message); });
    req.pipe(p);
    return;
  }
  const rel = u.pathname === '/' ? '/index.html' : u.pathname;
  const abs = path.join(ROOT, decodeURIComponent(rel));
  if (!fs.existsSync(abs) || fs.statSync(abs).isDirectory()) {
    res.writeHead(200, { 'content-type': TYPES['.html'], 'cache-control': 'no-store' });
    res.end(readIndex());
    return;
  }
  if (path.extname(abs) === '.html') {
    res.writeHead(200, { 'content-type': TYPES['.html'], 'cache-control': 'no-store' });
    res.end(readIndex());
    return;
  }
  res.writeHead(200, { 'content-type': TYPES[path.extname(abs)] || 'application/octet-stream', 'cache-control': 'no-store' });
  res.end(fs.readFileSync(abs));
}).listen(PORT, '127.0.0.1', () => console.log('dev-shell listening http://127.0.0.1:' + PORT));
