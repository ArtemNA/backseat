import test from 'node:test';
import assert from 'node:assert/strict';
import { another, forget } from '../src/group.js';
import { Room } from '../src/room.js';

const OURS = 'wss://streamer-signaling.onrender.com/ws', B = 'wss://b.example/ws', C = 'wss://c.example/ws';

class FakeSocket {
  static OPEN = 1;
  static made = [];
  readyState = 0;
  sent = [];
  constructor(url) { this.url = url.replace('?many=1', ''); FakeSocket.made.push(this); }
  send(text) { this.sent.push(JSON.parse(text)); }
  close() { if (this.readyState !== 3) { this.readyState = 3; this.onclose?.(); } }
  open() { this.readyState = 1; this.onopen(); }
  say(message) { this.onmessage({ data: JSON.stringify(message) }); }
}

function setup(t, url = OURS, kept = {}, code = 'R') {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'] });
  const before = [globalThis.WebSocket, globalThis.localStorage];
  globalThis.WebSocket = FakeSocket;
  Object.defineProperty(globalThis, 'localStorage', { value: { getItem: k => kept[k] ?? null, setItem: (k, v) => { kept[k] = v; } }, configurable: true, writable: true });
  t.after(() => { [globalThis.WebSocket, globalThis.localStorage] = before; forget(); });
  forget();
  FakeSocket.made = [];
  const events = [];
  const enter = () => {
    const room = new Room(url, { room: code, name: 'phone' });
    for (const type of ['welcome', 'left', 'error', 'down']) room.addEventListener(type, e => events.push(type === 'welcome' ? [type, e.detail.id, e.detail.resumed] : [type, e.detail]));
    return room;
  };
  return { kept, events, enter, room: enter(), last: () => FakeSocket.made.at(-1) };
}
const welcome = (id, others = []) => ({ type: 'welcome', id, room: 'R', peers: [{ id: 2, name: 'Ann' }], token: 'x', others });

test('goes where our server sends it, and on to the next as that one dies', t => {
  const { kept, events, enter, room, last } = setup(t);
  last().open();
  assert.deepEqual(last().sent[0].tried, []);
  last().say({ type: 'moved', to: B });
  assert.equal(last().url, B);
  last().open();
  last().say(welcome(5, [C, OURS]));
  assert.equal(room.url, B);
  // It dies: tried once more, then the next one, which hears who did not answer.
  last().close();
  t.mock.timers.tick(500);
  assert.equal(last().url, B);
  last().close();
  assert.equal(last().url, C, 'at once');
  last().open();
  assert.deepEqual([last().sent[0].tried, last().sent[0].resume], [[B], { id: 5, token: 'x' }]);
  last().say(welcome(5, [OURS]));
  // Back home, with nobody told that anything happened.
  last().say({ type: 'moved', to: B });
  assert.equal(last().url, B);
  last().open();
  last().say(welcome(5, [C]));
  assert.deepEqual(events, [['welcome', 5, false], ['down', 500], ['welcome', 5, true], ['welcome', 5, true]]);
  room.leave();
  assert.deepEqual(last().sent.at(-1), { type: 'leave' });
  // The next start, with our server down: it hangs, and the others are asked.
  forget();
  assert.deepEqual(JSON.parse(kept.groups).others[OURS], [C, B]);
  const again = enter();
  assert.equal(last().url, OURS);
  t.mock.timers.tick(5000);
  assert.equal(last().url, C);
  again.leave();
});

test('who was sent to a server that did not answer goes back and says so', t => {
  const { room, last } = setup(t);
  last().open();
  last().say({ type: 'moved', to: B });
  last().close();
  assert.equal(last().url, OURS);
  last().open();
  assert.deepEqual(last().sent[0].tried, [B]);
  // It will not have us either: no going round, but asked again a little later.
  last().say({ type: 'moved', to: B });
  const n = FakeSocket.made.length;
  t.mock.timers.tick(499);
  assert.equal(FakeSocket.made.length, n);
  t.mock.timers.tick(1);
  assert.equal(FakeSocket.made.length, n + 1);
  room.leave();
});

test('a server that is not ours sends nobody on before the user agrees', t => {
  const { events, room, last, enter } = setup(t, C);
  last().open();
  last().say({ type: 'moved', to: B });
  assert.equal(last().url, C);
  assert.deepEqual(another(events.at(-1)[1]), { to: 'b.example', silent: false });
  // The room may come back: asked again, there.
  t.mock.timers.tick(500);
  assert.deepEqual([FakeSocket.made.length, last().url], [2, C]);
  room.agree();
  last().open();
  last().say({ type: 'moved', to: B });
  assert.equal(last().url, B);
  // From then on with no question; but never to a server with no encryption.
  forget();
  const other = enter();
  last().open();
  last().say({ type: 'moved', to: 'ws://b.example/ws' });
  assert.equal(last().url, C);
  assert.deepEqual(events.at(-1), ['down', 500]);
  other.leave();
  room.leave();
});

