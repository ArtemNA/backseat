import test from 'node:test';
import assert from 'node:assert/strict';
import { Stream, clampTo, parseQuality } from '../src/stream.js';
import { Times } from '../src/times.js';

const MOST = { height: 1080, fps: 30, kbit: 8000 };

test('nobody gets more than the streamer chose, and the bitrate is one of those there are', () => {
  const ask = said => clampTo(parseQuality(said, MOST), MOST);
  assert.deepEqual(ask('1440p60 50000'), MOST);
  assert.deepEqual(ask('720p60 4000'), { height: 720, fps: 30, kbit: 4000 });
  assert.deepEqual(ask('720p30 7000'), { height: 720, fps: 30, kbit: 4000 }, 'the next one down');
  assert.deepEqual(ask('720p30 100'), { height: 720, fps: 30, kbit: 2000 }, 'the smallest at least');
  assert.deepEqual(ask('720p30'), { height: 720, fps: 30, kbit: 8000 });
  assert.deepEqual([ask(null), ask('best'), ask('719p30 4000')], [MOST, MOST, MOST], 'not said, or not a quality');
  assert.deepEqual(clampTo(parseQuality('720p30 2000', MOST), { ...MOST, kbit: 1000 }), { height: 720, fps: 30, kbit: 1000 });
});

/** A room with `ids` in it, all let in on open links; `relay`: id to its rules there. */
function setup(t, ids = [2, 3, 4, 5, 6]) {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  const room = Object.assign(new EventTarget(), { peers: new Map(ids.map(id => [id, { id }])), sent: [], said: [], send(m) { this.sent.push(m); }, signal(...all) { this.said.push(all); } });
  const relay = new Map(), down = new Set(), out = new Set(), voice = new Set(), gets = new Map(), given = [];
  const links = Object.assign(new EventTarget(), {
    outward: id => relay.has(id) ? { stream: relay.get(id) !== null, kbit: relay.get(id)?.kbit ?? Infinity } : null, up: id => !down.has(id), texts: [],
    send(id, what) { given.push(id); if (what) gets.set(id, what); else gets.delete(id); }, sendText(...all) { this.texts.push(all); },
  });
  const stream = new Stream(room, links, new Times(room), { lets: id => !out.has(id), hears: id => !voice.has(id) });
  const emit = (type, detail) => room.dispatchEvent(new CustomEvent(type, { detail })), link = (type, detail) => links.dispatchEvent(new CustomEvent(type, { detail }));
  const says = (from, kind, payload = '') => emit('signal', { from, kind, payload });
  const states = () => Object.fromEntries(stream.viewers.map(v => [v.id, v.state]));
  const told = id => room.said.filter(([to, kind]) => to === id && kind === 's/state').map(([, , said]) => said);
  return { t, room, links, relay, down, out, voice, gets, given, stream, emit, link, says, states, told, ask: (viewer, quality) => emit('subscribe', { viewer, quality }) };
}

test('each viewer gets what they asked for, and another when they ask again', t => {
  const { stream, room, gets, ask, says, emit } = setup(t);
  ask(2);
  assert.equal(gets.size, 0, 'no stream yet');
  stream.start({ video: 'camera', sound: 'mic' }, MOST);
  assert.deepEqual(room.sent, [{ type: 'set_streaming', streaming: true }]);
  ask(2, '720p30 2000');
  ask(3, null);
  assert.deepEqual(gets.get(2), { video: 'camera', sound: 'mic', height: 720, fps: 30, kbit: 2000, held: false });
  assert.deepEqual([gets.get(3).height, gets.get(3).kbit], [1080, 8000]);
  assert.ok(room.said.some(([to, kind, said]) => to === 2 && kind === 's/via' && said === '2'), '0.5.4 waits for it');
  says(2, 'v/quality', '1080p60 4000');
  assert.deepEqual([gets.get(2).height, gets.get(2).kbit, gets.get(3).kbit], [1080, 4000, 8000], 'only theirs changes');
  says(2, 'v/quality', '2160p120 50000');
  assert.deepEqual([gets.get(2).height, gets.get(2).kbit], [1080, 8000], 'the most there is');
  says(2, 'v/quality', '1080p60 4000');
  says(2, 'v/quality', 'nonsense');
  assert.equal(gets.get(2).kbit, 4000);
  stream.setQuality({ height: 720, fps: 30, kbit: 2000 });
  assert.deepEqual([gets.get(2).kbit, gets.get(3).kbit], [2000, 2000]);
  emit('unsubscribe', { viewer: 2 });
  assert.deepEqual([...gets.keys()], [3]);
  stream.stop();
  assert.deepEqual([gets.size, room.sent.at(-1).streaming], [0, false]);
});

