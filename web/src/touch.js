// What lies over the chat takes its touches itself. An iPhone looks for something to press around
// a finger: a tap on the stream's picture or its buttons went to a link in the chat behind it,
// scrolled out of sight there.

/** A tap that brought no click by then brings none. */
const CLICK_MS = 350;
/** A click later than this after a finger left is of another tap (a mouse, a screen reader). */
const LATE_MS = 800;
/** A finger that went further did not tap. */
const TAP = 10;

/**
 * Taps that begin on `over` stay with it: a click they bring elsewhere (`root` holds both) is taken
 * back and given to what the finger was on, and a button in `over` is pressed without one too.
 */
export function ownTaps(root, over, { signal, now = () => performance.now(), trusted = e => e.isTrusted } = {}) {
  let tap = null, timer = 0;
  const give = () => {
    const { on } = tap;
    tap.done = true;
    clearTimeout(timer);
    // Drawn anew under the finger, a button is found where it was.
    const there = on.isConnected ? on : document.elementFromPoint(tap.x, tap.y);
    if (there && over.contains(there)) there.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, clientX: tap.x, clientY: tap.y }));
  };
  root.addEventListener('pointerdown', e => {
    clearTimeout(timer);
    tap = over.contains(e.target) && e.pointerType !== 'mouse' ? { on: e.target.closest('button') ?? e.target, field: !!e.target.closest('textarea'), x: e.clientX, y: e.clientY, at: null, far: false, done: false } : null;
  }, { capture: true, signal });
  root.addEventListener('pointermove', e => { if (tap && tap.at === null) tap.far ||= Math.hypot(e.clientX - tap.x, e.clientY - tap.y) > TAP; }, { capture: true, signal });
  root.addEventListener('pointercancel', () => { tap = null; }, { capture: true, signal });
  root.addEventListener('pointerup', () => {
    if (!tap) return;
    tap.at = now();
    if (!tap.far && tap.on.matches('button')) timer = setTimeout(() => { if (tap && !tap.done) give(); }, CLICK_MS);
  }, { capture: true, signal });
  root.addEventListener('click', e => {
    if (!trusted(e) || !tap || (tap.at !== null && now() - tap.at > LATE_MS)) return;
    // The first click that is where it should be is the tap's own.
    if (!tap.done && over.contains(e.target)) { tap.done = true; clearTimeout(timer); return; }
    e.preventDefault();
    e.stopImmediatePropagation();
    if (!tap.done && !tap.far && !tap.field) give();
  }, { capture: true, signal });
}
