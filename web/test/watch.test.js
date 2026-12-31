import test from 'node:test';
import assert from 'node:assert/strict';
import { Flow, Watch, notShown, picture } from '../src/watch.js';

test('a format that comes and does not show is done without, never the last one', () => {
  assert.deepEqual(notShown('H265', ['H264', 'H265', 'AV1']), ['H265']);
  assert.deepEqual(notShown(undefined, ['H264', 'H265', 'AV1']), ['H265', 'AV1'], 'not said which: H.264 stays');
  assert.deepEqual(notShown('H264', ['H264']), []);
  assert.deepEqual(notShown(undefined, ['H265', 'AV1']), [], 'nothing would be left');
});

test('reads the picture out of the statistics', () => {
  assert.deepEqual(picture([{ type: 'inbound-rtp', kind: 'audio', packetsReceived: 9 }, { type: 'inbound-rtp', kind: 'video', packetsReceived: 5, framesDecoded: 4, frameHeight: 720, codecId: 'c' }, { id: 'c', mimeType: 'video/H264' }]), { packets: 5, frames: 4, height: 720, codec: 'H264' });
  assert.equal(picture([{ type: 'inbound-rtp', kind: 'video', frameWidth: 720, frameHeight: 1280 }]).height, 720, 'a phone held upright');
  assert.deepEqual(picture([]), { packets: 0, frames: 0, height: 0, codec: undefined });
});

test('what comes of a stream: the link\u2019s bytes a second, the losses, the way', () => {
  const flow = new Flow();
  const look = (second, { bytes, frames, came, lost = 0, id = 'p', way = 'relay' }) => flow.look([
    { type: 'transport', selectedCandidatePairId: id }, { id: 'old', type: 'candidate-pair', nominated: true, state: 'succeeded', bytesReceived: 9e9 },
    { id, type: 'candidate-pair', bytesReceived: bytes, localCandidateId: 'l', remoteCandidateId: 'r' }, { id: 'l', candidateType: way }, { id: 'r', candidateType: 'host' },
    { type: 'inbound-rtp', kind: 'video', codecId: 'c', frameWidth: 1280, frameHeight: 720, framesDecoded: frames, packetsReceived: came, packetsLost: lost, bytesReceived: 1 }, { id: 'c', mimeType: 'video/H264' },
  ], second * 1000);
  assert.equal(look(0, { bytes: 1000, frames: 10, came: 100 }), null);
  assert.deepEqual(look(2, { bytes: 1_001_000, frames: 130, came: 1090, lost: 10 }), { width: 1280, height: 720, fps: 60, kbit: 4000, codec: 'H264', lost: 1, relayed: true });
  for (let s = 3; s < 9; s++) look(s, { bytes: 1_001_000, frames: 130, came: 1090, lost: 10 });
  assert.equal(look(9, { bytes: 1_001_000, frames: 130, came: 1090, lost: 10 }).kbit, 0, 'only the last seconds count');
  assert.equal(look(10, { bytes: 500, frames: 131, came: 1100, id: 'q', way: 'host' }), null, 'another way: from nothing');
  assert.deepEqual([look(11, { bytes: 125_500, frames: 161, came: 1200, id: 'q', way: 'host' })].map(n => [n.kbit, n.relayed]), [[1000, false]]);
  assert.equal(flow.look([], 12_000), null);
});

/** `stats`: what the link says; what it had brought when the stream was asked for is `before`. */
function setup(t, stats = [], before = []) {
  t.mock.timers.enable({ apis: ['setInterval', 'Date'] });
  const [room, links] = [new EventTarget(), new EventTarget()];
  const sent = [], refused = [];
  room.peers = new Map([[7, { id: 7, streaming: true }]]);
  room.send = m => sent.push(m);
  room.signal = (to, kind, payload) => sent.push([to, kind, payload]);
  Object.assign(links, { quality: '720p30 2000', up: () => true, stats: async () => new Map((asked ? stats : before).map((s, i) => [i, s])), formats: () => ['H264', 'H265'], refuse: (peer, names) => refused.push([peer, names]) });
  let asked = false;
  const watch = new Watch(room, links, 7, () => links.quality);
  asked = true;
  t.after(() => watch.stop());
  const tick = async () => { t.mock.timers.tick(2000); await new Promise(setImmediate); };
  return { room, links, sent, refused, watch, tick };
}
const ask = [{ type: 'unsubscribe', streamer: 7 }, { type: 'subscribe', streamer: 7, quality: '720p30 2000' }];

