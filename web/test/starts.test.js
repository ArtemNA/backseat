import test from 'node:test';
import assert from 'node:assert/strict';
import { mayReload, startWait } from '../src/starts.js';

const store = () => { const kept = new Map(); return { getItem: k => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, v) }; };

test('a page that starts in circles waits longer each time', () => {
  const s = store();
  assert.deepEqual([0, 1, 2, 3, 4, 5].map(i => startWait(s, 1000 + i)), [0, 0, 0, 2000, 4000, 8000]);
  assert.equal(startWait(s, 70_000), 0, 'a minute later all is well');
});

test('by itself it reloads once a minute', () => {
  const s = store();
  assert.deepEqual([0, 10, 59_999, 60_000, 60_001].map(at => mayReload(s, at)), [true, false, false, true, false]);
});

test('with nothing to count in it goes on', () => {
  const none = { getItem() { throw new Error('no'); }, setItem() { throw new Error('no'); } };
  assert.deepEqual([startWait(none), startWait(undefined), mayReload(undefined)], [0, 0, true]);
});
