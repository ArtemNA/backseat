import { DEFAULTS, showApp as showRooms } from './app.js';
import { Backseat, ICE } from './backseat.js';
import { way as wayIn } from './desktop.js';
import { takeInvites } from './invite.js';
import { here, Installing, isComputer, pickLanguage, way } from './install.js';
import * as kept from './kept.js';
import { rooms } from './only.js';
import { newProfile } from './profile.js';
import { scan } from './qr.js';
import { keepProfile, readCode, signIn } from './signin.js';
import { startWait } from './starts.js';
import { STRINGS, textsFor } from './strings.js';
import { Update } from './update.js';

const RELEASE = 'https://github.com/ArtemNA/backseat/releases/latest';
/** Where the page is published: the code in icons/page.svg says this. */
const PUBLISHED = 'https://artemna.github.io/backseat/';

/** Before the first `await` here: the browser's offer does not wait. */
const installing = new Installing();

const takeRooms = rooms();
/**
 * `steal`: from the page that has them; false when another has them. The one that lost them writes
 * nothing more: the browser may have stopped it long ago, and what it has is old.
 */
const ours = steal => takeRooms(() => { kept.giveUp(); location.reload(); }, { steal });

/** An invite that comes while the rooms are open (app.js). */
const inviting = new EventTarget();
await takeInvites(() => inviting.dispatchEvent(new Event('came')));

const chosen = await kept.get('language').catch(() => null);
const lang = pickLanguage([chosen, ...navigator.languages], Object.keys(STRINGS));
const computer = isComputer(here());
const text = textsFor(lang, computer);
document.body.classList.toggle('pc', computer);
document.documentElement.lang = lang;
/** None where the browser has no workers (a private window). */
const update = navigator.serviceWorker ? new Update() : null;
const settings = { ...DEFAULTS, ...await kept.get('settings').catch(() => null) };
document.documentElement.dataset.theme = settings.theme;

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

function showButton() {
  const install = button(text.install, async () => {
    install.hidden = true;
    await installing.now();
  });
  installing.changed = () => { install.hidden = !installing.offered; };
  installing.changed();
  addEventListener('appinstalled', () => show(element('p', text.installed)));
  // The app and this browser keep the same things on Android: an invite waits for it.
  kept.get('invite').then(waits => show(...waits ? [element('p', text.invited)] : [], install, quiet(text.menu))).catch(() => show(install, quiet(text.menu)));
}

function showSteps() {
  const list = document.createElement('ol');
  list.append(...text.ios.map(step => element('li', step)));
  show(list);
}

function showWindows() {
  // The browser does not offer to install the page either.
  document.querySelector('link[rel=manifest]').remove();
  document.getElementById('about').textContent = text.aboutPc;
  const published = location.href.startsWith(PUBLISHED);
  show(
    element('a', text.download, { href: RELEASE, className: 'button' }),
    quiet(published ? text.onPhone : text.onPhoneLink),
    ...published ? [element('img', '', { src: 'icons/page.svg', alt: PUBLISHED, className: 'code' })] : [],
  );
}

/** A Mac or Linux: all of it in the browser, and to install it only for who wants to. */
async function showDesktop() {
  document.getElementById('about').textContent = text.aboutPc;
  if (installing.installed || await kept.get('profile').catch(() => null) || await kept.get('invite').catch(() => null)) return showApp();
  const how = quiet('');
  how.role = 'status';
  const onWindows = quiet(`${text.onWindows} `);
  onWindows.append(element('a', text.download, { href: RELEASE }));
  const install = button(text.installHere, async () => {
    const by = installing.way();
    if (by !== 'button' || !await installing.now()) how.textContent = text.installBy[by === 'button' ? 'menu' : by];
  }, { className: 'link' });
  installing.changed = () => { install.hidden = how.hidden = installing.way() === null; };
  installing.changed();
  show(button(text.here, showApp), install, how, onWindows);
}

/** On a phone most have Backseat on a PC already, and a second profile is another person to their friends. */
function askNew() {
  show(element('p', text.sureNew), button(text.signIn, showCamera), button(text.createSure, createProfile, { className: 'plain' }), button(text.cancel, () => showApp(), { className: 'link' }));
}

/** A new person, with keys made here. */
async function createProfile() {
  try {
    const engine = await loadEngine(), made = newProfile(engine);
    // Made in another tab meanwhile.
    if (await kept.get('profile')) return location.reload();
    await ours(true);
    await kept.set({ profile: { ...made, public: engine.publicKey(made.key, made.pq) }, onlyHere: true, saved: [], history: null, unread: {}, ids: {}, hiddenRooms: [], damaged: false });
  } catch (error) {
    console.warn('new profile:', error);
    return showApp(text.failed.kept);
  }
  location.reload();
}

