// What of a file can be shown here: pictures, looked at from inside before a browser is given
// them, and clips.

/** Pictures the app shows, too. */
const PICTURE = /\.(png|jpe?g|gif|webp|bmp)$/i;
const CLIP = { mp4: 'video/mp4', m4v: 'video/mp4', mov: 'video/quicktime', webm: 'video/webm', mp3: 'audio/mpeg', m4a: 'audio/mp4', ogg: 'audio/ogg', opus: 'audio/ogg', wav: 'audio/wav', flac: 'audio/flac' };
/** Pictures up to this size come by themselves (the app's). */
const AUTO_MAX = 5 * 1024 * 1024;
/** Enough of a file to find a picture's size in: a photo has its own small copy first. */
const HEAD = 1024 * 1024;
/** More dots than this (48-megapixel phones and a bit) a phone may not have the memory for. */
const DOTS_MAX = 50e6;
const THUMB = 640;

export const isPicture = name => PICTURE.test(name);
export const isAuto = ({ name, size }) => isPicture(name) && size <= AUTO_MAX;
/** Whether pictures from `author` in chat `conv` come by themselves: only from who or where the person allowed (`allowed`, by key or room), as in the app, and from our own other devices. */
export const mayCome = (allowed, author, conv, me) => author === me || Object.hasOwn(allowed, author) || conv.startsWith('room:') && Object.hasOwn(allowed, conv);
/** A clip's type by its name; null: no clip. */
export const clipType = name => CLIP[name.split('.').pop().toLowerCase()] ?? null;

/** A picture's {type, width, height} from its first bytes; null: not one of ours. */
export function look(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const says = (at, text) => [...text].every((c, i) => bytes[at + i] === c.charCodeAt(0));
  const u24 = at => view.getUint16(at, true) + bytes[at + 2] * 65536;
  try {
    if (says(1, 'PNG\r\n\x1a\n')) return { type: 'image/png', width: view.getUint32(16), height: view.getUint32(20) };
    if (says(0, 'GIF8')) return { type: 'image/gif', width: view.getUint16(6, true), height: view.getUint16(8, true) };
    if (says(0, 'BM')) return { type: 'image/bmp', width: Math.abs(view.getInt32(18, true)), height: Math.abs(view.getInt32(22, true)) };
    if (says(0, 'RIFF') && says(8, 'WEBP')) {
      const type = 'image/webp';
      if (says(12, 'VP8X')) return { type, width: u24(24) + 1, height: u24(27) + 1 };
      if (says(12, 'VP8 ')) return { type, width: view.getUint16(26, true) & 0x3fff, height: view.getUint16(28, true) & 0x3fff };
      if (!says(12, 'VP8L')) return null;
      const bits = view.getUint32(21, true);
      return { type, width: (bits & 0x3fff) + 1, height: (bits >>> 14 & 0x3fff) + 1 };
    }
    if (view.getUint16(0) !== 0xffd8) return null;
    for (let at = 2; bytes[at] === 0xff;) {
      const kind = bytes[at + 1];
      if (kind === 0xff) { at += 1; continue; }
      // A frame's header, whichever way it is packed (C4, C8 and CC are other things).
      if (kind >= 0xc0 && kind <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(kind)) return { type: 'image/jpeg', width: view.getUint16(at + 7), height: view.getUint16(at + 5) };
      at += 2 + view.getUint16(at + 2);
    }
  } catch (error) {
    // Cut short.
    if (!(error instanceof RangeError)) throw error;
  }
  return null;
}

/** The type of a blob that is a picture fit to be shown; null: it is not. */
export async function pictureType(blob) {
  const seen = look(new Uint8Array(await blob.slice(0, HEAD).arrayBuffer()));
  return seen && seen.width > 0 && seen.height > 0 && seen.width * seen.height <= DOTS_MAX ? seen.type : null;
}

let last = Promise.resolve();
/** A small copy of a picture for the chat (one is made at a time: each takes the memory of the whole); null: it does not show. */
export const small = blob => last = last.then(async () => {
  const type = await pictureType(blob);
  if (!type) return null;
  const url = URL.createObjectURL(new Blob([blob], { type }));
  try {
    const img = new Image();
    img.src = url;
    await img.decode();
    const scale = Math.min(1, THUMB / Math.max(img.naturalWidth, img.naturalHeight));
    const canvas = Object.assign(document.createElement('canvas'), { width: Math.max(1, Math.round(img.naturalWidth * scale)), height: Math.max(1, Math.round(img.naturalHeight * scale)) });
    canvas.getContext('2d').drawImage(img, 0, 0, canvas.width, canvas.height);
    // A photo has nothing to see through.
    return await new Promise(done => canvas.toBlob(done, type === 'image/jpeg' ? type : 'image/png', 0.8));
  } finally { URL.revokeObjectURL(url); }
}).catch(() => null);
