import test from 'node:test';
import assert from 'node:assert/strict';
import { Idle, awaySince } from '../src/idle.js';

const MIN = 60_000;

test('when a person is away', () => {
  const at = { hiddenAt: null, touchedAt: 0, speaking: false, watching: false, now: 0 };
  assert.equal(awaySince({ ...at, now: 10 * MIN - 1 }), null);
  assert.equal(awaySince({ ...at, now: 10 * MIN }), 0, 'since the last touch');
  assert.equal(awaySince({ ...at, now: 29 * MIN, watching: true }), null, 'one sits still through a stream');
  assert.equal(awaySince({ ...at, now: 30 * MIN, watching: true }), 0);
  assert.equal(awaySince({ ...at, now: 5, hiddenAt: 3 }), 3, 'at once behind a locked screen');
  assert.equal(awaySince({ ...at, now: 60 * MIN, hiddenAt: 3, speaking: true }), null);
});

function setup() {
  const room = Object.assign(new EventTarget(), { peers: new Map([[2, {}]]), said: [], signal(...all) { this.said.push(all); } });
  const say = (type, detail) => room.dispatchEvent(new CustomEvent(type, { detail }));
  return { room, idle: new Idle(room), say };
}

test('the others are told once, and who comes later too', () => {
  const { room, idle, say } = setup();
  say('peer', { id: 2 });
  assert.deepEqual(room.said, [], 'here: nothing to say');
  idle.set(Date.now() - 65_000);
  idle.set(Date.now() - 66_000);
  say('peer', { id: 3 });
  idle.set(null);
  assert.deepEqual(room.said, [[2, 'i/idle', '65'], [3, 'i/idle', '65'], [2, 'i/idle', '']]);
});

test('who is away is known until they are back or gone', () => {
  const { idle, say } = setup();
  let changes = 0;
  idle.addEventListener('change', () => changes++);
  const from = (id, payload) => say('signal', { from: id, kind: 'i/idle', payload });
  from(2, '120');
  assert.ok(Math.abs(Date.now() - idle.members.get(2) - 120_000) < 1000);
  from(2, '180');
  assert.equal(changes, 1);
  from(2, '');
  from(4, 'much');
  assert.equal(idle.members.size, 0);
  from(2, '1');
  say('left', 2);
  assert.equal(idle.members.size, 0);
  assert.equal(changes, 4);
});
