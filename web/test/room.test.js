import test from 'node:test';
import assert from 'node:assert/strict';
import { ENDED, Room } from '../src/room.js';

/** Stands in for the server: what was sent, and a way to answer. */
class FakeSocket {
  static OPEN = 1;
  static made = [];
  readyState = 0;
  sent = [];
  constructor(url) { this.url = url; FakeSocket.made.push(this); }
  send(text) { this.sent.push(JSON.parse(text)); }
  close() { this.readyState = 3; this.onclose?.(); }
  open() { this.readyState = 1; this.onopen(); }
  say(message) { this.onmessage({ data: typeof message === 'string' ? message : JSON.stringify(message) }); }
}

const peer = (id, streaming = false) => ({ id, name: `p${id}`, streaming });

function setup(t, more = []) {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', ...more] });
  const before = globalThis.WebSocket;
  globalThis.WebSocket = FakeSocket;
  t.after(() => { globalThis.WebSocket = before; });
  FakeSocket.made = [];
  const room = new Room('ws://server/ws', { room: 'R', name: 'phone' });
  const events = [];
  for (const type of ['welcome', 'peer', 'left', 'signal', 'error', 'down']) room.addEventListener(type, e => events.push([type, e.detail]));
  return { room, events, socket: () => FakeSocket.made.at(-1) };
}

test('joins, says it is alive each second, and follows who is here', t => {
  const { room, events, socket } = setup(t);
  assert.equal(room.signal(2, 'm/v', '2'), false, 'nothing goes before the connection is up');
  socket().open();
  assert.deepEqual(socket().sent, [{ type: 'join', room: 'R', name: 'phone', hidden: false, tried: [] }]);
  t.mock.timers.tick(2000);
  assert.deepEqual(socket().sent.slice(1), [{ type: 'alive' }, { type: 'alive' }]);
  socket().say({ type: 'welcome', id: 5, room: 'R', peers: [peer(2), peer(5)], token: 'x' });
  assert.deepEqual([...room.peers.keys()], [2], 'not itself');
  socket().say({ type: 'peer_joined', peer: peer(7) });
  socket().say({ type: 'peer_updated', peer: peer(7, true) });
  assert.equal(room.peers.get(7).streaming, true);
  socket().say({ type: 'peer_left', id: 2 });
  socket().say('not json');
  socket().say({ type: 'something_newer' });
  assert.deepEqual([...room.peers.keys()], [7]);
  assert.deepEqual(events.map(e => e[0]), ['welcome', 'peer', 'peer', 'left']);
  room.leave();
});

test('a room that ends has nobody in it, and opens again as for one who is new', t => {
  const { room, events, socket } = setup(t);
  room.addEventListener('ended', () => events.push(['ended']));
  socket().open();
  socket().say({ type: 'welcome', id: 5, room: 'R', peers: [peer(2), peer(3)], token: 'secret' });
  socket().say({ type: 'error', message: ENDED });
  assert.deepEqual(events.slice(1), [['ended'], ['left', 2], ['left', 3], ['error', ENDED]]);
  assert.deepEqual([room.id, room.place, room.peers.size], [null, null, 0]);
  socket().close();
  t.mock.timers.tick(500);
  socket().open();
  assert.equal(socket().sent[0].resume, undefined);
  socket().say({ type: 'error', message: ENDED });
  assert.equal(events.filter(e => e[0] === 'ended').length, 1, 'told once');
  room.leave();
});

test('takes its place back after a break; who left meanwhile is said to have left', t => {
  const { room, events, socket } = setup(t);
  socket().open();
  socket().say({ type: 'welcome', id: 5, room: 'R', peers: [peer(2), peer(3)], token: 'secret' });
  socket().close();
  assert.deepEqual(events.at(-1), ['down', 500]);
  t.mock.timers.tick(500);
  assert.equal(FakeSocket.made.length, 2);
  socket().open();
  assert.deepEqual(socket().sent[0].resume, { id: 5, token: 'secret' });
  socket().say({ type: 'welcome', id: 5, room: 'R', peers: [peer(3)], token: 'secret2' });
  assert.deepEqual(events.slice(-2).map(([type, d]) => [type, d.resumed ?? d]), [['left', 2], ['welcome', true]]);
  room.leave();
});

