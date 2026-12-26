import test from 'node:test';
import assert from 'node:assert/strict';
import { RoomChat } from '../src/chat.js';
import { newSecret } from '../src/invite.js';
import { newProfile, readProfile, writeProfile } from '../src/profile.js';
import { data, loadEngine } from './engine.js';

const engine = await loadEngine();
const engines = [engine, await loadEngine('second')];
const skip = engine ? false : 'web/build.sh was not run';

/** Two members' links joined to each other; frames go over in turn, as on a data channel. */
class PairedLinks extends EventTarget {
  static going = 0;
  other; peer; print = 'AA|BB'; seen = [];
  sendText(_peer, text) {
    this.seen.push(JSON.parse(text).k);
    PairedLinks.going++;
    const { other } = this;
    setImmediate(() => { PairedLinks.going--; other.emit('text', { peer: other.peer, text }); });
    return true;
  }
  binding() { return this.print; }
  emit(type, detail) { this.dispatchEvent(new CustomEvent(type, { detail })); }
}

function pair(t, { profiles = [newProfile(engine), newProfile(engine)], prints = ['AA|BB', 'AA|BB'], shows, names = ['ann', 'bob'], room = 'R', secrets = [], on = engines } = {}) {
  const links = [new PairedLinks(), new PairedLinks()];
  links.forEach((l, i) => { l.other = links[1 - i]; l.peer = 2 - i; l.print = prints[i]; });
  const members = links.map((l, i) => {
    const events = [];
    const chat = new RoomChat(on[i], { profile: profiles[i], name: names[i], room, links: l, shows: i ? undefined : shows, secret: secrets[i] });
    for (const type of ['message', 'folded', 'delivered', 'peer', 'gone', 'in-between']) chat.addEventListener(type, e => events.push([type, e.detail]));
    t.after(() => chat.stop());
    return { chat, events, links: l };
  });
  links.forEach(l => l.emit('open', { peer: l.peer }));
  return members;
}

/** Until no frame is on its way. */
async function settle() {
  do await new Promise(resolve => setImmediate(resolve)); while (PairedLinks.going);
}

/** The other one is not there any more. */
const gone = ({ links }) => links.emit('closed', { peer: links.peer });

test('what one not let in wrote and another passed on is folded until they are trusted', { skip }, async t => {
  const on = [await loadEngine('ann'), await loadEngine('bob'), await loadEngine('eve')], profiles = on.map(e => newProfile(e)), secret = newSecret();
  // Bob knows Ann and lets Eve in; Ann, who has the room's secret, has not met Eve.
  const first = pair(t, { on: on.slice(0, 2), profiles: profiles.slice(0, 2), secrets: [secret, secret] });
  await settle();
  first.forEach(gone);
  const [bob, eve] = pair(t, { on: on.slice(1), profiles: profiles.slice(1), names: ['bob', 'eve'], secrets: [secret] });
  await settle();
  const { peer, key } = bob.events.find(e => e[0] === 'peer')[1];
  bob.chat.trust(peer, key);
  eve.events.filter(e => e[0] === 'peer').forEach(([, who]) => eve.chat.trust(who.peer, who.key));
  await settle();
  const id = eve.chat.send(eve.chat.room, 'from eve');
  await settle();
  [bob, eve].forEach(gone);
  const [ann] = pair(t, { on: on.slice(0, 2), profiles: profiles.slice(0, 2) });
  await settle();
  const { chat, events } = ann, all = () => chat.historyAll(chat.room).map(m => [m.text, m.folded ?? false]);
  assert.deepEqual([chat.history(chat.room), all(), chat.search('eve')], [[], [['from eve', true]], []]);
  assert.deepEqual(events.filter(e => ['message', 'folded'].includes(e[0])), [['folded', { conv: chat.room }]]);
  chat.trustAuthor(id);
  assert.deepEqual([all(), events.at(-1)[0], events.at(-1)[1].message.text], [[['from eve', false]], 'message', 'from eve']);
});

