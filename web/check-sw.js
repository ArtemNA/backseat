// The phone check's notifications (check.html), apart from the app's own worker: a scope of
// its own, gone with "Прибрати адресу". What it did is kept for the page, which may sleep.
const note = async text => {
  const log = await caches.open('check');
  await log.put(`./check/${Date.now()}-${Math.random()}`, new Response(`${new Date().toLocaleTimeString('uk')} ${text}`));
  for (const page of await self.clients.matchAll({ includeUncontrolled: true })) page.postMessage('note');
};

const show = async (title, body) => {
  try {
    await self.registration.showNotification(title, { body, icon: 'icons/192.png', tag: 'check' });
    await navigator.setAppBadge?.(1);
    await note(`показано: ${title}`);
  } catch (error) {
    await note(`не показано: ${error.name}: ${error.message}`);
  }
};

self.addEventListener('install', () => self.skipWaiting());

self.addEventListener('message', event => {
  event.waitUntil(new Promise(done => setTimeout(done, event.data.after)).then(() => show('Backseat', 'Місцеве сповіщення: сторінка показала його сама')));
});

// A push always shows something: iOS takes the permission back from an app that does not.
self.addEventListener('push', event => {
  let text = 'без тексту';
  try { text = event.data?.text() || text; } catch { /* it could not be read: shown as such */ }
  event.waitUntil(show('Backseat: push', text.slice(0, 200)));
});

self.addEventListener('notificationclick', event => {
  event.notification.close();
  event.waitUntil((async () => {
    await note('натиснуто');
    const [page] = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
    await (page ? page.focus() : self.clients.openWindow('check.html'));
  })());
});
