import assert from 'node:assert/strict';
import { test } from 'node:test';
import { GROUP_MS, startsGroup, within } from '../src/desktop.js';
import { nameColour } from '../src/dom.js';

test('a name has the colour it has in the app for Windows', () => {
  // crates/app-gpui/src/main.rs, `name_colour`: the sum goes round at 32 bits.
  assert.deepEqual(['', 'a', 'Марко', 'a much longer name \u{1f427}'].map(nameColour), ['#c2622d', '#7a6a2e', '#9a4e6b', '#9a4e6b']);
});

test('messages of one author go under one name for five minutes', () => {
  const m = (author, ts, more) => ({ author, ts, ...more });
  assert.equal(startsGroup(undefined, m('a', 0)), true);
  assert.equal(startsGroup(m('a', 0), m('a', GROUP_MS)), false);
  assert.equal(startsGroup(m('a', 0), m('a', GROUP_MS + 1)), true);
  assert.equal(startsGroup(m('a', 0), m('b', 1)), true);
  assert.equal(startsGroup(m('a', 0), m('a', 1, { reply_to: 'x' })), true, 'an answer has its author beside it');
  assert.equal(startsGroup(m('a', 0), m('a', 1), false), true, 'another day');
});

test('a menu opens within the window', () => {
  assert.deepEqual(within([100, 50], [200, 100], [1280, 800]), [100, 50]);
  assert.deepEqual(within([1270, 790], [200, 100], [1280, 800]), [1072, 692]);
  assert.deepEqual(within([0, 0], [2000, 100], [1280, 800]), [8, 8]);
});
