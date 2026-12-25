import test from 'node:test';
import assert from 'node:assert/strict';
import { backSwipe } from '../src/swipe.js';

/** A screen with a "back" button or without, and a finger on it. */
function page(t, { back = true, selecting = false } = {}) {
  t.mock.timers.enable({ apis: ['Date'] });
  const root = new EventTarget(), shown = [];
  let pressed = 0, under = null;
  const own = { back };
  backSwipe(root, { button: () => own.back ? { click: () => pressed++ } : null, show: far => shown.push(far), end: press => { shown.push(press !== null); press?.(); }, now: () => Date.now(), selecting: () => selecting });
  const say = (type, points, on = '') => {
    if (type === 'touchstart') under = Object.assign(new EventTarget(), { isConnected: true, closest: what => what.split(', ').includes(on) ? {} : null });
    // A touch stays with what it began on, and goes no further up once that is out of the page.
    return [under, ...under.isConnected ? [root] : []].map(to => {
      const e = Object.assign(new Event(type, { cancelable: true }), { touches: points.map(([clientX, clientY]) => ({ clientX, clientY })) });
      if (to === root) Object.defineProperty(e, 'target', { value: under });
      to.dispatchEvent(e);
      return e.defaultPrevented;
    }).at(-1);
  };
  /** From the first point through the others in `ms`; how often "back" was pressed in all. */
  const swipe = (points, { ms = 600, on, end = 'touchend' } = {}) => {
    say('touchstart', [points[0]], on);
    for (const p of points.slice(1)) { t.mock.timers.tick(ms / (points.length - 1)); say('touchmove', [p], on); }
    say(end, []);
    return pressed;
  };
  return { own, say, swipe, shown, drawAnew: () => { under.isConnected = false; }, pressed: () => pressed };
}

test('from the left edge: as the button', t => {
  const { swipe, shown } = page(t);
  assert.equal(swipe([[5, 300], [40, 305], [100, 310]]), 1);
  assert.deepEqual(shown, [35, 95, true]);
  assert.equal(swipe([[5, 300], [40, 305], [50, 305]]), 1, 'let go too soon');
  assert.equal(swipe([[5, 300], [100, 305], [30, 305]]), 1, 'brought back');
  assert.equal(swipe([[5, 300], [25, 305], [45, 305]], { ms: 100 }), 2, 'a flick');
});

test('what is under the finger is drawn anew', t => {
  const { say, shown, drawAnew, pressed } = page(t);
  for (const last of [100, 20]) {
    say('touchstart', [[5, 300]]);
    say('touchmove', [[60, 300]]);
    drawAnew();
    say('touchmove', [[last, 300]]);
    say('touchend', []);
  }
  assert.deepEqual([shown, pressed()], [[55, 95, true, 55, 15, false], 1]);
});

test('no other swipe goes back', t => {
  const { own, swipe, say, shown } = page(t);
  swipe([[200, 300], [260, 300], [380, 300]]);
  swipe([[385, 300], [300, 300], [100, 300]]);
  swipe([[5, 300], [10, 340], [120, 400]]);
  for (const on of ['.stage', 'input', 'textarea', '.grip']) swipe([[5, 300], [60, 300], [200, 300]], { on });
  assert.equal(swipe([[5, 300], [60, 300], [200, 300]], { end: 'touchcancel' }), 0, 'the phone took it for its own');
  say('touchstart', [[5, 300]]);
  say('touchmove', [[60, 300]]);
  say('touchmove', [[90, 300], [200, 300]]);
  say('touchend', []);
  own.back = false;
  shown.length = 0;
  assert.equal(swipe([[5, 300], [60, 300], [200, 300]]), 0, 'a main screen');
  assert.deepEqual(shown, []);
});

test('the page scrolls as before, and letters are selected', t => {
  const { say } = page(t);
  say('touchstart', [[5, 300]]);
  assert.equal(say('touchmove', [[8, 330]]), false);
  assert.equal(say('touchmove', [[80, 330]]), false, 'decided once');
  say('touchend', []);
  say('touchstart', [[5, 300]]);
  assert.equal(say('touchmove', [[30, 302]]), true);
  t.mock.timers.reset();
  assert.equal(page(t, { selecting: true }).swipe([[5, 300], [60, 300], [200, 300]]), 0);
});
