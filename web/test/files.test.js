import test from 'node:test';
import assert from 'node:assert/strict';
import { createHash, randomBytes } from 'node:crypto';
import { fits, plainName } from '../src/app.js';
import { Files, keyOf } from '../src/files.js';
import { clipType, isAuto, look, mayCome, pictureType } from '../src/picture.js';

const MB = 1024 * 1024;
const sha = () => { const h = createHash('sha256'); return { update: b => h.update(b), hex: () => h.digest('hex') }; };
const until = async (what, ms = 5000) => {
  for (const end = Date.now() + ms; !what();) {
    if (Date.now() > end) assert.fail(`never: ${what}`);
    await new Promise(done => setTimeout(done, 2));
  }
};

/** filestore.js in memory. */
class Store {
  files = new Map(); blobs = new Map(); slow = null; space = Infinity; broken = false;
  async all() { return [...this.files.values()]; }
  async put(info) { this.files.set(info.at ?? info.file_id, info); }
  async parts(id) { return [...this.blobs].filter(([k]) => k.startsWith(`${id} `)).sort((a, b) => a[0].split(' ')[1] - b[0].split(' ')[1]).map(([, b]) => b); }
  async addPart(id, n, blob) { if (this.broken) throw new Error('disk'); await this.slow; this.blobs.set(`${id} ${n}`, blob); }
  async remove(id) { this.files.delete(id); for (const k of [...this.blobs.keys()]) if (k.startsWith(`${id} `)) this.blobs.delete(k); }
  async free() { return this.space; }
}

/** One device's end of a link to `other`; what an engine and a link would do. */
class Carrier extends EventTarget {
  static last = 0;
  other = null; up = true; asked = []; stopped = 0; rates = []; sent = 0; spoil = false; gate = null;
  constructor(peer, owner = true) { super(); this.peer = peer; this.owner = owner; }
  say(type, detail) { setImmediate(() => this.other.dispatchEvent(new CustomEvent(type, { detail: { peer: this.other.peer, ...detail } }))); }
  askFile({ file_id: file, owner }, offset, rate, without) {
    if (!this.up || !this.owner || without.includes(this.peer)) return null;
    if (this.direct) return { direct: true };
    const xfer = String(++Carrier.last);
    this.asked.push({ offset, rate });
    this.say('file-asked', { file, owner, xfer, offset, rate });
    return { peer: this.peer, xfer, owner: this.theirs ?? true };
  }
  fileRate(peer, xfer, rate) { this.rates.push(rate); this.say('file-rate', { xfer, rate }); }
  stopFile(peer, xfer) { this.stopped++; this.say('file-stop', { xfer }); }
  refuseFile(peer, xfer, why) { this.say('file-refused', { xfer, why }); }
  max = Infinity;
  maxFile() { return this.max; }
  async fileRoom() { await this.gate; await new Promise(setImmediate); return this.up; }
  sendPiece(peer, xfer, offset, bytes) {
    if (!this.up) return false;
    const body = bytes.slice();
    if (this.spoil && offset === 0) body[0] ^= 1;
    this.sent += body.length;
    this.say('piece', { xfer, offset, body });
    return true;
  }
}
const link = (a, b) => { [a.other, b.other] = [b, a]; };

/** Ann, who shares, and Bob, who fetches. */
function two() {
  const [ann, bob] = [new Carrier(2), new Carrier(1)];
  link(ann, bob);
  const [annStore, bobStore] = [new Store(), new Store()];
  const make = (store, ...carriers) => {
    const files = new Files({ store, sha, carriers: () => carriers });
    carriers.forEach(c => files.attach(c));
    return files;
  };
  return { ann, bob, annStore, bobStore, make, anns: make(annStore, ann), bobs: make(bobStore, bob) };
}
let ids = 0;
const share = async (files, bytes, name = 'a.bin') => (await files.share([new File([bytes], name)], 'room:r', refs => ({ files: refs.map(r => ({ ...r, file_id: `f${++ids}`, mime: '', owner: 'ann' })) }))).files[0];
const bytesOf = async (files, file) => Buffer.from(await (await files.whole(file)).arrayBuffer());

