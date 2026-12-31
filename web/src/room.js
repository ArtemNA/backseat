// A place in a room on the signaling server (crates/protocol): joins, says it is alive, and
// takes the same place back when the connection breaks.

import { asking, Way } from './group.js';
import { dial } from './lines.js';

const ALIVE_MS = 1000;
/** Rooms the apps make for themselves (crates/protocol, `service`). */
const SERVICE = /^(devices|handover)-[0-9A-Z]{12}$/;
/** After a good connection the first try is at once. */
const RETRY_MS = [500, 1000, 2000, 5000, 10000];
/** What the server says as a room ends or was deleted (crates/protocol, `temp::ENDED`); then it drops everyone. */
export const ENDED = 'temporary room ended';
/** What a server says that cannot let anyone in for now (`temp::STARTING`, `LEAVING`): asked again, or another one is. */
const NOT_NOW = ['the server is starting, try again', 'this server is going away, try again later'];
/** One of several servers that says nothing for so long is taken for down. */
const SILENT_MS = 5000;
/** A server with no answer for so long: the user is asked whether to go to another of its group. */
const ASK_AFTER_MS = 8000;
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
  #way; #join; #pass; #ws; #alive; #retry; #resume = null; #tries = 0; #since = null; #closed = false; #quick = false; #away = false; #waits = false; #hide; #came = false; #silent; #silentSince = null; #asked = false;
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
    this.#way = new Way(url, SERVICE.test(room));
    this.#join = { type: 'join', room, name, ...(title ? { title } : {}) };
    this.#connect();
  }

  /** The address of the server the room is on: not always the one it is saved with. */
  get url() { return this.#way.url; }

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
    clearTimeout(this.#silent);
    this.send({ type: 'leave' });
    this.#ws?.close();
  }

  /** Leaves, as the page is left; `again` when it is come back to. */
  pause() {
    if (this.#closed || this.#away) return;
    this.#away = true;
    this.#silentSince = null;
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

  /** The user agreed to go to the other server (`group.js`, `another`). */
  agree() {
    if (this.#closed || this.#away || !this.#asked) return;
    this.#asked = false;
    this.#way.agree();
    clearTimeout(this.#retry);
    // One that is on its way still.
    const ws = this.#ws;
    this.#ws = null;
    this.#lost();
    this.#connect();
    ws?.close();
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
    clearTimeout(this.#silent);
    let ws;
    try { ws = this.#ws = dial(this.#way.at); } catch (error) {
      // An address no page may ask: a plain ws:// from one that came over https. The other rooms go on.
      queueMicrotask(() => this.#emit('error', error.message));
      return;
    }
    ws.onopen = () => {
      if (ws !== this.#ws) return;
      this.#came = this.#hide;
      this.send({ ...this.#join, hidden: this.#came, tried: this.#way.tried, ...this.#resume && { resume: this.#resume, back: this.#back }, ...this.#pass && { pass: this.#pass() } });
      this.#alive = setInterval(() => this.send({ type: 'alive' }), ALIVE_MS);
    };
    ws.onmessage = event => ws === this.#ws && this.#take(event.data);
    const over = () => {
      if (ws !== this.#ws) return;
      const was = this.#since !== null;
      this.#ws = null;
      this.#lost();
      if (this.#closed || this.#away) return;
      if (!was && this.#way.failed()) return this.#connect();
      this.#later();
      // Not for a server that is back in a moment, nor with no network here. It is tried on meanwhile.
      if (globalThis.navigator?.onLine === false) this.#silentSince = null;
      else this.#silentSince ??= Date.now();
      const other = !this.#asked && this.#silentSince !== null && Date.now() - this.#silentSince >= ASK_AFTER_MS && this.#way.other;
      if (other) {
        this.#asked = true;
        this.#emit('error', asking(other, true));
      }
    };
    ws.onclose = over;
    if (this.#way.more || this.#way.other) this.#silent = setTimeout(() => {
      over();
      ws.close();
    }, SILENT_MS);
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

  /** The room is on the server `to`. */
  #moved(to) {
    const ws = this.#ws;
    this.#ws = null;
    this.#lost();
    const how = this.#way.sent(to);
    if (how === 'go') this.#connect();
    else this.#later();
    // (Asked again meanwhile: the room may come back.)
    if (how === 'asked') {
      this.#asked = true;
      this.#emit('error', asking(new URL(to).host, false));
    }
    ws.close();
  }

  #lost() {
    clearInterval(this.#alive);
    clearTimeout(this.#silent);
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
    // It is there, whatever it says.
    clearTimeout(this.#silent);
    this.#silentSince = null;
    if (m.type === 'welcome') {
      const resumed = m.id === this.id;
      const before = this.peers;
      if (!resumed) [this.#streaming, this.#relay, this.#awaited] = [false, false, new Set()];
      this.canHide = m.can_hide === true;
      this.hidden = this.canHide && this.#came;
      this.id = m.id;
      this.#since = Date.now();
      this.#asked = false;
      this.#way.arrived(m.others);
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
    } else if (m.type === 'moved') {
      this.#moved(m.to);
    } else if (m.type === 'error' && NOT_NOW.includes(m.message)) {
      this.#ws.close();
    } else if (m.type === 'error') {
      // The server says nothing more after it, not even who left. Tried on: it may be opened again.
      if (m.message === ENDED && this.id !== null) {
        this.#emit('ended');
        clearTimeout(this.#gather);
        for (const id of [...this.peers.keys()]) this.#gone(id);
        [this.id, this.#resume] = [null, null];
      }
      // (It takes the place of a question.)
      this.#asked = false;
      this.#emit('error', m.message);
    }
  }
}
