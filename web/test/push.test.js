import test from 'node:test';
import assert from 'node:assert/strict';
import { authorization, encrypt, sender, toBytes, toText } from '../src/push.js';
import { after, messages, read, shown } from '../src/pushed.js';
import { STRINGS } from '../src/strings.js';
import { newProfile } from '../src/profile.js';
import { loadEngine } from './engine.js';

const engine = await loadEngine('push');
const engines = [engine, await loadEngine('phone')];
const skip = engine ? false : 'web/build.sh was not run';

// RFC 8291, appendix A.
const OWN = 'yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw';
const POINT = 'BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8';
const PHONE = { p256dh: 'BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4', auth: 'BTBZMqHH6r4Tts7J_aSIgg' };
const TO = { ...PHONE, endpoint: 'https://web.push.apple.com/x', vapid: toText([...toBytes(OWN), ...toBytes(POINT)]) };

const curve = { namedCurve: 'P-256' };
const jwk = () => ({ kty: 'EC', crv: 'P-256', d: OWN, x: toText(toBytes(POINT).slice(1, 33)), y: toText(toBytes(POINT).slice(33)) });

test('a notification is encrypted as RFC 8291 says', async () => {
  const own = {
    privateKey: await crypto.subtle.importKey('jwk', jwk(), { name: 'ECDH', ...curve }, false, ['deriveBits']),
    publicKey: await crypto.subtle.importKey('raw', toBytes(POINT), { name: 'ECDH', ...curve }, true, []),
  };
  const body = await encrypt(PHONE, new TextEncoder().encode('When I grow up, I want to be a watermelon'), own, toBytes('DGv6ra1nlYgDCS1FRnbzlw'));
  assert.equal(toText(body), 'DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN');
});

test('the header is signed for that service with the phone\u2019s key', async () => {
  const [, head, claims, sig, k] = (await authorization(TO, 1_000_000)).match(/^vapid t=([^.]+)\.([^.]+)\.([^,]+), k=(.+)$/);
  assert.equal(k, POINT);
  assert.deepEqual(JSON.parse(Buffer.from(claims, 'base64url')), { aud: 'https://web.push.apple.com', exp: 4600, sub: 'https://github.com/ArtemNA/backseat' });
  const key = await crypto.subtle.importKey('raw', toBytes(k), { name: 'ECDSA', ...curve }, false, ['verify']);
  assert.ok(await crypto.subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, key, toBytes(sig), new TextEncoder().encode(`${head}.${claims}`)));
});

test('the server gets it as from a member, and its refusals are for later', async t => {
  const asked = [];
  let answer = () => Response.json({ status: 201, retry_after: null });
  t.mock.method(globalThis, 'fetch', async (url, options) => { asked.push([String(url), options]); return answer(); });
  const room = { place: null, url: 'wss://example.com/ws' };
  const send = sender(room);
  const job = { to: TO, body: toText([1, 2, 3]), ttl: 60 };
  assert.deepEqual(await send(job), { status: 0 }, 'not in the room');
  room.place = { id: 7, token: 't' };
  assert.deepEqual(await send(job), { status: 201, retryAfter: undefined });
  const [[url, { body, headers }]] = asked;
  assert.equal(url, 'https://example.com/push');
  assert.equal(headers, undefined, 'nothing that makes the browser ask first');
  const ask = JSON.parse(body);
  assert.deepEqual([ask.id, ask.token, ask.endpoint, ask.ttl], [7, 't', TO.endpoint, 60]);
  assert.match(ask.body, /^([0-9a-f]{2})+$/);
  answer = () => Response.json({ status: 429, retry_after: 40 });
  assert.deepEqual(await send(job), { status: 429, retryAfter: 40 });
  answer = () => new Response('{}', { status: 503 });
  assert.equal((await send(job)).status, 503);
  room.url = 'wss://second.example/ws';
  await send(job);
  assert.equal(asked.at(-1)[0], 'https://second.example/push', 'the room is on another server now');
});

