// This device's own stream in a room: who watches it, what each of them gets, and how it goes on
// over lost connections (crates/media/src/session.rs and host.rs, the streamer's side). Where the
// picture comes from is not known here (camera.js, screen.js); the links send it (links.js). A browser
// encodes for each viewer apart, so there are few of them.

/** Viewers at once: on direct links, and over the server's relay. */
export const MOST_DIRECT = 3, MOST_RELAYED = 1;
/** Over the relay at most this, whatever was asked for and chosen; less if its rules say less. */
const RELAYED = { height: 720, fps: 30, kbit: 4000 };
/** The bitrates there are to go down to (`KBIT_PRESETS`, crates/media/src/config.rs). */
const KBITS = [2000, 4000, 8000, 12000, 15000, 20000, 35000, 50000];
const SIZES = [720, 1080, 1440, 2160], RATES = [30, 60, 120];
/** A viewer who fell behind asks to be sent no picture for so long; never longer than this. */
const CATCHUP_MOST_MS = 5000;
/** The clock's pings on the pair's own link (crates/media/src/chat.rs, `CLOCK_PING`). */
const PING = 'clk? ', PONG = 'clk! ';

/** "720p30 4000" as {height, fps, kbit}; the bitrate is `most`'s when none is said; null: no quality. */
export function parseQuality(said, most) {
  const [, height, fps, kbit] = /^\s*(\d+)p(\d+)(?:\s+(\d+))?\s*$/.exec(said ?? '')?.map(Number) ?? [];
  if (!SIZES.includes(height) || !RATES.includes(fps)) return null;
  return { height, fps, kbit: kbit || most.kbit };
}

/** What a viewer who asked for `want` (null: nothing special) gets: never above `most` in anything (the app's `clamp_to`). */
export function clampTo(want, most) {
  if (!want) return { ...most };
  const below = KBITS.filter(k => k < most.kbit);
  return {
    height: Math.min(want.height, most.height), fps: Math.min(want.fps, most.fps),
    kbit: want.kbit >= most.kbit ? most.kbit : below.filter(k => k <= want.kbit).at(-1) ?? below[0] ?? most.kbit,
  };
}

/** `change`: it started or stopped, or who watches changed. */
export class Stream extends EventTarget {
  #room; #links; #times; #lets; #hears; #viewers = new Map(); #most = null; #video = null; #sound = null; #forAll = false; #card = null; #began = 0; #unsaid = false;

