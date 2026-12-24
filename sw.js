// Opens the app with no network. With one, the files always come from it, so an update is
// there at the next start; the copy kept here only stands in.
const KEPT = 'backseat';

self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', event => event.waitUntil(self.clients.claim()));

self.addEventListener('fetch', event => {
  const { request } = event;
  if (request.method !== 'GET' || !request.url.startsWith(self.registration.scope)) return;
  event.respondWith((async () => {
    const kept = await caches.open(KEPT);
    try {
      const fresh = await fetch(request);
      if (fresh.ok) event.waitUntil(kept.put(request, fresh.clone()));
      return fresh;
    } catch (error) {
      const old = await kept.match(request, { ignoreSearch: true });
      if (old) return old;
      throw error;
    }
  })());
});