test('a file comes whole, in parts on the disk', async () => {
  const { anns, bobs, bobStore } = two();
  const bytes = randomBytes(9 * MB + 123);
  const file = await share(anns, bytes);
  assert.equal(bobs.state(file).is, 'remote');
  await bobs.get(file, 'room:r');
  assert.equal(bobs.moving, true);
  await until(() => bobs.state(file).is === 'done');
  assert.ok(bytes.equals(await bytesOf(bobs, file)));
  assert.deepEqual((await bobStore.parts(keyOf(file))).map(p => p.size > 4 * MB + 32768), [false, false, false], 'never all of it in memory');
  assert.equal(bobs.fetched, bytes.length);
  await until(() => !anns.moving);
  await bobs.forget();
  assert.equal(bobs.state(file).is, 'remote');
  assert.equal(bobStore.blobs.size, 0);
  const empty = await share(anns, Buffer.alloc(0));
  await bobs.get(empty, 'room:r');
  await until(() => bobs.state(empty).is === 'done');
});

test('goes on from where it stopped: a lost link, then the page started again', async () => {
  const { ann, bob, anns, bobs, bobStore, make } = two();
  const bytes = randomBytes(12 * MB);
  const file = await share(anns, bytes);
  await bobs.get(file, 'room:r');
  await until(() => bobs.state(file).received > 2 * MB);
  [ann.up, bob.up] = [false, false];
  bob.dispatchEvent(new CustomEvent('gone', { detail: { peer: 1 } }));
  ann.dispatchEvent(new CustomEvent('gone', { detail: { peer: 2 } }));
  assert.equal(bobs.state(file).is, 'waiting');
  [ann.up, bob.up] = [true, true];
  bob.dispatchEvent(new CustomEvent('peer', { detail: { peer: 1 } }));
  assert.equal(bobs.state(file).is, 'getting');
  assert.ok(bob.asked[1].offset > 2 * MB);
  await until(() => bobStore.blobs.size >= 2);
  // The phone ended the page; what is on the disk stays.
  [ann.up, bob.up] = [false, false];
  const kept = bobStore.blobs.size;
  const [ann2, bob2] = [new Carrier(2), new Carrier(1)];
  link(ann2, bob2);
  anns.attach(ann2);
  const again = make(bobStore, bob2);
  await again.start();
  await until(() => again.state(file).is === 'done');
  assert.ok(bob2.asked[0].offset >= kept * 4 * MB, `${bob2.asked[0].offset}`);
  assert.ok(bytes.equals(await bytesOf(again, file)));
});

test('a slow disk: the owner is stopped and asked again, nothing piles up', async () => {
  const { ann, bob, anns, bobs, bobStore } = two();
  const bytes = randomBytes(60 * MB);
  const file = await share(anns, bytes);
  let go;
  bobStore.slow = new Promise(done => { go = done; });
  await bobs.get(file, 'room:r');
  await until(() => bob.stopped === 1);
  assert.equal(bobs.state(file).is, 'waiting');
  await until(() => !anns.moving);
  assert.ok(ann.sent < 45 * MB, `${ann.sent / MB} MB sent`);
  go();
  await until(() => bobs.state(file).is === 'done');
  assert.ok(bytes.equals(await bytesOf(bobs, file)));
});

test('only the next bytes are taken', async () => {
  const { ann, bob, anns, bobs } = two();
  let go;
  ann.gate = new Promise(done => { go = done; });
  const bytes = randomBytes(1000);
  const file = await share(anns, bytes);
  await bobs.get(file, 'room:r');
  const come = (offset, length) => bob.dispatchEvent(new CustomEvent('piece', { detail: { peer: 1, xfer: String(Carrier.last), offset, body: bytes.subarray(offset, offset + length) } }));
  come(500, 100);
  come(0, 400);
  come(0, 400);
  assert.equal(bobs.state(file).received, 400);
  come(400, 600);
  await until(() => bobs.state(file).is === 'done');
  assert.ok(bytes.equals(await bytesOf(bobs, file)));
  go();
});

test('what goes wrong is said, and can be tried again', async () => {
  const { ann, bob, anns, bobs, bobStore } = two();
  const file = await share(anns, randomBytes(100_000));
  ann.spoil = true;
  await bobs.get(file, 'room:r');
  await until(() => bobs.state(file).is === 'failed');
  assert.equal(bobs.state(file).why, 'damaged');
  assert.equal(bobStore.blobs.size, 0, 'nothing of it stays');
  ann.spoil = false;
  bobStore.space = 1000;
  await bobs.get(file, 'room:r');
  assert.equal(bobs.state(file).why, 'space');
  bobStore.space = Infinity;
  bobStore.broken = true;
  await bobs.get(file, 'room:r');
  await until(() => bobs.state(file).is === 'failed');
  assert.equal(bobs.state(file).why, 'space');
  bobStore.broken = false;
  await bobs.get(file, 'room:r');
  await until(() => bobs.state(file).is === 'done');
  const unknown = { ...file, file_id: 'unknown' };
  await bobs.get(unknown, 'room:r');
  await until(() => bobs.state(unknown).is === 'failed');
  assert.equal(bobs.state(unknown).why, 'not-there');
  assert.equal(bob.asked.length, 4);
});

