// Who the members of a room are before any link with them (crates/media/src/session.rs,
// `sign_members`): each signs for each other, through the server, and who knows their key sees
// two devices of one person as one. For what is shown only: it lets nobody in.

const KIND = 'k/member';

/** One room's. `change`: someone is known now, or no more. */
export class Signed extends EventTarget {
  #room; #chat; #sigs = new Map();

  /** Members known by what they signed: id to key. */
  keys = new Map();

  /** `chat`: signs and checks (`RoomChat`). */
  constructor(room, chat) {
    super();
    this.#room = room;
    this.#chat = chat;
    room.addEventListener('signal', ({ detail: { from, kind, payload } }) => {
      if (kind !== KIND) return;
      this.#sigs.set(from, payload);
      this.#check(from);
    });
    room.addEventListener('left', e => {
      this.#sigs.delete(e.detail);
      if (this.keys.delete(e.detail)) this.#changed();
    });
    room.addEventListener('peer', e => {
      this.#tell(e.detail.id);
      // Under another name they may be someone else.
      this.#check(e.detail.id);
    });
    room.addEventListener('welcome', () => {
      for (const id of room.peers.keys()) {
        this.#tell(id);
        this.#check(id);
      }
    });
    // A key not known before: maybe of one who signed already.
    chat.addEventListener('peer', () => { for (const id of this.#sigs.keys()) if (!this.keys.has(id)) this.#check(id); });
  }

  #tell(id) { this.#room.signal(id, KIND, this.#chat.signMember(this.#room.id, id)); }

  #check(id) {
    const sig = this.#sigs.get(id), peer = this.#room.peers.get(id), was = this.keys.get(id);
    const key = sig && peer ? this.#chat.signedMember(id, this.#room.id, peer.name, sig) : undefined;
    if (key) this.keys.set(id, key);
    else this.keys.delete(id);
    if (key !== was) this.#changed();
  }

  #changed() { this.dispatchEvent(new Event('change')); }
}
