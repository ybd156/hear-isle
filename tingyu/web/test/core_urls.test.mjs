// 前端单测：媒体地址怎么拼、封面优先级、格式化函数。
//
// 为什么值得有：token 从 URL 里挪走、封面/流地址改同源，这类改动「看起来对」，
// 但只有真正点开页面才炸；Go 测试管不到 JS，门禁只能查字符串。这层补的就是
// 「前端函数被真正调用一次」的空档。
import test from 'node:test';
import assert from 'node:assert/strict';
import { makeSandbox, loadInto } from './harness.mjs';

const TY = loadInto(makeSandbox(), 'core.js');
assert.ok(TY && typeof TY.coverURL === 'function', 'core.js 应把工具函数挂到 window.TY 上');

test('媒体地址一律同源、且不带 token', () => {
  // 凭证走 ty_token cookie；URL 里再带一份 token 会进浏览器历史、Referer、
  // 代理日志，等于把会话凭证到处撒。
  const cases = [
    TY.coverURL('ab/cd e.jpg'),
    TY.imgSrc('https://p1.music.126.net/x.jpg?param=200y200'),
    TY.streamURL('netease:123'),
    TY.trackCoverSrc({ coverKey: 'k1' }),
    TY.trackCoverSrc({ onlineCover: 'https://p2.music.126.net/y.jpg' }),
  ];
  for (const u of cases) {
    assert.ok(!/[?&]token=/.test(u), `媒体地址不许带 token: ${u}`);
    assert.ok(!/^https?:/.test(u), `媒体地址应走同源路径: ${u}`);
  }
});

test('封面 / 图片代理 / 流地址的编码与空值', () => {
  assert.equal(TY.coverURL(''), '');
  assert.equal(TY.coverURL('a b'), '/api/cover/a%20b');
  assert.equal(TY.imgSrc(''), '');
  assert.equal(
    TY.imgSrc('https://p1/x.jpg?param=1&b=2'),
    '/api/proxy/image?url=https%3A%2F%2Fp1%2Fx.jpg%3Fparam%3D1%26b%3D2'
  );
  assert.equal(TY.streamURL('a/b'), '/api/stream/a%2Fb');
  // 在线地址（已经能直接播的）不再套一层流接口
  assert.equal(TY.mediaURL('https://cdn/x.mp3'), 'https://cdn/x.mp3');
  assert.equal(TY.mediaURL(undefined), '');
});

test('trackCoverSrc 的优先级：本地封面 > 源站封面 > 空', () => {
  assert.equal(TY.trackCoverSrc(null), '');
  assert.equal(TY.trackCoverSrc({}), '');
  assert.equal(TY.trackCoverSrc({ coverKey: 'k', onlineCover: 'https://o/x.jpg' }), '/api/cover/k');
  assert.equal(
    TY.trackCoverSrc({ onlineCover: 'https://o/x.jpg' }),
    '/api/proxy/image?url=https%3A%2F%2Fo%2Fx.jpg'
  );
});

test('esc / fmtDur 这类格式化不出错', () => {
  assert.equal(TY.esc('<a href="x">&'), '&lt;a href=&quot;x&quot;&gt;&amp;');
  assert.equal(TY.fmtDur(0), '0:00');
  assert.equal(TY.fmtDur(65), '1:05');
  assert.equal(TY.fmtDur(3725), '1:02:05');
});
