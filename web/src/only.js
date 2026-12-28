// One page at a time has the rooms: two of them, each with a chat's engine of its own, would write
// over each other's history, rooms and names (kept.js).

const LOCK = 'backseat-rooms';
/** A page that is loaded again may get here before its old self has let go. */
const WAIT_MS = 1500;
/** What the page they are taken from was writing is written by then. */
const SETTLE_MS = 300;

/**
 * `take(lost)` resolves to whether the rooms are this page's now, until it is closed or another
 * takes them (`lost` is called then). `steal`: from the page that has them. In a browser with no
 * locks every page has them, as before.
 */
export function rooms({ locks = globalThis.navigator?.locks, wait = WAIT_MS, settle = SETTLE_MS } = {}) {
  let held = false;
  return async function take(lost, { steal = false } = {}) {
    if (!locks || held) return true;
    const late = new AbortController();
    const timer = steal ? null : setTimeout(() => late.abort(), wait);
    const got = await new Promise(resolve => {
      const hold = () => {
        clearTimeout(timer);
        held = true;
        resolve(true);
        return new Promise(() => {});
      };
      locks.request(LOCK, steal ? { steal } : { signal: late.signal }, hold).catch(() => {
        clearTimeout(timer);
        if (held) lost();
        // Refused for another reason than the wait: no locks here.
        else resolve(!late.signal.aborted);
      });
    });
    if (got && steal) await new Promise(done => setTimeout(done, settle));
    return got;
  };
}
