// Notifications while the app is closed (crates/chat/src/push.rs). This phone's side: the
// subscription at its browser's push service, whose address goes to the members only. And the
// sender's: a member's page encrypts a notification for the phone and gives it to the server,
// as push services take nothing from a page.

import * as kept from './kept.js';

/** What a phone is told of. */
export const ALL = ['room', 'private', 'stream', 'voice'];
/** And of these, until the person says otherwise. */
export const USUAL = ['room', 'private'];

/** A subscription of when all were on from the start, and nobody has chosen that: with the usual ones. */
export const usual = mine => !mine.chosen && ALL.every(what => mine.on.includes(what)) ? { ...mine, on: USUAL } : mine;

const utf8 = new TextEncoder();
const CONTACT = 'https://github.com/ArtemNA/backseat';
const GOOD_S = 3600;
const RECORD = 4096;

export const toText = bytes => btoa(String.fromCharCode(...new Uint8Array(bytes))).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
export const toBytes = text => Uint8Array.from(atob(text.replace(/-/g, '+').replace(/_/g, '/')), c => c.charCodeAt(0));
const join = (...parts) => new Uint8Array(parts.flatMap(p => [...new Uint8Array(p)]));

// ---- This phone

/**
 * Subscribes this phone; what `RoomChat` takes as `push`. To be called in a tap: the phone asks
 * whether to allow notifications. Throws 'none' (the browser has none: on an iPhone only the
 * installed app does) or 'refused'.
 */
export async function subscribe(worker, { on = USUAL, chosen = false } = {}) {
  if (!globalThis.Notification || !worker.pushManager) throw new Error('none');
  if (await Notification.requestPermission() !== 'granted') throw new Error('refused');
  await (await worker.pushManager.getSubscription())?.unsubscribe();
  const pair = await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign']);
  const [own, shown] = [await crypto.subtle.exportKey('jwk', pair.privateKey), await crypto.subtle.exportKey('raw', pair.publicKey)];
  const { endpoint, keys } = (await worker.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: shown })).toJSON();
  const old = await kept.get('push');
  const mine = {
    // The same ones again: the members put the new address in the old one's place.
    device: old?.device ?? toText(crypto.getRandomValues(new Uint8Array(12))),
    master: old?.master ?? toText(crypto.getRandomValues(new Uint8Array(32))),
    endpoint, p256dh: keys.p256dh.replace(/=+$/, ''), auth: keys.auth.replace(/=+$/, ''),
    vapid: toText(join(toBytes(own.d), shown)),
    on, chosen,
  };
  await kept.set({ push: mine });
  return mine;
}

/** The subscription there is, or null; a new one when the browser dropped it and still allows one. */
export async function subscription(worker) {
  const was = await kept.get('push');
  if (!was || !worker.pushManager) return null;
  const mine = usual(was);
  if (mine !== was) await kept.set({ push: mine });
  if ((await worker.pushManager.getSubscription())?.endpoint === mine.endpoint) return mine;
  return globalThis.Notification?.permission === 'granted' ? subscribe(worker, mine).catch(() => null) : null;
}

/**
 * Whether the installed app asks by itself, when it opens, to turn notifications on. `was`: the
 * subscription kept from before (null: turned off by the person, undefined: never on); `asked`: the
 * person has answered. Once only; but one the phone has forgotten (its permission too) was wanted.
 */
export const toAsk = ({ able, permission, was, asked }) => able && permission !== 'denied'
  && (was ? permission === 'default' : was === undefined && !asked);

export async function unsubscribe(worker) {
  await (await worker.pushManager?.getSubscription())?.unsubscribe();
  await kept.set({ push: null });
}

// ---- To another's phone

async function hkdf(salt, secret, info, length) {
  const key = await crypto.subtle.importKey('raw', secret, 'HKDF', false, ['deriveBits']);
  return crypto.subtle.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt, info }, key, length * 8);
}

/** `plain` for the browser with these keys (RFC 8291). `own` and `salt`: made here but in a test. */
export async function encrypt({ p256dh, auth }, plain, own, salt = crypto.getRandomValues(new Uint8Array(16))) {
  own ??= await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, false, ['deriveBits']);
  const theirs = toBytes(p256dh);
  const point = await crypto.subtle.exportKey('raw', own.publicKey);
  const shared = await crypto.subtle.deriveBits({ name: 'ECDH', public: await crypto.subtle.importKey('raw', theirs, { name: 'ECDH', namedCurve: 'P-256' }, false, []) }, own.privateKey, 256);
  const ikm = await hkdf(toBytes(auth), shared, join(utf8.encode('WebPush: info\0'), theirs, point), 32);
  const key = await crypto.subtle.importKey('raw', await hkdf(salt, ikm, utf8.encode('Content-Encoding: aes128gcm\0'), 16), 'AES-GCM', false, ['encrypt']);
  const iv = await hkdf(salt, ikm, utf8.encode('Content-Encoding: nonce\0'), 12);
  const size = new Uint8Array(4);
  new DataView(size.buffer).setUint32(0, RECORD);
  // One record, the last: a 2 after it.
  return join(salt, size, [65], point, await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, key, join(plain, [2])));
}

/** The Authorization header (RFC 8292) for an address `to`, at `now` (ms). */
export async function authorization(to, now = Date.now()) {
  const pair = toBytes(to.vapid);
  const [d, point] = [pair.slice(0, 32), pair.slice(32)];
  const jwk = { kty: 'EC', crv: 'P-256', d: toText(d), x: toText(point.slice(1, 33)), y: toText(point.slice(33)) };
  const key = await crypto.subtle.importKey('jwk', jwk, { name: 'ECDSA', namedCurve: 'P-256' }, false, ['sign']);
  const part = value => toText(utf8.encode(JSON.stringify(value)));
  const signed = `${part({ typ: 'JWT', alg: 'ES256' })}.${part({ aud: new URL(to.endpoint).origin, exp: Math.floor(now / 1000) + GOOD_S, sub: CONTACT })}`;
  return `vapid t=${signed}.${toText(await crypto.subtle.sign({ name: 'ECDSA', hash: 'SHA-256' }, key, utf8.encode(signed)))}, k=${toText(point)}`;
}

/**
 * What `RoomChat` takes as `sender`: gives a notification to the signaling server at `url`
 * (ws:// or wss://) as the member who is in `room`; {status, retryAfter} of the push service.
 */
export function sender(url, room) {
  const to = new URL('push', url.replace(/^ws/, 'http'));
  return async job => {
    if (!room.place) return { status: 0 };
    const body = await encrypt(job.to, toBytes(job.body));
    const ask = { ...room.place, endpoint: job.to.endpoint, authorization: await authorization(job.to), ttl: job.ttl, body: Array.from(body, b => b.toString(16).padStart(2, '0')).join('') };
    // As plain text: another type would make the browser ask the server first.
    const answer = await fetch(to, { method: 'POST', body: JSON.stringify(ask), credentials: 'omit', referrerPolicy: 'no-referrer', signal: AbortSignal.timeout(30_000) });
    // The server's own refusal ("too many", "busy", not in the room yet): later.
    if (!answer.ok) return { status: answer.status === 400 ? 400 : 503 };
    const { status, retry_after: retryAfter } = await answer.json();
    return { status, retryAfter: retryAfter ?? undefined };
  };
}
