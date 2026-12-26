// A room's code and its invite, as the app reads and makes them (crates/app-gpui/src/join.rs), and
// an invite the page was opened with.

import * as kept from './kept.js';

const ABC = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
const LENGTH = 12;
/** A temporary room's, or one the server's owner made. */
const SIGNED = 20;
/** Where a signed code's end is, in 5-bit symbols and bits; all ones: it has none. */
const END_AT = 4, END_SYMBOLS = 7;

/** A room's secret (crates/chat/src/secret.rs): 130 bits. */
const SECRET = 26;

const random = length => Array.from(crypto.getRandomValues(new Uint8Array(length)), b => ABC[b & 31]).join('');
export const newCode = () => random(LENGTH);
export const newSecret = () => random(SECRET);

/** The letters that look like digits are digits. */
const plain = text => text.toUpperCase().replace(/[\s-]/g, '').replace(/O/g, '0').replace(/[IL]/g, '1').replace(/U/g, 'V');

export const isCode = room => (room.length === LENGTH || room.length === SIGNED) && [...room].every(c => ABC.includes(c));

const isTemporary = room => room.length === SIGNED && [...room.slice(END_AT, END_AT + END_SYMBOLS)].some(c => c !== 'Z');

/** The secret a link carries, after its `#` or, in the app's own link, as `&k=`; null: none. */
const secretOf = link => {
  const said = [...link.matchAll(/[#&?]k=([0-9A-Za-z]+)/g)].at(-1)?.[1].toUpperCase().replace(/O/g, '0').replace(/[IL]/g, '1') ?? '';
  return said.length === SECRET && [...said].every(c => ABC.includes(c)) ? said : null;
};

/** An invite's link or a bare code: {room, server, title, secret}, the last three null when it does not say; null when it is none. */
export function readInvite(text) {
  const [, link] = text.match(/(?:\/[jt]\/|join\/)([A-Za-z0-9-]+)/) ?? [];
  const room = plain(link ?? text);
  if (!isCode(room)) return null;
  if (!link || !URL.canParse(text.trim())) return { room, server: null, title: null, secret: link ? secretOf(text) : null };
  const url = new URL(text.trim());
  const [said, title] = [url.searchParams.get('server'), url.searchParams.get('title')?.trim() || null];
  const own = /^https?:$/.test(url.protocol) ? `${url.protocol.replace('http', 'ws')}//${url.host}/ws` : null;
  const server = said === null ? own : /^wss?:\/\//.test(said) && URL.canParse(said) ? said : null;
  return { room, server, title, secret: secretOf(text) };
}

/** The link that lets someone else in; its page is the room's server's, which never gets what is after the `#`. */
export function inviteLink({ server, room, title, secret = null }) {
  const { protocol, host } = new URL(server);
  const code = room.match(/.{1,4}/g).join('-');
  const page = `${protocol.replace('ws', 'http')}//${host}`;
  // The `&` ends the title for an older app, which reads on past the `#`.
  const said = isTemporary(room) && title ? `?title=${encodeURIComponent(title)}${secret ? '&' : ''}` : '';
  return `${page}/${isTemporary(room) ? 't' : 'j'}/${code}${said}${secret ? `#k=${secret}` : ''}`;
}

/** What an invite's page opens us with (its `WEB_APP`, crates/server): the invite's link, after the `#`. */
const JOIN = '#join=';
/** An invite that waited longer (for a profile, or for the app to be installed) is forgotten. */
const WAITS_MS = 60 * 60_000;
/** So soon after the page has begun the browser only repeats what it was opened with, also after a reload. */
const REPEATS_MS = 3000;

/** The invite in the page's address, else null. */
export function invited(address) {
  const { hash } = new URL(address);
  try {
    const text = decodeURIComponent(hash.slice(JOIN.length));
    return hash.startsWith(JOIN) && readInvite(text)?.server ? text : null;
  } catch { return null; }
}

/** Keeps the invite `text` until the rooms are open. */
export const keepInvite = (text, now = Date.now(), store = kept) => store.set({ invite: { text, at: now } });

/** The invite that waits, once. */
export async function takeInvite(now = Date.now(), store = kept) {
  const waits = await store.get('invite');
  if (waits) await store.set({ invite: null });
  return waits && now - waits.at < WAITS_MS ? waits.text : null;
}

/**
 * Keeps the invites this page is opened with: now, by its address, and later, when it is open already
 * (the browser gives a link to the installed app that runs). `came()` is called after a later one.
 */
export async function takeInvites(came, win = globalThis, store = kept) {
  const { location, history, launchQueue, performance } = win;
  const keep = async address => {
    const text = invited(address);
    // Not in the address any more: a reload, or a copy of it, is no invite.
    if (location.hash.startsWith(JOIN)) history.replaceState(history.state, '', location.pathname + location.search);
    if (text) await keepInvite(text, Date.now(), store).catch(error => console.warn('invite:', error));
    return text !== null;
  };
  win.addEventListener('hashchange', async () => { if (await keep(location.href)) came(); });
  let first = true;
  launchQueue?.setConsumer(async ({ targetURL }) => {
    const repeats = first && performance.now() < REPEATS_MS;
    first = false;
    if (targetURL && !repeats && await keep(targetURL)) came();
  });
  await keep(location.href);
}