  /**
   * `lets(id)`: whether a member is let in (`RoomChat`): nobody else gets anything. `hears(id)`:
   * whether they get the stream's sound; not who hears the same microphone in voice.
   */
  constructor(room, links, times, { lets, hears = () => true }) {
    super();
    [this.#room, this.#links, this.#times, this.#lets, this.#hears] = [room, links, times, lets, hears];
    room.addEventListener('subscribe', ({ detail: { viewer, quality } }) => {
      if (!this.on) return;
      const before = this.#viewers.get(viewer);
      clearTimeout(before?.held);
      // Asked again: given anew if there is still a place, which they keep; else it ends.
      if (before?.gets) links.send(viewer, null);
      this.#viewers.set(viewer, { asked: quality ?? null, gets: null, state: before?.state ?? null, relayed: before?.relayed, held: null });
      // Older apps (0.5.4) wait for this word.
      room.signal(viewer, 's/via', '2');
      this.relet();
    });
    room.addEventListener('unsubscribe', e => this.#gone(e.detail.viewer));
    room.addEventListener('left', e => this.#gone(e.detail));
    room.addEventListener('signal', ({ detail: { from, kind, payload } }) => { if (kind.startsWith('v/')) this.#take(from, kind.slice(2), payload); });
    // In again, maybe as someone new: the server knows nothing of a stream then.
    room.addEventListener('welcome', () => {
      // Stopped while the server was away: that word was lost.
      if (!this.on) return void (this.#unsaid && (this.#unsaid = room.send({ type: 'set_streaming', streaming: false }) === false));
      room.send({ type: 'set_streaming', streaming: true });
      // Said before that word, it was not taken from someone who does not stream.
      this.#times.streams(this.#times.stream);
      // What was told while it was away may be lost.
      for (const viewer of this.#viewers.values()) viewer.said = null;
      this.relet();
    });
    room.addEventListener('back', ({ detail: id }) => {
      if (!this.#viewers.has(id)) return;
      this.#viewers.get(id).said = null;
      this.relet();
    });
    links.addEventListener('text', ({ detail: { peer, text } }) => {
      if (this.on && typeof text === 'string' && text.startsWith(PING) && this.#viewers.has(peer)) links.sendText(peer, `${PONG}${text.slice(PING.length)} ${this.#running()}`);
    });
    for (const type of ['open', 'closed', 'path']) links.addEventListener(type, () => this.relet());
  }

  get on() { return this.#video !== null; }
  get paused() { return this.#card !== null; }
  /** The best that anyone gets: {height, fps, kbit}. */
  get quality() { return this.#most; }

  /** Those who asked for it: {id, state: 'live' (they get it), 'many' or 'relay' (they do not: too many, or not over the relay), null (not connected yet)}. */
  get viewers() { return [...this.#viewers].map(([id, { state }]) => ({ id, state })); }

  start({ video, sound = null }, quality) {
    [this.#video, this.#sound, this.#most, this.#card, this.#began] = [video, sound, quality, null, performance.now()];
    this.#viewers.clear();
    this.#room.send({ type: 'set_streaming', streaming: true });
    this.#times.streams(Date.now());
    this.#changed();
  }

  stop() {
    if (!this.on) return;
    this.#video = this.#sound = this.#card = null;
    for (const [id, { held }] of this.#viewers) {
      clearTimeout(held);
      this.#links.send(id, null);
    }
    this.#viewers.clear();
    this.#unsaid = this.#room.send({ type: 'set_streaming', streaming: false }) === false;
    this.#times.streams(null);
    this.#changed();
  }

  /** Another picture in its place (the other camera), another sound (null: none), another quality at most. */
  setVideo(track) { if (this.on) { this.#video = track; this.relet(); } }
  /** `forAll`: it is not the microphone, so also for those who hear that in voice. */
  setSound(track, forAll = false) {
    if (this.#sound === track && this.#forAll === forAll) return;
    [this.#sound, this.#forAll] = [track, forAll];
    this.relet();
  }
  setQuality(quality) { this.#most = quality; this.relet(); }

  /** The picture has another size now: each viewer's is made from it anew. */
  resized() { for (const [id, { gets }] of this.#viewers) if (gets) this.#links.send(id, gets); }

  /** Sends `card`, a picture that says so, in the picture's place and no sound; null: goes on. */
  pause(card) {
    if (!this.on || card === this.#card) return;
    this.#card = card;
    this.relet();
  }

  /** Each viewer gets what is right for them now, or nothing. */
  relet() {
    if (!this.on) return;
    let direct = 0, relayed = 0;
    const all = [...this.#viewers].map(([id, viewer]) => ({ id, viewer, limits: this.#links.outward(id) }));
    // Who gets it already first: another one's link breaking or moving takes nobody's place.
    // Then who moved between the relay and a direct link, then who waits.
    const turn = ({ viewer, limits }) => viewer.state !== 'live' ? 2 : viewer.relayed === (limits !== null) ? 0 : 1;
    for (const { id, viewer, limits } of all.sort((a, b) => turn(a) - turn(b))) {
      let [state, onRelay] = [null, limits !== null];
      if (this.#lets(id) && this.#links.up(id)) {
        // Off the relay with no direct place free: they keep the relay's place, and as small a
        // picture (as many are encoded as before), until a direct one is.
        if (!limits && direct >= MOST_DIRECT && viewer.state === 'live' && viewer.relayed) onRelay = true;
        state = limits && !limits.stream ? 'relay' : (onRelay ? relayed++ < MOST_RELAYED : direct++ < MOST_DIRECT) ? 'live' : 'many';
      }
      const most = onRelay ? this.#overRelay(limits ?? RELAYED) : this.#most;
      const gets = state === 'live' ? {
        video: this.#card ?? this.#video, sound: !this.#card && (this.#forAll || this.#hears(id)) ? this.#sound : null,
        ...clampTo(parseQuality(viewer.asked, most), most), held: Boolean(viewer.held),
      } : null;
      if (!same(gets, viewer.gets)) this.#links.send(id, gets);
      // Told to a page, which shows it; the app shows why nothing comes.
      const says = state === 'live' && this.#card ? 'paused' : state;
      if (says && says !== viewer.said) this.#room.signal(id, 's/state', says);
      Object.assign(viewer, { gets, state, relayed: onRelay, said: says });
    }
    this.#changed();
  }

  #overRelay(limits) {
    const kbit = Math.min(this.#most.kbit, RELAYED.kbit, limits.kbit);
    return { height: Math.min(this.#most.height, RELAYED.height), fps: Math.min(this.#most.fps, RELAYED.fps), kbit };
  }

  #take(id, kind, payload) {
    const viewer = this.on && this.#viewers.get(id);
    if (!viewer) return;
    if (kind === 'ping') this.#room.signal(id, 's/pong', `${payload} ${this.#running()}`);
    else if (kind === 'quality') {
      if (!parseQuality(payload, this.#most)) return;
      viewer.asked = payload;
      // Asked by one who was away too, who may have missed what was said.
      viewer.said = null;
      this.relet();
    } else if (kind === 'catchup' && Number(payload) > 0) {
      clearTimeout(viewer.held);
      viewer.held = setTimeout(() => { viewer.held = null; this.relet(); }, Math.min(Number(payload), CATCHUP_MOST_MS));
      this.relet();
    }
  }

  #gone(id) {
    const viewer = this.#viewers.get(id);
    if (!viewer) return;
    clearTimeout(viewer.held);
    this.#viewers.delete(id);
    this.#links.send(id, null);
    // There may be room for one who waited.
    this.relet();
  }

  /** For how long the stream goes on (ns), which the viewers' clocks follow. */
  #running() { return Math.round((performance.now() - this.#began) * 1e6); }

  #changed() { this.dispatchEvent(new Event('change')); }
}

const same = (a, b) => a === b || (a && b && Object.keys(a).every(key => a[key] === b[key])) || false;