test('asked of another device of the owner when the first does not have it', async () => {
  const { bob, anns, bobStore, make } = two();
  const file = await share(anns, randomBytes(1000));
  const [phone, toPhone] = [new Carrier(9), new Carrier(7)];
  link(phone, toPhone);
  make(new Store(), phone);
  const bobs = make(bobStore, toPhone, bob);
  await bobs.get(file, 'room:r');
  await until(() => bobs.state(file).is === 'done');
  assert.equal(toPhone.asked.length, 1);
});

test('a busy owner is asked again; a cancelled file is forgotten', async () => {
  const { ann, bob, anns, bobs, bobStore } = two();
  let go;
  ann.gate = new Promise(done => { go = done; });
  const all = [];
  for (let i = 0; i < 17; i++) all.push(await share(anns, randomBytes(50)));
  for (const f of all) await bobs.get(f, 'room:r');
  await until(() => bobs.state(all[16]).is === 'waiting');
  await bobs.cancel(all[0]);
  assert.equal(bobs.state(all[0]).is, 'remote');
  assert.equal(bob.stopped, 1);
  go();
  await until(() => all.slice(1).every(f => bobs.state(f).is === 'done'));
  const big = await share(anns, randomBytes(20 * MB));
  await bobs.get(big, 'room:r');
  await until(() => bobStore.blobs.has(`${keyOf(big)} 0`));
  await bobs.cancel(big);
  assert.deepEqual([...bobStore.blobs.keys()].filter(k => k.startsWith(keyOf(big))), []);
  assert.equal(bobStore.files.has(keyOf(big)), false);
});

test('cancelled while the disk is asked, a file does not come back at the next start', async () => {
  const store = new Store(), put = store.put.bind(store);
  let go;
  store.put = async info => { await new Promise(done => { go = done; }); await put(info); };
  const files = new Files({ store, sha, carriers: () => [] }), file = { file_id: 'f', owner: 'o', sha256: '', name: 'a', size: 5, mime: '' };
  const got = files.get(file, 'room:R');
  await until(() => go);
  await files.cancel(file);
  go();
  await got;
  assert.deepEqual([await store.all(), files.state(file)], [[], { is: 'remote' }]);
});

test('in voice big files go slower, small ones do not', async () => {
  const { ann, bob, anns, bobs } = two();
  const [big, small] = [await share(anns, randomBytes(9 * MB)), await share(anns, randomBytes(1000))];
  bobs.busy = true;
  await bobs.get(small, 'room:r');
  await bobs.get(big, 'room:r');
  assert.deepEqual(bob.asked.map(a => a.rate), [0, 2 * MB]);
  await until(() => bobs.state(small).is === 'done');
  const before = ann.sent, from = performance.now();
  await new Promise(done => setTimeout(done, 500));
  // By the time that really went by: the half second is longer on a busy machine.
  const sent = ann.sent - before, took = (performance.now() - from) / 1000;
  assert.ok(sent < (2 * took + 0.6) * MB, `${sent} bytes in ${took} s`);
  bobs.busy = false;
  assert.deepEqual(bob.rates, [0]);
  await until(() => bobs.state(big).is === 'done', 3000);
  // Ours held for our own voice, too.
  anns.busy = true;
  await bobs.forget();
  await bobs.get(big, 'room:r');
  await new Promise(done => setTimeout(done, 300));
  assert.equal(bobs.state(big).is, 'getting');
  await bobs.cancel(big);
});

