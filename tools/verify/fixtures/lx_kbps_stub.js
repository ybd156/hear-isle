/*!
 * @name kbps-stub
 * @description 合成 LX 脚本：声明 kw 源，musicUrl 返回本机 stub 直链，用来把 /api/lx/play 走到门槛判据。__STUB_BASE__ 由探针替换成本机 stub 地址，不联任何真实第三方。脚本名/说明**故意不含**判据关键词，避免断言被自己的名字满足。
 * @version 1.0.0
 * @author verify
 * @homepage https://example.com/tingyu
 */
const sources = {
  kw: { name: 'kbps-stub', actions: ['musicUrl', 'lyric'], qualitys: ['128k', '320k'] },
};

lx.on(lx.EVENT_NAMES.request, ({ source, action }) => {
  if (source !== 'kw') throw new Error('only source=kw');
  if (action === 'musicUrl') return '__STUB_BASE__/lx-low.mp3';
  if (action === 'lyric') return { lyric: '[00:00.000]kbps stub' };
  throw new Error('unsupported action=' + action);
});

lx.send(lx.EVENT_NAMES.inited, { openDevTools: false, sources });
