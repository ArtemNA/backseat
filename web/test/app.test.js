import test from 'node:test';
import assert from 'node:assert/strict';
import { wanted } from '../src/app.js';
import { privateKeys, yields } from '../src/backseat.js';
import { initials } from '../src/dom.js';
import { shown } from '../src/pushed.js';
import { STRINGS } from '../src/strings.js';

test('the last device to start stays', () => {
  assert.equal(yields(10, 20, false), true, 'theirs is later');
  assert.equal(yields(20, 10, false), false);
  assert.equal(yields(20, 10, true), true, 'theirs started just now, whatever its clock');
  assert.equal(yields(null, 20, true), false, 'nothing here to leave');
  assert.equal(yields(10, null, true), false, 'theirs stopped');
});

test('the quality to ask for', () => {
  assert.equal(wanted({ quality: 'auto', mobile: '720p30 2000' }, false), '1080p60 8000');
  assert.equal(wanted({ quality: 'auto', mobile: '720p30 2000' }, true), '720p30 2000');
  assert.equal(wanted({ quality: 'auto', mobile: 'own' }, true), null);
  assert.equal(wanted({ quality: 'own', mobile: '720p30 2000' }, true), null, 'chosen for every network');
});

test('initials as the app\u2019s', () => {
  for (const [label, two] of [['(Не)Геи', 'НГ'], ['NeoGames', 'NG'], ['ігри', 'ІГ'], ['Вечірні гонки', 'ВГ'], ['x', 'X'], ['!!', '!'], ['', '']]) assert.equal(initials(label), two, label);
});

test('private chats are told from rooms', () => {
  const [a, b] = ['a'.repeat(64), 'b'.repeat(64)];
  assert.deepEqual(privateKeys(`dm:${a}:${b}`), [a, b]);
  assert.equal(privateKeys('room:TWTGM4VCTHR7'), null);
});

test('every language has every text', () => {
  const names = o => Object.entries(o).flatMap(([k, v]) => v && typeof v === 'object' && !Array.isArray(v) ? names(v).map(n => `${k}.${n}`) : [k]).sort();
  for (const [lang, texts] of Object.entries(STRINGS)) assert.deepEqual(names(texts), names(STRINGS.en), lang);
});

test('a message\u2019s text stays off the locked screen when asked', () => {
  const items = [{ m: { conv: 'R', text: 'secret' } }, { event: 'stream' }];
  const said = shown({ room: 'R', items }, { name: 'Ann', roomName: 'Games', text: STRINGS.en.push, open: false });
  assert.deepEqual(said.map(s => s.lines), [['Ann: New message'], ['Ann is streaming']]);
});
