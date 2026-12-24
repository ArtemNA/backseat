import test from 'node:test';
import assert from 'node:assert/strict';
import { pickLanguage, way } from '../src/install.js';
import { isPhone } from '../src/install.js';
import { STRINGS } from '../src/strings.js';

const IPHONE = 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.1 Mobile/15E148 Safari/604.1';
const MAC = 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.1 Safari/605.1.15';
const ANDROID = 'Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/150.0.0.0 Mobile Safari/537.36';
const LINUX = 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/150.0.0.0 Safari/537.36';
const WINDOWS = LINUX.replace('X11; Linux x86_64', 'Windows NT 10.0; Win64; x64');

test('each browser gets its own way', () => {
  assert.equal(way({ ua: IPHONE }), 'ios');
  assert.equal(way({ ua: IPHONE.replace('Version/26.1', 'CriOS/150.0.0.0') }), 'ios', 'Chrome on an iPhone');
  assert.equal(way({ ua: IPHONE.replace(/ Safari.*/, ' Instagram 400.0') }), 'ios-inside');
  assert.equal(way({ ua: IPHONE.replace(/ Version.*/, ' Mobile/15E148') }), 'ios-inside', 'a bare web view');
  assert.equal(way({ ua: MAC, touchPoints: 5 }), 'ios', 'an iPad says it is a Mac');
  assert.equal(way({ ua: MAC }), 'desktop');
  assert.equal(way({ ua: LINUX }), 'desktop');
  assert.equal(way({ ua: LINUX, touchPoints: 5 }), 'button', 'an Android tablet that asks for desktop sites');
  assert.equal(way({ ua: WINDOWS }), 'windows');
  assert.equal(way({ ua: WINDOWS, touchPoints: 10, standalone: true }), 'windows', 'also when it was installed before');
  assert.equal(way({ ua: ANDROID }), 'button');
  assert.equal(way({ ua: ANDROID.replace('; K)', '; K; wv)') }), 'inside');
  assert.equal(way({ ua: IPHONE, standalone: true }), 'app');
});

test('the language is the first known one of the user\u2019s', () => {
  const known = Object.keys(STRINGS);
  assert.equal(pickLanguage(['de-DE', 'uk-UA', 'en'], known), 'uk');
  assert.equal(pickLanguage(['de'], known), 'en');
  assert.equal(pickLanguage([null, 'uk'], known), 'uk');
  assert.equal(pickLanguage(['ru', 'uk'], known), 'ru', 'the one chosen on the page goes first');
});

test('every language has every text', () => {
  const shape = strings => Object.entries(strings).map(([k, v]) => [k, Array.isArray(v) ? v.length : typeof v]);
  for (const [lang, strings] of Object.entries(STRINGS)) assert.deepEqual(shape(strings), shape(STRINGS.en), lang);
});

test('what is a phone or a tablet', () => {
  const [iphone, ipad, mac, windows, linux] = ['iPhone; CPU iPhone OS 26_4', 'Macintosh; Intel Mac OS X 10_15_7', 'Macintosh; Intel Mac OS X 10_15_7', 'Windows NT 10.0', 'X11; Linux x86_64'].map(s => `Mozilla/5.0 (${s})`);
  assert.deepEqual([[iphone, 5], [ipad, 5], ['Mozilla/5.0 (Linux; Android 16)', 5], [linux, 5], [mac, 0], [windows, 10], [linux, 0], ['node', undefined]].map(([ua, touchPoints]) => isPhone({ ua, touchPoints })), [true, true, true, true, false, false, false, false]);
});
