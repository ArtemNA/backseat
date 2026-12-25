// What is known of the server's relay (TURN) and who goes over it, as in the app
// (crates/media/src/chat/relay.rs, crates/protocol `relay`). The links themselves: links.js.

/** A login is asked for at most this often, waited for this long, and not used with less left. */
const ASK_EVERY_MS = 5000, LOGIN_WAIT_MS = 5000, LOGIN_LEFT_MS = 120_000;
/**
 * The waits before the first tries for a direct way beside the relay: the pair went over it before
 * a direct link had its whole time. Then `retry_secs`, as the app.
 */
const SOON_MS = [1000, 60_000];
/** For this long after a relay that did not work a direct link gets more time. */
const FAILED_MS = 60_000;
const LEVELS = ['normal', 'warn', 'limited', 'off'];

const nothing = allow => !allow.chat && !allow.voice && !allow.stream && !allow.max_file && !allow.phone_kbit;
const NONE = { chat: false, voice: false, stream: false, max_file: 0, phone_kbit: 0 };
const sleep = ms => new Promise(done => setTimeout(done, ms));

/**
 * A login's addresses as `RTCPeerConnection` takes them: one each over UDP, TCP and TLS (every
 * one more is one more place kept on the relay). None on port 53: browsers refuse it.
 */
export function iceServers({ urls, username, credential }) {
  const ways = new Map();
  for (const url of urls) {
    const [, scheme, port, by] = url.match(/^(turns?):(?:\[[\da-f:]+\]|[\w.-]+)(?::(\d+))?(?:\?transport=(udp|tcp))?$/i) ?? [];
    const way = `${scheme} ${by === 'tcp'}`;
    if (scheme && port !== '53' && !ways.has(way)) ways.set(way, url);
  }
  return ways.size ? [{ urls: [...ways.values()], username, credential }] : [];
}

export class Relay {
  #ask; #phone; #rules = null; #login = null; #asked = -Infinity; #via = new Set(); #noUse = new Map(); #back = new Map(); #missed = new Set();

