// A room's code and its invite, as the app reads and makes them (crates/app-gpui/src/join.rs).

const ABC = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
const LENGTH = 12;
/** A temporary room's, or one the server's owner made. */
const SIGNED = 20;
/** Where a signed code's end is, in 5-bit symbols and bits; all ones: it has none. */
const END_AT = 4, END_SYMBOLS = 7;

export const newCode = () => Array.from(crypto.getRandomValues(new Uint8Array(LENGTH)), b => ABC[b & 31]).join('');

/** The letters that look like digits are digits. */
const plain = text => text.toUpperCase().replace(/[\s-]/g, '').replace(/O/g, '0').replace(/[IL]/g, '1').replace(/U/g, 'V');

const isCode = room => (room.length === LENGTH || room.length === SIGNED) && [...room].every(c => ABC.includes(c));

const isTemporary = room => room.length === SIGNED && [...room.slice(END_AT, END_AT + END_SYMBOLS)].some(c => c !== 'Z');

/** An invite's link or a bare code: {room, server, title}, the last two null when it does not say; null when it is none. */
export function readInvite(text) {
  const [, link] = text.match(/(?:\/[jt]\/|join\/)([A-Za-z0-9-]+)/) ?? [];
  const room = plain(link ?? text);
  if (!isCode(room)) return null;
  if (!link || !URL.canParse(text.trim())) return { room, server: null, title: null };
  const url = new URL(text.trim());
  const [said, title] = [url.searchParams.get('server'), url.searchParams.get('title')?.trim() || null];
  const own = /^https?:$/.test(url.protocol) ? `${url.protocol.replace('http', 'ws')}//${url.host}/ws` : null;
  const server = said === null ? own : /^wss?:\/\//.test(said) ? said : null;
  return { room, server, title };
}

/** The link that lets someone else in; its page is the room's server's. */
export function inviteLink({ server, room, title }) {
  const { protocol, host } = new URL(server);
  const code = room.match(/.{1,4}/g).join('-');
  const page = `${protocol.replace('ws', 'http')}//${host}`;
  return isTemporary(room) ? `${page}/t/${code}${title ? `?title=${encodeURIComponent(title)}` : ''}` : `${page}/j/${code}`;
}
