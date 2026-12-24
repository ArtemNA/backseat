// How loud each sound is by itself: voice and the stream. An iPhone lets no page set an element's
// volume, so there the sound goes through Web Audio, and only when it is not at its loudest: a
// phone that is locked may stop Web Audio, and voice behind a locked screen must go on.

/** Whether `element.volume` does something here. */
const settable = element => {
  element.volume = 0.5;
  const can = element.volume === 0.5;
  element.volume = 1;
  return can;
};

export class Loudness {
  #make; #context = null; #can; #ways = new Map();

  constructor({ context = () => new AudioContext(), can = settable(new Audio()) } = {}) {
    [this.#make, this.#can] = [context, can];
  }

  /** Whether an element plays its own sound at any volume; else a video's needs an element beside it. */
  get own() { return this.#can; }

  /** `element` gets `tracks` (sound only) at `volume`, 0 to 1. In a tap, or an iPhone gives nothing below 1. */
  set(element, tracks, volume) {
    if (this.#can) {
      element.volume = volume;
      this.#direct(element, tracks);
      return;
    }
    const was = this.#ways.get(element);
    if (was && same(was.tracks, tracks)) {
      was.gain.gain.value = volume;
      was.volume = volume;
      if (volume < 1) this.#wake();
      return;
    }
    this.drop(element);
    if (volume === 1 || !tracks.length) return this.#direct(element, tracks);
    const context = this.#wake();
    const source = context.createMediaStreamSource(new MediaStream(tracks)), gain = context.createGain(), out = context.createMediaStreamDestination();
    gain.gain.value = volume;
    source.connect(gain).connect(out);
    this.#ways.set(element, { tracks, volume, source, gain, out });
    this.#route(element);
  }

  /** `element` plays nothing more. */
  drop(element) {
    const way = this.#ways.get(element);
    way?.source.disconnect();
    way?.gain.disconnect();
    this.#ways.delete(element);
  }

  #wake() {
    if (!this.#context) {
      this.#context = this.#make();
      this.#context.addEventListener('statechange', () => { for (const element of this.#ways.keys()) this.#route(element); });
    }
    // Refused outside a tap: then the sound goes directly.
    if (this.#context.state !== 'running') this.#context.resume().catch(() => {});
    return this.#context;
  }

  /** Back in front, or in a tap: what the phone stopped goes on. */
  wake() { if (this.#ways.size) this.#wake(); }

  /** Through Web Audio while it runs, else as it comes: louder than asked, but heard. */
  #route(element) {
    const { tracks, out } = this.#ways.get(element);
    this.#direct(element, this.#context.state === 'running' ? out.stream.getAudioTracks() : tracks);
  }

  #direct(element, tracks) {
    if (element.srcObject && same(element.srcObject.getTracks(), tracks)) return;
    element.srcObject = tracks.length ? new MediaStream(tracks) : null;
    if (tracks.length) element.play().catch(() => {});
  }
}

const same = (a, b) => a.length === b.length && a.every((t, i) => t === b[i]);
