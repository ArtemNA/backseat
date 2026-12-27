import test from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { keepAll } from '../src/shipped.js';
import { Update } from '../src/update.js';

const settle = () => new Promise(done => setTimeout(done, 5));

/** An app that has run for a while, with a new build waiting. `held`: the locks of its tabs. */
async function setup({ held = [], ran = 60_000, newest = 2 } = {}) {
  let now = 0;
  const said = [], waiting = { postMessage: m => said.push(m) };
  const registration = Object.assign(new EventTarget(), { active: {}, installing: null, waiting: null, update: async () => { said.push('check'); } });
  const workers = Object.assign(new EventTarget(), { controller: {}, register: async () => registration });
  const page = Object.assign(new EventTarget(), { hidden: false });
  const locks = { query: async () => ({ held }), request: async () => {} };
  const update = new Update({ workers, locks, page, reload: () => said.push('reload'), now: () => now, build: 1, newest: async () => newest });
  const real = globalThis.setInterval;
  globalThis.setInterval = () => {};
  try { await update.start(); } finally { globalThis.setInterval = real; }
  now += ran;
  const comes = async () => {
    const worker = registration.installing = new EventTarget();
    registration.dispatchEvent(new Event('updatefound'));
    registration.waiting = waiting;
    worker.dispatchEvent(new Event('statechange'));
    await settle();
  };
  const see = async hidden => { page.hidden = hidden; page.dispatchEvent(new Event('visibilitychange')); await settle(); };
  const takesOver = async () => { workers.dispatchEvent(new Event('controllerchange')); await settle(); };
  return { update, said, comes, see, takesOver, pass: ms => { now += ms; }, tick: async () => { update.tick(); await settle(); } };
}

test('only a later build is an update', async () => {
  for (const newest of [0, 1]) {
    const { update, said, comes, takesOver } = await setup({ ran: 1000, newest });
    await comes();
    assert.equal(update.ready, false, 'the same build again, or an old copy of the one before');
    await takesOver();
    assert.deepEqual(said, []);
  }
});

test('asked for, it is not offered any more, and comes though the worker says nothing', async t => {
  const { update, said, comes } = await setup();
  await comes();
  assert.equal(update.ready, true);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  update.now();
  assert.equal(update.ready, false);
  assert.deepEqual(said, ['use']);
  t.mock.timers.tick(3000);
  assert.deepEqual(said, ['use', 'reload']);
});

test('at the start a new build is taken by itself', async () => {
  const { said, comes, takesOver } = await setup({ ran: 1000 });
  await comes();
  assert.deepEqual(said, ['use']);
  await takesOver();
  assert.deepEqual(said, ['use', 'reload']);
});

test('in the middle of things it is only said', async () => {
  const { update, said, comes, see, pass, tick } = await setup();
  await comes();
  assert.equal(update.ready, true);
  assert.deepEqual(said, []);
  await see(true);
  pass(59_000);
  await tick();
  assert.deepEqual(said, [], 'away for a moment');
  pass(1000);
  await tick();
  assert.deepEqual(said, ['use']);
});

test('not under voice, by itself; but when asked', async () => {
  const { update, said, comes, see, pass, tick, takesOver } = await setup();
  update.busy = () => 'voice';
  await comes();
  await see(true);
  pass(600_000);
  await tick();
  assert.ok(!said.includes('use'));
  await takesOver();
  assert.ok(!said.includes('reload'), 'another tab took it: this one waits');
  update.now();
  assert.ok(said.includes('reload'));
});

test('not while another tab is busy', async () => {
  const { said, comes } = await setup({ ran: 1000, held: [{ name: 'backseat-busy other' }] });
  await comes();
  assert.deepEqual(said, []);
});

test('it is looked for on coming back, not every time', async () => {
  const { said, see, pass } = await setup({ ran: 30_000 });
  await see(true);
  await see(false);
  assert.deepEqual(said, []);
  pass(30_000);
  await see(true);
  await see(false);
  assert.deepEqual(said, ['check']);
});

const sha = text => createHash('sha256').update(text).digest('hex');

function cache(files = {}) {
  const all = new Map(Object.entries(files).map(([path, text]) => [path, new Response(text)]));
  return { all, match: async path => all.get(path)?.clone(), put: async (path, answer) => { all.set(path, answer); } };
}

test('a build is kept as published or not at all', async () => {
  const files = { 'a.js': sha('new a'), 'b.js': sha('same b') };
  const asked = [], site = { 'a.js': 'new a', 'b.js': 'same b' };
  const get = async url => { const path = url.split('?')[0]; asked.push(path); return new Response(site[path]); };
  const kept = cache(), old = cache({ 'a.js': 'old a', 'b.js': 'same b' });
  await keepAll(files, kept, [old], get);
  assert.deepEqual(asked, ['a.js'], 'what is the same is not downloaded');
  assert.equal(await kept.all.get('a.js').text(), 'new a');
  assert.equal(await kept.all.get('b.js').text(), 'same b');

  site['a.js'] = 'newer a';
  await assert.rejects(keepAll(files, cache(), [], get), /not as published/, 'the host mixes two builds');
});

test('a broken download goes on from where it was', async () => {
  const files = { 'a.js': sha('a'), 'b.js': sha('b') };
  const kept = cache(), asked = [];
  let network = false;
  const get = async url => { const path = url.split('?')[0]; if (path === 'b.js' && !network) throw new TypeError('no network'); asked.push(path); return new Response(path[0]); };
  await assert.rejects(keepAll(files, kept, [], get));
  // The other one still goes on: until it is kept, however busy the machine.
  for (const end = Date.now() + 5000; !kept.all.has('a.js') && Date.now() < end;) await settle();
  network = true;
  await keepAll(files, kept, [], get);
  assert.deepEqual(asked, ['a.js', 'b.js']);
});
