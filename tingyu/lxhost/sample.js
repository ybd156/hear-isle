/*!
 * @name 听屿测试源
 * @description lxhost 宿主自测用的假源，不依赖网络，只验证协议往返
 * @version 1.0.0
 * @author lxhost-poc
 * @homepage https://example.com/tingyu
 */

const sources = {
  tx: {
    name: '测试源',
    actions: ['musicUrl', 'lyric'],
    qualitys: ['128k', '320k'],
  },
};

const LRC = [
  '[00:00.000]测试源 - 测试歌曲',
  '[00:01.000]这是一段用于验证宿主协议的歌词',
  '[00:04.500]第二行歌词',
  '[00:08.000]结束',
].join('\n');

// 逐字歌词示例（lxlyric）
const LXLYRIC = ['[00:01.000]<0,300>这<300,300>是<600,300>一<900,300>段<1200,400>歌<1600,400>词'].join('\n');

lx.on(lx.EVENT_NAMES.request, ({ source, action, info }) => {
  console.log('收到请求', source, action, JSON.stringify(info));

  if (source !== 'tx') throw new Error(`本测试源只支持 source=tx，收到 ${source}`);

  if (action === 'musicUrl') {
    // 不回显 info.type，方便断言固定输出
    return 'https://example.com/test.mp3';
  }

  if (action === 'lyric') {
    return {
      lyric: LRC,
      tlyric: '[00:00.000]Test Source - Test Song',
      lxlyric: LXLYRIC,
    };
  }

  throw new Error(`本测试源不支持 action=${action}`);
});

lx.send(lx.EVENT_NAMES.inited, {
  openDevTools: false,
  sources,
});
