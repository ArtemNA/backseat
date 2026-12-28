import test from 'node:test';
import assert from 'node:assert/strict';
import { iceServers, Relay } from '../src/relay.js';
import { Links, retryWait } from '../src/links.js';

const ALLOW = { chat: true, voice: true, stream: false, max_file: 50, phone_kbit: 0 };
const LOGIN = { urls: ['turn:t.example:3478?transport=udp'], username: 'u', credential: 'c' };
const rules = more => ({ order: 'direct_first', retry_secs: 600, retry_max_secs: 3600, allow: ALLOW, level: 'normal', ...more });
const MINUTE = 60_000;

/** Time by hand, for `Date` and timers; `after(ms)`: that much later, what it brought done. */
function clock(t) {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout', 'setInterval'], now: 1e12 });
  return async ms => {
    for (let left = ms; left > 0; left -= 50) {
      t.mock.timers.tick(Math.min(left, 50));
      for (let i = 0; i < 12; i++) await null;
    }
  };
}

test('one address for each way, none a browser refuses', () => {
  const urls = ['turn:t.example:53?transport=udp', 'turn:t.example:3478?transport=udp', 'turn:t.example:80?transport=udp', 'turn:t.example:3478?transport=tcp', 'turns:t.example:443?transport=tcp', 'stun:t.example:3478', 'turn:evil/x@y'];
  assert.deepEqual(iceServers({ ...LOGIN, urls }), [{ urls: [urls[1], urls[3], urls[4]], username: 'u', credential: 'c' }]);
  assert.deepEqual(iceServers({ ...LOGIN, urls: ['stun:t.example'] }), []);
});

test('a small stream over the relay is for phones only', () => {
  const [phone, pc] = [new Relay(() => {}, true), new Relay(() => {})];
  const told = more => [phone, pc].forEach(r => r.told(rules(more)));
  told({ allow: { ...ALLOW, phone_kbit: 4000 }, phone_idle_secs: 1800, phone_hidden_secs: 0, used_pct: 33 });
  assert.deepEqual(phone.small, { kbit: 4000, idle: 30 * MINUTE, hidden: 0, used: 33 });
  assert.deepEqual([phone.limits.stream, pc.limits.stream, pc.small], [true, false, null]);
  told({ allow: { phone_kbit: 4000 } });
  assert.deepEqual(phone.small, { kbit: 4000, idle: 60 * MINUTE, hidden: MINUTE, used: null });
  // The month is nearly over, or the server is one from before it.
  told({});
  assert.deepEqual([phone.limits.stream, phone.small], [false, null]);
  told({ allow: { ...ALLOW, stream: true } });
  assert.deepEqual([phone.limits.stream, phone.small], [true, null], 'everyone may, with no limit');
});

test('a stream from a computer over the relay is as small as one to a phone', () => {
  const pc = new Relay(() => {});
  assert.deepEqual(pc.outward, { stream: false, kbit: Infinity }, 'no relay');
  pc.told(rules({ allow: { ...ALLOW, phone_kbit: 4000 } }));
  assert.deepEqual([pc.outward, pc.limits.stream], [{ stream: true, kbit: 4000 }, false], 'it still watches none');
  pc.told(rules({}));
  assert.equal(pc.outward.stream, false, '70% of the month is used');
  pc.told(rules({ allow: { ...ALLOW, stream: true } }));
  assert.deepEqual(pc.outward, { stream: true, kbit: Infinity });
});

test('which links go over the relay', async t => {
  const after = clock(t);
  let asked = 0;
  const relay = new Relay(() => asked++);
  assert.equal(relay.heard(4, true), false, 'no relay here');
  assert.equal(await relay.over(4), null);
  relay.told(rules(), LOGIN);
  assert.equal(await relay.over(4), null, 'directly first');
  relay.go(4, true);
  assert.equal((await relay.over(4))[0].username, 'u');
  relay.go(4, false);
  assert.equal(await relay.over(4), null);
  relay.told(rules({ order: 'turn_first' }));
  assert.ok(await relay.over(5), 'at once, with the login kept');
  assert.equal(await relay.over(4), null, 'it did not work for this one lately');
  await after(61 * MINUTE);
  assert.ok(await relay.over(4));
  assert.equal(asked, 0);
  // Nothing allowed: never.
  relay.told(rules({ order: 'turn_first', allow: {} }));
  assert.equal(await relay.over(5), null);
});

