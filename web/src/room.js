// A place in a room on the signaling server (crates/protocol): joins, says it is alive, and
// takes the same place back when the connection breaks.

import { dial } from './lines.js';

const ALIVE_MS = 1000;
/** After a good connection the first try is at once. */
const RETRY_MS = [500, 1000, 2000, 5000, 10000];
/** What the server says as a room ends or was deleted (crates/protocol, `temp::ENDED`); then it drops everyone. */
export const ENDED = 'temporary room ended';
/** A connection that lasted so long was a good one: the next tries are quick again. */
const GOOD_MS = 30_000;
/** For so long after a server that had to make our place anew, whoever is not back there yet is taken for here (the app's `GATHER`). */
const GATHER_MS = 60_000;

/**
 * Events (`detail`): `welcome` {id, peers, title, resumed, relay}, `peer` (joined or changed),
 * `back` (an id, after its `peer`: the server went down, and carries messages between us again),
 * `list` (only who is here changed, for someone we do not reach),
 * `relay` {rules, login} (crates/protocol, `relay`), `subscribe` {viewer, quality} and `unsubscribe` {viewer} (to our stream), `left` (an id), `signal` {from, kind, payload}, `error` (text), `ended` (the room did, with us in it: everyone is said to have left), `down` (ms until the next try).
 */
export class Room extends EventTarget {
  #url; #join; #pass; #ws; #alive; #retry; #resume = null; #tries = 0; #since = null; #closed = false; #quick = false; #away = false; #waits = false; #hide; #came = false;
  /** What the server knows of our place, and those not back on it since it went down. */
  #streaming = false; #relay = false; #awaited = new Set(); #gather;

  /** This member's id; null before the first `welcome`. */
  id = null;
  /** Everyone else here: id to {id, name, streaming}. */
  peers = new Map();

  /** The server can hide us, and we are hidden: not shown to the others (crates/protocol, `PeerInfo`). */
  canHide = false;
  hidden = false;

  /** `pass`: for a room only the apps use, gives the codes of our rooms on this server. `hide`: come in hidden. */
  constructor(url, { room, name, title, pass, hide = false }) {
    super();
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
    if (message.type === 'set_streaming') this.#streaming = message.streaming;
    else if (message.type === 'relay') this.#relay = true;
    return true;
  }

  signal(to, kind, payload = '') {
    if (!this.reaches(to) || this.#awaited.has(to)) return false;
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

  /** Leaves for good: the others are told at once. */
  leave() {
    this.#closed = true;
    clearTimeout(this.#retry);
    clearTimeout(this.#gather);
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
      this.send({ ...this.#join, hidden: this.#came, ...this.#resume && { resume: this.#resume, back: this.#back }, ...this.#pass && { pass: this.#pass() } });
      this.#alive = setInterval(() => this.send({ type: 'alive' }), ALIVE_MS);
    };
    ws.onmessage = event => this.#take(event.data);
    ws.onclose = () => {
      if (ws !== this.#ws) return;
      this.#lost();
      if (!this.#closed && !this.#away) this.#later();
    };
  }

  /** Our place, for a server that has to make it anew (crates/protocol, `Back`). */
  get #back() {
    return { ...this.#streaming && { streaming: true }, ...this.#relay && { relay: true } };
  }

  /** Whoever is not back by now has left. */
  #wait() {
    clearTimeout(this.#gather);
    if (this.#awaited.size) this.#gather = setTimeout(() => { for (const id of [...this.#awaited]) this.#gone(id); }, GATHER_MS);
  }

  #gone(id) {
    this.#awaited.delete(id);
    this.peers.delete(id);
    this.#emit('left', id);
  }

  #lost() {
    clearInterval(this.#alive);
    // Nobody can come back while there is no server.
    clearTimeout(this.#gather);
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
      const before = this.peers;
      if (!resumed) [this.#streaming, this.#relay, this.#awaited] = [false, false, new Set()];
      this.canHide = m.can_hide === true;
      this.hidden = this.canHide && this.#came;
      this.id = m.id;
      this.#since = Date.now();
      this.#resume = m.token ? { id: m.id, token: m.token } : null;
      this.peers = new Map(m.peers.filter(p => p.id !== m.id).map(p => [p.id, p]));
      // The server went down: who was here is on the way back too, and what goes between us goes on.
      this.#awaited = new Set([...before.keys()].filter(id => !this.peers.has(id) && resumed && (m.restored || this.#awaited.has(id))));
      for (const id of this.#awaited) this.peers.set(id, before.get(id));
      this.#wait();
      const gone = [...before.keys()].filter(id => !resumed || !this.peers.has(id) || !this.reaches(id));
      for (const id of gone) this.#emit('left', id);
      this.#emit('welcome', { id: m.id, peers: [...this.peers.values()].filter(p => this.reaches(p.id) && !this.#awaited.has(p.id)), title: m.title ?? null, resumed, relay: m.relay ?? null });
      // Asked for while the answer was on its way.
      this.setHidden(this.#hide);
    } else if (m.type === 'peer_joined' || m.type === 'peer_updated') {
      const back = this.#awaited.delete(m.peer.id);
      this.peers.set(m.peer.id, m.peer);
      if (this.reaches(m.peer.id)) {
        this.#emit('peer', m.peer);
        if (back) this.#emit('back', m.peer.id);
      } else this.#emit('list');
    } else if (m.type === 'peer_left') {
      this.#gone(m.id);
    } else if (m.type === 'signal') {
      // On its way as we hid from them: they are gone for us.
      if (this.reaches(m.from)) this.#emit('signal', { from: m.from, kind: m.kind, payload: m.payload });
    } else if (m.type === 'subscribe_request') {
      this.#emit('subscribe', { viewer: m.viewer, quality: m.quality ?? null });
    } else if (m.type === 'unsubscribe_request') {
      this.#emit('unsubscribe', { viewer: m.viewer });
    } else if (m.type === 'relay') {
      this.#emit('relay', { rules: m.rules, login: m.login ?? null });
    } else if (m.type === 'error') {
      // The server says nothing more after it, not even who left. Tried on: it may be opened again.
      if (m.message === ENDED && this.id !== null) {
        this.#emit('ended');
        clearTimeout(this.#gather);
        for (const id of [...this.peers.keys()]) this.#gone(id);
        [this.id, this.#resume] = [null, null];
      }
      this.#emit('error', m.message);
    }
  }
}
