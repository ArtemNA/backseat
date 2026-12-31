// The app's screens: the list of rooms and private chats, a room (its chat, the stream over it),
// a private chat, voice, members, settings. On a phone one at a time; where there is room, the
// list stays beside the room, and a watched stream beside the room's chat (app.css). A computer's
// screens are laid out in desktop.js.

import { desktop, face as namedFace, startsGroup } from './desktop.js';
import { face as keyFace, h, icon, iconButton, initials, linked, offMarks, part } from './dom.js';
import { byOwner, maybeHere, persons, takesPassword } from './backseat.js';
import { atHand, awaySince, Still } from './idle.js';
import { minutes } from './times.js';
import { Camera, Card } from './camera.js';
import { Screen } from './screen.js';
import { parseQuality } from './stream.js';
import { isIos } from './install.js';
import { MIN_PASSWORD } from './make.js';
import { askPassword, community, newRoom, passwordField, refusal } from './newroom.js';
import { OFFICIAL, hostOf, official } from './servers.js';
import { inviteLink, isCode, newSecret, readInvite, takeInvite } from './invite.js';
import { BUILD, VERSION } from './build.js';
import { keyOf } from './files.js';
import * as kept from './kept.js';
import { writeProfile } from './profile.js';
import { clipType, isAuto, isPicture, mayCome, pictureType, small } from './picture.js';
import { ALL, subscribe, subscription, toAsk, unsubscribe } from './push.js';
import { Loudness } from './loudness.js';
import { StreamLog } from './streamlog.js';
import { STRINGS, textsFor } from './strings.js';
import { Flow } from './watch.js';
import { scan } from './qr.js';
import { backSwipe } from './swipe.js';
import { ownTaps } from './touch.js';
import { noZoom, seen as inSightOf } from './zoom.js';

const PAGE = 50;
const LEVEL_MS = 400;
/** Whether this person is away, and for how long the others are, is looked at this often. */
const AWAY_MS = 15_000;
/** The loudness (0 to 1) from which someone is shown as talking. */
const TALKING = 0.01;
const TAIL_MS = 200;
/** The small stream: its width at most, its place from the edges, how long it goes to them (rooms.css). */
const MINI = 188, GAP = 10, MOVE_MS = 260;
/** As long as the page takes to its place once the finger lets it go (`.settles`, rooms.css). */
const SETTLE_MS = 200;
const BANNER_MS = 9000;
/** So much less to see is a keyboard, not a browser's bar. */
const KEYBOARD = 120;
const TOAST_MS = 5000;
/** A person who put off saving the profile's file is asked again after so long. */
const GUARD_MS = 7 * 24 * 3600_000;
/** A finger that went so far down (or up) means it. */
const DRAG = 60;
/**
 * Where the list of who is in voice goes, so that nothing of the stream is behind it: 'below' the
 * picture or 'beside' it. `tall`: an upright picture; `upright`: so is the phone.
 */
export const listPlace = ({ full, tall, upright, wide, lying }) => wide || lying || (full && !(tall && upright)) ? 'beside' : 'below';

/** Who is in voice in `place`; `own`, us, first: {name, key, mic, sound, time}, null while we are not. */
export const voiceList = (place, own) => [...own ? [{ id: null, own: true, ...own }] : [],
  ...[...place.voice.members].map(([id, s]) => ({ id, ...s, name: place.room.peers.get(id)?.name ?? '', key: place.known.get(id)?.key ?? null, trusted: place.known.get(id)?.trusted ?? false }))];

/** Lines of the chat over a full screen, and how long each stays. */
const OVER = 3;
/** Lower than this there is room for one line less. */
const LOW = 350;
const NAME_MAX = 32, TITLE_MAX = 48;
const OWN = 'own', AUTO = 'auto', BEST = '1080p60 8000', LIGHT = '720p30 2000';
const QUALITIES = { [OWN]: null, [BEST]: '1080p60', '720p60 4000': '720p60', [LIGHT]: '720p30' };
/** The bitrates to choose from: some of those the app has ready (`KBIT_PRESETS`, crates/media/src/config.rs). */
const KBITS = [2000, 4000, 8000, 12000, 20000];
const BIGGEST = '1440p60';
/** What our own stream may be at best: more heats a phone, which encodes it for each viewer apart. */
const OWN_SIZES = { '720p30': '720p', '1080p30': '1080p' }, OWN_KBITS = [2000, 4000, 8000], OWN_USUAL = '720p30 4000';
/** The same for a computer's screen. */
const SCREEN_SIZES = { '720p30': '720p', '1080p30': '1080p', '1080p60': '1080p60' }, SCREEN_KBITS = [4000, 8000, 12000, 20000], SCREEN_USUAL = '1080p30 8000';
/** How often a stream that uses the server's traffic is looked after. */
const STILL_MS = 5000;
export const THEMES = ['dusk', 'slate', 'graphite', 'mocha', 'discord'];
export const DEFAULTS = { showAway: true, suppress: true, quality: AUTO, kbit: null, mobile: LIGHT, overServer: null, lockText: true, theme: 'dusk', hold: false, voiceLoud: 100, streamLoud: 100, pictures: {}, own: OWN_USUAL, screen: SCREEN_USUAL, facing: 'environment' };

const FILES_MAX = 10;
/** The source code: the license wants it to be easy to find. */
const SOURCE = 'https://github.com/ArtemNA/backseat';
/**
 * The biggest file an iPhone saves: its share sheet, the only way out of an installed page,
 * first takes the whole file into the page's memory, twice (WebKit's ShareDataReader), and a
 * page that takes too much is ended.
 */
const SAVE_MAX = 150 * 1024 * 1024;

