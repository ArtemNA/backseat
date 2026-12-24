// Gives the app's files, the whole of one build, with a network or without. A new build is
// downloaded beside it, checked, and used when the page says so (src/update.js) or when no page is
// open. `publish.mjs` writes the two lines below; straight from the code the files are the network's.
import { pickLanguage } from './src/install.js';
import * as store from './src/kept.js';
import { after, messages, read, shown } from './src/pushed.js';
import { keepAll } from './src/shipped.js';
import { STRINGS } from './src/strings.js';

const BUILD = 11;
const FILES = {"app.css":"d2332f2a53aff3c128c3d274a59b2eb4f2137cfef359bd383d3f02f635a4b01e","check-sw.js":"eaf20a6ccfc6a8815d3b6e03d9d5a69d67d524807dfea8507818a07102d3b073","check.css":"a7ca9bd8a87d4cd5b2dde3b3acbca8baeae67142bf77e4c6332ebd6e49eaf77e","check.html":"e44ab51a51400e0b68597548a59b6d8de70049931b8d7a3fd6150e0c502593f4","icons/192.png":"dab21189e60f7cd93f93cd2372243a3b4fcac1440df33c0aa735837f100b409b","icons/512.png":"562de90d5e34c1da756de6706791142add491a7b13e2b0483186171b1344a0ad","icons/apple-180.png":"52af553780f336642af63f26aa74042f7ba77e3a82bf5ce438f93f310a81b4b1","icons/maskable-512.png":"807a207e9a18fbc8c483cbfeff89e38371678114bd28855d4b56cc81747097c5","icons/page.svg":"3cb9bf996e37b55dec9860b6f01be89baa493c1d6f851045528cdf5c8eee005f","index.html":"6ccbf168b840ccea5869a744b96169627cfcaf3e44f449434b0d58703d7ef0d0","manifest.webmanifest":"ad82044bef6c9c559726082fe1062844d1fdca1f14fc5649ad61af2ae7a1adac","pkg/chat_web.js":"34ab8133049562a4ee85f81579b3b407937e9747c8b46007a2e5c2443d42ce85","pkg/chat_web_bg.wasm":"6f4c4d506fd0b552b4b9d712ad8ef01bed2451dc82ab13cd4615060239b100c4","rooms.css":"10f063778dfd5dec333672029a856c1c041ae481979e016bb85b1e3d1a9387da","src/app.js":"d3666da99d952478684e72b231dcc4df6f2cb735cb3605a3d4d474057ce35451","src/backseat.js":"f8cb001d84f9b1ff0fb845f5bcc137616687502ce4fe8c9ec8ab1db21d839fb2","src/build.js":"113a915f0bd7f8f8fa6ca49fc5e7be430fff77fbffea3587f88db49294363e9d","src/chat.js":"a8b9789918e108ab0ad08d437245e816986fd74f73da6e492f5e6851660abc77","src/check.js":"7228a02a6520e4e1af005b134a6f184ab0f3ea2cad9d28f1cbd1c1c1c8cd91d8","src/dom.js":"6410b7e0a703c2228af969a54a814adb7d848f1d8f30f715db455790a9527914","src/files.js":"9f87da6d6b8fd709677fbb877065cb39bf57bad8350f8c0b1583218c26b7ee09","src/filestore.js":"057b681de23e6b81722448436ff0b844cf49b52875e271b2606acd003dc87413","src/idle.js":"517fc13ad9fcb3e5b9ecf820d896cd626c496aacab8f963809e9d2e6d0a19594","src/install.js":"c3b0b093395cbc88cdaebb46f2b87624414b6c8d2c7edb96903434149b8a4b0f","src/invite.js":"9a091a26a56e1ff5918e99fd7f77925fa224554abf385ed9d6f1a78aa611209f","src/kept.js":"3b7d7134ab5bdfd6dcf51288b7cc2d8560ab7691d63a278d22335c77085f336e","src/links.js":"7896331413d690970e6e6ed3b093fce337759fd2fb9e15d932e94d97e2faa94c","src/loudness.js":"f67e8915ff61f2652d22353e82f2b68855ca968e4923c95e8dd5898e39da3195","src/main.js":"3072ea1ef91362e3a606df34195904581ddb810e8786e0f5179661acf3942550","src/picture.js":"da3bde40404d6a9b64897f7fa274383586c8369cb8c0a040f450ac5c9b52934d","src/profile.js":"89e51783060f2908b696a86efff6804a9547ab56d429595ecad2096eb32236c9","src/push.js":"379384f27c3c5a90c3a6efe723e81a478b94be52e0f0175349055b11c4cac43c","src/pushed.js":"5323d11f9f829259194ef6db397258f17834e21884c8fd155e69f3d638abe060","src/qr.js":"d04be21dbab8db24714efeb070afd6f8ac65231e64d09cb60aebb46f0c72fc50","src/relay.js":"eb6288355a652eb2e400035aa72b471b0fbcbee598f996ab591380ee6cc1eb3b","src/room.js":"f3a06c18cf653e584a0febfa0f9a7bec465249958fb1b49f15bc300385ef3faa","src/sdp.js":"c4b2730525be8cfcd2faef1fe51ac78b611b15185e48ec9e22ab4cef8b2d0df6","src/shipped.js":"631be9592a12c0b7aec0fc877873669a469a2884a5d4fef1e539b42599aedb93","src/signin.js":"0ca172155f3931b5d530f33b09c89e32e6ee29055548690373cebb3484210551","src/starts.js":"d1cafe0ae82bf86af8c1388c7dd58b00f8930911e7fd570571d01329f77045f7","src/streamlog.js":"4d9e96c13e087645c7c01eca79091714a196c79b39d02968df62212113760247","src/strings.js":"c72eab3c42235224b8764401b5eb357f1cf05b9cd19848f961401260d0efaa92","src/update.js":"502afc5f3d8c099ed1e99143558c47c763514e9e84a9a1adf7c5c35d91fd42eb","src/voice.js":"6c8669c68e023cd31b54a1bc9a85228ed29d0aa9b9006de799b11559a669f094","src/watch.js":"71c04a90adab48a568f7afd967a5da41119a5404a34c99d9f1ac7cd02e4acaa9","src/zoom.js":"a4250923843850c9dd19d83d3052b15dc0ca39d4d36a4dc9e044796ae0c71f5d"};

