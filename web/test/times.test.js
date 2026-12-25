import test from 'node:test';
import assert from 'node:assert/strict';
import { Times, minutes } from '../src/times.js';
import { Voice } from '../src/voice.js';

const MIN = 60_000;

/** A room on a clock of its own: `after(ms)` moves the clock. */
function setup(t, peers = []) {
  t.mock.timers.enable({ apis: ['Date'], now: 1_000 * MIN });
  const room = Object.assign(new EventTarget(), { id: 1, peers: new Map(peers.map(p => [p.id, p])), said: [], signal(...all) { this.said.push(all); } });
  const emit = (type, detail) => room.dispatchEvent(new CustomEvent(type, { detail }));
  const links = Object.assign(new EventTarget(), { setMic() {}, up: () => false });
  const times = new Times(room), voice = new Voice(room, links, () => true, times);
  const say = (from, kind, payload = '') => emit('signal', { from, kind, payload });
  return { room, emit, times, voice, say, after: ms => t.mock.timers.tick(ms), told: () => room.said.filter(([, kind]) => kind === 'e/voice').map(([to, , said]) => [to, said]), ages: () => [times.mine, times.voice(2), times.anyone].map(minutes) };
}

test('voice is timed for each and for the room', t => {
  const { voice, say, after, told, ages, emit, room } = setup(t, [{ id: 2 }]);
  say(2, 'c/hi', 'join');
  after(10 * MIN);
  voice.join('mic');
  after(5 * MIN);
  assert.deepEqual(ages(), [5, 15, 15]);
  assert.deepEqual(told(), [[2, '0 600']]);
  say(2, 'c/bye');
  assert.deepEqual(ages(), [5, null, 15], 'the first one left, voice goes on');
  room.peers.set(3, { id: 3 });
  emit('peer', { id: 3, streaming: false });
  assert.deepEqual(told().at(-1), [3, '300 900'], 'who comes later is told');
  voice.leave();
  assert.deepEqual(ages(), [null, null, null]);
  voice.join('mic');
  assert.deepEqual(ages(), [0, null, 0], 'left: from the start');
});

test('who was in voice before us says since when', t => {
  const { voice, say, after, ages, told } = setup(t, [{ id: 2 }]);
  // Joined at once on coming in, before the answer.
  voice.join('mic');
  after(300);
  say(2, 'c/hi');
  assert.deepEqual(ages(), [0, null, null], 'an older version tells nothing, and nothing is made up');
  assert.deepEqual(told().at(-1), [2, '0'], 'nor told on');
  say(2, 'e/voice', '1200 3600');
  assert.deepEqual(ages(), [0, 20, 60]);
  say(2, 'e/voice', '1200 60');
  assert.deepEqual(ages(), [0, 20, 60], 'the longest is right');
  for (const said of ['', '-5', 'x 7', '1e9']) say(2, 'e/voice', said);
  assert.deepEqual(ages(), [0, 20, 60]);
});

test('voice moved here from another device goes on', t => {
  const { voice, times, after, told, ages } = setup(t, [{ id: 2 }]);
  const began = Date.now();
  after(45 * MIN);
  voice.join('mic', began);
  assert.deepEqual([ages(), told()], [[45, null, 45], [[2, '2700 2700']]]);
  voice.join('another microphone');
  assert.equal(minutes(times.mine), 45);
});

test('a stream is timed from its start', t => {
  const { room, emit, times, say, after } = setup(t, [{ id: 2, streaming: true }, { id: 3, streaming: false }]);
  const age = id => minutes(times.live(id));
  emit('welcome', { resumed: false });
  assert.equal(age(2), null, 'it streamed before we came');
  say(2, 'e/live', '2880');
  say(3, 'e/live', '60');
  assert.deepEqual([age(2), age(3)], [48, null], 'who does not stream has no time');
  room.peers.set(3, { id: 3, streaming: true });
  emit('peer', room.peers.get(3));
  after(MIN);
  emit('peer', room.peers.get(3));
  emit('welcome', { resumed: true });
  assert.deepEqual([age(2), age(3)], [49, 1]);
  emit('peer', { id: 2, streaming: false });
  emit('left', 3);
  assert.deepEqual([age(2), age(3)], [null, null]);
});
