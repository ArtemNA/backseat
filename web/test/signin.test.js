import test from 'node:test';
import assert from 'node:assert/strict';
import { webcrypto } from 'node:crypto';
import { devicesRoom, notKept, readCode, Taking } from '../src/signin.js';
import { toBytes } from '../src/push.js';

const KEY = 'AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8';

test('only Backseat\u2019s own code is one', () => {
  assert.deepEqual(readCode(`BACKSEAT-ADD:1:${KEY}:wss://example.com/ws`), { key: toBytes(KEY), server: 'wss://example.com/ws' });
  for (const other of ['', 'https://example.com', `BACKSEAT-ADD:2:${KEY}:wss://x/ws`, `BACKSEAT-ADD:1:${KEY.slice(1)}:wss://x/ws`, `BACKSEAT-ADD:1:${KEY}:https://x/ws`]) assert.equal(readCode(other), null, other);
});

test('the rooms are the ones the app goes to', async () => {
  // As crates/chat/src/handover.rs makes them.
  assert.equal(await devicesRoom({ key: '11'.repeat(32) }), 'devices-GT7GSGEHZY96');
  assert.equal(await Taking.room({ key: toBytes(KEY) }), 'handover-5EKP0X62F4ET');
});

/** The app's side: pieces of `parts`, sealed. */
async function pieces(parts) {
  const { subtle } = webcrypto;
  const raw = await subtle.importKey('raw', toBytes(KEY), 'HKDF', false, ['deriveKey']);
  const text = new TextEncoder();
  const key = await subtle.deriveKey({ name: 'HKDF', hash: 'SHA-256', salt: text.encode('backseat handover v1'), info: text.encode('profile') }, raw, { name: 'AES-GCM', length: 256 }, false, ['encrypt']);
  return Promise.all(parts.map(async (part, n) => {
    const [iv, number] = [new Uint8Array(12), new Uint8Array(4)];
    new DataView(iv.buffer).setUint32(8, n);
    new DataView(number.buffer).setUint32(0, n);
    return new Uint8Array([...number, ...new Uint8Array(await subtle.encrypt({ name: 'AES-GCM', iv }, key, text.encode(part)))]).buffer;
  }));
}

test('pieces make the file, also from the start again', async () => {
  const taking = await Taking.of({ key: toBytes(KEY) });
  const [, a, b] = await pieces(['', 'приві', 'т!']);
  const total = await pieces([`{"size":${new TextEncoder().encode('привіт!').length}}`]);
  await taking.ask('phone');
  assert.equal(await taking.take(total[0]), null);
  assert.equal(await taking.take(a), null);
  assert.ok(taking.part > 0.5 && taking.part < 1);
  assert.equal(await taking.take(a), null, 'the same one again is not one more');
  await taking.ask('phone');
  assert.equal(taking.part, 0);
  await taking.take(total[0]);
  await taking.take(a);
  assert.equal(await taking.take(b), 'привіт!');
  await taking.ask('phone');
  const bad = new Uint8Array(total[0].slice());
  bad[8] ^= 1;
  await assert.rejects(taking.take(bad.buffer));
});

test('another person\u2019s choices do not stay, one\u2019s own do', () => {
  const ann = { public: 'ann' }, all = { history: 'db', unread: {}, ids: {}, damaged: false };
  assert.deepEqual(notKept({ before: ann, history: 'old' }, ann, 'db'), {});
  assert.deepEqual(notKept({ before: ann, history: 'old', damaged: true }, ann, 'db'), all, 'still hers');
  assert.deepEqual(notKept({ before: ann, history: 'old' }, { public: 'bob' }, 'db'), { hiddenRooms: [], ...all });
});
