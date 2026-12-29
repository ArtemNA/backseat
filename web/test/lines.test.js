import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import { dial } from '../src/lines.js';
import { Room } from '../src/room.js';

const HELLO = '{"type":"many"}';
const later = () => new Promise(done => setImmediate(done));

class FakeSocket {
  static OPEN = 1;
  static made = [];
  readyState = 0;
  sent = [];
  constructor(url) { this.url = url; FakeSocket.made.push(this); }
  send(text) { assert.equal(this.readyState, 1, 'as a browser: not before it is open'); this.sent.push(text); }
  close() { this.readyState = 2; }
  open() { this.readyState = 1; this.onopen(); }
  say(text) { this.onmessage({ data: text }); }
  end() { this.readyState = 3; this.onclose(); }
}

let servers = 0;
/** `dial` to a server not seen before, and what happens on each line. */
function setup(t) {
  const before = globalThis.WebSocket, url = `wss://server${servers++}/ws`, said = [];
  globalThis.WebSocket = FakeSocket;
  FakeSocket.made = [];
  t.after(() => { globalThis.WebSocket = before; });
  const line = name => {
    const made = dial(url);
    made.onopen = () => said.push(`${name} open`);
    made.onmessage = e => said.push(`${name} ${e.data}`);
    made.onclose = () => said.push(`${name} closed`);
    return made;
  };
  return { url, line, said, take: () => said.splice(0), made: FakeSocket.made };
}

test('rooms share one connection; the first waits for nothing but it', async t => {
  const { url, line, take, made } = setup(t);
  const [a, b] = [line('a'), line('b')];
  assert.deepEqual(made.map(s => s.url), [`${url}?many=1`]);
  const [ws] = made;
  ws.open();
  assert.deepEqual([take(), a.readyState, b.readyState], [['a open'], 1, 0]);
  a.send('{"join":"A"}');
  ws.say(HELLO);
  assert.deepEqual(take(), ['b open']);
  b.send('{"join":"B"}');
  const c = line('c');
  assert.equal(c.readyState, 0, 'its owner listens first');
  await later();
  assert.deepEqual(take(), ['c open']);
  c.send('{"join":"C"}');
  assert.deepEqual(ws.sent, ['{"join":"A"}', '1 {"join":"B"}', '2 {"join":"C"}']);
  for (const text of ['2 {"c":1}', '{"a":" 1 {}"}', '1 {"b":1}', '9 {"nobody":1}']) ws.say(text);
  assert.deepEqual(take(), ['c {"c":1}', 'a {"a":" 1 {}"}', 'b {"b":1}']);
  assert.equal(made.length, 1);
  ws.end();
  assert.deepEqual([take(), a.readyState], [['a closed', 'b closed', 'c closed'], 3]);
  line('d');
  assert.equal(made.length, 2, 'a new one after a break');
});

test('a line closes alone, from here or from there, and the connection with the last', async t => {
  const { line, take, made } = setup(t);
  const [a, b, c] = ['a', 'b', 'c'].map(line), [ws] = made;
  ws.open();
  ws.say(HELLO);
  take();
  a.close();
  a.close();
  assert.equal(a.readyState, 2);
  await later();
  ws.say('1');
  assert.deepEqual([take(), ws.sent, ws.readyState], [['a closed', 'b closed'], ['0'], 1]);
  c.close();
  assert.equal(ws.readyState, 2);
  line('d');
  assert.equal(made.length, 2, 'none joins one that is closing');
});

test('one left before the server said anything is closed there once it can be', t => {
  const { line, made } = setup(t);
  const [a, , c] = ['a', 'b', 'c'].map(line), [ws] = made;
  ws.open();
  a.close();
  c.close();
  ws.say(HELLO);
  assert.deepEqual(ws.sent, ['0']);
});

