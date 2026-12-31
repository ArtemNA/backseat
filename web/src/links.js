// The one connection with each member (crates/media/src/chat.rs and link.rs), a browser's side:
// voice, a stream's picture and sound, and the chat's and files' data channels. What the chat's
// frames say, and who gets our stream and in what quality (stream.js), is not looked at here.
//
// Over the server's relay (TURN) when nothing direct works, and back from it by a second, direct
// link made beside the relay's (the trial): the app's own way (crates/media/src/chat/relay.rs),
// but no hole is punched: a page cannot.

import { Relay } from './relay.js';
import { binding, drop, fromApp, toApp, videoFormats } from './sdp.js';

const VERSION = '2';
const KEEPALIVE = 'ka';
const KEEPALIVE_MS = 2000;
const DEAD_MS = 6000;
const OPEN_MS = 20000;
/**
 * The same with the relay at hand: what works directly is open in a second or two, and all this time
 * nobody can be watched or heard. A link over the relay that does not open is not waited for either.
 */
const DIRECT_MS = 8000, RELAYED_MS = 10000;
/** The same with a member who looks for a direct way beside the relay too: the pair comes back to it. */
const HEAD_START_MS = 2000;
/** With `both`: how long a first link waits for the login, and then has to open one way or the other. */
const BOTH_LOGIN_MS = 1500, BOTH_MS = 5000;
/** A link not open by then may need the relay: a login is asked for. */
const LOGIN_MS = 3000;
/** A link just made is not made anew because the other side asks: both saw the last one break. */
const AGAIN_MS = 3000;
/** How long before the next try after `tries` in a row that did not open, as the app waits: each one costs the other side a whole new connection. */
export const retryWait = tries => tries <= 1 ? 0 : Math.min(15_000 * 2 ** (tries - 2), 300_000);
const sleep = ms => new Promise(done => setTimeout(done, ms));
/** No more than this waits in a files channel (the app's `HIGH`): the chat's text keeps its place. */
const HIGH = 256 * 1024;
/** How long a trial has to open, stays up before it is taken, and is kept by who answers it. */
const TRIAL_OPEN_MS = 20000, SETTLE_MS = 10000, TRIAL_MS = 60000;
/** What an app says of itself in "x-can"; a page says "1". */
const APP = 'punch';
/** On the trial's chat channel, before any chat frame: both take the trial. */
const GO = 'x-go';
/** How long the new link has for its proof, and the old one is kept after our voice left it. */
const PROOF_MS = 15000, OLD_LINK_MS = 2500;

/** The m-lines, in the app's order. */
const TRACKS = ['voice', 'video', 'sound'];
/** What our stream is encoded in, the first that the other side takes: H.264 any app and phone shows, and phones encode it in hardware. */
const FORMATS = ['H264', 'H265', 'AV1'];

/**
 * Events (`detail` has the member's `peer` id): `track` {peer, what, track} (`what`: 'voice',
 * 'video' or 'sound'), `open` {peer} and `closed` {peer} of the chat channel, `text` {peer, text}
 * and `data` {peer, data} from the chat's and files' channels. `closed` and `open` with `moved`: the
 * pair moved from the relay to a direct link, and the voice goes on over the old one until `prove`.
 * `path` {peer}: what `limits` says of the member changed; `relay-level` (the level): the relay's traffic
 * is running out, and someone here is on it.
 * `without`: stream formats this browser names and does not show (see `refuse`). `phone`: this is a
 * phone or a tablet, which the relay may take a small stream for: the others are told so. `streams`:
 * this is a computer whose own stream may be as small, which the app takes from who says "phone".
 * `both`: a link looks for a direct way and one over the relay at once and takes the one that works,
 * a direct one if both do. Nobody is told which, so not where the relay limits what may go through.
 */
