// How loud each sound is by itself: voice and the stream. An iPhone lets no page set an element's
// volume, so there the sound goes through Web Audio, and only when it is not at its loudest: a
// phone that is locked may stop Web Audio, and voice behind a locked screen must go on.

import { isIos } from './install.js';

/**
 * Whether `element.volume` does something here. Not tried but known: an iPhone gives back the
 * volume just set, and only a moment later is it 1 again, with nothing of it heard.
 */
const settable = () => !isIos({ ua: navigator.userAgent, touchPoints: navigator.maxTouchPoints });

/** The loudest of what an analyser heard just now, 0 to 1. */
const peak = analyser => {
  const heard = new Float32Array(analyser.fftSize);
  analyser.getFloatTimeDomainData(heard);
  return heard.reduce((most, x) => Math.max(most, Math.abs(x)), 0).toFixed(3);
};

export class Loudness {
  #make; #context = null; #can; #ways = new Map();

  constructor({ context = () => new AudioContext(), can = settable() } = {}) {
    [this.#make, this.#can] = [context, can];
  }

  /** Whether an element plays its own sound at any volume; else a video's needs an element beside it. */
  get own() { return this.#can; }

  /** In a tap, before a volume is set: an iPhone starts Web Audio, and an element later by itself, only so. */
  ready(...elements) {
    if (this.#can) return;
    this.#wake();
    for (const element of elements) if (!element.srcObject) element.play().catch(() => {});
  }

  /** `element` gets `tracks` (sound only) at `volume`, 0 to 1. At 0 the caller mutes it as well. */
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
    const source = context.createMediaStreamSource(new MediaStream(tracks)), gain = context.createGain(), out = context.createMediaStreamDestination(), [before, after] = [context.createAnalyser(), context.createAnalyser()];
    gain.gain.value = volume;
    source.connect(gain).connect(out);
    source.connect(before);
    gain.connect(after);
    this.#ways.set(element, { tracks, volume, source, gain, out, before, after });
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

  /** How `element` sounds now, for who looks for what is wrong (`StreamLog`). */
  said(element) {
    const way = this.#ways.get(element), context = this.#context;
    const plays = `${element.paused ? 'paused' : 'plays'}${element.muted ? ' muted' : ''}`;
    const audio = `volume ${this.#can ? element.volume : 'not settable'}, web audio ${context ? `${context.state} ${context.sampleRate}` : 'none'}`;
    if (!way) return `${element.srcObject ? 'direct' : 'nothing'} ${plays}, ${audio}`;
    const through = same(element.srcObject?.getTracks() ?? [], way.out.stream.getAudioTracks());
    return `${through ? 'through gain' : 'direct'} ${plays}, ${audio}, gain ${way.gain.gain.value} of ${way.volume}, peak ${peak(way.before)} to ${peak(way.after)}, track ${way.tracks.map(t => `${t.readyState}${t.muted ? ' muted' : ''}`).join()}`;
  }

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
