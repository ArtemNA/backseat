import test from 'node:test';
import assert from 'node:assert/strict';
import { Idle, Still, atHand, awaySince } from '../src/idle.js';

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

test('when the page is in front of a person', () => {
  const pc = { computer: true, hiddenAt: null, focused: true, touchedAt: 0, watching: false, now: 0 }, phone = { ...pc, computer: false, focused: false };
  assert.equal(atHand({ ...pc, now: 2 * MIN - 1 }), true);
  assert.equal(atHand({ ...pc, now: 2 * MIN }), false, 'a tab left open');
  assert.equal(atHand({ ...pc, now: 2 * MIN, watching: true }), false, 'as in the app');
  assert.equal(atHand({ ...pc, focused: false }), false, 'beside another window');
  assert.equal(atHand({ ...pc, hiddenAt: 0 }), false);
  // A phone lies in the hand with nothing touched, and its screen goes off by itself.
  assert.equal(atHand({ ...phone, now: 10 * MIN - 1 }), true, 'one reads');
  assert.equal(atHand({ ...phone, now: 10 * MIN }), false);
  assert.equal(atHand({ ...phone, now: 30 * MIN - 1, watching: true }), true);
  assert.equal(atHand({ ...phone, now: 30 * MIN, watching: true }), false);
  assert.equal(atHand({ ...phone, hiddenAt: 0 }), false, 'locked');
});

test('a stream over the server stops when nobody watches', () => {
  const small = { idle: 60 * MIN, hidden: MIN };
  const look = (still, more) => still.look({ small, touchedAt: 0, hiddenAt: null, now: 0, ...more });
  let still = new Still();
  const at = (min, more) => look(still, { now: min * MIN, ...more });
  assert.deepEqual([at(0), at(59.9), at(60), at(60.5), at(61), at(61.1, { small: null })], [null, null, 'ask', null, 'idle', null]);
  still = new Still();
  assert.deepEqual([at(0), at(60), at(60.5, { touchedAt: 60.4 * MIN }), at(120, { touchedAt: 60.4 * MIN }), at(120.4, { touchedAt: 60.4 * MIN })], [null, 'ask', 'here', null, 'ask']);
  // Off the server, or not watched any more: the question goes, and an hour is an hour again.
  assert.deepEqual([at(120.5, { small: null }), at(200, { small: null }), at(201), at(260.9), at(261)], ['here', null, null, null, 'ask']);
  // Out of sight for a minute; also when the page itself stood still meanwhile.
  still = new Still();
  assert.deepEqual([at(5), at(6, { hiddenAt: 5.5 * MIN }), at(6.5, { hiddenAt: 5.5 * MIN })], [null, null, 'hidden']);
  // The server's owner wants none of it.
  still = new Still();
  const free = { small: { idle: 0, hidden: 0 } };
  assert.deepEqual([at(0, free), at(9999, { ...free, hiddenAt: 0 })], [null, null]);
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
