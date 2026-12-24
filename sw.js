// Gives the app's files, the whole of one build, with a network or without. A new build is
// downloaded beside it, checked, and used when the page says so (src/update.js) or when no page is
// open. `publish.mjs` writes the two lines below; straight from the code the files are the network's.
import { pickLanguage } from './src/install.js';
import * as store from './src/kept.js';
import { after, messages, read, shown } from './src/pushed.js';
import { keepAll } from './src/shipped.js';
import { STRINGS } from './src/strings.js';

const BUILD = 16;
const FILES = {"app.css":"d2332f2a53aff3c128c3d274a59b2eb4f2137cfef359bd383d3f02f635a4b01e","check-sw.js":"eaf20a6ccfc6a8815d3b6e03d9d5a69d67d524807dfea8507818a07102d3b073","check.css":"a7ca9bd8a87d4cd5b2dde3b3acbca8baeae67142bf77e4c6332ebd6e49eaf77e","check.html":"e44ab51a51400e0b68597548a59b6d8de70049931b8d7a3fd6150e0c502593f4","icons/192.png":"dab21189e60f7cd93f93cd2372243a3b4fcac1440df33c0aa735837f100b409b","icons/512.png":"562de90d5e34c1da756de6706791142add491a7b13e2b0483186171b1344a0ad","icons/apple-180.png":"52af553780f336642af63f26aa74042f7ba77e3a82bf5ce438f93f310a81b4b1","icons/maskable-512.png":"807a207e9a18fbc8c483cbfeff89e38371678114bd28855d4b56cc81747097c5","icons/page.svg":"3cb9bf996e37b55dec9860b6f01be89baa493c1d6f851045528cdf5c8eee005f","index.html":"6ccbf168b840ccea5869a744b96169627cfcaf3e44f449434b0d58703d7ef0d0","manifest.webmanifest":"ad82044bef6c9c559726082fe1062844d1fdca1f14fc5649ad61af2ae7a1adac","pkg/chat_web.js":"5e65afdf733476259d38a518173b24345762a38830d8210f49b0f6ee4950bb30","pkg/chat_web_bg.wasm":"d67732f3876d562cc43e553a9a20a12d4fe595845ac7523075445bc88c7f2530","rooms.css":"98c50ff01f49c7f9d1f09f0a17e050580422846391aab2fad80afa1a9eae7a24","src/app.js":"24132e0a59b4684f5440d8ef4b1d352b1bc85f142e119402e9e5551e9cf7f6b9","src/backseat.js":"1c9dffea52cf582c79ee33da8fd0c72d7307cedc7324120c944fd554196a77b7","src/build.js":"d1d47e4caa0d8961b094ea05316441a9cbed0c042459362ce000268252898453","src/chat.js":"df162185787e5388ca1fe2ffe16d2395efbd93b38fe9196502187f2baeffa591","src/check.js":"7228a02a6520e4e1af005b134a6f184ab0f3ea2cad9d28f1cbd1c1c1c8cd91d8","src/dom.js":"868fa810faf2c39c55bd025ba67c74d6e47ca69e1d2e2ec4cfdb27d4628d6f27","src/files.js":"9f87da6d6b8fd709677fbb877065cb39bf57bad8350f8c0b1583218c26b7ee09","src/filestore.js":"057b681de23e6b81722448436ff0b844cf49b52875e271b2606acd003dc87413","src/idle.js":"517fc13ad9fcb3e5b9ecf820d896cd626c496aacab8f963809e9d2e6d0a19594","src/install.js":"c3b0b093395cbc88cdaebb46f2b87624414b6c8d2c7edb96903434149b8a4b0f","src/invite.js":"9a091a26a56e1ff5918e99fd7f77925fa224554abf385ed9d6f1a78aa611209f","src/kept.js":"3b7d7134ab5bdfd6dcf51288b7cc2d8560ab7691d63a278d22335c77085f336e","src/links.js":"43cdf7f1e96aebb242e5b6893386627518c0c46650756478aa673190323b0ded","src/loudness.js":"f67e8915ff61f2652d22353e82f2b68855ca968e4923c95e8dd5898e39da3195","src/main.js":"ead39fdfe6792a9496ba3685e1f169de73e6509de9c139306cda853fea7e7ab6","src/picture.js":"da3bde40404d6a9b64897f7fa274383586c8369cb8c0a040f450ac5c9b52934d","src/profile.js":"89e51783060f2908b696a86efff6804a9547ab56d429595ecad2096eb32236c9","src/push.js":"758cd5245ed54ee4f4feb9832cf4854abfd53de6ecd87b1671c6af02be737d09","src/pushed.js":"5323d11f9f829259194ef6db397258f17834e21884c8fd155e69f3d638abe060","src/qr.js":"d04be21dbab8db24714efeb070afd6f8ac65231e64d09cb60aebb46f0c72fc50","src/relay.js":"eb6288355a652eb2e400035aa72b471b0fbcbee598f996ab591380ee6cc1eb3b","src/room.js":"f3a06c18cf653e584a0febfa0f9a7bec465249958fb1b49f15bc300385ef3faa","src/sdp.js":"c4b2730525be8cfcd2faef1fe51ac78b611b15185e48ec9e22ab4cef8b2d0df6","src/shipped.js":"631be9592a12c0b7aec0fc877873669a469a2884a5d4fef1e539b42599aedb93","src/signed.js":"2a4ecb0c230b4cf7ab96c3864395bb989cdb2d44b3ae50fe7262dac56be56f2a","src/signin.js":"7d8d393dd1af14cb010624e8767200cd6190c1e12a730ba117db293a26650700","src/starts.js":"d1cafe0ae82bf86af8c1388c7dd58b00f8930911e7fd570571d01329f77045f7","src/streamlog.js":"4d9e96c13e087645c7c01eca79091714a196c79b39d02968df62212113760247","src/strings.js":"a079247c9856481ea6f88d36c56d65c38a34c340ef818fee060bf4f62abefe68","src/touch.js":"82023f9d68dc56bd8b98933dd6d72493fcd2ca367eee8b799fe5b964547db0de","src/update.js":"502afc5f3d8c099ed1e99143558c47c763514e9e84a9a1adf7c5c35d91fd42eb","src/voice.js":"6c8669c68e023cd31b54a1bc9a85228ed29d0aa9b9006de799b11559a669f094","src/watch.js":"4a6e9e3ebf8ecf16146ea23aea9c95796033331ffb84df3ac448fda50e70f6bb","src/zoom.js":"a4250923843850c9dd19d83d3052b15dc0ca39d4d36a4dc9e044796ae0c71f5d"};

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
