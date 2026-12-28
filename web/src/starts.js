// The page's starts and its own reloads, counted over the reloads: whatever goes round in circles
// here, the server gets no more than a few joins a minute of it.

const SPAN_MS = 60_000;
/** So many starts within SPAN_MS are a person's; each one more waits twice as long. */
const FREE = 3;
const LONGEST_MS = 60_000;
const RELOAD_MS = 60_000;

const read = (store, name) => { try { return JSON.parse(store.getItem(name)) ?? null; } catch { return null; } };
const write = (store, name, value) => { try { store.setItem(name, JSON.stringify(value)); } catch { /* not counted then */ } };

/** One more start, now: how long (ms) to wait before anything is asked of the server. */
export function startWait(store = globalThis.sessionStorage, now = Date.now()) {
  const lately = [read(store, 'starts') ?? []].flat().filter(at => at <= now && now - at < SPAN_MS);
  write(store, 'starts', [...lately, now].slice(-20));
  return lately.length < FREE ? 0 : Math.min(1000 * 2 ** (lately.length - FREE + 1), LONGEST_MS);
}

/** Whether the page may reload by itself now: once in RELOAD_MS. */
export function mayReload(store = globalThis.sessionStorage, now = Date.now()) {
  const last = read(store, 'reloaded');
  if (last !== null && last <= now && now - last < RELOAD_MS) return false;
  write(store, 'reloaded', now);
  return true;
}
