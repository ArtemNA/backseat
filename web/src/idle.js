// Who stepped away in a room (crates/media/src/session.rs, `set_idle`), and whether this person
// did (crates/backseat-core/src/idle.rs).

const KIND = 'i/idle';
/** With nothing touched for so long the person is away; watching, one sits still for longer. The app's. */
const AFTER_MS = 10 * 60_000, AFTER_WATCHING_MS = 30 * 60_000;
const MAX_S = 30 * 24 * 3600;

/**
 * Since when the person is away (ms), null while here. A page behind another app or a locked
 * screen is away at once, as a locked PC; in voice they are here.
 */
export function awaySince({ hiddenAt, touchedAt, speaking, watching, now }) {
  if (speaking) return null;
  if (hiddenAt !== null) return hiddenAt;
  return now - touchedAt >= (watching ? AFTER_WATCHING_MS : AFTER_MS) ? touchedAt : null;
}

/** On a computer the page is in front of them for so long after a touch (the app's `in_hand`). */
const IN_HAND_MS = 2 * 60_000;

/**
 * Whether the person has the page in front of them: what comes is read then, and their phone stays
 * quiet. On a phone one reads or watches with nothing touched, and the screen goes off by itself.
 */
export function atHand({ computer, hiddenAt, focused, touchedAt, watching, now }) {
  if (hiddenAt !== null || (computer && !focused)) return false;
  return now - touchedAt < (computer ? IN_HAND_MS : watching ? AFTER_WATCHING_MS : AFTER_MS);
}

/** How long the question whether someone still watches waits for an answer. */
const ANSWER_MS = 60_000;

/** Whether someone still watches a stream that uses the server's traffic (`Relay.small`). */
export class Still {
  #since = null; #asked = null;

  /**
   * To be asked every few seconds. `small`: its rules, null: no such stream now. 'ask': whether
   * someone is there; 'here': someone is, the question goes; 'idle' (nobody answered) and
   * 'hidden' (too long out of sight): it stops; null: nothing to do.
   */
  look({ small, touchedAt, hiddenAt, now }) {
    if (!small) {
      const asked = this.#asked !== null;
      this.#since = this.#asked = null;
      return asked ? 'here' : null;
    }
    this.#since ??= now;
    if (small.hidden && hiddenAt !== null && now - Math.max(hiddenAt, this.#since) >= small.hidden) return this.#over('hidden');
    if (this.#asked !== null) {
      if (touchedAt < this.#asked) return now - this.#asked >= ANSWER_MS ? this.#over('idle') : null;
      this.#asked = null;
      return 'here';
    }
    if (!small.idle || now - Math.max(touchedAt, this.#since) < small.idle) return null;
    this.#asked = now;
    return 'ask';
  }

  #over(why) {
    this.#since = this.#asked = null;
    return why;
  }
}

/** One room's. `change`: a member left or came back. */
export class Idle extends EventTarget {
  #room; #since = null;

  /** Members who are away: id to since when (ms). */
  members = new Map();

  constructor(room) {
    super();
    this.#room = room;
    room.addEventListener('signal', ({ detail: { from, kind, payload } }) => { if (kind === KIND) this.#take(from, payload); });
    room.addEventListener('left', e => { if (this.members.delete(e.detail)) this.#changed(); });
    // They hear nothing when we are here: so it is for who just came.
    room.addEventListener('peer', e => { if (this.#since !== null) this.#tell(e.detail.id); });
    room.addEventListener('back', e => this.#tell(e.detail));
    room.addEventListener('welcome', () => {
      for (const id of this.members.keys()) if (!room.peers.has(id)) this.members.delete(id);
      if (this.#since !== null) this.#tellAll();
    });
  }

  /** This person is away since then (ms); null: here, or it is not to be shown. */
  set(since) {
    if ((since === null) === (this.#since === null)) return;
    this.#since = since;
    this.#tellAll();
  }

  #tellAll() { for (const id of this.#room.peers.keys()) this.#tell(id); }

  #tell(id) { this.#room.signal(id, KIND, this.#since === null ? '' : String(Math.max(0, Math.floor((Date.now() - this.#since) / 1000)))); }

  #take(id, said) {
    const was = this.members.has(id);
    if (/^\d+$/.test(said)) this.members.set(id, Date.now() - Math.min(Number(said), MAX_S) * 1000);
    else this.members.delete(id);
    if (was !== this.members.has(id)) this.#changed();
  }

  #changed() { this.dispatchEvent(new Event('change')); }
}
