// Watching one member's stream: asks for it, asks again when the link was made anew, and finds
// out the formats the browser names but does not show.

const LOOK_MS = 2000;
/** How many looks in a row with packets and no picture mean that there will be none. */
const DARK_LOOKS = 3;
const DARK_PACKETS = 50;
/**
 * How many looks in a row with no picture on an open link before the stream is asked for once more.
 * That word alone changes nothing for a streamer who is just starting it; only after ANEW_LOOKS, and
 * twice as many each time, is it ended there and started anew.
 */
const AGAIN_LOOKS = 2, ANEW_LOOKS = 8;

/** What of `all` (an RTCStatsReport's values) is about the picture; its height as a size is called, the shorter side. */
export function picture(all) {
  const video = all.find(s => s.type === 'inbound-rtp' && s.kind === 'video');
  const codec = all.find(s => s.id === video?.codecId)?.mimeType?.split('/')[1];
  return { packets: video?.packetsReceived ?? 0, frames: video?.framesDecoded ?? 0, height: Math.min(video?.frameHeight ?? 0, video?.frameWidth || Infinity), codec };
}

/** Rates are over so many looks: one second's swings with every key frame. */
const RATE_LOOKS = 4;

/**
 * What comes of a stream now, from the statistics of its link, looked at each second: {width,
 * height, fps, kbit, codec, lost (per cent), relayed}; null before the second look. `kbit` is all
 * that the link brings (the picture, its sound, voice, what is sent again), as a relay counts it
 * but for the packets' outermost headers.
 */
export class Flow {
  #looks = [];