test('a picture is known from inside', async () => {
  const png = Buffer.concat([Buffer.from('\x89PNG\r\n\x1a\n\0\0\0\rIHDR', 'latin1'), Buffer.from([0, 0, 2, 0, 0, 0, 1, 0])]);
  assert.deepEqual(look(png), { type: 'image/png', width: 512, height: 256 });
  // A photo: its small copy in APP1 (with a frame header of its own) is not its size.
  const jpg = Buffer.from([0xff, 0xd8, 0xff, 0xe1, 0, 12, 0xff, 0xd8, 0xff, 0xc0, 0, 5, 8, 0, 9, 9, 0xff, 0xc4, 0, 3, 0, 0xff, 0xc2, 0, 17, 8, 0x0b, 0xd0, 0x0f, 0xc0, 3]);
  assert.deepEqual(look(jpg), { type: 'image/jpeg', width: 4032, height: 3024 });
  assert.deepEqual(look(Buffer.from('GIF89a\x0a\0\x05\0', 'latin1')), { type: 'image/gif', width: 10, height: 5 });
  const webp = Buffer.from('RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\0\0\0\0\x7f\x07\0\x37\x04\0', 'latin1');
  assert.deepEqual(look(webp), { type: 'image/webp', width: 1920, height: 1080 });
  for (const no of ['MZ\x90\0', '', '<svg xmlns="http://www.w3.org/2000/svg">', '\xff\xd8\xff']) assert.equal(look(Buffer.from(no, 'latin1')), null, no);
  const bomb = Buffer.from(png);
  bomb.writeUInt32BE(60000, 16);
  bomb.writeUInt32BE(60000, 20);
  assert.equal(await pictureType(new Blob([bomb])), null, 'more dots than a phone has memory for');
  assert.equal(await pictureType(new Blob([png])), 'image/png');
});

test('what is done with a file by its name and size', () => {
  assert.equal(isAuto({ name: 'a.PNG', size: 5 * MB }), true);
  assert.equal(isAuto({ name: 'a.png', size: 5 * MB + 1 }), false);
  assert.equal(isAuto({ name: 'a.svg', size: 10 }), false);
  assert.equal(clipType('game.final.MP4'), 'video/mp4');
  assert.equal(clipType('mp4'), 'video/mp4');
  assert.deepEqual(fits({ name: 'a.zip', size: 151 * MB }, true), { get: false, save: false, clip: null });
  assert.deepEqual(fits({ name: 'a.zip', size: 150 * MB }, true), { get: true, save: true, clip: null });
  assert.deepEqual(fits({ name: 'a.mp4', size: 900 * MB }, true), { get: true, save: false, clip: 'video/mp4' });
  assert.equal(fits({ name: 'a.zip', size: 9000 * MB }, false).save, true);
  assert.equal(plainName('photo\u202Egpj.exe'), 'photogpj.exe');
  assert.equal(plainName('../../a:b.txt'), '.._.._a_b.txt');
  assert.equal(plainName('\u0000'), 'file');
});

test('one too big for the relay waits for a direct connection', async () => {
  const { ann, bob, anns, bobs } = two();
  const [big, small] = [await share(anns, randomBytes(3 * MB)), await share(anns, randomBytes(1000))];
  bob.direct = true;
  await bobs.get(big, 'room:r');
  assert.deepEqual([bobs.state(big), bob.asked.length], [{ is: 'waiting', received: 0, direct: true }, 0]);
  // Only its owner knows of the limit yet.
  bob.direct = false;
  ann.max = 2 * MB;
  bob.dispatchEvent(new CustomEvent('limits', { detail: { peer: 1 } }));
  await until(() => bobs.state(big).is === 'waiting');
  assert.deepEqual([bobs.state(big).direct, ann.sent], [true, 0]);
  await bobs.get(small, 'room:r');
  await until(() => bobs.state(small).is === 'done');
  // A direct link; then the relay again, on the way.
  ann.max = Infinity;
  let open;
  ann.gate = new Promise(done => { open = done; });
  bob.dispatchEvent(new CustomEvent('limits', { detail: { peer: 1 } }));
  assert.equal(bobs.state(big).is, 'getting');
  [bob.max, bob.direct] = [2 * MB, true];
  bob.dispatchEvent(new CustomEvent('limits', { detail: { peer: 1 } }));
  assert.deepEqual([bobs.state(big).direct, bob.stopped], [true, 1]);
  open();
  [bob.max, bob.direct] = [Infinity, false];
  bob.dispatchEvent(new CustomEvent('limits', { detail: { peer: 1 } }));
  await until(() => bobs.state(big).is === 'done');
});