test('a login is waited for, not for long, and not used at its end', async t => {
  const after = clock(t);
  let asked = 0, ready;
  const relay = new Relay(() => asked++);
  relay.told(rules());
  relay.ready().then(r => { ready = r; });
  await after(4000);
  assert.deepEqual([asked, ready], [1, undefined]);
  relay.told(rules(), { ...LOGIN, ends: Date.now() / 1000 + 300 });
  await after(100);
  assert.equal(ready, true);
  await after(4 * MINUTE);
  ready = undefined;
  relay.ready().then(r => { ready = r; });
  await after(5100);
  assert.deepEqual([asked, ready], [2, false], 'a new one is asked for');
});

test('the used up traffic: who is out of reach, and asked for the day it is back', async () => {
  let asked = 0;
  const relay = new Relay(() => asked++);
  assert.equal(relay.told(rules(), LOGIN), false);
  relay.noWay(4);
  assert.deepEqual(relay.missed, [], 'there is a relay');
  assert.equal(relay.told(rules({ level: 'warn' })), true);
  assert.equal(relay.told(rules({ level: 'off', allow: {} })), true);
  assert.deepEqual([relay.heard(4, true), await relay.over(4)], [false, null], 'said before they knew');
  relay.noWay(4);
  relay.noWay(5);
  relay.opened(5);
  assert.deepEqual(relay.missed, [4]);
  relay.ask();
  assert.equal(asked, 1);
  assert.equal(relay.told(rules()), false);
  assert.deepEqual([relay.missed, relay.allow.max_file], [[], 50]);
});

test('a direct way is looked for at once, in a minute, then every 10', async t => {
  const after = clock(t), relay = new Relay(() => {});
  relay.told(rules(), LOGIN);
  for (const secs of [1, 60, 600, 600]) {
    assert.equal(relay.due(4), false);
    await after((secs - 1) * 1000);
    if (secs > 1) assert.equal(relay.due(4), false);
    await after(1000);
    assert.equal(relay.due(4), true, `${secs} s`);
    relay.tried(4, false);
  }
  assert.equal(relay.due(4, false), false);
  await after(11 * MINUTE);
  assert.equal(relay.due(4, false), false, 'the later tries are for who offers');
});

test('10, 10, 30, 60, 60 minutes while the direct connection keeps breaking', async t => {
  const after = clock(t);
  const relay = new Relay(() => {});
  relay.told(rules(), LOGIN);
  // The two soon tries came to nothing.
  relay.tried(4, false);
  relay.tried(4, false);
  for (const wait of [10, 10, 30, 60, 60]) {
    assert.equal(relay.due(4), false);
    await after((wait - 1) * MINUTE);
    assert.equal(relay.due(4), false, `${wait} minutes`);
    await after(MINUTE);
    assert.equal(relay.due(4), true, `${wait} minutes`);
    assert.equal(relay.due(4), false, 'one at a time');
    relay.tried(4, true);
    assert.equal(relay.broke(4, false), true, 'over the relay at once');
  }
  // One that held starts over.
  relay.tried(4, true);
  await after(61 * MINUTE);
  assert.equal(relay.broke(4, false), false);
  relay.due(4);
  await after(1000);
  assert.equal(relay.due(4), true, 'soon again');
  const turn = new Relay(() => {});
  turn.told(rules({ order: 'turn_first' }), LOGIN);
  turn.due(4);
  await after(11 * MINUTE);
  assert.equal(turn.due(4), false, 'it stays');
});

// ---- The links, with connections that come up only as `world` lets them

class Track extends EventTarget { constructor(name) { super(); this.name = name; this.muted = false; } }