test('three on direct links; the next one waits for a place and is told so', t => {
  const { stream, ask, gets, states, told, says, emit } = setup(t);
  stream.start({ video: 'camera' }, MOST);
  for (const id of [2, 3, 4, 5]) ask(id);
  assert.deepEqual(states(), { 2: 'live', 3: 'live', 4: 'live', 5: 'many' });
  assert.equal(gets.has(5), false);
  assert.deepEqual(told(5), ['many']);
  says(5, 'v/quality', '720p30 2000');
  assert.deepEqual([states()[5], told(5)], ['many', ['many', 'many']], 'who asks may have missed it');
  emit('left', 3);
  assert.deepEqual([gets.has(5), told(5)], [true, ['many', 'many', 'live']]);
});

test('who watches keeps their place when another one\u2019s link breaks', t => {
  const { stream, ask, states, gets, given, down, relay, link } = setup(t);
  stream.start({ video: 'camera' }, MOST);
  for (const id of [2, 3, 4, 5]) ask(id);
  down.add(2);
  link('closed', { peer: 2 });
  assert.deepEqual(states(), { 2: null, 3: 'live', 4: 'live', 5: 'live' });
  down.delete(2);
  link('open', { peer: 2 });
  assert.deepEqual(states(), { 2: 'many', 3: 'live', 4: 'live', 5: 'live' }, 'the one who came meanwhile stays');
  const sent = given.length;
  ask(3);
  assert.deepEqual(states(), { 2: 'many', 3: 'live', 4: 'live', 5: 'live' }, 'also one who asks again');
  assert.deepEqual([gets.has(3), given.slice(sent)], [true, [3, 3]], 'and gets it anew');
  relay.set(5, {});
  link('path', { peer: 5 });
  assert.deepEqual(states(), { 2: 'live', 3: 'live', 4: 'live', 5: 'live' });
  relay.set(2, {});
  link('path', { peer: 2 });
  assert.deepEqual(states(), { 2: 'many', 3: 'live', 4: 'live', 5: 'live' }, 'the relay has its viewer');
});

test('those who watch are told again once the server is back', t => {
  const { stream, ask, emit, room, told } = setup(t);
  stream.start({ video: 'camera' }, MOST);
  ask(2);
  stream.pause('card');
  assert.deepEqual(told(2), ['live', 'paused']);
  // The page was asleep: this word is lost.
  const signal = room.signal;
  room.signal = () => false;
  stream.pause(null);
  room.signal = signal;
  assert.deepEqual(told(2), ['live', 'paused']);
  emit('welcome', { resumed: true });
  assert.deepEqual(told(2), ['live', 'paused', 'live']);
});