export class Links extends EventTarget {
  #room; #config; #both; #without; #links = new Map(); #trials = new Map(); #old = new Map(); #known = new Set(); #can = new Map(); #asked = new Map(); #tries = new Map(); #relay; #mic = null; #hears = null; #streams = new Map(); #timer; #phone; #streamer;

  constructor(room, { iceServers = [], without = [], phone = false, streams = false, both = false } = {}) {
    super();
    this.#room = room;
    this.#config = { iceServers, bundlePolicy: 'max-bundle' };
    this.#both = both;
    this.#without = [...without];
    [this.#phone, this.#streamer] = [phone, streams];
    this.#relay = new Relay(() => room.send({ type: 'relay' }), phone);
    room.addEventListener('welcome', e => {
      this.#told(e.detail.relay ?? null);
      // Back at the server, maybe from another network: tried at once.
      this.#tries.clear();
      e.detail.peers.forEach(p => this.#greet(p.id));
    });
    room.addEventListener('back', e => this.#tries.delete(e.detail));
    room.addEventListener('relay', e => this.#told(e.detail.rules, e.detail.login));
    room.addEventListener('peer', e => this.#greet(e.detail.id));
    room.addEventListener('left', e => { this.#known.delete(e.detail); this.#can.delete(e.detail); this.#tries.delete(e.detail); this.#close(e.detail); this.#relay.gone(e.detail); });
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
    this.#feed();
  }

  /** Our stream to `peer` from now on: {video, sound (or null), height, fps, kbit, held: no picture for now}; null: none. */
  send(peer, stream) {
    if (stream) this.#streams.set(peer, stream);
    else this.#streams.delete(peer);
    for (const link of [this.#links.get(peer), this.#old.get(peer)?.link]) if (link) this.#sendOn(peer, link);
  }

  /** Each link has the microphone and the stream, or not. */
  #feed() {
    for (const [peer, link] of [...this.#links, ...[...this.#old].map(([peer, { link }]) => [peer, link])]) {
      link.voice?.replaceTrack(this.#micFor(peer, link));
      this.#sendOn(peer, link);
    }
  }

  /** Gives `link` what of our stream it is to have. One after another: each step waits for the browser. */
  #sendOn(peer, link) {
    if (!link.sending && !this.#streams.has(peer)) return;
    link.sending = (link.sending ?? Promise.resolve()).then(async () => {
      const [, video, sound] = link.pc.getTransceivers().map(t => t.sender);
      if (!sound || link.pc.signalingState !== 'stable') return;
      // Of two links while the pair moves only one has it, as with the voice.
      const now = link.proven ? this.#streams.get(peer) : null;
      if (now) await setEncoding(video, now);
      await Promise.all([video.replaceTrack(now?.video ?? null), sound.replaceTrack(now?.sound ?? null)]);
    }).catch(error => { if (link.pc.signalingState !== 'closed') console.warn(`stream to ${peer}:`, error); });
  }

  /** Of two links while the pair moves only one has it: the app plays what comes on both. */
  #micFor(peer, link) {
    const goes = (!this.#hears || this.#hears.has(peer)) && link.proven && (!link.relayed || this.#relay.limits.voice);
    return goes ? this.#mic : null;
  }

  /** What may go to and from `peer`, {chat, voice, stream, max_file}; null: anything, it is not on the relay. */
  limits(peer) { return this.#links.get(peer)?.relayed ? this.#relay.limits : null; }

  /** What our stream to `peer` may be (`Relay.outward`); null: anything, it does not go over the relay (as it still does while the pair moves). */
  outward(peer) { return this.moving(peer) || this.#links.get(peer)?.relayed ? this.#relay.outward : null; }

  /** The rules of a small stream from `peer` (`Relay.small`); null: it is not on the relay, or there are none. */
  small(peer) { return this.#links.get(peer)?.relayed ? this.#relay.small : null; }

  /** Members with no connection only because the relay's traffic is used up. */
  get missed() { return this.#relay.missed; }

  /** Whether the pair is moving from the relay to a direct link that is not proven yet. */
  moving(peer) { return this.#old.has(peer) && !this.#links.get(peer)?.proven; }

  /** `peer` proved who they are on the link they are on now: our voice moves to it. */
  prove(peer) {
    if (!this.moving(peer)) return;
    const old = this.#old.get(peer);
    clearTimeout(old.timer);
    old.link.proven = false;
    this.#links.get(peer).proven = true;
    this.#feed();
    // Theirs may still come on the old one.
    old.timer = setTimeout(() => this.#dropOld(peer), OLD_LINK_MS);
  }

  /** Whether the chat channel with `peer` is open. */
  up(peer) { return this.#links.get(peer)?.chat?.readyState === 'open'; }

  /** What comes from `peer` as `what` (see `track`); null with no link. */
  track(peer, what) {
    const now = this.#links.get(peer), old = this.#old.get(peer)?.link.tracks[what];
    const theirs = now?.proven ? now.tracks[what] : null;
    return (old && theirs?.muted !== false ? old : theirs) ?? null;
  }

  /** The voices that come from `peer`: two while the pair moves, and one of them is silent. */
  voices(peer) {
    const now = this.#links.get(peer);
    // Nothing from who is not proven on it: someone in between could speak under their name.
    return [now?.proven ? now : null, this.#old.get(peer)?.link].map(link => link?.tracks.voice).filter(Boolean);
  }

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

  /** Both descriptions of the link with `peer`: {ours, theirs}. */
  descriptions(peer) {
    const pc = this.#links.get(peer)?.pc;
    return { ours: pc?.localDescription?.sdp, theirs: pc?.remoteDescription?.sdp };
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

  /** Where the relay takes every stream, a computer does not ask for small ones. */
  get #version() { return this.#phone || (this.#streamer && !this.#relay.allow?.stream) ? `${VERSION} phone` : VERSION; }

  #greet(peer) {
    if (!this.#known.has(peer)) this.#say(peer, 'v', this.#version);
  }

  #take(peer, kind, payload) {
    if (kind === 'v' && !(parseInt(payload, 10) >= 2)) return;
    if (!this.#known.has(peer)) {
      this.#known.add(peer);
      this.#say(peer, 'v', this.#version);
      // A direct way can be looked for beside the relay; a browser punches no holes for it.
      this.#say(peer, 'x-can', '1');
      this.#say(peer, 'hi');
    } else if (kind === 'v') this.#say(peer, 'x-can', '1');
    const link = this.#links.get(peer);
    if (kind === 'hi') {
      if (!link) this.#make(peer);
      else if (payload === 'join') { this.#close(peer); this.#make(peer); }
      else if (payload === 'again' && link.offers) {
        if (link.wasUp) this.#remake(peer);
        else if (Date.now() - link.made >= AGAIN_MS) {
          // They waited out their own time: ours is over too.
          link.asked = true;
          this.#failed(peer, link);
        }
      }
    } else if (kind === 'bye') {
      this.#close(peer);
    } else if (kind === 'relay') {
      // Said about the link being made too: theirs goes over the relay, so ours does.
      if (this.#relay.heard(peer, payload === '1') && payload === '1' && link && !link.wasUp && !link.relayed) this.#onRelay(peer, link);
    } else if (kind.startsWith('x-')) {
      this.#takeTrial(peer, kind.slice(2), payload);
    } else if (kind === 'offer' || kind === 'answer') {
      const to = link ?? this.#make(peer);
      this.#step(peer, to, () => this.#describe(peer, to, kind, payload));
    } else if (kind === 'ice' && link) {
      this.#candidate(peer, link, payload);
    }
  }

  #candidate(peer, link, payload) {
    const space = payload.indexOf(' ');
    const candidate = { sdpMLineIndex: Number(payload.slice(0, space)), candidate: payload.slice(space + 1) };
    // One that does not parse or is of a kind not known here costs only itself.
    this.#step(peer, link, () => link.pc.addIceCandidate(candidate).catch(() => {}));
  }

  /** Whether `link` is the one with `peer`, or the one tried beside it. */
  #here(peer, link) { return this.#links.get(peer) === link || this.#trials.get(peer) === link; }

  /** Runs `step` after the link's earlier ones (candidates wait for the description). */
  #step(peer, link, step) {
    link.steps = link.steps.then(() => this.#here(peer, link) ? step() : undefined).catch(error => {
      console.warn(`link with ${peer}:`, error);
      if (this.#trials.get(peer) === link) this.#giveUp(peer);
      else if (this.#links.get(peer) === link) this.#close(peer);
    });
  }

  /** A new link; the lower id offers. */
  #make(peer) {
    const link = this.#build(peer, this.#links, '');
    this.#step(peer, link, () => this.#way(peer, link));
    if (link.offers) this.#step(peer, link, () => this.#offer(peer, link));
    return link;
  }

  /** A link kept in `of`; `x`: before the kinds of its messages. */
  #build(peer, of, x) {
    const pc = new RTCPeerConnection(this.#config);
    const link = { pc, x, offers: this.#room.id < peer, made: Date.now(), heard: 0, wasUp: false, relayed: false, proven: !x, failing: false, steps: Promise.resolve(), chat: null, files: null, voice: null, tracks: {} };
    of.set(peer, link);
    pc.onicecandidate = e => {
      if (e.candidate?.candidate) this.#say(peer, `${x}ice`, `${e.candidate.sdpMLineIndex} ${e.candidate.candidate}`);
    };
    pc.ondatachannel = e => this.#channel(peer, link, e.channel);
    pc.ontrack = e => {
      const what = TRACKS[pc.getTransceivers().indexOf(e.transceiver)];
      if (!what) return;
      link.tracks[what] = e.track;
      const tell = () => { if (this.#links.get(peer) === link) this.#emit('track', { peer, what, track: e.track }); };
      e.track.addEventListener('unmute', tell);
      tell();
    };
    return link;
  }

  /** Before anything of the link is made: over the relay, or directly. */
  async #way(peer, link) {
    const servers = await this.#relay.over(peer);
    if (this.#links.get(peer) !== link) return;
    if (!servers) return this.#both ? this.#addRelay(peer, link) : undefined;
    link.made = Date.now();
    // Theirs is marked so too, whatever made us take it.
    this.#say(peer, 'relay', '1');
    // Nothing direct beside it: what may go through depends on knowing which way it goes.
    if (servers.length) link.pc.setConfiguration({ ...this.#config, iceServers: servers, iceTransportPolicy: 'relay' });
    this.#onRelay(peer, link);
  }

  /** The relay's addresses beside the link's own (`both`), if a login comes soon. */
  async #addRelay(peer, link) {
    const servers = await Promise.race([this.#relay.servers(), sleep(BOTH_LOGIN_MS)]);
    if (this.#links.get(peer) !== link) return;
    link.made = Date.now();
    if (!servers?.length) return;
    link.both = true;
    link.pc.setConfiguration({ ...this.#config, iceServers: [...this.#config.iceServers, ...servers] });
  }

  #onRelay(peer, link) {
    link.relayed = true;
    this.#feed();
    this.#emit('path', { peer });
  }

  async #offer(peer, link) {
    const { pc } = link;
    link.voice = pc.addTransceiver('audio', { direction: 'sendrecv' }).sender;
    await link.voice.replaceTrack(this.#micFor(peer, link));
    // The app answers only what it could send both ways.
    pc.addTransceiver('video', { direction: 'sendrecv' });
    pc.addTransceiver('audio', { direction: 'sendrecv' });
    this.#channel(peer, link, pc.createDataChannel('chat'));
    this.#channel(peer, link, pc.createDataChannel('files'));
    const { sdp } = await pc.createOffer();
    await pc.setLocalDescription({ type: 'offer', sdp: toApp(drop(sdp, this.#without)) });
    this.#say(peer, `${link.x}offer`, pc.localDescription.sdp);
  }

  async #describe(peer, link, type, sdp) {
    const { pc } = link;
    // To an offer of the link before this one.
    if (type === 'answer' && pc.signalingState !== 'have-local-offer') return;
    await pc.setRemoteDescription({ type, sdp: drop(fromApp(sdp), this.#without) });
    if (type === 'answer') return;
    const media = pc.getTransceivers();
    // The stream's too: it may be ours later, with no word more about the link.
    for (const one of media.slice(0, TRACKS.length)) one.direction = 'sendrecv';
    link.voice = media[0].sender;
    await link.voice.replaceTrack(this.#micFor(peer, link));
    await pc.setLocalDescription(await pc.createAnswer());
    this.#say(peer, `${link.x}answer`, pc.localDescription.sdp);
  }

  #channel(peer, link, channel) {
    if (channel.label === 'files') {
      link.files = channel;
      channel.binaryType = 'arraybuffer';
      channel.onmessage = e => {
        // A sign of life as the keepalive is, which may wait behind a file.
        if (link.heard) link.heard = Date.now();
        if (this.#links.get(peer) === link) this.#emit('data', { peer, data: e.data });
      };
    } else if (channel.label === 'chat') {
      link.chat = channel;
      const open = () => {
        link.heard = Date.now();
        // A trial's is told when it is taken.
        if (this.#links.get(peer) !== link) return;
        link.wasUp = true;
        this.#tries.delete(peer);
        this.#relay.opened(peer);
        this.#emit('open', { peer });
      };
      channel.onmessage = e => {
        link.heard = Date.now();
        if (e.data === GO && this.#trials.get(peer) === link) this.#adopt(peer);
        // The link that was left says nothing more.
        else if (e.data !== KEEPALIVE && this.#links.get(peer) === link) this.#emit('text', { peer, text: e.data });
      };
      if (channel.readyState === 'open') open();
      else channel.onopen = open;
    }
  }

  #tick() {
    const now = Date.now();
    for (const [, link] of [...this.#links, ...this.#trials]) {
      if (link.chat?.readyState !== 'open' || now - (link.said ?? 0) < KEEPALIVE_MS) continue;
      link.said = now;
      link.chat.send(KEEPALIVE);
    }
    for (const [peer, link] of [...this.#links]) {
      if (link.heard ? now - link.heard >= DEAD_MS : this.#overdue(peer, link, now - link.made)) this.#failed(peer, link);
      else if ((link.offers ? this.#can.has(peer) : this.#can.get(peer) === APP) && this.#onRelayNow(peer) && this.#relay.due(peer, link.offers)) this.#tryDirect(peer, link.offers);
    }
    for (const [peer, at] of [...this.#asked]) if (now - at >= TRIAL_OPEN_MS) this.#notCome(peer);
    for (const [peer, trial] of [...this.#trials]) this.#lookAt(peer, trial, now);
  }

  /** Whether a link with `peer` that is not open `ms` after it was made is given up. */
  #overdue(peer, link, ms) {
    if (link.relayed) return ms >= RELAYED_MS;
    // Then over the relay alone, theirs as well: their network may let nothing else out.
    if (link.both) return ms >= BOTH_MS;
    const [login, direct] = this.#can.has(peer) && !this.#relay.failed(peer) ? [0, HEAD_START_MS] : [LOGIN_MS, DIRECT_MS];
    return ms >= OPEN_MS || (ms >= login && this.#relay.here && ms >= direct);
  }

  /** The link with `peer` did not come up, or broke: made anew, by another way if need be. */
  async #failed(peer, link) {
    if (link.failing) return;
    link.failing = true;
    // Asked for early, so it is here when it is needed.
    this.#relay.ask();
    const { wasUp } = link;
    let over = false;
    if (wasUp) over = this.#relay.broke(peer, link.relayed) && await this.#relay.ready();
    // One that never opened over the relay: directly again.
    else if (link.relayed) this.#goVia(peer, false);
    else {
      over = await this.#relay.ready();
      if (!over) this.#relay.noWay(peer);
    }
    if (!wasUp && !over) over = await this.#pause(peer, link);
    if (this.#links.get(peer) !== link) return;
    link.failing = false;
    // Opened after all.
    if (!wasUp && link.wasUp) return;
    if (over) this.#goVia(peer, true);
    // The app makes its link anew at once for this; asked for one ("again") it may say its own is too new.
    if (over && !wasUp && this.#can.get(peer) === APP) this.#remake(peer);
    else this.#anew(peer, link);
    this.#emit('path', { peer });
  }

  /** Waits before the next try of a pair whose links do not open. True: the relay is here meanwhile, and the next one goes over it. */
  async #pause(peer, link) {
    const tries = (this.#tries.get(peer) ?? 0) + 1;
    this.#tries.set(peer, tries);
    const until = Date.now() + retryWait(tries);
    while (Date.now() < until && this.#links.get(peer) === link && !link.wasUp && !link.asked && this.#tries.get(peer) === tries) {
      await sleep(500);
      if (!link.relayed && this.#relay.here) return true;
    }
    return false;
  }

  /** The next link with `peer` goes over the relay, or not; the other side is told. */
  #goVia(peer, on) {
    this.#relay.go(peer, on);
    this.#say(peer, 'relay', on ? '1' : '0');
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
    this.#dropTrial(peer);
    const link = this.#links.get(peer);
    if (!link) return;
    this.#dropOld(peer);
    this.#links.delete(peer);
    link.pc.close();
    if (link.chat) this.#emit('closed', { peer });
  }

  // The relay

  /** The server's rules now, with a login if it gave one. */
  #told(rules, login) {
    const worse = this.#relay.told(rules, login);
    const on = [...this.#links].filter(([, link]) => link.relayed);
    if (worse && on.length) this.#emit('relay-level', rules.level);
    for (const [peer, link] of on) {
      // Nothing may go through any more: the links on it leave it.
      if (!this.#relay.allow) this.#failed(peer, link);
      else this.#emit('path', { peer });
    }
    this.#feed();
  }

  #onRelayNow(peer) {
    const link = this.#links.get(peer);
    return Boolean(link?.relayed && !link.failing && link.chat?.readyState === 'open');
  }

  /**
   * A try for a direct link beside the relay's. The offering side makes it (`offers`); an app that
   * offers starts by itself only much later, and makes one at once for an empty offer of ours: it
   * then sends its own.
   */
  #tryDirect(peer, offers) {
    if (!offers) {
      this.#asked.set(peer, Date.now());
      return this.#say(peer, 'x-offer', '');
    }
    this.#say(peer, 'x-try');
    const trial = this.#build(peer, this.#trials, 'x-');
    trial.judged = true;
    this.#step(peer, trial, () => this.#offer(peer, trial));
  }

  /** The link asked for did not come. */
  #notCome(peer) {
    if (this.#asked.delete(peer)) this.#relay.tried(peer, false);
  }

  /** `payload` of a trial's message ("x-" taken off). */
  #takeTrial(peer, kind, payload) {
    if (kind === 'can') return this.#can.set(peer, payload);
    const trial = this.#trials.get(peer);
    if (kind === 'try' || kind === 'offer') {
      if (!this.#onRelayNow(peer)) return this.#say(peer, 'x-end');
      if (kind === 'try' || !payload) return;
      const ours = this.#asked.delete(peer);
      this.#dropTrial(peer);
      const made = this.#build(peer, this.#trials, 'x-');
      made.judged = ours;
      this.#step(peer, made, () => this.#describe(peer, made, kind, payload));
    } else if (!trial) {
      // Given up here already, or not made there.
      if (kind === 'end') this.#notCome(peer);
    } else if (kind === 'answer') this.#step(peer, trial, () => this.#describe(peer, trial, kind, payload));
    else if (kind === 'ice') this.#candidate(peer, trial, payload);
    else if (kind === 'end') this.#dropTrial(peer);
  }

  #lookAt(peer, trial, now) {
    // Who did not start it lets go of one that was not taken by then.
    if (!trial.judged) return now - trial.made >= TRIAL_MS && this.#dropTrial(peer);
    if (!this.#onRelayNow(peer)) return this.#giveUp(peer);
    const good = trial.chat?.readyState === 'open' && now - trial.heard < KEEPALIVE_MS * 2;
    if (good) {
      trial.since ??= now;
      if (now - trial.since >= SETTLE_MS && this.#adopt(peer)) this.#links.get(peer).chat.send(GO);
    } else if (trial.since || now - trial.made >= TRIAL_OPEN_MS) this.#giveUp(peer);
  }

  #giveUp(peer) {
    this.#dropTrial(peer);
    this.#say(peer, 'x-end');
  }

  #dropTrial(peer) {
    this.#notCome(peer);
    const trial = this.#trials.get(peer);
    if (!trial) return;
    this.#trials.delete(peer);
    trial.pc.close();
    this.#relay.tried(peer, false);
  }

  /** The trial becomes the pair's link; the relay's goes once the voice has moved. */
  #adopt(peer) {
    const link = this.#trials.get(peer), old = this.#links.get(peer);
    if (!this.#onRelayNow(peer) || link?.chat?.readyState !== 'open') return false;
    this.#trials.delete(peer);
    this.#links.set(peer, link);
    this.#relay.tried(peer, true);
    [link.wasUp, link.heard] = [true, Date.now()];
    this.#old.set(peer, { link: old, timer: setTimeout(() => this.#unproven(peer, link), PROOF_MS) });
    // Told once this is over: our word (`GO`) goes before the chat's.
    queueMicrotask(() => {
      if (this.#links.get(peer) !== link) return;
      this.#emit('closed', { peer, moved: true });
      this.#emit('open', { peer, moved: true });
      this.#emit('path', { peer });
    });
    return true;
  }

  #unproven(peer, link) {
    this.#dropOld(peer);
    if (this.#links.get(peer) === link) this.#failed(peer, Object.assign(link, { heard: 0 }));
  }

  #dropOld(peer) {
    const old = this.#old.get(peer);
    if (!old) return;
    clearTimeout(old.timer);
    this.#old.delete(peer);
    old.link.pc.close();
    this.#emit('path', { peer });
  }
}

/** Has `sender` encode as `stream` says: its format, size, frames and bitrate. */
async function setEncoding(sender, { video, height, fps, kbit, held }) {
  const said = sender.getParameters(), [encoding] = said.encodings ?? [];
  if (!encoding) return;
  const { width: w = 0, height: h = 0 } = video.getSettings();
  // The size is that of the shorter side: a phone held upright sends an upright picture.
  Object.assign(encoding, { active: !held, maxBitrate: kbit * 1000, maxFramerate: fps, scaleResolutionDownBy: Math.max(1, Math.min(w, h) / height) });
  const codec = FORMATS.map(name => said.codecs?.find(c => c.mimeType.toLowerCase() === `video/${name.toLowerCase()}`)).find(Boolean);
  try { await sender.setParameters(codec ? withCodec(said, codec) : said); } catch (error) {
    if (!codec) throw error;
    // A browser that knows no choice of it: then the first format both sides named.
    const plain = sender.getParameters();
    delete encoding.codec;
    Object.assign(plain.encodings[0], encoding);
    await sender.setParameters(plain);
  }
}

const withCodec = (said, codec) => {
  said.encodings[0].codec = codec;
  return said;
};
