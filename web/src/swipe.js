// A swipe from the left edge does what the "back" button at the top left does, the same on an
// iPhone and on an Android with buttons. Where a phone has a gesture of its own there, it takes
// the touch away from the page and comes as its "back" (`popstate`, app.js).

/** How near the edge it begins, and how far it goes to count; a flick goes less far. */
const EDGE = 28, FAR = 72, FLICK = 32, FLICK_MS = 200;
/** By then it is known whether a finger goes aside or along the page. */
const SLOP = 8;

/**
 * `button()`: the "back" button there is now, or null: then a swipe does nothing. `show(far, enough)`:
 * how far the finger is, `enough`: letting go presses it; null: over.
 */
export function backSwipe(root, { button, show = () => {}, signal, now = () => performance.now(), selecting = () => !getSelection().isCollapsed }) {
  let swipe = null;
  const over = () => { if (swipe?.goes) show(null); swipe = null; };
  const enough = far => far >= FAR || (far >= FLICK && now() - swipe.at <= FLICK_MS);
  root.addEventListener('touchstart', e => {
    over();
    const [{ clientX: x, clientY: y }] = e.touches;
    // The stream and what is typed or dragged have touches of their own.
    if (e.touches.length > 1 || x > EDGE || e.target.closest('.stage, input, textarea, .grip') || selecting()) return;
    if (button()) swipe = { x, y, at: now(), far: 0, goes: false };
  }, { passive: true, signal });
  root.addEventListener('touchmove', e => {
    if (!swipe) return;
    if (e.touches.length > 1) return over();
    const [{ clientX, clientY }] = e.touches, far = clientX - swipe.x, along = Math.abs(clientY - swipe.y);
    if (!swipe.goes) {
      if (Math.max(Math.abs(far), along) < SLOP) return;
      // Along the page: it scrolls, or a scroll has begun already.
      if (far <= along || e.cancelable === false) return over();
      swipe.goes = true;
    }
    e.preventDefault();
    swipe.far = far;
    show(Math.max(0, far), enough(far));
  }, { passive: false, signal });
  root.addEventListener('touchend', () => {
    const press = swipe?.goes && enough(swipe.far);
    over();
    if (press) button()?.click();
  }, { signal });
  root.addEventListener('touchcancel', over, { signal });
}
