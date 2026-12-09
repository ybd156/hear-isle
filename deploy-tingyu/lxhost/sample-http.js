/*!
 * @name 听屿 HTTP 测试源
 * @description 用 lx.request 真打公网，验证回调、超时与错误路径
 * @version 1.0.0
 * @author lxhost-poc
 * @homepage https://example.com/tingyu
 */

const sources = {
  kw: {
    name: 'HTTP 测试源',
    actions: ['musicUrl', 'lyric'],
    qualitys: ['128k'],
  },
};

// 依次尝试，第一个成功即返回
const TARGETS = [
  { name: 'httpbin', url: 'https://httpbin.org/get?from=lxhost', timeout: 8000 },
  { name: '163', url: 'https://music.163.com/api/search/get?s=test&type=1&limit=1', timeout: 8000 },
];

function httpGet(target) {
  return new Promise((resolve, reject) => {
    const started = Date.now();
    lx.request(
      target.url,
      {
        method: 'GET',
        timeout: target.timeout,
        headers: { 'user-agent': 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) lxhost-poc' },
      },
      (err, resp) => {
        if (err) return reject(err);
        resolve({ ...resp, elapsed: Date.now() - started });
      },
    );
  });
}

lx.on(lx.EVENT_NAMES.request, async ({ source, action }) => {
  if (source !== 'kw') throw new Error(`本测试源只支持 source=kw，收到 ${source}`);

  const attempts = [];
  let hit = null;
  for (const t of TARGETS) {
    try {
      const resp = await httpGet(t);
      attempts.push({ target: t.name, url: t.url, ok: true, status: resp.statusCode, bytes: resp.body.length, elapsed: resp.elapsed });
      hit = { target: t.name, resp };
      break;
    } catch (e) {
      attempts.push({ target: t.name, url: t.url, ok: false, error: e && e.message });
    }
  }

  if (!hit) {
    const detail = attempts.map((a) => `${a.target}: ${a.error}`).join(' | ');
    throw new Error(`所有目标均失败，lx.request 回调与超时链路本身可用 —— ${detail}`);
  }

  const snippet = String(hit.resp.body || '').replace(/\s+/g, ' ').slice(0, 120);
  const head = `[00:00.000]lx.request ok: ${hit.target} HTTP ${hit.resp.statusCode} ${hit.resp.body.length}B`;
  const debug = { target: hit.target, url: hit.target === 'httpbin' ? TARGETS[0].url : TARGETS[1].url, attempts, snippet };

  if (action === 'musicUrl') {
    return 'https://example.com/test.mp3';
  }

  return {
    lyric: [head, `[00:02.000]${snippet || '(空响应体)'}`, '[00:04.000]网络链路测试结束'].join('\n'),
    _debug: debug,
  };
});

lx.send(lx.EVENT_NAMES.inited, {
  openDevTools: false,
  sources,
});
