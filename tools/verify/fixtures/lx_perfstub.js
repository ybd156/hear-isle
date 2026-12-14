/*!
 * @name 性能探针假源
 * @description 返回本地 stub 直链，用于 /api/lx/play 全链路计时；__STUB_BASE__ 由探针替换
 * @version 1.0.0
 * @author perf
 * @homepage https://example.com/tingyu
 */
const sources = {
  tx: { name: 'perf-stub', actions: ['musicUrl', 'lyric', 'search'], qualitys: ['128k', '320k'] },
};

lx.on(lx.EVENT_NAMES.request, ({ source, action, info }) => {
  if (source !== 'tx') throw new Error('only source=tx');
  const id = String((info && (info.id || info.songmid)) || '');

  if (action === 'musicUrl') {
    // dead 前缀 → 打不可达地址，用来量「直链探测超时」这一档
    if (id.indexOf('dead') === 0) return 'http://10.255.255.1/x.mp3';
    return '__STUB_BASE__/x.mp3';
  }
  if (action === 'lyric') {
    return { lyric: '[00:00.000]perf stub' };
  }
  if (action === 'search') {
    return { list: [{ id: '1', name: 'perf hit', singer: 'stub', album: 'stub', duration: 100 }] };
  }
  throw new Error('unsupported action=' + action);
});

lx.send(lx.EVENT_NAMES.inited, { openDevTools: false, sources });
