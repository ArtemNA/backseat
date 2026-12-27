// A room's chat on this page: the engine (pkg/, crates/chat-web) between the links and what is
// shown, and its store kept by the browser.

import * as kept from './kept.js';

const TICK_MS = 5000;
const SAVE_MS = 1000;

/**
 * Events (`detail`): `message` {message, live}, `delivered` {id, count}, `cancelled` {id} (one of ours was taken back) and `read` (some were, on
 * another device of ours), both for `Backseat` to tell in every room, `peer` {peer, key, name,
 * trusted, uninvited} (new here, without the room's secret), `gone` {peer}, `limits` {peer} (what may go to and from them changed: `maxFile`), `key-changed` {key, name}, `in-between` {peer, key, name},
 * `file-asked` {peer, file, owner, xfer, offset, rate}, `file-rate` {peer, xfer, rate}, `file-stop`
 * {peer, xfer}, `file-refused` {peer, xfer, why} and `piece` {peer, xfer, offset, body} (files.js),
 * `too-old` {peer}, `busy` {peer, since, now} (another device of this person is in voice or
 * watching since then, or no more), `not-kept` (an error: the history is not saved).
 */
export class RoomChat extends EventTarget {
  #engine; #chat; #links; #shows; #waiting = new Map(); #tick; #save; #opened; #stop = new AbortController();

