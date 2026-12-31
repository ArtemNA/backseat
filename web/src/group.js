// Finds a room on servers that work as one (crates/protocol, `Moved`), as the app does
// (crates/media/src/group.rs): goes where they send us, and asks the others when the one we know
// does not answer. A server sends us to another only with the user's word for it, once for each
// server that does so, or it could lead people anywhere.

/** Our own servers send people to one another with no question. */
const OFFICIAL = ['streamer-signaling.onrender.com'];
/** Servers asked at most in one search, and of these with no answer. */
const HOPS = 8, SILENT = 4;
/** Addresses kept for one server. */
const KEPT = 32;

const ANOTHER = 'the room is on another server: ', MAYBE = 'cannot reach server; ';
/** The error of a join that waits for the user's word (`agree`) to go to the server `to`; `silent`: ours does not answer. */
export const asking = (to, silent) => (silent ? MAYBE : '') + ANOTHER + to;
/** What such an error says: {to, silent}; null for any other. */
export const another = error => error?.startsWith(ANOTHER) ? { to: error.slice(ANOTHER.length), silent: false } : error?.startsWith(MAYBE + ANOTHER) ? { to: error.slice((MAYBE + ANOTHER).length), silent: true } : null;

const host = url => new URL(url).host;

/** Who may send us to others, by host; and to the address a room is saved with, the others of its group. */
let known;
function read() {
  if (known) return known;
  let kept = null;
  try { kept = JSON.parse(localStorage.getItem('groups')); } catch { /* a page that keeps nothing */ }
  const texts = list => Array.isArray(list) ? list.filter(u => typeof u === 'string') : [];
  return known = { trusted: new Set([...OFFICIAL, ...texts(kept?.trusted)]), others: new Map(Object.entries(kept?.others ?? {}).map(([url, list]) => [url, texts(list).filter(good)])) };
}
function keep() {
  try { localStorage.setItem('groups', JSON.stringify({ trusted: [...known.trusted], others: Object.fromEntries(known.others) })); } catch { /* asked again the next time */ }
}
const trusted = url => read().trusted.has(host(url));
function trust(url) {
  if (trusted(url)) return;
  read().trusted.add(host(url));
  keep();
}

/** Never from an encrypted connection to an open one. */
const safe = (from, to) => to.startsWith('wss:') || !from.startsWith('wss:');
const good = url => typeof url === 'string' && /^wss?:\/\//.test(url) && URL.canParse(url);

/** Forgets what was read, for tests. */
export const forget = () => { known = undefined; };

/** Where a room was last, and where else it may be. */
export class Way {
  /** The address the room is saved with, the server it is on, and the one to ask now. */
  #entry; #now; at;
  #others = []; #silent = new Set(); #from = null; #hops = 0; #asks = null; #free;

  /** `free`: a room the apps make for themselves. Only who has its secret code is there, and its server is chosen by that code: gone to with no question. */
  constructor(url, free = false) {
    this.#entry = this.#now = this.at = url;
    this.#free = free;
  }

  /** Those that did not answer, for the join. */
  get tried() { return [...this.#silent]; }
  /** The server the room is on, as far as known. */
  get url() { return this.#now; }
  /** Whether there is anyone else to ask. */
  get more() { return this.#all().length > 1 || this.#from !== null; }
  /** The host of one we would ask, had we the user's word (`agree`); null when there is none. */
  get other() {
    const known = this.#all(), other = this.#every().find(u => !known.includes(u));
    return other ? host(other) : null;
  }

  #every() {
    return [...new Set([this.#now, ...this.#others, this.#entry, ...read().others.get(this.#entry) ?? []])].filter(u => u === this.#now || safe(this.#now, u));
  }
  #all() {
    const free = this.#free || trusted(this.#now) || trusted(this.#entry);
    return this.#every().filter(u => free || u === this.#now || u === this.#entry);
  }

  /** The search is over, or begins anew. */
  #rest() { [this.at, this.#from, this.#hops] = [this.#now, null, 0]; this.#silent.clear(); }

  /** `at` let us in, and named the others of its group. */
  arrived(others = []) {
    // Named by one that may send us on: it may as well.
    if (trusted(this.#now) || trusted(this.#entry)) trust(this.at);
    this.#now = this.at;
    this.#asks = null;
    this.#others = others.filter(good);
    this.#rest();
    if (!this.#others.length || this.#free) return;
    const kept = read().others.get(this.#entry) ?? [];
    const all = [...new Set([...kept, ...this.#others, this.#now])].filter(u => u !== this.#entry).slice(0, KEPT);
    if (all.length === kept.length) return;
    read().others.set(this.#entry, all);
    keep();
  }

  /** `at` gave no answer. Whether there is another one to ask at once: then it is `at`. */
  failed() {
    this.#silent.add(this.at);
    // The one that sent us here takes the room itself, if most of them do not see this one either.
    const next = [this.#from, ...this.#all()].find(u => u && !this.#silent.has(u));
    this.#from = null;
    if (!next || this.#silent.size >= SILENT || ++this.#hops >= HOPS) return this.#rest(), false;
    this.at = next;
    return true;
  }

  /** `at` sent us to `to`: 'go' there at once, 'wait' and ask again, or the user is 'asked' (`agree`). */
  sent(to) {
    if (!good(to) || !safe(this.at, to)) return this.#rest(), 'wait';
    if (host(to) !== host(this.at) && !this.#free) {
      // Named by one that may send us on: it may as well.
      if ((trusted(this.#now) || trusted(this.#entry)) && this.#every().includes(this.at)) trust(this.at);
      if (!trusted(this.at)) return this.#asks = this.at, 'asked';
      trust(to);
    }
    if (this.#silent.has(to) || ++this.#hops >= HOPS) return this.#rest(), 'wait';
    [this.#from, this.at] = [this.at, to];
    return 'go';
  }

  /** The user lets the server that wanted to send us on do so. */
  agree() {
    const silent = !this.#asks;
    trust(this.#asks ?? this.#now);
    this.#asks = null;
    this.#rest();
    if (silent) this.failed();
  }
}
