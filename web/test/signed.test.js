import test from 'node:test';
import assert from 'node:assert/strict';
import { Signed } from '../src/signed.js';

function setup() {
  const room = Object.assign(new EventTarget(), { id: 1, peers: new Map([[2, { name: 'Ann' }]]), said: [], signal(...all) { this.said.push(all); } });
  const known = new Map([['of 2 as Ann', 'ann']]);
  const chat = Object.assign(new EventTarget(), { signMember: (id, to) => `${id} for ${to}`, signedMember: (id, to, name, sig) => sig === `${id} for ${to}` ? known.get(`of ${id} as ${name}`) : undefined });
  const signed = new Signed(room, chat);
  let changes = 0;
  signed.addEventListener('change', () => changes++);
  const say = (type, detail) => room.dispatchEvent(new CustomEvent(type, { detail }));
  return { room, chat, known, signed, say, from: (id, payload) => say('signal', { from: id, kind: 'k/member', payload }), changes: () => changes };
}

test('everyone is told who we are, who comes later too', () => {
  const { room, say } = setup();
  say('welcome');
  say('peer', { id: 3 });
  assert.deepEqual(room.said, [[2, 'k/member', '1 for 2'], [3, 'k/member', '1 for 3']]);
});

test('who signed is known until they leave or go by another name', () => {
  const { room, signed, say, from, changes } = setup();
  from(2, 'nonsense');
  assert.deepEqual([signed.keys.size, changes()], [0, 0]);
  from(2, '2 for 1');
  from(2, '2 for 1');
  assert.deepEqual([signed.keys.get(2), changes()], ['ann', 1]);
  room.peers.set(2, { name: 'Bob' });
  say('peer', { id: 2 });
  assert.deepEqual([signed.keys.size, changes()], [0, 2]);
  room.peers.set(2, { name: 'Ann' });
  say('peer', { id: 2 });
  assert.equal(signed.keys.get(2), 'ann');
  room.peers.delete(2);
  say('left', 2);
  assert.equal(signed.keys.size, 0);
  room.peers.set(2, { name: 'Ann' });
  say('peer', { id: 2 });
  assert.equal(signed.keys.size, 0, 'what the one before signed is gone');
});

test('one nobody knew is known once their other device proved the key', () => {
  const { room, chat, known, signed, say, from } = setup();
  // The signature may come before the room lists them.
  from(3, '3 for 1');
  room.peers.set(3, { name: 'Zed' });
  say('peer', { id: 3 });
  assert.equal(signed.keys.size, 0);
  known.set('of 3 as Zed', 'zed');
  chat.dispatchEvent(new Event('peer'));
  assert.equal(signed.keys.get(3), 'zed');
});
