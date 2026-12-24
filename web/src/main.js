import { pickLanguage, way } from './install.js';
import * as kept from './kept.js';
import { scan } from './qr.js';
import { keepProfile, readCode, signIn } from './signin.js';
import { STRINGS } from './strings.js';

const RELEASE = 'https://github.com/ArtemNA/backseat/releases/latest';
/** Where the page is published: the code in icons/page.svg says this. */
const PUBLISHED = 'https://artemna.github.io/backseat/';

const chosen = await kept.get('language').catch(() => null);
const lang = pickLanguage([chosen, ...navigator.languages], Object.keys(STRINGS));
const text = STRINGS[lang];
document.documentElement.lang = lang;

const element = (tag, content, props = {}) => Object.assign(document.createElement(tag), { textContent: content }, props);
const button = (content, act, props = {}) => {
  const made = element('button', content, { type: 'button', ...props });
  made.addEventListener('click', act);
  return made;
};
const quiet = content => element('p', content, { className: 'quiet' });
const body = document.getElementById('body');
const show = (...nodes) => body.replaceChildren(...nodes);

document.getElementById('about').textContent = text.about;

const languages = document.getElementById('language');
languages.ariaLabel = text.language;
languages.append(...Object.entries(STRINGS).map(([code, { name }]) => element('option', name, { value: code, selected: code === lang })));
languages.addEventListener('change', async () => {
  // Also what the worker's notifications are in.
  await kept.set({ language: languages.value }).catch(() => {});
  location.reload();
});

// iOS says it only its own way.
const standalone = matchMedia('(display-mode: standalone)').matches || navigator.standalone === true;

function showButton() {
  let prompt = null;
  const install = button(text.install, () => {
    // The event serves one click only; the browser sends another after a refusal.
    install.hidden = true;
    prompt?.prompt();
  }, { hidden: true });
  addEventListener('beforeinstallprompt', event => {
    event.preventDefault();
    prompt = event;
    install.hidden = false;
  });
  addEventListener('appinstalled', () => show(element('p', text.installed)));
  show(install, quiet(text.menu));
}

function showSteps() {
  const list = document.createElement('ol');
  list.append(...text.ios.map(step => element('li', step)));
  show(list);
}

/** On a computer the browser does not offer to install the page either. */
function onComputer() {
  document.querySelector('link[rel=manifest]').remove();
  document.getElementById('about').textContent = text.aboutPc;
}

function showWindows() {
  onComputer();
  const here = location.href.startsWith(PUBLISHED);
  show(
    element('a', text.download, { href: RELEASE, className: 'button' }),
    quiet(here ? text.onPhone : text.onPhoneLink),
    ...here ? [element('img', '', { src: 'icons/page.svg', alt: PUBLISHED, className: 'code' })] : [],
  );
}

function showDesktop() {
  onComputer();
  show(element('p', text.noApp), button(text.here, showApp, { className: 'link' }));
}

/** `said`: what the last try came to. */
async function showApp(said) {
  const profile = await kept.get('profile').catch(() => null);
  show(
    ...typeof said === 'string' ? [element('p', said, { role: 'alert' })] : [],
    ...profile ? [element('p', text.signedIn(profile.public.slice(0, 8)))] : [],
    button(profile ? text.again : text.signIn, showCamera),
    quiet(profile ? text.app : text.signInHow),
    element('a', text.check, { href: 'check.html' }),
  );
}

async function showCamera() {
  const stop = new AbortController();
  const [video, says] = [document.createElement('video'), quiet(text.signInHow)];
  show(video, says, button(text.cancel, () => stop.abort()));
  let why = 'camera';
  try {
    const engine = await import('../pkg/chat_web.js');
    await engine.default();
    const take = read => readCode(read) !== null || void (says.textContent = text.notOurs);
    const read = await scan(video, engine, { signal: stop.signal, take });
    if (read === null) return showApp();
    why = 'broken';
    says.textContent = '\u2026';
    show(says);
    const progress = part => { says.textContent = part === null ? text.say : text.taking(Math.floor(part * 100)); };
    // The PC may answer only while this page runs.
    const awake = await navigator.wakeLock?.request('screen').catch(() => null);
    try {
      await keepProfile(await signIn(readCode(read), device(), { progress }), engine);
    } finally {
      awake?.release();
    }
    showApp();
  } catch (error) {
    console.warn('sign in:', error);
    showApp(text.failed[error.message] ?? text.failed[why]);
  }
}

/** What the PC calls this device when it asks. */
const device = () => navigator.userAgent.match(/iPhone|iPad|Android|Macintosh|Linux/)?.[0].replace('Macintosh', navigator.maxTouchPoints > 1 ? 'iPad' : 'Mac') ?? '';

({
  windows: showWindows,
  desktop: showDesktop,
  app: showApp,
  ios: showSteps,
  'ios-inside': () => show(element('p', text.iosInside)),
  inside: () => show(element('p', text.inside)),
  button: showButton,
})[way({ ua: navigator.userAgent, touchPoints: navigator.maxTouchPoints, standalone })]();

navigator.serviceWorker?.register('./sw.js', { type: 'module', updateViaCache: 'none' }).catch(error => console.warn('service worker:', error));