const KEPT = `backseat-${BUILD}`;
/** The cache of the app before builds had numbers: its page knows nothing of updates. */
const FIRST = 'backseat';
/** Messages kept for the chat until its room is opened; the oldest go first. */
const WAITING = 500;

const ours = async () => (await caches.keys()).filter(name => name === FIRST || name.startsWith('backseat-'));

self.addEventListener('install', event => event.waitUntil((async () => {
  // An old copy of this file, from a host that has not caught up: the phone has a later build.
  if ((await ours()).some(name => Number(name.slice(FIRST.length + 1)) > BUILD)) throw new Error('an older build');
  const others = await Promise.all((await ours()).filter(name => name !== KEPT).map(name => caches.open(name)));
  await keepAll(FILES, await caches.open(KEPT), others);
  // That page has loaded all it needs, and goes on with it; the next start is this build.
  if (BUILD === 0 || await caches.has(FIRST)) await self.skipWaiting();
})()));

self.addEventListener('activate', event => event.waitUntil((async () => {
  await Promise.all((await ours()).filter(name => name !== KEPT).map(name => caches.delete(name)));
  await self.clients.claim();
})()));

self.addEventListener('message', event => { if (event.data === 'use') self.skipWaiting(); });

self.addEventListener('fetch', event => {
  const { request } = event;
  if (request.method !== 'GET' || !request.url.startsWith(self.registration.scope)) return;
  const path = new URL(request.url).pathname.slice(new URL(self.registration.scope).pathname.length) || 'index.html';
  if (!Object.hasOwn(FILES, path)) return;
  event.respondWith((async () => await (await caches.open(KEPT)).match(path) ?? fetch(request))());
});

/** What a push says, as {tag, title, lines}; its messages are kept for the page's chat. */
async function told(data) {
  const chosen = await store.get('language').catch(() => null);
  const text = STRINGS[pickLanguage([chosen, ...navigator.languages], Object.keys(STRINGS))].push;
  try {
    const [mine, people = {}, rooms = {}, settings] = await Promise.all(['push', 'people', 'rooms', 'settings'].map(store.get));
    const got = await read(data.arrayBuffer(), mine.master, Object.keys(people));
    const all = shown(got, { name: people[got.from], roomName: rooms[got.room], text, open: settings?.lockText });
    await store.change('waiting', (old = []) => [...old, ...messages(got)].slice(-WAITING));
    if (all.length) return all;
  } catch { /* not read: said so below */ }
  return [{ tag: 'unread', title: 'Backseat', lines: [text.unread] }];
}

// A push always shows something: iOS takes the permission back from an app that does not.
self.addEventListener('push', event => event.waitUntil((async () => {
  for (const { tag, title, lines } of await told(event.data)) {
    const [there] = await self.registration.getNotifications({ tag });
    const all = tag === 'unread' ? lines : after(there?.data?.lines, lines);
    await self.registration.showNotification(title, { body: all.join('\n'), tag, renotify: true, icon: 'icons/192.png', data: { lines: all } });
  }
  await navigator.setAppBadge?.((await self.registration.getNotifications()).length || 1).catch(() => {});
})()));

self.addEventListener('notificationclick', event => {
  event.notification.close();
  event.waitUntil((async () => {
    const pages = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
    // Where the page goes, open or not (src/app.js).
    await store.set({ open: event.notification.tag }).catch(() => {});
    const page = pages.find(p => new URL(p.url).pathname === new URL(self.registration.scope).pathname);
    if (!page) return self.clients.openWindow('./');
    await page.focus();
    page.postMessage('open');
  })());
});
