// The page keeps its size, as an app does: no pinch, no double tap, and none that an iPhone makes
// by itself for a field. The styles have the rest (rooms.css: `touch-action`, letters of 16px in
// every field).

const VIEW = 'width=device-width, initial-scale=1, maximum-scale=1, user-scalable=no, viewport-fit=cover';
/** So little is rounding, not a zoom. */
const SLACK = 1.01;
const SETTLE_MS = 300;

/** What there is to see, as if nothing was zoomed: {height, top}. */
export function seen({ height, offsetTop, scale = 1 }) {
  return scale > SLACK ? { height: height * scale, top: 0 } : { height, top: offsetTop };
}

export function noZoom() {
  const meta = document.querySelector('meta[name=viewport]');
  meta.content = VIEW;
  // Safari does not go by the line above for two fingers.
  for (const type of ['gesturestart', 'gesturechange']) document.addEventListener(type, e => e.preventDefault(), { passive: false });
  document.addEventListener('touchmove', e => { if (e.touches.length > 1) e.preventDefault(); }, { passive: false });
  let later = 0;
  const back = () => {
    if (visualViewport.scale <= SLACK) return;
    // The browser fits the page anew only to a line that is not what it was.
    meta.content = meta.content === VIEW ? `${VIEW}, minimum-scale=1` : VIEW;
    scrollTo(0, 0);
  };
  globalThis.visualViewport?.addEventListener('resize', () => {
    clearTimeout(later);
    later = setTimeout(back, SETTLE_MS);
  });
}
