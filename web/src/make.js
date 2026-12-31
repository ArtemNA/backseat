// Making a room on its server (crates/protocol, `ClientMsg::Create`): the server gives a task, its
// answer makes the room. And a room's password (crates/protocol/src/make.rs).

import { newCode } from './invite.js';
import { dial } from './lines.js';

/** What the server says (crates/protocol, `temp`). */
export const SAID = {
  wait: 'too many tries, wait a little',
  notFromHere: 'rooms on this server are not made from this page',
  ownerOnly: 'this server opens only rooms made by its owner',
  locked: 'this room has a password: Backseat 0.7 or newer asks for it',
  wrong: 'wrong password',
  unset: 'this room waits for its maker to set the password',
  starting: 'the server is starting, try again',
  notYours: 'only who made the room sets its password',
};

export const MIN_PASSWORD = 6;
const ROUNDS = 200_000;
/** For each answer of the server: one asleep (Render's) wakes in about a minute. */
const ANSWER_MS = 70_000;
/** Tries at once: some 10 ms on a computer, 50 on a phone, so that the page goes on meanwhile. */
const TRIES = 20_000;

/** What the server gets of the password of `room`: as `lock` of make.rs, but by the browser, not on the page's thread. */
export async function lockOf(room, password) {
  const bytes = text => new TextEncoder().encode(text);
  const key = await crypto.subtle.importKey('raw', bytes(password.trim()), 'PBKDF2', false, ['deriveBits']);
  const bits = await crypto.subtle.deriveBits({ name: 'PBKDF2', hash: 'SHA-256', salt: bytes(`backseat-lock-v1:${room}`), iterations: ROUNDS }, key, 256);
  return Array.from(new Uint8Array(bits), b => b.toString(16).padStart(2, '0')).join('');
}

/** The answer to a task. `solve(task, bits, from, tries)`: the engine's. */
async function answerTo({ task, bits }, solve) {
  for (let from = 0; ; from += TRIES) {
    const found = solve(task, bits, from, TRIES);
    if (found !== undefined) return found;
    await new Promise(done => setTimeout(done));
  }
}

/**
 * Makes a room on the server at `url`, with `password` when given: {room, key, lock}, the last two
 * null when the server gives none. Throws the server's word, 'no-server', or 'old' (one before 0.7
 * knows no passwords). `name`: ours, for such a one, which says only to who joins whether it lets in.
 */
export function makeRoom(url, { password = null, name, solve }) {
  return new Promise((resolve, reject) => {
    let ws, timer, made = null, locked = Boolean(password), trying = false;
    const over = (act, what) => {
      clearTimeout(timer);
      ws.onclose = ws.onmessage = null;
      ws.close();
      act(what);
    };
    const fail = said => over(reject, new Error(said));
    const send = message => {
      clearTimeout(timer);
      timer = setTimeout(() => fail('no-server'), ANSWER_MS);
      ws.send(JSON.stringify(message));
    };
    const take = async m => {
      if (m.type === 'task') {
        const answer = await answerTo(m, solve);
        if (ws.onmessage) send({ type: 'create', answer, locked });
      } else if (m.type === 'created') {
        made = { room: m.room, key: m.key ?? null, lock: null };
        if (!locked) return over(resolve, made);
        made.lock = await lockOf(made.room, password);
        if (ws.onmessage) send({ type: 'lock', room: made.room, key: made.key, lock: made.lock });
      } else if (m.type === 'locked') over(resolve, made);
      else if (m.type === 'welcome' && trying) {
        send({ type: 'leave' });
        over(resolve, made);
      } else if (m.type === 'error') {
        if (trying || made || !m.message.startsWith('bad message')) return fail(m.message);
        if (locked) return fail('old');
        [trying, made] = [true, { room: newCode(), key: null, lock: null }];
        send({ type: 'join', room: made.room, name });
      }
    };
    try { ws = dial(url); } catch { return reject(new Error('no-server')); }
    timer = setTimeout(() => fail('no-server'), ANSWER_MS);
    ws.onopen = () => send({ type: 'create', locked });
    ws.onclose = () => fail('no-server');
    ws.onmessage = ({ data }) => {
      let m;
      try { m = JSON.parse(data); } catch { return; }
      take(m).catch(error => fail(error.message ?? String(error)));
    };
  });
}
