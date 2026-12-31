import test from 'node:test';
import assert from 'node:assert/strict';
import { Voice } from '../src/voice.js';

/** Rooms joined to each other: what one signals the other hears at once. */
class PairedRoom extends EventTarget {
  peers = new Map();
  said = [];
  constructor(id) { super(); this.id = id; }
  signal(to, kind, payload = '') {
    this.said.push([to, kind, payload]);
    this.other?.emit('signal', { from: this.id, kind, payload });
  }
  emit(type, detail) { this.dispatchEvent(new CustomEvent(type, { detail })); }
}

class FakeLinks extends EventTarget {
  open = true;
  mic = null;
  hears = [];
  setMic(mic, hears) { [this.mic, this.hears] = [mic, [...hears ?? []]]; }
  up() { return this.open; }
}

function one(id, others) {
  const [room, links] = [new PairedRoom(id), new FakeLinks()];
  others.forEach(peer => room.peers.set(peer, { id: peer }));
  return { room, links, voice: new Voice(room, links) };
}

function pair() {
  const [a, b] = [one(1, [2]), one(2, [1])];
  [a.room.other, b.room.other] = [b.room, a.room];
  return [a, b];
}

test('the microphone goes to those in voice only', () => {
  const [a, b] = pair();
  a.voice.join('mic a');
  assert.deepEqual(a.links.hears, [], 'the other is not in voice');
  assert.deepEqual([...b.voice.members.keys()], [1]);
  b.voice.join('mic b');
  assert.deepEqual([a.links.mic, a.links.hears, b.links.mic, b.links.hears], ['mic a', [2], 'mic b', [1]]);
  b.voice.leave();
  assert.deepEqual([a.links.hears, a.voice.heard, [...a.voice.members]], [[], [], []]);
  assert.equal(b.links.mic, null);
});

test('who is not let in hears nothing and is not heard', () => {
  const [a, b] = pair();
  let known = false;
  const voice = new Voice(a.room, a.links, () => known);
  voice.join('mic');
  b.voice.join('mic b');
  assert.deepEqual([voice.members.has(2), a.links.hears, voice.heard], [true, [], []]);
  known = true;
  voice.relet();
  assert.deepEqual([a.links.hears, voice.heard], [[2], [2]]);
  known = false;
  voice.relet();
  assert.deepEqual([a.links.mic, a.links.hears], ['mic', []]);
  voice.leave();
  voice.relet();
  assert.equal(a.links.mic, null);
});

test('the lower id says "via", once the link is up', () => {
  const [a, b] = pair();
  a.links.open = false;
  a.voice.join('mic a');
  b.voice.join('mic b');
  const via = side => side.room.said.filter(([, kind]) => kind === 'c/via').length;
  assert.deepEqual([via(a), via(b)], [0, 0]);
  a.links.open = true;
  a.links.dispatchEvent(new CustomEvent('open', { detail: { peer: 2 } }));
  b.links.dispatchEvent(new CustomEvent('open', { detail: { peer: 1 } }));
  assert.deepEqual([via(a), via(b)], [1, 0]);
});

test('who is not in voice answers "hi" with "bye"', () => {
  const { room, voice } = one(1, [2]);
  room.emit('signal', { from: 2, kind: 'c/hi', payload: 'join' });
  assert.deepEqual(room.said, [[2, 'c/bye', '']]);
  assert.equal(voice.on, false);
});

test('who comes into the room is told of voice once', () => {
  const { room, voice } = one(1, []);
  voice.join('mic');
  for (const streaming of [false, true]) room.emit('peer', { id: 3, streaming });
  assert.deepEqual(room.said, [[3, 'c/hi', ''], [3, 'c/state', '0 0'], [3, 'e/voice', '0 0']]);
});

test('microphone and sound off are told and shown', () => {
  const [a, b] = pair();
  a.voice.join('mic a');
  b.voice.join('mic b');
  a.voice.setState(false, true);
  assert.deepEqual(b.voice.members.get(1), { mic: false, sound: true });
  // Before the 0.4 app there was no word of the sound.
  b.room.emit('signal', { from: 1, kind: 'c/state', payload: '1' });
  assert.deepEqual(b.voice.members.get(1), { mic: false, sound: true });
  a.room.emit('left', 2);
  assert.deepEqual([[...a.voice.members], a.links.hears], [[], []]);
});

test('who is not in voice sees what is off there too', () => {
  const [a, b] = pair();
  a.voice.setState(false, true);
  a.voice.join('mic a');
  assert.deepEqual(b.voice.members.get(1), { mic: false, sound: true }, 'off before they joined');
  a.voice.setState(false, false);
  assert.deepEqual([b.voice.on, b.voice.members.get(1)], [false, { mic: false, sound: false }]);
  a.voice.setState(true, true);
  assert.deepEqual(b.voice.members.get(1), { mic: true, sound: true });
  a.voice.leave();
  a.voice.setState(false, true);
  assert.equal(b.voice.members.size, 0, 'nothing is told out of voice');
});

test('left voice while the server was away: said again when it is back', () => {
  const { room, voice } = one(1, [2]);
  room.emit('welcome', {});
  assert.deepEqual(room.said, [], 'never in voice');
  voice.join('mic');
  voice.leave();
  room.said.length = 0;
  room.emit('welcome', {});
  assert.deepEqual(room.said, [[2, 'c/bye', '']]);
  voice.join('mic');
  voice.setState(false, true);
  room.said.length = 0;
  room.emit('welcome', {});
  assert.deepEqual(room.said, [[2, 'c/hi', ''], [2, 'c/state', '1 0'], [2, 'e/voice', '0 0']]);
});

test('who is back after the server went down hears whether we are in voice', () => {
  const { room, voice } = one(1, [2]);
  room.emit('back', 2);
  assert.deepEqual(room.said, [], 'never was');
  voice.join('mic');
  room.said.length = 0;
  room.emit('peer', { id: 2 });
  assert.deepEqual(room.said, [], 'told before');
  room.emit('back', 2);
  assert.ok(room.said.some(([to, kind]) => to === 2 && kind === 'c/hi'));
  voice.leave();
  room.said.length = 0;
  room.emit('back', 2);
  assert.deepEqual(room.said, [[2, 'c/bye', '']]);
});
