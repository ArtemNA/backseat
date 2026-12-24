// A notification that came to this phone: whose it is, what it says, what is shown of it.
// Used by the worker (sw.js), where neither the page nor the chat's engine is.

import { toBytes } from './push.js';

const utf8 = new TextEncoder();
const ID = 8, NONCE = 12;
const LINES = 5;

async function hmac(key, data) {
  const k = await crypto.subtle.importKey('raw', key, { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  return new Uint8Array(await crypto.subtle.sign('HMAC', k, data));
}

/**
 * Reads `body` with the secret of whichever of the members' keys `from` made it: {from, room,
 * items}, or null when it is nobody's. `master`: the subscription's (`push.js`).
 */
export async function read(body, master, from) {
  const bytes = new Uint8Array(body);
  for (const key of from) {
    const secret = await hmac(toBytes(master), utf8.encode(key));
    const id = (await hmac(secret, utf8.encode('id'))).slice(0, ID);
    if (id.some((b, i) => b !== bytes[i])) continue;
    try {
      const aes = await crypto.subtle.importKey('raw', secret, 'AES-GCM', false, ['decrypt']);
      const plain = await crypto.subtle.decrypt({ name: 'AES-GCM', iv: bytes.slice(ID, ID + NONCE) }, aes, bytes.slice(ID + NONCE));
      const { room, items } = JSON.parse(new TextDecoder().decode(plain));
      return Array.isArray(items) ? { from: key, room: String(room), items } : null;
    } catch {
      return null;
    }
  }
  return null;
}

/** The whole messages of what was read, for the engine (`RoomChat`) to check and keep. */
export const messages = ({ from, items }) => items.filter(i => i.m).map(i => ({ from, message: i.m }));

/**
 * What to show: a list of {tag, title, lines}, one for each chat. `name`: how the sender is
 * known here (what the notification calls them is only their word); `room`: the room's name;
 * `text`: the language's words; `open`: false when a message's own are not to be on the locked
 * screen.
 */
export function shown({ room, items }, { name, roomName, text, open = true }) {
  const out = new Map();
  for (const item of items) {
    const m = item.m ?? item;
    const event = item.event;
    const ours = event || m.conv === room;
    const tag = event ? `${room} ${event}` : String(m.conv);
    const line = event ? (event === 'stream' ? text.streams : text.inVoice)(name)
      : !open ? text.message : String(m.text || '').trim() || text.file;
    const one = out.get(tag) ?? { tag, title: ours ? roomName || text.room : name, lines: [] };
    one.lines.push(ours && !event ? `${name}: ${line}` : line);
    out.set(tag, one);
  }
  return [...out.values()].map(one => ({ ...one, lines: one.lines.slice(-LINES) }));
}

/** `lines` after those of the notification with the same tag that is still there. */
export const after = (old, lines) => [...old ?? [], ...lines].slice(-LINES);
