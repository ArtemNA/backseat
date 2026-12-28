// Signing in by the QR code that Backseat on a PC shows ("Add a phone"): both meet in a room
// named by the code's key, and the profile comes over the direct link, sealed with that key
// (crates/chat/src/handover.rs). The code is good for two minutes and one device.

import * as kept from './kept.js';
import { Links } from './links.js';
import { readProfile } from './profile.js';
import { toBytes, toText } from './push.js';
import { Room } from './room.js';

const MARK = 'BACKSEAT-ADD:1:';
const ABC = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
// As crates/protocol's `service`: rooms that only the apps use, which a server knows by these.
const HANDOVER = 'handover-';
const DEVICES = 'devices-';
const NAME = 'phone';
/** The person at the PC may take that long to say yes; then no piece comes for so long. */
const ANSWER_MS = 130_000;
const PIECE_MS = 30_000;
/** The server to answer, and the PC to be there: it is before the code is shown. */
const THERE_MS = 15_000;
/** The link with the PC to open: directly or over the server's relay, where it lends one. */
const LINK_MS = 45_000;

const utf8 = new TextEncoder();

/** As the app's `hkdf`: 32 bytes. */
async function hkdf(salt, secret, info) {
  const key = await crypto.subtle.importKey('raw', secret, 'HKDF', false, ['deriveBits']);
  return new Uint8Array(await crypto.subtle.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt: utf8.encode(salt), info: utf8.encode(info) }, key, 256));
}

const code = bytes => Array.from(bytes.slice(0, 12), b => ABC[b & 31]).join('');

/** The room where the devices with this profile's key meet. */
export const devicesRoom = async profile => DEVICES + code(await hkdf('backseat devices v1', utf8.encode(profile.key), 'room'));

const iv = n => {
  const bytes = new Uint8Array(12);
  new DataView(bytes.buffer).setUint32(8, n);
  return bytes;
};

/** What a QR code says when it is Backseat's: {key, server}, else null. */
export function readCode(text) {
  if (!text.startsWith(MARK)) return null;
  const [, key, server] = text.slice(MARK.length).match(/^([\w-]{43}):(wss?:\/\/.+)$/) ?? [];
  return key ? { key: toBytes(key), server } : null;
}

/** This side of the talk: the words it says and the pieces it takes, with no link in it. */
export class Taking {
  #asks; #profile; #parts = []; #size = null; #next = 0; #got = 0;

  static async of({ key }) {
    const taking = new Taking();
    const use = async (what, how) => crypto.subtle.importKey('raw', await hkdf('backseat handover v1', key, what), 'AES-GCM', false, [how]);
    taking.#asks = await use('asks', 'encrypt');
    taking.#profile = await use('profile', 'decrypt');
    return taking;
  }

  static async room({ key }) { return HANDOVER + code(await hkdf('backseat handover v1', key, 'room')); }

  async #word(n, says) {
    const sealed = await crypto.subtle.encrypt({ name: 'AES-GCM', iv: iv(n) }, this.#asks, utf8.encode(JSON.stringify(says)));
    return JSON.stringify({ n, b: toText(sealed) });
  }

  /** Asks for the profile, from the start. `device`: what the PC calls this one. */
  ask(device) {
    [this.#parts, this.#size, this.#next, this.#got] = [[], null, 0, 0];
    return this.#word(0, { device });
  }

  done() { return this.#word(1, { done: true }); }

  /** 0 to 1. */
  get part() { return this.#size ? this.#got / this.#size : 0; }

  /** Takes a piece; the profile file's text once it was the last. Throws when it does not hold. */
  async take(piece) {
    const n = new DataView(piece).getUint32(0);
    // One of a sending before this one.
    if (n !== this.#next) return null;
    this.#next++;
    const plain = new Uint8Array(await crypto.subtle.decrypt({ name: 'AES-GCM', iv: iv(n) }, this.#profile, piece.slice(4)));
    if (n === 0) this.#size = JSON.parse(new TextDecoder().decode(plain)).size;
    else {
      this.#parts.push(plain);
      this.#got += plain.length;
    }
    return this.#size !== null && this.#got >= this.#size ? new Blob(this.#parts).text() : null;
  }
}

/**
 * Takes the profile of the PC whose code said `invite` (`readCode`); the profile file's text
 * (`readProfile`). `progress(part)`: null while the PC is asked, then 0 to 1. Throws 'no-server',
 * 'refused' (or the code is no longer good), 'no-link' (the two found no way to each other) or 'broken'.
 */
export async function signIn(invite, device, { progress = () => {}, iceServers = [] } = {}) {
  const taking = await Taking.of(invite);
  const room = new Room(invite.server, { room: await Taking.room(invite), name: NAME });
  const links = new Links(room, { iceServers, both: true });
  let steps = Promise.resolve(), timer, all = null;
  try {
    return await new Promise((resolve, reject) => {
      const within = (ms, why) => {
        clearTimeout(timer);
        timer = setTimeout(() => reject(new Error(why)), ms);
      };
      const step = act => { steps = steps.then(act).catch(() => reject(new Error('broken'))); };
      within(THERE_MS, 'no-server');
      // Nobody waits there (a server for its owner's rooms), or too many came.
      room.addEventListener('error', () => reject(new Error('refused')));
      room.addEventListener('welcome', ({ detail: { peers } }) => peers.length ? within(LINK_MS, 'no-link') : within(THERE_MS, 'refused'), { once: true });
      // The PC leaves when we said it is all here, when its person said no, or when the code's
      // time is over.
      room.addEventListener('left', () => all === null ? reject(new Error('refused')) : resolve(all));
      links.addEventListener('open', ({ detail: { peer } }) => step(async () => {
        within(ANSWER_MS, 'refused');
        links.sendText(peer, await taking.ask(device));
        progress(null);
      }));
      links.addEventListener('data', ({ detail: { peer, data } }) => step(async () => {
        all = await taking.take(data);
        within(PIECE_MS, 'broken');
        progress(taking.part);
        if (all === null) return;
        links.sendText(peer, await taking.done());
        // Until the PC heard it, or did not in this long.
        setTimeout(resolve, 3000, all);
      }));
    });
  } finally {
    clearTimeout(timer);
    links.stop();
    room.leave();
  }
}

/**
 * This phone is now whose profile file it is: `profile` {key, pq, public}, `saved`, the PC's
 * rooms, and `history`. One it has of the same person stays: it may have what the PC's lacks,
 * and the devices tell each other the rest; but not one that did not open (`Backseat.start`). A file saved by hand has no rooms: those here stay.
 * `server`: the code's, for rooms on the PC's built-in one, saved with none.
 */
export async function keepProfile(file, engine, server = '') {
  const { db, ...profile } = readProfile(file, engine);
  const [before, history, damaged] = await Promise.all(['profile', 'history', 'damaged'].map(kept.get));
  const { rooms } = JSON.parse(file);
  const saved = rooms ? { saved: rooms.map(r => ({ ...r, server: r.server || server })) } : {};
  await kept.set({ profile, onlyHere: false, ...saved, ...notKept({ before, history, damaged }, profile, db) });
}

/** What of an earlier profile here does not stay with `profile`. Where someone chose to be hidden is theirs alone. */
export function notKept({ before, history, damaged }, profile, db) {
  const same = before?.public === profile.public;
  return { ...same ? {} : { hiddenRooms: [] }, ...same && history && !damaged ? {} : { history: db, unread: {}, ids: {}, damaged: false } };
}
