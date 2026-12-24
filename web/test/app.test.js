import test from 'node:test';
import assert from 'node:assert/strict';
import { sentStates, smallOnes, wanted } from '../src/app.js';
import { Backseat, heads, privateKeys, yields } from '../src/backseat.js';
import { initials } from '../src/dom.js';
import { ALL, USUAL, toAsk, usual } from '../src/push.js';
import { shown } from '../src/pushed.js';
import { STRINGS } from '../src/strings.js';
import { seen } from '../src/zoom.js';

test('the last device to start stays', () => {
  assert.equal(yields(10, 20, false), true, 'theirs is later');
  assert.equal(yields(20, 10, false), false);
  assert.equal(yields(20, 10, true), true, 'theirs started just now, whatever its clock');
  assert.equal(yields(null, 20, true), false, 'nothing here to leave');
  assert.equal(yields(10, null, true), false, 'theirs stopped');
});

test('the quality to ask for', () => {
  assert.equal(wanted({ quality: 'auto', mobile: '720p30 2000' }, false), '1080p60 8000');
  assert.equal(wanted({ quality: 'auto', mobile: '720p30 2000' }, true), '720p30 2000');
  assert.equal(wanted({ quality: 'auto', mobile: 'own' }, true), null);
  assert.equal(wanted({ quality: 'own', mobile: '720p30 2000' }, true), null, 'chosen for every network');
  // Over the server: its own choice, never above the limit.
  const over = (overServer, kbit) => wanted({ quality: 'own', mobile: 'own', overServer }, true, { kbit });
  assert.deepEqual([over(null, 4000), over('720p30 2000', 4000), over('1080p60 8000', 4000), over('720p60 4000', 2000)], ['720p60 4000', '720p30 2000', '720p60 4000', '720p30 2000']);
  assert.deepEqual([smallOnes(4000), smallOnes(1000)], [['720p60 4000', '720p30 2000'], ['720p30 1000']]);
});

test('every message nobody has yet says so, and only the last one that it came', () => {
  const all = [['a', 'me'], ['b', 'me'], ['c', 'ann'], ['d', 'me'], ['e', 'me'], ['f', 'ann']].map(([id, author]) => ({ id, author }));
  const said = (came, ours = []) => sentStates(all, { me: 'me', delivered: id => came.includes(id) ? 1 : 0, onOurDevice: id => ours.includes(id) });
  assert.deepEqual(said([]), { a: 'not', b: 'not', d: 'not', e: 'waiting' });
  assert.deepEqual(said(['a', 'd']), { b: 'not', e: 'waiting' });
  assert.deepEqual(said(['a', 'b', 'd', 'e']), { e: 'delivered' });
  assert.deepEqual(said(['a', 'e']), { b: 'not', d: 'not', e: 'delivered' });
  assert.deepEqual(said([], ['a', 'b', 'd', 'e']), { a: 'not', b: 'not', d: 'not', e: 'ours' }, 'our other device is not the one it is for');
  for (const { ui } of Object.values(STRINGS)) for (const state of ['waiting', 'ours']) assert.ok(ui.sent[state].startsWith(ui.sent.not));
});

test('one person\u2019s devices are one in the count', () => {
  const [pc, friend, theirPhone, unknown] = [{ id: 1, key: 'me', mine: true }, { id: 2, key: 'f', name: 'Ann' }, { id: 3, key: 'f' }, { id: 4, key: null, name: 'Bob' }];
  assert.equal(heads([]), 1);
  assert.equal(heads([pc, friend]), 2, 'our PC in voice is still us');
  assert.equal(heads([pc, friend, theirPhone, unknown], 'Ann'), 3);
  assert.equal(heads([friend, unknown], 'Bob'), 2, 'our PC, not connected yet');
});

test('initials as the app\u2019s', () => {
  for (const [label, two] of [['(Не)Геи', 'НГ'], ['NeoGames', 'NG'], ['ігри', 'ІГ'], ['Вечірні гонки', 'ВГ'], ['x', 'X'], ['!!', '!'], ['', '']]) assert.equal(initials(label), two, label);
});

test('private chats are told from rooms', () => {
  const [a, b] = ['a'.repeat(64), 'b'.repeat(64)];
  assert.deepEqual(privateKeys(`dm:${a}:${b}`), [a, b]);
  assert.equal(privateKeys('room:TWTGM4VCTHR7'), null);
});

test('every language has every text', () => {
  const names = o => Object.entries(o).flatMap(([k, v]) => v && typeof v === 'object' && !Array.isArray(v) ? names(v).map(n => `${k}.${n}`) : [k]).sort();
  for (const [lang, texts] of Object.entries(STRINGS)) assert.deepEqual(names(texts), names(STRINGS.en), lang);
});

test('a message\u2019s text stays off the locked screen when asked', () => {
  const items = [{ m: { conv: 'R', text: 'secret' } }, { event: 'stream' }];
  const said = shown({ room: 'R', items }, { name: 'Ann', roomName: 'Games', text: STRINGS.en.push, open: false });
  assert.deepEqual(said.map(s => s.lines), [['Ann: New message'], ['Ann is streaming']]);
});

test('a stream and voice are told of only when chosen', () => {
  assert.deepEqual(USUAL, ['room', 'private']);
  assert.deepEqual(usual({ device: 'd', on: ALL }), { device: 'd', on: USUAL }, 'on from the start, as it was once');
  const [some, all] = [{ on: ['private', 'voice'] }, { on: ALL, chosen: true }];
  assert.equal(usual(some), some);
  assert.equal(usual(all), all);
});

