// The rooms, the private chats and what this phone does in them, with no screens in it. Every
// saved room is connected while the page is open, as in the app; voice is in one of them.

import { RoomChat } from './chat.js';
import { Files } from './files.js';
import * as filestore from './filestore.js';
import { Idle } from './idle.js';
import { Times } from './times.js';
import * as kept from './kept.js';
import { here, isPhone } from './install.js';
import { remember } from './lines.js';
import { Links } from './links.js';
import { lockOf } from './make.js';
import { sender } from './push.js';
import { Room } from './room.js';
import { Signed } from './signed.js';
import { devicesRoom } from './signin.js';
import { Stream } from './stream.js';
import { Voice } from './voice.js';
import { Watch } from './watch.js';

/** What finds this page's own public address: also for signing in (main.js). */
export const ICE = [{ urls: 'stun:stun.l.google.com:19302' }];
/** The name in the devices' own room, as the app's: who it is, only the key says. */
const DEVICE = 'device';
const KEY_SHOWN = 8;

/**
 * Whether we leave, when another device of ours says since when it is in voice or watching: it
 * started just now, or both did while they had no link and it was later. (The app's `yields`.)
 */
export const yields = (ours, theirs, now) => ours !== null && theirs != null && (now || theirs > ours);

/** The keys of a private chat's two people; null for a room's. */
export const privateKeys = conv => conv.match(/^dm:([0-9a-f]{64}):([0-9a-f]{64})$/)?.slice(1) ?? null;

/** After voice, a stream or a watch ends, who wants to be hidden stays shown this long (the app's `HIDE_AFTER`). */
const HIDE_AFTER_MS = 10_000;
/** Of these kept, as the engine takes them (crates/chat, `MAX_HIDDEN_ROOMS`). */
const MAX_HIDDEN = 200;

/**
 * Where the person is hidden, [{room, on, at}], after another device of theirs told its own; null:
 * nothing new in it. The later choice for a room holds, of two made at once the hidden one. (The
 * app's `merge`, crates/backseat-core/src/hidden.rs.)
 */
export const laterHidden = (ours, theirs) => {
  const all = new Map(ours.map(r => [r.room, r]));
  let changed = false;
  for (const t of theirs) {
    const o = all.get(t.room);
    if (o && (t.at < o.at || (t.at === o.at && Number(t.on) <= Number(o.on)))) continue;
    all.set(t.room, t);
    changed = true;
  }
  return changed ? [...all.values()].sort((a, b) => b.at - a.at || (a.room < b.room ? -1 : 1)).slice(0, MAX_HIDDEN) : null;
};

/** Whether the room was made for those with its password (crates/protocol, `temp::Open`). `key`: its maker's; a room of another kind has none. */
export const takesPassword = ({ room, key }) => Boolean(key) && !/[0-9A-F]/.test(room[0]);

/** One saved room: its place on the server, links, chat and voice. */
class Place {
  /** 'joining', 'in', 'lost' (tried again), 'refused' (`why`: the server's words) or 'shut' (by a password; `why`: `Room`'s `shut`). */
  state = 'joining';
  why = null;
  /** Members whose key is proven: id to {key, name, trusted, uninvited}. */
  known = new Map();
  /**
   * The members who are us, until they leave: other devices that had proven it, and this one before
   * it was closed. The server keeps the place of one that is lost for a while.
   */
  ours = new Set();
  /** Ids of members someone is in between with, and of those with a Backseat too old for us. */
  between = new Set();
  old = new Set();

  constructor(saved, { engine, profile, push, without, hide = false }) {
    this.saved = saved;
    this.room = new Room(saved.server, { room: saved.room, name: saved.name, title: saved.title, pass: saved.pass, hide, lock: saved.lock, key: saved.key });
    this.links = new Links(this.room, { iceServers: ICE, without, phone: isPhone(here()), streams: true });
    this.idle = new Idle(this.room);
    this.times = new Times(this.room);
    this.voice = new Voice(this.room, this.links, id => this.known.get(id)?.trusted === true, this.times);
    this.stream = new Stream(this.room, this.links, this.times, {
      lets: id => this.known.get(id)?.trusted === true,
      // Who hears our microphone in voice, from this device or another of ours, does not get it twice.
      hears: id => !(this.voice.members.has(id) && (this.voice.on || [...this.ours].some(o => this.voice.members.has(o)))),
    });
    this.chat = new RoomChat(engine, { profile, name: saved.name, room: saved.room, links: this.links, title: saved.title ?? saved.room, push, sender: sender(saved.server, this.room), shows: id => this.room.peers.get(id)?.name ?? null, secret: saved.secret });
    this.room.addEventListener('peer', () => this.chat.relist());
    const tell = () => this.chat.setHidden([...this.room.peers.values()].filter(p => p.hidden).map(p => p.id), [...this.room.peers.keys()]);
    for (const type of ['welcome', 'peer', 'list', 'left']) this.room.addEventListener(type, tell);
    // Shown again before their key was proven: what came to them counts from then on.
    this.chat.addEventListener('peer', tell);
    this.signed = new Signed(this.room, this.chat);
  }

