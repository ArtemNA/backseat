// Since when each member of a room is in voice or streams, and since when there is someone in
// voice at all (crates/media/src/since.rs): the server knows neither, so the members tell each
// other for how long already.

const KIND = 'e/', MAX_S = 30 * 24 * 3600;
/** Who joins voice before hearing who is in it takes it for empty; those in it answer within this. */
const HEARING_MS = 5000;
/** Someone is, for we do not know how long: later than any time, so that a told one is taken. */
const UNKNOWN = Infinity;

const ago = (said, now) => /^\d+$/.test(said ?? '') ? now - Math.min(Number(said), MAX_S) * 1000 : null;
const secs = (at, now) => Math.max(0, Math.floor((now - at) / 1000));

/** `change`: a time was told. */
export class Times extends EventTarget {
  #room; #mine = null; #stream = null; #anyone = null; #voice = new Map(); #live = new Map(); #told = new Set();

  constructor(room) {
    super();
    this.#room = room;
    room.addEventListener('signal', ({ detail: { from, kind, payload } }) => { if (kind.startsWith(KIND)) this.#take(from, kind.slice(KIND.length), payload); });
    room.addEventListener('left', e => { this.#live.delete(e.detail); this.#told.delete(e.detail); });
    room.addEventListener('peer', ({ detail: { id, streaming } }) => {
      if (!streaming) this.#live.delete(id);
      else if (!this.#live.has(id)) this.#live.set(id, Date.now());
      this.#tellLive(id);
    });
    room.addEventListener('back', ({ detail: id }) => {
      this.#told.delete(id);
      this.#tellLive(id);
    });
    room.addEventListener('welcome', ({ detail: { resumed } = {} }) => {
      for (const { id, streaming } of room.peers.values()) {
        if (!streaming) this.#live.delete(id);
        // One that streamed before we came says since when; one that began in a break, now or so.
        else if (!this.#live.has(id)) this.#live.set(id, resumed ? Date.now() : UNKNOWN);
      }
      // As someone new here, or not: whoever came in the break has not heard it.
      this.#told.clear();
      for (const id of room.peers.keys()) this.#tellLive(id);
    });
  }

  /** Since when (ms) the member `id` is in voice; null: is not, or it is not known. The same for the rest. */
  voice(id) { return known(this.#voice.get(id)); }
  live(id) { return known(this.#live.get(id)); }
  get mine() { return this.#mine; }
  /** The same of our own stream. */
  get stream() { return this.#stream; }
  get anyone() { return known(this.#anyone); }

  /** We are in voice, since `began` when it only moved here. */
  joined(began) {
    this.#mine = began ?? Date.now();
    this.#anyone = this.#anyone === null ? this.#mine : this.#anyone;
  }

  left() {
    this.#mine = null;
    this.#look();
  }

  /** We stream since `at` (ms); null: no more. */
  streams(at) {
    this.#stream = at;
    this.#told.clear();
    for (const id of this.#room.peers.keys()) this.#tellLive(id);
  }

  /** Once to each: who was here as it began knows it too, but may have missed the server's word. */
  #tellLive(id) {
    if (this.#stream === null || this.#told.has(id)) return;
    this.#told.add(id);
    this.#room.signal(id, `${KIND}live`, String(secs(this.#stream, Date.now())));
  }

  /** `id` is in voice; `fresh`: joined just now. */
  entered(id, fresh) {
    if (this.#voice.has(id)) return;
    const now = Date.now();
    this.#voice.set(id, fresh ? now : UNKNOWN);
    if (this.#anyone === null) this.#anyone = fresh ? now : UNKNOWN;
    // They were in before us, though we took it for empty.
    else if (!fresh && now - this.#anyone <= HEARING_MS) this.#anyone = UNKNOWN;
  }

  gone(id) {
    this.#voice.delete(id);
    this.#look();
  }

  /** Tells `id` for how long we are in voice, and for how long someone is. */
  tell(id) {
    const now = Date.now(), { anyone } = this;
    this.#room.signal(id, `${KIND}voice`, [this.#mine, anyone].filter(at => at !== null).map(at => secs(at, now)).join(' '));
  }

  #look() { if (this.#mine === null && !this.#voice.size) this.#anyone = null; }

  #take(id, kind, payload) {
    const now = Date.now(), [theirs, anyone] = payload.split(' ').map(said => ago(said, now));
    if (theirs === null) return;
    if (kind === 'live' && this.#room.peers.get(id)?.streaming) this.#live.set(id, theirs);
    else if (kind === 'voice' && this.#voice.has(id)) {
      this.#voice.set(id, theirs);
      // Whoever knows of the longest is right.
      if (anyone != null) this.#anyone = Math.min(this.#anyone, anyone);
    } else return;
    this.dispatchEvent(new Event('change'));
  }
}

const known = at => Number.isFinite(at) ? at : null;

/** Whole minutes since `at` (ms); null: not known. */
export const minutes = at => at === null ? null : Math.max(0, Math.floor((Date.now() - at) / 60_000));