test('the installed app asks about notifications once, and again only when the phone forgot them', () => {
  const asks = (was, asked, permission = 'default', able = true) => toAsk({ able, permission, was, asked });
  assert.equal(asks(undefined, undefined), true, 'a new one');
  assert.equal(asks(undefined, true), false, 'answered');
  assert.equal(asks(null, undefined), false, 'turned off in the settings, before there was a question');
  assert.equal(asks(undefined, undefined, 'granted'), true, 'allowed, yet never turned on');
  assert.equal(asks(undefined, undefined, 'denied'), false, 'the phone would not ask');
  assert.equal(asks(undefined, undefined, 'default', false), false, 'none here');
  assert.equal(asks({ on: USUAL }, true), true, 'were on, and the phone forgot');
  assert.equal(asks({ on: USUAL }, true, 'granted'), false, 'they come back by themselves');
});

test('a page made bigger is as high as before', () => {
  assert.deepEqual(seen({ height: 500, offsetTop: 40, scale: 1 }), { height: 500, top: 40 });
  assert.deepEqual(seen({ height: 400, offsetTop: 90, scale: 2 }), { height: 800, top: 0 });
  assert.deepEqual(seen({ height: 500, offsetTop: 0 }), { height: 500, top: 0 });
});

const ME = 'e'.repeat(64);
const app = (...places) => Object.assign(new Backseat({ engine: {}, profile: { public: ME }, saved: [], push: null, without: [], names: {}, unread: {} }), { places });
/** A room as `Backseat` sees it, with `people`: id to {key, trusted, streaming, speaks, ours}. */
const place = people => {
  const all = Object.entries(people).map(([id, p]) => [Number(id), p]), of = has => new Set(all.filter(([, p]) => p[has]).map(([id]) => id));
  return { room: { peers: new Map(all.map(([id, p]) => [id, { id, name: `n${id}`, streaming: !!p.streaming }])) }, known: new Map(all.filter(([, p]) => p.key).map(([id, p]) => [id, { key: p.key, trusted: p.trusted ?? true }])),
    voice: { members: of('speaks') }, ours: of('ours'), between: new Set(), old: new Set(), links: { missed: [], limits: () => null }, streams: () => true, away: () => null };
};

test('a person in two rooms is one, with what they do in either', () => {
  const [a, b] = [place({ 1: { key: 'a', trusted: false, streaming: true }, 2: { key: ME, ours: true, speaks: true }, 3: {} }), place({ 7: { key: 'a', speaks: true }, 8: { key: 'b' } })];
  const said = app(a, b).people();
  assert.deepEqual(said.map(p => [p.key, p.trusted, p.streaming, p.speaking]), [['a', true, true, true], ['b', true, false, false]]);
  assert.equal(said[0].place, b, 'where their key is trusted');
});

test('what the other device would lose', () => {
  assert.equal(app(place({ 1: { key: 'a', speaks: true, streaming: true } })).elsewhere, null, 'others are not us');
  assert.equal(app(place({ 1: { key: ME, ours: true } })).elsewhere, null, 'it is only there');
  assert.equal(app(place({}), place({ 1: { key: ME, ours: true, speaks: true } })).elsewhere, 'voice', 'in another room');
  assert.equal(app(place({ 1: { key: ME, ours: true, streaming: true } })).elsewhere, null, 'its own stream goes on');
});

test('nothing of a stream is shown from who is not let in', () => {
  const a = app(place({ 1: { key: 'a', trusted: false, streaming: true } })), [room] = a.places;
  room.links.track = (id, what) => `${what} of ${id}`;
  assert.deepEqual(a.stream, []);
  a.watching = { place: room, watch: { streamer: 1 } };
  assert.deepEqual(a.stream, [], 'a key not trusted');
  room.known.delete(1);
  assert.deepEqual(a.stream, [], 'not proven yet');
  room.known.set(1, { key: 'a', trusted: true });
  assert.deepEqual(a.stream, ['video of 1', 'sound of 1']);
});

test('one microphone at a time, and none after voice', () => {
  const mic = () => ({ stopped: false, stop() { this.stopped = true; } });
  const a = app(place({})), [room] = a.places, [first, second, late] = [mic(), mic(), mic()];
  a.files = {};
  Object.assign(room.voice, { join() {}, setMic() {}, setState() {}, leave() {} });
  room.chat = { firstInVoice() {}, setBusy() {} };
  a.joinVoice(room, first);
  a.setTrack(second);
  assert.deepEqual([first.stopped, second.stopped], [true, false]);
  a.leaveVoice();
  a.setTrack(late);
  assert.deepEqual([second.stopped, late.stopped], [true, true]);
});

test('a stream closed while the server was away does not come on', () => {
  const a = app(place({})), [room] = a.places, sent = [];
  room.room = { peers: new Map([[1, { id: 1, streaming: true }], [2, { id: 2, streaming: true }], [3, { id: 3, streaming: false }]]), send: m => sent.push(m) };
  a.watching = { place: room, watch: { streamer: 2 } };
  a.unwatchLost(room);
  assert.deepEqual(sent, [{ type: 'unsubscribe', streamer: 1 }]);
});