  get label() { return this.saved.title || this.saved.room; }
  get conv() { return this.chat.room; }

  /** Whether a stream may come from `peer`: not over a relay that takes none. */
  streams(peer) { return this.links.limits(peer)?.stream ?? true; }

  /** Whose member `id` is, as far as known: proven on the link, else signed; null: not known. For what is shown: only `known` lets in. */
  keyOf(id) { return this.known.get(id)?.key ?? (this.between.has(id) ? null : this.signed.keys.get(id) ?? null); }

  /** For how many minutes the member `id` is away; null: here. */
  away(id) {
    const since = this.idle.members.get(id);
    return since === undefined ? null : Math.floor((Date.now() - since) / 60_000);
  }

  /** Something the others see goes on here, or did just now. */
  shownFor = false;
  #hiding;

  /** Hides us here or shows us, as `want` says: shown while `busy` (in voice, streaming or watching here), and a while after. */
  hide(want, busy) {
    if (want && !busy && this.shownFor) {
      this.#hiding ??= setTimeout(() => { this.#hiding = undefined; this.shownFor = false; this.room.setHidden(true); }, HIDE_AFTER_MS);
      return;
    }
    clearTimeout(this.#hiding);
    this.#hiding = undefined;
    this.shownFor = busy;
    this.room.setHidden(want && !busy);
  }

  async stop() {
    clearTimeout(this.#hiding);
    this.stream.stop();
    this.links.stop();
    this.room.leave();
    await this.chat.stop();
  }
}

/**
 * How many people `members` and we are (`Backseat.members`). One under our name `me` who has shown
 * no key yet is taken for our other device, on its way.
 */
export const heads = (members, me) => 1 + new Set(members.filter(m => !m.mine && (m.key || m.name !== me)).map(m => m.key ?? m.id)).size;

/** Whether nothing is known of member `m` yet but the name: no key shown, and nothing wrong either. */
const unproven = m => !m.key && m.trusted === null && !m.between && !m.old;

/**
 * `members` in two: ours, which the list shows in our own row, and the others. One under our name
 * `me` with no key yet counts as ours, as in `heads`; with another key they are someone else.
 */
export const byOwner = (members, me) => {
  const own = m => (m.mine && !m.between && !m.old) || (unproven(m) && m.name === me);
  return { ours: members.filter(own), others: members.filter(m => !own(m)) };
};

/**
 * Whether `key`, known as `name`, may be in the room already: as a member with that key, or as one
 * under that name with no key yet. For what is shown only: a name proves nothing. `same`: of two names.
 */
export const maybeHere = (members, key, name, same) => members.some(m => m.key === key || (unproven(m) && same(m.name, name)));

/**
 * `members` with each person once: of one's devices those with nothing going on are left out, but
 * one. (The app's `doubles`.) They are away only when every device is.
 */
export const persons = members => {
  const busy = m => m.streaming || m.speaking, wrong = m => m.trusted === false || m.between || m.old;
  const rank = m => (busy(m) ? 4 : 0) + (m.trusted ? 2 : 0) + (m.away === null ? 1 : 0);
  const best = new Map(), here = new Set();
  for (const m of members) if (m.key) {
    if (m.away === null) here.add(m.key);
    if (!best.has(m.key) || rank(m) > rank(best.get(m.key))) best.set(m.key, m);
  }
  return members.filter(m => !m.key || best.get(m.key) === m || busy(m) || wrong(m)).map(m => here.has(m.key) ? { ...m, away: null } : m);
};

/** Events: `change` (anything shown), `message` {message, live}, `moved` (voice or watching went on on another device), `no-stream` (none comes over the relay), `asked` (`Watch`), `relay-level` (`Links`), `not-kept`. */
export class Backseat extends EventTarget {
  #engine; #profile; #push; #without; #names; #others = new Map(); #meetings = new Map(); #devices; #ids; #busy = null; #away = null; #here = !globalThis.document?.hidden; #sound = true; #mic = true; #hold = false; #talks = false; #track = null; #heard = true; #picked; #compared = null; #hiddenRooms;

  places = [];
  /** The room we are in voice in, and the stream we watch: {place, watch}; null: none. */
  speaking = null;
  watching = null;
  /** The room our own stream goes to; null: none. */
  live = null;
  /** Chat to the number of messages not read here or on another device of ours (`#recount`). */
  unread = {};
  /** The chats' files (`Files`). */
  files;
  /** The chat on the screen; null: none. */
  viewing = null;
  /** What was written since then is new here, not history. */
  #since = Date.now();
  #fresh = new Set();

  /** What `start` read from the browser. */
  constructor({ engine, profile, saved, push, without, names, ids = {}, hiddenRooms = [] }) {
    super();
    this.#hiddenRooms = hiddenRooms;
    this.#ids = ids;
    [this.#engine, this.#profile, this.#push, this.#without, this.#names] = [engine, profile, push, without, names];
    this.files = new Files({ store: filestore, sha: () => new engine.Sha(), carriers: () => this.#carriers() });
    this.files.addEventListener('change', () => this.#changed());
    this.files.addEventListener('not-kept', e => this.dispatchEvent(new CustomEvent('not-kept', { detail: e.detail })));
    saved.forEach(room => this.#open(room));
  }

  static async start(engine, push) {
    const [profile, saved = [], history, without = [], names = {}, unread = {}, damaged, ids, hiddenRooms] = await Promise.all(['profile', 'saved', 'history', 'without', 'people', 'unread', 'damaged', 'ids', 'hiddenRooms'].map(kept.get));
    if (history) {
      try { engine.load(history); } catch (error) {
        // Signing in again takes the PC's in its place (`keepProfile`).
        await kept.set({ damaged: true });
        throw error;
      }
      // It did not open once only: it is good, and stays.
      if (damaged) await kept.set({ damaged: false });
    }
    const app = new Backseat({ engine, profile, saved: saved.filter(r => /^wss?:\/\//.test(r.server) && URL.canParse(r.server)), push, without, names: { ...names }, ids, hiddenRooms });
    // Who wrote what is kept, for those no link was made with here.
    remember(app.places.map(p => p.saved.server));
    app.#names = { ...app.places[0]?.chat.authors(), ...app.#names };
    app.#devices = await devicesRoom(profile);
    app.#meet();
    app.#keep(app.files.start());
    const chat = app.places[0]?.chat;
    if (chat && Object.keys(unread).length) {
      // Counted by the page itself once: the engine does it now.
      for (const [conv, n] of Object.entries(unread)) chat.unreadLast(conv, n);
      if (await chat.save()) app.#keep(kept.set({ unread: {} }));
    }
    app.#recount();
    return app;
  }

  get me() { return this.#profile.public; }
  get myName() { return this.places[0]?.saved.name ?? ''; }

  // ---- Rooms

  /** Adds a room (or finds it) and joins it; its place. */
  async add({ server, room, title = null, secret = null, name, key = null, lock = null }) {
    const there = this.places.find(p => p.saved.room === room && p.saved.server === server);
    if (there) {
      // Joined by the code before: the link says more.
      if (secret) there.chat.cameWithSecret(secret);
      return there;
    }
    const place = this.#open({ server, room, name, ...title ? { title } : {}, ...secret ? { secret } : {}, ...key ? { key } : {}, ...lock ? { lock } : {} });
    await this.#keepRooms();
    this.#meet();
    return place;
  }

  /** Comes into a room with the password a person typed; whether it is right, the place says. */
  async unlock(place, password) {
    const lock = await lockOf(place.saved.room, password);
    place.saved.lock = lock;
    await this.#keepRooms();
    [place.state, place.why] = ['joining', null];
    place.room.unlock(lock);
    this.#changed();
  }

  /** Sets the password of a room made here, or none (null). Throws as `Room.setLock`. */
  async setPassword(place, password) {
    const lock = password === null ? null : await lockOf(place.saved.room, password);
    await place.room.setLock(lock);
    if (lock) place.saved.lock = lock; else delete place.saved.lock;
    await this.#keepRooms();
    this.#changed();
  }

  async remove(place) {
    if (this.speaking === place) this.leaveVoice();
    if (this.watching?.place === place) this.unwatch();
    if (this.live === place) this.endStream();
    this.places = this.places.filter(p => p !== place);
    delete this.#ids[`${place.saved.server}|${place.saved.room}`];
    await this.#keepRooms();
    await place.stop();
    this.#meet();
    // Not read by this: our other device may still have the room, and its count.
    this.#recount();
  }

  #keepRooms() {
    remember(this.places.map(p => p.saved.server));
    return this.#keep(kept.set({ saved: this.places.map(p => p.saved) }));
  }

  #open(saved) {
    const place = new Place(saved, { engine: this.#engine, profile: this.#profile, push: this.#push, without: this.#without, hide: this.hides(saved.room) });
    const { room, links, chat, voice } = place;
    this.places.push(place);
    this.#hear(place);
    room.addEventListener('welcome', ({ detail: { title, resumed } }) => {
      [place.state, place.why] = ['in', null];
      if (resumed) this.unwatchLost(place);
      else this.#before(place);
      // The one who made the room named it.
      if (title && !saved.title) {
        saved.title = title;
        this.#keepRooms();
      }
      this.#meet();
      this.#changed();
    });
    room.addEventListener('shut', e => {
      [place.state, place.why] = ['shut', e.detail];
      // Asked for anew at the next start, not called wrong.
      if (e.detail === 'wrong' && saved.lock) {
        delete saved.lock;
        this.#keepRooms();
      }
      this.#changed();
    });
    room.addEventListener('down', () => {
      if (!['refused', 'shut'].includes(place.state)) place.state = 'lost';
      this.#changed();
    });
    room.addEventListener('error', e => {
      if (place.state === 'in') return;
      [place.state, place.why] = ['refused', e.detail];
      this.#changed();
    });
    for (const type of ['peer', 'list', 'left']) room.addEventListener(type, () => this.#changed());
    links.addEventListener('track', () => this.#changed());
    links.addEventListener('path', ({ detail: { peer } }) => {
      if (this.watching?.place === place && this.watching.watch.streamer === peer && !place.streams(peer)) {
        this.unwatch();
        this.dispatchEvent(new Event('no-stream'));
      }
      this.#changed();
    });
    links.addEventListener('relay-level', e => this.dispatchEvent(new CustomEvent('relay-level', { detail: e.detail })));
    voice.addEventListener('change', () => { place.stream.relet(); this.#changed(); });
    place.stream.addEventListener('change', () => this.#changed());
    place.idle.set(this.#away);
    for (const one of [place.idle, place.times]) one.addEventListener('change', () => this.#changed());
    place.signed.addEventListener('change', () => this.#changed());
    chat.addEventListener('peer', e => {
      const { peer, key, name, trusted, uninvited = false } = e.detail;
      place.known.set(peer, { key, name, trusted, uninvited });
      if (key === this.me) place.ours.add(peer); else place.ours.delete(peer);
      if (trusted) links.prove(peer);
      voice.relet();
      place.stream.relet();
      if (trusted && key !== this.me) this.#names[key] = chat.personName(name, key);
      this.#changed();
    });
    for (const [type, ids] of [['in-between', place.between], ['too-old', place.old]]) chat.addEventListener(type, e => { ids.add(e.detail.peer); this.#changed(); });
    const gone = ({ detail: { peer } }) => {
      // Moving to a direct link, they stay who they are on the old one until proven on the new.
      if (links.moving(peer)) return;
      for (const ids of [place.known, place.between, place.old]) ids.delete(peer);
      voice.relet();
      place.stream.relet();
      this.#changed();
    };
    chat.addEventListener('gone', gone);
    room.addEventListener('left', e => place.ours.delete(e.detail));
    links.addEventListener('closed', gone);
    return place;
  }

  /**
   * The places this device had in the room before (closed by the phone, the page says no word) are
   * ours while the server still lists them: nobody is there to sign.
   */
  #before(place) {
    const { room, saved } = place, at = `${saved.server}|${saved.room}`;
    const left = (this.#ids[at] ?? []).filter(id => room.peers.has(id) && this.#engine.sameName(room.peers.get(id).name, saved.name));
    for (const id of left) place.ours.add(id);
    this.#ids = { ...this.#ids, [at]: [...left, room.id] };
    this.#keep(kept.set({ ids: this.#ids }));
  }

  /** What any chat says, a room's or our devices'. */
  #hear({ chat }) {
    // Since when each other device of ours is in voice, watching or streaming, as it says itself.
    const others = new Map();
    this.#others.set(chat, others);
    chat.signal.addEventListener('abort', () => this.#others.delete(chat));
    chat.addEventListener('gone', e => others.delete(e.detail.peer));
    chat.addEventListener('busy', ({ detail: { peer, since } }) => { if (since == null) others.delete(peer); else others.set(peer, since); });
    this.files.attach(chat, chat.signal);
    chat.addEventListener('message', e => {
      const { message, live } = e.detail;
      if (live) this.#fresh.add(message.id);
      if (message.author === this.me) for (const p of this.places) p.chat.passOn(message.conv);
      else {
        this.#names[message.author] ??= chat.personName(message.name, message.author);
        if (message.conv === this.viewing && this.#here) this.#read(message.conv);
        else this.#recount();
      }
      this.dispatchEvent(new CustomEvent('message', { detail: e.detail }));
      this.#changed();
    });
    chat.addEventListener('delivered', () => this.#changed());
    chat.addEventListener('folded', () => this.#changed());
    chat.addEventListener('read', () => this.#recount());
    chat.addEventListener('cancelled', ({ detail: { id } }) => {
      for (const other of this.#chats()) other.tellCancelled(id);
      this.#changed();
    });
    chat.addEventListener('key-changed', () => this.#changed());
    chat.addEventListener('busy', e => {
      if (!yields(this.#busy, e.detail.since, e.detail.now)) return;
      this.leaveVoice();
      this.unwatch();
      this.dispatchEvent(new Event('moved'));
    });
    chat.addEventListener('hidden', e => {
      const all = laterHidden(this.#hiddenRooms, e.detail.rooms);
      if (all) this.#setHidden(all);
    });
    chat.addEventListener('not-kept', e => this.dispatchEvent(new CustomEvent('not-kept', { detail: e.detail })));
    chat.setBusy(this.#busy);
    chat.setHiddenRooms(this.#hiddenRooms);
    chat.setHere(this.#here);
  }

  /** Our devices meet in a room of their own on each server, whichever rooms each is in. */
  #meet() {
    const servers = new Set(this.places.map(p => p.saved.server));
    for (const [server, place] of this.#meetings) if (!servers.has(server)) { this.#meetings.delete(server); place.stop(); }
    for (const server of servers) {
      if (this.#meetings.has(server) || !this.#devices) continue;
      const place = new Place({ server, room: this.#devices, name: DEVICE, pass: () => this.places.filter(p => p.saved.server === server).map(p => p.saved.room) }, { engine: this.#engine, profile: this.#profile, push: null, without: [] });
      this.#meetings.set(server, place);
      this.#hear(place);
      // Refused by one that opens only its owner's rooms (older than this, or none of ours is
      // there): tried again once the rooms change or the server comes back.
      place.room.addEventListener('error', () => {
        if (place.room.id || this.#meetings.get(server) !== place) return;
        this.#meetings.delete(server);
        place.stop();
      });
    }
  }

  // ---- Hidden

  /** Whether the person wants to be hidden in the room with the code `room`. */
  hides(room) { return this.#hiddenRooms.some(r => r.room === room && r.on); }

  /** Hides the person in `place` or shows them again, on all their devices. */
  setHides(place, on) {
    const { room } = place.saved, last = this.#hiddenRooms.find(r => r.room === room)?.at ?? 0;
    // At once, also just after voice.
    if (on) place.shownFor = false;
    // Later than any other for it, whatever our devices' clocks say.
    this.#setHidden(laterHidden(this.#hiddenRooms, [{ room, on, at: Math.max(Date.now(), last + 1) }]));
  }

  #setHidden(all) {
    this.#hiddenRooms = all;
    this.#keep(kept.set({ hiddenRooms: all }));
    for (const chat of this.#chats()) chat.setHiddenRooms(all);
    this.#hide();
    this.#changed();
  }

  /** Each room as the person wants it, and as what goes on there needs it. Before that starts: some may not know of us yet. */
  #hide() { for (const p of this.places) p.hide(this.hides(p.saved.room), p === this.speaking || p === this.live || p === this.watching?.place); }

  // ---- People

  /** How a person is called: as they were known last, else the start of their key. */
  name(key) { return key === this.me ? this.myName : this.#names[key] ?? key.slice(0, KEY_SHOWN); }

  /** Everyone else in a room, one for each device (`persons`: for each person): {id, key, name, trusted, streaming, speaking, between, old, relayed, streams, missed, away, waits}. Without those who are hidden. `waits`: their app knows of no hidden members, and we are one: the chat with them goes on once we are shown. `away`: for how many minutes; `relayed`: over the relay; `streams`: a stream of theirs can come; `missed`: no connection, for the relay's traffic is used up. Our own other devices (`mine`) only when they do something. */
  members(place) {
    const { links } = place, missed = new Set(links.missed);
    return [...place.room.peers.values()].filter(p => !p.hidden).map(p => {
      const known = place.known.get(p.id), key = place.keyOf(p.id);
      return { id: p.id, key, mine: key === this.me || (!key && place.ours.has(p.id)), name: p.name, trusted: known?.trusted ?? null, uninvited: known?.uninvited ?? false, compared: key ? this.verified(key) : false, streaming: p.streaming, speaking: place.voice.members.has(p.id), between: place.between.has(p.id), old: place.old.has(p.id), relayed: links.limits(p.id) !== null, streams: place.streams(p.id), missed: missed.has(p.id), away: place.away(p.id), waits: !place.room.reaches(p.id) };
    }).filter(m => !m.mine || m.streaming || m.speaking);
  }

  /** How many people are in a room, us too: one person's devices are one. */
  headcount(place) { return heads(this.members(place), this.myName); }

  /** Everyone who is in any room of ours, one for each: {key, name, place, trusted, streaming, speaking, away}. */
  people() {
    const all = new Map();
    for (const place of this.places) for (const m of this.members(place)) {
      // Who only signed is not let in: nothing to write to them by yet.
      if (m.trusted === null || m.key === this.me) continue;
      const one = all.get(m.key) ?? { key: m.key, name: m.name, place, trusted: false, streaming: false, speaking: false, away: this.awayFor(m.key) };
      if (m.trusted && !one.trusted) [one.trusted, one.place] = [true, place];
      one.streaming ||= m.streaming;
      one.speaking ||= m.speaking;
      all.set(m.key, one);
    }
    return [...all.values()];
  }

  /**
   * What voice or watching here would end on another device of ours (`yields`): 'voice', 'some'
   * (watching, or voice in a room that is not open here); null: nothing. A stream it leads goes on.
   */
  get elsewhere() {
    const there = does => this.places.some(p => [...p.ours].some(id => does(p, id)));
    if (there((p, id) => p.voice.members.has(id))) return 'voice';
    return [...this.#others.values()].some(o => o.size) ? 'some' : null;
  }

  /** The place where the person with `key` is now, and is shown; null: nowhere. */
  where(key) { return this.places.find(p => [...p.known].some(([id, k]) => k.key === key && k.trusted && !p.room.peers.get(id)?.hidden)) ?? null; }

  /** Whether the person with `key` is here with an older version while we are hidden (`members`): what is written to them waits. By name: they show us no key now. */
  waitsFor(key) { return key !== this.me && this.where(key) === null && this.places.some(p => this.members(p).some(m => m.waits && m.name === this.name(key))); }

  /** Our security code with the person whose key is `key`, and whether it was compared with them. */
  securityCode(key) { return this.#engine.securityCode(this.me, key) ?? null; }
  verified(key) {
    if (!this.#compared && this.places[0]) this.#compared = new Set(this.places[0].chat.verified());
    return this.#compared?.has(key) ?? false;
  }
  setVerified(key, on) {
    this.places[0]?.chat.setVerified(key, on);
    this.#compared = null;
    // Compared with them: nothing to wait for any more, in any room, also where they are not shown.
    if (on) for (const place of this.places) for (const [id, k] of [...place.known]) if (k.key === key && k.trusted === false) place.chat.trust(id, key);
    this.#changed();
  }

  trust(place, { id, key }) {
    place.chat.trust(id, key);
    this.#changed();
  }

  /** This person is away since then (ms); null: here, or not to be shown. */
  setAway(since) {
    this.#away = since;
    for (const { idle } of this.places) idle.set(since);
  }

  /** For how many minutes the person with `key` is away; null: here or nowhere. */
  awayFor(key) {
    const all = this.places.flatMap(p => [...p.known].filter(([id, k]) => k.key === key && k.trusted && !p.room.peers.get(id)?.hidden).map(([id]) => p.away(id)));
    return all.length && all.every(m => m !== null) ? Math.min(...all) : null;
  }

  /** Whether the person has the page in front of them (`atHand`): else nothing is read here, and their phone is told. */
  setHere(here) {
    if (here === this.#here) return;
    this.#here = here;
    for (const chat of this.#chats()) chat.setHere(here);
    this.view(this.viewing);
  }

  // ---- Chats

  /** The private chat with the person who has `key`. */
  privateWith(key) { return this.places[0].chat.privateWith(key); }

  /** The other one in a private chat; null for a room's. */
  other(conv) { return privateKeys(conv)?.find(key => key !== this.me) ?? null; }

  /** The private chats, newest first: {conv, key, name, last, unread, online}. */
  privates() {
    const convs = this.places[0]?.chat.chats().filter(c => privateKeys(c)) ?? [];
    return convs.map(conv => {
      const key = this.other(conv) ?? this.me;
      return { conv, key, name: this.name(key), last: this.history(conv, { limit: 1 })[0] ?? null, unread: this.unread[conv] ?? 0, online: this.where(key) !== null, away: this.awayFor(key) };
    });
  }

  /** Any room's engine reads every chat: there is one store. */
  history(conv, how) { return this.places[0]?.chat.history(conv, how) ?? []; }
  historyAll(conv, how) {
    const chat = this.places[0]?.chat, all = chat?.historyAll(conv, how) ?? [];
    for (const m of all) if (m.folded) this.#names[m.author] ??= chat.personName(m.name, m.author);
    return all;
  }
  /** These folded messages were looked at, here and for our other devices. */
  lookedAt(ids) {
    this.places[0]?.chat.lookedAt(ids);
    for (const chat of this.#chats()) chat.tellRead(ids);
  }
  /** The user trusts whoever wrote the folded message `m`. */
  trustAuthor(m) {
    const chat = this.places.find(p => p.conv === m.conv)?.chat;
    if (!chat) return;
    chat.trustAuthor(m.id);
    // Named until now as one who is not known.
    this.#names[m.author] = chat.personName(m.name, m.author);
    this.#changed();
  }
  search(text) { return this.places[0]?.chat.search(text) ?? []; }
  delivered(id) { return this.places[0]?.chat.delivered(id) ?? 0; }
  onOurDevice(id) { return this.places[0]?.chat.onOurDevice(id) ?? false; }
  canCancel(id) { return this.places[0]?.chat.canCancel(id) ?? false; }
  /** Takes back our message, which nobody else has yet, here and on our other devices; false: too late. */
  cancel(id) {
    const done = this.places[0]?.chat.cancel(id) ?? false;
    if (!done) this.#changed();
    return done;
  }
  /** Whether a message came while we are here: its pictures come by themselves. */
  isNew(message) { return !message.folded && (this.#fresh.has(message.id) || message.ts >= this.#since); }

  /** The chats by which a file may be had: our other devices are in any, its owner in those the engine knows. */
  #carriers() { return this.#chats(); }

  /** Every room's and our devices'. */
  #chats() { return [...this.#meetings.values(), ...this.places].map(p => p.chat); }

  /** Sends a message, now or once someone it is for is here; throws as `RoomChat.send`, but never 'nobody'. */
  send(conv, text, replyTo) { this.#send(conv, (chat, later) => chat.send(conv, text, replyTo, later)); }

  /** Sends a message with files; `told(part)`: how much of them is read. Throws as `send`. */
  share(conv, text, replyTo, files, told) {
    return this.files.share(files, conv, refs => this.#send(conv, (chat, later) => chat.share(conv, text, replyTo, refs, later)), told);
  }

  #send(conv, send) {
    const place = this.places.find(p => p.conv === conv);
    let sent;
    if (place) sent = send(place.chat, true);
    else {
      const [here, rest] = [this.where(this.other(conv)), []];
      for (const p of this.places) if (p !== here) rest.push(p);
      sent = this.#through(here ? [here, ...rest] : rest, p => send(p.chat, false), p => send(p.chat, true));
    }
    for (const p of this.#meetings.values()) p.chat.tellDevices(conv);
    this.#changed();
    return sent;
  }

  /** The first place where someone can take it, or their phone is told; else it waits, in all of them. */
  #through(places, send, later) {
    for (const place of places) {
      try { return send(place); } catch (error) {
        if (error.message !== 'nobody') throw error;
      }
    }
    return later(places[0]);
  }

  /** This chat is on the screen now; null: none. */
  view(conv) {
    this.viewing = conv;
    if (conv && this.unread[conv] && this.#here) this.#read(conv);
  }

  /** A chat is read: our other devices hear of it, in whichever room each is. */
  #read(conv) {
    const ids = this.places[0]?.chat.readChat(conv) ?? [];
    if (ids.length) for (const chat of this.#chats()) chat.tellRead(ids);
    this.#recount();
  }

  /** Of the chats that can be opened here: another room's would stay for good. */
  #recount() {
    const all = Object.entries(this.places[0]?.chat.unread() ?? {});
    this.unread = Object.fromEntries(all.filter(([conv]) => privateKeys(conv) || this.places.some(p => p.conv === conv)));
    this.#changed();
  }

  // ---- Voice

  /** Whether the microphone and the sound are on. */
  get mic() { return this.#mic && this.#sound; }
  get sound() { return this.#sound; }

  joinVoice(place, track) {
    // The microphone of the room before may be the one for this: it goes on.
    if (this.speaking !== place) this.leaveVoice(track);
    this.#take(track);
    // (Hidden, we do not hear whether someone with an older app is in it.)
    if (!place.voice.members.size && !this.members(place).some(m => m.waits)) place.chat.firstInVoice();
    this.speaking = place;
    this.#hide();
    place.voice.setState(this.mic, this.sound);
    // Moved here from another device of ours, which leaves once we are in: the same person goes on.
    const since = [...place.ours].filter(id => place.voice.members.has(id)).map(id => place.times.voice(id)).filter(at => at !== null);
    place.voice.join(track, since.length ? Math.min(...since) : null);
    this.#state();
  }

  /** Another microphone's track. */
  setTrack(track) {
    // Asked for in voice, and voice was left meanwhile.
    if (!this.speaking && !this.live) return track.stop();
    this.#take(track);
    this.speaking?.voice.setMic(track);
    this.#state();
  }

  /** One microphone at a time: the browser holds one that is not stopped for as long as the page is open. */
  #take(track) {
    if (this.#track !== track) this.#track?.stop();
    this.#track = track;
  }

  /** `next`: the microphone that voice goes on with elsewhere. */
  leaveVoice(next = null) {
    const place = this.speaking;
    if (!place) return;
    this.speaking = null;
    place.voice.leave();
    // Muted, or heard only while a button is held: it does not come on in our stream by itself.
    if (this.#picked === undefined && (!this.mic || this.#hold)) this.#heard = false;
    // Our stream goes on with it.
    if (!this.live || !this.#heard || this.#picked !== undefined) this.#take(next);
    this.#state();
  }

  /** `on`: heard only while `talk(true)`; the others see the microphone as on, as with the app's push-to-talk. */
  setHold(on) {
    this.#hold = on;
    this.#talks = false;
    this.#state();
  }

  /** The button to talk is held, or let go. */
  talk(on) {
    this.#talks = on;
    this.#letIn();
  }

  /** The microphone's track, for voice and our stream alike: a phone gives one at a time. */
  get track() { return this.#track; }

  #letIn() {
    if (this.#track) this.#track.enabled = !this.speaking || (this.mic && (!this.#hold || this.#talks));
    this.live?.stream.setSound(this.#heard ? this.#ownSound : null, this.#picked !== undefined);
  }

  setMic(on) {
    // With the sound off the microphone is too: turned on, both are.
    if (on) this.#sound = true;
    this.#mic = on;
    this.#state();
  }

  setSound(on) {
    this.#sound = on;
    this.#state();
  }

  #state() {
    this.#letIn();
    this.speaking?.voice.setState(this.mic, this.sound);
    this.#tellBusy();
    this.#changed();
  }

  // ---- Our own stream

  /** Whether our stream has a sound: the microphone's, or its own (a screen's). */
  get streamHeard() { return this.#heard && this.#ownSound !== null; }

  get #ownSound() { return this.#picked === undefined ? this.#track : this.#picked; }

  /**
   * Streams `video` to `place`, with the microphone `mic` (null: that of voice, or none); `sound`: what is shown has
   * one of its own, or null when that has none (undefined: the microphone's); `quality`: the best anyone gets.
   */
  startStream(place, { video, mic = null, sound, heard = true }, quality) {
    this.endStream();
    this.#heard = heard;
    this.#picked = sound;
    if (mic) this.#take(mic);
    this.live = place;
    this.#hide();
    place.stream.start({ video }, quality);
    this.#state();
  }

  endStream() {
    const place = this.live;
    if (!place) return;
    this.live = null;
    place.stream.stop();
    if (!this.speaking) this.#take(null);
    this.#state();
  }

  /** Something else is shown now: its `video` and its `sound` (null: none). */
  setShown({ video, sound }) {
    if (!this.live) return;
    this.#picked = sound;
    this.live.stream.setVideo(video);
    this.#state();
  }

  /** Turns the stream's sound on or off; on, a microphone is to be there (`setTrack`). */
  setStreamHeard(on) {
    this.#heard = on;
    this.#state();
  }

  // ---- Watching

  /** `quality()`: as `Watch` has it. */
  watch(place, streamer, quality) {
    this.unwatch();
    if (!place.streams(streamer)) return this.dispatchEvent(new Event('no-stream'));
    // First: the pair may have no link while we are hidden.
    place.hide(this.hides(place.saved.room), true);
    const watch = new Watch(place.room, place.links, streamer, quality);
    this.watching = { place, watch };
    watch.addEventListener('end', () => { if (this.watching?.watch === watch) this.unwatch(); });
    watch.addEventListener('look', () => this.#changed());
    watch.addEventListener('asked', e => this.dispatchEvent(new CustomEvent('asked', { detail: e.detail })));
    watch.addEventListener('refused', e => {
      this.#without = [...new Set([...this.#without, ...e.detail.names])];
      this.#keep(kept.set({ without: this.#without }));
    });
    this.#tellBusy();
    this.#changed();
  }

  /** The server kept our place in `place`: a stream closed while it was away would come on and on. (It minds no word too many.) */
  unwatchLost(place) {
    const now = this.watching?.place === place ? this.watching.watch.streamer : null;
    for (const p of place.room.peers.values()) if (p.streaming && p.id !== now) place.room.send({ type: 'unsubscribe', streamer: p.id });
  }

  unwatch() {
    const watched = this.watching;
    if (!watched) return;
    this.watching = null;
    watched.watch.stop();
    this.#tellBusy();
    this.#changed();
  }

  /** What comes of the watched stream, its picture and sound; nothing of who is not let in, as with voice. */
  get stream() {
    const { place, watch } = this.watching ?? {};
    if (!watch || !place.known.get(watch.streamer)?.trusted) return [];
    return ['video', 'sound'].map(what => place.links.track(watch.streamer, what)).filter(Boolean);
  }

  #tellBusy() {
    this.#hide();
    const now = this.speaking !== null || this.watching !== null;
    this.files.busy = now || this.live !== null;
    const since = now ? this.#busy ?? Date.now() : null;
    if (since === this.#busy) return;
    this.#busy = since;
    for (const { chat } of [...this.places, ...this.#meetings.values()]) chat.setBusy(since);
  }

  // ---- Notifications

  setPush(mine) {
    this.#push = mine;
    for (const { chat } of this.places) chat.setPush(mine);
  }

  /** The page is over: there is no time for more. */
  quit() {
    this.endStream();
    this.leaveVoice();
    this.unwatch();
    for (const { room } of [...this.places, ...this.#meetings.values()]) room.pause();
  }

  /** The person is back at the page: no room waits for its next try. */
  hurry() { for (const { room } of [...this.places, ...this.#meetings.values()]) room.hurry(); }

  /** The page is come back to after `quit`: the rooms again, voice and the stream not by themselves. */
  again() {
    for (const { room } of [...this.places, ...this.#meetings.values()]) room.again();
  }

  async stop() {
    this.endStream();
    this.leaveVoice();
    this.unwatch();
    await Promise.all([...this.places, ...this.#meetings.values()].map(p => p.stop()));
  }

  async #keep(act) {
    try { await act; } catch (error) { this.dispatchEvent(new CustomEvent('not-kept', { detail: error })); }
  }

  #changed() { this.dispatchEvent(new Event('change')); }
}
