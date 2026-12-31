// A place in a room on the signaling server (crates/protocol): joins, says it is alive, and
// takes the same place back when the connection breaks.

import { dial } from './lines.js';
import { SAID } from './make.js';

const ALIVE_MS = 1000;
/** After a good connection the first try is at once. */
const RETRY_MS = [500, 1000, 2000, 5000, 10000];
/** A connection that lasted so long was a good one: the next tries are quick again. */
const GOOD_MS = 30_000;
/** A room waiting for its maker to set the password is asked about so often. */
const UNSET_MS = 60_000;

/**
 * Events (`detail`): `welcome` {id, peers, title, resumed, relay}, `peer` (joined or changed),
 * `list` (only who is here changed, for someone we do not reach),
 * `relay` {rules, login} (crates/protocol, `relay`), `subscribe` {viewer, quality} and `unsubscribe` {viewer} (to our stream), `left` (an id), `signal` {from, kind, payload}, `error` (text), `shut` (it has a password: 'locked', 'wrong' or 'unset', the words of make.js), `down` (ms until the next try).
 */
export class Room extends EventTarget {
  #url; #join; #pass; #ws; #alive; #retry; #resume = null; #tries = 0; #since = null; #closed = false; #quick = false; #away = false; #waits = false; #hide; #came = false; #lock; #key; #setting = null;

  /** This member's id; null before the first `welcome`. */
  id = null;
  /** Everyone else here: id to {id, name, streaming}. */
  peers = new Map();

  /** The server can hide us, and we are hidden: not shown to the others (crates/protocol, `PeerInfo`). */
  canHide = false;
  hidden = false;

  /** Whether anyone may make a room on this server; null: not known (one before 0.7 does not say). */
  canCreate = null;

