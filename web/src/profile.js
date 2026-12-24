// The user's profile: the two keys that are who they are to the others, and the chat's history.
// The file is the app's own (crates/backseat-core/src/profile.rs), so it moves both ways. It
// holds the secret keys in the clear: whoever has it can write as this person.

const FORMAT = 'backseat-profile';

const toHex = bytes => Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('');

function fromBase64(text) {
  return Uint8Array.from(atob(text), c => c.charCodeAt(0));
}

function toBase64(bytes) {
  let text = '';
  for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(text);
}

/** A new person's: {key, pq} (hex). `engine`: the chat's (`pkg/chat_web.js`), here and below. */
export const newProfile = engine => ({
  key: toHex(crypto.getRandomValues(new Uint8Array(32))),
  pq: toHex(engine.newPqKey()),
});

/**
 * What a profile file holds: {key, pq, public, db} (`db`: the history's bytes, or null). Throws
 * 'not-a-profile', 'newer' (made by a later Backseat) or 'damaged'.
 */
export function readProfile(text, engine) {
  let file;
  try { file = JSON.parse(text); } catch { throw new Error('not-a-profile'); }
  if (file?.format !== FORMAT) throw new Error('not-a-profile');
  if (file.version !== 1) throw new Error('newer');
  try {
    // One from before 0.5 has no second key: a new one is made, as the app does.
    const pq = file.pq ?? toHex(engine.newPqKey());
    if (engine.publicKey(file.key, pq) !== file.public) throw new Error('another key');
    return { key: file.key, pq, public: file.public, db: file.db ? fromBase64(file.db) : null };
  } catch {
    throw new Error('damaged');
  }
}

/** The file for `profile`, with the history `db` when given. */
export function writeProfile({ key, pq }, engine, db = null) {
  return JSON.stringify({ format: FORMAT, version: 1, key, public: engine.publicKey(key, pq), db: db && toBase64(db), pq });
}
