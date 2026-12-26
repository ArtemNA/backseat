// The page of an invite (crates/server/src/lib.rs, `INVITE_PAGE`) and the QR code it draws (qr.js there).
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import { readInvite } from '../src/invite.js';
import { loadEngine } from './engine.js';

const engine = await loadEngine();
const skip = engine ? false : 'web/build.sh was not run';
const server = name => readFileSync(new URL(`../../crates/server/src/${name}`, import.meta.url), 'utf8');
const QR = server('qr.js'), PAGE = server('lib.rs').match(/const INVITE_PAGE[^]*?<script>\n([^]*?)<\/script>/)[1];

/** What a reader makes of the picture `svg`. */
function read(svg, scale = 4) {
  const side = Number(svg.match(/viewBox="0 0 (\d+)/)[1]), width = side * scale, picture = new Uint8Array(width * width).fill(255);
  for (const [, x, y, n] of svg.matchAll(/M(\d+) (\d+)h(\d+)v1/g)) for (let row = 0; row < scale; row++) picture.fill(0, ((y * scale + row) * width) + x * scale, ((y * scale + row) * width) + (Number(x) + Number(n)) * scale);
  return engine.readQr(picture, width);
}

test('a QR code of any length is read back', { skip }, () => {
  const { qrSvg } = vm.runInNewContext(`${QR};({ qrSvg })`, { TextEncoder });
  // Around where the versions change, and with every size of block.
  for (let length = 1; length <= 711 - 3; length += length < 40 ? 1 : 7) {
    const text = Array.from({ length }, (_, i) => String.fromCharCode(33 + (i * 7 + length) % 90)).join('');
    assert.equal(read(qrSvg(text)), text, `${length} bytes`);
  }
  assert.equal(qrSvg('x'.repeat(5000)), '');
});

const SECRET = '0123456789ABCDEFGHJKMNPQRS';
const CODES = { j: 'TWTG-M4VC-THR7', t: '0H4N-1NFB-KRKK-RY8Z-3HVT' };

/** The page at `path`, as the server fills it in, opened with `hash` on Windows or an iPhone. */
function opened({ kind = 'j', title = '', hash = '', agent = 'Windows NT 10.0', https = true, ended = 0 } = {}) {
  const query = title && `?title=${encodeURIComponent(title)}`, link = `https://example.org/${kind}/${CODES[kind]}${query}`;
  const html = PAGE.replace('{QRJS}', () => QR).replace('{WEB}', https ? `https://artemna.github.io/backseat/#join=${encodeURIComponent(link)}` : '').replace('{ENDS}', '0').replace('{ENDED}', ended)
    .replaceAll('{HREF}', `${CODES[kind].replaceAll('-', '')}${query}${query ? '&' : '?'}server=${encodeURIComponent('wss://example.org/ws')}`);
  const all = {}, $ = id => all[id] ??= { id, hidden: false, insertAdjacentHTML(_, made) { this.svg = made; } };
  const location = { hash, href: link + (hash && query ? '&' : '') + hash };
  $('open').href = html.match(/app="([^"]*)"/)[1];
  vm.runInNewContext(html, { TextEncoder, location, document: { getElementById: $ }, navigator: { userAgent: agent, language: 'en' }, setTimeout: act => act() });
  return { $, went: location.href };
}

test('an invite\u2019s page passes its secret on to the app, the web version and the QR code', { skip }, () => {
  for (const [kind, title] of [['j', ''], ['t', ''], ['t', 'Ігри & чай #k=']]) {
    const want = { room: CODES[kind].replaceAll('-', ''), server: 'wss://example.org/ws', title: title || null, secret: SECRET };
    const win = opened({ kind, title, hash: `#k=${SECRET}` });
    assert.deepEqual(readInvite(win.went), want, win.went);
    assert.equal(win.$('open').href, win.went);
    assert.deepEqual(readInvite(win.$('link').value), want);
    assert.equal(read(win.$('qr').svg), win.$('link').value);
    assert.equal(win.$('codeline').hidden, true, 'the code alone does not say who invites');
    const mac = opened({ kind, title, hash: `#k=${SECRET}`, agent: 'Macintosh' });
    assert.deepEqual(readInvite(decodeURIComponent(mac.$('open').href.split('#join=')[1])), want);
  }
});

test('an invite with no secret, or a wrong one, opens as before', { skip }, () => {
  for (const hash of ['', '#k=short', `#k=${SECRET}"><b>`]) {
    const { $, went } = opened({ hash });
    assert.equal(went, `backseat://join/TWTGM4VCTHR7?server=wss%3A%2F%2Fexample.org%2Fws`);
    assert.equal(read($('qr').svg), 'https://example.org/j/TWTG-M4VC-THR7');
    assert.equal($('codeline').hidden, false);
  }
  const plain = opened({ https: false, hash: `#k=${SECRET}` });
  assert.deepEqual([plain.$('qr').svg, plain.$('qr').hidden, readInvite(plain.went).secret], [undefined, true, SECRET]);
  assert.equal(opened({ ended: 1, hash: `#k=${SECRET}` }).$('qr').hidden, true);
});
