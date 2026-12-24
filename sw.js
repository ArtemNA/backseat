// Gives the app's files, the whole of one build, with a network or without. A new build is
// downloaded beside it, checked, and used when the page says so (src/update.js) or when no page is
// open. `publish.mjs` writes the two lines below; straight from the code the files are the network's.
import { pickLanguage } from './src/install.js';
import * as store from './src/kept.js';
import { after, messages, read, shown } from './src/pushed.js';
import { keepAll } from './src/shipped.js';
import { STRINGS } from './src/strings.js';

const BUILD = 10;
const FILES = {"app.css":"d2332f2a53aff3c128c3d274a59b2eb4f2137cfef359bd383d3f02f635a4b01e","check-sw.js":"eaf20a6ccfc6a8815d3b6e03d9d5a69d67d524807dfea8507818a07102d3b073","check.css":"a7ca9bd8a87d4cd5b2dde3b3acbca8baeae67142bf77e4c6332ebd6e49eaf77e","check.html":"e44ab51a51400e0b68597548a59b6d8de70049931b8d7a3fd6150e0c502593f4","icons/192.png":"dab21189e60f7cd93f93cd2372243a3b4fcac1440df33c0aa735837f100b409b","icons/512.png":"562de90d5e34c1da756de6706791142add491a7b13e2b0483186171b1344a0ad","icons/apple-180.png":"52af553780f336642af63f26aa74042f7ba77e3a82bf5ce438f93f310a81b4b1","icons/maskable-512.png":"807a207e9a18fbc8c483cbfeff89e38371678114bd28855d4b56cc81747097c5","icons/page.svg":"3cb9bf996e37b55dec9860b6f01be89baa493c1d6f851045528cdf5c8eee005f","index.html":"6ccbf168b840ccea5869a744b96169627cfcaf3e44f449434b0d58703d7ef0d0","manifest.webmanifest":"ad82044bef6c9c559726082fe1062844d1fdca1f14fc5649ad61af2ae7a1adac","pkg/chat_web.js":"34ab8133049562a4ee85f81579b3b407937e9747c8b46007a2e5c2443d42ce85","pkg/chat_web_bg.wasm":"ee256c7894ef85b156468a89b69563b56e66675176abb6b09f10b3e5d9b567f7","rooms.css":"305a1e7cbfd86a4b995fbb78cd50a07fd9e3d6e3fa040405cc9437aa060d8c76","src/app.js":"39066bab8b1a0182a0dcb82961ecb419b30c63a962e2e8dffb00adb230c75f5a","src/backseat.js":"7dd62840efa9de72a5267b74fccf4e823dc708f9a3e1fb4c8924ea3a31d49552","src/build.js":"da1b37654154695b1c18e9099726c5853adefe14c26fca72ef118b8490486c3a","src/chat.js":"411b3d19b3782966e0a6a85498e6d4baf9dab30005f6aede506a5bd3f72b5026","src/check.js":"7228a02a6520e4e1af005b134a6f184ab0f3ea2cad9d28f1cbd1c1c1c8cd91d8","src/dom.js":"6410b7e0a703c2228af969a54a814adb7d848f1d8f30f715db455790a9527914","src/files.js":"9f87da6d6b8fd709677fbb877065cb39bf57bad8350f8c0b1583218c26b7ee09","src/filestore.js":"84eb3c20ab2b460a47b20d39584b02ce54209271452f976218ac9afae68ad742","src/idle.js":"517fc13ad9fcb3e5b9ecf820d896cd626c496aacab8f963809e9d2e6d0a19594","src/install.js":"c3b0b093395cbc88cdaebb46f2b87624414b6c8d2c7edb96903434149b8a4b0f","src/invite.js":"9a091a26a56e1ff5918e99fd7f77925fa224554abf385ed9d6f1a78aa611209f","src/kept.js":"4ca3c88339a8a3f813e67056a7ab8d18e5f6945afd6d74b2c870be6c5fe019ca","src/links.js":"5abcdd68a0e4a119e6e16b37ba3807e6a868bcee726017d35c03e6843478fbd2","src/loudness.js":"f67e8915ff61f2652d22353e82f2b68855ca968e4923c95e8dd5898e39da3195","src/main.js":"05e094db1d79bbbd1669474cfad1651e459a81659a38b3b9f4316afc31c5e710","src/picture.js":"9b0ffa3c572b459d950890f0e8fc7b0ff3ea17a2863575701897938485ed9749","src/profile.js":"89e51783060f2908b696a86efff6804a9547ab56d429595ecad2096eb32236c9","src/push.js":"379384f27c3c5a90c3a6efe723e81a478b94be52e0f0175349055b11c4cac43c","src/pushed.js":"5323d11f9f829259194ef6db397258f17834e21884c8fd155e69f3d638abe060","src/qr.js":"d04be21dbab8db24714efeb070afd6f8ac65231e64d09cb60aebb46f0c72fc50","src/relay.js":"076976fcad76bd220e832582910c92083a93a7d77d11bb1ab5df129391e2593b","src/room.js":"a2a6622263958b939ee492311d2b4ce4e870eae253619e627a8f76c4c8dc7f2b","src/sdp.js":"c4b2730525be8cfcd2faef1fe51ac78b611b15185e48ec9e22ab4cef8b2d0df6","src/shipped.js":"631be9592a12c0b7aec0fc877873669a469a2884a5d4fef1e539b42599aedb93","src/signin.js":"2891c6b356a70ac171753d6d575e38e97cc086a17a417e34c35783413aef33fa","src/starts.js":"d1cafe0ae82bf86af8c1388c7dd58b00f8930911e7fd570571d01329f77045f7","src/streamlog.js":"4d9e96c13e087645c7c01eca79091714a196c79b39d02968df62212113760247","src/strings.js":"0f7c575b92dcb196cc96952b58cacec8009eaf29082927d4f1164b373da2a112","src/update.js":"502afc5f3d8c099ed1e99143558c47c763514e9e84a9a1adf7c5c35d91fd42eb","src/voice.js":"69ba3855f8301bc8c175b0b0f3d078609e98dd1dc68976b638173e06db051a95","src/watch.js":"d595b2ba2f031450ce398483e7efa71b0bc9ead7833c205e272e235f8bf931fd","src/zoom.js":"a4250923843850c9dd19d83d3052b15dc0ca39d4d36a4dc9e044796ae0c71f5d"};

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
