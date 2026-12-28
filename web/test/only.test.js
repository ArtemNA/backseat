import test from 'node:test';
import assert from 'node:assert/strict';
import { rooms } from '../src/only.js';

/** `navigator.locks` of one browser, as far as one name goes. */
function browser() {
  let now = null;
  const queue = [];
  const next = () => { if (!now && queue.length) queue.shift()(); };
  return {
    close() { now = null; next(); },
    request: (name, { steal = false, signal }, act) => new Promise((resolve, reject) => {
      const start = () => { now = { reject }; act({ name }).then(resolve, reject); };
      if (steal) { now?.reject(new DOMException('stolen', 'AbortError')); return start(); }
      signal.addEventListener('abort', () => { const at = queue.indexOf(start); if (at >= 0) { queue.splice(at, 1); reject(signal.reason); } });
      queue.push(start);
      next();
    }),
  };
}
const page = locks => { const said = { lost: 0 }, take = rooms({ locks, wait: 20, settle: 1 }); return { said, take: options => take(() => said.lost++, options) }; };

test('one page has the rooms, until it is closed or another takes them', async () => {
  const locks = browser(), [a, b, c] = [page(locks), page(locks), page(locks)];
  assert.equal(await a.take(), true);
  assert.equal(await a.take(), true, 'asked for again');
  assert.equal(await b.take(), false);
  assert.equal(await b.take({ steal: true }), true);
  assert.deepEqual([a.said.lost, b.said.lost], [1, 0]);
  setTimeout(() => locks.close(), 5);
  assert.equal(await c.take(), true, 'the one before was only being loaded again');
  assert.equal(b.said.lost, 0);
});

test('a browser with no locks, or that refuses them, has the rooms in every page', async () => {
  assert.equal(await rooms({ locks: undefined })(() => {}), true);
  assert.equal(await rooms({ locks: { request: async () => { throw new DOMException('no', 'SecurityError'); } }, wait: 20 })(() => {}), true);
});
