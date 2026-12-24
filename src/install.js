// How this browser puts the app on the phone or the PC, and the page that says so.

/** iPadOS says it is a Mac; a Mac has no touch screen. */
export const isIos = ({ ua, touchPoints }) => /iPhone|iPad|iPod/.test(ua) || (/Macintosh/.test(ua) && touchPoints > 1);

/**
 * A phone or a tablet; an Android tablet that asks for desktop sites says it is Linux. `mouse`: the
 * browser is driven by one (`here`): then it is a Linux laptop whose screen takes a finger too.
 */
export const isPhone = ({ ua, touchPoints, mouse = false }) => !/Windows/.test(ua) && (/Android/.test(ua) || isIos({ ua, touchPoints }) || (touchPoints > 1 && !mouse));

/** A computer the app is not made for, a Mac or Linux: there the page is all of Backseat. */
export const isComputer = browser => !/Windows/.test(browser.ua) && !isPhone(browser);

/** This browser, as the functions here ask for it. */
export const here = () => ({ ua: navigator.userAgent, touchPoints: navigator.maxTouchPoints, mouse: globalThis.matchMedia?.('(pointer: fine)').matches ?? false });

/**
 * What the page shows: 'windows' (there is an app for it), 'app' (it runs installed), 'ios'
 * (Share, Add to Home Screen), 'ios-inside' (a browser inside another iPhone app: open in Safari
 * first), 'inside' (the same on Android), 'button' (the browser installs it itself, or its menu
 * does) or 'desktop' (a Mac or Linux: it runs in the browser, installed or not).
 */
export function way({ ua, touchPoints = 0, mouse = false, standalone = false }) {
  if (/Windows/.test(ua)) return 'windows';
  if (isComputer({ ua, touchPoints, mouse })) return 'desktop';
  if (standalone) return 'app';
  const inside = /FBAN|FBAV|Instagram|Line\/|Telegram|TikTok|musical_ly/.test(ua);
  if (isIos({ ua, touchPoints })) return inside || !/Safari\//.test(ua) ? 'ios-inside' : 'ios';
  return inside || /; wv\)/.test(ua) ? 'inside' : 'button';
}

/**
 * How a computer's browser installs the page: 'button' (it asks by itself), 'dock' (Safari: File,
 * Add to Dock; what the page keeps does not go along), 'menu' (Chrome and the like, by their menu)
 * or null (Firefox has none).
 */
export function install({ ua, asks = false }) {
  if (asks) return 'button';
  if (/Chrome\//.test(ua)) return 'menu';
  return /Macintosh/.test(ua) && /Version\/[\d.]+ Safari\//.test(ua) ? 'dock' : null;
}

/** A window of the app's own; "fullscreen" is not here, a tab can be that too. */
const WINDOWS = ['standalone', 'minimal-ui', 'window-controls-overlay'];
/** Sooner than this nobody has read the browser's question: it asked none. */
const UNASKED_MS = 300;

/**
 * Installs the page, and knows whether it is installed. Made before the page waits for anything: the
 * browser offers once, right after the page has loaded, and an offer nobody heard is lost.
 * `changed` is called when what `way` or `installed` say may be another.
 */
export class Installing {
  #win;
  #offer = null;
  #done = false;
  changed = () => {};

  constructor(win = globalThis) {
    this.#win = win;
    win.addEventListener('beforeinstallprompt', event => {
      event.preventDefault();
      this.#offer = event;
      this.changed();
    });
    win.addEventListener('appinstalled', () => {
      this.#offer = null;
      this.#done = true;
      this.changed();
    });
    // Chrome moves the tab it installed into the app's window, and the page runs on.
    for (const mode of WINDOWS) win.matchMedia(`(display-mode: ${mode})`).addEventListener?.('change', () => this.changed());
  }

  get offered() { return this.#offer !== null; }

  /** The page runs in the app's own window (iOS says it only its own way). */
  get installed() {
    const { navigator, sessionStorage } = this.#win;
    const is = mode => this.#win.matchMedia(`(display-mode: ${mode})`).matches;
    if (navigator.standalone === true) return true;
    const own = WINDOWS.some(is);
    try {
      // On the whole screen the window does not say whose it is: as it was before, also over a reload.
      if (!own && is('fullscreen')) return sessionStorage.getItem('installed') === 'yes';
      sessionStorage.setItem('installed', own ? 'yes' : 'no');
    } catch { /* a browser that keeps nothing */ }
    return own;
  }

  /** As `install`; null also when there is nothing left to install. */
  way() {
    const { navigator } = this.#win;
    return this.#done || this.installed ? null : install({ ua: navigator.userAgent, asks: this.offered || typeof navigator.install === 'function' });
  }

  /** The browser's own question, from a click. False: it asked none, so the way is its menu. */
  async now() {
    const offer = this.#offer, { navigator, performance } = this.#win;
    // Good for one click; the browser may send another after a refusal.
    this.#offer = null;
    const from = performance.now();
    try {
      if (offer) await offer.prompt();
      else await navigator.install();
      return true;
    } catch (error) {
      console.warn('install:', error);
      // A refusal by the person and one by the browser are the same error.
      return error.name === 'AbortError' && performance.now() - from > UNASKED_MS;
    }
  }
}

/** The first of the user's languages there are texts in, else English. One not chosen is null. */
export function pickLanguage(wanted, known) {
  return wanted.filter(Boolean).map(l => l.slice(0, 2).toLowerCase()).find(l => known.includes(l)) ?? 'en';
}