/** A file's name with nothing in it that hides what it is (a turned-round ending) or leaves its folder. */
export const plainName = name => name.replace(/[\p{Cc}\p{Cf}\u2028\u2029]/gu, '').replace(/[\\/:*?"<>|]/g, '_').trim() || 'file';

/** What may be done with a file here: `get` it at all, `save` it, `clip` (its type) to play. */
export function fits({ name, size }, ios) {
  const save = !ios || size <= SAVE_MAX, clip = clipType(name);
  return { get: save || clip !== null, save, clip };
}

/** What is said under our messages of `all`, by id: each one nobody else has yet says so (the last
 *  one why, too), and only the last one that it came. `app`: `me`, `delivered`, `onOurDevice`. */
export function sentStates(all, app) {
  const mine = all.filter(m => m.author === app.me);
  return Object.fromEntries(mine.map((m, i) => {
    const last = i === mine.length - 1;
    if (app.delivered(m.id) > 0) return [m.id, last && 'delivered'];
    return [m.id, !last ? 'not' : app.onOurDevice(m.id) ? 'ours' : 'waiting'];
  }).filter(([, state]) => state));
}

const mobileKnown = () => navigator.connection?.type !== undefined;

const [sizeOf, kbitOf] = [q => q.split(' ')[0], q => Number(q.split(' ')[1])];

/** What a stream over the server may have, `kbit` at most: {sizes: the best first (each as in QUALITIES), kbits}; at least one of each. */
export function smallOnes(kbit) {
  const sizes = Object.keys(QUALITIES).filter(q => q !== OWN && kbitOf(q) <= kbit), kbits = KBITS.filter(k => k <= kbit);
  return { sizes: sizes.length ? sizes : [`720p30 ${kbit}`], kbits: kbits.length ? kbits : [kbit] };
}

/**
 * What to ask of a streamer; null: their own quality. `kbit`: the bitrate chosen; null: the size's
 * own. `small`: over the server, by its rules (`Relay.small`).
 */
export function wanted({ quality, kbit = null, mobile, overServer }, onMobile, small = null) {
  if (small) {
    const { sizes, kbits } = smallOnes(small.kbit);
    return overServer && sizes.some(q => sizeOf(q) === sizeOf(overServer)) && kbits.includes(kbitOf(overServer)) ? overServer : sizes[0];
  }
  const sparing = quality === AUTO && onMobile, one = quality === AUTO ? onMobile ? mobile : BEST : quality;
  if (kbit === null) return one === OWN ? null : one;
  // The streamer never sends more than their own: the biggest size there is stands for theirs.
  if (one === OWN) return `${BIGGEST} ${kbit}`;
  // What was chosen for mobile data is not made heavier by a choice for any network.
  return `${sizeOf(one)} ${sparing ? Math.min(kbit, kbitOf(one)) : kbit}`;
}

/**
 * Shows `app` (a `Backseat`) in `root`. `updates`: the `Update`, or null. `engine`: the loaded pkg/chat_web.js; `settings`: as
 * `DEFAULTS`; `lang`; `signIn()`: leaves the app for the camera.
 * `computer`: a Mac or Linux; `installing`: whether and how the page is installed (`install.js`);
 * `inviting`: says `came` when an invite was kept (`takeInvites`).
 */
export function showApp(root, app, { engine, settings, lang, updates, signIn, signal, computer = false, installing, inviting }) {
  const text = textsFor(lang, computer).ui;
  const face = computer ? namedFace : keyFace;
  /** A computer's own screens (desktop.js); null on a phone or a tablet. */
  let pc = null;
  const clock = new Intl.DateTimeFormat(lang, { hour: '2-digit', minute: '2-digit' });
  const day = new Intl.DateTimeFormat(lang, { weekday: 'short', day: 'numeric', month: 'long' });
  const drafts = new Map();
  /** The best our own stream may be, as chosen. */
  const [ownSizes, ownKbits, ownKey] = computer ? [SCREEN_SIZES, SCREEN_KBITS, 'screen'] : [OWN_SIZES, OWN_KBITS, 'own'];
  const ownMost = () => parseQuality(settings[ownKey]) ?? parseQuality(DEFAULTS[ownKey]);
  /** Chat to the files picked for its next message. */
  const picked = new Map();
  const ios = isIos({ ua: navigator.userAgent, touchPoints: navigator.maxTouchPoints });
  /** Where we are: {screen, place, conv}. */
  let at = { screen: 'home' };
  /** The page while a finger moves it back, and until it is still. */
  let slide = null;
  let screen = null, full = false, lines = true, controls = true, streamSound = true, push = null;
  /** The button to talk is held: nothing is drawn over it, or the phone would not tell when it is let go. */
  let holding = false;
  const talking = new Set();

  // ---- Going between screens; the phone's own "back" goes too.

  /** The screens on the way here as they were left, each with where it was scrolled to: a swipe back shows the last. */
  const passed = [];
  const show = to => {
    if (!SCREENS[to.screen]) to = { screen: 'home' };
    if (screen && trail().length > here.length) passed[here.length - 1] = { node: screen, scrolled: [...screen.querySelectorAll('*')].filter(e => e.scrollTop).map(e => [e, e.scrollTop]) };
    here = trail();
    passed.length = Math.min(passed.length, here.length - 1);
    sheet?.close();
    full = to.screen === 'room' && (full || (fullAgain && to.place === app.watching?.place));
    fullAgain = false;
    if (to.conv !== aside) aside = null;
    writing = null;
    at = to;
    root.dataset.screen = at.screen;
    pc?.moved();
    if (pc && at.place) kept.set({ lastRoom: at.conv }).catch(() => {});
    app.view(at.conv ?? null);
    screen = SCREENS[at.screen]();
    main.replaceChildren(screen);
    update();
    // After the stream has its new place: it goes there from where the finger left it.
    queueMicrotask(() => slide?.over());
  };
  // The browser keeps the way here from the list, `trail`, with each step. On an iPhone all in one:
  // it has no "back" button, and with steps to go between it turns the page itself at a swipe
  // from the edge. There the buttons on the screen lead back.
  const keep = (trail, on = true) => on && !ios ? history.pushState({ trail }, '') : history.replaceState({ trail }, '');
  const step = ({ screen, place, conv }) => ({ screen, room: place && { server: place.saved.server, room: place.saved.room }, conv });
  const trail = () => history.state?.trail ?? [{ screen: 'home' }];
  const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
  /** The way we are going back to; until the browser is there `trail` is of where we were, and nothing else goes. */
  let going = null;
  /** The way to what is shown, whatever the browser has gone to meanwhile. */
  let here = trail();
  const goBack = n => {
    if (going) return;
    const to = going = trail().slice(0, -n);
    if (ios) return arrive();
    history.go(-n);
    // The browser had nowhere to go, or went elsewhere: the screen goes all the same.
    setTimeout(() => { if (going === to) arrive(); }, 1000);
  };
  /** To a screen on the way here: back to it. `over`: in place of all but the list. */
  const go = (to, over = false) => {
    if (going) return;
    const [way, next] = [trail(), step(to)];
    const there = way.findIndex(s => same(s, next));
    if (there >= 0) return there < way.length - 1 ? goBack(way.length - 1 - there) : show(to);
    if (over && way.length > 1) keep([way[0], next], false);
    else keep([...way, next]);
    show(to);
  };
  const back = () => trail().length > 1 ? goBack(1) : show({ screen: 'home' });
  const arrive = () => {
    keep(going, false);
    going = null;
    open();
  };
  /** The browser has gone to another of our steps. */
  const restore = () => {
    if (going) return arrive();
    // Forward, by a swipe: to what was closed. We stay, and that step is this screen from now on.
    if (trail().length > here.length) return keep(here, false);
    const over = [...root.querySelectorAll('dialog[open]')].at(-1);
    if (over || full) {
      // "Back" closes what lies over the screen first, and never the stream.
      keep(here);
      return over ? over.close() : setFull(false);
    }
    open();
  };
  const open = () => {
    const { screen, room, conv } = trail().at(-1);
    const place = room && app.places.find(p => p.saved.server === room.server && p.saved.room === room.room);
    show(room && !place ? { screen: 'home' } : { screen, place, conv });
  };
  const goRoom = (place, over) => go({ screen: 'room', place, conv: place.conv }, over);
  const goPrivate = (conv, over) => go({ screen: 'private', conv }, over);
  /** A notification's chat or room (its tag, pushed.js). */
  const goTag = tag => {
    const place = app.places.find(p => tag === p.conv || tag.startsWith(`${p.conv} `));
    if (place) goRoom(place);
    else if (app.other(tag)) goPrivate(tag);
  };

  // ---- Small things

  const toasts = h('div', { class: 'toasts', role: 'status' });
  const toast = (said, label, act) => {
    const one = h('div', { class: 'toast' }, said, label && h('button', { type: 'button', onclick: () => { one.remove(); act(); } }, label));
    toasts.replaceChildren(one);
    setTimeout(() => one.remove(), TOAST_MS);
  };
  const ask = (said, act, no = text.cancel, refuse = () => {}) => {
    const box = h('dialog', { class: 'ask', onclose: () => box.remove() }, h('p', {}, said),
      h('div', { class: 'choices' }, h('button', { type: 'button', class: 'plain', onclick: () => { box.close(); refuse(); } }, no), h('button', { type: 'button', class: 'main', onclick: () => { box.close(); act(); } }, text.yes)));
    root.append(box);
    box.showModal();
    return box;
  };
  /** Voice and watching are on one of our devices at a time: said before the other one loses them. */
  const takeOver = act => app.elsewhere ? ask(text.takeOver[app.elsewhere], act, text.no) : act();
  const setSettings = change => {
    Object.assign(settings, change);
    kept.set({ settings: { ...settings } }).catch(() => toast(text.notKept));
    update();
  };
  const copy = async said => {
    try { await navigator.clipboard.writeText(said); toast(text.copied); } catch { toast(said); }
  };
  /** How many messages wait in the other chats. */
  const elsewhere = () => Object.entries(app.unread).reduce((n, [conv, more]) => n + (conv === at.conv ? 0 : more), 0);
  const top = (title, sub, ...acts) => h('header', { class: 'top' }, iconButton('back', text.back, back, 'back'), at.conv && badge(elsewhere()), h('div', { class: 'titles' }, h('h1', {}, title), sub && h('div', { class: 'sub' }, sub)), ...acts.filter(Boolean));
  const badge = n => n > 0 && h('span', { class: 'badge', 'aria-label': text.unread(n) }, n > 99 ? '99+' : n);
  const square = label => h('span', { class: 'square', 'aria-hidden': 'true' }, initials(label));

  // ---- Voice and the stream: what is heard and seen

  const voices = new Map();
  const video = h('video', { playsinline: true, autoplay: true });
  const playAll = () => {
    for (const { sound } of voices.values()) sound.play().catch(() => {});
    if (video.srcObject) playStream();
  };
  const loudness = new Loudness();
  /** The stream's sound when it is not the video's: `apart` (`heal`), or an iPhone has to play it quieter. */
  const alone = new Audio();
  let apart = false;
  /** The phone would not play `alone` outside a tap: tried again in the next one. */
  let refused = false;
  /** What comes of the watched stream: counted by `flow`, now `flowing`, and shown in the open panel (`openQuality`). */
  let flow = null, flowing = null, numbers = null;
  let streamLog = null, shownFrames = 0, firstOf = 0, rung = 0, dark = 0, before = { decoded: 0, shown: 0, at: 0 };
  const countFrames = () => video.requestVideoFrameCallback?.(() => { if (shownFrames++ === firstOf) { streamLog?.say('first picture'); update(); } countFrames(); });
  countFrames();
  for (const type of ['loadedmetadata', 'playing', 'pause', 'waiting', 'stalled', 'suspend', 'emptied', 'resize', 'error']) video.addEventListener(type, () => streamLog?.say(`video: ${type}`));
  video.addEventListener('resize', () => update());
  let seen = [];
  const playStream = () => {
    const loud = settings.streamLoud / 100, beside = apart || (!loudness.own && loud < 1);
    video.muted = !streamSound || !loud || beside;
    if (loudness.own) video.volume = loud;
    alone.muted = !streamSound || !loud;
    loudness.set(alone, beside ? seen.filter(t => t.kind === 'audio') : [], loud);
    if (alone.srcObject) {
      alone.play().then(() => { refused = false; }, error => {
        streamLog?.say(`sound: ${error.name}`);
        refused = error.name === 'NotAllowedError';
      });
    }
    video.play().then(() => streamLog?.say('play: done'), error => {
      streamLog?.say(`play: ${error.name}${video.muted ? ', muted' : ''}`);
      if (error.name !== 'NotAllowedError' || video.muted) return;
      // The phone wants a tap for sound: the picture goes without it until one.
      streamSound = false;
      video.muted = true;
      video.play().catch(error => streamLog?.say(`play muted: ${error.name}`));
      update();
    });
  };
  const hear = () => {
    const place = app.speaking;
    const now = new Map((place?.voice.heard ?? []).flatMap(peer => place.links.voices(peer)).map(track => [track.id, track]));
    for (const [id, one] of voices) if (now.get(id) !== one.track) { loudness.drop(one.sound); one.sound.srcObject = null; voices.delete(id); }
    for (const [id, track] of now) {
      if (voices.has(id)) continue;
      voices.set(id, { track, sound: new Audio() });
    }
    for (const { track, sound } of voices.values()) {
      sound.muted = !app.sound || !settings.voiceLoud;
      loudness.set(sound, [track], settings.voiceLoud / 100);
    }
  };
  const see = () => {
    const tracks = app.stream;
    if (tracks.length === seen.length && tracks.every((t, i) => t === seen[i])) return;
    seen = tracks;
    streamLog?.say(`tracks: ${tracks.map(t => `${t.kind}${t.muted ? ' muted' : ''}`).join(', ') || 'none'}`);
    apart = false;
    rung = 0;
    video.srcObject = tracks.length ? new MediaStream(tracks) : null;
    if (tracks.length) playStream();
    else loudness.set(alone, [], 1);
    // An iPhone shows nothing of tracks it was given empty: given anew as soon as something comes, not once `heal` sees it.
    const from = shownFrames;
    tracks.find(t => t.kind === 'video' && t.muted)?.addEventListener('unmute', () => {
      if (seen !== tracks) return;
      streamLog?.say('first packets');
      if (apart || shownFrames > from) return;
      video.srcObject = new MediaStream(tracks);
      playStream();
    }, { once: true });
  };
  /**
   * An iPhone may decode a stream and show nothing of it: the element was given tracks with nothing
   * in them yet, or its `play` was broken off. Then: played again, given the tracks anew, given the
   * picture alone (the sound in an element of its own).
   */
  const LADDER = ['play again', 'the tracks anew', 'the picture alone'];
  const heal = decoded => {
    const now = { decoded, shown: shownFrames, at: video.currentTime };
    const shows = video.videoWidth > 0 && !video.paused && (video.requestVideoFrameCallback ? now.shown > before.shown : now.at > before.at);
    dark = decoded > before.decoded && !shows && !document.hidden ? dark + 1 : 0;
    before = now;
    // The first picture is waited for: helped at once.
    if (dark < (shownFrames > firstOf ? 2 : 1) || rung >= LADDER.length) return;
    dark = 0;
    streamLog.say(`not shown: ${LADDER[rung]}`);
    if (rung === 1) video.srcObject = new MediaStream(seen);
    if (rung === 2) {
      video.srcObject = new MediaStream(seen.filter(t => t.kind === 'video'));
      apart = true;
    }
    rung++;
    playStream();
  };
  setInterval(async () => {
    const { place, watch } = app.watching ?? {};
    if (!watch) { streamLog = flow = flowing = null; return; }
    const report = await place.links.stats(watch.streamer);
    if (!report || !streamLog || app.watching?.watch !== watch) return;
    const stats = [...report.values()];
    if (flow?.watch !== watch) flow = Object.assign(new Flow(), { watch });
    flowing = flow.look(stats);
    numbers?.update();
    streamLog.look({ heard: [`stream ${loudness.said(alone)}`, ...[...voices.values()].map(v => `voice ${loudness.said(v.sound)}`)], stats, sdp: place.links.descriptions(watch.streamer), video, track: seen.find(t => t.kind === 'video'), sound: seen.find(t => t.kind === 'audio'), presented: shownFrames });
    heal(stats.find(s => s.type === 'inbound-rtp' && s.kind === 'video')?.framesDecoded ?? 0);
  }, 1000);

  let awake = null, wanting = false;
  const keepAwake = async () => {
    const want = app.speaking !== null || app.watching !== null || app.live !== null || app.files.moving;
    if (!want) { awake?.release(); awake = null; }
    if (!want || document.hidden || wanting || (awake && !awake.released)) return;
    wanting = true;
    awake = await navigator.wakeLock?.request('screen').catch(() => null) ?? null;
    wanting = false;
  };

  const micAsked = () => ({ echoCancellation: true, autoGainControl: true, noiseSuppression: settings.suppress });
  const microphone = async () => heldMic((await navigator.mediaDevices.getUserMedia({ audio: micAsked() })).getAudioTracks()[0]);
  const heldMic = track => {
    // Taken by a call or another app: asked for again, once.
    track.addEventListener('ended', () => { if (app.track === track) newMic(); });
    return track;
  };
  /** Another track of the microphone in its place, for voice and our stream. */
  const newMic = () => microphone().then(t => app.setTrack(t), () => toast(text.noMic));
  let joining = false;
  const joinVoice = place => takeOver(() => enterVoice(place));
  const enterVoice = async place => {
    if (joining) return;
    if (settings.voiceLoud < 100) loudness.ready();
    joining = true;
    try { app.joinVoice(place, app.track ?? await microphone()); } catch (error) {
      console.warn('voice:', error);
      toast(text.noMic);
    } finally { joining = false; }
  };
  const watch = (place, streamer) => takeOver(() => startWatching(place, streamer));
  const startWatching = (place, streamer) => {
    streamSound = controls = true;
    streamLog = new StreamLog();
    firstOf = shownFrames;
    if (settings.streamLoud < 100) loudness.ready(alone);
    [rung, dark, before] = [0, 0, { decoded: 0, shown: shownFrames, at: 0 }];
    app.watch(place, streamer, () => wanted(settings, navigator.connection?.type === 'cellular', place.links.small(streamer)));
    corner = null;
    pc?.setOnly(false);
    if (at.screen !== 'room' || at.place !== place) goRoom(place);
    if (lying.matches) setFull(turned = true);
    // In the tap, or the phone gives no sound; and with the element on the screen already.
    stage.update();
    see();
  };
  /** A phone on its side, and whether that is why the stream has the whole screen: upright again, it gives it back. */
  const lying = matchMedia(computer ? 'not all' : '(orientation: landscape) and (max-height: 499px)');
  let turned = false;
  lying.addEventListener('change', () => {
    if (lying.matches) {
      if (mode() === 'full') turned = true;
      else if (mode() === 'room') setFull(turned = true);
    } else if (turned) setFull(false);
  });
  /** `whole`: the computer's screen, or only the window. */
  const setFull = (on, whole = true) => {
    full = on;
    controls = true;
    if (!on) turned = false;
    if (!on) written();
    if (on && whole) {
      root.requestFullscreen?.({ navigationUI: 'hide' }).then(lockWide).catch(() => {});
    } else if (document.fullscreenElement) document.exitFullscreen();
    update();
  };
  /** An iPhone turns nothing: there the picture is turned (app.css). */
  const lockWide = () => tall() ? undefined : globalThis.screen.orientation?.lock?.('landscape').catch(() => {});
  document.addEventListener('fullscreenchange', () => { if (!document.fullscreenElement && full) setFull(false); });

  // ---- The list

  /** How many are in voice in `place`, us too. */
  const inVoice = place => place ? place.voice.members.size + (app.speaking === place ? 1 : 0) : 0;
  /** The server of the room, when it is not Backseat's own; else null. */
  const from = place => official(place.saved.server) ? null : hostOf(place.saved.server);
  /** How long since `at` (ms), in words; null: not known. */
  const lasting = at => at === null ? null : text.lasts(minutes(at));
  const saidIn = m => m.text.trim() || m.embeds?.[0]?.title || text.file;
  const lastLine = m => {
    if (!m) return text.empty;
    return `${m.author === app.me ? text.you : app.name(m.author)}: ${saidIn(m)}`;
  };
  const roomRow = place => {
    const live = app.members(place).filter(m => m.streaming).map(m => m.name);
    const last = app.history(place.conv, { limit: 1 })[0];
    return { label: place.label, from: from(place), live, inVoice: inVoice(place), state: place.state, unread: app.unread[place.conv] ?? 0, here: at.place === place, last: last ? lastLine(last) : app.headcount(place) > 1 ? text.here(app.headcount(place)) : text.nobody };
  };
  const row = (picture, name, said, { unread, here, act }) => h('button', { type: 'button', class: `row${here ? ' here' : ''}${unread ? ' new' : ''}`, onclick: act }, picture, h('span', { class: 'lines' }, h('span', { class: 'name' }, name), h('span', { class: 'said' }, said)), badge(unread));
  const roomSaid = r => r.live.length || r.inVoice ? [
    ...r.live.map(name => h('span', { class: 'live' }, text.live(name))),
    r.inVoice > 0 && h('span', { class: 'voiced' }, icon('head', 16), r.inVoice),
  ].filter(Boolean) : { joining: text.joining, lost: text.lost, refused: text.refused, shut: text.newRoom.locked }[r.state] ?? r.last;
  const rows = part('div', { class: 'rows' }, () => ({ rooms: app.places.map(roomRow), privates: app.privates().map(p => ({ ...p, last: p.last && p.last.author !== app.me ? saidIn(p.last) : lastLine(p.last), here: at.conv === p.conv })) }), ({ rooms, privates }) => [
    h('h2', {}, text.rooms),
    ...rooms.map((r, i) => row(square(r.label), r.from ? [r.label, ' ', community(r.from, text.newRoom, 14)] : r.label, roomSaid(r), { ...r, act: () => goRoom(app.places[i], true) })),
    !rooms.length && h('p', { class: 'quiet' }, text.noRooms),
    privates.length > 0 && h('h2', {}, text.privates),
    ...privates.map(p => row(h('span', { class: `who${p.away !== null ? ' away' : p.online ? ' online' : ''}` }, face(p.name, p.key, 48)), p.name, p.last, { ...p, act: () => goPrivate(p.conv, true) })),
  ]);
  const list = h('nav', { class: 'list', 'aria-label': text.rooms },
    h('header', { class: 'home' }, h('div', { class: 'brand' }, 'Backseat'), iconButton('search', text.search, () => go({ screen: 'search' })), iconButton('plus', text.add, () => go({ screen: 'add' }))),
    rows);

  const micButton = more => app.mic ? iconButton('mic', text.turnMicOff, () => app.setMic(false), more) : iconButton('micoff', text.turnMicOn, () => app.setMic(true), `${more} bad`);
  /** Held to talk (the setting `hold`); with it the microphone itself is on. */
  const talkButton = more => {
    const button = h('button', { type: 'button', class: `talk ${more}`, 'aria-label': text.holdToTalk, onpointerdown: e => { e.preventDefault(); talk(true); }, oncontextmenu: e => e.preventDefault(),
      onkeydown: e => { if (e.key === ' ' && !e.repeat) { e.preventDefault(); talk(true); } }, onkeyup: e => { if (e.key === ' ') talk(false); } },
      icon('mic', more === 'round' ? 30 : 22), h('span', { class: 'let' }, text.holdToTalk), h('span', { class: 'held' }, text.heard));
    return button;
  };
  let letGo = 0;
  const talk = on => {
    if (on === holding) return;
    holding = on;
    root.classList.toggle('talking', on);
    clearTimeout(letGo);
    // The end of a word is said while the finger already goes up.
    if (on) app.talk(true);
    else letGo = setTimeout(() => app.talk(false), TAIL_MS);
    if (!on) update();
  };
  for (const type of ['pointerup', 'pointercancel', 'blur']) addEventListener(type, () => talk(false));
  document.addEventListener('visibilitychange', () => { if (document.hidden) talk(false); });
  const talkOrMic = (more = '') => settings.hold ? talkButton(more) : micButton(more === 'round' ? '' : more);
  /** The way to the list of who is in voice: how many, `said` under it. */
  const voiceButton = (n, said, act, more = '') => h('button', { type: 'button', class: `now to-list ${more}`, 'aria-haspopup': 'dialog', onclick: act }, h('span', { class: 'sign' }, icon('people', 20)), h('span', { class: 'both' }, h('strong', {}, text.nInVoice(n)), said), icon('next', 18));
  const joinButton = (place, said) => h('button', { type: 'button', class: 'main', 'aria-label': text.joinVoice, onclick: () => joinVoice(place) }, icon('head', 20), said);
  const bar = part('div', { class: 'bar' }, () => app.speaking ? { label: app.speaking.label, n: app.speaking.voice.members.size + 1, mic: app.mic, hold: settings.hold, relayed: [...app.speaking.voice.members.keys()].some(id => app.speaking.links.limits(id) !== null) }
    : at.screen === 'room' && at.place.state === 'in' ? { join: true, n: at.place.voice.members.size, time: lasting(at.place.times.anyone), at: at.place.conv } : null, now => now && [
    !now.join ? voiceButton(now.n, h('span', {}, now.relayed && icon('server', 13), part('span', { class: 'says' }, () => says(now), said => said)), () => openVoice(), 'ours')
      : now.n ? voiceButton(now.n, now.time && h('span', { class: 'time' }, now.time), () => openVoice(at.place)) : h('div', { class: 'now' }, h('span', {}, text.noVoice)),
    ...now.join ? [joinButton(at.place, now.n ? text.join : text.joinVoice)] : [talkOrMic(), iconButton('out', text.leaveVoice, () => leave(), 'red')],
  ]);
  const says = ({ label, n }) => {
    const one = [...talking].map(id => app.speaking?.room.peers.get(id)?.name).find(Boolean);
    return one ? text.speaksNow(one) : !app.mic ? text.micOff : `${label}, ${text.people(n)}`;
  };
  /** Not with the bar: drawn anew under a finger, a button loses its tap. */
  const showTalking = () => {
    bar.querySelector('.says')?.update();
    sheet?.speak?.();
    pc?.talking(talking);
  };

  // ---- Our own stream: the phone's camera, a computer's screen

  const canStream = Boolean(computer ? navigator.mediaDevices?.getDisplayMedia : navigator.mediaDevices?.getUserMedia);
  const source = computer ? new Screen({ most: ownMost() }) : new Camera({ facing: settings.facing, height: ownMost().height }), card = new Card();
  /** The window of our stream, which goes on without it. */
  let ownView = null;
  /** Paused by hand. A phone's is paused out of sight too: it takes the camera from the page then. */
  let ownPaused = false;
  const pauseOwn = () => {
    const pause = app.live !== null && (ownPaused || (!computer && document.hidden));
    if (!pause) card.hide();
    app.live?.stream.pause(pause ? card.show() : null);
    update();
  };
  source.addEventListener('track', ({ detail: { track } }) => {
    if (computer) app.setShown({ video: track, sound: source.sound });
    else app.live?.stream.setVideo(track);
    ownView?.shows();
  });
  source.addEventListener('sized', () => app.live?.stream.resized());
  source.addEventListener('lost', () => {
    if (computer) {
      endOwn();
      ownView?.close();
      return toast(text.screenGone);
    }
    ownPaused = true;
    pauseOwn();
    toast(text.cameraLost);
  });
  document.addEventListener('visibilitychange', async () => {
    if (computer || !source.track) return;
    if (app.live) pauseOwn();
    if (document.hidden) return;
    await source.wake();
    pauseOwn();
  }, { signal });
  const goOn = async on => {
    if (on && !computer && source.track.readyState !== 'live') await source.wake();
    ownPaused = !on || source.track?.readyState !== 'live';
    pauseOwn();
  };
  const endOwn = () => {
    app.endStream();
    source.close();
    card.close();
    ownPaused = false;
  };
  /** Our stream there ends with it, the camera or the screen too. */
  const removeRoom = place => {
    if (app.live === place) endOwn();
    return app.remove(place);
  };
  const watchersOf = place => {
    const names = state => place.stream.viewers.filter(v => v.state === state).map(v => place.room.peers.get(v.id)?.name).filter(Boolean).join(', ');
    return { live: names('live'), many: names('many'), relay: names('relay') };
  };
  const ownQuality = () => {
    const choice = part('div', { class: 'choice' }, () => settings[ownKey], own => {
      const [size, kbit] = [sizeOf(own), kbitOf(own)];
      const set = async (q, k) => {
        setSettings({ [ownKey]: `${q} ${k}` });
        choice.update();
        await source.resize(computer ? ownMost() : ownMost().height);
        app.live?.stream.setQuality(ownMost());
        update();
      };
      return [h('div', { class: 'caption' }, text.size),
        ...Object.entries(ownSizes).map(([q, said]) => h('button', { type: 'button', class: 'set', 'aria-pressed': String(q === size), onclick: () => set(q, kbit) }, h('span', { class: 'space' }, said), q === size && h('span', { class: 'dot' }))),
        h('div', { class: 'caption' }, text.bitrate),
        h('div', { class: 'kbits' }, ownKbits.map(k => h('button', { type: 'button', 'aria-pressed': String(k === kbit), onclick: () => set(size, k) }, String(k / 1000)))),
        h('p', { class: 'quiet' }, text.ownQuality)];
    });
    openSheet(text.quality, null, choice);
  };
  /** The browser's question what to show was closed with nothing picked. (A Mac that lets the browser record no screen says so too, with "system".) */
  const refusedByHand = error => computer && error.name === 'NotAllowedError' && !/system/i.test(error.message);
  /** Opens the window in a tap: to pick and look first, then to go live to `place`; while live, that stream's. */
  const openOwn = to => async () => {
    if (ownView) return;
    const place = app.live ?? to;
    const own = h('video', { playsinline: true, autoplay: true });
    own.muted = true;
    /** The microphone, until the stream has it. */
    let mic = null, heard = app.live ? app.streamHeard : app.elsewhere !== 'voice', ready = app.live !== null, picking = false;
    const isLive = () => app.live === place;
    const hasSound = () => isLive() ? app.streamHeard : heard && (computer ? source.sound : mic) !== null;
    const sound = async () => {
      const on = !hasSound();
      if (on && !computer && !app.track && !mic) {
        try { mic = await microphone(); } catch { return toast(text.noMic); }
        if (ownView !== box) return mic.stop();
      }
      heard = on;
      if (isLive()) {
        if (mic) app.setTrack(mic);
        mic = null;
        app.setStreamHeard(on);
      }
      box.update();
    };
    const start = () => {
      app.startStream(place, computer ? { video: source.track, sound: source.sound, heard } : { video: source.track, mic, heard }, ownMost());
      mic = null;
      pauseOwn();
    };
    /** Another screen or window in its place, or the first one; not picked: what there is stays. */
    const pick = async () => {
      if (picking) return;
      picking = true;
      try { await source.open(); } finally { picking = false; }
      // What was shown closed meanwhile, and the stream with it.
      if (!ownView && !app.live) source.close();
    };
    const pickAgain = () => pick().catch(error => { if (!refusedByHand(error)) toast(text.noScreen); }).finally(() => ownView?.update());
    const parts = [
      part('header', { class: 'top' }, () => ({ live: isLive(), time: isLive() && lasting(place.times.stream), names: watchersOf(place).live }), now => [
        !computer && iconButton('back', now.live ? text.minimise : text.back, () => box.close(), 'back'),
        h('div', { class: 'titles' }, h('h1', { class: now.live ? 'live' : '' }, now.live ? text.youLive : place.label), h('div', { class: 'sub' }, now.live ? [now.time, now.names ? text.watchers(now.names) : text.noWatchers].filter(Boolean).join(' \u00b7 ') : computer ? text.screenHint : text.cameraHint)),
        computer && iconButton('close', now.live ? text.minimise : text.close, () => box.close()),
      ]),
      h('div', { class: 'own' }, own, part('div', { class: 'waiting' }, () => !ready ? 'wait' : isLive() && ownPaused ? 'paused' : null, now => now && (now === 'wait' ? h('span', { class: 'spin' }) : h('p', { class: 'told' }, text.paused)))),
      part('div', { class: 'notes' }, () => isLive() && watchersOf(place), now => now && [now.many && h('p', {}, text.noRoomFor(now.many)), now.relay && h('p', {}, text.noRelay(now.relay))]),
      computer && part('div', { class: 'notes' }, () => ready && !source.sound, now => now && h('p', {}, text.noScreenSound)),
      part('div', { class: 'acts' }, () => ({ ready, live: isLive(), paused: ownPaused, voice: app.speaking !== null, mic: app.mic, hold: settings.hold, heard: hasSound(), silent: computer && !source.sound, own: settings[ownKey], lost: place.state !== 'in' }), now => [
        ...computer ? [
          h('button', { type: 'button', class: 'pill', disabled: !now.ready, onclick: pickAgain }, icon('screen', 16), text.pickAgain),
          !now.silent && iconButton(now.heard ? 'vol' : 'voloff', now.heard ? text.ownSoundOff : text.ownSoundOn, sound, now.heard ? 'dark' : 'dark bad'),
        ] : [
          iconButton('turn', text.flipCamera, async () => { await source.flip(); setSettings({ facing: source.facing }); ownView?.shows(); }, 'dark'),
          // In voice it is the microphone of both.
          now.voice ? talkOrMic('dark') : iconButton(now.heard ? 'mic' : 'micoff', now.heard ? text.ownSoundOff : text.ownSoundOn, sound, now.heard ? 'dark' : 'dark bad'),
        ],
        h('button', { type: 'button', class: 'pill', title: text.quality, onclick: ownQuality }, `${ownSizes[sizeOf(now.own)]} \u00b7 ${text.upTo(kbitOf(now.own) / 1000)}`),
        now.live && iconButton(now.paused ? 'play' : 'pause', now.paused ? text.goOn : text.pause, () => goOn(ownPaused), now.paused ? 'on' : 'dark'),
        now.live ? h('button', { type: 'button', class: 'main ends', onclick: () => { endOwn(); box.close(); } }, text.endStream)
          : h('button', { type: 'button', class: 'main', disabled: !now.ready || now.lost, onclick: start }, text.goLive),
      ]),
    ].filter(Boolean);
    const box = ownView = h('dialog', { class: 'viewer camera', 'aria-label': computer ? text.pc.goLive : text.camera, onclose: () => {
      ownView = null;
      box.remove();
      own.srcObject = null;
      mic?.stop();
      if (!app.live) source.close();
      update();
    } }, ...parts);
    box.update = () => { for (const one of parts) one.update?.(); parts[1].lastChild.update(); };
    box.shows = () => {
      own.classList.toggle('mirror', source.facing === 'user');
      own.srcObject = source.track && new MediaStream([source.track]);
      own.play().catch(() => {});
    };
    root.append(box);
    box.showModal();
    if (ready) return box.shows();
    try {
      // One question for both; in voice the microphone is here already.
      const got = computer ? await pick() : await source.open(heard && !app.track ? micAsked() : null);
      if (ownView !== box) {
        got?.stop();
        return source.close();
      }
      mic = got && heldMic(got);
      ready = true;
      box.update();
    } catch (error) {
      if (ownView !== box) return;
      box.close();
      if (refusedByHand(error)) return;
      console.warn('own stream:', error);
      toast(computer ? text.noScreen : text.noCamera);
    }
  };
  /** Over the voice's bar, on every screen: that we are live. */
  const onair = part('div', { class: 'onair' }, () => app.live && { paused: app.live.stream.paused, label: app.live.label, lost: app.live.state !== 'in', n: app.live.stream.viewers.filter(v => v.state === 'live').length }, now => now && [
    h('button', { type: 'button', class: 'now', onclick: openOwn(null) }, h('strong', { class: 'live' }, now.paused ? text.livePaused : text.youLive), h('span', {}, `${now.label} \u00b7 ${now.lost ? text.lost : now.n ? text.watching(now.n) : text.noWatchers}`)),
    iconButton('close', text.endStream, () => ask(text.endSure, endOwn), 'red'),
  ]);
  const foot = h('div', { class: 'foot' }, onair, bar);

  /** The three sides of the app, under the thumb. */
  const TABS = { home: ['chat', text.chats], folk: ['people', text.folk], settings: ['gear', text.settings] };
  const tabs = part('nav', { class: 'tabs', 'aria-label': 'Backseat' }, () => ({ now: at.screen in TABS ? at.screen : 'home', unread: Object.values(app.unread).reduce((n, more) => n + more, 0) }), ({ now, unread }) =>
    Object.entries(TABS).map(([screen, [name, said]]) => h('button', { type: 'button', 'aria-current': screen === now && 'page', onclick: () => go({ screen }, true) }, icon(name), said, screen === 'home' && badge(unread))));

  // ---- A new build of the app

  let attaching = false;
  /** Gives files to the open chat's next message. */
  let composerTakes = null;
  const typed = () => [...drafts.values()].some(said => said.trim()) || [...picked.values()].some(some => some.length)
    || [...root.querySelectorAll('textarea, input:not([type=file], [type=range])')].some(field => field.value.trim());
  /** What an update would break off (update.js). */
  const doing = () => app.live ? 'live' : app.speaking || joining ? 'voice' : app.watching ? 'watching' : app.files.moving ? 'file'
    : typed() || attaching ? 'text' : root.querySelector('dialog[open]') ? 'dialog' : null;
  if (updates) updates.busy = doing;
  const news = part('div', { class: 'news', role: 'status' }, () => updates?.ready && { why: doing() }, now => now && [
    h('div', { class: 'space' }, h('strong', {}, text.update), text.updateBreaks[now.why] && h('div', { class: 'sub' }, text.updateBreaks[now.why])),
    h('button', { type: 'button', class: 'main', onclick: () => updates.now() }, text.updateNow),
  ]);
  /** The profile was made in this browser and its file never saved: true, false, or when it was last put off. */
  let onlyHere = false;
  const guard = part('div', { class: 'news guard', role: 'status' }, () => (computer || at.screen in TABS) && !updates?.ready && app.places.length > 0 && (onlyHere === true || (onlyHere && Date.now() - onlyHere > GUARD_MS)), now => now && [
    h('div', { class: 'space' }, h('strong', {}, text.guard.title), h('div', { class: 'sub' }, text.guard.why, computer && installing.way() === 'dock' && ` ${text.guard.safari}`)),
    h('button', { type: 'button', class: 'plain', onclick: () => { onlyHere = Date.now(); kept.set({ onlyHere }).catch(() => {}); update(); } }, text.guard.later),
    h('button', { type: 'button', class: 'main', onclick: askSaveFile }, text.guard.save),
  ]);
  kept.get('onlyHere').then(is => {
    onlyHere = is ?? false;
    update();
    // A new person has no room yet: first of all into one.
    if (onlyHere && !app.places.length && at.screen === 'home') go({ screen: 'add' });
  }).catch(() => {});
  updates?.addEventListener('change', () => news.update());

  // ---- A chat: messages and the field

  const menu = (m, conv, answer) => {
    const box = h('dialog', { class: 'menu', onclose: () => box.remove(), onclick: e => { if (e.target === box) box.close(); } },
      h('button', { type: 'button', onclick: () => { box.close(); answer(m); } }, icon('reply'), text.reply),
      m.text && h('button', { type: 'button', onclick: () => { box.close(); copy(m.text); } }, icon('file'), text.copy));
    root.append(box);
    box.showModal();
  };
  const size = bytes => {
    const at = Math.min(3, Math.floor(Math.log(Math.max(1, bytes)) / Math.log(1024)));
    return new Intl.NumberFormat(lang, { style: 'unit', unit: ['byte', 'kilobyte', 'megabyte', 'gigabyte'][at], maximumFractionDigits: at > 1 ? 1 : 0 }).format(bytes / 1024 ** at);
  };
  const thumb = said => /^(iVBORw0KGgo|\/9j\/)/.test(said ?? '') && h('img', { class: 'thumb', alt: '', src: `data:image/${said.startsWith('/') ? 'jpeg' : 'png'};base64,${said}` });

  // ---- Files

  const { files } = app;
  /** The small pictures' addresses. */
  const urls = new Map();
  const urlOf = (id, blob) => {
    if (!urls.has(id)) urls.set(id, URL.createObjectURL(blob));
    return urls.get(id);
  };
  const save = async f => {
    const name = plainName(f.name);
    try {
      const file = new File([await files.whole(f)], name, { type: isPicture(name) ? f.mime : clipType(name) ?? f.mime });
      // An installed page on an iPhone cannot download: it would open the file with no way back.
      if (ios) return await navigator.share({ files: [file] });
      const url = URL.createObjectURL(file);
      h('a', { href: url, download: name }).click();
      setTimeout(() => URL.revokeObjectURL(url), 60_000);
    } catch (error) {
      if (error.name !== 'AbortError') { console.warn('saving:', error); toast(text.notSaved); }
    }
  };
  const view = async f => {
    const { save: savable, clip } = fits(f, ios);
    const blob = await files.whole(f);
    const type = clip ?? await pictureType(blob);
    if (!type) return;
    const url = URL.createObjectURL(new Blob([blob], { type }));
    const shown = clip ? h(clip.startsWith('audio/') ? 'audio' : 'video', { src: url, controls: true, playsinline: true, autoplay: true, onerror: () => toast(text.noPlay) }) : h('img', { src: url, alt: f.name });
    const box = h('dialog', { class: 'viewer', onclose: () => {
      box.remove();
      shown.removeAttribute('src');
      URL.revokeObjectURL(url);
    } }, h('header', { class: 'top' }, iconButton('back', text.close, () => box.close()), h('div', { class: 'titles' }, h('strong', {}, plainName(f.name)), h('div', { class: 'sub' }, savable ? size(f.size) : text.noSave)), savable && iconButton('down', text.saveIt, () => save(f))), shown);
    root.append(box);
    box.showModal();
  };
  /** New pictures come by themselves once in sight, where that is allowed; those of the history when asked for. */
  const inSight = new IntersectionObserver(seen => {
    for (const { target, isIntersecting } of seen) if (isIntersecting) { inSight.unobserve(target); target.sight(); }
  });
  const looking = new Set();
  const lookAt = async f => {
    if (looking.has(keyOf(f))) return;
    looking.add(keyOf(f));
    files.setThumb(f, await small(await files.whole(f)));
    looking.delete(keyOf(f));
  };
  const fileCard = (f, conv, author, fresh) => {
    const id = keyOf(f), can = fits(f, ios), percent = n => Math.floor(100 * n / Math.max(1, f.size));
    const name = plainName(f.name), get = () => files.get(f, conv);
    const auto = isAuto({ ...f, name }), allowed = () => mayCome(settings.pictures, author, conv, app.me);
    const allow = (whom, called) => { setSettings({ pictures: { ...settings.pictures, [whom]: called } }); get(); for (const other of root.querySelectorAll('.card')) if (other.seen) other.sight(); };
    const room = app.places.find(p => p.conv === conv);
    const card = part('div', { class: 'card' }, () => ({ ...files.state(f), asks: auto && !allowed() }), ({ asks, is, received, direct, why, sent, thumb: pic }) => {
      if (is === 'done' && isPicture(name) && pic === undefined) lookAt(f);
      const how = is === 'getting' ? `${percent(received)}%` : is === 'waiting' ? (direct ? text.fileDirect : text.fileWaiting) : is === 'failed' ? text.fileFailed[why] ?? why : is === 'remote' && !can.get ? text.tooBigHere : null;
      const said = h('div', { class: 'sub' }, [size(f.size), how, sent !== undefined && text.taken(percent(sent))].filter(Boolean).join(' \u00b7 '));
      if (is === 'done' && pic) return [h('button', { type: 'button', class: 'pic', 'aria-label': name, onclick: () => view(f) }, h('img', { src: urlOf(id, pic), alt: '' })), sent !== undefined && said];
      const act = is === 'done' ? can.save && iconButton('down', text.saveIt, () => save(f)) : is === 'remote' ? can.get && iconButton('down', text.get, get) : is === 'failed' ? iconButton('down', text.retry, get) : iconButton('close', text.cancel, () => files.cancel(f));
      return [h('div', { class: 'file' }, is === 'done' && can.clip ? iconButton('play', text.openIt, () => view(f)) : icon('file'),
        h('div', { class: 'space' }, h('div', { class: 'filename' }, name), said, is === 'getting' && h('progress', { max: f.size, value: received, 'aria-label': name })), act),
      asks && is === 'remote' && h('div', { class: 'allow' }, h('button', { type: 'button', class: 'plain', onclick: () => allow(author, app.name(author)) }, text.alwaysFrom(app.name(author))),
        room && h('button', { type: 'button', class: 'plain', onclick: () => allow(conv, room.label) }, text.alwaysHere))];
    });
    card.sight = () => { card.seen = true; if (allowed() && files.state(f).is === 'remote') files.get(f, conv, false); };
    if (fresh && auto) inSight.observe(card);
    return card;
  };
  const undo = m => h('button', { type: 'button', class: 'undo', onclick: () => app.cancel(m.id) }, text.cancel);
  const attachments = (m, conv) => [
    ...(m.files ?? []).map(f => fileCard(f, conv, m.author, app.isNew(m))),
    ...(m.embeds ?? []).filter(e => /^https?:\/\//i.test(e.url) && URL.canParse(e.url)).map(e => h('a', { class: 'file', href: e.url, target: '_blank', rel: 'noopener noreferrer' }, thumb(e.thumb), h('div', {}, h('div', { class: 'sub' }, e.site), h('div', { class: 'filename' }, e.title))))];
  const message = (m, conv, answer, { said, sent, cancel }) => h('article', { class: 'message' }, face(app.name(m.author), m.author, 36), h('div', { class: 'body' },
    h('div', { class: 'by' }, h('strong', {}, m.author === app.me ? app.myName : app.name(m.author)), h('time', { datetime: new Date(m.ts).toISOString() }, clock.format(m.ts))),
    m.reply_to && h('div', { class: 'answered' }, said ? lastLine(said) : '\u2026'),
    m.text && h('div', { class: 'text', onclick: e => { if (!e.target.closest('a') && !getSelection().toString()) menu(m, conv, answer); } }, linked(m.text)),
    ...attachments(m, conv),
    sent && h('div', { class: 'sub' }, text.sent[sent], cancel && undo(m))));

  /** A chat's messages and the field to write in: [log, composer]. */
  const chat = (conv, to) => {
    let limit = PAGE, reply = null;
    // Whose folded messages are shown, by key.
    const unfolded = new Set();
    const unfold = (key, ids) => {
      if (!unfolded.delete(key)) {
        unfolded.add(key);
        app.lookedAt(ids);
      }
      update();
    };
    /** The line for the folded messages of one author in a row. */
    const foldedLine = some => h('div', { class: 'folded' }, icon('shield', 16), h('span', { class: 'whose', title: text.foldedHint }, text.folded(app.name(some[0].author), some.length)),
      h('div', {}, h('button', { type: 'button', class: 'plain', onclick: () => unfold(some[0].author, some.map(m => m.id)) }, unfolded.has(some[0].author) ? text.fold : text.unfold),
      h('button', { type: 'button', class: 'plain', onclick: () => app.trustAuthor(some[0]) }, text.trust)));
    const answer = m => { reply = m; answering.update(); field.focus(); };
    const log = h('div', { class: 'log', role: 'log', tabindex: 0 }, part('div', { class: 'messages' }, () => {
      const all = app.historyAll(conv, { limit });
      return { all, unfolded: [...unfolded], people: [...new Set(all.map(m => m.author))].map(k => app.name(k)), sent: sentStates(all, app), cancel: all.filter(m => m.author === app.me && app.canCancel(m.id)).map(m => m.id) };
    }, ({ all, sent, cancel }) => {
      let today = null;
      if (!all.length) return h('p', { class: 'quiet' }, text.empty);
      return all.flatMap((m, i) => {
        const date = day.format(m.ts), next = date !== today;
        today = date;
        const seen = x => x && (!x.folded || unfolded.has(x.author)), same = x => x?.folded && x.author === m.author && day.format(x.ts) === date;
        const from = m.folded && !same(all[i - 1]) && all.slice(i), end = from && from.findIndex(x => !same(x));
        const line = from && foldedLine(end < 0 ? from : from.slice(0, end));
        if (!seen(m)) return [next && h('h2', { class: 'day' }, date), line];
        const how = { said: [all.find(x => x.id === m.reply_to)].find(seen), sent: sent[m.id], cancel: cancel.includes(m.id), head: startsGroup(all[i - 1], m, !next) };
        return [next && h('h2', { class: 'day' }, date), line, (pc?.message ?? message)(m, conv, answer, how)];
      });
    }));
    log.update = () => {
      log.firstChild.update();
      if (!holding) log.speak();
      for (const card of log.querySelectorAll('.card')) card.update();
    };
    // The newest is at the bottom (app.css): the way up is negative.
    log.addEventListener('scroll', () => {
      if (-log.scrollTop + log.clientHeight < log.scrollHeight - 200 || app.historyAll(conv, { limit: limit + 1 }).length <= limit) return;
      limit += PAGE;
      update();
    });
    const field = h('textarea', { rows: 1, 'aria-label': text.write(to), placeholder: text.write(to), enterkeyhint: 'send', value: drafts.get(conv) ?? '', oninput: () => { drafts.set(conv, field.value); fit(); }, onblur: () => setTimeout(() => { if (aside === conv && document.activeElement !== field) fullBack(); }, 100), onkeydown: e => {
      if (e.key !== 'Enter' || e.shiftKey || e.isComposing) return;
      e.preventDefault();
      send();
    } });
    const fit = () => {
      field.style.height = 'auto';
      field.style.height = `${field.scrollHeight}px`;
    };
    let reading = null;
    const send = async () => {
      const [said, some] = [field.value.trim(), picked.get(conv) ?? []];
      if (reading !== null || !said && !some.length) return;
      try {
        if (some.length) {
          reading = 0;
          attached.update();
          await app.share(conv, said, reply?.id, some, part => { reading = Math.floor(part * 100); attached.update(); });
        } else app.send(conv, said, reply?.id);
      } catch (error) {
        toast({ big: text.tooBig }[error.message] ?? text.notSent);
        return;
      } finally {
        reading = null;
        attached.update();
      }
      // What was written or attached while the files were read stays.
      picked.set(conv, (picked.get(conv) ?? []).filter(f => !some.includes(f)));
      attached.update();
      if (field.value.trim() === said) {
        field.value = '';
        drafts.delete(conv);
      }
      reply = null;
      fit();
      log.scrollTop = 0;
      if (aside === conv) field.blur();
      update();
    };
    const answering = part('div', { class: 'answering' }, () => reply && { by: app.name(reply.author), text: reply.text }, now => now && [h('span', {}, text.replyTo(now.by), h('br'), h('span', { class: 'sub' }, now.text)), iconButton('close', text.cancel, () => { reply = null; answering.update(); })]);
    const attach = some => {
      const all = [...picked.get(conv) ?? [], ...some];
      if (all.length > FILES_MAX) toast(text.tooMany(FILES_MAX));
      picked.set(conv, all.slice(0, FILES_MAX));
      attached.update();
    };
    const attached = part('div', { class: 'attached' }, () => ({ reading, some: (picked.get(conv) ?? []).map(f => ({ name: plainName(f.name), size: f.size })) }), ({ reading, some }) => reading !== null ? h('span', { class: 'sub' }, text.reading(reading)) : some.map(({ name, size: bytes }, i) => h('div', { class: 'file' }, icon('file'), h('div', { class: 'space' }, h('div', { class: 'filename' }, name), h('div', { class: 'sub' }, size(bytes))), iconButton('close', text.detach(name), () => { picked.set(conv, picked.get(conv).toSpliced(i, 1)); attached.update(); }))));
    const picker = h('input', { type: 'file', multiple: true, hidden: true, onclick: () => { attaching = true; }, oncancel: () => { attaching = false; }, onchange: () => { attaching = false; attach([...picker.files]); picker.value = ''; } });
    composerTakes = attach;
    field.addEventListener('paste', e => { if (e.clipboardData.files.length) { e.preventDefault(); attach([...e.clipboardData.files]); } });
    // The finger on "send" does not take the keyboard away.
    const sending = iconButton('send', text.send, send, 'send');
    sending.addEventListener('pointerdown', e => e.preventDefault());
    requestAnimationFrame(fit);
    // The voice's bar goes while the keyboard is there.
    const beside = part('div', { class: 'beside', onpointerdown: e => e.preventDefault() }, () => app.speaking && { hold: settings.hold, mic: app.mic }, now => now && talkOrMic('small'));
    log.speak = () => beside.update();
    return [log, h('div', { class: 'composer' }, answering, attached, h('div', { class: 'field' }, beside, iconButton('clip', text.attach, () => picker.click()), picker, field, sending))];
  };

  // ---- The screens

  /** The names of the members who cannot get our messages, and why. */
  const warnings = place => app.members(place).filter(m => m.trusted === false || m.between || m.old);
  const warned = (m, place) => [
    m.between && h('p', { class: 'warn' }, text.between), m.old && h('p', { class: 'warn' }, text.tooOld),
    m.trusted === false && h('div', { class: 'warn' }, h('p', {}, whyNot(m)), m.uninvited && h('p', { class: 'sub' }, text.uninvitedHint), h('button', { type: 'button', class: 'plain', onclick: () => openSecurity(m) }, icon('shield', 16), text.security), h('button', { type: 'button', class: 'plain', onclick: () => app.trust(place, m) }, text.trust)),
  ];
  /** Why one with `trusted` false waits. */
  const whyNot = m => m.uninvited ? text.uninvited : text.newKey;
  /** The security code with a member, to be read to each other. */
  const openSecurity = m => {
    const code = app.securityCode(m.key), done = app.verified(m.key);
    if (!code) return;
    // From the person's card.
    root.querySelector('dialog.pop[open]')?.close();
    const box = h('dialog', { class: 'ask security', 'aria-label': text.security, onclose: () => box.remove() }, h('h2', {}, text.securityWith(m.name)),
      h('div', { class: 'digits' }, code.match(/.{5}/g).map(five => h('span', {}, five))), h('p', { class: 'sub' }, text.securityHow), done && h('p', { class: 'done' }, icon('shielded', 18), text.compared),
      h('div', { class: 'choices' }, h('button', { type: 'button', class: 'plain', onclick: () => box.close() }, done ? text.close : text.notNow),
        h('button', { type: 'button', class: done ? 'plain' : 'main', onclick: () => {
          box.close();
          app.setVerified(m.key, !done);
        } }, done ? text.uncompare : text.matches)));
    root.append(box);
    box.showModal();
  };

  // ---- The stream: one element over the screens, wherever it shows. A video moved in the page stops.

  /** 'off', 'room': in its room's place for it, 'mini': a small window over another screen, 'full'. */
  const mode = () => !app.watching ? 'off' : full ? 'full' : at.screen === 'room' && at.place === app.watching.place && !pc?.only() ? 'room' : 'mini';
  /** The small window's corner once it was moved: [bottom, right]. */
  let corner = null;
  const watched = () => app.watching?.watch ?? null;
  /** The rules of the stream watched, while it goes over the server's relay (`Relay.small`). */
  const smallNow = () => app.watching?.place.links.small(watched().streamer) ?? null;
  const streamer = () => app.watching?.place.room.peers.get(watched().streamer) ?? null;
  const muteButton = on => iconButton(on ? 'vol' : 'voloff', on ? text.streamSoundOff : text.streamSoundOn, () => { streamSound = !streamSound; playStream(); update(); }, 'dark');
  /** The room whose voice the whole screen tells of: ours, or else the stream's. */
  const voiceHere = () => app.speaking ?? app.watching?.place ?? null;
  const soundButton = on => iconButton(on ? 'vol' : 'voloff', text.volume, () => openSound(), 'dark');
  // Writing over the whole screen: the lines and the field go up over the keyboard, the picture stays as it was.

  /** The chat written to there; null: none. */
  let writing = null;
  /** The chat written to on its own screen, since a turned picture has its keyboard upright: then back. */
  let aside = null, fullAgain = false;
  const upright = matchMedia(computer ? 'not all' : '(orientation: portrait)');
  /** An upright picture: a phone's camera. */
  const tall = () => video.videoHeight > video.videoWidth;
  /** Whether the whole-screen picture lies on a phone held upright (rooms.css). */
  const lies = () => upright.matches && !tall();
  /** Where the list stays beside the room (rooms.css). */
  const wide = matchMedia(computer ? 'not all' : '(min-width: 900px) and (min-height: 500px)');
  wide.addEventListener('change', () => stage.update());
  const toWhom = conv => app.other(conv) ? app.name(app.other(conv)) : text.roomChat;
  const write = conv => {
    if (listOpen()) sheet.close();
    if (!lies()) {
      writing = conv;
      app.view(conv);
      stage.update();
      over.querySelector('textarea').focus();
      return;
    }
    full = false;
    if (conv !== at.conv) goPrivate(conv);
    aside = conv;
    update();
    // Now, not in `update`'s own time: the chat behind the full screen takes no letters until then.
    stage.update();
    screen.querySelector('textarea')?.focus();
  };
  const written = () => {
    if (writing === null) return;
    writing = null;
    app.view(at.conv ?? null);
    update();
  };
  const fullBack = () => {
    aside = null;
    if (!app.watching) return;
    if (mode() === 'room') return setFull(true);
    fullAgain = true;
    goRoom(app.watching.place);
  };
  const quickField = conv => {
    const field = h('textarea', { rows: 1, 'aria-label': text.write(toWhom(conv)), placeholder: text.write(toWhom(conv)), enterkeyhint: 'send', value: drafts.get(conv) ?? '', oninput: () => drafts.set(conv, field.value), onblur: written, onkeydown: e => {
      if (e.key === 'Escape') return field.blur();
      if (e.key !== 'Enter' || e.shiftKey || e.isComposing) return;
      e.preventDefault();
      send();
    } });
    const send = () => {
      const said = field.value.trim();
      if (!said) return;
      try { app.send(conv, said); } catch (error) { return toast({ big: text.tooBig }[error.message] ?? text.notSent); }
      drafts.delete(conv);
      if (app.other(conv)) toast(text.sentTo(toWhom(conv)));
      field.blur();
    };
    // The finger on these does not take the keyboard away before they do what they are for.
    return h('div', { class: 'field', onpointerdown: e => { if (e.target !== field) e.preventDefault(); } }, iconButton('min', text.hideKeyboard, () => field.blur(), 'dark'), field, iconButton('send', text.send, send, 'send'));
  };
  const lastSaid = part('div', { class: 'lines' }, () => pc && !full ? pc.recent() : full && (lines || writing) && app.watching ? app.history(writing ?? app.watching.place.conv, { limit: writing && root.clientHeight < LOW ? OVER - 1 : OVER }) : [], some => some.map(m => h('span', {}, h('strong', {}, `${app.name(m.author)}: `), saidIn(m))));
  const quick = part('div', {}, () => full && (writing ?? (lines && controls ? 'ask' : null)), now => now && (now === 'ask' ? h('button', { type: 'button', class: 'ask', onclick: () => write(app.watching.place.conv) }, text.write(text.roomChat)) : quickField(now)));
  const over = h('div', { class: 'over' }, lastSaid, quick);
  over.update = () => { lastSaid.update(); quick.update(); };
  const shown = [
    part('div', { class: 'waiting' }, () => !app.watching ? null : app.watching.place.state === 'lost' ? { said: text.lost } : text.told[watched().told] ? { said: text.told[watched().told], still: true } : !watched().now && shownFrames <= firstOf && { said: text.waiting }, now => now && (now.still ? h('p', { class: 'told' }, now.said) : [h('span', { class: 'spin' }), h('p', {}, now.said)])),
    part('div', { class: 'controls up' }, () => pc && mode() === 'room' ? null : ({ mode: mode(), writing, controls, now: watched()?.now, by: streamer()?.name, sound: streamSound, relayed: app.watching ? app.watching.place.links.limits(watched().streamer) !== null : false, most: smallNow() && Number(wanted(settings, false, smallNow()).split(' ')[1]) }), now => now && (({ mode, now, by, sound, relayed, most }) => writing ? [] : mode === 'mini' ? [muteButton(sound), h('span', { class: 'space' }), iconButton('close', text.stopWatching, () => app.unwatch(), 'dark')] : controls && [
      mode === 'full' ? iconButton('small', text.notFull, () => setFull(false), 'dark') : iconButton('min', text.minimise, back, 'dark'),
      h('strong', { class: 'live' }, by), h('span', { class: 'space' }), h('button', { type: 'button', class: 'pill', title: text.quality, onclick: () => openQuality() }, relayed && icon('server', 16), now ? `${now.height}p \u00b7 ${most ? text.upTo(most / 1000) : text.fps(now.fps)}` : text.quality),
      mode === 'room' && iconButton('close', text.stopWatching, () => app.unwatch(), 'dark')])(now)),
    over,
    part('div', { class: 'controls down' }, () => pc && mode() === 'room' ? null : ({ mode: mode(), lines, writing, controls, sound: streamSound && settings.streamLoud > 0, voice: app.speaking !== null, mic: app.mic, hold: settings.hold, by: streamer()?.name, inVoice: !pc && mode() === 'full' ? inVoice(voiceHere()) : 0 }), now => now && (({ mode, sound, voice, by, inVoice }) => writing ? voice && talkOrMic(settings.hold ? 'round' : 'dark') : mode === 'mini' ? h('strong', { class: 'live' }, by) : !controls ? mode === 'full' && voice && talkOrMic(settings.hold ? 'round' : 'dark') : [
      mode === 'full' && iconButton(lines ? 'chat' : 'chatoff', lines ? text.overlayOff : text.overlay, () => { lines = !lines; update(); }, `dark${lines ? ' on' : ''}`),
      inVoice > 0 && h('button', { type: 'button', class: 'count', 'aria-label': text.nInVoice(inVoice), 'aria-haspopup': 'dialog', onclick: () => listOpen() ? sheet.close() : openVoice(voiceHere()) }, icon('people', 22), inVoice),
      soundButton(sound),
      mode === 'full' ? voice ? talkOrMic(settings.hold ? 'round' : 'dark') : joinButton(app.watching.place, text.voice) : iconButton('full', text.full, () => setFull(true), 'dark')])(now)),
  ];
  const stage = h('div', { class: 'stage' }, h('div', { class: 'picture' }, video, shown));
  stage.update = () => {
    if (!holding) for (const one of shown) one.update();
    const now = mode();
    if (stage.dataset.mode !== now) {
      // It goes there in sight, but does not trail behind a list that is scrolled or a phone that turns.
      const moves = ['room', 'mini'].includes(now) && ['room', 'mini'].includes(stage.dataset.mode);
      stage.dataset.mode = now;
      stage.classList.toggle('moves', moves);
      if (moves) setTimeout(() => stage.classList.remove('moves'), MOVE_MS);
    }
    root.classList.toggle('full', now === 'full');
    root.classList.toggle('tall', tall());
    // Nothing behind a full screen is there to be touched.
    for (const under of [news, guard, list, main, foot, tabs, ...pc ? [pc.rail, pc.side] : []]) under.inert = now === 'full' || listOpen();
    if (listOpen()) root.dataset.voice = listPlace({ full: now === 'full', tall: tall(), upright: upright.matches, wide: wide.matches, lying: lying.matches });
    else delete root.dataset.voice;
    root.classList.toggle('writing', writing !== null);
    placeStage();
  };
  const placeStage = () => {
    // A page on its way with a finger is not where it will be: `slide.over` places it.
    if (slide) return;
    const now = mode();
    let box = null;
    const all = root.getBoundingClientRect();
    if (now === 'room') {
      const hole = screen?.querySelector('.hole')?.getBoundingClientRect();
      if (hole) box = [hole.x - all.x, hole.y - all.y, hole.width, hole.height];
    } else if (now === 'mini') {
      const around = pc ? screen?.querySelector('.log') ?? main : main.offsetParent === null ? list : main, within = around.getBoundingClientRect(), chat = at.conv !== undefined;
      const width = Math.round(Math.min(MINI, within.width * .48)), height = Math.round(width * 9 / 16);
      const [bottom, right] = root.classList.contains('typing') || listOpen() ? [false, corner?.[1] ?? true] : corner ?? [!chat, true];
      const head = around.querySelector('header')?.getBoundingClientRect(), under = around.querySelector('.composer, .buttons')?.getBoundingClientRect().top;
      box = [(right ? within.right - width - GAP : within.x + GAP) - all.x, (bottom ? (under ?? within.bottom) - height - GAP : Math.max(within.y, head?.bottom ?? 0) + GAP) - all.y, width, height];
    }
    for (const [i, side] of ['left', 'top', 'width', 'height'].entries()) stage.style[side] = box ? `${box[i]}px` : '';
    // The list of who is in voice begins under it.
    root.style.setProperty('--under', box ? `${Math.ceil(box[1] + box[3] + (now === 'mini' ? GAP : 0))}px` : '');
  };
  const placed = new ResizeObserver(() => placeStage());
  placed.observe(root);
  // A tap on the picture: the buttons go, and come back.
  let moved = false;
  stage.addEventListener('click', e => {
    if (moved || !(pc ? ['full'] : ['room', 'full']).includes(pressed) || e.target.closest('button, .field')) return;
    if (writing) return over.querySelector('textarea')?.blur();
    controls = !controls;
    update();
  });
  if (computer) {
    stage.addEventListener('dblclick', e => { if (mode() !== 'mini' && !e.target.closest('button, .field')) setFull(!full); });
    // Over the whole window, not the screen: the browser has nothing of its own to leave then.
    document.addEventListener('keydown', e => { if (e.key === 'Escape' && full && !document.fullscreenElement && !writing && !root.querySelector('dialog[open]')) setFull(false); }, { signal });
  }
  /** How the stream stood when it was touched. */
  let pressed = null;
  // The small window: a tap opens the room, a drag leaves it in the nearest corner. In the room: down makes it small.
  stage.addEventListener('pointerdown', down => {
    pressed = mode();
    moved = false;
    if (!(pc ? ['mini'] : ['mini', 'room']).includes(pressed) || down.target.closest('button')) return;
    stage.setPointerCapture(down.pointerId);
    let far = false;
    const by = e => [e.clientX - down.clientX, e.clientY - down.clientY];
    const move = e => {
      const [x, y] = by(e);
      moved = far ||= Math.hypot(x, y) > 8;
      if (far) stage.style.transform = pressed === 'mini' ? `translate(${x}px, ${y}px)` : `translateY(${Math.max(0, y / 2)}px)`;
    };
    const end = e => {
      for (const [type, act] of [['pointermove', move], ['pointerup', end], ['pointercancel', end]]) stage.removeEventListener(type, act);
      const now = stage.getBoundingClientRect(), all = root.getBoundingClientRect();
      stage.style.transform = '';
      if (e.type === 'pointercancel' || mode() !== pressed) return;
      if (pressed === 'room') { if (by(e)[1] > DRAG) back(); return; }
      if (!far) { pc?.setOnly(false); return goRoom(app.watching.place); }
      corner = [now.y + now.height / 2 > all.y + all.height / 2, now.x + now.width / 2 > all.x + all.width / 2];
      placeStage();
    };
    for (const [type, act] of [['pointermove', move], ['pointerup', end], ['pointercancel', end]]) stage.addEventListener(type, act);
  });

  // ---- A private message while another screen is open

  let said1 = null, newsTimer = 0;
  const hush = () => { said1 = null; banner.update(); };
  const banner = part('div', { class: 'banner', role: 'status' }, () => said1 && { ...said1, full }, now => now && [face(now.name, now.key, 40),
    h('button', { type: 'button', class: 'titles', onclick: () => { hush(); setFull(false); goPrivate(now.conv); } }, h('strong', {}, now.name), h('span', { class: 'said' }, now.said)),
    now.full ? h('button', { type: 'button', class: 'plain', onclick: () => { hush(); write(now.conv); } }, text.answer) : h('button', { type: 'button', class: 'plain', onclick: () => { hush(); goPrivate(now.conv); } }, text.open)]);
  app.addEventListener('message', ({ detail: { message: m, live } }) => {
    if (!live || m.author === app.me || !app.other(m.conv) || (m.conv === at.conv && !full) || m.conv === writing || document.hidden) return;
    said1 = { conv: m.conv, key: m.author, name: app.name(m.author), said: saidIn(m) };
    clearTimeout(newsTimer);
    newsTimer = setTimeout(hush, BANNER_MS);
    banner.update();
  });
  banner.addEventListener('pointerdown', down => banner.addEventListener('pointermove', function up(e) {
    if (e.clientY - down.clientY > -20) return;
    banner.removeEventListener('pointermove', up);
    hush();
  }));

  const roomScreen = () => {
    const { place } = at;
    const watched = () => app.watching?.place === place ? app.watching.watch : null;
    const hole = h('div', { class: 'hole' });
    placed.observe(hole);
    const timed = m => m.time && h('span', { class: 'time' }, m.time);
    const strip = part('div', { class: 'strip' }, () => ({ live: app.members(place).filter(m => m.streaming && m.id !== watched()?.streamer).map(m => ({ ...m, time: lasting(place.times.live(m.id)) })), inVoice: place.voice.members.size, here: app.speaking === place, elsewhere: app.speaking !== null, state: place.state, why: place.why, warnings: warnings(place).length, missed: app.members(place).filter(m => m.missed).map(m => m.name), waits: app.members(place).filter(m => m.waits).map(m => m.name) }), ({ live, inVoice, here, elsewhere, state, why, warnings: n, missed, waits }) => [
      !['in', 'shut'].includes(state) && h('p', { class: 'quiet' }, { joining: text.joining, lost: text.lost, refused: text.refused }[state], state === 'refused' && why ? `: ${refusal(why, text.newRoom) ?? why}` : ''),
      n > 0 && h('button', { type: 'button', class: 'warn', onclick: () => go({ screen: 'people', place }) }, icon('people'), warnings(place)[0].trusted === false ? whyNot(warnings(place)[0]) : warnings(place)[0].between ? text.between : text.tooOld),
      missed.length > 0 && h('p', { class: 'quiet' }, icon('server', 20), h('span', {}, h('strong', {}, text.noWay(missed.join(', '))), ` ${text.noWayHint}`)),
      waits.length > 0 && h('p', { class: 'quiet' }, icon('unseen', 20), h('span', {}, text.hidden.waits(waits.join(', ')))),
      ...live.map(m => !m.trusted && !m.waits ? h('div', { class: 'stream' }, face(m.name, m.key, 44), h('span', { class: 'live' }, text.live(m.name), linking(m) ? h('span', { class: 'sub' }, text.linking) : timed(m)), linking(m) && h('span', { class: 'spin' }))
        : !m.streams ? h('div', { class: 'stream' }, face(m.name, m.key, 44), h('span', { class: 'live' }, text.live(m.name), timed(m)), h('button', { type: 'button', class: 'plain', 'aria-label': text.noStream, onclick: () => toast(text.noStream) }, icon('server', 20))) : h('button', { type: 'button', class: 'stream', onclick: () => watch(place, m.id) }, face(m.name, m.key, 44), h('span', { class: 'live' }, text.live(m.name), timed(m)), h('span', { class: 'main' }, text.watch))),
      // Not in voice at all: the bar below asks to join.
      !here && elsewhere && h('div', { class: 'voices' }, inVoice ? voiceButton(inVoice, null, () => openVoice(place)) : h('span', { class: 'space' }, text.noVoice), h('button', { type: 'button', class: 'plain', 'aria-label': text.joinVoice, disabled: state !== 'in', onclick: () => joinVoice(place) }, icon('head', 20), inVoice ? text.join : text.joinVoice)),
    ]);
    const shut = shutOut(place);
    const head = part('div', {}, () => ({ label: place.label, n: app.headcount(place), state: place.state, more: elsewhere() }), ({ label, n, state }) => top(label, state === 'in' ? text.here(n) : '', canStream && state === 'in' && iconButton('camera', text.camera, openOwn(place)), iconButton('invite', text.invite, () => invite(place)), iconButton('people', text.members, () => go({ screen: 'people', place }))));
    const [log, composer] = chat(place.conv, text.roomChat);
    const node = h('section', { class: 'room' }, head, hole, strip, shut, h('div', { class: 'chat' }, log, composer));
    node.update = () => {
      [head, strip, shut, log].forEach(p => p.update());
      node.classList.toggle('watching', watched() !== null);
    };
    return node;
  };

  const privateScreen = () => {
    const { conv } = at, key = app.other(conv) ?? app.me;
    const head = part('div', {}, () => ({ name: app.name(key), here: app.where(key) !== null, waits: app.waitsFor(key), live: app.where(key) && app.members(app.where(key)).some(m => m.key === key && m.streaming), more: elsewhere() }), ({ name, here, waits, live }) => top(name, waits ? text.hidden.waitsOne : live ? text.live(name) : here ? text.online : text.offline));
    const [log, composer] = chat(conv, app.name(key));
    const node = h('section', { class: 'room' }, head, h('div', { class: 'chat' }, log, composer));
    node.update = () => { head.update(); log.update(); };
    return node;
  };

  /** How it is with hiding in `place` now, not only what was chosen. */
  const hiddenHint = place => place.state === 'in' && !place.room.canHide ? text.hidden.oldServer : place.state === 'in' && app.hides(place.saved.room) && !place.room.hidden ? text.hidden.shown : text.hidden.hint;

  /** Whether the connection with this one is still being made (and nothing else keeps their stream away). */
  const linking = m => m.trusted === null && !m.waits && !m.between && !m.old && !m.missed;

  /** Beside someone reached over the relay. */
  const overServer = () => h('span', { class: 'relayed', title: text.relayed }, icon('server', 14), text.overServer);

  // ---- Panels from the bottom, over whatever is open

  let sheet = null;
  /** The list of who is in voice is open: beside the stream or under it, whose buttons go on working. */
  const listOpen = () => sheet?.open === true && sheet.classList.contains('list-of');
  const openSheet = (title, sub, ...content) => showSheet(title, false, sub, ...content);
  const showSheet = (title, low, sub, ...content) => {
    sheet?.close();
    // Down is to the left when the picture is turned (rooms.css).
    const down = e => full && lies() ? -e.clientX : e.clientY;
    const grip = h('div', { class: 'grip', onpointerdown: start => {
      grip.setPointerCapture(start.pointerId);
      grip.onpointermove = e => { if (down(e) - down(start) > DRAG) box.close(); };
    }, onlostpointercapture: () => { grip.onpointermove = null; } });
    const inside = h('div', { class: 'inside' }, grip, h('div', { class: 'head' }, typeof title === 'string' ? h('h2', {}, title) : title, iconButton('close', text.close, () => box.close())), sub, ...content);
    const shade = low && h('div', { class: 'shade', onclick: () => box.close() });
    // An Android phone's "back" closes a modal window by itself, and another only with `closedby`.
    const box = h('dialog', { class: `sheet${low ? ' list-of' : ''}`, closedby: low && 'closerequest', 'aria-label': typeof title === 'string' ? title : text.speaking, onclose: () => {
      box.remove();
      if (shade) shade.remove();
      if (sheet === box) sheet = null;
      if (low) stage.update();
    }, onclick: e => { if (e.target === box) box.close(); } }, inside);
    box.update = () => { title.update?.(); for (const one of inside.children) one.update?.(); };
    sheet = box;
    root.append(...shade ? [shade] : [], box);
    if (low) {
      box.show();
      stage.update();
    } else box.showModal();
    box.update();
    return box;
  };
  // What is behind the list hears no taps: they come to the page itself.
  root.addEventListener('click', e => { if (e.target === root && listOpen()) sheet.close(); });

  /** How loud voice or the stream is, by itself; the phone's own buttons change both. `still`: {is, set}, whether it is off altogether. */
  const level = (name, label, what, on, still, [turnOff, turnOn]) => {
    const said = h('span', { class: 'sub' });
    const range = h('input', { type: 'range', 'aria-label': label, min: 0, max: 100, step: 5, value: settings[what], oninput: () => {
      settings[what] = Number(range.value);
      if (still.is() && settings[what]) still.set(false);
      node.update();
      hear();
      if (app.watching) playStream();
    }, onchange: () => setSettings({}) });
    const button = part('div', {}, () => !on() || still.is() || !settings[what], off => iconButton(off ? `${name}off` : name, off ? turnOn : turnOff, () => {
      if (!on()) return;
      if (!settings[what]) { range.value = 100; setSettings({ [what]: 100 }); still.set(false); } else still.set(!still.is());
      node.update();
    }));
    const node = h('div', { class: 'level' }, button, h('span', {}, label), range, said);
    node.update = () => {
      button.update();
      range.disabled = !on();
      said.textContent = on() ? `${settings[what]}%` : '\u2014';
    };
    return node;
  };
  const levels = () => [
    level('vol', text.stream, 'streamLoud', () => app.watching !== null, { is: () => !streamSound, set: off => { streamSound = !off; playStream(); update(); } }, [text.streamSoundOff, text.streamSoundOn]),
    level('head', text.voice, 'voiceLoud', () => app.speaking !== null, { is: () => !app.sound, set: off => app.setSound(!off) }, [text.turnSoundOff, text.turnSoundOn]),
  ];
  const openSound = () => {
    loudness.ready(alone);
    openSheet(text.volume, null, ...levels(), h('p', { class: 'sub' }, text.volumeHint));
  };

  const setHold = hold => {
    setSettings({ hold });
    app.setHold(hold);
    // Not with the sound off: the microphone on turns that on too.
    if (hold && app.sound) app.setMic(true);
  };
  const leave = () => {
    const place = app.speaking;
    app.leaveVoice();
    toast(text.left, text.comeBack, () => joinVoice(place));
  };

  /** Who is in voice in `place`; what is ours only while we are in it too. */
  const openVoice = (place = app.speaking) => {
    const here = app.speaking === place;
    if (here) loudness.ready(alone);
    const close = act => () => { box.close(); act(); };
    // Who talks changes all the time: only the words then, or a tap on the button beside is lost.
    const own = () => here && !pc ? { name: app.myName, key: app.me, mic: app.mic, sound: app.sound, time: lasting(place.times.mine) } : null;
    const people = part('div', { class: 'people' }, () => voiceList(place, own()).map(o => o.own ? o : { ...o, relayed: place.links.limits(o.id) !== null, away: place.away(o.id), time: lasting(place.times.voice(o.id)) }), all => all.map(o => h('div', { class: 'line', 'data-who': o.id },
      h('span', { class: `who${!o.own && o.away !== null ? ' away' : ''}` }, face(o.name, o.key, 38)),
      h('div', { class: 'titles' }, h('strong', {}, o.name), h('div', { class: 'sub' }, part('span', {}, () => o.own ? [text.thisIsYou, !o.sound ? text.soundOff : !o.mic && text.micOff].filter(Boolean).join(' \u00b7 ') : !o.sound ? text.soundOff : !o.mic ? text.micOff : !here ? '' : talking.has(o.id) ? text.talks : text.silent, said => said), here && o.relayed && overServer())),
      offMarks(o, 20),
      o.time && h('span', { class: 'time' }, o.time),
      !o.own && o.key && o.trusted && o.key !== app.me ? iconButton('chat', text.write(o.name), close(() => goPrivate(app.privateWith(o.key)))) : !pc && h('span', { class: 'ib' }))));
    const modes = part('div', { class: 'modes', role: 'group', 'aria-label': text.mic }, () => settings.hold, hold => [false, true].map(on =>
      h('button', { type: 'button', 'aria-pressed': String(on === hold), onclick: () => setHold(on) }, on ? text.holdToTalk : text.alwaysOn)));
    const buttons = part('div', { class: 'three' }, () => ({ mic: app.mic, sound: app.sound, hold: settings.hold }), ({ mic, sound, hold }) => [
      !hold && h('button', { type: 'button', class: `plain${mic ? '' : ' bad'}`, 'aria-label': mic ? text.turnMicOff : text.turnMicOn, onclick: () => app.setMic(!mic) }, icon(mic ? 'mic' : 'micoff', 20), mic ? text.mic : text.off),
      h('button', { type: 'button', class: `plain${sound ? '' : ' bad'}`, 'aria-label': sound ? text.turnSoundOff : text.turnSoundOn, onclick: () => app.setSound(!sound) }, icon(sound ? 'head' : 'headoff', 20), text.sound),
      h('button', { type: 'button', class: 'plain red', 'aria-label': text.leaveVoice, onclick: close(leave) }, icon('out', 20), text.leave)]);
    const total = part('p', { class: 'sub total' }, () => ({ mine: lasting(place.times.mine), all: lasting(place.times.anyone) }), ({ mine, all }) => [
      h('span', {}, [place.label, mine && text.youFor(mine)].filter(Boolean).join(' \u00b7 ')), all && h('span', { class: 'time' }, all)]);
    const join = () => h('button', { type: 'button', class: 'main', onclick: close(() => joinVoice(place)) }, icon('head', 20), text.joinVoice);
    /** On a phone the list has the room; how loud it is and the rest come in its place when asked for. */
    const phoneSheet = () => {
      let more = false;
      const loud = h('div', { class: 'loud', hidden: true }, ...levels(), modes, h('p', { class: 'sub' }, text.awake));
      loud.update = () => { for (const one of loud.children) one.update?.(); };
      const fold = h('button', { type: 'button', class: 'set', 'aria-expanded': 'false', onclick: () => {
        more = !more;
        [people.hidden, loud.hidden] = [more, !more];
        fold.setAttribute('aria-expanded', String(more));
        middle.scrollTop = 0;
      } }, icon('gear', 22), h('span', { class: 'space' }, text.voiceSettings), icon('next', 20));
      const middle = h('div', { class: 'middle' }, people, loud);
      const under = h('div', { class: 'under-list' }, ...here ? [fold, buttons] : [join()]);
      middle.update = () => { people.update(); loud.update(); };
      under.update = () => { if (here) buttons.update(); };
      return showSheet(part('h2', {}, () => inVoice(place), n => text.nInVoice(n)), true, total, middle, under);
    };
    const box = !pc ? phoneSheet() : openSheet(text.voice, total, people, ...here ? [...levels(), modes, buttons, h('p', { class: 'sub' }, text.awake)] : [join()]);
    const { update: again } = box;
    box.update = () => {
      if ((app.speaking === place) !== here || (!here && (place.state !== 'in' || !place.voice.members.size))) return box.close();
      again();
      box.speak();
    };
    box.speak = () => {
      for (const line of people.children) {
        line.classList.toggle('talks', here && talking.has(Number(line.dataset.who)));
        line.querySelector('.sub > span').update();
      }
    };
    box.speak();
  };

  const tenth = new Intl.NumberFormat(lang, { minimumFractionDigits: 1, maximumFractionDigits: 1 });
  const flowText = now => [`${now.width}\u00d7${now.height}`, text.fps(now.fps), text.mbit(tenth.format(now.kbit / 1000)), now.codec, text.losses(tenth.format(now.lost)), now.relayed ? text.byServer : text.straight].filter(Boolean).join(' \u00b7 ');
  const openQuality = () => {
    numbers = part('p', { class: 'numbers' }, () => flowing, now => now ? flowText(now) : text.measuring);
    // Over the server a choice of its own: the one for a direct connection stays as it is.
    const choice = part('div', { class: 'choice' }, () => {
      const small = smallNow();
      if (!small) return { sizes: Object.entries(qualities()), size: settings.quality, kbits: [null, ...KBITS], kbit: settings.kbit };
      const { sizes, kbits } = smallOnes(small.kbit), now = wanted(settings, false, small);
      return { small, sizes: sizes.map(q => [q, sizeOf(q)]), size: sizes.find(q => sizeOf(q) === sizeOf(now)), kbits, kbit: kbitOf(now) };
    }, ({ small, sizes, size, kbits, kbit }) => {
      const set = (q, k) => {
        setSettings(small ? { overServer: `${sizeOf(q)} ${k}` } : { quality: q, kbit: k });
        watched()?.fit();
        choice.update();
      };
      return [
        small && h('p', { class: 'quiet' }, text.smallStream(small.kbit / 1000), small.used !== null && ` ${text.used(small.used)}`),
        h('div', { class: 'caption' }, text.size),
        ...sizes.map(([q, said]) => h('button', { type: 'button', class: 'set', 'aria-pressed': String(q === size), onclick: () => set(q, kbit) }, h('span', { class: 'space' }, said), q === size && h('span', { class: 'dot' }))),
        h('div', { class: 'caption' }, text.bitrate),
        h('div', { class: 'kbits' }, kbits.map(k => h('button', { type: 'button', 'aria-pressed': String(k === kbit), onclick: () => set(size, k) }, k === null ? text.auto : String(k / 1000)))),
        !small && h('p', { class: 'quiet' }, text.notMore),
      ];
    });
    // The connection may move to the server or off it while this is open.
    const { update } = numbers;
    numbers.update = () => { update(); choice.update(); };
    const box = openSheet(text.quality, null, numbers, choice,
    h('button', { type: 'button', class: 'set data', onclick: () => { if (streamLog) copy(streamLog.text(`${VERSION} ${BUILD}`)); box.close(); } }, h('span', { class: 'space' }, text.streamData), icon('copy', 20)));
    return box;
  };

  /** Everyone, whatever the room; and those written with before. */
  const folkScreen = () => {
    const all = part('div', { class: 'rows' }, () => {
      const here = app.people(), chats = app.privates();
      const unread = key => chats.find(p => p.key === key)?.unread ?? 0;
      return { here: here.map(({ place, ...p }) => ({ ...p, room: place.label, unread: unread(p.key) })), others: chats.filter(p => p.key !== app.me && !here.some(h => h.key === p.key)) };
    }, ({ here, others }) => [
      h('h2', {}, text.hereNow),
      ...here.map(p => row(h('span', { class: `who${p.away !== null ? ' away' : ' online'}` }, face(p.name, p.key, 48)), p.name,
        p.streaming || p.speaking ? [p.streaming && h('span', { class: 'live' }, text.isLive), p.speaking && h('span', { class: 'voiced' }, icon('head', 16), text.speaking.toLowerCase())].filter(Boolean) : p.away !== null ? text.away(p.away) : p.room,
        // A key not trusted yet is dealt with among the room's members.
        { ...p, act: () => p.trusted ? goPrivate(app.privateWith(p.key)) : go({ screen: 'people', place: app.people().find(o => o.key === p.key)?.place ?? app.places[0] }) })),
      !here.length && h('p', { class: 'quiet' }, text.nobody),
      others.length > 0 && h('h2', {}, text.notHere),
      ...others.map(p => row(face(p.name, p.key, 48), p.name, lastLine(p.last), { ...p, act: () => goPrivate(p.conv) })),
    ]);
    const node = h('section', { class: 'room' }, h('header', { class: 'home' }, h('h1', { class: 'brand' }, text.folk)), all);
    node.update = () => all.update();
    return node;
  };

  const peopleScreen = () => {
    const { place } = at;
    // Who wrote here, by the keys in the history. One under the name of a member with no link yet is
    // most likely that member, and is not listed twice.
    const wrote = [...new Set(app.history(place.conv, { limit: 500 }).map(m => m.author))].filter(key => key !== app.me);
    const people = part('div', { class: 'scroll' }, () => (({ ours, others }) => ({ ours, members: persons(others).map(m => ({ ...m, voice: place.voice.members.get(m.id) })), hides: app.hides(place.saved.room), hidden: place.room.hidden, hint: hiddenHint(place), state: place.state }))(byOwner(app.members(place), app.myName)), ({ ours, members, hides, hidden, hint, state }) => [
      h('div', { class: 'member' }, h('div', { class: 'line' }, face(app.myName, app.me, 44), h('div', { class: 'titles' }, h('strong', {}, app.myName), h('div', { class: 'sub' }, text.thisIsYou, ours.some(m => m.streaming) ? ` · ${text.liveElsewhere}` : ours.some(m => m.speaking) && ` · ${text.voiceElsewhere}`, hidden && ` · ${text.hidden.mark}`)))),
      h('button', { type: 'button', class: 'set', 'aria-pressed': String(hides), onclick: () => app.setHides(place, !hides) }, icon('unseen', 20), h('span', { class: 'space' }, h('strong', {}, text.hidden.here), h('div', { class: 'sub' }, hint)), hides && h('span', { class: 'dot' })),
      ...members.map(m => h('div', { class: 'member' }, h('div', { class: 'line' }, h('span', { class: `who${m.away !== null ? ' away' : ''}` }, face(m.name, m.key, 44)), h('div', { class: 'titles' }, h('strong', {}, m.name), h('div', { class: 'sub' }, m.streaming ? text.live(m.name) : m.speaking ? text.speaking : m.away !== null ? text.away(m.away) : m.trusted !== null || m.old || m.waits ? text.online : text.connecting, (m.streaming || m.speaking) && m.trusted === null && !m.old && !m.between && !m.missed && ` · ${text.connecting}`, m.relayed && overServer())),
        m.voice && offMarks(m.voice, 20),
        m.key && m.trusted && m.key !== app.me && iconButton(m.compared ? 'shielded' : 'shield', text.security, () => openSecurity(m)),
        m.key && m.trusted && m.key !== app.me && iconButton('chat', text.write(m.name), () => goPrivate(app.privateWith(m.key)))), warned(m, place))),
      members.some(m => m.relayed) && h('p', { class: 'quiet' }, text.relayed),
      !members.length && h('p', { class: 'quiet' }, text.nobody),
      ...(gone => gone.length ? [h('h2', {}, text.wroteHere), ...gone.map(key => h('div', { class: 'member' }, h('div', { class: 'line' }, face(app.name(key), key, 44), h('div', { class: 'titles' }, h('strong', {}, app.name(key))), iconButton('chat', text.write(app.name(key)), () => goPrivate(app.privateWith(key))))))] : [])(wrote.filter(key => !maybeHere(members, key, app.name(key), engine.sameName))),
      h('button', { type: 'button', class: 'main', onclick: () => invite(place) }, text.invite),
      takesPassword(place.saved) && h('button', { type: 'button', class: 'plain', disabled: state !== 'in', onclick: () => changePassword(place) }, icon('lock', 20), text.newRoom.change),
      h('button', { type: 'button', class: 'plain red', onclick: () => ask(text.removeSure(place.label), () => removeRoom(place)) }, text.remove),
    ]);
    const node = h('section', { class: 'room' }, top(text.members, place.label), people);
    node.update = () => people.update();
    return node;
  };

  /** Asks for the room's password while it is shut. */
  const shutOut = place => part('div', { class: 'shut' }, () => place.state === 'shut' && { why: place.why }, now => now && askPassword({ text: text.newRoom, why: now.why, enter: password => app.unlock(place, password) }));
  /** Another password for a room made here, or none. */
  const changePassword = place => {
    const said = text.newRoom, password = passwordField(said, { minlength: MIN_PASSWORD, placeholder: said.passwordHint });
    const set = (to, done) => app.setPassword(place, to).then(() => { sheet?.close(); toast(done); }, error => toast(refusal(error.message, said) ?? said.noServer));
    openSheet(said.change, place.label, h('form', { class: 'unlock', onsubmit: e => {
      e.preventDefault();
      if ([...password.input.value.trim()].length < MIN_PASSWORD) return toast(said.passwordHint);
      set(password.input.value, said.changed);
    } }, h('p', { class: 'quiet' }, said.changeHow), password.node, h('button', { class: 'main' }, said.save), place.saved.lock && h('button', { type: 'button', class: 'plain', onclick: () => set(null, said.takenOff) }, said.takeOff)));
  };

  const invite = async place => {
    const url = inviteLink({ ...place.saved, secret: isCode(place.saved.room) ? place.chat.inviteSecret() : null });
    if (computer || !navigator.share) return copy(url);
    await navigator.share({ title: place.label, url }).catch(error => { if (error.name !== 'AbortError') copy(url); });
  };

  const enterRoom = async (room, name) => {
    goRoom(await app.add({ ...room, name: name || app.myName || 'phone' }), true);
    if (installing.installed) navigator.serviceWorker?.ready.then(offerPush).catch(() => {});
  };
  /** What an invite says of itself, under the field it is in. */
  const saidBy = read => !read ? null : [read.title && `\u201c${read.title}\u201d`, read.server && !official(read.server) && hostOf(read.server)].filter(Boolean).join(', ') || null;
  const invitedTo = field => {
    const said = part('div', { class: 'sub', role: 'status' }, () => saidBy(readInvite(field.value)), to => to && text.invitedTo(to));
    field.addEventListener('input', () => said.update());
    return said;
  };
  /** An invite the page was opened with: its room if we have it, else the form to join, filled in. */
  const openInvite = async () => {
    const said = await takeInvite().catch(() => null), read = said && readInvite(said);
    if (!read || signal?.aborted) return;
    for (const box of root.querySelectorAll('dialog[open]')) box.close();
    const place = app.places.find(p => p.saved.room === read.room && p.saved.server === read.server);
    if (place) {
      if (read.secret) place.chat.cameWithSecret(read.secret);
      goRoom(place);
    } else go({ screen: 'add', invite: said });
  };
  /** The camera, until it sees an invite: `take(text)`. */
  const scanInvite = take => {
    const stop = new AbortController(), picture = h('video', {}), says = h('p', { role: 'status' }, text.scanHow);
    const box = h('dialog', { class: 'viewer scan', 'aria-label': text.scan, onclose: () => { stop.abort(); box.remove(); } },
      h('header', { class: 'top' }, iconButton('back', text.back, () => box.close(), 'back'), h('div', { class: 'titles' }, h('h1', {}, text.scan))), picture, says);
    root.append(box);
    box.showModal();
    scan(picture, engine, { signal: stop.signal, take: said => Boolean(readInvite(said)?.server) || void (says.textContent = text.badCode) }).then(said => {
      if (said === null) return;
      box.close();
      take(said);
    }, error => {
      console.warn('scan:', error);
      if (stop.signal.aborted) return;
      box.close();
      toast(textsFor(lang, computer).failed.camera);
    });
  };
  /** Makes a room and goes in: `newRoom` with this page's own. */
  const roomForm = own => newRoom(app, { text: text.newRoom, titleMax: TITLE_MAX, solve: engine.solveTask, ...own, made: room => own.made({ ...room, secret: newSecret() }) });
  const labelled = (said, field) => h('label', {}, h('span', {}, said), field);
  const addScreen = () => {
    const name = h('input', { value: app.myName, required: computer || onlyHere !== false, maxlength: NAME_MAX, autocomplete: 'nickname' });
    const code = h('input', { value: at.invite ?? '', autocomplete: 'off', autocapitalize: 'off', spellcheck: 'false' });
    const to = invitedTo(code);
    const known = app.places[0]?.saved.server ?? OFFICIAL[0].url;
    const enter = room => enterRoom(room, name.value.trim());
    const scanned = said => {
      code.value = said;
      to.update();
      form.requestSubmit();
    };
    const form = h('form', { onsubmit: e => {
      e.preventDefault();
      const read = readInvite(code.value);
      if (!read) return toast(text.badCode);
      enter({ ...read, server: read.server ?? known });
    } }, labelled(text.name, name), h('button', { type: 'button', class: 'plain', onclick: () => scanInvite(scanned) }, icon('qr'), text.scan), labelled(text.code, code), to, h('button', { class: 'main' }, text.join));
    const node = h('section', { class: 'room' }, top(text.add), h('div', { class: 'scroll' }, form,
      h('h2', { class: 'or' }, text.make), roomForm({ name: () => name.reportValidity() ? name.value.trim() || app.myName || 'phone' : null, made: enter })));
    node.update = () => {};
    return node;
  };

  const searchScreen = () => {
    let found = null;
    const field = h('input', { type: 'search', 'aria-label': text.search, placeholder: text.search, autocomplete: 'off', oninput: () => { found = field.value.trim() ? app.search(field.value.trim()) : null; results.update(); } });
    const results = part('div', { class: 'rows' }, () => found, now => now && (now.length ? now.map(m => {
      const place = app.places.find(p => p.conv === m.conv), key = app.other(m.conv);
      const where = place?.label ?? (key ? app.name(key) : null);
      return where && row(face(app.name(m.author), m.author, 48), where, `${day.format(m.ts)} \u00b7 ${lastLine(m)}`, { act: () => place ? goRoom(place) : goPrivate(m.conv) });
    }) : h('p', { class: 'quiet' }, text.nothing)));
    const node = h('section', { class: 'room' }, h('header', { class: 'top' }, iconButton('back', text.back, back, 'back'), field), results);
    node.update = () => {};
    queueMicrotask(() => field.focus());
    return node;
  };

  // ---- Settings

  const select = (label, options, now, act) => {
    const made = h('select', { 'aria-label': label, onchange: () => act(made.value) }, Object.entries(options).map(([value, said]) => h('option', { value, selected: value === now }, said)));
    return made;
  };
  const qualities = () => ({ [AUTO]: text.auto, ...Object.fromEntries(Object.entries(QUALITIES).map(([q, said]) => [q, said ?? text.own])) });
  const flip = (said, on, act) => h('button', { type: 'button', class: 'set', role: 'switch', 'aria-checked': String(on), onclick: act }, h('span', { class: 'space' }, said), h('span', { class: 'switch' }));
  const choose = (said, options, now, act) => h('label', { class: 'set' }, h('span', { class: 'space' }, said), select(said, options, now, act));
  const act = (said, value, does) => h('button', { type: 'button', class: 'set', onclick: does }, h('span', { class: 'space' }, said), value && h('span', { class: 'sub' }, value), icon('next', 18));
  const group = (said, ...rows) => h('section', { class: 'group' }, h('h2', {}, said), h('div', {}, ...rows.filter(Boolean)));

  const worker = () => navigator.serviceWorker.ready;
  const turnOn = async () => {
    // The question to the person must come in the tap: the worker is ready by then.
    try { push = await subscribe(await worker()); } catch (error) { return toast(error.message === 'refused' ? text.refusedPush : text.noPush); }
    app.setPush(push);
    update();
  };
  /** The installed app's own question about notifications: the phone's comes only after a tap, and in the settings few find it. */
  const offerPush = async on => {
    if (push || signal?.aborted) return;
    const [was, asked] = await Promise.all(['push', 'askedPush'].map(kept.get));
    if (!toAsk({ able: Boolean(globalThis.Notification && on.pushManager), permission: globalThis.Notification?.permission, was, asked })) return;
    let turning = null;
    const box = h('dialog', { class: 'offer', 'aria-label': text.offer.title, onclose: async () => {
      box.remove();
      await turning;
      // Answered, also by "back": from now on it is in the settings.
      await kept.set({ askedPush: true, ...!push && was ? { push: null } : {} }).catch(() => {});
    } }, icon('bell', 40), h('h2', {}, text.offer.title), h('p', {}, text.offer.what), h('p', { class: 'quiet' }, text.offer.more),
    h('button', { type: 'button', class: 'main', onclick: () => { turning = turnOn(); box.close(); } }, text.offer.yes), h('button', { type: 'button', class: 'plain', onclick: () => box.close() }, text.offer.no));
    root.append(box);
    box.showModal();
  };
  const turnOff = async () => {
    await unsubscribe(await worker()).catch(() => {});
    push = null;
    app.setPush(null);
    update();
  };
  const tell = async (what, on) => {
    push = { ...push, chosen: true, on: ALL.filter(w => w === what ? on : push.on.includes(w)) };
    app.setPush(push);
    update();
    await kept.set({ push }).catch(() => toast(text.notKept));
  };
  const saveFile = async () => {
    const [profile, name] = [await kept.get('profile'), 'backseat-profile.json'];
    const file = new File([writeProfile(profile, engine, engine.save())], name, { type: 'application/json' });
    // A Mac's share sheet has no "save to a file".
    if (!computer && navigator.canShare?.({ files: [file] })) {
      try { await navigator.share({ files: [file] }); } catch { return; }
    } else {
      const url = URL.createObjectURL(file);
      h('a', { href: url, download: name }).click();
      setTimeout(() => URL.revokeObjectURL(url), 60_000);
    }
    onlyHere = false;
    await kept.set({ onlyHere }).catch(() => toast(text.notKept));
    update();
  };
  const askSaveFile = () => ask(text.fileSecret, saveFile);
  const openInstall = async () => {
    let by = installing.way();
    if (by === 'button') {
      if (await installing.now()) return;
      by = 'menu';
    }
    openSheet(text.installApp, null, h('p', {}, text.installBy[by]),
      by === 'dock' && h('button', { type: 'button', class: 'main', onclick: () => { sheet.close(); askSaveFile(); } }, text.saveFile));
  };
  const setTheme = theme => { document.documentElement.dataset.theme = theme; setSettings({ theme }); };
  const settingsState = () => ({ settings, push: push?.on ?? null, fetched: files.fetched, install: computer && installing.way() !== null });
  /** The settings' groups, by name; false: none now. */
  const settingGroups = () => ({
    voice: group(text.voiceAndWatching, flip(text.holdToTalk, settings.hold, () => setHold(!settings.hold)), flip(text.suppress, settings.suppress, async () => {
      setSettings({ suppress: !settings.suppress });
      if (app.track) newMic();
    }), choose(text.quality, qualities(), settings.quality, quality => setSettings({ quality })),
    mobileKnown() && choose(text.mobile, Object.fromEntries(Object.entries(qualities()).filter(([q]) => q !== AUTO)), settings.mobile, mobile => setSettings({ mobile }))),
    notifications: group(text.notifications, ...push ? [
      ...['private', 'room', 'stream', 'voice'].map(what => flip(text.tell[what], push.on.includes(what), () => tell(what, !push.on.includes(what)))),
      flip(text.lockText, settings.lockText, () => setSettings({ lockText: !settings.lockText })), act(text.turnOff, null, turnOff),
    ] : [act(text.turnOn, null, turnOn)]),
    pictures: Object.keys(settings.pictures).length > 0 && group(text.pictures, ...Object.entries(settings.pictures).map(([whom, called]) => flip(called, true, () => setSettings({ pictures: Object.fromEntries(Object.entries(settings.pictures).filter(([w]) => w !== whom)) })))),
    profile: group([text.profile, app.myName].filter(Boolean).join(', '), act(text.key, app.me.slice(0, 8), () => copy(app.me)), flip(text.showAway, settings.showAway, () => { setSettings({ showAway: !settings.showAway }); tellAway(); }), act(text.again, null, signIn), act(text.saveFile, null, askSaveFile), computer && installing.way() && act(text.installApp, null, openInstall)),
    look: group(text.look, pc ? pc.themes() : choose(text.theme, text.themes, settings.theme, setTheme),
      choose(STRINGS[lang].language, Object.fromEntries(Object.entries(STRINGS).map(([code, { name }]) => [code, name])), lang, async language => { await kept.set({ language }); location.reload(); }),
      files.fetched > 0 && act(text.kept, size(files.fetched), () => ask(text.forget(size(files.fetched)), () => files.forget().catch(() => toast(text.notKept))))),
  });
  /** What it is under, where its code is, and the licenses of all that is in it (build.sh writes them). */
  const about = () => [h('p', { class: 'quiet' }, text.build(VERSION, BUILD), h('br'), text.free), h('p', { class: 'quiet legal' },
    h('a', { href: SOURCE, target: '_blank', rel: 'noopener noreferrer' }, text.source), h('button', { type: 'button', onclick: openLicenses }, text.licenses))];
  // In a sheet, not as a page: an installed app has no way back from one.
  const openLicenses = async () => {
    const got = await fetch('pkg/licenses.txt').then(answer => answer.ok ? answer.text() : null).catch(() => null);
    if (got === null) return toast(text.noLicenses);
    openSheet(text.licenses, null, h('pre', { class: 'licenses', tabindex: 0 }, got));
  };
  const settingsScreen = () => {
    const all = part('div', { class: 'scroll' }, settingsState, () => [...Object.values(settingGroups()), ...about()]);
    const node = h('section', { class: 'room' }, h('header', { class: 'home' }, h('h1', { class: 'brand' }, text.settings)), all);
    node.update = () => all.update();
    return node;
  };

  const homeScreen = () => {
    const node = h('section', { class: 'nothing' }, h('p', { class: 'quiet' }, text.choose));
    node.update = () => {};
    return node;
  };
  const SCREENS = { home: homeScreen, room: roomScreen, private: privateScreen, folk: folkScreen, people: peopleScreen, add: addScreen, search: searchScreen, settings: settingsScreen };

  if (computer) {
    pc = desktop(root, app, {
      text, settings, clock, day, placed, nameMax: NAME_MAX, titleMax: TITLE_MAX, about, at: () => at, holding: () => holding, flowing: () => flowing, update: () => update(),
      goRoom, goPrivate, goHome: () => go({ screen: 'home' }), goAdd: () => go({ screen: 'add' }), back, enter: enterRoom, make: own => roomForm({ ...own, made: room => enterRoom(room, own.name()) }), from, shutOut, changePassword,
      invitedTo, invite, copy, toast, warnings, warned, whyNot, openSecurity, linking, hiddenHint, overServer, remove: place => ask(text.removeSure(place.label), () => removeRoom(place)),
      chat, attachments, undo, lastLine, saidIn, lasting, watch, joinVoice, leave, openVoice, talkButton,
      openQuality, setFull, streamHeard: () => streamSound && settings.streamLoud > 0,
      muteStream: () => { if (!settings.streamLoud) { settings.streamLoud = 100; streamSound = true; setSettings({}); } else streamSound = !streamSound; playStream(); update(); },
      streamLoud: loud => { loudness.ready(alone); settings.streamLoud = loud; streamSound ||= loud > 0; playStream(); update(); },
      setSettings, setTheme, settingGroups, settingsState, onair, canStream, stream: place => openOwn(place)(),
    });
    Object.assign(SCREENS, pc.screens);
  }

  // ---- Drawing

  const main = h('main', { class: 'screen' });
  noZoom();
  root.append(news, guard, ...pc ? [pc.rail, pc.side, main] : [list, main, foot, tabs], stage, h('div', { class: 'layer' }, banner, toasts));
  ownTaps(root, stage, { signal });
  if (!computer) {
    /** The page goes with the finger, over what "back" leads to; `box`: an open window goes instead. */
    const begin = () => {
      const box = [...root.querySelectorAll('dialog[open]')].at(-1), moved = box ?? root, of = screen;
      const last = !box && here.length > 1 && here.at(-2).screen !== 'home' ? passed[here.length - 2] : null;
      const under = last && h('div', { class: 'under', inert: true, 'aria-hidden': 'true' }, last.node);
      if (under) { main.after(under); for (const [e, y] of last.scrolled) e.scrollTop = y; }
      moved.classList.add('slides');
      if (!box && !under) root.classList.add('bares');
      let timer = 0;
      const to = far => { moved.style.setProperty('--far', `${far}px`); moved.style.setProperty('--gone', Math.min(1, far / innerWidth)); };
      const over = () => {
        clearTimeout(timer);
        slide = null;
        under?.remove();
        moved.classList.remove('slides', 'settles');
        root.classList.remove('bares');
        for (const name of ['--far', '--gone']) moved.style.removeProperty(name);
        placeStage();
      };
      return {
        settles: false, over,
        // Another screen came meanwhile: that one stays.
        stale: () => of !== screen || (box && !box.open),
        to,
        settle(press) {
          this.settles = true;
          moved.classList.add('settles');
          to(press ? innerWidth : 0);
          timer = setTimeout(() => {
            this.settles = false;
            if (!press || this.stale()) return over();
            press();
            // The way back may take the browser a moment (`goBack`); a window is closed at once.
            if (slide === this) box ? over() : timer = setTimeout(over, 1200);
          }, matchMedia('(prefers-reduced-motion: reduce)').matches ? 0 : SETTLE_MS);
        },
      };
    };
    backSwipe(root, {
      signal,
      // The one of what lies on top; the main screens have none, and the whole screen of a stream has its own way out.
      button: () => {
        if (full || writing || slide?.settles) return null;
        const found = ([...root.querySelectorAll('dialog[open]')].at(-1) ?? screen).querySelector('.top > button:first-child');
        // On a tablet a room has none: the list is there. (While something is written it is only out of sight.)
        return found && (found.getClientRects().length || root.classList.contains('typing')) ? found : null;
      },
      show: far => { slide ??= begin(); if (!slide.stale()) slide.to(far); },
      end: press => { if (slide?.stale()) slide.over(); else slide?.settle(press); },
    });
  }
  app.setHold(settings.hold);
  let asked = false;
  const update = () => {
    if (asked) return;
    asked = true;
    // Not `requestAnimationFrame`: voice goes on behind another app, with nothing drawn.
    queueMicrotask(() => {
      asked = false;
      if (at.place && !app.places.includes(at.place)) return go({ screen: 'home' });
      hear();
      see();
      keepAwake();
      rows.update();
      if (!holding) {
        bar.update();
        onair.update();
        ownView?.update();
      }
      showTalking();
      tabs.update();
      pc?.update();
      sheet?.update();
      news.update();
      guard.update();
      banner.update();
      root.classList.toggle('speaking', app.speaking !== null);
      root.classList.toggle('tabbed', at.screen in TABS);
      root.classList.toggle('docked', foot.querySelector('button') !== null);
      screen?.update();
      stage.update();
    });
  };
  app.addEventListener('change', () => { tellAway(); update(); });
  app.addEventListener('moved', () => toast(text.moved));
  app.addEventListener('asked', e => streamLog?.say(`asked again${e.detail.anew ? ', anew' : ''}`));
  app.addEventListener('no-stream', () => toast(text.noStream));
  app.addEventListener('relay-level', e => toast(text.relay[e.detail]));
  app.addEventListener('not-kept', () => toast(text.notKept));

  // Who talks.
  setInterval(async () => {
    if (!app.speaking) talking.clear();
    if (!app.speaking || document.hidden) return;
    const { voice, links } = app.speaking;
    await Promise.all(voice.heard.map(async peer => {
      const id = links.track(peer, 'voice')?.id;
      const said = [...(await links.stats(peer))?.values() ?? []].find(s => s.type === 'inbound-rtp' && s.kind === 'audio' && s.trackIdentifier === id);
      if (said?.audioLevel > TALKING) talking.add(peer); else talking.delete(peer);
    }));
    for (const id of talking) if (!voice.members.has(id)) talking.delete(id);
    showTalking();
  }, LEVEL_MS);

  // Whether this person is here, for the others.
  let touchedAt = Date.now(), hiddenAt = document.hidden ? Date.now() : null;
  const tellAway = () => app.setAway(settings.showAway ? awaySince({ hiddenAt, touchedAt, speaking: app.speaking !== null || app.live !== null, watching: app.watching !== null, now: Date.now() }) : null);
  const tellHere = () => app.setHere(atHand({ computer, hiddenAt, focused: document.hasFocus(), touchedAt, watching: app.watching !== null, now: Date.now() }));
  const touched = () => { touchedAt = Date.now(); tellAway(); tellHere(); };
  for (const type of ['pointerdown', 'keydown', 'wheel']) document.addEventListener(type, touched, { passive: true, capture: true });
  if (computer) {
    // A browser also says that the mouse moved when the page moved under it.
    let mouse = '';
    document.addEventListener('pointermove', e => {
      const now = `${e.screenX} ${e.screenY}`;
      if (mouse !== now) touched();
      mouse = now;
    }, { passive: true, capture: true });
    addEventListener('focus', touched);
    addEventListener('blur', tellHere);
  }
  tellHere();
  // A stream over the server's relay uses its traffic: not for nobody.
  const still = new Still();
  let question = null;
  const lookStill = () => {
    const said = still.look({ small: smallNow(), touchedAt, hiddenAt, now: Date.now() });
    if (!said) return;
    question?.close();
    question = null;
    if (said === 'here') return;
    const { place, watch: { streamer } } = app.watching;
    if (said === 'ask') question = ask(text.stillThere, () => {}, text.stopWatching, () => app.unwatch());
    else {
      app.unwatch();
      question = ask(text.stoppedFor[said], () => watch(place, streamer), text.no);
    }
  };
  setInterval(() => { lookStill(); tellHere(); }, STILL_MS);
  document.addEventListener('visibilitychange', () => {
    // First with how it was: a phone may have stopped the page, and its clock, meanwhile.
    lookStill();
    hiddenAt = document.hidden ? Date.now() : null;
    touched();
  });
  setInterval(() => { tellAway(); if (!document.hidden) update(); }, AWAY_MS);

  /** The page came to the front: what the phone stopped goes on. */
  const front = async () => {
    if (document.hidden) return;
    app.hurry();
    app.view(at.conv ?? null);
    loudness.wake();
    playAll();
    update();
    // One the page was opened with, or that came to a page that only says that Backseat is open here.
    openInvite();
    const tag = await kept.get('open').catch(() => null);
    if (!tag) return;
    await kept.set({ open: null });
    goTag(tag);
  };
  document.addEventListener('visibilitychange', front, { signal });
  inviting?.addEventListener('came', openInvite, { signal });
  // Files dropped on the page would open in place of it, and end voice with it.
  const dropped = e => {
    if (!e.dataTransfer?.types.includes('Files')) return;
    e.preventDefault();
    if (e.type === 'drop' && at.conv && e.dataTransfer.files.length) composerTakes?.([...e.dataTransfer.files]);
  };
  if (computer) for (const type of ['dragover', 'drop']) document.addEventListener(type, dropped, { signal });
  document.addEventListener('click', () => {
    loudness.wake();
    if (refused && app.watching) playStream();
  }, { capture: true, signal });
  navigator.serviceWorker?.addEventListener('message', front, { signal });
  addEventListener('popstate', restore, { signal });
  // The others see at once that this page is over, not when the server misses it.
  let left = false;
  addEventListener('pagehide', () => { left = true; endOwn(); app.quit(); }, { signal });
  // The browser kept the page as it was and shows it again. Not a reload: with another document
  // beside it in the history an iPhone went round and round.
  const comeBack = ({ type }) => {
    // Safari's page is still "hidden" as it says that it shows it.
    if (!left || (document.hidden && type !== 'pageshow')) return;
    left = false;
    app.again();
    if (!same(trail(), here)) restore();
    update();
  };
  for (const [target, type] of [[globalThis, 'pageshow'], [document, 'visibilitychange'], [globalThis, 'focus']]) target.addEventListener(type, comeBack, { signal });
  // The keyboard takes its part of the page (an iPhone tells it only so).
  let tallest = 0, widest = 0;
  const fitScreen = () => {
    const said = inSightOf(visualViewport), { height } = said;
    // With no keyboard nothing is moved, whatever an iPhone still says after one or after a turn: what is drawn and what is touched would part.
    const top = document.activeElement?.matches('textarea, input') ? said.top : 0;
    if (!top && scrollY) scrollTo(0, 0);
    root.style.setProperty('--height', `${height}px`);
    root.style.setProperty('--top', `${top}px`);
    // While one writes on a phone, the title and the voice's bar leave their place to the chat.
    const width = document.documentElement.clientWidth;
    tallest = width === widest ? Math.max(tallest, height) : height;
    widest = width;
    const was = root.classList.contains('typing'), typing = !computer && document.activeElement?.tagName === 'TEXTAREA' && tallest - height > KEYBOARD;
    root.classList.toggle('typing', typing);
    root.style.setProperty('--keyboard', `${typing ? tallest - height : 0}px`);
    // An Android's own "back" hides the keyboard and leaves the field as it was.
    if (was && !typing && (writing || aside)) document.activeElement.blur();
    placeStage();
  };
  // Not once these screens are gone: the page of the camera scrolls by itself.
  for (const type of ['resize', 'scroll']) globalThis.visualViewport?.addEventListener(type, fitScreen, { signal });
  if (globalThis.visualViewport) fitScreen();
  // An iPhone that is turned says sizes on the way, and not always the last ones: looked at again.
  upright.addEventListener('change', () => { for (const ms of [100, 400, 1000]) setTimeout(fitScreen, ms); }, { signal });

  navigator.serviceWorker?.ready.then(async on => {
    const mine = await subscription(on);
    push = mine;
    if (mine) app.setPush(mine);
    update();
    // Someone new is asked once in a room: before it there is nothing to be told of.
    if (installing.installed && app.places.length) await offerPush(on);
  }).catch(() => {});
  installing.changed = () => update();
  open();
  if (computer && !app.places.length) go({ screen: 'add' });
  // As the program opens: in the room one was in last.
  else if (computer && same(trail(), [{ screen: 'home' }])) kept.get('lastRoom').then(last => { if (at.screen === 'home') goRoom(app.places.find(p => p.conv === last) ?? app.places[0], true); }).catch(() => {});
  front();
}
