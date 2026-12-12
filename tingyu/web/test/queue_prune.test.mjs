// 前端单测：队列清理（pruneQueue）的状态机。
//
// 这段逻辑的真实事故面：扫描结束、启动恢复队列、或用户删了正在放的歌之后，
// 队列里会残留已不存在的曲目——播放到它们就一路 404，播放条还赖着不走。
// 而「当前曲目被删」时如果只是简单 filter，qi 会指到错的那一首（甚至越界），
// 表现是「删了一首歌，播放器跳到另一首」。
import test from 'node:test';
import assert from 'node:assert/strict';
import { makeSandbox, loadInto } from './harness.mjs';

function setup({ queue, qi, alive, apiThrows = false }) {
  const sandbox = makeSandbox();
  const TY = loadInto(sandbox, 'core.js');

  const calls = { resetPlayerBar: 0, saveQueue: 0, renderQueue: 0 };
  // queue.js 在加载时就从 window.TY 上解构这些依赖，所以必须先装好再 load。
  TY.S = { queue, qi };
  TY.api = async (p) => {
    if (apiThrows) throw new Error('offline');
    assert.match(p, /^\/api\/tracks\?limit=\d+$/);
    return { items: alive.map((id) => ({ id })) };
  };
  TY.playCurrent = () => {};
  TY.resetPlayerBar = () => { calls.resetPlayerBar++; };
  TY.saveQueue = () => { calls.saveQueue++; };
  TY.renderQueue = () => { calls.renderQueue++; };
  TY.trapFocus = () => {};

  const Q = loadInto(sandbox, 'queue.js');
  return { TY, Q, calls };
}

const t = (id) => ({ id, title: id, artist: 'a', duration: 10 });

test('当前曲目还在：qi 跟着新位置走，不跳歌', async () => {
  // 正在放 b（qi=1），a 被删了：队列变 [b,c]，qi 必须重算成 0
  const { TY, Q, calls } = setup({ queue: [t('a'), t('b'), t('c')], qi: 1, alive: ['b', 'c'] });
  assert.equal(await Q.pruneQueue(), true);
  assert.deepEqual(TY.S.queue.map((x) => x.id), ['b', 'c']);
  assert.equal(TY.S.qi, 0, 'qi 应重算到当前曲目的新位置');
  assert.equal(TY.S.queue[TY.S.qi].id, 'b', '不能因为删了前面的歌就跳到别的曲目');
  assert.equal(calls.resetPlayerBar, 0, '当前曲目还活着就不该复位播放条');
  assert.equal(calls.saveQueue, 1);
});

test('当前曲目被删：复位播放条，qi 归 -1', async () => {
  const { TY, Q, calls } = setup({
    queue: [t('a'), t('b')],
    qi: 1,
    alive: ['a'],
  });
  assert.equal(await Q.pruneQueue(), true);
  assert.deepEqual(TY.S.queue.map((x) => x.id), ['a']);
  assert.equal(TY.S.qi, -1, '当前曲目没了必须归 -1，否则会顺播下一首');
  assert.equal(calls.resetPlayerBar, 1);
});

test('接口失败/离线：队列原样保留，不误删', async () => {
  const { TY, Q } = setup({ queue: [t('a'), t('b')], qi: 0, alive: [], apiThrows: true });
  assert.equal(await Q.pruneQueue(), false);
  assert.deepEqual(TY.S.queue.map((x) => x.id), ['a', 'b']);
  assert.equal(TY.S.qi, 0);
});

test('队列全都在：不发多余写操作', async () => {
  const { TY, Q, calls } = setup({ queue: [t('a'), t('b')], qi: 0, alive: ['a', 'b'] });
  assert.equal(await Q.pruneQueue(), true);
  assert.equal(TY.S.queue.length, 2);
  assert.equal(calls.saveQueue, 0, '没有任何变化就不该重写队列存储');
  assert.equal(calls.renderQueue, 0);
});

test('空队列直接返回，不打接口', async () => {
  const { TY, Q } = setup({ queue: [], qi: -1, alive: [] });
  let hit = 0;
  TY.api = async () => { hit++; return { items: [] }; };
  assert.equal(await Q.pruneQueue(), true);
  assert.equal(hit, 0);
});
