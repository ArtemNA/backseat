// Gives the app's files, the whole of one build, with a network or without. A new build is
// downloaded beside it, checked, and used when the page says so (src/update.js) or when no page is
// open. `publish.mjs` writes the two lines below; straight from the code the files are the network's.
import { pickLanguage } from './src/install.js';
import * as store from './src/kept.js';
import { after, messages, read, shown } from './src/pushed.js';
import { keepAll } from './src/shipped.js';
import { STRINGS } from './src/strings.js';

const BUILD = 39;
const FILES = {"app.css":"5b897d06326b805b07dcf229fea067a29ce494ef2a4b1557222ebd2b0de83067","check-sw.js":"eaf20a6ccfc6a8815d3b6e03d9d5a69d67d524807dfea8507818a07102d3b073","check.css":"a7ca9bd8a87d4cd5b2dde3b3acbca8baeae67142bf77e4c6332ebd6e49eaf77e","check.html":"e44ab51a51400e0b68597548a59b6d8de70049931b8d7a3fd6150e0c502593f4","desktop.css":"05ce7467a9658506db268e96b660a7886a83240add76d3b21437b6e939552c6c","icons/192.png":"dab21189e60f7cd93f93cd2372243a3b4fcac1440df33c0aa735837f100b409b","icons/512.png":"562de90d5e34c1da756de6706791142add491a7b13e2b0483186171b1344a0ad","icons/apple-180.png":"52af553780f336642af63f26aa74042f7ba77e3a82bf5ce438f93f310a81b4b1","icons/maskable-512.png":"807a207e9a18fbc8c483cbfeff89e38371678114bd28855d4b56cc81747097c5","icons/page.svg":"3cb9bf996e37b55dec9860b6f01be89baa493c1d6f851045528cdf5c8eee005f","index.html":"7f27c1deeb9e3b0f63bf64558cb6a1fe8c8dc8c901202eae28bcc39a2e81b4a7","manifest.webmanifest":"85234681efecf9e14daef1cad3bd574dc945378dcd320119d762f63032d05193","pkg/chat_web.js":"a1a8bbc27bbdb236959ae8b0bd13346e8a9047d1a3cb5b0e185d67fa84476344","pkg/chat_web_bg.wasm":"a6ff2ebff9a7618a749b1da88d2bcaaade64b395769379366ea40bae4751efda","pkg/licenses.txt":"ce52febdeb233ea366f00a41ad2e7ea38a3f734535d1ce8daec787458a8edf75","rooms.css":"8c09da57dd61266aece4c164aab61caa0df029ff9cdf542f7dae5ed9fa1af527","src/app.js":"8f9483c3b951b8c3808ac3714173ab5de33331013bd30414a9f034e0293c7ae6","src/backseat.js":"c6501f4018eadc490c6381a708f4cc3dcc42304aa5a65750db67f45117b8c6bd","src/build.js":"65d3709d4211b420787a2efad402700a936ac31cad0969412f4c0d043c3798d6","src/camera.js":"f8b2755375e56f133921ab40e4d18d747c5392b47835763115e39d11320680c0","src/chat.js":"aaa3abdba8f3aa23de27245b7e3406cc4e6436a93e4fde4cec4d7bbff95c27f0","src/check.js":"7228a02a6520e4e1af005b134a6f184ab0f3ea2cad9d28f1cbd1c1c1c8cd91d8","src/desktop.js":"86703d0d261fd23721b43686f0601cd98e5fa2d7f3dff389dbef50d3c7312ebd","src/dom.js":"f2e44f5529f86721942dfdeffda928ce609cee07666b00d11de08ece41ac9aeb","src/early.js":"b71c7aa9ebfc173aa447a8adb22a7d2831e6f91d24ca6a7cdc15f364d29f5cef","src/files.js":"f38cc498ef73e7a593a713f1214a482f5777a73ea7636de872d5898ac5ea22ea","src/filestore.js":"96e6054200b54e052d6d01ab9cbba0864e9e4e5596184e04329deebbf5c7acd8","src/idle.js":"5f5495a0f849feeb28f4206a429864bd23413d9300a4bcea628bdfd5a606d8ac","src/install.js":"e2335d394b3c9b18021b5bb213dc382000368fb4555d51b84aa5f1ff1d905eab","src/invite.js":"041ad2180cc1fbcf42153db3122c4ab0395ce2fa335445676cdec17452294cd9","src/kept.js":"539a10eded02b9740d81770b586aba5be5f90ab9e508ee0795540419df1faf70","src/lines.js":"6de4e45d8a34750b51aee974db9a5dc5a9de71588b97c5da8b518f2a80ab041f","src/links.js":"03b3bcdd050583d884534517422bdb6b4eba7f30ee4ef6f2fbb4f80f27d4f05d","src/loudness.js":"f67e8915ff61f2652d22353e82f2b68855ca968e4923c95e8dd5898e39da3195","src/main.js":"50cce2c4db83dc1dce055c05b19cf1e3a4a565509cbf64827da45c9d02f06a70","src/only.js":"1a65ab6c489b3a4fae9675b73daadeb47e7bbea6b071efe371b747570d73fb51","src/picture.js":"da3bde40404d6a9b64897f7fa274383586c8369cb8c0a040f450ac5c9b52934d","src/profile.js":"89e51783060f2908b696a86efff6804a9547ab56d429595ecad2096eb32236c9","src/push.js":"758cd5245ed54ee4f4feb9832cf4854abfd53de6ecd87b1671c6af02be737d09","src/pushed.js":"5323d11f9f829259194ef6db397258f17834e21884c8fd155e69f3d638abe060","src/qr.js":"a72d9913861368b4cd25071e3126d35b81813a090e1bae91aeb03d212cf27a61","src/relay.js":"1c886a077dbd32451b69cbd7ff1f5a6f4ecc28c5290f00f854b205be99196954","src/room.js":"78d10e182c8655a14085846a3c6638dceda4c9cc8464708da78537e7e2a95622","src/screen.js":"2eba42702a24b5699298c92b66b2c5d87ccc2d386c003f7a6697a9c78de18e82","src/sdp.js":"fd2e0bab639c1e48c9b1a76bfe07f1a0720568fc88787757228344afa47aeb82","src/shipped.js":"631be9592a12c0b7aec0fc877873669a469a2884a5d4fef1e539b42599aedb93","src/signed.js":"2a4ecb0c230b4cf7ab96c3864395bb989cdb2d44b3ae50fe7262dac56be56f2a","src/signin.js":"f9ad84e2ce24621a716b539e2f7b7713039a85762047a7133a2d98345964e735","src/starts.js":"d1cafe0ae82bf86af8c1388c7dd58b00f8930911e7fd570571d01329f77045f7","src/stream.js":"7bf9e9f722c0699d4c240d7900efb552874441edaabde78213140c48abc9e1fe","src/streamlog.js":"4d9e96c13e087645c7c01eca79091714a196c79b39d02968df62212113760247","src/strings.js":"18dd8f165363c747bd55952d614fa75cdcb835c62b56afaec607b974a864efe3","src/swipe.js":"2e32eb36e026f0b1662d3e520544cb179d2c0589efdaa4263c61ca5a7f9e486b","src/times.js":"b88bbd32d12d26d3f6b262a2d460e8d5994dab15a8ea13faab9c0b75ab8df843","src/touch.js":"82023f9d68dc56bd8b98933dd6d72493fcd2ca367eee8b799fe5b964547db0de","src/update.js":"502afc5f3d8c099ed1e99143558c47c763514e9e84a9a1adf7c5c35d91fd42eb","src/voice.js":"ed52f5288045770d7d290a9faf1dacac9a7fa6d6a47a9e09d63d9cdb1d5a4e82","src/watch.js":"992f2e8efa922472367ef43ab9c89430bb399697eadb0bc09ccac9c6c2ab88d7","src/zoom.js":"a4250923843850c9dd19d83d3052b15dc0ca39d4d36a4dc9e044796ae0c71f5d"};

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
