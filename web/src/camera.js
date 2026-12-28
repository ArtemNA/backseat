// The phone's camera and microphone for our own stream (stream.js), and the picture sent in the
// camera's place while the stream is paused.

import { here, isIos } from './install.js';

/** How long after the page is back in front a camera has to go on by itself (an iPhone's does). */
const WAKE_MS = 1500;
/** The pause's picture is drawn so often: whoever comes meanwhile gets it too. */
const CARD_MS = 1000;
const CARD = [1280, 720];

const wanted = (facing, height) => ({ facingMode: { ideal: facing }, width: { ideal: Math.round(height * 16 / 9) }, height: { ideal: height }, frameRate: { ideal: 30, max: 30 } });

/** `track` {track}: the picture comes by another track from now on; `lost`: the camera was taken away and does not open again. */
export class Camera extends EventTarget {
  #media; #ios; #height; #opening = null;

  /** 'user' (the front one) or 'environment'. */
  facing;
  /** What it shows now; null: closed. */
  track = null;

  constructor({ media = navigator.mediaDevices, ios = isIos(here()), facing = 'environment', height = 720 } = {}) {
    super();
    [this.#media, this.#ios, this.facing, this.#height] = [media, ios, facing, height];
  }

  /**
   * Opens it, in a tap. `sound`: the microphone's constraints, asked for in the same question; its
   * track comes back, null when there is none or it is not allowed.
   */
  async open(sound = null) {
    const video = wanted(this.facing, this.#height);
    let stream;
    try { stream = await this.#media.getUserMedia({ video, ...sound && { audio: sound } }); } catch (error) {
      if (!sound) throw error;
      // Maybe only the microphone is not to be had.
      stream = await this.#media.getUserMedia({ video });
    }
    this.#took(stream.getVideoTracks()[0]);
    return stream.getAudioTracks()[0] ?? null;
  }

  /** The other camera. A phone opens one at a time, so this one is closed first; back to it if the other does not open. */
  async flip() {
    const was = this.facing;
    this.facing = was === 'user' ? 'environment' : 'user';
    try { await this.#again(); } catch {
      this.facing = was;
      await this.#again().catch(() => this.dispatchEvent(new Event('lost')));
    }
  }

  /** The shorter side of the picture, in pixels. */
  async resize(height) {
    if (height === this.#height) return;
    this.#height = height;
    const { width, height: high, frameRate } = wanted(this.facing, height);
    await this.track?.applyConstraints({ width, height: high, frameRate }).catch(error => console.warn('camera:', error));
  }

  /** The page is in front again: an Android phone took the camera away, and the track does not say so. */
  async wake() {
    if (!this.track) return;
    if (this.#ios && this.track.readyState === 'live') {
      if (this.track.muted) await new Promise(done => setTimeout(done, WAKE_MS));
      if (!this.track || (this.track.readyState === 'live' && !this.track.muted)) return;
    }
    await this.#again().catch(() => this.dispatchEvent(new Event('lost')));
  }

  close() {
    this.track?.stop();
    this.track = null;
  }

  /** One at a time: closed and opened quickly, a phone says that the camera is busy. */
  #again() {
    const next = (this.#opening ?? Promise.resolve()).catch(() => {}).then(async () => {
      if (!this.track) return;
      this.track.stop();
      const stream = await this.#media.getUserMedia({ video: wanted(this.facing, this.#height) });
      const [track] = stream.getVideoTracks();
      // Closed meanwhile.
      if (!this.track) return track.stop();
      this.#took(track);
    });
    this.#opening = next;
    return next;
  }

  #took(track) {
    if (this.track !== track) this.track?.stop();
    this.track = track;
    // Taken by a call or another app.
    track.addEventListener('ended', () => { if (this.track === track && !globalThis.document?.hidden) this.#again().catch(() => this.dispatchEvent(new Event('lost'))); });
    this.dispatchEvent(new CustomEvent('track', { detail: { track } }));
  }
}

/** The pause's picture, as a track: two bars, understood in any language and by any app. */
export class Card {
  #canvas = null; #timer = 0; #track = null;

  get track() {
    if (this.#track) return this.#track;
    this.#canvas = Object.assign(document.createElement('canvas'), { width: CARD[0], height: CARD[1] });
    this.#draw();
    [this.#track] = this.#canvas.captureStream(30).getVideoTracks();
    return this.#track;
  }

  /** Drawn from now on, and at once: a page that was just hidden may soon be stopped. */
  show() {
    clearInterval(this.#timer);
    this.#timer = setInterval(() => this.#draw(), CARD_MS);
    for (const ms of [0, 40, 80, 160, 320]) setTimeout(() => this.#draw(), ms);
    return this.track;
  }

  hide() { clearInterval(this.#timer); }

  close() {
    this.hide();
    this.#track?.stop();
    this.#canvas = this.#track = null;
  }

  #draw() {
    const [w, h] = CARD, to = this.#canvas?.getContext('2d');
    if (!to) return;
    to.fillStyle = '#16171f';
    to.fillRect(0, 0, w, h);
    to.fillStyle = '#dcdde8';
    for (const x of [-70, 26]) to.fillRect(w / 2 + x, h / 2 - 80, 44, 160);
  }
}