  look(all, at = Date.now()) {
    const of = id => all.find(s => s.id === id);
    const video = all.find(s => s.type === 'inbound-rtp' && s.kind === 'video');
    const pair = of(all.find(s => s.type === 'transport')?.selectedCandidatePairId) ?? all.find(s => s.type === 'candidate-pair' && s.nominated && s.state === 'succeeded');
    if (!video || !pair) { this.#looks = []; return null; }
    const now = { at, link: pair.id, bytes: pair.bytesReceived, frames: video.framesDecoded ?? 0, came: video.packetsReceived, lost: video.packetsLost };
    // Another way, or the stream asked for anew: counted from nothing.
    if (this.#looks.some(l => l.link !== now.link || l.bytes > now.bytes || l.came > now.came)) this.#looks = [];
    this.#looks = [...this.#looks, now].slice(-RATE_LOOKS - 1);
    const [was] = this.#looks, ms = at - was.at;
    if (ms <= 0) return null;
    const lost = Math.max(0, now.lost - was.lost), sent = now.came - was.came + lost;
    return {
      width: video.frameWidth ?? 0, height: video.frameHeight ?? 0, fps: Math.round((now.frames - was.frames) * 1000 / ms), kbit: Math.round((now.bytes - was.bytes) * 8 / ms),
      codec: of(video.codecId)?.mimeType?.split('/')[1] ?? null, lost: sent ? lost * 100 / sent : 0, relayed: [pair.localCandidateId, pair.remoteCandidateId].some(id => of(id)?.candidateType === 'relay'),
    };
  }
}

/** The formats to do without when what comes is not shown; none when only one is left. */
export function notShown(codec, formats) {
  if (formats.length < 2) return [];
  // Chromium does not say what came before it has shown any; H.264 every phone shows.
  const bad = formats.includes(codec) ? [codec] : formats.filter(name => name !== 'H264');
  return bad.length < formats.length ? bad : [];
}

/** Only a page says so. */
const OF_PAGES = ['live', 'paused', 'many'];
/** 'many': it has as many viewers as it can; 'relay': not over the server's relay; 'nolink', 'failed': an app cannot send. */
const TOLD = [...OF_PAGES, 'relay', 'nolink', 'failed'];

const NOTHING = { packets: 0, frames: 0 };

/** More than any stream has: a page that streams gives its own quality then. */
const MOST = '2160p120 50000';

/**
 * Events: `look` (every two seconds), `refused` {names} (formats this browser does not show: to
 * be kept for the next links), `asked` {anew} (once more, as nothing came), `end` (the streamer stopped or left).
 */
export class Watch extends EventTarget {
  #room; #links; #quality; #asked; #timer; #stop = new AbortController(); #last = null; #dark = 0; #quiet = 0; #patience = ANEW_LOOKS;
  /** What the link had brought when the stream was asked for: it counts on over all that was watched on it. */
  #before = NOTHING;
  /** The streamer is a page, not an app: it says what is of ours, and sends by itself once it can. */
  #page = false;

  /** What the streamer says of ours, one of `TOLD` or 'unknown'; null: nothing, as an app that sends. */
  told = null;
  /** The stream's height and frames a second, as shown now; null before the first picture. */
  now = null;

  /**
   * `quality()`: what to ask for now: "720p30 2000", or null for the streamer's own. It may depend on
   * the way the stream goes.
   */
  constructor(room, links, streamer, quality) {
    super();
    [this.#room, this.#links, this.streamer, this.#quality] = [room, links, streamer, quality];
    this.since = Date.now();
    const { signal } = this.#stop;
    const check = () => { if (!room.peers.get(streamer)?.streaming) this.#end(); };
    for (const type of ['left', 'peer', 'welcome']) room.addEventListener(type, check, { signal });
    // Asked for while the server was away: that word was lost. Watched already, it takes no second one.
    // What the streamer said meanwhile was lost too: 'paused' stayed over a picture that moves.
    const back = () => {
      this.told = null;
      this.#subscribe();
      // To its quality, said once more, a page answers with that anew. An app that has us as a
      // viewer still passes over the word before; the quality may be another by now.
      if (this.#page || this.#asked) this.#say();
    };
    room.addEventListener('welcome', e => { if (e.detail.resumed) back(); }, { signal });
    room.addEventListener('back', e => { if (e.detail === streamer) back(); }, { signal });
    // Moved from the relay: the stream moves by itself.
    links.addEventListener('open', e => { if (e.detail.peer === streamer && !e.detail.moved) this.#ask(); }, { signal });
    links.addEventListener('path', e => { if (e.detail.peer === streamer && links.up(streamer)) this.fit(); }, { signal });
    room.addEventListener('signal', ({ detail: { from, kind, payload } }) => {
      if (from !== streamer) return;
      // An app sends after all.
      if (kind === 's/via' && !this.#page) this.told = null;
      if (kind !== 's/state') return;
      if (OF_PAGES.includes(payload)) this.#page = true;
      // A word from a newer app: whatever it is, this page cannot show that.
      this.told = TOLD.includes(payload) ? payload : 'unknown';
      this.dispatchEvent(new Event('look'));
    }, { signal });
    this.#ask();
    this.#timer = setInterval(() => this.#look(), LOOK_MS);
  }

  /** Asks for the quality that is right now, if it is another. */
  fit() {
    const quality = this.#quality();
    if (quality === this.#asked) return;
    // An app has no word for the streamer's own: asked for anew. A page would give our place to who
    // waits for one, and takes the most there is as that.
    if (!quality && !this.#page) return this.#ask();
    this.#asked = quality;
    this.#say();
  }

  #say() { this.#room.signal(this.streamer, 'v/quality', this.#asked ?? MOST); }

  stop() {
    if (this.#stop.signal.aborted) return;
    this.#stop.abort();
    clearInterval(this.#timer);
    this.#room.send({ type: 'unsubscribe', streamer: this.streamer });
  }

  /** Whether there is nothing to come for now, by the streamer's own word. */
  get #waits() { return this.#page && this.told !== null && this.told !== 'live'; }

  #end() {
    this.stop();
    this.dispatchEvent(new Event('end'));
  }

  #ask() {
    this.#last = null;
    this.#dark = this.#quiet = 0;
    this.#count();
    this.#asked = this.#quality();
    this.#room.send({ type: 'unsubscribe', streamer: this.streamer });
    this.#subscribe();
  }

  async #count() {
    const before = this.#before = { ...NOTHING }, stats = await this.#links.stats(this.streamer);
    if (stats) Object.assign(before, picture([...stats.values()]));
  }

  #subscribe() {
    const quality = this.#asked;
    this.#room.send({ type: 'subscribe', streamer: this.streamer, ...quality ? { quality } : {} });
  }

  async #look() {
    const stats = await this.#links.stats(this.streamer);
    if (!stats || this.#stop.signal.aborted) return;
    const [last, seen] = [this.#last, { ...picture([...stats.values()]), at: Date.now() }];
    this.#last = seen;
    // A link made anew counts from nothing.
    if (seen.frames < this.#before.frames || seen.packets < this.#before.packets) this.#before = NOTHING;
    const [frames, packets] = [seen.frames - this.#before.frames, seen.packets - this.#before.packets];
    // Out of sight a phone may decode nothing: that says nothing of the format.
    if (globalThis.document?.hidden) this.#dark = this.#quiet = 0;
    else if (frames) {
      this.#dark = this.#quiet = 0;
      if (last) this.now = { height: seen.height, fps: Math.max(0, Math.round((seen.frames - last.frames) * 1000 / (seen.at - last.at))) };
    } else if (packets > DARK_PACKETS && ++this.#dark >= DARK_LOOKS) {
      // The format of what was shown before may only be said still.
      const names = notShown(seen.codec === this.#before.codec ? undefined : seen.codec, this.#links.formats(this.streamer));
      this.#dark = 0;
      if (names.length) {
        this.dispatchEvent(new CustomEvent('refused', { detail: { names } }));
        // The link is made anew without them; its `open` asks again.
        this.#links.refuse(this.streamer, names);
      }
    } else if (this.#links.up(this.streamer) && !this.#waits) {
      const anew = ++this.#quiet >= this.#patience;
      if (anew) {
        this.#patience *= 2;
        this.#ask();
      } else if (this.#quiet === AGAIN_LOOKS) this.#subscribe();
      if (anew || this.#quiet === AGAIN_LOOKS) this.dispatchEvent(new CustomEvent('asked', { detail: { anew } }));
    }
    this.dispatchEvent(new Event('look'));
  }
}