const loadEngine = async () => {
  const engine = await import('../pkg/chat_web.js');
  await engine.default();
  return engine;
};

/** The rooms, or how to sign in. `said`: what the last try came to. */
async function showApp(said) {
  if (update) update.busy = () => null;
  const profile = await kept.get('profile').catch(() => null);
  if (typeof said !== 'string' && profile) return openRooms();
  show(
    ...typeof said === 'string' ? [element('p', said, { role: 'alert' })] : [],
    ...computer ? [
      ...profile ? [] : [wayIn('plus', text.create, text.createHow, createProfile), quiet(text.haveOne)],
      wayIn('file', text.fromFile, text.fromFileHow, takeFile),
      wayIn('qr', text.signIn, text.signInWhere, showCamera),
    ] : [
      button(text.signIn, showCamera),
      quiet(text.signInHow),
      button(text.fromFile, takeFile, { className: 'plain' }),
      ...profile ? [] : [button(text.create, askNew, { className: 'link' })],
    ],
    ...profile ? [button(text.cancel, () => location.reload(), { className: 'link' })] : [],
  );
}

async function openRooms(steal = false) {
  let engine, app;
  if (!await ours(steal)) return show(element('p', text.elsewhere), button(text.useHere, event => { event.target.disabled = true; openRooms(true); }));
  const wait = startWait();
  if (wait) {
    console.warn(`rooms: started too often, waiting ${wait} ms`);
    show(quiet(text.waits));
    await new Promise(done => setTimeout(done, wait));
  }
  try {
    engine = await loadEngine();
    app = await Backseat.start(engine);
  } catch (error) {
    console.warn('rooms:', error);
    return showApp(text.failed.damaged);
  }
  const root = element('div', '', { id: 'app' });
  document.body.classList.add('in');
  document.body.append(root);
  // Not asked again: the browser may drop what is kept of a page it takes for a passing one.
  navigator.storage?.persist?.().catch(() => {});
  const shown = new AbortController();
  showRooms(root, app, { signal: shown.signal, computer, installing, inviting, engine, settings, lang, updates: update, signIn: async () => {
    shown.abort();
    await app.stop();
    root.remove();
    document.body.classList.remove('in');
    await showCamera();
  } });
}

function takeFile() {
  const field = element('input', '', { type: 'file', accept: '.json,application/json' });
  if (update) update.busy = () => 'signing in';
  field.addEventListener('change', async () => {
    try {
      const file = await field.files[0].text(), engine = await loadEngine();
      await ours(true);
      await keepProfile(file, engine);
      location.reload();
    } catch (error) {
      console.warn('profile file:', error);
      showApp(text.failed.file);
    }
  });
  field.click();
}

async function showCamera() {
  if (update) update.busy = () => 'signing in';
  const stop = new AbortController(), linked = new AbortController();
  const [video, says] = [document.createElement('video'), quiet(text.signInHow)];
  show(video, says, button(text.cancel, () => stop.abort()));
  // Nothing else on the page: "cancel" is in sight.
  const page = document.getElementById('page');
  page.classList.add('camera');
  // The phone's own "back" is "cancel" here.
  addEventListener('popstate', () => stop.abort(), { once: true });
  let why = 'camera';
  try {
    const engine = await loadEngine();
    const take = read => readCode(read) !== null || void (says.textContent = text.notOurs);
    const read = await scan(video, engine, { signal: stop.signal, hold: linked.signal, take });
    page.classList.remove('camera');
    if (read === null) return await kept.get('profile') ? location.reload() : showApp();
    why = 'broken';
    says.textContent = text.reaching;
    show(says);
    const progress = part => {
      linked.abort();
      says.textContent = part === null ? text.say : text.taking(Math.floor(part * 100));
    };
    // The PC may answer only while this page runs.
    const awake = await navigator.wakeLock?.request('screen').catch(() => null);
    try {
      const code = readCode(read);
      const file = await signIn(code, device(), { progress, iceServers: ICE });
      await ours(true);
      await keepProfile(file, engine, code.server);
    } finally {
      awake?.release();
    }
    // The chat's engine takes a history before any chat: from the start.
    location.reload();
  } catch (error) {
    console.warn('sign in:', error);
    page.classList.remove('camera');
    showApp(text.failed[error.message] ?? text.failed[why]);
  } finally {
    linked.abort();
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
})[way({ ...here(), standalone: installing.installed })]();

update?.start().catch(error => console.warn('service worker:', error));
