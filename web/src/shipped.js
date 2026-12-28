// A build's files, kept whole: each is checked against the hash the build was published with.
// Used by the worker (sw.js).

const AT_ONCE = 6;

const hash = async bytes => [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))].map(b => b.toString(16).padStart(2, '0')).join('');

/**
 * Puts `files` (path to SHA-256) into the cache `kept`. What `kept` or one of the `others` has
 * already is not downloaded again, so a try after a break goes on from there. Throws when one
 * cannot be had as published: the build is not to be used then.
 */
export async function keepAll(files, kept, others, get = fetch) {
  const left = Object.entries(files);
  const keep = async ([path, want]) => {
    for (const cache of [kept, ...others]) {
      const had = await cache.match(path);
      const bytes = await had?.arrayBuffer();
      if (!bytes || await hash(bytes) !== want) continue;
      return cache === kept || put(path, bytes, had);
    }
    // Past the browser's HTTP cache; the address of its own, past the host's too.
    const came = await get(`${path}?${want.slice(0, 16)}`, { cache: 'reload' });
    const bytes = await came.arrayBuffer();
    if (!came.ok || await hash(bytes) !== want) throw new Error(`${path}: not as published`);
    return put(path, bytes, came);
  };
  // A new answer, with no address in it: the page's own is taken then.
  const put = (path, bytes, { headers }) => kept.put(path, new Response(bytes, { headers: { 'content-type': headers.get('content-type') ?? '' } }));
  await Promise.all(Array.from({ length: AT_ONCE }, async () => { while (left.length) await keep(left.shift()); }));
}