  /**
   * `engine`: the loaded pkg/chat_web.js; `profile`: {key, pq}; `links`: a `Links`. For
   * notifications (`push.js`): `title`, the room's name in them; `push`, this phone's
   * subscription, or null; `sender`, how the ones to others' phones go. `shows(peer)`: the name the
   * room shows for a member, null when it lists none yet; without it nobody is compared with it.
   * `secret`: of the invite the room was joined by, or made with.
   */
  constructor(engine, { profile, name, room, links, title, push = null, sender, shows = null, secret = null }) {
    super();
    this.#engine = engine;
    this.#links = links;
    this.#shows = shows;
    this.#chat = new engine.Chat(profile.key, profile.pq, name, room, (peer, text) => links.sendText(peer, text), text => this.#tell(JSON.parse(text)), peer => links.binding(peer) ?? '');
    this.#chat.setLimits(peer => { const limits = links.limits(peer); return limits ? JSON.stringify(limits) : undefined; });
    if (secret) this.#chat.cameWithSecret(secret);
    const { signal } = this.#stop;
    if (sender) this.#chat.setPusher(text => this.#push(sender, JSON.parse(text)));
    if (push) this.#chat.setPush(JSON.stringify(push));
    if (title) this.#keep(kept.change('rooms', (rooms = {}) => ({ ...rooms, [this.room]: title })));
    this.addEventListener('peer', e => { if (e.detail.trusted) this.#know(e.detail.key, e.detail.name); }, { signal });
    links.addEventListener('open', e => this.#chat.open(e.detail.peer), { signal });
    links.addEventListener('closed', e => this.#chat.closed(e.detail.peer), { signal });
    links.addEventListener('path', e => this.#emit('limits', { peer: e.detail.peer }), { signal });
    links.addEventListener('text', e => this.#chat.frame(e.detail.peer, e.detail.text), { signal });
    links.addEventListener('data', e => this.#data(e.detail), { signal });
    // A phone may end a page in the background without another word.
    globalThis.document?.addEventListener('visibilitychange', () => this.#shown(!document.hidden), { signal });
    this.#opened = this.#shown(!globalThis.document?.hidden);
    this.#tick = setInterval(() => {
      this.#chat.tick();
      this.relist();
    }, TICK_MS);
  }

  /** The room's chat; `privateWith(key)`: the one with a member. Both for `send` and `history`. */
  get room() { return this.#chat.room(); }
  privateWith(key) { return this.#chat.private(key); }

  /** Sends a message; its id. `later`: also with no one here to take it, they fetch it once they are. Throws 'nobody' (no one it is for is here), 'big' or 'empty'. */
  send(conv, text, replyTo, later = false) { return this.#chat.send(conv, text, replyTo, later); }

  /** Sends a message with files, [{name, size, sha256}]; it, with their ids. Throws as `send`. */
  share(conv, text, replyTo, files, later = false) { return JSON.parse(this.#chat.shareFiles(conv, text, replyTo, JSON.stringify(files), later)); }

  /** Done when this chat is over. */
  get signal() { return this.#stop.signal; }

  // Files (files.js); `chat_web.js` says what each does.
  askFile({ file_id, owner }, offset, rate, without) { return JSON.parse(this.#chat.askFile(file_id, owner, offset, rate, new Float64Array(without)) ?? 'null'); }
  fileRate(peer, xfer, rate) { this.#chat.fileRate(peer, xfer, rate); }
  stopFile(peer, xfer) { this.#chat.stopFile(peer, xfer); }
  refuseFile(peer, xfer, why) { this.#chat.refuseFile(peer, xfer, why); }
  /** The largest file that may go to or from `peer` now. */
  maxFile(peer) { return this.#links.limits(peer)?.max_file ?? Infinity; }
  fileRoom(peer) { return this.#links.fileRoom(peer); }
  sendPiece(peer, xfer, offset, body) {
    const piece = this.#stop.signal.aborted ? [] : this.#chat.piece(peer, xfer, offset, body);
    return piece.length > 0 && this.#links.sendData(peer, piece);
  }

  /** The last messages of a chat before `before` (ms), oldest first. */
  history(conv, { before, limit = 50 } = {}) { return JSON.parse(this.#chat.history(conv, before, limit)); }

  /** As `history`, with the messages someone else passed on whose author nothing speaks for here: `folded`. */
  historyAll(conv, { before, limit = 50 } = {}) { return JSON.parse(this.#chat.historyAll(conv, before, limit)); }
  /** The user looked at these folded ones. */
  lookedAt(ids) {
    this.#chat.lookedAt(ids);
    this.#later();
  }
  /** The user trusts whoever wrote the message `id` here, whether they are here now or not. */
  trustAuthor(id) {
    const key = this.#chat.trustAuthor(id);
    this.#later();
    for (const [peer, who] of [...this.#waiting]) if (who.key === key) this.trust(peer, key);
  }

  /** The chats with messages, newest first. */
  chats() { return JSON.parse(this.#chat.chats()); }

  /** Kept messages with all the words of `text`, newest first. */
  search(text, limit = 50) { return JSON.parse(this.#chat.search(text, limit)); }

  /** This person is the first in voice here: for the phones of who is away. */
  firstInVoice() { this.#chat.firstInVoice(); }

  delivered(id) { return this.#chat.delivered(id); }
  /** Whether another device of this person has our message `id`: it gives it to whoever it meets. */
  onOurDevice(id) { return this.#chat.onOurDevice(id); }

  /** Whether our message can be taken back (nobody else has it); `cancel` does it, false: too late. */
  canCancel(id) { return this.#chat.canCancel(id); }
  cancel(id) { return this.#chat.cancel(id); }

  /** How many messages of each chat, in any room, are not read: {chat: count}. */
  unread() { return JSON.parse(this.#chat.unread()); }
  /** The person has `conv` in front of them; the ids of what was not read until now. */
  readChat(conv) {
    const ids = this.#chat.readChat(conv);
    if (ids.length) this.#later();
    return ids;
  }
  /** The last `n` of the others' in `conv` are not read. */
  unreadLast(conv, n) {
    this.#chat.unreadLast(conv, n);
    this.#later();
  }
  /** Our other devices in this room hear what was read or taken back here. */
  tellRead(ids) { this.#chat.tellRead(ids); }
  tellCancelled(id) { this.#chat.tellCancelled(id); }

  /** Everyone who wrote what is kept, as they are shown: key to name. */
  authors() { return JSON.parse(this.#chat.authors()); }
  /** How the person with `key`, who calls themselves `name`, is shown. */
  personName(name, key) { return this.#chat.personName(name, key); }

  /** The room's secret for an invite's link; undefined: it could not be kept. */
  inviteSecret() {
    this.#later();
    return this.#chat.inviteSecret();
  }

  /** The keys of the people whose security code was compared. */
  verified() { return this.#chat.verified(); }
  setVerified(key, on) {
    this.#chat.setVerified(key, on);
    this.#later();
  }

  /** Our signature that we are member `id`, for member `to`; and whose one of theirs is, undefined: nobody's we know (signed.js). */
  signMember(id, to) { return this.#chat.signMember(id, to); }
  signedMember(id, to, name, sig) { return this.#chat.signedMember(id, to, name, sig); }

  /** The secret of an invite to this room opened later: kept if there is none yet. */
  cameWithSecret(secret) {
    this.#chat.cameWithSecret(secret);
    this.#later();
  }

  /** The user trusts the member on link `peer`, who waits to be let in with the key `asked`: a link made anew meanwhile may be someone else's. */
  trust(peer, asked) {
    const who = this.#waiting.get(peer);
    if (who?.key !== asked) return;
    const { key, name } = who, shown = this.#shows?.(peer);
    // Under another name than the room shows: let in for now, the name is not kept for them.
    if (!this.#shows || (shown != null && this.#engine.sameName(shown, name))) this.#chat.trust(name, key);
    this.#letIn(peer, who);
  }

  /** The room lists someone new: who waited only for that is let in. */
  relist() { for (const [peer, who] of [...this.#waiting]) if (who.trusted) this.#meet(peer, who); }

  /** Whether the person has this device in front of them: else their phone is told of what comes. */
  setHere(here) { if (!this.#stop.signal.aborted) this.#chat.setHere(here); }

  /** Since when this device is in voice or watching (ms), or null: for the person's others. */
  setBusy(since) { this.#chat.setBusy(since ?? undefined); }

  /** The members (ids) who are not shown, of `all`: `delivered` does not count them. */
  setHidden(ids, all) { this.#chat.setHidden(ids, all); }

  /** Where the person is hidden, [{room, on, at}]: for their others. */
  setHiddenRooms(rooms) { this.#chat.setHiddenRooms(JSON.stringify(rooms)); }

  /** The person's other devices look whether they lack something of chat `conv`. */
  tellDevices(conv) { this.#chat.tellDevices(conv); }

  /** Something of ours came to `conv` from another device of ours: the others here fetch it. */
  passOn(conv) { this.#chat.passOn(conv); }

  /** This phone's subscription changed (`push.js`); null: no notifications any more. */
  setPush(mine) { this.#chat.setPush(mine ? JSON.stringify(mine) : undefined); }

  /** Done when what came in notifications before the start is in the history. */
  get opened() { return this.#opened; }

  /** Keeps the history now; false: the browser could not. */
  async save() {
    clearTimeout(this.#save);
    this.#save = undefined;
    try {
      await kept.set({ history: this.#engine.save() });
      return true;
    } catch (error) {
      this.dispatchEvent(new CustomEvent('not-kept', { detail: error }));
      return false;
    }
  }

  async stop() {
    this.#stop.abort();
    clearInterval(this.#tick);
    await this.save();
    this.#chat.free();
  }

  /** The page came to the front, or left it. */
  async #shown(shown) {
    if (!shown) return this.save();
    globalThis.navigator?.clearAppBadge?.().catch(() => {});
    await this.#keep(this.#takeWaiting());
  }

  /** What came in notifications (sw.js) goes into the history; another room's stays for it. */
  async #takeWaiting() {
    const taken = new Set();
    for (const { from, message } of await kept.get('waiting') ?? []) {
      if (this.#stop.signal.aborted) return;
      if (this.#chat.takePushed(from, JSON.stringify(message))) taken.add(message.id);
    }
    if (!taken.size) return;
    if (!await this.save()) return;
    await kept.change('waiting', (all = []) => all.filter(w => !taken.has(w.message.id)));
  }

  /** The worker finds by this whose a notification is. */
  #know(key, name) { this.#keep(kept.change('people', (people = {}) => ({ ...people, [key]: name }))); }

  async #push(sender, job) {
    const { status, retryAfter } = await sender(job).catch(() => ({ status: 0 }));
    if (!this.#stop.signal.aborted) this.#chat.pushed(job.key, job.device, status, retryAfter);
  }

  /** What the browser could not keep is said, and nothing stops for it. */
  async #keep(act) {
    try { await act; } catch (error) { this.dispatchEvent(new CustomEvent('not-kept', { detail: error })); }
  }

  #data({ peer, data }) {
    const piece = this.#chat.openPiece(peer, new Uint8Array(data));
    if (!piece) return;
    const { xfer, offset, body } = piece;
    piece.free();
    this.dispatchEvent(new CustomEvent('piece', { detail: { peer, xfer, offset, body } }));
  }

  /**
   * Someone proved their key. Let in are those whose key is the one known for their name, and whose
   * name is the one the room shows: else a server could show anyone as a friend. The others wait
   * for `trust`; until then nothing of the chats goes to them or is taken from them.
   */
  #meet(peer, who) {
    const shown = this.#shows?.(peer);
    if (who.trusted && (!this.#shows || (shown != null && this.#engine.sameName(shown, who.name)))) return this.#letIn(peer, who);
    this.#waiting.set(peer, who);
    // Not listed yet: nothing to ask the user about.
    if (!who.trusted || shown != null) this.#emit('peer', { peer, ...who, trusted: false });
  }

  #letIn(peer, { key, name }) {
    this.#waiting.delete(peer);
    this.#chat.admit(peer, key, name);
    this.#emit('peer', { peer, key, name, trusted: true });
  }

  /** The store changed: it is kept soon. */
  #later() { this.#save ??= setTimeout(() => this.save(), SAVE_MS); }

  #emit(type, detail) { this.dispatchEvent(new CustomEvent(type, { detail })); }

  #tell({ type, ...detail }) {
    // Also who was seen with which key, not only the messages.
    this.#later();
    if (type === 'peer') {
      const { peer, ...who } = detail;
      return this.#meet(peer, who);
    }
    if (type === 'gone') this.#waiting.delete(detail.peer);
    this.#emit(type, detail);
  }
}
