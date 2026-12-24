// A new build of the app while this one runs. The worker (sw.js) downloads it whole and waits;
// here is when it takes over, which is a reload of the page.

import { mayReload } from './starts.js';

const CHECK_MS = 30 * 60_000;
/** Checks on coming back to the app are not closer than this. */
const AGAIN_MS = 60_000;
/** So long after the start nobody has begun anything yet. */
const START_MS = 8_000;
/** So long away and nobody is in the middle of anything (picking a file also hides the page). */
const AWAY_MS = 60_000;
const TICK_MS = 5_000;
const LOCK = 'backseat-busy ';

/** Says 'change' when `ready` does. */
export class Update extends EventTarget {
  /** A new build is here and waits for a good moment. */
  ready = false;
  /** Why it is not now: 'voice', 'watching', 'file', 'text' or another word; null when it can. */
  busy = () => null;
  #workers; #locks; #reload; #page; #now; #may;
  #registration = null;
  #lock = LOCK + crypto.randomUUID();
  #release = null;
  #checked; #started; #hiddenAt = null;
  #had; #over = false; #asked = false;

  constructor({ workers = navigator.serviceWorker, locks = navigator.locks, reload = () => location.reload(), page = document, now = () => Date.now(), may = mayReload } = {}) {
    super();
    [this.#workers, this.#locks, this.#reload, this.#page, this.#now, this.#may] = [workers, locks, reload, page, now, may];
    this.#started = this.#checked = now();
    this.#had = Boolean(workers.controller);
  }

  async start() {
    this.#workers.addEventListener('controllerchange', () => this.#changed());
    this.#page.addEventListener('visibilitychange', () => this.#seen());
    setInterval(() => this.tick(), TICK_MS);
    const registration = this.#registration = await this.#workers.register('./sw.js', { type: 'module', updateViaCache: 'none' });
    registration.addEventListener('updatefound', () => this.#follow(registration.installing));
    this.#follow(registration.installing);
    this.#look();
  }

  /** The person asked: whatever they are doing. */
  now() {
    this.#asked = true;
    this.#take();
  }

  /** Now and then: tells the other tabs whether this one is busy, and updates when it may. */
  tick() {
    this.#tell();
    if (this.#now() - this.#checked >= CHECK_MS) this.#check();
    if (this.#calm()) this.#quietly();
  }

  #follow(worker) {
    worker?.addEventListener('statechange', () => this.#look());
  }

  #look() {
    // With none active this is the first one, not an update.
    if (!this.#registration.waiting || !this.#registration.active) return;
    this.#say();
    if (this.#calm()) this.#quietly();
  }

  #say() {
    if (this.ready) return;
    this.ready = true;
    this.dispatchEvent(new Event('change'));
  }

  #check() {
    this.#checked = this.#now();
    // With no network: next time.
    this.#registration?.update().catch(() => {});
  }

  #seen() {
    if (this.#page.hidden) {
      this.#hiddenAt = this.#now();
      return;
    }
    if (this.#calm()) this.#quietly();
    this.#hiddenAt = null;
    if (this.#now() - this.#checked >= AGAIN_MS) this.#check();
  }

  #calm() {
    const now = this.#now();
    return now - this.#started < START_MS || (this.#hiddenAt !== null && now - this.#hiddenAt >= AWAY_MS);
  }

  /** Updates if nobody is busy, here or in another tab: they all get the new build at once. */
  async #quietly() {
    if (!this.ready) return;
    const { held = [] } = await this.#locks?.query() ?? {};
    if (held.some(({ name }) => name.startsWith(LOCK) && name !== this.#lock) || this.busy()) return;
    this.#take();
  }

  #take() {
    if (this.#over) return this.#go();
    this.#registration?.waiting?.postMessage('use');
  }

  /** The new build has taken over; until a reload this page goes on with what it has loaded. */
  #changed() {
    if (!this.#had) { this.#had = true; return; }
    this.#over = true;
    if (this.#asked || !this.busy()) return this.#go();
    this.#say();
  }

  #go() {
    // By itself no more than once a minute; then it is only offered.
    if (!this.#asked && !this.#may()) return this.#say();
    this.#release?.();
    this.#reload();
  }

  #tell() {
    const busy = Boolean(this.busy());
    if (busy === Boolean(this.#release)) return;
    if (!busy) { this.#release(); this.#release = null; return; }
    this.#locks?.request(this.#lock, () => new Promise(done => { this.#release = done; })).catch(() => {});
  }
}