class Channel extends EventTarget {
  readyState = 'connecting'; sent = [];
  constructor(label) { super(); this.label = label; }
  send(data) { this.sent.push(data); const { other } = this; queueMicrotask(() => { if (other.readyState === 'open') other.onmessage?.({ data }); }); }
}

/** Two pages joined by a server; `world.direct`: whether a direct link comes up. */
function two(t, { direct = true, order, can = () => '1', both = false, relay = true } = {}) {
  const world = { direct, relay, pcs: [] };
  const sdp = pc => `v=0\r\na=fingerprint:sha-256 ${pc.n}\r\n`;
  class FakePc {
    static waiting = null;
    signalingState = 'stable'; transceivers = []; closed = false; channels = [];
    constructor(config) { this.config = config; this.n = `0${world.pcs.push(this)}`; }
    setConfiguration(config) { this.config = config; }
    addTransceiver() {
      const made = { sender: { track: null, replaceTrack: async track => { made.sender.track = track; } } };
      this.transceivers.push(made);
      return made;
    }
    getTransceivers() { return this.transceivers; }
    createDataChannel(label) { const c = new Channel(label); this.channels.push(c); return c; }
    async createOffer() { return { sdp: `${sdp(this)}m=audio 9 x 1\r\nm=video 9 x 2\r\nm=audio 9 x 3\r\n` }; }
    async createAnswer() { return { type: 'answer', sdp: sdp(this) }; }
    async setLocalDescription(d) { this.localDescription = d; if (d.type === 'offer') this.signalingState = 'have-local-offer'; if (d.type === 'answer') this.connect(); }
    async setRemoteDescription(d) {
      this.remoteDescription = d;
      if (d.type === 'answer') this.signalingState = 'stable';
      this.other = world.pcs[Number(d.sdp.match(/sha-256 0(\d+)/)[1]) - 1];
      this.other.other = this;
      if (d.type === 'offer') for (let i = 0; i < 3; i++) this.addTransceiver();
    }
    get relayed() { return this.config.iceTransportPolicy === 'relay'; }
    connect() {
      const relays = [this, this.other].some(pc => pc.config.iceServers?.length);
      if (!(this.relayed || this.other.relayed ? world.relay : world.direct || (world.relay && relays))) return;
      this.channels = this.other.channels.map(c => { const mine = new Channel(c.label); [mine.other, c.other] = [c, mine]; return mine; });
      for (const c of this.channels) this.ondatachannel({ channel: c });
      for (const c of [...this.channels, ...this.other.channels]) { c.readyState = 'open'; c.onopen?.(); }
      for (const pc of [this, this.other]) pc.transceivers.forEach(transceiver => pc.ontrack({ transceiver, track: new Track(pc.other.n) }));
    }
    close() { this.closed = true; for (const c of this.channels) c.readyState = 'closed'; }
  }
  globalThis.RTCPeerConnection = FakePc;
  t.after(() => { delete globalThis.RTCPeerConnection; });
  const said = [], rooms = [1, 2].map(id => Object.assign(new EventTarget(), {
    id,
    signal(to, kind, payload = '') { if (kind === 'm/x-can' && (payload = can(id)) === null) return; said.push([id, kind, payload]); queueMicrotask(() => rooms[to - 1].emit('signal', { from: id, kind, payload })); },
    send(m) { if (m.type === 'relay') queueMicrotask(() => this.emit('relay', { rules: world.rules, login: LOGIN })); },
    emit(type, detail) { this.dispatchEvent(new CustomEvent(type, { detail })); },
  }));
  world.rules = rules({ order: order ?? 'direct_first' });
  const links = rooms.map((room, i) => new Links(room, { both: both && i === 1 }));
  const heard = links.map(l => {
    const all = [];
    for (const type of ['open', 'closed', 'relay-level']) l.addEventListener(type, e => all.push(`${type}${e.detail.moved ? ' moved' : ''}`));
    return all;
  });
  t.after(() => links.forEach(l => l.stop()));
  rooms.forEach((room, i) => room.emit('welcome', { peers: [{ id: 2 - i }], relay: world.rules }));
  return { world, said, rooms, links, heard, live: () => world.pcs.filter(pc => !pc.closed) };
}
const mics = pcs => pcs.map(pc => pc.transceivers[0].sender.track);