  /**
   * `pass`: for a room only the apps use, gives the codes of our rooms on this server. `hide`: come in hidden.
   * `lock`: what the server knows of the room's password (`lockOf`), `key`: who made the room has it.
   */
  constructor(url, { room, name, title, pass, hide = false, lock = null, key = null }) {
    super();
    [this.#lock, this.#key] = [lock, key];
    this.#hide = hide;
    this.#pass = pass;
    this.#url = url;
    this.#join = { type: 'join', room, name, ...(title ? { title } : {}) };
    this.#connect();
  }

  /** What tells the server that a request is this member's: {id, token}; null when not in. */
  get place() { return this.#resume; }

  /** Sends to the server; false when there is no connection now. */
  send(message) {
    if (this.#ws?.readyState !== WebSocket.OPEN) return false;
    this.#ws.send(JSON.stringify(message));
    return true;
  }

  signal(to, kind, payload = '') {
    if (!this.reaches(to)) return false;
    return this.send({ type: 'signal', to, kind, payload });
  }

  /** Whether the member `id` may know of us: not one whose app knows of no hidden members, while we are. */
  reaches(id) { return !this.hidden || this.peers.get(id)?.meets_hidden === true; }

  /** Hides us, or shows us again; on a server that cannot, once it can. */
  setHidden(on) {
    this.#hide = on;
    if (!this.canHide || on === this.hidden || !this.send({ type: 'set_hidden', hidden: on })) return;
    this.hidden = on;
    // To an app that knows of no hidden members we have just left, or come.
    for (const p of [...this.peers.values()]) if (!p.meets_hidden) this.#emit(on ? 'left' : 'peer', on ? p.id : p);
    this.#emit('list');
  }

  /** Comes in with the password (`lockOf`). */
  unlock(lock) {
    this.#lock = lock;
    if (this.#closed || this.id !== null && this.#since !== null) return;
    this.#drop();
    this.#connect();
  }

  /** Sets another password (`lockOf`) or none (null), by who made the room. Throws the server's word, or 'no-server'. */
  setLock(lock) {
    return new Promise((resolve, reject) => {
      if (this.#setting || !this.send({ type: 'lock', room: this.#join.room, key: this.#key, ...lock && { lock } })) return reject(new Error('no-server'));
      const over = error => {
        this.#setting = null;
        if (error) return reject(new Error(error));
        this.#lock = lock;
        resolve();
      };
      this.#setting = over;
    });
  }

  /** The connection goes, with no word of it and no other try. */
  #drop() {
    clearTimeout(this.#retry);
    this.#waits = false;
    const ws = this.#ws;
    this.#ws = null;
    ws?.close();
    this.#lost();
  }

  /** The room did not open: a wrong password is not tried again, the server counts them. */
  #shut(why) {
    const stay = () => {
      this.#drop();
      this.#emit('shut', why);
      if (why !== 'unset' || this.#closed || this.#away) return;
      this.#waits = true;
      this.#retry = setTimeout(() => this.#connect(), UNSET_MS);
    };
    // The server has lost it; we made the room.
    const lock = why === 'unset' && this.#key ? this.#lock : null;
    if (lock) this.setLock(lock).then(() => this.unlock(lock), stay); else stay();
  }

  /** Leaves for good: the others are told at once. */
  leave() {
    this.#closed = true;
    clearTimeout(this.#retry);
    this.send({ type: 'leave' });
    this.#ws?.close();
  }

  /** Leaves, as the page is left; `again` when it is come back to. */
  pause() {
    if (this.#closed || this.#away) return;
    this.#away = true;
    clearTimeout(this.#retry);
    this.send({ type: 'leave' });
    this.#resume = null;
    // Safari says that it is closed only once the page is back: too late for us.
    const ws = this.#ws;
    this.#ws = null;
    ws?.close();
    this.#lost();
  }

  /** Back in, as someone new. */
  again() {
    if (this.#closed || !this.#away) return;
    this.#away = false;
    this.#later();
  }

  /** The person is back at the page: a try that waits is made now. */
  hurry() {
    if (this.#closed || this.#away || !this.#waits) return;
    clearTimeout(this.#retry);
    this.#connect();
  }

  #emit(type, detail) {
    this.dispatchEvent(new CustomEvent(type, { detail }));
  }

  #connect() {
    this.#waits = false;
    let ws;
    try { ws = this.#ws = dial(this.#url); } catch (error) {
      // An address no page may ask: a plain ws:// from one that came over https. The other rooms go on.
      queueMicrotask(() => this.#emit('error', error.message));
      return;
    }
    ws.onopen = () => {
      this.#came = this.#hide;
      this.send({ ...this.#join, hidden: this.#came, ...this.#resume && { resume: this.#resume }, ...this.#pass && { pass: this.#pass() }, ...this.#lock && { lock: this.#lock } });
      this.#alive = setInterval(() => this.send({ type: 'alive' }), ALIVE_MS);
    };
    ws.onmessage = event => this.#take(event.data);
    ws.onclose = () => {
      if (ws !== this.#ws) return;
      this.#lost();
      if (!this.#closed && !this.#away) this.#later();
    };
  }

  #lost() {
    clearInterval(this.#alive);
    this.#setting?.('no-server');
    if (this.#since !== null && Date.now() - this.#since >= GOOD_MS) [this.#tries, this.#quick] = [0, true];
    this.#since = null;
  }

  #later() {
    const wait = this.#quick ? 0 : RETRY_MS[Math.min(this.#tries++, RETRY_MS.length - 1)];
    this.#quick = false;
    this.#emit('down', wait);
    clearTimeout(this.#retry);
    this.#waits = true;
    this.#retry = setTimeout(() => this.#connect(), wait);
  }

  #take(text) {
    let m;
    try { m = JSON.parse(text); } catch { return; }
    if (m.type === 'welcome') {
      const resumed = m.id === this.id;
      const before = [...this.peers.keys()];
      this.canHide = m.can_hide === true;
      this.canCreate = m.can_create ?? null;
      this.hidden = this.canHide && this.#came;
      this.id = m.id;
      this.#since = Date.now();
      this.#resume = m.token ? { id: m.id, token: m.token } : null;
      this.peers = new Map(m.peers.filter(p => p.id !== m.id).map(p => [p.id, p]));
      const gone = before.filter(id => !resumed || !this.peers.has(id) || !this.reaches(id));
      for (const id of gone) this.#emit('left', id);
      this.#emit('welcome', { id: m.id, peers: [...this.peers.values()].filter(p => this.reaches(p.id)), title: m.title ?? null, resumed, relay: m.relay ?? null });
      // Asked for while the answer was on its way.
      this.setHidden(this.#hide);
    } else if (m.type === 'peer_joined' || m.type === 'peer_updated') {
      this.peers.set(m.peer.id, m.peer);
      if (this.reaches(m.peer.id)) this.#emit('peer', m.peer);
      else this.#emit('list');
    } else if (m.type === 'peer_left') {
      this.peers.delete(m.id);
      this.#emit('left', m.id);
    } else if (m.type === 'signal') {
      // On its way as we hid from them: they are gone for us.
      if (this.reaches(m.from)) this.#emit('signal', { from: m.from, kind: m.kind, payload: m.payload });
    } else if (m.type === 'subscribe_request') {
      this.#emit('subscribe', { viewer: m.viewer, quality: m.quality ?? null });
    } else if (m.type === 'unsubscribe_request') {
      this.#emit('unsubscribe', { viewer: m.viewer });
    } else if (m.type === 'relay') {
      this.#emit('relay', { rules: m.rules, login: m.login ?? null });
    } else if (m.type === 'locked') {
      this.#setting?.();
    } else if (m.type === 'error') {
      if (this.#setting) return this.#setting(m.message);
      const why = this.#since === null && ['locked', 'wrong', 'unset'].find(w => SAID[w] === m.message);
      if (why) return this.#shut(why);
      // It comes up: the next try finds it.
      if (m.message === SAID.starting) return;
      this.#emit('error', m.message);
    }
  }
}