test('a room only the apps use: our rooms of now are named each time', t => {
  setup(t);
  let ours = ['A'];
  const room = new Room('ws://server/ws', { room: 'devices-X', name: 'device', pass: () => ours });
  const socket = () => FakeSocket.made.at(-1);
  socket().open();
  assert.deepEqual(socket().sent[0], { type: 'join', room: 'devices-X', name: 'device', hidden: false, tried: [], pass: ['A'] });
  socket().say({ type: 'welcome', id: 5, room: 'devices-X', peers: [], token: 't' });
  ours = ['B'];
  socket().close();
  t.mock.timers.tick(500);
  socket().open();
  assert.deepEqual(socket().sent[0], { type: 'join', room: 'devices-X', name: 'device', hidden: false, tried: [], resume: { id: 5, token: 't' }, back: {}, pass: ['B'] });
  room.leave();
});

test('a place lost for good: everyone from before is gone, those here are new', t => {
  const { room, events, socket } = setup(t);
  socket().open();
  socket().say({ type: 'welcome', id: 5, room: 'R', peers: [peer(2)], token: 'a' });
  socket().close();
  t.mock.timers.tick(500);
  socket().open();
  socket().say({ type: 'welcome', id: 9, room: 'R', peers: [peer(2)], token: 'b' });
  assert.deepEqual(events.slice(-2).map(([type, d]) => [type, d.resumed ?? d]), [['left', 2], ['welcome', false]]);
  assert.deepEqual([room.id, ...room.peers.keys()], [9, 2]);
  room.leave();
});

test('waits longer each time, and not at all after leaving', t => {
  const { room, events, socket } = setup(t);
  for (const wait of [500, 1000, 2000, 5000, 10000, 10000]) {
    socket().close();
    assert.deepEqual(events.at(-1), ['down', wait]);
    t.mock.timers.tick(wait);
  }
  const made = FakeSocket.made.length;
  socket().open();
  room.leave();
  assert.deepEqual(socket().sent.at(-1), { type: 'leave' });
  t.mock.timers.tick(60000);
  assert.equal(FakeSocket.made.length, made);
});

test('left with the page and come back to: in as someone new, once', t => {
  const { room, events, socket } = setup(t);
  socket().open();
  socket().say({ type: 'welcome', id: 5, room: 'R', peers: [peer(2)], token: 'secret' });
  const old = socket(), closed = old.onclose;
  old.onclose = null;
  room.pause();
  room.pause();
  assert.deepEqual(old.sent.filter(m => m.type === 'leave').length, 1);
  t.mock.timers.tick(60_000);
  assert.equal(FakeSocket.made.length, 1, 'nothing while away');
  room.again();
  closed();
  room.again();
  t.mock.timers.tick(500);
  assert.equal(FakeSocket.made.length, 2);
  socket().open();
  assert.deepEqual(socket().sent, [{ type: 'join', room: 'R', name: 'phone', hidden: false, tried: [] }], 'not to the place it gave up');
  socket().say({ type: 'welcome', id: 9, room: 'R', peers: [peer(2)], token: 'new' });
  assert.deepEqual(events.slice(-2).map(e => e[0]), ['left', 'welcome']);
  t.mock.timers.tick(60_000);
  assert.equal(FakeSocket.made.length, 2);
  room.leave();
});

test('one that is let in and lost again and again asks less and less often', t => {
  const { room, events, socket } = setup(t);
  for (let i = 0; i < 6; i++) {
    socket().open();
    socket().say({ type: 'welcome', id: 5, room: 'R', peers: [], token: 'x' });
    socket().close();
    t.mock.timers.tick(10_000);
  }
  assert.deepEqual(events.filter(e => e[0] === 'down').map(e => e[1]), [500, 1000, 2000, 5000, 10000, 10000]);
  room.leave();
});

test('an address the page may not ask is refused, and the page goes on', async t => {
  const { events } = setup(t);
  globalThis.WebSocket = class { static OPEN = 1; constructor() { throw new Error('insecure'); } };
  const room = new Room('ws://192.168.1.2/ws', { room: 'R', name: 'phone' });
  room.addEventListener('error', e => events.push(['error', e.detail]));
  assert.equal(room.send({}), false);
  await null;
  assert.deepEqual(events, [['error', 'insecure']]);
  t.mock.timers.tick(60_000);
  room.leave();
  assert.equal(events.length, 1, 'not tried again');
});