test('nothing direct works: over the relay, within its limits', async t => {
  const after = clock(t), { links, live, heard } = two(t, { direct: false });
  links.forEach((l, i) => l.setMic(`mic ${i}`));
  await after(1500);
  assert.deepEqual(links.map(l => l.limits(2) ?? l.limits(1)), [null, null], 'directly first');
  await after(2500);
  assert.deepEqual([links[0].up(2), links[1].up(1), links[0].limits(2)], [true, true, ALLOW]);
  assert.deepEqual(live().map(pc => pc.relayed), [true, true]);
  assert.deepEqual(mics(live()).sort(), ['mic 0', 'mic 1']);
  assert.deepEqual(heard.map(h => h.filter(x => x === 'open')), [['open'], ['open']]);
});

test('both ways at once: open by the relay with no wait, though only one side asks for it', async t => {
  const after = clock(t), { links, live } = two(t, { direct: false, both: true });
  await after(500);
  assert.deepEqual([links[0].up(2), links[1].up(1)], [true, true]);
  const theirs = live().find(pc => pc.config.iceServers?.length);
  assert.deepEqual([theirs.config.iceServers[0].username, theirs.relayed], ['u', false], 'a direct one stays possible');
});

test('both ways at once come to nothing: over the relay alone, from both sides', async t => {
  const after = clock(t), { links, live, world } = two(t, { direct: false, both: true, relay: false });
  await after(1500);
  world.relay = true;
  assert.deepEqual([links[0].up(2), live().some(pc => pc.relayed)], [false, false]);
  await after(6000);
  assert.deepEqual([links[0].up(2), live().filter(pc => pc.relayed).length], [true, 2]);
});

test('who does not look for a direct way beside the relay gets the whole time for one', async t => {
  const after = clock(t), { links } = two(t, { direct: false, can: () => null });
  await after(7000);
  assert.equal(links[0].limits(2), null);
  await after(2500);
  assert.deepEqual([links[0].up(2), links[0].limits(2)], [true, ALLOW]);
});

test('an app that offers: asked for a direct link beside the relay, and taken from here', async t => {
  let app = null;
  const after = clock(t), { links, rooms, world, said } = two(t, { direct: false, can: id => id === 1 ? 'punch' : null });
  await after(3500);
  assert.deepEqual([links[1].up(1), links[1].limits(1)], [true, ALLOW]);
  world.direct = true;
  rooms[0].addEventListener('signal', async ({ detail: { kind, payload } }) => {
    if (kind === 'm/x-answer') return app.setRemoteDescription({ type: 'answer', sdp: payload });
    if (kind !== 'm/x-offer' || payload) return;
    app = Object.assign(new RTCPeerConnection({}), { ontrack: () => {} });
    for (let i = 0; i < 3; i++) app.addTransceiver();
    app.chat = app.createDataChannel('chat');
    const alive = setInterval(() => app.chat.readyState === 'open' && app.chat.send('ka'), 1000);
    t.after(() => clearInterval(alive));
    await app.setLocalDescription({ type: 'offer', ...await app.createOffer() });
    rooms[1].emit('signal', { from: 1, kind: 'm/x-offer', payload: app.localDescription.sdp });
  });
  await after(3000);
  assert.ok(app, 'asked for at once');
  assert.deepEqual(links[1].limits(1), ALLOW, 'not before it held for a while');
  await after(12_000);
  assert.deepEqual([links[1].limits(1), app.chat.other.sent.includes('x-go')], [null, true]);
  assert.ok(!said.some(([id, kind]) => id === 2 && kind === 'm/x-end'));
});