test('to an older server each room has a connection of its own', async t => {
  const { url, line, take, made } = setup(t);
  const [a, b, c] = ['a', 'b', 'c'].map(line);
  made[0].open();
  a.send('A');
  made[0].say('{"type":"welcome"}');
  assert.deepEqual(made.slice(1).map(s => s.url), [url, url]);
  assert.deepEqual(take(), ['a open', 'a {"type":"welcome"}']);
  made[1].open();
  b.send('B');
  made[1].say('{"b":1}');
  assert.deepEqual([made[1].sent, take()], [['B'], ['b open', 'b {"b":1}']], 'as it is, with no number');
  made[0].say('{"a":1}');
  made[0].end();
  assert.deepEqual([take(), b.readyState, c.readyState], [['a {"a":1}', 'a closed'], 1, 0], 'the others go on');
  // Known now: nobody waits for another any more.
  line('d');
  line('e');
  assert.equal(made.length, 5);
  made[4].open();
  // Updated meanwhile.
  made[4].say(HELLO);
  line('f');
  line('g');
  assert.equal(made.length, 6);
});

test('no more rooms on one connection than the server takes', t => {
  const { line, made } = setup(t);
  for (let i = 0; i < 33; i++) line(i);
  assert.equal(made.length, 2);
});

test('rooms all come back over one connection, each to its own place', t => {
  const { url, made } = setup(t);
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  const rooms = ['A', 'B', 'C'].map(room => new Room(url, { room, name: 'me' }));
  const come = ws => { ws.open(); ws.say(HELLO); };
  come(made[0]);
  rooms.forEach((_, n) => made[0].say(`${n || ''} {"type":"welcome","id":${n + 5},"peers":[],"token":"t${n}"}`.trim()));
  assert.deepEqual(rooms.map(r => r.id), [5, 6, 7]);
  made[0].end();
  t.mock.timers.tick(500);
  assert.equal(made.length, 2);
  come(made[1]);
  assert.deepEqual(made[1].sent.map(s => JSON.parse(s.slice(s.indexOf('{')))).map(m => [m.room, m.resume.token]), [['A', 't0'], ['B', 't1'], ['C', 't2']]);
  rooms[0].leave();
  assert.deepEqual(made[1].sent.slice(-2), ['{"type":"leave"}', '0']);
  assert.equal(rooms[1].send({ type: 'x' }), true);
  for (const r of rooms) r.leave();
  assert.equal(made[1].readyState, 2);
  t.mock.timers.tick(60_000);
  assert.equal(made.length, 2);
});

/** Runs early.js as the page does, with what the browser kept. */
function early({ servers, starts = [] }) {
  const code = readFileSync(new URL('../src/early.js', import.meta.url), 'utf8');
  const store = values => ({ getItem: name => JSON.stringify(values[name] ?? null) });
  const page = { WebSocket: FakeSocket, URL, localStorage: store({ servers }), sessionStorage: store({ starts }), Date, JSON, Map };
  page.globalThis = page;
  vm.runInNewContext(code, page);
  globalThis.early = page.early;
}

test('a connection begun before the page was loaded is taken, with what it said', async t => {
  const { url, line, take, made } = setup(t);
  t.after(() => { delete globalThis.early; });
  early({ servers: [url, 'not an address'] });
  assert.deepEqual(made.map(s => s.url), [`${url}?many=1`]);
  made[0].readyState = 1;
  made[0].say(HELLO);
  const a = line('a');
  line('b');
  assert.deepEqual(take(), []);
  await later();
  assert.deepEqual(take(), ['a open', 'b open']);
  a.send('A');
  made[0].say('1 {"b":1}');
  assert.deepEqual([made.length, made[0].sent, take()], [1, ['A'], ['b {"b":1}']]);
  made[0].end();
  line('c');
  assert.equal(made.length, 2, 'taken once');
});

test('one on its way is waited for, and one that broke meanwhile is not taken', t => {
  const { url, line, take, made } = setup(t);
  t.after(() => { delete globalThis.early; });
  early({ servers: [url] });
  line('a');
  made[0].open();
  assert.deepEqual([made.length, take()], [1, ['a open']]);
  const other = setup(t);
  early({ servers: [other.url] });
  other.made[0].readyState = 3;
  other.line('b');
  assert.equal(other.made.length, 2);
});

test('nothing is begun for a page that starts again and again', t => {
  const { url, made } = setup(t);
  t.after(() => { delete globalThis.early; });
  early({ servers: [url], starts: [1, 2, 3].map(n => Date.now() - n) });
  assert.equal(made.length, 0);
});
