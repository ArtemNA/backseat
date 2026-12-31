// Who is in voice in a room, and this person's place in it (crates/media/src/session.rs,
// `on_voice`). The sound itself goes over the links (links.js).

import { Times } from './times.js';

const JOIN = 'join';

/** `change`: someone came, left, or turned a microphone or the sound off or on. */
export class Voice extends EventTarget {
  #room; #links; #mic = null; #with = new Set(); #told = new Set(); #lets; #state = '0 0'; #left = false; #times;

  /** The others in voice: id to {mic, sound}, false when it is off. */
  members = new Map();

  /** `lets(peer)`: whether a member is let in (`RoomChat`): the others hear nothing of us, nor we of them. */
  constructor(room, links, lets = () => true, times = new Times(room)) {
    super();
    this.#times = times;
    this.#lets = lets;
    this.#room = room;
    this.#links = links;
    room.addEventListener('signal', e => {
      const { from, kind, payload } = e.detail;
      if (kind.startsWith('c/')) this.#take(from, kind.slice(2), payload);
    });
    room.addEventListener('left', e => { this.#told.delete(e.detail); this.#gone(e.detail); });
    // Who comes learns who is in voice from those in it.
    room.addEventListener('peer', e => { if (this.on && !this.#told.has(e.detail.id)) this.#hi(e.detail.id); });
    // Back after a break: whoever joined or left voice meanwhile says so, and so do we, as what we
    // said in the break was lost.
    const back = peer => { if (this.on) this.#hi(peer); else if (this.#left) this.#say(peer, 'bye'); };
    room.addEventListener('welcome', () => { for (const peer of room.peers.keys()) back(peer); });
    room.addEventListener('back', e => back(e.detail));
    links.addEventListener('open', e => this.#via(e.detail.peer));
  }

  get on() { return this.#mic !== null; }

  /** Those whose sound is to be played. */
  get heard() { return [...this.#with].filter(this.#lets); }

  /** Someone is let in, or no more. */
  relet() { this.#links.setMic(this.#mic, this.heard); }

  /** Joins with the microphone's track; `began` (ms): in voice since then, on another device of ours. */
  join(mic, began = null) {
    if (!this.on) this.#times.joined(began);
    this.#mic = mic;
    for (const peer of this.#room.peers.keys()) this.#hi(peer, JOIN);
    for (const peer of this.members.keys()) this.#connect(peer);
    this.#changed();
  }

  /** Another track in the microphone's place. */
  setMic(mic) {
    this.#mic = mic;
    this.#links.setMic(mic, this.heard);
  }

  leave() {
    if (!this.on) return;
    for (const peer of this.#room.peers.keys()) this.#say(peer, 'bye');
    this.#mic = null;
    this.#times.left();
    this.#left = true;
    this.#with.clear();
    this.#told.clear();
    this.#links.setMic(null);
    this.#changed();
  }

  /** What everyone in the room is told, in voice or not: whether the microphone and the sound are on here. */
  setState(mic, sound) {
    this.#state = `${mic ? 0 : 1} ${sound ? 0 : 1}`;
    if (this.on) for (const peer of this.#room.peers.keys()) this.#say(peer, 'state', this.#state);
  }

  #say(peer, kind, payload = '') { this.#room.signal(peer, `c/${kind}`, payload); }

  #hi(peer, payload) {
    this.#told.add(peer);
    this.#say(peer, 'hi', payload);
    this.#say(peer, 'state', this.#state);
    this.#times.tell(peer);
  }

  #take(peer, kind, payload) {
    if (kind === 'hi') {
      const known = this.members.has(peer);
      this.#times.entered(peer, payload === JOIN);
      if (!known) this.members.set(peer, { mic: true, sound: true });
      // Someone who thinks we are in voice: a "bye" of ours was lost.
      if (!this.on) this.#say(peer, 'bye');
      else {
        if (payload === JOIN) this.#with.delete(peer);
        if (this.#with.has(peer)) this.#say(peer, 'state', this.#state); else this.#connect(peer, true);
      }
      if (!known) this.#changed();
    } else if (kind === 'state') {
      if (!this.members.has(peer)) return;
      const [mic, sound] = payload.split(' ').map(x => x !== '1');
      this.members.set(peer, { mic: mic ?? true, sound: sound ?? true });
      this.#changed();
    } else if (kind === 'bye') {
      this.#gone(peer);
    }
  }

  #connect(peer, answer = false) {
    if (this.#with.has(peer)) return;
    // Kept first: their next "hi" is not answered again. The answer goes before our "via".
    this.#with.add(peer);
    if (answer) this.#hi(peer);
    this.#links.setMic(this.#mic, this.heard);
    this.#via(peer);
  }

  /** The lower id says when the voice is on the pair's link. */
  #via(peer) {
    if (this.#with.has(peer) && this.#room.id < peer && this.#links.up(peer)) this.#say(peer, 'via');
  }

  #gone(peer) {
    this.#times.gone(peer);
    if (this.#with.delete(peer)) this.#links.setMic(this.#mic, this.heard);
    if (this.members.delete(peer)) this.#changed();
  }

  #changed() { this.dispatchEvent(new Event('change')); }
}
