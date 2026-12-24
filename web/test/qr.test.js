import test from 'node:test';
import assert from 'node:assert/strict';
import { grey } from '../src/qr.js';
import { data, loadEngine } from './engine.js';

const engine = await loadEngine();
const skip = engine ? false : 'web/build.sh was not run';

/** The code of data/qr.txt as an RGBA picture, `scale` pixels a module, darkened and noisy. */
function picture(scale) {
  const [text, ...rows] = data('qr.txt').trimEnd().split('\n');
  const width = rows[0].length * scale;
  const rgba = new Uint8ClampedArray(width * rows.length * scale * 4);
  let noise = 7;
  for (let i = 0; i < rgba.length / 4; i++) {
    noise = (noise * 1103515245 + 12345) & 0x7fffffff;
    const dark = rows[Math.floor(Math.floor(i / width) / scale)][Math.floor((i % width) / scale)] === '#';
    const v = (dark ? 40 : 170) + ((noise >> 16) % 30);
    rgba.set([v, v, v - 10, 255], i * 4);
  }
  return { text, width, rgba };
}

test('a code in a grey, noisy picture is read', { skip }, () => {
  const { text, width, rgba } = picture(5);
  assert.equal(engine.readQr(grey(rgba), width), text);
});

test('a picture with no code gives nothing', { skip }, () => {
  assert.equal(engine.readQr(new Uint8Array(640 * 480).fill(128), 640), undefined);
  assert.equal(engine.readQr(new Uint8Array(0), 0), undefined);
});

test('grey weighs the colours and keeps black and white', () => {
  assert.deepEqual([...grey(new Uint8ClampedArray([0, 0, 0, 255, 255, 255, 255, 255, 0, 255, 0, 255, 0, 0, 255, 255]))], [0, 255, 149, 28]);
});
