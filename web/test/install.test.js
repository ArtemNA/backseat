import test from 'node:test';
import assert from 'node:assert/strict';
import { pickLanguage, way } from '../src/install.js';
import { STRINGS } from '../src/strings.js';

const IPHONE = 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.1 Mobile/15E148 Safari/604.1';
const MAC = 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.1 Safari/605.1.15';
const ANDROID = 'Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/150.0.0.0 Mobile Safari/537.36';

test('each browser gets its own way', () => {
  assert.equal(way({ ua: IPHONE }), 'ios');
  assert.equal(way({ ua: IPHONE.replace('Version/26.1', 'CriOS/150.0.0.0') }), 'ios', 'Chrome on an iPhone');
  assert.equal(way({ ua: IPHONE.replace(/ Safari.*/, ' Instagram 400.0') }), 'ios-inside');
  assert.equal(way({ ua: IPHONE.replace(/ Version.*/, ' Mobile/15E148') }), 'ios-inside', 'a bare web view');
  assert.equal(way({ ua: MAC, touchPoints: 5 }), 'ios', 'an iPad says it is a Mac');
  assert.equal(way({ ua: MAC }), 'button');
  assert.equal(way({ ua: ANDROID }), 'button');
  assert.equal(way({ ua: ANDROID.replace('; K)', '; K; wv)') }), 'inside');
  assert.equal(way({ ua: IPHONE, standalone: true }), 'app');
});

test('the language is the first known one of the user\u2019s', () => {
  const known = Object.keys(STRINGS);
  assert.equal(pickLanguage(['de-DE', 'uk-UA', 'en'], known), 'uk');
  assert.equal(pickLanguage(['de'], known), 'en');
});

test('every language has every text', () => {
  const shape = strings => Object.entries(strings).map(([k, v]) => [k, Array.isArray(v) ? v.length : typeof v]);
  for (const [lang, strings] of Object.entries(STRINGS)) assert.deepEqual(shape(strings), shape(STRINGS.en), lang);
});
