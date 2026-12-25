// Gives the app's files, the whole of one build, with a network or without. A new build is
// downloaded beside it, checked, and used when the page says so (src/update.js) or when no page is
// open. `publish.mjs` writes the two lines below; straight from the code the files are the network's.
import { pickLanguage } from './src/install.js';
import * as store from './src/kept.js';
import { after, messages, read, shown } from './src/pushed.js';
import { keepAll } from './src/shipped.js';
import { STRINGS } from './src/strings.js';

const BUILD = 32;
const FILES = {"app.css":"5b897d06326b805b07dcf229fea067a29ce494ef2a4b1557222ebd2b0de83067","check-sw.js":"eaf20a6ccfc6a8815d3b6e03d9d5a69d67d524807dfea8507818a07102d3b073","check.css":"a7ca9bd8a87d4cd5b2dde3b3acbca8baeae67142bf77e4c6332ebd6e49eaf77e","check.html":"e44ab51a51400e0b68597548a59b6d8de70049931b8d7a3fd6150e0c502593f4","desktop.css":"3222948db3d96917ff3b68809de8e7ef3db331615a29bfb390bbd0b4ea819c0f","icons/192.png":"dab21189e60f7cd93f93cd2372243a3b4fcac1440df33c0aa735837f100b409b","icons/512.png":"562de90d5e34c1da756de6706791142add491a7b13e2b0483186171b1344a0ad","icons/apple-180.png":"52af553780f336642af63f26aa74042f7ba77e3a82bf5ce438f93f310a81b4b1","icons/maskable-512.png":"807a207e9a18fbc8c483cbfeff89e38371678114bd28855d4b56cc81747097c5","icons/page.svg":"3cb9bf996e37b55dec9860b6f01be89baa493c1d6f851045528cdf5c8eee005f","index.html":"870d9f9d17116429fafbd91fe111276744a712692ccf8b7ef66a1556d0082a53","manifest.webmanifest":"85234681efecf9e14daef1cad3bd574dc945378dcd320119d762f63032d05193","pkg/chat_web.js":"85414a7c96a789667102eecdba7057503fa11e5abb3bb353573529e3d1ece378","pkg/chat_web_bg.wasm":"1e022990014f7d7a852885e15f0b2009f1432ef58e6309982dc109d0c0b42e27","pkg/licenses.txt":"ce52febdeb233ea366f00a41ad2e7ea38a3f734535d1ce8daec787458a8edf75","rooms.css":"1f0cc0e428fd52fb509957c7784596cee97e9c17e3d09d61a838103c3b2a03ac","src/app.js":"c4f4b305226b903556dbf65acd0e495299b9e24081f09bd666c4693fa6bfc408","src/backseat.js":"19cd15ab8b6f306f9fdffcbb1f537df908379b4a268936b1ab611d6aeabae858","src/build.js":"28895041ee92bce7cf5c7f5de4dfb5f376be1ee0786b3da32c948002b6914247","src/camera.js":"f8b2755375e56f133921ab40e4d18d747c5392b47835763115e39d11320680c0","src/chat.js":"cd0e9fa2cf99858d052be7892d6fc6a8b25aacd8936f2d3f45fb4bb165999563","src/check.js":"7228a02a6520e4e1af005b134a6f184ab0f3ea2cad9d28f1cbd1c1c1c8cd91d8","src/desktop.js":"5a1f4e56bfba1e61c1285293d17656d274b998b782b5720f63548d90683a41bf","src/dom.js":"14164e6943d6fd589c5a937a02efa531c3d4bf2ffc1d7aeaf40c877df73b0773","src/files.js":"9f87da6d6b8fd709677fbb877065cb39bf57bad8350f8c0b1583218c26b7ee09","src/filestore.js":"057b681de23e6b81722448436ff0b844cf49b52875e271b2606acd003dc87413","src/idle.js":"5f5495a0f849feeb28f4206a429864bd23413d9300a4bcea628bdfd5a606d8ac","src/install.js":"e2335d394b3c9b18021b5bb213dc382000368fb4555d51b84aa5f1ff1d905eab","src/invite.js":"00ea527837f805c52c6be19a915e4ba2a6da1307632583ccd2b3ed9e32ad1545","src/kept.js":"3b7d7134ab5bdfd6dcf51288b7cc2d8560ab7691d63a278d22335c77085f336e","src/links.js":"03b3bcdd050583d884534517422bdb6b4eba7f30ee4ef6f2fbb4f80f27d4f05d","src/loudness.js":"f67e8915ff61f2652d22353e82f2b68855ca968e4923c95e8dd5898e39da3195","src/main.js":"5e22d9a07e80a242d5f6a108a2f2df428f6d3013e9681badfa87088c44482990","src/picture.js":"da3bde40404d6a9b64897f7fa274383586c8369cb8c0a040f450ac5c9b52934d","src/profile.js":"89e51783060f2908b696a86efff6804a9547ab56d429595ecad2096eb32236c9","src/push.js":"758cd5245ed54ee4f4feb9832cf4854abfd53de6ecd87b1671c6af02be737d09","src/pushed.js":"5323d11f9f829259194ef6db397258f17834e21884c8fd155e69f3d638abe060","src/qr.js":"a72d9913861368b4cd25071e3126d35b81813a090e1bae91aeb03d212cf27a61","src/relay.js":"1c886a077dbd32451b69cbd7ff1f5a6f4ecc28c5290f00f854b205be99196954","src/room.js":"df8ec8e51da1f25b406c26d5ebbfbe89ae20afdbc4c7fe7242d493104cb7c529","src/screen.js":"2eba42702a24b5699298c92b66b2c5d87ccc2d386c003f7a6697a9c78de18e82","src/sdp.js":"fd2e0bab639c1e48c9b1a76bfe07f1a0720568fc88787757228344afa47aeb82","src/shipped.js":"631be9592a12c0b7aec0fc877873669a469a2884a5d4fef1e539b42599aedb93","src/signed.js":"2a4ecb0c230b4cf7ab96c3864395bb989cdb2d44b3ae50fe7262dac56be56f2a","src/signin.js":"5070d1ab919bbd6359bf7b0208f32a7077b5a7890a920cba71db774e2caeea55","src/starts.js":"d1cafe0ae82bf86af8c1388c7dd58b00f8930911e7fd570571d01329f77045f7","src/stream.js":"fad8ec5b1b9ab0f7b74f33a5b4036eb533654dfac6b7736996d939f39f507a96","src/streamlog.js":"4d9e96c13e087645c7c01eca79091714a196c79b39d02968df62212113760247","src/strings.js":"8dd28d125e6f3b5657e1493c964ce95e2d8f65272acec82942680ae8eb985f48","src/swipe.js":"2e32eb36e026f0b1662d3e520544cb179d2c0589efdaa4263c61ca5a7f9e486b","src/times.js":"b88bbd32d12d26d3f6b262a2d460e8d5994dab15a8ea13faab9c0b75ab8df843","src/touch.js":"82023f9d68dc56bd8b98933dd6d72493fcd2ca367eee8b799fe5b964547db0de","src/update.js":"502afc5f3d8c099ed1e99143558c47c763514e9e84a9a1adf7c5c35d91fd42eb","src/voice.js":"ed52f5288045770d7d290a9faf1dacac9a7fa6d6a47a9e09d63d9cdb1d5a4e82","src/watch.js":"b1d72ccb45eaff4a4238bce7053580b8e2b8e825a4a010188b616ddd9b2fe682","src/zoom.js":"a4250923843850c9dd19d83d3052b15dc0ca39d4d36a4dc9e044796ae0c71f5d"};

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