test('who asks for our stream, and who no more', t => {
  const { room, socket } = setup(t);
  const asked = [];
  for (const type of ['subscribe', 'unsubscribe']) room.addEventListener(type, e => asked.push([type, e.detail]));
  socket().open();
  socket().say({ type: 'subscribe_request', viewer: 7, quality: '720p30 2000' });
  socket().say({ type: 'subscribe_request', viewer: 8 });
  socket().say({ type: 'unsubscribe_request', viewer: 7 });
  assert.deepEqual(asked, [['subscribe', { viewer: 7, quality: '720p30 2000' }], ['subscribe', { viewer: 8, quality: null }], ['unsubscribe', { viewer: 7 }]]);
  room.leave();
});

test('hidden, it is gone for an older app and there for the others', t => {
  const { room, events, socket } = setup(t), knows = id => ({ ...peer(id), meets_hidden: true });
  socket().open();
  socket().say({ type: 'welcome', id: 5, room: 'R', peers: [peer(2), knows(3)], token: 'x', can_hide: true });
  room.setHidden(true);
  assert.deepEqual(socket().sent.at(-1), { type: 'set_hidden', hidden: true });
  assert.deepEqual(events.at(-1), ['left', 2]);
  assert.deepEqual([...room.peers.keys()], [2, 3], 'still in the list for us');
  assert.deepEqual([room.signal(2, 'm/v'), room.signal(3, 'm/v')], [false, true]);
  for (const from of [2, 3]) socket().say({ type: 'signal', from, kind: 'c/hi', payload: '' });
  assert.deepEqual(events.filter(e => e[0] === 'signal').map(e => e[1].from), [3], 'one that was on its way as we hid');
  const before = events.length;
  socket().say({ type: 'peer_joined', peer: peer(7) });
  assert.equal(events.length, before, 'nothing to greet');
  socket().say({ type: 'peer_joined', peer: knows(8) });
  assert.deepEqual(events.at(-1)[1].id, 8);
  // Taken back after a break: still hidden, and nobody is greeted who may not know of us.
  socket().close();
  t.mock.timers.tick(500);
  socket().open();
  assert.equal(socket().sent[0].hidden, true);
  socket().say({ type: 'welcome', id: 5, room: 'R', peers: [peer(2), knows(3)], token: 'x', can_hide: true });
  assert.deepEqual(events.at(-1)[1].peers.map(p => p.id), [3]);
  room.setHidden(false);
  assert.deepEqual(events.filter(e => e[0] === 'peer').at(-1)[1].id, 2, 'as if they had just come');
  room.leave();
});

test('on a server that cannot hide, one is seen, and hides once it can', t => {
  const { room, socket } = setup(t);
  socket().open();
  socket().say({ type: 'welcome', id: 5, room: 'R', peers: [peer(2)], token: 'x' });
  room.setHidden(true);
  assert.deepEqual([room.hidden, room.canHide, room.signal(2, 'm/v')], [false, false, true]);
  assert.ok(!socket().sent.some(m => m.type === 'set_hidden'));
  socket().close();
  t.mock.timers.tick(500);
  socket().open();
  socket().say({ type: 'welcome', id: 5, room: 'R', peers: [peer(2)], token: 'x', can_hide: true });
  assert.equal(room.hidden, true);
  room.leave();
});

test('asked to hide before the server answered, it is not taken for hidden', t => {
  const { room, socket } = setup(t);
  socket().open();
  room.setHidden(true);
  socket().say({ type: 'welcome', id: 5, room: 'R', peers: [peer(2)], token: 'x', can_hide: true });
  assert.deepEqual(socket().sent.filter(m => 'hidden' in m).map(m => m.hidden), [false, true], 'the server is told');
  assert.equal(room.hidden, true);
  room.leave();
});

