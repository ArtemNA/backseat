import test from 'node:test';
import assert from 'node:assert/strict';
import { invited, inviteLink, keepInvite, newCode, readInvite, takeInvite, takeInvites } from '../src/invite.js';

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

/** As kept.js, with nothing behind it. */
const values = {}, store = { get: async name => values[name], set: async some => { Object.assign(values, some); } };
const take = () => takeInvite(Date.now(), store);

/** The page's window, opened at `address`. */
function opened(address, { launches = true } = {}) {
  const win = new EventTarget();
  win.location = new URL(address);
  win.now = 0;
  win.performance = { now: () => win.now };
  win.history = { state: { trail: [] }, replaceState: (state, _, to) => { win.state = state; win.location.href = new URL(to, win.location); } };
  if (launches) win.launchQueue = { setConsumer: act => { win.launch = targetURL => act({ targetURL }); } };
  return win;
}

const LINK = 'https://example.com/j/TWTG-M4VC-THR7?title=%D0%86%D0%B3%D1%80%D0%B8%20%26%20%D1%87%D0%B0%D0%B9';
// As the invite's page writes it (crates/server/tests/temp.rs).
const PAGE = 'https://artemna.github.io/backseat/', JOIN = `${PAGE}#join=${encodeURIComponent(LINK)}`;

test('an invite in the page\u2019s address', () => {
  assert.equal(invited(JOIN), LINK);
  assert.equal(readInvite(invited(JOIN)).title, 'Ігри & чай');
  for (const other of [PAGE, `${PAGE}#join=`, `${PAGE}#join=%`, `${PAGE}#join=TWTGM4VCTHR7`, `${PAGE}#${encodeURIComponent(LINK)}`, `${PAGE}#join=${encodeURIComponent(`${LINK}&server=wss://%`)}`]) assert.equal(invited(other), null, other);
});

test('an invite the page is opened with is kept once, and not for ever', async () => {
  let came = 0;
  const win = opened(JOIN);
  await takeInvites(() => came++, win, store);
  assert.deepEqual([win.location.href, win.state], [PAGE, { trail: [] }], 'the address says it no more');
  assert.equal(await take(), LINK);
  assert.equal(await take(), null);
  // The browser tells the installed app what it was opened with too, and again after a reload.
  await win.launch(JOIN);
  assert.deepEqual([came, await take()], [0, null]);
  // A link while the app runs.
  win.now = 60_000;
  await win.launch(JOIN);
  assert.deepEqual([came, await take()], [1, LINK]);
  await win.launch(PAGE);
  assert.deepEqual([came, await take()], [1, null], 'only opened again');
  await keepInvite(LINK, 0, store);
  assert.equal(await takeInvite(2 * 3600_000, store), null, 'too old');
});

test('an invite that comes into an open tab', async () => {
  let came;
  const said = new Promise(done => { came = done; }), win = opened(PAGE, { launches: false });
  await takeInvites(came, win, store);
  assert.equal(await take(), null);
  win.location.href = JOIN;
  win.dispatchEvent(new Event('hashchange'));
  await said;
  assert.deepEqual([win.location.href, await take()], [PAGE, LINK]);
});