test('asks again on a new link, in the quality chosen last', t => {
  const { links, sent, watch } = setup(t);
  assert.deepEqual(sent.splice(0), ask);
  watch.fit();
  assert.deepEqual(sent, [], 'asked for already');
  links.quality = '1080p60 8000';
  watch.fit();
  assert.deepEqual(sent.splice(0), [[7, 'v/quality', '1080p60 8000']]);
  links.dispatchEvent(new CustomEvent('open', { detail: { peer: 8 } }));
  assert.deepEqual(sent, [], 'another member');
  links.dispatchEvent(new CustomEvent('open', { detail: { peer: 7 } }));
  assert.equal(sent.at(-1).quality, '1080p60 8000');
  sent.length = 0;
  links.dispatchEvent(new CustomEvent('open', { detail: { peer: 7, moved: true } }));
  assert.deepEqual(sent, [], 'the stream moves by itself');
  links.quality = null;
  watch.fit();
  assert.equal('quality' in sent.at(-1), false, 'the streamer\u2019s own');
});

test('moved to the relay or off it: the quality that is right there', t => {
  const { links, sent } = setup(t);
  const path = peer => links.dispatchEvent(new CustomEvent('path', { detail: { peer } }));
  sent.length = 0;
  path(7);
  assert.deepEqual(sent, [], 'the same');
  links.quality = '720p60 4000';
  path(8);
  assert.deepEqual(sent, [], 'another member');
  links.up = () => false;
  path(7);
  assert.deepEqual(sent, [], 'its link is being made: `open` asks');
  links.up = () => true;
  path(7);
  assert.deepEqual(sent, [[7, 'v/quality', '720p60 4000']]);
});

test('ends when the streamer stops, and not when they only changed', t => {
  const { room, sent, watch } = setup(t);
  let ended = 0;
  watch.addEventListener('end', () => ended++);
  room.dispatchEvent(new Event('peer'));
  assert.equal(ended, 0);
  room.peers.set(7, { id: 7, streaming: false });
  room.dispatchEvent(new Event('peer'));
  room.dispatchEvent(new Event('peer'));
  assert.equal(ended, 1);
  assert.deepEqual(sent.at(-1), ask[0]);
});

test('packets with no picture three times in a row: made anew without the format', async t => {
  const { refused, tick } = setup(t, [{ type: 'inbound-rtp', kind: 'video', packetsReceived: 400, framesDecoded: 0 }]);
  await tick();
  await tick();
  assert.deepEqual(refused, []);
  await tick();
  assert.deepEqual(refused, [[7, ['H265']]]);
});

test('what was watched before on the same link is not the picture of now', async t => {
  const came = (packetsReceived, framesDecoded) => [{ type: 'inbound-rtp', kind: 'video', packetsReceived, framesDecoded, codecId: 'c' }, { id: 'c', mimeType: 'video/H264' }];
  const stats = came(900, 300), { sent, refused, tick } = setup(t, stats, came(900, 300));
  sent.length = 0;
  for (let i = 0; i < 2; i++) await tick();
  assert.deepEqual(sent, ask.slice(1), 'nothing came: asked for again');
  [stats[0]] = came(1300, 300);
  for (let i = 0; i < 3; i++) await tick();
  assert.deepEqual(refused, [[7, ['H265']]], 'the format said may be of before');
  [stats[0]] = came(400, 2);
  sent.length = 0;
  for (let i = 0; i < 20; i++) await tick();
  assert.deepEqual([sent, refused.length], [[], 1], 'a new link, which counts from nothing');
});

test('a page out of sight, where nothing is decoded, gives up no format', async t => {
  const { refused, tick } = setup(t, [{ type: 'inbound-rtp', kind: 'video', packetsReceived: 400, framesDecoded: 0 }]);
  t.after(() => { delete globalThis.document; });
  globalThis.document = { hidden: true };
  for (let i = 0; i < 6; i++) await tick();
  globalThis.document.hidden = false;
  for (let i = 0; i < 2; i++) await tick();
  assert.deepEqual(refused, []);
  await tick();
  assert.equal(refused.length, 1);
});