test('a server that is starting or going away is asked again, with no error shown', async t => {
  const { events, room, last } = setup(t);
  last().open();
  last().say({ type: 'error', message: 'the server is starting, try again' });
  await null;
  assert.deepEqual(events, [['down', 500]]);
  t.mock.timers.tick(500);
  last().open();
  last().say(welcome(5));
  assert.equal(events.at(-1)[0], 'welcome');
  room.leave();
});

test('a server that is not ours goes down: the user is asked, and it is tried on', t => {
  const { events, room, last } = setup(t, C);
  last().open();
  last().say(welcome(5, ['ws://open.example/ws', B]));
  last().close();
  // It says nothing at all, as one that lost its power: each try is over after 5 s.
  t.mock.timers.tick(500);
  t.mock.timers.tick(5000);
  assert.equal(events.filter(e => e[0] === 'error').length, 0);
  t.mock.timers.tick(1000);
  assert.equal(last().url, C);
  t.mock.timers.tick(5000);
  assert.deepEqual(another(events.at(-1)[1]), { to: 'b.example', silent: true });
  const n = FakeSocket.made.length;
  t.mock.timers.tick(5000);
  assert.deepEqual([FakeSocket.made.length, last().url], [n + 1, C]);
  // Agreed while it is tried: that one goes, and says nothing on the new one.
  const old = last();
  room.agree();
  assert.equal(last().url, B);
  assert.equal(old.readyState, 3);
  old.open();
  last().open();
  assert.deepEqual([old.sent.length, last().sent.length], [0, 1]);
  assert.deepEqual(last().sent[0].tried, [C]);
  last().say(welcome(5, []));
  assert.deepEqual(events.at(-1), ['welcome', 5, true]);
  assert.equal(events.filter(e => e[0] === 'error').length, 1);
  room.leave();
});

test('a server that is only starting is no reason to ask', t => {
  const { events, room, last } = setup(t, C);
  last().open();
  last().say(welcome(5, [B]));
  last().close();
  for (let i = 0; i < 8; i++) {
    t.mock.timers.tick(10_000);
    last().open();
    last().say({ type: 'error', message: 'the server is starting, try again' });
  }
  assert.equal(events.filter(e => e[0] === 'error').length, 0);
  room.leave();
});

test('a room of our own devices is gone to with no question', t => {
  const { room, last } = setup(t, C, {}, 'devices-GT7GSGEHZY96');
  last().open();
  last().say({ type: 'moved', to: B });
  assert.equal(last().url, B);
  last().open();
  last().say({ type: 'moved', to: 'ws://open.example/ws' });
  t.mock.timers.tick(500);
  assert.equal(last().url, C);
  room.leave();
});

test('a server that says no is not taken for a silent one', t => {
  const { kept, enter, room, last } = setup(t);
  last().open();
  last().say(welcome(5, [B]));
  room.leave();
  const again = enter();
  last().open();
  const n = FakeSocket.made.length;
  last().say({ type: 'error', message: 'wrong password' });
  t.mock.timers.tick(60_000);
  assert.equal(FakeSocket.made.length, n);
  assert.ok(kept.groups);
  again.leave();
});

test('one of a group that we may go to sends us on to a third', t => {
  const D = 'wss://d.example/ws';
  const { events, room, last } = setup(t);
  last().open();
  last().say(welcome(5, [B, D]));
  last().close();
  t.mock.timers.tick(500);
  last().close();
  assert.equal(last().url, B);
  last().open();
  last().say({ type: 'moved', to: D });
  assert.equal(last().url, D);
  assert.equal(events.filter(e => e[0] === 'error').length, 0);
  room.leave();
});

test('a server that says no, again and again, is not said to be silent', t => {
  const { events, room, last } = setup(t, C);
  last().open();
  last().say(welcome(5, [B]));
  for (let i = 0; i < 8; i++) {
    last().say({ type: 'error', message: 'temporary room ended' });
    last().close();
    t.mock.timers.tick(10_000);
    last().open();
  }
  assert.ok(events.filter(e => e[0] === 'error').every(e => e[1] === 'temporary room ended'));
  room.leave();
});