test('a relay that takes no voice gets none', async t => {
  const after = clock(t), { links, live, rooms } = two(t, { direct: false, order: 'turn_first' });
  links.forEach(l => l.setMic('mic'));
  await after(500);
  assert.deepEqual([links[0].up(2), mics(live())], [true, ['mic', 'mic']], 'at once');
  rooms[0].emit('relay', { rules: rules({ allow: { chat: true }, level: 'limited' }), login: null });
  assert.deepEqual(mics(live()).filter(m => m === null).length, 1);
});

test('back to a direct link: the voice goes over one of the two, and the old one until the proof', async t => {
  const after = clock(t), { world, links, live, heard } = two(t, { direct: false });
  links.forEach((l, i) => l.setMic(`mic ${i}`));
  await after(22_000);
  await after(11 * MINUTE);
  assert.deepEqual([live().length, links[0].limits(2)], [2, ALLOW], 'a try that comes to nothing changes nothing');
  world.direct = true;
  await after(8 * MINUTE);
  // Until it is found and has settled; not proven yet.
  for (let i = 0; i < 3000 && !links[0].moving(2); i++) await after(100);
  const [oldA, oldB, newA, newB] = live();
  assert.deepEqual([oldA.relayed, oldB.relayed, newA.relayed, newB.relayed], [true, true, false, false]);
  assert.deepEqual([links[0].moving(2), links[1].moving(1)], [true, true]);
  assert.deepEqual(heard.map(h => h.slice(-2)), [['closed moved', 'open moved'], ['closed moved', 'open moved']]);
  assert.deepEqual([mics([oldA, oldB]).sort(), mics([newA, newB])], [['mic 0', 'mic 1'], [null, null]]);
  assert.equal(links[0].voices(2).length, 1, 'nothing of who is not proven is played');
  assert.notEqual(links[0].outward(2), null, 'our stream still goes over the relay');
  links[0].prove(2);
  links[1].prove(1);
  assert.deepEqual([mics([oldA, oldB]), mics([newA, newB]).sort()], [[null, null], ['mic 0', 'mic 1']]);
  assert.equal(links[0].voices(2).length, 2, 'theirs may still come on the old one');
  await after(3000);
  assert.deepEqual([live().length, links[0].limits(2), links[0].voices(2).length], [2, null, 1]);
  assert.equal(links[0].outward(2), null);
});

test('not proven on the direct link: it is not kept', async t => {
  const after = clock(t), { world, links, live, heard } = two(t, { direct: false });
  await after(22_000);
  world.direct = true;
  await after(10 * MINUTE + 25_000);
  await after(16_000);
  assert.ok(heard[0].includes('open moved'));
  assert.deepEqual([links[0].moving(2), links[0].limits(2), live().map(pc => pc.relayed)], [false, ALLOW, [true, true]]);
});

test('nothing is played of a direct link that never proves whose it is', async t => {
  const after = clock(t), { world, rooms, links } = two(t, { direct: false });
  await after(22_000);
  world.direct = true;
  for (let i = 0; i < 12_000 && !links[1].moving(1); i++) await after(100);
  assert.equal(links[1].moving(1), true);
  // Whoever is in between keeps the link and does not make it anew.
  links[0].prove(2);
  rooms[0].emit = () => {};
  await after(17_000);
  assert.deepEqual([links[1].moving(1), links[1].up(1)], [false, true]);
  assert.deepEqual([links[1].voices(1), ...['voice', 'video', 'sound'].map(what => links[1].track(1, what))], [[], null, null, null]);
});

test('a relay that does not work: directly', async t => {
  const after = clock(t), { world, links } = two(t, { order: 'turn_first' });
  world.relay = false;
  await after(50_000);
  assert.deepEqual([links[0].up(2), links[0].limits(2)], [true, null]);
});

test('both see the link break: one new link comes of it', async t => {
  const after = clock(t), { said, live, links } = two(t);
  await after(500);
  assert.equal(links[0].up(2), true);
  for (const pc of live()) pc.channels.forEach(c => { c.other = { readyState: 'closed' }; });
  said.length = 0;
  await after(10_000);
  assert.deepEqual([links[0].up(2), ...['m/offer', 'm/hi'].map(kind => said.filter(s => s[0] === 1 && s[1] === kind).length)], [true, 1, 1]);
});

