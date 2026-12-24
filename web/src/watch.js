// Watching one member's stream: asks for it, asks again when the link was made anew, and finds
// out the formats the browser names but does not show.

const LOOK_MS = 2000;
/** How many looks in a row with packets and no picture mean that there will be none. */
const DARK_LOOKS = 3;
const DARK_PACKETS = 50;

/** What of `all` (an RTCStatsReport's values) is about the picture. */
export function picture(all) {
  const video = all.find(s => s.type === 'inbound-rtp' && s.kind === 'video');
  const codec = all.find(s => s.id === video?.codecId)?.mimeType?.split('/')[1];
  return { packets: video?.packetsReceived ?? 0, frames: video?.framesDecoded ?? 0, height: video?.frameHeight ?? 0, codec };
}

/** The formats to do without when what comes is not shown; none when only one is left. */
export function notShown(codec, formats) {
  if (formats.length < 2) return [];
  // Chromium does not say what came before it has shown any; H.264 every phone shows.
  const bad = formats.includes(codec) ? [codec] : formats.filter(name => name !== 'H264');
  return bad.length < formats.length ? bad : [];
}

/**
 * Events: `look` (every two seconds), `refused` {names} (formats this browser does not show: to
 * be kept for the next links), `end` (the streamer stopped or left).
 */
export class Watch extends EventTarget {
  #room; #links; #quality; #asked; #timer; #stop = new AbortController(); #last = null; #dark = 0;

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
    // Moved from the relay: the stream moves by itself.
    links.addEventListener('open', e => { if (e.detail.peer === streamer && !e.detail.moved) this.#ask(); }, { signal });
    links.addEventListener('path', e => { if (e.detail.peer === streamer && links.up(streamer)) this.fit(); }, { signal });
    this.#ask();
    this.#timer = setInterval(() => this.#look(), LOOK_MS);
  }

  /** Asks for the quality that is right now, if it is another. */
  fit() {
    const quality = this.#quality();
    if (quality === this.#asked) return;
    // The streamer's own has no word for a change: asked for anew.
    if (!quality) return this.#ask();
    this.#asked = quality;
    this.#room.signal(this.streamer, 'v/quality', quality);
  }

  stop() {
    if (this.#stop.signal.aborted) return;
    this.#stop.abort();
    clearInterval(this.#timer);
    this.#room.send({ type: 'unsubscribe', streamer: this.streamer });
  }

  #end() {
    this.stop();
    this.dispatchEvent(new Event('end'));
  }

  #ask() {
    this.#last = null;
    this.#dark = 0;
    const quality = this.#asked = this.#quality();
    this.#room.send({ type: 'unsubscribe', streamer: this.streamer });
    this.#room.send({ type: 'subscribe', streamer: this.streamer, ...quality ? { quality } : {} });
  }

  async #look() {
    const stats = await this.#links.stats(this.streamer);
    if (!stats || this.#stop.signal.aborted) return;
    const [last, seen] = [this.#last, { ...picture([...stats.values()]), at: Date.now() }];
    this.#last = seen;
    if (seen.frames) {
      this.#dark = 0;
      if (last) this.now = { height: seen.height, fps: Math.max(0, Math.round((seen.frames - last.frames) * 1000 / (seen.at - last.at))) };
    } else if (seen.packets > DARK_PACKETS && ++this.#dark >= DARK_LOOKS) {
      const names = notShown(seen.codec, this.#links.formats(this.streamer));
      this.#dark = 0;
      if (names.length) {
        this.dispatchEvent(new CustomEvent('refused', { detail: { names } }));
        // The link is made anew without them; its `open` asks again.
        this.#links.refuse(this.streamer, names);
      }
    }
    this.dispatchEvent(new Event('look'));
  }
}
