// A room's chat on this page: the engine (pkg/, crates/chat-web) between the links and what is
// shown, and its store kept by the browser.

import * as kept from './kept.js';

const TICK_MS = 5000;
const SAVE_MS = 1000;

/**
 * Events (`detail`): `message` {message, live}, `delivered` {id, count}, `peer` {peer, key, name,
 * trusted}, `gone` {peer}, `key-changed` {key, name}, `in-between` {peer, key, name},
 * `too-old` {peer}, `not-kept` (an error: the history is not saved).
 */
export class RoomChat extends EventTarget {
  #engine; #chat; #links; #tick; #save; #stop = new AbortController();

  /** `engine`: the loaded pkg/chat_web.js; `profile`: {key, pq}; `links`: a `Links`. */
  constructor(engine, { profile, name, room, links }) {
    super();
    this.#engine = engine;
    this.#links = links;
    this.#chat = new engine.Chat(profile.key, profile.pq, name, room, (peer, text) => links.sendText(peer, text), text => this.#tell(JSON.parse(text)), peer => links.binding(peer) ?? '');
    const { signal } = this.#stop;
    links.addEventListener('open', e => this.#chat.open(e.detail.peer), { signal });
    links.addEventListener('closed', e => this.#chat.closed(e.detail.peer), { signal });
    links.addEventListener('text', e => this.#chat.frame(e.detail.peer, e.detail.text), { signal });
    // A phone may end a page in the background without another word.
    globalThis.document?.addEventListener('visibilitychange', () => { if (document.hidden) this.save(); }, { signal });
    this.#tick = setInterval(() => this.#chat.tick(), TICK_MS);
  }

  /** The room's chat; `privateWith(key)`: the one with a member. Both for `send` and `history`. */
  get room() { return this.#chat.room(); }
  privateWith(key) { return this.#chat.private(key); }

  /** Sends a message; its id. Throws 'nobody' (no one it is for is here), 'big' or 'empty'. */
  send(conv, text, replyTo) { return this.#chat.send(conv, text, replyTo); }

  /** The last messages of a chat before `before` (ms), oldest first. */
  history(conv, { before, limit = 50 } = {}) { return JSON.parse(this.#chat.history(conv, before, limit)); }

  /** The chats with messages, newest first. */
  chats() { return JSON.parse(this.#chat.chats()); }

  delivered(id) { return this.#chat.delivered(id); }
  trust(name, key) { this.#chat.trust(name, key); }

  /** Keeps the history now. */
  async save() {
    clearTimeout(this.#save);
    this.#save = undefined;
    try {
      await kept.set({ history: this.#engine.save() });
    } catch (error) {
      this.dispatchEvent(new CustomEvent('not-kept', { detail: error }));
    }
  }

  async stop() {
    this.#stop.abort();
    clearInterval(this.#tick);
    await this.save();
    this.#chat.free();
  }

  #tell({ type, ...detail }) {
    // Also who was seen with which key, not only the messages.
    this.#save ??= setTimeout(() => this.save(), SAVE_MS);
    this.dispatchEvent(new CustomEvent(type, { detail }));
  }
}
