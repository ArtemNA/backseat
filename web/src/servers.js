// The servers of the rooms: Backseat's own, which nobody has to know of, and others people run.

/** Backseat's own servers, the one for new rooms first. As in the app (crates/backseat-core/src/servers.rs). */
export const OFFICIAL = [{ url: 'wss://streamer-signaling.onrender.com/ws', name: 'Backseat' }];

const same = (a, b) => URL.canParse(a) && URL.canParse(b) && new URL(a).href === new URL(b).href;
export const official = url => OFFICIAL.find(o => same(o.url, url)) ?? null;
export const hostOf = url => new URL(url).host;

/** An address a person typed (a site, a link or the socket itself) as the server's; null: none. */
export function readServer(text) {
  const said = text.trim(), full = /^[a-z]+:\/\//i.test(said) ? said : `https://${said}`;
  if (!said || /\s/.test(said) || !URL.canParse(full)) return null;
  const { protocol, host, pathname } = new URL(full);
  const way = { 'https:': 'wss:', 'http:': 'ws:', 'wss:': 'wss:', 'ws:': 'ws:' }[protocol];
  if (!way || !host) return null;
  return `${way}//${host}${/^wss?:$/.test(protocol) && pathname !== '/' ? pathname : '/ws'}`;
}

/**
 * Where a room can be made: Backseat's own first, then those of the `places` (`Backseat.places`),
 * where only the owner makes rooms last. Each {url, name, official, rooms (our rooms there), able}.
 */
export function choices(places, own = OFFICIAL) {
  const all = own.map(o => ({ ...o, official: true, rooms: [], able: true }));
  for (const p of places) {
    const { server } = p.saved;
    let one = all.find(o => same(o.url, server));
    if (!one) all.push(one = { url: server, name: hostOf(server), official: false, rooms: [], able: true });
    one.rooms.push(p.label);
    // A server before 0.7 does not say.
    if (p.room.canCreate === false) one.able = false;
  }
  const last = o => o.official ? 0 : o.able ? 1 : 2;
  return all.sort((a, b) => last(a) - last(b));
}
