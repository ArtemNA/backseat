import test from 'node:test';
import assert from 'node:assert/strict';
import { inviteLink, newCode, readInvite } from '../src/invite.js';

// The cases of the app's own tests (crates/app-gpui/src/join.rs, crates/protocol).
const TEMPORARY = '0H4N1NFBKRKKRY8Z3HVT';
const LASTING = '0H4NZZZZZZZKRY8Z3HVT';

test('reads a link, the app\u2019s own link and a bare code', () => {
  assert.deepEqual(readInvite('https://example.com/j/TWTG-M4VC-THR7'), { room: 'TWTGM4VCTHR7', server: 'wss://example.com/ws', title: null });
  assert.deepEqual(readInvite('http://127.0.0.1:9000/j/TWTGM4VCTHR7')?.server, 'ws://127.0.0.1:9000/ws');
  assert.deepEqual(readInvite(`backseat://join/${TEMPORARY}?title=Fri%20%D0%86%D0%B3%D1%80%D0%B8&server=wss%3A%2F%2Fexample.com%2Fws`), { room: TEMPORARY, server: 'wss://example.com/ws', title: 'Fri Ігри' });
  assert.deepEqual(readInvite(' twtg m4vc thr7 '), { room: 'TWTGM4VCTHR7', server: null, title: null });
  assert.equal(readInvite('TWTGM4VCTHRO')?.room, 'TWTGM4VCTHR0', 'a letter that looks like a digit');
});

test('takes nothing else', () => {
  for (const text of ['', 'hello', 'https://example.com/', 'https://example.com/j/short', 'TWTG_M4VC_THR7']) assert.equal(readInvite(text), null, text);
  assert.equal(readInvite('https://example.com/j/TWTGM4VCTHR7?server=javascript:alert(1)').server, null);
});

test('the link leads back to the room', () => {
  for (const [room, title, page] of [['TWTGM4VCTHR7', 'Ігри', '/j/'], [TEMPORARY, 'Ігри & чай', '/t/'], [LASTING, 'Ігри', '/j/']]) {
    const link = inviteLink({ server: 'wss://example.com/ws', room, title });
    assert.ok(link.startsWith(`https://example.com${page}`), link);
    assert.deepEqual(readInvite(link), { room, server: 'wss://example.com/ws', title: page === '/t/' ? title : null });
  }
  assert.ok(readInvite(newCode()));
});