  /** `ask()`: asks the server for a login (`told` brings it). `phone`: this is a phone or a tablet. */
  constructor(ask, phone = false) { [this.#ask, this.#phone] = [ask, phone]; }

  /** What may go through now; null: nothing, or there is no relay. */
  get allow() { return this.#rules && !nothing(this.#rules.allow) ? this.#rules.allow : null; }

  /** What may go through a link that is on the relay. */
  get limits() {
    const allow = this.allow ?? NONE;
    return this.small ? { ...allow, stream: true } : allow;
  }

  /**
   * A phone's own rules for a stream over the relay: at most `kbit`; `idle` and `hidden` (ms; 0:
   * never): for how long with nothing touched, or out of sight, it goes on; `used`: percent of
   * the month's traffic, null when not known. Null: none, `limits.stream` says it all.
   */
  get small() {
    const rules = this.#rules, kbit = this.#phone && this.allow?.phone_kbit;
    return kbit ? { kbit, idle: (rules.phone_idle_secs ?? 3600) * 1000, hidden: (rules.phone_hidden_secs ?? 60) * 1000, used: rules.used_pct ?? null } : null;
  }

  /**
   * What our own stream to a member on the relay may be, from any device: {stream: whether it may go
   * at all, kbit: at most}. As small as one to a phone where the server does not let every stream through.
   */
  get outward() {
    const { stream, phone_kbit: kbit } = this.allow ?? NONE;
    return { stream: stream || kbit > 0, kbit: kbit || Infinity };
  }

  get #turnFirst() { return this.#rules?.order === 'turn_first'; }

  /** Off because the month's traffic ran out, not by the server's ordinary rules. */
  get #usedUp() { return this.#rules !== null && !this.allow && ['limited', 'off'].includes(this.#rules.level); }

  get #ready() {
    const login = this.#login;
    return this.allow !== null && login !== null && (login.ends == null || login.ends * 1000 > Date.now() + LOGIN_LEFT_MS) && iceServers(login).length > 0;
  }

  get #waits() {
    const first = Math.max(this.#rules?.retry_secs ?? 600, 5) * 1000;
    return [first, Math.max((this.#rules?.retry_max_secs ?? 3600) * 1000, first)];
  }

  /**
   * The server's rules now (null: no relay in this room), with a login if it gave one. True: the
   * level got worse.
   */
  told(rules, login = null) {
    const level = r => Math.max(0, LEVELS.indexOf(r?.level));
    const worse = level(rules) > level(this.#rules);
    this.#rules = rules && { ...rules, allow: { ...NONE, ...rules.allow } };
    if (login) this.#login = login;
    if (this.allow) this.#missed.clear();
    else {
      this.#login = null;
      this.#via.clear();
    }
    if (this.#turnFirst) this.ask();
    return worse;
  }

  /**
   * Asks for a login unless a good one is here. Also while the traffic is used up: the server
   * tells only those who asked when the relay is back.
   */
  ask() {
    if ((!this.allow && !this.#usedUp) || this.#ready || Date.now() - this.#asked < ASK_EVERY_MS) return;
    this.#asked = Date.now();
    this.#ask();
  }

  /** Whether a link may be made over the relay now; a login is asked for, and not waited for. */
  get here() {
    this.ask();
    return this.#ready;
  }

  /** Whether a link may be made over the relay now; a login asked for just now is waited for. */
  async ready() {
    this.ask();
    while (!this.#ready) {
      if (!this.allow || Date.now() - this.#asked >= LOGIN_WAIT_MS) return false;
      await sleep(50);
    }
    return true;
  }

  /** The next link with `peer` goes over the relay, or not. */
  go(peer, on) {
    if (on) this.#via.add(peer);
    else {
      this.#via.delete(peer);
      this.#noUse.set(peer, Date.now());
    }
  }

  /** Whether the relay did not work with `peer` a moment ago. */
  failed(peer) { return Date.now() - (this.#noUse.get(peer) ?? -Infinity) < FAILED_MS; }

  /** The other side said so; false: nothing may go over a relay here. */
  heard(peer, on) {
    if (!this.allow) return false;
    this.go(peer, on);
    if (on) this.ask();
    return true;
  }

  /**
   * For a link with `peer` being made: null: a direct one; else the relay's `iceServers` (none:
   * no login here, the other side's relay alone carries it).
   */
  async over(peer) {
    const lately = Date.now() - (this.#noUse.get(peer) ?? -Infinity) < this.#waits[1];
    if (!(this.allow && this.#turnFirst && !lately) && !this.#via.has(peer)) return null;
    const ready = await this.ready();
    return ready ? iceServers(this.#login) : this.#via.has(peer) ? [] : null;
  }

  /** The relay's `iceServers`, for a link that also looks for a direct way; none: no login. */
  async servers() { return await this.ready() ? iceServers(this.#login) : []; }

  /**
   * A link with `peer` broke that had been up, `relayed`: over the relay or not. True: the next
   * one goes over it at once: that one was on it, or a direct one found beside it lately (it held for less than the first wait).
   */
  broke(peer, relayed) {
    if (!this.#rules) return false;
    const b = this.#backOf(peer), [first, max] = this.#waits;
    b.due = null;
    if (!relayed) b.soon = 0;
    if (b.returned === null) return relayed;
    const lately = Date.now() - b.returned < first;
    // The usual wait after the first such break, then longer each time; one that held starts over.
    b.wait = !lately ? null : b.wait === null ? first : Math.min(b.wait * 3, max);
    b.returned = null;
    return relayed || lately;
  }

  /** Nothing direct got through to `peer`, and there is no relay to go over. */
  noWay(peer) { if (this.#usedUp) this.#missed.add(peer); }

  /** Members with no connection only because the relay's traffic is used up. */
  get missed() { return [...this.#missed]; }

  /** A link with `peer` is open. */
  opened(peer) { this.#missed.delete(peer); }

  gone(peer) { for (const of of [this.#via, this.#noUse, this.#back, this.#missed]) of.delete(peer); }

  // The way back to a direct connection.

  #backOf(peer) {
    if (!this.#back.has(peer)) this.#back.set(peer, { wait: null, due: null, soon: 0, trying: false, returned: null });
    return this.#back.get(peer);
  }

  /**
   * Whether `peer`, on the relay now, is to be tried directly beside it: then it is, until `tried`.
   * `offers`: our side offers; the other one does the later tries itself.
   */
  due(peer, offers = true) {
    if (!this.#rules || this.#turnFirst) return false;
    const b = this.#backOf(peer), soon = b.wait === null ? SOON_MS[b.soon] : undefined;
    if (!offers && soon === undefined) return false;
    b.due ??= Date.now() + Math.min(soon ?? Infinity, b.wait ?? this.#waits[0]);
    if (b.trying || Date.now() < b.due) return false;
    return b.trying = true;
  }

  /** The try is over; `returned`: the pair is on a direct connection again. */
  tried(peer, returned) {
    const b = this.#backOf(peer);
    [b.trying, b.due] = [false, null];
    b.soon = returned ? 0 : b.soon + 1;
    if (!returned) return;
    b.returned = Date.now();
    this.#via.delete(peer);
  }
}
