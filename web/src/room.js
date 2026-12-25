// A place in a room on the signaling server (crates/protocol): joins, says it is alive, and
// takes the same place back when the connection breaks.

const ALIVE_MS = 1000;
const RETRY_MS = [500, 1000, 2000, 5000, 10000];
/** A connection that lasted so long was a good one: the next tries are quick again. */
const GOOD_MS = 30_000;

/**
 * Events (`detail`): `welcome` {id, peers, title, resumed, relay}, `peer` (joined or changed),
 * `relay` {rules, login} (crates/protocol, `relay`), `subscribe` {viewer, quality} and `unsubscribe` {viewer} (to our stream), `left` (an id), `signal` {from, kind, payload}, `error` (text), `down` (ms until the next try).
 */
export class Room extends EventTarget {
  #url; #join; #pass; #ws; #alive; #retry; #resume = null; #tries = 0; #since = null; #closed = false; #away = false;

  /** This member's id; null before the first `welcome`. */
  id = null;
  /** Everyone else here: id to {id, name, streaming}. */
  peers = new Map();

  /** `pass`: for a room only the apps use, gives the codes of our rooms on this server. */
  constructor(url, { room, name, title, pass }) {
    super();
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
    return this.send({ type: 'signal', to, kind, payload });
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

  #emit(type, detail) {
    this.dispatchEvent(new CustomEvent(type, { detail }));
  }

  #connect() {
    let ws;
    try { ws = this.#ws = new WebSocket(this.#url); } catch (error) {
      // An address no page may ask: a plain ws:// from one that came over https. The other rooms go on.
      queueMicrotask(() => this.#emit('error', error.message));
      return;
    }
    ws.onopen = () => {
      this.send({ ...this.#join, ...this.#resume && { resume: this.#resume }, ...this.#pass && { pass: this.#pass() } });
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
    if (this.#since !== null && Date.now() - this.#since >= GOOD_MS) this.#tries = 0;
    this.#since = null;
  }

  #later() {
    const wait = RETRY_MS[Math.min(this.#tries++, RETRY_MS.length - 1)];
    this.#emit('down', wait);
    clearTimeout(this.#retry);
    this.#retry = setTimeout(() => this.#connect(), wait);
  }

  #take(text) {
    let m;
    try { m = JSON.parse(text); } catch { return; }
    if (m.type === 'welcome') {
      const resumed = m.id === this.id;
      const gone = [...this.peers.keys()].filter(id => !resumed || !m.peers.some(p => p.id === id));
      this.id = m.id;
      this.#since = Date.now();
      this.#resume = m.token ? { id: m.id, token: m.token } : null;
      this.peers = new Map(m.peers.filter(p => p.id !== m.id).map(p => [p.id, p]));
      for (const id of gone) this.#emit('left', id);
      this.#emit('welcome', { id: m.id, peers: [...this.peers.values()], title: m.title ?? null, resumed, relay: m.relay ?? null });
    } else if (m.type === 'peer_joined' || m.type === 'peer_updated') {
      this.peers.set(m.peer.id, m.peer);
      this.#emit('peer', m.peer);
    } else if (m.type === 'peer_left') {
      this.peers.delete(m.id);
      this.#emit('left', m.id);
    } else if (m.type === 'signal') {
      this.#emit('signal', { from: m.from, kind: m.kind, payload: m.payload });
    } else if (m.type === 'subscribe_request') {
      this.#emit('subscribe', { viewer: m.viewer, quality: m.quality ?? null });
    } else if (m.type === 'unsubscribe_request') {
      this.#emit('unsubscribe', { viewer: m.viewer });
    } else if (m.type === 'relay') {
      this.#emit('relay', { rules: m.rules, login: m.login ?? null });
    } else if (m.type === 'error') {
      this.#emit('error', m.message);
    }
  }
}