test('after a good connection the first try is at once, and a person who is back waits for none', t => {
  const { room, events, socket } = setup(t, ['Date']);
  const downs = () => events.filter(e => e[0] === 'down').map(e => e[1]);
  socket().open();
  socket().say({ type: 'welcome', id: 5, room: 'R', peers: [], token: 'x' });
  t.mock.timers.tick(30_000);
  socket().close();
  t.mock.timers.tick(0);
  assert.equal(FakeSocket.made.length, 2);
  for (const wait of [500, 1000, 2000]) {
    socket().close();
    if (wait < 2000) t.mock.timers.tick(wait);
  }
  assert.deepEqual(downs(), [0, 500, 1000, 2000]);
  const made = FakeSocket.made.length;
  room.hurry();
  assert.equal(FakeSocket.made.length, made + 1);
  room.hurry();
  t.mock.timers.tick(60_000);
  assert.equal(FakeSocket.made.length, made + 1, 'one try, not two');
  room.pause();
  room.hurry();
  assert.equal(FakeSocket.made.length, made + 1, 'not while the page is left');
  room.leave();
});

/** A server that went down has let us in again under the same id, and knows of `peers` only. */
function restored(t, { socket }, peers, more = {}) {
  socket().close();
  t.mock.timers.tick(10_000);
  socket().open();
  socket().say({ type: 'welcome', id: 5, room: 'R', peers, token: 'secret', restored: true, ...more });
}

test('after the server went down, who is not back yet is still here, for a minute', t => {
  const all = setup(t), { room, events, socket } = all;
  room.addEventListener('back', e => events.push(['back', e.detail]));
  socket().open();
  socket().say({ type: 'welcome', id: 5, room: 'R', peers: [peer(2, true), peer(3), peer(4)], token: 'secret' });
  events.length = 0;
  restored(t, all, [peer(3)]);
  assert.deepEqual(events.map(e => e[0]), ['down', 'welcome'], 'nobody left');
  assert.deepEqual(events[1][1].peers.map(p => p.id), [3], 'to greet');
  assert.deepEqual([...room.peers.keys()].sort(), [2, 3, 4]);
  assert.equal(room.peers.get(2).streaming, true);
  assert.deepEqual([room.signal(2, 'c/hi'), room.signal(3, 'c/hi')], [false, true], 'there is nobody to hear it');
  socket().say({ type: 'peer_joined', peer: peer(2, true) });
  assert.deepEqual(events.slice(2), [['peer', peer(2, true)], ['back', 2]]);
  assert.equal(room.signal(2, 'c/hi'), true);
  t.mock.timers.tick(59_000);
  // Down again before all were back: they get their minute anew.
  socket().close();
  t.mock.timers.tick(500);
  t.mock.timers.tick(120_000);
  assert.ok(room.peers.has(4), 'nobody can come back with no server');
  socket().open();
  socket().say({ type: 'welcome', id: 5, room: 'R', peers: [peer(2, true), peer(3)], token: 'secret' });
  t.mock.timers.tick(59_000);
  assert.ok(room.peers.has(4));
  events.length = 0;
  t.mock.timers.tick(1_000);
  assert.deepEqual([events, room.peers.has(4)], [[['left', 4]], false]);
  socket().say({ type: 'peer_joined', peer: peer(4) });
  assert.deepEqual(events.slice(1), [['peer', peer(4)]], 'someone new then');
  room.leave();
});

test('what its place was like is said on the way back, as the server knew it', t => {
  const { room, socket } = setup(t);
  const again = () => {
    socket().close();
    t.mock.timers.tick(10_000);
    socket().open();
    return socket().sent[0].back;
  };
  const welcome = (id, peers) => socket().say({ type: 'welcome', id, room: 'R', peers, token: 'secret' });
  socket().open();
  welcome(5, [peer(2, true), peer(3, true), peer(4, true)]);
  assert.deepEqual(again(), {});
  welcome(5, [peer(2, true), peer(3, true), peer(4, true)]);
  room.send({ type: 'set_streaming', streaming: true });
  room.send({ type: 'relay' });
  socket().close();
  room.send({ type: 'set_streaming', streaming: false });
  assert.deepEqual(again(), { streaming: true, relay: true }, 'the last word did not get there');
  welcome(9, [peer(2, true)]);
  assert.deepEqual(again(), {}, 'a new place');
  room.leave();
});