test('from the engine of one to the closed phone of another', { skip }, async () => {
  const [ann, bob] = [newProfile(engine), newProfile(engine)].map(p => ({ ...p, public: engine.publicKey(p.key, p.pq) }));
  const wires = [], jobs = [], events = [];
  const said = (i, e) => {
    events.push([i, e]);
    if (e.type === 'peer') chats[i].admit(e.peer, e.key, e.name);
  };
  const make = (who, name, i) => new engines[i].Chat(who.key, who.pq, name, 'R', (_, text) => wires.push([1 - i, text]), e => said(i, JSON.parse(e)), () => 'AA|BB');
  const chats = [make(ann, 'ann', 0), make(bob, 'bob', 1)];
  chats[0].setPusher(j => jobs.push(JSON.parse(j)));
  const master = toText(crypto.getRandomValues(new Uint8Array(32)));
  chats[1].setPush(JSON.stringify({ ...TO, device: 'd', master, on: ['room', 'private'] }));
  chats[0].open(2);
  chats[1].open(1);
  while (wires.length) { const [to, text] = wires.shift(); chats[to].frame(2 - to, text); }
  chats[0].closed(2);
  chats[0].send(chats[0].room(), 'привіт', undefined);
  assert.equal(jobs.length, 1);
  assert.equal((await encrypt(jobs[0].to, toBytes(jobs[0].body))).length, toBytes(jobs[0].body).length + 103);

  const body = toBytes(jobs[0].body).buffer;
  assert.equal(await read(body, master, [bob.public]), null, 'from nobody known');
  const got = await read(body, master, [bob.public, ann.public]);
  assert.equal(got.from, ann.public);
  assert.deepEqual(shown(got, { name: 'Аня', roomName: 'Ігри', text: STRINGS.uk.push }), [{ tag: 'room:R', title: 'Ігри', lines: ['Аня: привіт'] }]);
  const [{ from, message }] = messages(got);
  assert.equal(chats[1].takePushed(from, JSON.stringify({ ...message, text: 'інше' })), false);
  assert.equal(chats[1].takePushed(from, JSON.stringify(message)), true);
  assert.equal(chats[1].takePushed(from, '{}'), false);
  assert.ok(events.some(([i, e]) => i === 1 && e.type === 'message' && e.message.text === 'привіт'));

  // The first one is with the service: the next waits, also when it is refused for now.
  chats[0].send(chats[0].private(bob.public), 'тихо', undefined);
  assert.equal(jobs.length, 1);
  chats[0].pushed(jobs[0].key, jobs[0].device, 410, undefined);
  assert.throws(() => chats[0].send(chats[0].room(), 'ще', undefined), /nobody/, 'the phone is gone');
  chats.forEach(c => c.free());
});

test('what is shown: one for each chat, the sender by the name known here', () => {
  const text = STRINGS.en.push;
  const items = [
    { m: { conv: 'dm:a:b', name: 'Boss', text: ' hi ' } },
    { id: 'x', conv: 'room:R', name: 'Boss', text: 'long\u2026', files: 0 },
    { m: { conv: 'dm:a:b', name: 'Boss', text: '', files: [{}] } },
    { event: 'stream', name: 'Boss', ts: 1 },
  ];
  assert.deepEqual(shown({ room: 'room:R', items }, { name: 'Ann', text }), [
    { tag: 'dm:a:b', title: 'Ann', lines: ['hi', 'File'] },
    { tag: 'room:R', title: 'Room', lines: ['Ann: long\u2026'] },
    { tag: 'room:R stream', title: 'Room', lines: ['Ann is streaming'] },
  ]);
  assert.deepEqual(after(['1', '2', '3', '4'], ['5', '6']), ['2', '3', '4', '5', '6']);
  assert.deepEqual(after(undefined, ['1']), ['1']);
});