test('back at the server with the same place: asked for once more, as the word may be lost', t => {
  const { room, sent, watch } = setup(t);
  sent.length = 0;
  room.dispatchEvent(new CustomEvent('welcome', { detail: { resumed: false } }));
  assert.deepEqual(sent, [], 'someone new: the new link asks');
  room.dispatchEvent(new CustomEvent('welcome', { detail: { resumed: true } }));
  assert.deepEqual(sent.splice(0), [ask[1], [7, 'v/quality', '720p30 2000']]);
  watch.stop();
  sent.length = 0;
  room.dispatchEvent(new CustomEvent('welcome', { detail: { resumed: true } }));
  assert.deepEqual(sent, []);
});

test('no picture on an open link: asked for anew, less and less often', async t => {
  const stats = [], { links, sent, tick } = setup(t, stats);
  const asks = async looks => { sent.length = 0; for (let i = 0; i < looks; i++) await tick(); return sent.map(m => m.type).join(' '); };
  // The word alone ends nothing that a slow streamer has begun.
  assert.deepEqual([await asks(1), await asks(1), await asks(5)], ['', 'subscribe', '']);
  assert.equal(await asks(1), 'unsubscribe subscribe');
  assert.deepEqual([await asks(15), await asks(1)], ['subscribe', 'unsubscribe subscribe']);
  links.up = () => false;
  assert.equal(await asks(20), '', 'its link is being made: `open` asks');
});

test('a picture that came is not asked for anew', async t => {
  const { sent, tick } = setup(t, [{ type: 'inbound-rtp', kind: 'video', packetsReceived: 900, framesDecoded: 3, frameHeight: 720 }]);
  sent.length = 0;
  for (let i = 0; i < 20; i++) await tick();
  assert.deepEqual(sent, []);
});

test('a streamer who says there is nothing for now is not asked again and again', async t => {
  const { room, sent, watch, tick } = setup(t);
  const say = payload => room.dispatchEvent(new CustomEvent('signal', { detail: { from: 7, kind: 's/state', payload } }));
  say('many');
  sent.length = 0;
  for (let i = 0; i < 20; i++) await tick();
  assert.deepEqual([watch.told, sent], ['many', []]);
  say('live');
  for (let i = 0; i < 2; i++) await tick();
  assert.deepEqual(sent, ask.slice(1), 'now it should come');
});

test('an app that cannot send says why, is asked on, and sends after all', async t => {
  const { room, sent, watch, tick } = setup(t);
  const say = (kind, payload) => room.dispatchEvent(new CustomEvent('signal', { detail: { from: 7, kind, payload } }));
  say('s/state', 'nolink');
  assert.equal(watch.told, 'nolink');
  sent.length = 0;
  for (let i = 0; i < 2; i++) await tick();
  assert.deepEqual(sent, ask.slice(1));
  say('s/via', '2');
  assert.equal(watch.told, null);
  say('s/state', 'for friends only');
  assert.equal(watch.told, 'unknown', 'a word from a newer app');
  watch.stop();
});

test('what a page that streams said before a break is not believed after it', t => {
  const { room, links, watch, sent } = setup(t);
  room.dispatchEvent(new CustomEvent('signal', { detail: { from: 7, kind: 's/state', payload: 'paused' } }));
  assert.equal(watch.told, 'paused');
  sent.length = 0;
  room.dispatchEvent(new CustomEvent('welcome', { detail: { resumed: true } }));
  assert.equal(watch.told, null);
  assert.deepEqual(sent.at(-1).slice(0, 2), [7, 'v/quality'], 'it is asked to say it again');
  // Still a page, before it has: the place is not given up.
  sent.length = 0;
  links.quality = null;
  watch.fit();
  assert.deepEqual(sent, [[7, 'v/quality', '2160p120 50000']]);
});

test('the streamer\u2019s own quality is asked of a page without giving up the place', t => {
  const { room, links, watch, sent } = setup(t);
  room.dispatchEvent(new CustomEvent('signal', { detail: { from: 7, kind: 's/state', payload: 'live' } }));
  sent.length = 0;
  links.quality = null;
  watch.fit();
  assert.deepEqual(sent, [[7, 'v/quality', '2160p120 50000']]);
  watch.fit();
  assert.equal(sent.length, 1);
});

test('a streamer who is back after the server went down is asked once more', t => {
  const { room, sent } = setup(t);
  sent.length = 0;
  for (const id of [8, 7]) room.dispatchEvent(new CustomEvent('back', { detail: id }));
  assert.deepEqual(sent, [ask[1], [7, 'v/quality', '720p30 2000']], 'and not told that we stopped');
});