test('two members prove who they are, seal the link and talk', { skip }, async t => {
  const [ann, bob] = pair(t);
  assert.throws(() => ann.chat.send(ann.chat.room, 'too soon'), /nobody/);
  await settle();
  const met = bob.events.find(e => e[0] === 'peer')[1];
  assert.deepEqual([met.name, met.trusted], ['ann', true]);
  ann.links.seen.length = 0;
  const id = ann.chat.send(ann.chat.room, 'привіт');
  await settle();
  assert.deepEqual([...new Set(ann.links.seen)], ['sealed'], 'with the post-quantum layer');
  const got = bob.events.find(e => e[0] === 'message')[1];
  assert.deepEqual([got.message.id, got.message.text, got.live], [id, 'привіт', true]);
  assert.deepEqual(ann.events.at(-1), ['delivered', { id, count: 1 }]);
  assert.throws(() => ann.chat.send(ann.chat.room, '  '), /empty/);
  assert.equal(ann.chat.history(ann.chat.room).at(-1).text, 'привіт');
  const secret = ann.chat.privateWith(ann.events.find(e => e[0] === 'peer')[1].key);
  ann.chat.send(secret, 'only you');
  await settle();
  assert.equal(bob.events.at(-1)[1].message.conv, secret);
  ann.links.emit('closed', { peer: ann.links.peer });
  assert.equal(ann.events.at(-1)[0], 'gone');
});

test('someone new is let in by the room\u2019s secret, else by the user', { skip }, async t => {
  const met = m => m.events.filter(e => e[0] === 'peer').map(e => [e[1].name, e[1].trusted, e[1].uninvited ?? false]);
  const secret = newSecret(), profiles = [newProfile(engine), newProfile(engine)];
  // Rooms of their own: the engines' stores are shared by all the tests here.
  const [cy, di] = pair(t, { profiles, names: ['cy', 'di'], room: 'S1', secrets: [secret, secret] });
  await settle();
  assert.deepEqual([met(cy), met(di)], [[['di', true, false]], [['cy', true, false]]]);
  assert.equal(cy.chat.inviteSecret(), secret, 'one for every invite');
  const [ed, flo] = pair(t, { profiles, names: ['ed', 'flo'], room: 'S2', secrets: [secret] });
  await settle();
  assert.deepEqual([met(ed), met(flo)], [[['flo', false, true]], [['ed', true, false]]], 'flo\u2019s room has no secret: she takes who comes, as before');
  ed.chat.trust(ed.links.peer, 'another key');
  assert.equal(ed.events.filter(([type, d]) => type === 'peer' && d.trusted).length, 0, 'only the one it was said of');
  ed.chat.trust(ed.links.peer, ed.events.findLast(([type]) => type === 'peer')[1].key);
  await settle();
  assert.equal(flo.chat.inviteSecret(), secret, 'told once let in');
  // The code the two would read to each other.
  const [a, b] = profiles.map(p => engine.publicKey(p.key, p.pq)), code = engine.securityCode(a, b);
  assert.match(code, /^\d{60}$/);
  assert.equal(engine.securityCode(b, a), code);
  ed.chat.setVerified(b, true);
  assert.deepEqual(ed.chat.verified(), [b]);
  ed.chat.setVerified(b, false);
  assert.deepEqual(ed.chat.verified(), []);
});

test('two devices of one person: taken back on both, read on both', { skip }, async t => {
  const mine = newProfile(engine), [pc, phone] = pair(t, { profiles: [mine, mine], names: ['ann', 'ann'] }), room = pc.chat.room;
  const heard = [];
  for (const type of ['cancelled', 'read']) phone.chat.addEventListener(type, e => heard.push([type, e.detail.id]));
  await settle();
  const id = pc.chat.send(room, 'oops', undefined, true), has = at => at.chat.history(room).some(m => m.id === id);
  await settle();
  assert.deepEqual([has(pc), has(phone), phone.chat.canCancel(id)], [true, true, true], 'our other device is nobody else');
  assert.equal(pc.chat.cancel(id), true);
  pc.chat.tellCancelled(id);
  await settle();
  assert.deepEqual([has(pc), has(phone), pc.chat.cancel(id)], [false, false, false]);
  assert.deepEqual(heard.filter(([type]) => type === 'cancelled'), [['cancelled', id]]);
  // Someone else's, on both; read on the one.
  const [bob] = pair(t, { profiles: [newProfile(engine), mine], names: ['bert', 'ann'] });
  await settle();
  bob.chat.send(room, 'hi');
  await settle();
  assert.equal(phone.chat.unread()[room] > 0, true);
  const ids = phone.chat.readChat(room);
  assert.equal(ids.length > 0, true);
  assert.deepEqual([phone.chat.readChat(room), phone.chat.unread()[room]], [[], undefined]);
});