test('over the relay one viewer, small, and nobody once it takes no streams', t => {
  const { stream, relay, ask, gets, states, link, told, emit } = setup(t);
  for (const id of [2, 3]) relay.set(id, { kbit: 4000 });
  stream.start({ video: 'camera' }, MOST);
  for (const id of [2, 3, 4, 5, 6]) ask(id, '1080p60 8000');
  assert.deepEqual(states(), { 2: 'live', 3: 'many', 4: 'live', 5: 'live', 6: 'live' });
  assert.deepEqual([gets.get(2).height, gets.get(2).fps, gets.get(2).kbit, gets.get(4).kbit], [720, 30, 4000, 8000]);
  relay.set(2, { kbit: 2000 });
  link('path', { peer: 2 });
  assert.equal(gets.get(2).kbit, 2000, 'the server allows less now');
  // 70% of the month's traffic: the server's rules take no more streams (crates/server/src/turn.rs).
  for (const id of [2, 3]) relay.set(id, null);
  link('path', { peer: 2 });
  assert.deepEqual([gets.has(2), states()[2], told(2).at(-1), gets.has(4)], [false, 'relay', 'relay', true]);
  relay.delete(2);
  link('path', { peer: 2 });
  assert.equal(states()[2], 'many', 'a direct way was found, but three watch already');
  emit('left', 6);
  assert.deepEqual(states(), { 2: 'live', 3: 'relay', 4: 'live', 5: 'live' });
});

test('who moves off the relay keeps the picture while three watch directly', t => {
  const { stream, relay, ask, gets, states, link, told, emit } = setup(t);
  relay.set(2, { kbit: 2000 });
  stream.start({ video: 'camera' }, MOST);
  for (const id of [2, 3, 4, 5, 6]) ask(id);
  assert.deepEqual(states(), { 2: 'live', 3: 'live', 4: 'live', 5: 'live', 6: 'many' });
  relay.delete(2);
  link('path', { peer: 2 });
  assert.deepEqual([states()[2], told(2), gets.get(2).height, gets.get(2).kbit], ['live', ['live'], 720, 4000], 'as small as over the relay: it is one more to encode for');
  // The place it keeps is the relay's one.
  relay.set(6, {});
  link('path', { peer: 6 });
  assert.deepEqual([states()[2], states()[6]], ['live', 'many']);
  // A direct place is theirs before those who wait, and the relay's is free again.
  emit('left', 3);
  assert.deepEqual([states(), gets.get(2).kbit], [{ 2: 'live', 4: 'live', 5: 'live', 6: 'live' }, 8000]);
});

test('nothing goes to who is not proven, nor over a link that is not open', t => {
  const { stream, out, down, ask, gets, link, states } = setup(t);
  out.add(2);
  down.add(3);
  stream.start({ video: 'camera' }, MOST);
  ask(2);
  ask(3);
  assert.deepEqual([gets.size, states()], [0, { 2: null, 3: null }]);
  down.delete(3);
  link('open', { peer: 3 });
  assert.deepEqual([...gets.keys()], [3]);
  out.delete(2);
  stream.relet();
  assert.deepEqual([...gets.keys()], [3, 2]);
  // The link broke and is made anew: the stream goes on over the new one.
  down.add(3);
  link('closed', { peer: 3 });
  assert.equal(gets.has(3), false);
  down.delete(3);
  link('open', { peer: 3 });
  assert.equal(gets.get(3).video, 'camera');
});

test('a pause is a picture that says so, with no sound; one viewer\u2019s trouble is their own', t => {
  const { stream, ask, gets, told, says, given } = setup(t);
  stream.start({ video: 'camera' }, MOST);
  stream.setSound('mic');
  ask(2);
  ask(3);
  stream.pause('card');
  assert.deepEqual([gets.get(2).video, gets.get(2).sound, told(2)], ['card', null, ['live', 'paused']]);
  ask(4);
  assert.deepEqual(told(4), ['paused'], 'who comes meanwhile too');
  stream.setVideo('other camera');
  assert.equal(gets.get(2).video, 'card');
  stream.pause(null);
  assert.deepEqual([gets.get(2).video, gets.get(2).sound, told(2).at(-1)], ['other camera', 'mic', 'live']);
  given.length = 0;
  says(2, 'v/catchup', '800');
  assert.deepEqual([gets.get(2).held, gets.get(3).held, given], [true, false, [2]]);
  t.mock.timers.tick(800);
  assert.equal(gets.get(2).held, false);
  says(2, 'v/catchup', '9999999');
  t.mock.timers.tick(5000);
  assert.equal(gets.get(2).held, false, 'never for long');
});

