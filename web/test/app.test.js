import test from 'node:test';
import assert from 'node:assert/strict';
import { listPlace, sentStates, smallOnes, voiceList, wanted } from '../src/app.js';
import { Backseat, byOwner, heads, maybeHere, persons, privateKeys, yields, laterHidden } from '../src/backseat.js';
import { initials } from '../src/dom.js';
import { ALL, USUAL, toAsk, usual } from '../src/push.js';
import { shown } from '../src/pushed.js';
import { ENDED } from '../src/room.js';
import { outside, STRINGS } from '../src/strings.js';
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
  // A bitrate of its own, for any size.
  const at = (quality, kbit, onMobile = false) => wanted({ quality, kbit, mobile: '720p30 2000' }, onMobile);
  assert.deepEqual([at('auto', 12000), at('720p60 4000', 2000), at('own', 4000), at('own', null)], ['1080p60 12000', '720p60 2000', '1440p60 4000', null]);
  assert.deepEqual([at('auto', 20000, true), at('720p60 4000', 8000, true)], ['720p30 2000', '720p60 8000'], 'mobile data is spared unless the size was chosen for it');
  // Over the server: its own choice, never above the limit.
  const over = (overServer, kbit) => wanted({ quality: 'own', mobile: 'own', overServer }, true, { kbit });
  assert.deepEqual([over(null, 4000), over('720p30 2000', 4000), over('1080p60 8000', 4000), over('720p60 4000', 2000)], ['720p60 4000', '720p30 2000', '720p60 4000', '720p30 2000']);
  assert.deepEqual([over('720p30 4000', 4000), over('720p60 2000', 4000), over('720p30 4000', 2000)], ['720p30 4000', '720p60 2000', '720p30 2000']);
  assert.deepEqual([smallOnes(4000), smallOnes(1000)], [{ sizes: ['720p60 4000', '720p30 2000'], kbits: [2000, 4000] }, { sizes: ['720p30 1000'], kbits: [1000] }]);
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
  return { saved: { room: 'R' }, chat: { verified: () => [] }, keyOf(id) { return this.known.get(id)?.key ?? people[id]?.signed ?? null; }, room: { peers: new Map(all.map(([id, p]) => [id, { id, name: `n${id}`, streaming: !!p.streaming }])), reaches: () => true }, known: new Map(all.filter(([, p]) => p.key).map(([id, p]) => [id, { key: p.key, trusted: p.trusted ?? true }])),
    voice: { members: of('speaks') }, ours: of('ours'), between: new Set(), old: new Set(), links: { missed: [], limits: () => null }, streams: () => true, away: () => null, hide() {} };
};

test('a person in two rooms is one, with what they do in either', () => {
  const [a, b] = [place({ 1: { key: 'a', trusted: false, streaming: true }, 2: { key: ME, ours: true, speaks: true }, 3: {} }), place({ 7: { key: 'a', speaks: true }, 8: { key: 'b' } })];
  const said = app(a, b).people();
  assert.deepEqual(said.map(p => [p.key, p.trusted, p.streaming, p.speaking]), [['a', true, true, true], ['b', true, false, false]]);
  assert.equal(said[0].place, b, 'where their key is trusted');
});

