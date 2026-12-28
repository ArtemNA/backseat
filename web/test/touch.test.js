import test from 'node:test';
import assert from 'node:assert/strict';
import { ownTaps } from '../src/touch.js';

/** A page: a stream with a picture and a button, and a link behind it. */
function page(t) {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  const got = [], root = new EventTarget(), own = [];
  const node = (name, button = false) => ({ name, isConnected: true, closest: what => (button && what === 'button' ? all[name] : null), matches: what => button && what === 'button', dispatchEvent: e => got.push([name, 'given', e.clientX]) });
  const all = { picture: node('picture'), button: node('button', true), link: node('link') };
  globalThis.MouseEvent = class extends Event { constructor(type, more) { super(type, more); this.clientX = more.clientX; } };
  globalThis.document = { elementFromPoint: () => all.button };
  t.after(() => { delete globalThis.MouseEvent; delete globalThis.document; });
  ownTaps(root, { contains: on => on === all.picture || on === all.button }, { now: () => Date.now(), trusted: () => true });
  root.addEventListener('click', e => got.push([e.on, 'click']));
  const say = (type, on, more = {}) => {
    const e = Object.assign(new Event(type, { cancelable: true }), { on, pointerType: 'touch', clientX: 5, clientY: 5, ...more });
    Object.defineProperty(e, 'target', { value: all[on] });
    root.dispatchEvent(e);
    return e;
  };
  const touch = (on, more) => { say('pointerdown', on, more); say('pointerup', on, more); };
  return { all, got, say, touch, own, after: ms => t.mock.timers.tick(ms) };
}

test('a tap on the stream that comes to a link behind it is the stream\u2019s', t => {
  const { got, say, touch } = page(t);
  touch('button');
  assert.equal(say('click', 'link').defaultPrevented, true);
  touch('picture');
  assert.equal(say('click', 'link').defaultPrevented, true);
  assert.deepEqual(got, [['button', 'given', 5], ['picture', 'given', 5]]);
});

test('a tap that comes where it should is left alone, once', t => {
  const { got, say, touch, after } = page(t);
  touch('button');
  assert.equal(say('click', 'button').defaultPrevented, false);
  after(1000);
  touch('link');
  assert.equal(say('click', 'link').defaultPrevented, false);
  say('pointerdown', 'picture', { pointerType: 'mouse' });
  assert.equal(say('click', 'picture').defaultPrevented, false);
  assert.deepEqual(got, [['button', 'click'], ['link', 'click'], ['picture', 'click']]);
});

test('a button is pressed though no click comes, also drawn anew meanwhile, and not twice', t => {
  const { all, got, say, touch, after } = page(t);
  const old = { ...all.button, isConnected: false, closest: () => old, matches: () => true };
  const now = all.button;
  all.button = old;
  say('pointerdown', 'button');
  all.button = now;
  say('pointerup', 'button');
  after(400);
  assert.deepEqual(got.splice(0), [['button', 'given', 5]]);
  say('click', 'button');
  assert.deepEqual(got, []);
});

test('a finger that slid pressed nothing', t => {
  const { got, say, after } = page(t);
  say('pointerdown', 'button');
  say('pointermove', 'button', { clientX: 60 });
  say('pointerup', 'button');
  after(400);
  assert.equal(say('click', 'link').defaultPrevented, true);
  assert.deepEqual(got, []);
});
