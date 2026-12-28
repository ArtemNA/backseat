// The files of the chats: fetched from another device of ours or their owner's, given to who asks for ours. The
// frames, the pieces and who may have what are the engine's (crates/chat/src/files_page.rs);
// the bytes are here, piece by piece, and on the disk (filestore.js), never whole in memory.

const CHUNK = 32 * 1024;
const READ = 1024 * 1024;
/** Written to the disk in parts of this size. */
const PART = 4 * 1024 * 1024;
/** More than this waiting for the disk: the owner is asked to stop until it is written. */
const WAITING_MAX = 32 * 1024 * 1024;
/** The app's: our uploads at once to one member and to all, and what the next one is told. */
const UPS_PER_PEER = 16, UPS = 64, BUSY = 'too many at once';
const BUSY_WAIT_MS = 3000;
/** Too big for the relay the pair is on (`links.js`): asked for again on a direct link, or this much later (the two may see it at different moments). The app's. */
const RELAY = 'too big for the relay', RELAY_WAIT_MS = 60_000;
/** What a device says that does not have the file. */
const NOT_THERE = ['not here', 'gone or changed'];
/** In voice or watching, files past `SMALL` go at most at this many bytes a second (the app's). */
const BUSY_RATE = 2 * 1024 * 1024, SMALL = 8 * 1024 * 1024;
const TELL_MS = 250;

/** Room left when the browser is asked for it: it counts more than the bytes. */
const SPARE = 20 * 1024 * 1024;

/** Which file: its id and its owner's key. The id alone does not say it: another member may choose the same one. */
export const keyOf = ({ file_id, owner }) => `${file_id}:${owner}`;

const sleep = ms => new Promise(done => setTimeout(done, ms));

/** Feeds a blob to a hash; `told(bytes)` as it goes. */
async function hashed(sha, blob, told = () => {}) {
  for (let at = 0; at < blob.size; at += READ) {
    const bytes = new Uint8Array(await blob.slice(at, at + READ).arrayBuffer());
    sha.update(bytes);
    told(bytes.length);
  }
}

/**
 * Events: `change` (a file's `state` is another), `not-kept` {detail: error} (ours is given only
 * while the page is open).
 *
 * A carrier is a room's chat (`RoomChat`): its engine and links.
 */
export class Files extends EventTarget {
  #store; #sha; #carriers; #old = new Map(); #kept = new Map(); #held = new Map(); #downs = new Map(); #ups = new Map(); #failed = new Map(); #busy = false; #told = 0; #telling;

