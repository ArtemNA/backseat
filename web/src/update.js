// A new build of the app while this one runs. The worker (sw.js) downloads it whole and waits;
// here is when it takes over, which is a reload of the page. Whether it is new is told by its
// number: a worker may wait with this very build, or with the one before it, from a host's old copy.

import { BUILD } from './build.js';
import { mayReload } from './starts.js';

const CHECK_MS = 30 * 60_000;
/** Checks on coming back to the app are not closer than this. */
const AGAIN_MS = 60_000;
/** So long after the start nobody has begun anything yet. */
const START_MS = 8_000;
/** So long away and nobody is in the middle of anything (picking a file also hides the page). */
const AWAY_MS = 60_000;
const TICK_MS = 5_000;
/** So long after the person asked for it the page is loaded again, whatever the worker does. */
const ASKED_MS = 3_000;
const LOCK = 'backseat-busy ';

/** The newest build this phone has downloaded: each has a cache of its own (sw.js). */
const kept = async () => Math.max(0, ...(await caches.keys()).map(name => Number(/^backseat-(\d+)$/.exec(name)?.[1] ?? 0)));

/** Says 'change' when `ready` does. */
export class Update extends EventTarget {
  /** A new build is here and waits for a good moment. */
  ready = false;
  /** Why it is not now: 'voice', 'watching', 'file', 'text' or another word; null when it can. */
  busy = () => null;
  #workers; #locks; #reload; #page; #now; #may; #build; #newest;
  #registration = null;
  #lock = LOCK + crypto.randomUUID();
  #release = null;
  #checked; #started; #hiddenAt = null;
  #over = false; #asked = false;

  constructor({ workers = navigator.serviceWorker, locks = navigator.locks, reload = () => location.reload(), page = document, now = () => Date.now(), may = mayReload, build = BUILD, newest = kept } = {}) {
    super();
    [this.#workers, this.#locks, this.#reload, this.#page, this.#now, this.#may, this.#build, this.#newest] = [workers, locks, reload, page, now, may, build, newest];
    this.#started = this.#checked = now();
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
    this.#say(false);
    this.#take();
    // A worker may take over and not say so, or be gone already.
    if (!this.#over) setTimeout(() => this.#go(), ASKED_MS);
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

  async #look() {
    // With none active this is the first one, not an update.
    if (!this.#registration.waiting || !this.#registration.active || !await this.#newer()) return;
    this.#say();
    if (this.#calm()) this.#quietly();
  }

  async #newer() {
    return await this.#newest().catch(() => 0) > this.#build;
  }

  #say(ready = true) {
    if (this.ready === ready) return;
    this.ready = ready;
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
  async #changed() {
    if (!await this.#newer()) return;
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