test('a file comes from another device of ours, else from its owner', async () => {
  const { make } = two();
  const [toPc, atPc, toOwner, atOwner] = [new Carrier(1), new Carrier(2), new Carrier(3), new Carrier(4)];
  link(toPc, atPc);
  link(toOwner, atOwner);
  toPc.theirs = false;
  const [pc, owner] = [make(new Store(), atPc), make(new Store(), atOwner)];
  const phone = make(new Store(), toPc, toOwner);
  const bytes = randomBytes(1000), file = await share(owner, bytes);
  await phone.get(file, 'room:r');
  await until(() => phone.state(file).is === 'done');
  assert.deepEqual([toPc.asked.length, toOwner.asked.length], [1, 1], 'the PC does not have it');
  const other = await share(owner, bytes);
  await pc.share([new File([bytes], 'a.bin')], 'room:r', () => ({ files: [other] }));
  await phone.get(other, 'room:r');
  await until(() => phone.state(other).is === 'done');
  assert.deepEqual([toPc.asked.length, toOwner.asked.length], [2, 1], 'the PC has this one');
  toOwner.up = false;
  const third = await share(owner, bytes);
  await phone.get(third, 'room:r');
  await until(() => toPc.asked.length === 3);
  await new Promise(done => setTimeout(done, 20));
  assert.equal(phone.state(third).is, 'waiting', 'the owner may still come');
});

test('two owners may have a file with one id: each is asked for its own', async () => {
  const { make } = two();
  const [toAnn, atAnn, toEve, atEve] = [new Carrier(1), new Carrier(2), new Carrier(3), new Carrier(4)];
  link(toAnn, atAnn);
  link(toEve, atEve);
  const [ann, eve] = [make(new Store(), atAnn), make(new Store(), atEve)];
  const store = new Store();
  const [anns, eves] = [randomBytes(1000), randomBytes(900)];
  const one = await share(ann, anns), other = { ...await share(eve, eves), file_id: one.file_id, owner: 'eve' };
  await eve.share([new File([eves], 'b.bin')], 'room:r', () => ({ files: [other] }));
  const bob = make(store, toEve);
  await bob.get(other, 'room:r');
  await until(() => bob.state(other).is === 'done');
  assert.equal(bob.state(one).is, 'remote');
  const again = make(store, toAnn);
  await again.start();
  await again.get(one, 'room:r');
  await until(() => again.state(one).is === 'done');
  assert.ok(anns.equals(await bytesOf(again, one)));
  assert.ok(eves.equals(await bytesOf(again, other)));
});

test('files kept before 0.6.0-beta.7, under their ids alone, are still here', async () => {
  const { make, bob } = two();
  const store = new Store(), bytes = randomBytes(100);
  const old = { file_id: 'old', owner: 'ann', sha256: '', name: 'a', size: 100, mime: '', conv: 'room:r', wanted: true, done: true, mine: false };
  store.files.set('old', old);
  store.blobs.set('old 0', new Blob([bytes]));
  const files = make(store, bob);
  await files.start();
  assert.equal(files.state(old).is, 'done');
  assert.ok(bytes.equals(await bytesOf(files, old)));
  files.setThumb(old, null);
  assert.equal(store.files.size, 1);
  await files.forget();
  assert.deepEqual([store.files.size, store.blobs.size], [0, 0]);
});

test('at the start only what the person asked for goes on', async () => {
  const { ann, bob, bobStore, anns, bobs, make } = two();
  ann.up = false; bob.up = false;
  const [asked, itself] = [await share(anns, randomBytes(10)), await share(anns, randomBytes(10))];
  await bobs.get(asked, 'room:r');
  await bobs.get(itself, 'room:r', false);
  const again = make(bobStore, bob);
  await again.start();
  await until(() => again.state(asked).is === 'waiting');
  assert.equal(again.state(itself).is, 'remote');
});

test('pictures come by themselves only from who or where it is allowed', () => {
  const may = (allowed, author, conv = 'room:A') => mayCome(allowed, author, conv, 'me');
  assert.deepEqual([may({}, 'ann'), may({}, 'me')], [false, true]);
  assert.deepEqual([may({ ann: 'Ann' }, 'ann'), may({ ann: 'Ann' }, 'ann', 'dm:ann:me'), may({ ann: 'Ann' }, 'bob')], [true, true, false]);
  assert.deepEqual([may({ 'room:A': 'Room' }, 'bob'), may({ 'room:A': 'Room' }, 'bob', 'room:B')], [true, false]);
  assert.equal(may({}, 'toString'), false);
});
