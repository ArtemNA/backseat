import { pickLanguage, way } from './install.js';
import { STRINGS } from './strings.js';

const lang = pickLanguage(navigator.languages, Object.keys(STRINGS));
const text = STRINGS[lang];
document.documentElement.lang = lang;

const element = (tag, content, props = {}) => Object.assign(document.createElement(tag), { textContent: content }, props);
const body = document.getElementById('body');
const show = (...nodes) => body.replaceChildren(...nodes);

document.getElementById('about').textContent = text.about;

// iOS says it only its own way.
const standalone = matchMedia('(display-mode: standalone)').matches || navigator.standalone === true;

function showButton() {
  const button = element('button', text.install, { type: 'button', hidden: true });
  let prompt = null;
  addEventListener('beforeinstallprompt', event => {
    event.preventDefault();
    prompt = event;
    button.hidden = false;
  });
  // The event serves one click only; the browser sends another after a refusal.
  button.addEventListener('click', () => {
    button.hidden = true;
    prompt?.prompt();
  });
  addEventListener('appinstalled', () => show(element('p', text.installed)));
  show(button, element('p', text.menu, { className: 'quiet' }));
}

function showSteps() {
  const list = document.createElement('ol');
  list.append(...text.ios.map(step => element('li', step)));
  show(list);
}

({
  app: () => show(element('p', text.app), element('a', text.check, { href: 'check.html' })),
  ios: showSteps,
  'ios-inside': () => show(element('p', text.iosInside)),
  inside: () => show(element('p', text.inside)),
  button: showButton,
})[way({ ua: navigator.userAgent, touchPoints: navigator.maxTouchPoints, standalone })]();

navigator.serviceWorker?.register('./sw.js', { type: 'module', updateViaCache: 'none' }).catch(error => console.warn('service worker:', error));