test('a person with two devices is one, by what they signed too', () => {
  const room = place({ 1: { key: 'a' }, 2: { signed: 'a' }, 3: {}, 4: { signed: ME }, 5: { signed: 'b' } }), a = app(room);
  room.saved = { name: 'Me' };
  const rows = () => persons(a.members(room)).map(m => m.id);
  assert.deepEqual(rows(), [1, 3, 5], 'the one we have a link with; nobody unknown is taken for another; ours is us');
  assert.equal(a.headcount(room), 4);
  assert.deepEqual(a.people().map(p => p.key), ['a'], 'who only signed is not let in');
  room.away = id => id === 1 ? 5 : null;
  assert.deepEqual(persons(a.members(room)).map(m => [m.id, m.away]), [[1, null], [3, null], [5, null]], 'they are at the other one');
  room.voice.members.add(2);
  assert.deepEqual(rows(), [2, 3, 5], 'the one that speaks');
  room.known.set(1, { key: 'a', trusted: false });
  assert.deepEqual(rows(), [1, 2, 3, 5], 'what is wrong is not hidden');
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

test('voice moved to another room goes on with the same microphone', () => {
  const [one, two] = [place({}), place({})], a = app(one, two), mic = { enabled: true, stopped: 0, stop() { this.stopped++; } };
  a.files = {};
  for (const room of [one, two]) {
    Object.assign(room.voice, { join(track) { this.track = track; }, setMic() {}, setState() {}, leave() { this.left = true; } });
    room.chat = { firstInVoice() {}, setBusy() {} };
  }
  a.joinVoice(one, mic);
  a.joinVoice(two, a.track);
  assert.deepEqual([one.voice.left, a.speaking, two.voice.track, a.track, mic.enabled, mic.stopped], [true, two, mic, mic, true, 0]);
  a.leaveVoice();
  assert.deepEqual([a.track, mic.stopped], [null, 1]);
});

test('a muted microphone does not come on in our stream when voice is left', () => {
  const a = app(place({})), [room] = a.places;
  a.files = {};
  Object.assign(room.voice, { join() {}, setMic() {}, setState() {}, leave() {} });
  room.chat = { firstInVoice() {}, setBusy() {} };
  room.stream = { start() {}, stop() {}, setSound(track) { this.sound = track; } };
  const mic = () => ({ enabled: true, stopped: false, stop() { this.stopped = true; } });
  const streams = before => {
    const track = mic();
    a.joinVoice(room, track);
    a.startStream(room, { video: 'camera' }, null);
    before();
    a.leaveVoice();
    const heard = !track.stopped && track.enabled && room.stream.sound === track, said = a.streamHeard;
    a.endStream();
    a.setHold(false);
    a.setSound(true);
    a.setMic(true);
    return [heard, said];
  };
  assert.deepEqual(streams(() => {}), [true, true], 'it was heard: the stream keeps it');
  assert.deepEqual(streams(() => a.setMic(false)), [false, false], 'muted');
  assert.deepEqual(streams(() => a.setSound(false)), [false, false], 'muted with the sound');
  assert.deepEqual(streams(() => a.setHold(true)), [false, false], 'only while a button is held');
});

test('a stream closed while the server was away does not come on', () => {
  const a = app(place({})), [room] = a.places, sent = [];
  room.room = { peers: new Map([[1, { id: 1, streaming: true }], [2, { id: 2, streaming: true }], [3, { id: 3, streaming: false }]]), send: m => sent.push(m) };
  a.watching = { place: room, watch: { streamer: 2 } };
  a.unwatchLost(room);
  assert.deepEqual(sent, [{ type: 'unsubscribe', streamer: 1 }]);
});

test('what is read or taken back here is told in every room', () => {
  const [dm, gone] = [`dm:${'a'.repeat(64)}:${ME}`, 'room:GONE'], store = { [dm]: ['1', '2'], 'room:B': ['3'], [gone]: ['4'] };
  const chat = room => ({ room, told: [], unread: () => Object.fromEntries(Object.entries(store).map(([c, ids]) => [c, ids.length])), tellRead(ids) { this.told.push(ids); }, setHere(here) { this.here = here; },
    readChat(conv) { const ids = store[conv] ?? []; delete store[conv]; return ids; }, cancel: id => id === '9' });
  const [one, two] = ['room:A', 'room:B'].map(conv => Object.assign(place({}), { conv, chat: chat(conv) })), a = app(one, two);
  a.unread = { [dm]: 2 };
  a.setHere(false);
  a.view(dm);
  assert.deepEqual([store[dm], one.chat.told], [['1', '2'], []], 'nobody sees it');
  assert.deepEqual([one.chat.here, two.chat.here], [false, false], 'their phone is told');
  a.setHere(true);
  assert.deepEqual([one.chat.here, two.chat.here], [true, true]);
  assert.deepEqual([one.chat.told, two.chat.told], [[['1', '2']], [['1', '2']]]);
  assert.deepEqual(a.unread, { 'room:B': 1 }, 'a room that cannot be opened here has no count');
  assert.deepEqual([a.cancel('9'), a.cancel('8')], [true, false]);
});

test('no one is listed twice while the links are still being made', () => {
  const [BOB, CAT] = ['b', 'c'].map(c => c.repeat(64));
  const m = (id, name, more) => ({ id, name, key: null, mine: false, trusted: null, between: false, old: false, streaming: false, speaking: false, away: null, ...more });
  const pc = m(1, 'Ann', { speaking: true }), proven = { ...pc, key: ME, mine: true, trusted: true }, bob = m(2, 'Bob', { streaming: true });
  const split = (...all) => (({ ours, others }) => [ours, others].map(l => l.map(x => x.id)))(byOwner(all, 'Ann'));
  assert.deepEqual(split(pc, bob), [[1], [2]], 'our PC, not connected yet');
  assert.deepEqual(split(proven, bob), [[1], [2]], 'our PC in voice is in our own row');
  for (const wrong of [{ key: BOB }, { key: BOB, trusted: false }, { between: true }, { old: true }]) assert.deepEqual(split({ ...pc, ...wrong }), [[], [1]], 'someone else under our name, or something to warn of');
  assert.deepEqual(split({ ...proven, between: true }), [[], [1]]);
  const same = (a, b) => a.toLowerCase() === b.toLowerCase(), here = one => maybeHere([one], BOB, 'bob', same);
  assert.equal(here(bob), true, 'no key yet, the name of who wrote here');
  assert.equal(here({ ...bob, name: 'Robert', key: BOB }), true);
  for (const other of [{ name: 'Cat' }, { key: CAT }, { between: true }, { old: true }]) assert.equal(here({ ...bob, ...other }), false);
});

test('a message is read once the person is back, also in a chat left open', t => {
  const real = globalThis.WebSocket, unread = [];
  globalThis.WebSocket = class { send() {} close() {} };
  const chat = { room: () => 'room:R', setLimits() {}, setPusher() {}, setHere(here) { this.here = here; }, setBusy() {}, setHidden() {}, setHiddenRooms() {}, tick() {}, free() {}, personName: name => name, tellRead() {}, unread: () => JSON.stringify(unread.length ? { 'room:R': unread.length } : {}), readChat: () => unread.splice(0) };
  let say;
  const engine = { Chat: function (...all) { say = m => all[5](JSON.stringify(m)); return chat; } };
  const a = new Backseat({ engine, profile: { public: ME }, saved: [], push: null, without: [], names: {} });
  t.after(async () => { await a.stop().catch(() => {}); globalThis.WebSocket = real; });
  a.setHere(false);
  a.add({ server: 'wss://s/ws', room: 'R', name: 'Me' });
  assert.equal(chat.here, false, 'a room opened meanwhile knows it too');
  a.view('room:R');
  const come = id => { unread.push(id); say({ type: 'message', live: true, message: { id, conv: 'room:R', author: 'a'.repeat(64), name: 'Ann', text: 'hi', ts: 1 } }); };
  come('1');
  assert.deepEqual([unread, a.unread], [['1'], { 'room:R': 1 }]);
  a.setHere(true);
  assert.deepEqual([chat.here, unread, a.unread], [true, [], {}]);
  come('2');
  assert.deepEqual(unread, [], 'read as it comes');
});

test('the places this phone had before it was closed are its own', t => {
  const [real, sockets] = [globalThis.WebSocket, []];
  globalThis.WebSocket = class { static OPEN = 1; readyState = 1; sent = []; constructor() { sockets.push(this); } send(text) { this.sent.push(JSON.parse(text)); } close() {} };
  const chat = { room: () => 'room:R', setLimits() {}, setPusher() {}, setHere(here) { this.here = here; }, setBusy() {}, setHidden() {}, setHiddenRooms() {}, tick() {}, free() {}, signMember: () => 'mine', signedMember: () => undefined };
  const engine = { Chat: function () { return chat; }, sameName: (a, b) => a === b };
  const a = new Backseat({ engine, profile: { public: ME }, saved: [{ server: 'wss://s/ws', room: 'R', name: 'Me' }], push: null, without: [], names: {}, unread: {}, ids: { 'wss://s/ws|R': [3, 4, 5, 9] } });
  t.after(async () => { await a.stop().catch(() => {}); globalThis.WebSocket = real; });
  const [place] = a.places, member = (id, name) => ({ id, name, streaming: false });
  const say = m => sockets[0].onmessage({ data: JSON.stringify(m) });
  sockets[0].onopen();
  say({ type: 'welcome', id: 10, token: 't', peers: [member(4, 'Me'), member(5, 'Ann'), member(6, 'Me'), member(9, 'Me')] });
  assert.deepEqual(a.members(place).map(m => m.id), [5, 6], 'a number given to someone else is theirs, and a name alone proves nothing');
  assert.equal(a.headcount(place), 2);
  say({ type: 'peer_left', id: 4 });
  say({ type: 'peer_joined', peer: member(4, 'Me') });
  assert.deepEqual(a.members(place).map(m => m.id), [5, 6, 4], 'gone is gone');
  assert.deepEqual(sockets[0].sent.filter(m => m.kind === 'k/member').map(m => m.to), [4, 5, 6, 9, 4]);
});

test('a room that ended with us in it leaves nothing of ours going on', async t => {
  const [real, sockets] = [globalThis.WebSocket, []];
  globalThis.WebSocket = class { static OPEN = 1; readyState = 1; constructor() { sockets.push(this); } send() {} close() {} };
  const chat = { room: () => 'room:R', setLimits() {}, setPusher() {}, setHere() {}, setBusy() {}, setHidden() {}, setHiddenRooms() {}, tick() {}, free() {}, signMember: () => 'mine', signedMember: () => undefined };
  const a = new Backseat({ engine: { Chat: function () { return chat; }, sameName: (x, y) => x === y }, profile: { public: ME }, saved: [{ server: 'wss://s/ws', room: 'R', name: 'Me' }], push: null, without: [], names: {}, unread: {} });
  t.after(async () => { await a.stop().catch(() => {}); globalThis.WebSocket = real; });
  const [place] = a.places, say = m => sockets[0].onmessage({ data: JSON.stringify(m) });
  sockets[0].onopen();
  say({ type: 'welcome', id: 10, token: 't', peers: [{ id: 5, name: 'Ann', streaming: false }] });
  const left = [];
  place.voice.leave = () => left.push('voice');
  place.stream.stop = () => left.push('stream');
  [a.speaking, a.live] = [place, place];
  say({ type: 'error', message: 'some other trouble' });
  assert.deepEqual([place.state, left], ['in', []]);
  say({ type: 'error', message: ENDED });
  assert.deepEqual([place.state, a.speaking, a.live, left, a.members(place)], ['refused', null, null, ['voice', 'stream'], []]);
  assert.equal(outside(STRINGS.en.ui, place), 'This room has ended.');
  assert.equal(outside(STRINGS.en.ui, { state: 'refused', why: 'room is full' }), 'The server did not let you in: room is full');
  sockets[0].onclose();
  assert.equal(place.state, 'refused', 'not "trying again"');
});

test('of two choices to hide in a room the later holds, on every device', () => {
  const r = (room, on, at) => ({ room, on, at });
  assert.equal(laterHidden([r('A', true, 5)], [r('A', false, 4), r('A', true, 5)]), null, 'nothing new: it is not told on and on');
  assert.deepEqual(laterHidden([r('A', true, 5)], [r('A', false, 7), r('B', true, 1)]), [r('A', false, 7), r('B', true, 1)]);
  assert.deepEqual(laterHidden([r('A', false, 9)], [r('A', true, 9)]), [r('A', true, 9)], 'at once: hidden');
  assert.equal(laterHidden([r('A', true, 9)], [r('A', false, 9)]), null);
  assert.equal(laterHidden([], Array.from({ length: 500 }, (_, i) => r(`${i}`, true, i))).length, 200);
});

test('hidden, one is shown while in voice, streaming or watching, and a while after', t => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'] });
  const [real, sockets] = [globalThis.WebSocket, []];
  globalThis.WebSocket = class { static OPEN = 1; readyState = 1; sent = []; constructor() { sockets.push(this); } send(text) { this.sent.push(JSON.parse(text)); } close() {} };
  const chat = { room: () => 'room:R', setLimits() {}, setPusher() {}, setHere() {}, setBusy() {}, setHidden(ids) { this.hidden = ids; }, setHiddenRooms(all) { this.rooms = JSON.parse(all); }, tick() {}, free() {}, signMember: () => 'mine', signedMember: () => undefined, firstInVoice() {} };
  let tell;
  const engine = { Chat: function (...all) { tell = m => all[5](JSON.stringify(m)); return chat; }, sameName: (a, b) => a === b };
  const a = new Backseat({ engine, profile: { public: ME }, saved: [{ server: 'wss://s/ws', room: 'R', name: 'Me' }], push: null, without: [], names: {}, hiddenRooms: [{ room: 'R', on: true, at: 5 }] });
  t.after(async () => { await a.stop().catch(() => {}); globalThis.WebSocket = real; });
  const [place] = a.places, [socket] = sockets, member = (id, more) => ({ id, name: `n${id}`, streaming: false, ...more });
  socket.onopen();
  assert.equal(socket.sent[0].hidden, true, 'comes in hidden');
  const say = m => socket.onmessage({ data: JSON.stringify(m) }), told = () => socket.sent.filter(m => m.type === 'set_hidden').map(m => m.hidden);
  say({ type: 'welcome', id: 10, token: 't', can_hide: true, peers: [member(1), member(2, { meets_hidden: true }), member(3, { meets_hidden: true, hidden: true }), member(10, { meets_hidden: true, hidden: true })] });
  assert.deepEqual(a.members(place).map(m => [m.id, m.waits]), [[1, true], [2, false]], 'who hides is not listed, and an older app waits');
  assert.equal(a.headcount(place), 3);
  assert.deepEqual(chat.hidden, [3], 'nor counted by the chat');
  assert.ok(!socket.sent.some(m => m.to === 1), 'an older app hears nothing of us');
  const track = { stop() {} };
  socket.sent.length = 0;
  a.joinVoice(place, track);
  assert.deepEqual(socket.sent.filter(m => m.type === 'set_hidden' || m.kind === 'c/hi' && m.to === 1).map(m => m.type)[0], 'set_hidden', 'shown before the first word');
  assert.ok(socket.sent.some(m => m.kind === 'c/hi' && m.to === 1));
  assert.deepEqual(told(), [false]);
  a.leaveVoice();
  t.mock.timers.tick(9000);
  assert.deepEqual(told(), [false], 'not at once: another microphone, or voice again');
  a.joinVoice(place, track);
  t.mock.timers.tick(20_000);
  assert.deepEqual(told(), [false], 'in voice');
  a.leaveVoice();
  t.mock.timers.tick(10_000);
  assert.deepEqual(told(), [false, true]);
  // The PC says: shown again. And back here.
  tell({ type: 'hidden', rooms: [{ room: 'R', on: false, at: Date.now() + 60_000 }] });
  assert.deepEqual([told().at(-1), a.hides('R')], [false, false]);
  a.setHides(place, true);
  assert.deepEqual([told().at(-1), a.hides('R'), chat.rooms.length], [true, true, 1], 'later than the PC, whatever its clock says');
});

test('a folded message is not new, and its author has their own name once trusted', () => {
  const app = new Backseat({ engine: null, profile: { public: 'me' }, saved: [], push: null, without: [], names: {} });
  const m = { id: '1', conv: 'room:R', author: 'eve', name: 'Cat', ts: Date.now() + 1000, folded: true }, trusted = [];
  app.places.push({ conv: 'room:R', chat: { trustAuthor: id => trusted.push(id), personName: name => trusted.length ? name : `${name} \u00b7 eve`, historyAll: () => [m] } });
  assert.deepEqual([app.historyAll('room:R'), app.name('eve')], [[m], 'Cat \u00b7 eve'], 'named however old it is');
  assert.deepEqual([app.isNew(m), app.isNew({ ...m, folded: undefined })], [false, true], 'its pictures wait');
  app.trustAuthor(m);
  assert.deepEqual([trusted, app.name('eve')], [['1'], 'Cat']);
});

test('comparing the code lets in one who is not shown too', () => {
  const app = new Backseat({ engine: null, profile: { public: 'me' }, saved: [], push: null, without: [], names: {} }), letIn = [];
  const known = new Map([[7, { key: 'bob', name: 'Bob', trusted: false }], [8, { key: 'cid', name: 'Cid', trusted: false }]]);
  app.places.push({ conv: 'room:R', known, keyOf: id => known.get(id).key, ours: new Set(), between: new Map(), old: new Map(), links: { missed: [], limits: () => null }, voice: { members: new Map() }, streams: () => true, away: () => null, room: { id: 1, reaches: () => true, peers: new Map([[7, { id: 7, name: 'Bob', hidden: true }], [8, { id: 8, name: 'Cid' }]]) }, chat: { setVerified() {}, verified: () => [], trust: (...who) => letIn.push(who) } });
  app.setVerified('bob', true);
  assert.deepEqual(letIn, [[7, 'bob']]);
});

test('the list of who is in voice has us first, and what is off', () => {
  const place = { voice: { members: new Map([[7, { mic: false, sound: true }], [8, { mic: false, sound: false }]]) }, room: { peers: new Map([[7, { name: 'Bob' }]]) }, known: new Map([[7, { key: 'bob', trusted: true }]]) };
  const own = { name: 'Ann', key: 'ann', mic: true, sound: true, time: null };
  assert.deepEqual(voiceList(place, own).map(o => [o.name, o.own ?? false, o.mic, o.sound]), [['Ann', true, true, true], ['Bob', false, false, true], ['', false, false, false]]);
  assert.deepEqual(voiceList({ ...place, voice: { members: new Map() } }, own).map(o => o.name), ['Ann'], 'alone, but not nobody');
  assert.deepEqual(voiceList(place, null).map(o => [o.id, o.key, o.trusted]), [[7, 'bob', true], [8, null, false]], 'only looked at');
});

test('the list of who is in voice never lies on the stream', () => {
  const at = { full: false, tall: false, upright: true, wide: false, lying: false };
  assert.equal(listPlace(at), 'below');
  assert.equal(listPlace({ ...at, full: true }), 'beside', 'a turned picture');
  assert.equal(listPlace({ ...at, full: true, tall: true }), 'below', 'a phone\u2019s camera');
  assert.equal(listPlace({ ...at, upright: false, lying: true }), 'beside');
  assert.equal(listPlace({ ...at, full: true, tall: true, upright: false, lying: true }), 'beside');
  assert.equal(listPlace({ ...at, upright: false, wide: true }), 'beside', 'a tablet');
});