  /**
   * `store`: filestore.js; `sha()`: a new hash {update, hex}; `carriers()`: the ones
   * by which one who has a file may be reached.
   */
  constructor({ store, sha, carriers }) {
    super();
    [this.#store, this.#sha, this.#carriers] = [store, sha, carriers];
  }

  /** Where the store has a file: under its key, or as it was put before 0.6.0-beta.7. */
  #at(id) { return this.#old.get(id) ?? id; }

  /** Reads what is kept; what the person asked for goes on. */
  async start() {
    for (const info of await this.#store.all()) {
      const id = keyOf(info), at = info.at ?? info.file_id;
      if (at !== id) this.#old.set(id, at);
      this.#kept.set(id, info);
    }
    this.#tell();
    for (const info of this.#kept.values()) if (!info.done && info.wanted) this.get(info, info.conv);
  }

  /** A carrier's files are heard from now on, until `signal`. */
  attach(carrier, signal) {
    const on = (type, act) => carrier.addEventListener(type, e => act(e.detail), { signal });
    on('piece', piece => this.#piece(carrier, piece));
    on('file-asked', asked => this.#give(carrier, asked));
    on('file-rate', ({ peer, xfer, rate }) => { const up = this.#up(carrier, peer, xfer); if (up) up.rate = rate; });
    on('file-stop', ({ peer, xfer }) => { const up = this.#up(carrier, peer, xfer); if (up) up.over = true; });
    on('file-refused', refused => this.#refused(carrier, refused));
    on('limits', ({ peer }) => this.#limits(carrier, peer));
    on('peer', () => { for (const down of this.#downs.values()) if (down.ready && !down.from && !down.full && !down.retry) this.#ask(down); });
    on('gone', ({ peer }) => {
      for (const up of this.#ups.values()) if (up.carrier === carrier && up.peer === peer) up.over = true;
      for (const down of this.#downs.values()) if (down.from?.carrier === carrier && down.from.peer === peer) this.#ask(down);
    });
  }

  /**
   * How a file (a message's reference; so below) stands here: {is: 'remote' | 'waiting' | 'getting' | 'done' | 'failed'}, with
   * `received` while it comes, `direct` when it waits for a direct connection with its owner (too big for the relay), `why` ('space', 'damaged', 'not-there' or the owner's words) when
   * failed, `thumb` (a small picture's blob; null: it is none, undefined: not looked at yet) when done, `sent` while someone takes ours.
   */
  state(file) {
    const id = keyOf(file), kept = this.#kept.get(id), down = this.#downs.get(id);
    if (down) return { is: down.from ? 'getting' : 'waiting', received: down.received, direct: !down.from && down.direct };
    if (kept?.done) {
      const sent = [...this.#ups.values()].filter(up => up.id === id).map(up => up.sent);
      return { is: 'done', thumb: kept.thumb, ...sent.length ? { sent: Math.min(...sent) } : {} };
    }
    return this.#failed.has(id) ? { is: 'failed', why: this.#failed.get(id) } : { is: 'remote' };
  }

  /** Whether anything is on its way now. */
  get moving() { return this.#ups.size > 0 || [...this.#downs.values()].some(d => d.from); }

  /** In voice or watching: big files leave room for that. */
  set busy(busy) {
    if (busy === this.#busy) return;
    this.#busy = busy;
    for (const { file, from } of this.#downs.values()) if (from) from.carrier.fileRate(from.peer, from.xfer, this.#rate(file.size));
  }

  #rate(size) { return this.#busy && size > SMALL ? BUSY_RATE : 0; }

  // ---- To us

  /** Fetches a file (a message's reference) of chat `conv`, from where it stopped. `wanted`: the person asked, it did not come by itself. */
  async get(file, conv, wanted = true) {
    const id = keyOf(file);
    if (this.#downs.has(id) || (this.#kept.get(id)?.done)) return;
    const down = { file, conv, received: 0, chunks: [], chunked: 0, n: 0, waiting: 0, written: Promise.resolve(), sha: this.#sha(), from: null, without: new Map(), full: false, ready: false, retry: null, direct: false };
    this.#downs.set(id, down);
    this.#failed.delete(id);
    this.#tell();
    try {
      for (const part of await this.#store.parts(this.#at(id))) {
        await hashed(down.sha, part);
        down.received += part.size;
        down.n += 1;
      }
      // Cancelled meanwhile, here and below.
      if (this.#downs.get(id) !== down) return;
      if (await this.#store.free() < file.size - down.received + SPARE) return this.#fail(down, 'space');
      const { file_id, sha256, name, size, mime, owner } = file;
      const info = { file_id, sha256, name, size, mime, owner, at: this.#at(id), conv, wanted, done: false, mine: false };
      if (this.#downs.get(id) !== down) return;
      await this.#store.put(info);
      // (Asked for once more meanwhile: that one has put its own.)
      if (this.#downs.get(id) !== down) {
        if (!this.#downs.has(id)) await this.#store.remove(this.#at(id));
        return;
      }
      this.#kept.set(id, info);
    } catch (error) {
      return this.#fail(down, 'space', error);
    }
    if (this.#downs.get(id) !== down) return;
    down.ready = true;
    if (down.received >= file.size) this.#finish(down);
    else this.#ask(down);
  }

  /** Stops fetching a file, and forgets what came. */
  async cancel(file) {
    const id = keyOf(file);
    const down = this.#downs.get(id);
    if (!down) return;
    this.#leave(down);
    this.#downs.delete(id);
    this.#kept.delete(id);
    await down.written.catch(() => {});
    if (!this.#downs.has(id)) await this.#store.remove(this.#at(id));
    this.#tell();
  }

  #leave(down) {
    clearTimeout(down.retry);
    down.retry = null;
    if (down.from) down.from.carrier.stopFile(down.from.peer, down.from.xfer);
    down.from = null;
  }

  #ask(down) {
    const { file, received, without } = down;
    clearTimeout(down.retry);
    [down.from, down.retry, down.direct] = [null, null, false];
    for (const carrier of this.#carriers()) {
      let asked;
      try { asked = carrier.askFile(file, received, this.#rate(file.size), without.get(carrier) ?? []); } catch (error) { return this.#fail(down, error.message, error); }
      if (!asked) continue;
      down.direct = Boolean(asked.direct);
      if (down.direct) continue;
      down.from = { carrier, ...asked };
      break;
    }
    this.#tell();
  }

  #refused(carrier, { peer, xfer, why }) {
    const down = this.#coming(carrier, peer, xfer);
    if (!down) return;
    if (why === BUSY || why === RELAY) {
      down.from = null;
      down.direct = why === RELAY;
      down.retry = setTimeout(() => this.#ask(down), why === BUSY ? BUSY_WAIT_MS : RELAY_WAIT_MS);
      return this.#tell();
    }
    if (!NOT_THERE.includes(why)) return this.#fail(down, why);
    // Another device may have it.
    const { owner } = down.from;
    down.without.set(carrier, [...down.without.get(carrier) ?? [], peer]);
    this.#ask(down);
    // One of ours without it says nothing of its owner, who may still come.
    if (!down.from && !down.direct && owner) this.#fail(down, 'not-there');
  }

  /** What may go to and from `peer` changed: one now too big stops and waits, one that waited is asked for. */
  #limits(carrier, peer) {
    for (const down of [...this.#downs.values()]) {
      const { from } = down;
      const stopped = from?.carrier === carrier && from.peer === peer && down.file.size > carrier.maxFile(peer);
      if (stopped) this.#leave(down);
      if (stopped || (!from && down.direct)) this.#ask(down);
    }
  }

  #coming(carrier, peer, xfer) {
    return [...this.#downs.values()].find(({ from }) => from?.carrier === carrier && from.peer === peer && from.xfer === xfer);
  }

  #piece(carrier, { peer, xfer, offset, body }) {
    const down = this.#coming(carrier, peer, xfer);
    // Only the next bytes, in order.
    if (!down || offset !== down.received || offset + body.length > down.file.size) return;
    down.sha.update(body);
    down.chunks.push(body);
    down.chunked += body.length;
    down.received += body.length;
    const whole = down.received === down.file.size;
    if (whole || down.chunked >= PART) this.#write(down);
    if (whole) this.#finish(down);
    else if (down.waiting > WAITING_MAX) {
      this.#leave(down);
      down.full = true;
      down.written.then(() => {
        down.full = false;
        if (this.#downs.get(keyOf(down.file)) === down) this.#ask(down);
      }, () => {});
    }
    this.#tellLater();
  }

  #write(down) {
    const blob = new Blob(down.chunks), n = down.n++;
    down.chunks = [];
    down.chunked = 0;
    down.waiting += blob.size;
    down.written = down.written.then(async () => {
      if (this.#downs.get(keyOf(down.file)) !== down) return;
      await this.#store.addPart(this.#at(keyOf(down.file)), n, blob);
      down.waiting -= blob.size;
    });
    down.written.catch(error => { if (this.#downs.get(keyOf(down.file)) === down) this.#fail(down, 'space', error); });
  }

  async #finish(down) {
    const { file } = down, id = keyOf(file);
    down.from = null;
    try { await down.written; } catch { return; }
    if (this.#downs.get(id) !== down) return;
    if (down.sha.hex() !== file.sha256) {
      await this.#store.remove(this.#at(id)).catch(() => {});
      return this.#fail(down, 'damaged');
    }
    await this.#done({ ...this.#kept.get(id), done: true });
    this.#downs.delete(id);
    this.#tell();
  }

  async #done(info) {
    this.#kept.set(keyOf(info), info);
    // Kept a moment later is no loss: its parts are there.
    await this.#store.put(info).catch(() => {});
  }

  #fail(down, why, error) {
    if (error) console.warn('file:', error);
    this.#leave(down);
    if (this.#downs.get(keyOf(down.file)) === down) this.#downs.delete(keyOf(down.file));
    this.#kept.delete(keyOf(down.file));
    this.#failed.set(keyOf(down.file), why);
    this.#tell();
  }

  // ---- From us

  /**
   * Sends `files` (`File`s) with a message by `send(files)` ({name, size, sha256} each), which
   * gives the message or throws. `told(part)`: how much is read, 0 to 1.
   */
  async share(files, conv, send, told = () => {}) {
    const all = files.reduce((sum, f) => sum + f.size, 0);
    let read = 0;
    const refs = [];
    for (const file of files) {
      const sha = this.#sha();
      await hashed(sha, file, n => told((read += n) / all));
      refs.push({ name: file.name, size: file.size, sha256: sha.hex() });
    }
    const message = send(refs);
    // Asked for at once, before the disk has it.
    message.files.forEach((ref, i) => {
      const id = keyOf(ref);
      this.#held.set(id, files[i]);
      this.#kept.set(id, { ...ref, at: id, conv, done: true, mine: true });
    });
    this.#tell();
    for (const id of message.files.map(keyOf)) {
      try {
        await this.#store.addPart(id, 0, this.#held.get(id));
        await this.#store.put(this.#kept.get(id));
        this.#held.delete(id);
      } catch (error) {
        this.dispatchEvent(new CustomEvent('not-kept', { detail: error }));
      }
    }
    return message;
  }

  #up(carrier, peer, xfer) {
    const up = this.#ups.get(xfer);
    return up?.carrier === carrier && up.peer === peer ? up : undefined;
  }

  async #give(carrier, { peer, file, owner, xfer, offset, rate }) {
    const id = keyOf({ file_id: file, owner });
    const no = why => carrier.refuseFile(peer, xfer, why);
    const info = this.#kept.get(id);
    if (!info?.done) return no(NOT_THERE[0]);
    if (offset > info.size) return no('bad offset');
    if (info.size > carrier.maxFile(peer)) return no(RELAY);
    if (this.#ups.has(xfer)) return no('already sending that');
    if (this.#ups.size >= UPS || [...this.#ups.values()].filter(up => up.carrier === carrier && up.peer === peer).length >= UPS_PER_PEER) return no(BUSY);
    const up = { id, carrier, peer, rate, sent: offset, over: false };
    this.#ups.set(xfer, up);
    this.#tell();
    try {
      await this.#send(up, xfer, info.size);
    } catch (error) {
      // Its bytes cannot be read any more.
      console.warn('file:', error);
      if (!up.over) no(NOT_THERE[1]);
    } finally {
      this.#ups.delete(xfer);
      this.#tell();
    }
  }

  async #send(up, xfer, size) {
    const blob = await this.#whole(up.id);
    if (blob.size !== size) throw new Error('not all of it is here');
    let bytes = null, start = 0, left = 0, filled = performance.now();
    while (up.sent < size && !up.over) {
      if (!bytes || up.sent >= start + bytes.length) {
        start = up.sent;
        bytes = new Uint8Array(await blob.slice(start, start + READ).arrayBuffer());
      }
      if (!await up.carrier.fileRoom(up.peer)) return;
      const ours = this.#rate(size) / this.#ups.size;
      const rate = Math.min(...[ours, up.rate].filter(Boolean));
      if (rate !== Infinity) {
        // A bucket that fills at the rate, at most 100 ms of it at once.
        const now = performance.now();
        left = Math.min(left + rate * (now - filled) / 1000, rate / 10 + CHUNK);
        filled = now;
        if (left < CHUNK) {
          await sleep(Math.ceil((CHUNK - left) / rate * 1000));
          continue;
        }
        left -= CHUNK;
      }
      if (up.over) return;
      const piece = bytes.subarray(up.sent - start, up.sent - start + CHUNK);
      if (!up.carrier.sendPiece(up.peer, xfer, up.sent, piece)) return;
      up.sent += piece.length;
      this.#tellLater();
    }
  }

  // ---- What is here

  /** A file's bytes as one blob: on the disk, not in memory. */
  whole(file) { return this.#whole(keyOf(file)); }

  async #whole(id) {
    const held = this.#held.get(id);
    return new Blob(held ? [held] : await this.#store.parts(this.#at(id)));
  }

  /** Keeps the small picture a file is shown by; null: it is none. */
  setThumb(file, thumb) {
    const info = this.#kept.get(keyOf(file));
    if (!info?.done) return;
    this.#done({ ...info, thumb });
    this.#tell();
  }

  /** Bytes of others' files kept here. */
  get fetched() { return [...this.#kept.values()].filter(f => f.done && !f.mine).reduce((sum, f) => sum + f.size, 0); }

  /** Forgets others' files: they can be fetched again while their owner has them. */
  async forget() {
    for (const [id, { done, mine }] of [...this.#kept]) {
      if (!done || mine) continue;
      this.#kept.delete(id);
      await this.#store.remove(this.#at(id));
    }
    this.#tell();
  }

  #tell() {
    clearTimeout(this.#telling);
    this.#telling = undefined;
    this.#told = Date.now();
    this.dispatchEvent(new Event('change'));
  }

  #tellLater() { this.#telling ??= setTimeout(() => this.#tell(), Math.max(0, this.#told + TELL_MS - Date.now())); }
}