test('who hears the microphone in voice does not get it in the stream', t => {
  const { stream, voice, ask, gets } = setup(t);
  stream.start({ video: 'camera', sound: 'mic' }, MOST);
  ask(2);
  ask(3);
  voice.add(2);
  stream.relet();
  assert.deepEqual([gets.get(2).sound, gets.get(3).sound], [null, 'mic']);
});

test('the viewers\u2019 clocks, how long it goes on, and the server after a break', t => {
  const { stream, room, links, ask, says, link, emit } = setup(t, [2]);
  stream.start({ video: 'camera' }, MOST);
  const live = id => room.said.filter(([to, kind]) => to === id && kind === 'e/live').map(([, , said]) => said);
  assert.deepEqual(live(2), ['0']);
  says(2, 'v/ping', '77');
  link('text', { peer: 2, text: 'clk? 78' });
  assert.deepEqual([room.said.some(([, kind]) => kind === 's/pong'), links.texts], [false, []], 'not a viewer');
  ask(2);
  says(2, 'v/ping', '77');
  link('text', { peer: 2, text: 'clk? 78' });
  assert.match(room.said.findLast(([, kind]) => kind === 's/pong')[2], /^77 \d+$/);
  assert.match(links.texts[0][1], /^clk! 78 \d+$/);
  t.mock.timers.tick(90_000);
  room.peers.set(9, { id: 9 });
  emit('peer', { id: 9, streaming: false });
  emit('peer', { id: 9, streaming: false });
  assert.deepEqual(live(9), ['90'], 'once to who comes');
  room.sent.length = 0;
  const order = [], { send, signal } = room;
  Object.assign(room, { send(m) { order.push(m.type); send.call(room, m); }, signal(...all) { if (all[1] === 'e/live') order.push(all[1]); signal.apply(room, all); } });
  emit('welcome', { resumed: false });
  assert.deepEqual(room.sent, [{ type: 'set_streaming', streaming: true }]);
  assert.equal(order.at(-1), 'e/live', 'for how long, once they know that it streams');
  stream.stop();
  emit('welcome', { resumed: true });
  assert.equal(room.sent.length, 2, 'nothing once it is over');
});

test('a screen has its own sound, for those too who hear the microphone in voice', t => {
  const { stream, ask, gets, voice } = setup(t);
  voice.add(2);
  stream.start({ video: 'screen' }, MOST);
  stream.setSound('game', true);
  ask(2);
  assert.equal(gets.get(2).sound, 'game');
  stream.setSound('mic');
  assert.equal(gets.get(2).sound, null);
});

test('a window of another size is sent anew to those who get it', t => {
  const { stream, ask, given } = setup(t);
  stream.start({ video: 'window' }, MOST);
  for (const id of [2, 3, 4, 5]) ask(id);
  given.length = 0;
  stream.resized();
  assert.deepEqual(given, [2, 3, 4], 'not to the one who waits');
});

test('a stream stopped while the server was away is stopped there too, once', t => {
  const { stream, room, emit } = setup(t, [2]);
  stream.start({ video: 'camera' }, MOST);
  const { send } = room;
  room.send = () => false;
  stream.stop();
  room.send = send;
  room.sent.length = 0;
  emit('welcome', { resumed: true });
  emit('welcome', { resumed: true });
  assert.deepEqual(room.sent, [{ type: 'set_streaming', streaming: false }]);
});

test('a viewer who is back after the server went down hears how it goes', t => {
  const { stream, ask, told, emit } = setup(t, [2]);
  stream.start({ video: 'camera' }, MOST);
  ask(2);
  assert.deepEqual(told(2), ['live']);
  emit('back', 2);
  assert.deepEqual(told(2), ['live', 'live']);
});