test('the one who does not offer saw first that the link did not come up', async t => {
  const after = clock(t), { said, rooms, links } = two(t, { direct: false });
  await after(4000);
  rooms[0].emit('signal', { from: 2, kind: 'm/hi', payload: 'again' });
  await after(1000);
  assert.deepEqual([links[0].up(2), links[0].limits(2), said.some(s => s[1] === 'm/relay')], [true, ALLOW, true]);
});

test('a pair with no way at all is tried less and less often, and at once when there is news', async t => {
  const after = clock(t), { world, rooms, links, said, live } = two(t, { direct: false });
  world.rules = null;
  rooms.forEach(room => room.emit('relay', { rules: null, login: null }));
  // Whoever is slower makes no link of its own meanwhile.
  await after(10 * MINUTE);
  const made = said.filter(s => s[1] === 'm/offer').length;
  assert.ok(made >= 5 && made <= 9, `${made} connections in 10 minutes`);
  world.direct = true;
  rooms.forEach((room, i) => room.emit('welcome', { peers: [{ id: 2 - i }], relay: null }));
  await after(22_000);
  assert.deepEqual([links[0].up(2), links[1].up(1), live().length], [true, true, 2]);
});

test('the relay comes while a pair waits for its next try: over it at once', async t => {
  const after = clock(t), { world, rooms, links } = two(t, { direct: false });
  world.rules = null;
  rooms.forEach(room => room.emit('relay', { rules: null, login: null }));
  await after(5 * MINUTE);
  assert.equal(links[0].up(2), false);
  world.rules = rules();
  rooms.forEach(room => room.emit('relay', { rules: world.rules, login: null }));
  await after(22_000);
  assert.deepEqual([links[0].up(2), links[0].limits(2)], [true, ALLOW]);
});

test('a first link over the relay that does not open costs seconds, not a minute', async t => {
  const after = clock(t), { world, links } = two(t, { direct: false });
  world.relay = false;
  await after(12_000);
  world.relay = true;
  await after(17_000);
  assert.deepEqual([links[0].up(2), links[0].limits(2)], [true, ALLOW]);
});

test('no login for the relay: a direct link keeps its whole time', async t => {
  const after = clock(t), { rooms, live } = two(t, { direct: false });
  rooms.forEach(room => { room.send = () => {}; });
  await after(500);
  const first = live();
  await after(18_000);
  assert.deepEqual(live(), first);
});

test('waits before a next try, as the app\u2019s', () => {
  assert.deepEqual([1, 2, 3, 4, 5, 6, 7, 50].map(n => retryWait(n) / 1000), [0, 15, 30, 60, 120, 240, 300, 300]);
});

test('a file that comes is a sign of life', async t => {
  const after = clock(t), { live, links, said } = two(t);
  await after(500);
  said.length = 0;
  // The keepalives wait behind it.
  for (const pc of live()) pc.channels[0].other = { readyState: 'closed' };
  for (let i = 0; i < 12; i++) {
    for (const pc of live()) pc.channels[1].send('piece');
    await after(1000);
  }
  assert.deepEqual([links[0].up(2), said], [true, []]);
});

test('the traffic ran out: the links on the relay leave it, and it is said who is out of reach', async t => {
  const after = clock(t), { world, links, rooms, live, heard } = two(t, { direct: false });
  await after(22_000);
  world.rules = rules({ allow: {}, level: 'off' });
  rooms.forEach(room => room.emit('relay', { rules: world.rules, login: null }));
  await after(500);
  assert.deepEqual([links[0].up(2), live().some(pc => pc.relayed), heard[0].includes('relay-level')], [false, false, true]);
  await after(21_000);
  assert.deepEqual(links.map(l => l.missed), [[2], [1]]);
  world.direct = true;
  // The second in a row is 15 s after the first.
  await after(36_000);
  assert.deepEqual([links[0].up(2), links[0].missed], [true, []]);
});
