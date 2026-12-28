// A computer's screen, window or tab for our own stream (stream.js), with its sound where the
// browser gives it: Chrome on a Mac that of the whole system, Chrome on Linux a tab's, the others none.

/** A window may be made bigger or smaller at any time: looked at this often. */
const LOOK_MS = 1000;

/**
 * What of the picked surface's sound may be sent. The whole system's has the voices of the room in it, and
 * everyone would hear themselves, unless the browser takes this page's own sound out of it.
 */
export function soundOf(video, audio) {
  if (!audio) return null;
  const alone = video.getSettings().displaySurface === 'browser' || audio.getSettings().restrictOwnAudio === true;
  return alone ? audio : null;
}

/** `track` {track}: something else is shown from now on; `sized`: the same in another size; `lost`: it is over, stopped in the browser's own bar or gone with its window. */
export class Screen extends EventTarget {
  #media; #most; #timer = 0; #size = '';

  /** The picture and its sound (null: none); `track` null: nothing is picked. */
  track = null;
  sound = null;

  /** `most`: {height, fps}, as our stream has it. */
  constructor({ media = navigator.mediaDevices, most } = {}) {
    super();
    [this.#media, this.#most] = [media, most];
  }

  /** The browser asks what to show, in a tap. Picked anew, it takes the place of what was shown; not picked, that stays, and it throws. */
  async open() {
    const controller = globalThis.CaptureController && new CaptureController();
    // The preview stays in front of the picked window: nobody gets anything yet.
    try { controller?.setFocusBehavior('no-focus-change'); } catch { /* A browser that does not know it. */ }
    const stream = await this.#media.getDisplayMedia({
      video: this.#wanted(),
      audio: { echoCancellation: false, noiseSuppression: false, autoGainControl: false, channelCount: 2, restrictOwnAudio: true },
      systemAudio: 'include', windowAudio: 'system', selfBrowserSurface: 'exclude', surfaceSwitching: 'include',
      ...controller && { controller },
    });
    const [track] = stream.getVideoTracks(), [audio] = stream.getAudioTracks();
    const sound = soundOf(track, audio);
    if (!sound) audio?.stop();
    this.close();
    [this.track, this.sound, this.#size] = [track, sound, sizeOf(track)];
    // A game's motion matters more here than a text's edges.
    track.contentHint = 'motion';
    if (sound) sound.contentHint = 'music';
    track.addEventListener('ended', () => {
      if (this.track !== track) return;
      this.close();
      this.dispatchEvent(new Event('lost'));
    });
    this.#timer = setInterval(() => this.#look(), LOOK_MS);
    this.dispatchEvent(new CustomEvent('track', { detail: { track } }));
  }

  async resize(most) {
    if (most.height === this.#most.height && most.fps === this.#most.fps) return;
    this.#most = most;
    await this.track?.applyConstraints(this.#wanted()).catch(error => console.warn('screen:', error));
    this.#look();
  }

  close() {
    clearInterval(this.#timer);
    this.track?.stop();
    this.sound?.stop();
    this.track = this.sound = null;
  }

  /** No more than is sent: a big screen taken whole keeps the computer busy for nothing. */
  #wanted() { return { height: { max: this.#most.height }, frameRate: { ideal: this.#most.fps, max: this.#most.fps } }; }

  #look() {
    if (!this.track || sizeOf(this.track) === this.#size) return;
    this.#size = sizeOf(this.track);
    this.dispatchEvent(new Event('sized'));
  }
}

const sizeOf = track => { const { width, height } = track.getSettings(); return `${width}x${height}`; };
