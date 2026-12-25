// Gives the app's files, the whole of one build, with a network or without. A new build is
// downloaded beside it, checked, and used when the page says so (src/update.js) or when no page is
// open. `publish.mjs` writes the two lines below; straight from the code the files are the network's.
import { pickLanguage } from './src/install.js';
import * as store from './src/kept.js';
import { after, messages, read, shown } from './src/pushed.js';
import { keepAll } from './src/shipped.js';
import { STRINGS } from './src/strings.js';

const BUILD = 25;
const FILES = {"app.css":"5b897d06326b805b07dcf229fea067a29ce494ef2a4b1557222ebd2b0de83067","check-sw.js":"eaf20a6ccfc6a8815d3b6e03d9d5a69d67d524807dfea8507818a07102d3b073","check.css":"a7ca9bd8a87d4cd5b2dde3b3acbca8baeae67142bf77e4c6332ebd6e49eaf77e","check.html":"e44ab51a51400e0b68597548a59b6d8de70049931b8d7a3fd6150e0c502593f4","desktop.css":"c73a91f4e8fc379818ecd49305907dac5fc5ca62346b4e59bcad91731456faba","icons/192.png":"dab21189e60f7cd93f93cd2372243a3b4fcac1440df33c0aa735837f100b409b","icons/512.png":"562de90d5e34c1da756de6706791142add491a7b13e2b0483186171b1344a0ad","icons/apple-180.png":"52af553780f336642af63f26aa74042f7ba77e3a82bf5ce438f93f310a81b4b1","icons/maskable-512.png":"807a207e9a18fbc8c483cbfeff89e38371678114bd28855d4b56cc81747097c5","icons/page.svg":"3cb9bf996e37b55dec9860b6f01be89baa493c1d6f851045528cdf5c8eee005f","index.html":"870d9f9d17116429fafbd91fe111276744a712692ccf8b7ef66a1556d0082a53","manifest.webmanifest":"85234681efecf9e14daef1cad3bd574dc945378dcd320119d762f63032d05193","pkg/chat_web.js":"85414a7c96a789667102eecdba7057503fa11e5abb3bb353573529e3d1ece378","pkg/chat_web_bg.wasm":"979141a1343edb33e05720d388adffe00a335de52d572d432f523ddf0fde2a24","rooms.css":"da18dabc5fa4ccbdc723e509545c99e6389237ecd42c477ad45adff98e740bed","src/app.js":"dc9601cddfec19cdbde2c957ff87d47d66bca8c725b56acef70e893eb18db0dd","src/backseat.js":"3cb468402a3c9e543d23bd5e14b1f1ec404b0b79e9aaca72119812a94fb4379e","src/build.js":"6f623f541135300cfc908ae5a07009827c2bde6e0074177e509090f756388810","src/chat.js":"21bdf64f7ae5ff6782bc68d6bbf923aa1b580c67ad4c453788b100266ce75bc3","src/check.js":"7228a02a6520e4e1af005b134a6f184ab0f3ea2cad9d28f1cbd1c1c1c8cd91d8","src/desktop.js":"7597cdc4749e694dc194784e12fe6a08d92cf013574dd03f4ff925dc6a13c560","src/dom.js":"042810f4b6067947637c2466ec5b575059de3da1bd3638de31e565fd2a83704a","src/files.js":"9f87da6d6b8fd709677fbb877065cb39bf57bad8350f8c0b1583218c26b7ee09","src/filestore.js":"057b681de23e6b81722448436ff0b844cf49b52875e271b2606acd003dc87413","src/idle.js":"517fc13ad9fcb3e5b9ecf820d896cd626c496aacab8f963809e9d2e6d0a19594","src/install.js":"e2335d394b3c9b18021b5bb213dc382000368fb4555d51b84aa5f1ff1d905eab","src/invite.js":"00ea527837f805c52c6be19a915e4ba2a6da1307632583ccd2b3ed9e32ad1545","src/kept.js":"3b7d7134ab5bdfd6dcf51288b7cc2d8560ab7691d63a278d22335c77085f336e","src/links.js":"08c9f0c4199a41074f8330c8705112949b588f957f39cc1d30f432c1e4b721be","src/loudness.js":"f67e8915ff61f2652d22353e82f2b68855ca968e4923c95e8dd5898e39da3195","src/main.js":"df7f34cb2eacef2b5c4f31f0c3327702af496a9535dcff74cbc84b2f24239e26","src/picture.js":"da3bde40404d6a9b64897f7fa274383586c8369cb8c0a040f450ac5c9b52934d","src/profile.js":"89e51783060f2908b696a86efff6804a9547ab56d429595ecad2096eb32236c9","src/push.js":"758cd5245ed54ee4f4feb9832cf4854abfd53de6ecd87b1671c6af02be737d09","src/pushed.js":"5323d11f9f829259194ef6db397258f17834e21884c8fd155e69f3d638abe060","src/qr.js":"d04be21dbab8db24714efeb070afd6f8ac65231e64d09cb60aebb46f0c72fc50","src/relay.js":"9741dc53d2753980d4f4724dd4e5072a5b963edcac17f5b7eb7ca12a0ca5f2d0","src/room.js":"f3a06c18cf653e584a0febfa0f9a7bec465249958fb1b49f15bc300385ef3faa","src/sdp.js":"c4b2730525be8cfcd2faef1fe51ac78b611b15185e48ec9e22ab4cef8b2d0df6","src/shipped.js":"631be9592a12c0b7aec0fc877873669a469a2884a5d4fef1e539b42599aedb93","src/signed.js":"2a4ecb0c230b4cf7ab96c3864395bb989cdb2d44b3ae50fe7262dac56be56f2a","src/signin.js":"7400ec36ea1e44dc516071f3b1dfa6de94f5e04bda106960b61bc7f57cf0e1ab","src/starts.js":"d1cafe0ae82bf86af8c1388c7dd58b00f8930911e7fd570571d01329f77045f7","src/streamlog.js":"4d9e96c13e087645c7c01eca79091714a196c79b39d02968df62212113760247","src/strings.js":"7dfbfdf1f0afac445055505dc7dca8416780f8d34bf8474ad9256a12bf7262a7","src/swipe.js":"2e32eb36e026f0b1662d3e520544cb179d2c0589efdaa4263c61ca5a7f9e486b","src/touch.js":"82023f9d68dc56bd8b98933dd6d72493fcd2ca367eee8b799fe5b964547db0de","src/update.js":"502afc5f3d8c099ed1e99143558c47c763514e9e84a9a1adf7c5c35d91fd42eb","src/voice.js":"6c8669c68e023cd31b54a1bc9a85228ed29d0aa9b9006de799b11559a669f094","src/watch.js":"4a6e9e3ebf8ecf16146ea23aea9c95796033331ffb84df3ac448fda50e70f6bb","src/zoom.js":"a4250923843850c9dd19d83d3052b15dc0ca39d4d36a4dc9e044796ae0c71f5d"};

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