test('a second device is known by its signature before any link', { skip }, async t => {
  const profiles = [newProfile(engine), newProfile(engine)], [cat, bob] = pair(t, { profiles, names: ['cat', 'bob'] });
  // Cat's phone is member 7, and Bob is 2: no link between them.
  const phone = new RoomChat(engine, { profile: profiles[0], name: 'cat', room: 'R', links: new PairedLinks() });
  t.after(() => phone.stop());
  const sig = phone.signMember(7, 2), key = engine.publicKey(profiles[0].key, profiles[0].pq);
  assert.equal(bob.chat.signedMember(7, 2, 'cat', sig), undefined, 'a key not known yet');
  await settle();
  assert.equal(bob.chat.signedMember(7, 2, 'cat', sig), key);
  assert.equal(cat.chat.signedMember(7, 1, 'x', phone.signMember(7, 1)), key, 'our own');
  for (const wrong of [[8, 2, 'cat', sig], [7, 3, 'cat', sig], [7, 2, 'cat', ''], [7, 2, 'cat', bob.chat.signMember(7, 2)]]) assert.notEqual(bob.chat.signedMember(...wrong), key);
});

test('a member under another name than the room shows waits to be trusted', { skip }, async t => {
  let shown = null;
  const [ann, bob] = pair(t, { shows: () => shown, names: ['ann2', 'tim'] });
  await settle();
  const met = () => ann.events.filter(e => e[0] === 'peer').map(e => e[1].trusted);
  assert.deepEqual(met(), [], 'not listed yet: nothing to ask');
  shown = 'Tom';
  ann.chat.relist();
  assert.deepEqual(met(), [false]);
  bob.chat.send(bob.chat.room, 'hi');
  await settle();
  assert.ok(!ann.events.some(e => e[0] === 'message'), 'nothing is taken');
  assert.throws(() => ann.chat.send(ann.chat.room, 'hi'), /nobody/);
  ann.chat.trust(ann.links.peer, ann.events.findLast(([type]) => type === 'peer')[1].key);
  await settle();
  assert.deepEqual(met(), [false, true]);
  assert.equal(ann.events.find(e => e[0] === 'message')[1].message.text, 'hi', 'caught up');
});

test('one the room lists late is let in by itself', { skip }, async t => {
  let shown = null;
  const [ann] = pair(t, { shows: () => shown, names: ['ann3', 'Rob'] });
  await settle();
  shown = 'R\u043Eb';
  ann.chat.relist();
  assert.equal(ann.events.find(e => e[0] === 'peer')[1].trusted, true, 'as the names read, not as they are written');
  ann.chat.send(ann.chat.room, 'hi');
  await settle();
});

test('a proof made for another link is not taken', { skip }, async t => {
  const [ann, bob] = pair(t, { prints: ['AA|BB', 'AA|CC'] });
  await settle();
  assert.ok(ann.events.concat(bob.events).some(e => e[0] === 'in-between'));
  assert.ok(!ann.events.concat(bob.events).some(e => e[0] === 'peer'));
});

test('the app\u2019s profile file: its keys, its history, and back', { skip }, t => {
  t.mock.timers.enable({ apis: ['Date'], now: Date.UTC(2026, 11, 24, 12) });
  const text = data('profile.json');
  const profile = readProfile(text, engine);
  const file = JSON.parse(text);
  assert.deepEqual([profile.key, profile.pq, profile.public], [file.key, file.pq, file.public]);
  engine.load(profile.db);
  const chat = new engine.Chat(profile.key, profile.pq, 'app', 'R', () => {}, () => {}, () => '');
  const history = JSON.parse(chat.history('room:R', undefined, 10));
  assert.deepEqual(history.map(m => m.text), Array(2).fill('hello from the browser, привіт'));
  const again = readProfile(writeProfile(profile, engine, engine.save()), engine);
  assert.equal(again.pq, profile.pq);
  engine.load(again.db);
  chat.free();
  const second = new engine.Chat(profile.key, profile.pq, 'app', 'R', () => {}, () => {}, () => '');
  assert.equal(JSON.parse(second.history('room:R', undefined, 10)).length, 2, 'the history went out and came back');
  second.free();
});

test('what is no profile is refused', { skip }, () => {
  const file = JSON.parse(data('profile.json'));
  const read = change => () => readProfile(JSON.stringify({ ...file, ...change }), engine);
  assert.throws(() => readProfile('hello', engine), /not-a-profile/);
  assert.throws(() => readProfile('null', engine), /not-a-profile/);
  assert.throws(read({ format: 'other' }), /not-a-profile/);
  assert.throws(read({ version: 2 }), /newer/);
  assert.throws(read({ public: file.public.replace(/^./, c => c === '0' ? '1' : '0') }), /damaged/);
  assert.throws(read({ key: 'zz' }), /damaged/);
  assert.throws(read({ pq: file.pq.slice(2) }), /damaged/);
  assert.throws(read({ db: '%%' }), /damaged/);
  assert.equal(read({ pq: undefined })().pq.length, file.pq.length, 'one from before 0.5 gets a second key');
  assert.throws(() => engine.load(new Uint8Array(4096)));
});
