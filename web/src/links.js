// The one connection with each member (crates/media/src/chat.rs and link.rs), a browser's side:
// voice, a stream's picture and sound, and the chat's and files' data channels. This side never
// sends a stream. What the chat's frames say is not looked at here.

import { binding, drop, fromApp, toApp, videoFormats } from './sdp.js';

const VERSION = '2';
const KEEPALIVE = 'ka';
const KEEPALIVE_MS = 2000;
const DEAD_MS = 6000;
const OPEN_MS = 20000;
/** No more than this waits in a files channel (the app's `HIGH`): the chat's text keeps its place. */
const HIGH = 256 * 1024;

/** The m-lines, in the app's order. */
const TRACKS = ['voice', 'video', 'sound'];

/**
 * Events (`detail` has the member's `peer` id): `track` {peer, what, track} (`what`: 'voice',
 * 'video' or 'sound'), `open` {peer} and `closed` {peer} of the chat channel, `text` {peer, text}
 * and `data` {peer, data} from the chat's and files' channels.
 * `without`: stream formats this browser names and does not show (see `refuse`).
 */
export class Links extends EventTarget {
  #room; #config; #without; #links = new Map(); #known = new Set(); #mic = null; #hears = null; #timer;

  constructor(room, { iceServers = [], without = [] } = {}) {
    super();
    this.#room = room;
    this.#config = { iceServers, bundlePolicy: 'max-bundle' };
    this.#without = [...without];
    room.addEventListener('welcome', e => e.detail.peers.forEach(p => this.#greet(p.id)));
    room.addEventListener('peer', e => this.#greet(e.detail.id));
    room.addEventListener('left', e => { this.#known.delete(e.detail); this.#close(e.detail); });
    room.addEventListener('signal', e => {
      const { from, kind, payload } = e.detail;
      if (kind.startsWith('m/')) this.#take(from, kind.slice(2), payload);
    });
    this.#timer = setInterval(() => this.#tick(), 1000);
  }

  /** The microphone's track, sent from now on to the members in `hears` (null: to all); null: none. */
  setMic(track, hears = null) {
    this.#mic = track;
    this.#hears = hears && new Set(hears);
    for (const [peer, link] of this.#links) link.voice?.replaceTrack(this.#micFor(peer));
  }

  #micFor(peer) { return !this.#hears || this.#hears.has(peer) ? this.#mic : null; }

  /** Whether the chat channel with `peer` is open. */
  up(peer) { return this.#links.get(peer)?.chat?.readyState === 'open'; }

  /** What comes from `peer` as `what` (see `track`); null with no link. */
  track(peer, what) { return this.#links.get(peer)?.tracks[what] ?? null; }

  /** A chat frame to `peer`; false when its channel is not open. */
  sendText(peer, text) {
    const chat = this.#links.get(peer)?.chat;
    if (chat?.readyState !== 'open') return false;
    chat.send(text);
    return true;
  }

  /** A piece of a file to `peer`; false when its channel is not open. */
  sendData(peer, data) {
    const files = this.#links.get(peer)?.files;
    if (files?.readyState !== 'open') return false;
    files.send(data);
    return true;
  }

  /** Done when `peer`'s files channel has room for more: true; false: there is no channel. */
  async fileRoom(peer) {
    const files = this.#links.get(peer)?.files;
    while (files?.readyState === 'connecting' || (files?.readyState === 'open' && files.bufferedAmount > HIGH)) {
      files.bufferedAmountLowThreshold = HIGH / 2;
      await new Promise(done => {
        files.addEventListener('bufferedamountlow', done, { once: true });
        // A channel that closes says nothing here.
        setTimeout(done, 200);
      });
    }
    return files?.readyState === 'open';
  }

  /** What a chat proof on the link with `peer` is tied to; null with no link up. */
  binding(peer) {
    const pc = this.#links.get(peer)?.pc;
    return pc?.localDescription && pc.remoteDescription ? binding(pc.localDescription.sdp, pc.remoteDescription.sdp) : null;
  }

  /** The stream formats both sides of the link with `peer` take; none of another shows here. */
  formats(peer) {
    const pc = this.#links.get(peer)?.pc;
    if (!pc?.localDescription || !pc.remoteDescription) return [];
    const theirs = videoFormats(pc.remoteDescription.sdp);
    return videoFormats(pc.localDescription.sdp).filter(name => theirs.includes(name));
  }

  /**
   * Names the stream formats `names` to nobody any more: the browser named them, and what came
   * did not show. The link with `peer` is made anew without it (`open` again, voice breaks off
   * for that long), the others when they next are. The app sends another one of the formats
   * left to who subscribes after that.
   */
  refuse(peer, names) {
    this.#without = [...new Set([...this.#without, ...names])];
    const link = this.#links.get(peer);
    if (link) this.#anew(peer, link);
  }

  stats(peer) {
    return this.#links.get(peer)?.pc.getStats() ?? null;
  }

  stop() {
    clearInterval(this.#timer);
    for (const peer of [...this.#links.keys()]) {
      this.#say(peer, 'bye');
      this.#close(peer);
    }
  }

  #emit(type, detail) {
    this.dispatchEvent(new CustomEvent(type, { detail }));
  }

  #say(peer, kind, payload) {
    this.#room.signal(peer, `m/${kind}`, payload);
  }

  #greet(peer) {
    if (!this.#known.has(peer)) this.#say(peer, 'v', VERSION);
  }

  #take(peer, kind, payload) {
    if (kind === 'v' && !(parseInt(payload, 10) >= 2)) return;
    if (!this.#known.has(peer)) {
      this.#known.add(peer);
      this.#say(peer, 'v', VERSION);
      this.#say(peer, 'hi');
    }
    const link = this.#links.get(peer);
    if (kind === 'hi') {
      if (!link) this.#make(peer);
      else if (payload === 'join') { this.#close(peer); this.#make(peer); }
      else if (payload === 'again' && link.offers) this.#remake(peer);
    } else if (kind === 'bye') {
      this.#close(peer);
    } else if (kind === 'offer' || kind === 'answer') {
      const to = link ?? this.#make(peer);
      this.#step(peer, to, () => this.#describe(peer, to, kind, payload));
    } else if (kind === 'ice' && link) {
      const space = payload.indexOf(' ');
      const candidate = { sdpMLineIndex: Number(payload.slice(0, space)), candidate: payload.slice(space + 1) };
      // One that does not parse or is of a kind not known here costs only itself.
      this.#step(peer, link, () => link.pc.addIceCandidate(candidate).catch(() => {}));
    }
  }

  /** Runs `step` after the link's earlier ones (candidates wait for the description). */
  #step(peer, link, step) {
    link.steps = link.steps.then(() => this.#links.get(peer) === link ? step() : undefined).catch(error => {
      console.warn(`link with ${peer}:`, error);
      if (this.#links.get(peer) === link) this.#close(peer);
    });
  }

  /** A new link; the lower id offers. */
  #make(peer) {
    const pc = new RTCPeerConnection(this.#config);
    const link = { pc, offers: this.#room.id < peer, made: Date.now(), heard: 0, steps: Promise.resolve(), chat: null, files: null, voice: null, tracks: {} };
    this.#links.set(peer, link);
    pc.onicecandidate = e => {
      if (e.candidate?.candidate) this.#say(peer, 'ice', `${e.candidate.sdpMLineIndex} ${e.candidate.candidate}`);
    };
    pc.ondatachannel = e => this.#channel(peer, link, e.channel);
    pc.ontrack = e => {
      const what = TRACKS[pc.getTransceivers().indexOf(e.transceiver)];
      if (!what) return;
      link.tracks[what] = e.track;
      this.#emit('track', { peer, what, track: e.track });
    };
    if (link.offers) this.#step(peer, link, () => this.#offer(peer, link));
    return link;
  }

  async #offer(peer, link) {
    const { pc } = link;
    link.voice = pc.addTransceiver('audio', { direction: 'sendrecv' }).sender;
    await link.voice.replaceTrack(this.#micFor(peer));
    // The app answers only what it could send both ways.
    pc.addTransceiver('video', { direction: 'sendrecv' });
    pc.addTransceiver('audio', { direction: 'sendrecv' });
    this.#channel(peer, link, pc.createDataChannel('chat'));
    this.#channel(peer, link, pc.createDataChannel('files'));
    const { sdp } = await pc.createOffer();
    await pc.setLocalDescription({ type: 'offer', sdp: toApp(drop(sdp, this.#without)) });
    this.#say(peer, 'offer', pc.localDescription.sdp);
  }

  async #describe(peer, link, type, sdp) {
    const { pc } = link;
    await pc.setRemoteDescription({ type, sdp: drop(fromApp(sdp), this.#without) });
    if (type === 'answer') return;
    const [voice] = pc.getTransceivers();
    voice.direction = 'sendrecv';
    link.voice = voice.sender;
    await link.voice.replaceTrack(this.#micFor(peer));
    await pc.setLocalDescription(await pc.createAnswer());
    this.#say(peer, 'answer', pc.localDescription.sdp);
  }

  #channel(peer, link, channel) {
    if (channel.label === 'files') {
      link.files = channel;
      channel.binaryType = 'arraybuffer';
      channel.onmessage = e => this.#emit('data', { peer, data: e.data });
    } else if (channel.label === 'chat') {
      link.chat = channel;
      const open = () => {
        link.heard = Date.now();
        this.#emit('open', { peer });
      };
      channel.onmessage = e => {
        link.heard = Date.now();
        if (e.data !== KEEPALIVE) this.#emit('text', { peer, text: e.data });
      };
      if (channel.readyState === 'open') open();
      else channel.onopen = open;
    }
  }

  #tick() {
    const now = Date.now();
    for (const [peer, link] of this.#links) {
      if (link.chat?.readyState === 'open' && now - (link.said ?? 0) >= KEEPALIVE_MS) {
        link.said = now;
        link.chat.send(KEEPALIVE);
      }
      const dead = link.heard ? now - link.heard >= DEAD_MS : now - link.made >= OPEN_MS;
      if (!dead) continue;
      this.#anew(peer, link);
    }
  }

  #anew(peer, link) {
    if (link.offers) return this.#remake(peer);
    // The offering side makes it anew. Asked again in as long, if nothing comes.
    link.made = Date.now();
    link.heard = 0;
    this.#say(peer, 'hi', 'again');
  }

  #remake(peer) {
    this.#close(peer);
    this.#say(peer, 'hi', 'join');
    this.#make(peer);
  }

  #close(peer) {
    const link = this.#links.get(peer);
    if (!link) return;
    this.#links.delete(peer);
    link.pc.close();
    if (link.chat) this.#emit('closed', { peer });
  }
}
