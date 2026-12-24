// The phone check (check.html): what this phone's browser really does, in a report to copy.
// Not a part of the app; nothing here is sent anywhere but into the room joined.

import { RoomChat } from './chat.js';
import { Links } from './links.js';
import { newProfile } from './profile.js';
import { scan } from './qr.js';
import { Room } from './room.js';

const $ = id => document.getElementById(id);
const started = performance.now();
const seconds = () => ((performance.now() - started) / 1000).toFixed(1);

function report(...words) {
  $('report').textContent += `${seconds()} ${words.join(' ')}\n`;
}

/** Runs what a button asks for; what goes wrong is in the report. */
function on(id, event, act) {
  $(id).addEventListener(event, async e => {
    try { await act(e); } catch (error) { report(`${id}: ${error.name}: ${error.message}`); }
  });
}

const engine = import('../pkg/chat_web.js').then(async module => { await module.default(); return module; });

const listen = track => {
  const audio = new Audio();
  audio.srcObject = new MediaStream([track]);
  audio.play().catch(error => report('звук не грає:', error.message));
  return audio;
};

const codecs = () => [...new Set((RTCRtpReceiver.getCapabilities('video')?.codecs ?? []).map(c => c.mimeType.slice(6)))];

report(navigator.userAgent);
report('встановлено:', matchMedia('(display-mode: standalone)').matches || navigator.standalone === true);
report('відео:', codecs().join(' '));
report('вбудований QR:', 'BarcodeDetector' in window, '; не гасити екран:', 'wakeLock' in navigator);
engine.then(() => report('рушій чату запущено'), error => report('рушій чату:', error.message));

for (const type of ['visibilitychange', 'freeze', 'resume']) {
  document.addEventListener(type, () => report(type === 'visibilitychange' ? (document.hidden ? 'сховано' : 'видно') : type));
}

// Asked for again each time the page is shown: the browser drops it with the screen.
let awake = null;
async function keepAwake() {
  if (!$('awake').checked) { await awake?.release(); awake = null; return; }
  if (document.hidden) return;
  awake = await navigator.wakeLock.request('screen');
  report('екран не гасне');
  awake.addEventListener('release', () => report('екран знову може гаснути'));
}
on('awake', 'change', keepAwake);
document.addEventListener('visibilitychange', () => { if ($('awake').checked) keepAwake().catch(error => report('екран:', error.message)); });

/** The microphone, its mutes in the report. */
async function microphone() {
  const stream = await navigator.mediaDevices.getUserMedia({ audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true } });
  const [track] = stream.getAudioTracks();
  for (const type of ['mute', 'unmute', 'ended']) track.addEventListener(type, () => report('мікрофон:', type));
  return track;
}

// 1. The microphone goes over a connection of the page with itself, and a quiet tone comes back
// over the other way: as a call, with nobody needed.
let test = null;

async function startLock() {
  const mic = await microphone();
  const sound = new AudioContext();
  await sound.resume();
  const tone = sound.createOscillator(), quiet = sound.createGain(), out = sound.createMediaStreamDestination();
  quiet.gain.value = 0.05;
  tone.connect(quiet).connect(out);
  tone.start();
  const [near, far] = [new RTCPeerConnection(), new RTCPeerConnection()];
  near.onicecandidate = e => e.candidate && far.addIceCandidate(e.candidate);
  far.onicecandidate = e => e.candidate && near.addIceCandidate(e.candidate);
  near.ontrack = e => { test.audio = listen(e.track); };
  test = { mic, sound, near, far, audio: null, last: null };
  near.addTrack(mic, new MediaStream([mic]));
  far.addTrack(out.stream.getAudioTracks()[0], out.stream);
  await near.setLocalDescription();
  await far.setRemoteDescription(near.localDescription);
  await far.setLocalDescription();
  await near.setRemoteDescription(far.localDescription);
  test.timer = setInterval(() => measure(), 1000);
  report('почато');
}

/** What went out of the microphone and came to the speaker since the last time. */
async function measure() {
  const now = { at: performance.now(), sent: 0, energy: 0, came: 0 };
  for (const s of (await test.near.getStats()).values()) {
    if (s.type === 'outbound-rtp') now.sent = s.packetsSent;
    if (s.type === 'media-source') now.energy = s.totalAudioEnergy ?? 0;
    if (s.type === 'inbound-rtp') now.came = s.packetsReceived;
  }
  const { last } = test;
  test.last = now;
  if (!last) return;
  const span = (now.at - last.at) / 1000;
  const loud = 10 * Math.log10((now.energy - last.energy) / span + 1e-9);
  report(`${document.hidden ? 'сховано' : 'видно'} ${span.toFixed(1)} с: мікрофон ${loud.toFixed(0)} дБ, надіслано ${now.sent - last.sent}, отримано ${now.came - last.came}, звук ${test.audio?.paused ? 'стоїть' : 'грає'}`);
}

on('lock', 'click', async () => {
  if (!test) {
    await startLock();
    $('lock').textContent = 'Готово';
    return;
  }
  clearInterval(test.timer);
  await measure();
  test.mic.stop();
  test.near.close();
  test.far.close();
  await test.sound.close();
  test = null;
  $('lock').textContent = 'Почати';
  report('закінчено; чи було чути тон при заблокованому екрані, допиши сам');
});

// 2. The camera. What the code says may be a secret: only its length is in the report.
on('qr', 'click', async () => {
  $('camera').hidden = false;
  try {
    const from = performance.now();
    const text = await scan($('camera'), await engine, { signal: AbortSignal.timeout(60000) });
    report(text ? `QR прочитано за ${((performance.now() - from) / 1000).toFixed(1)} с, знаків: ${text.length}` : 'QR не прочитано за 60 с');
  } finally {
    $('camera').hidden = true;
  }
});

// 3. A room, as a new person each time.
let place = null;

on('join', 'click', async () => {
  // As the server reads an invite's code: the letters that look like digits are digits.
  const code = $('room').value.toUpperCase().replace(/[^A-Z0-9]/g, '').replace(/O/g, '0').replace(/[IL]/g, '1').replace(/U/g, 'V');
  if (!code) throw new Error('немає коду кімнати');
  const loaded = await engine;
  $('join').disabled = true;
  const room = new Room($('server').value.trim(), { room: code, name: $('name').value.trim() || 'phone' });
  const links = new Links(room, { iceServers: [{ urls: 'stun:stun.l.google.com:19302' }] });
  const chat = new RoomChat(loaded, { profile: newProfile(loaded), name: $('name').value.trim() || 'phone', room: code, links });
  place = { room, links, chat, mic: null };
  room.addEventListener('welcome', e => { $('inside').hidden = false; report('у кімнаті, інших:', e.detail.peers.length); });
  room.addEventListener('down', () => report('немає сервера, пробую знову'));
  room.addEventListener('error', e => report('сервер:', e.detail));
  links.addEventListener('open', e => report('з’єднано з', e.detail.peer));
  links.addEventListener('closed', e => report('з’єднання закрито:', e.detail.peer));
  links.addEventListener('track', e => {
    const { what, track } = e.detail;
    if (what !== 'video') listen(track);
    else { $('stream').srcObject = new MediaStream([track]); $('stream').play().catch(() => {}); }
  });
  chat.addEventListener('peer', e => report('чат є з', e.detail.name));
  chat.addEventListener('message', e => report(`${e.detail.message.name}: ${e.detail.message.text}`));
  room.addEventListener('signal', e => { if (place.mic && e.detail.kind === 'c/hi') room.signal(e.detail.from, 'c/hi', ''); });
});

on('voice', 'click', async () => {
  const { room, links } = place;
  place.mic = await microphone();
  links.setMic(place.mic);
  for (const peer of room.peers.keys()) {
    room.signal(peer, 'c/hi', 'join');
    if (room.id < peer) room.signal(peer, 'c/via');
  }
  $('voice').disabled = true;
  report('у голосі');
});

let watching;
on('watch', 'click', () => {
  const { room, links } = place;
  const streamer = [...room.peers.values()].find(p => p.streaming);
  if (!streamer) throw new Error('ніхто не стрімить');
  room.send({ type: 'subscribe', streamer: streamer.id, quality: '720p30 2000' });
  $('stream').hidden = false;
  report('дивлюся', streamer.name);
  clearInterval(watching);
  watching = setInterval(async () => {
    const all = [...(await links.stats(streamer.id))?.values() ?? []];
    const video = all.find(s => s.type === 'inbound-rtp' && s.kind === 'video');
    if (video) report(`стрім: ${all.find(s => s.id === video.codecId)?.mimeType ?? '?'} ${video.frameWidth ?? 0}x${video.frameHeight ?? 0}, кадрів ${video.framesDecoded}, втрачено ${video.packetsLost}, завмирань ${video.freezeCount ?? '?'}`);
  }, 5000);
});

on('say', 'submit', e => {
  e.preventDefault();
  place.chat.send(place.chat.room, $('text').value);
  $('text').value = '';
});

// 4. Notifications: one of the page's own, and the address for one sent from outside. That
// address and its key are made for this check alone and go with "forget".
report('сповіщення:', window.Notification?.permission ?? 'немає', '; push:', 'PushManager' in window, '; число на значку:', 'setAppBadge' in navigator);

const ownScope = './check/';

/** What the worker noted, also while this page slept, once each. */
async function notes() {
  const log = await caches.open('check');
  for (const key of await log.keys()) {
    const kept = await log.match(key);
    if (await log.delete(key)) report('сповіщення:', await kept.text());
  }
}
navigator.serviceWorker?.addEventListener('message', () => notes());
document.addEventListener('visibilitychange', () => { if (!document.hidden) notes(); });
if ('caches' in window) notes();

/** The check's own worker, running. The permission is asked first: iOS wants it in the tap. */
async function worker() {
  if (!window.Notification) throw new Error('немає сповіщень (на iPhone вони є лише у встановленому застосунку)');
  const allowed = await Notification.requestPermission();
  report('дозвіл:', allowed);
  if (allowed !== 'granted') throw new Error('сповіщення не дозволено');
  const own = await navigator.serviceWorker.register('check-sw.js', { scope: ownScope });
  const starting = own.installing ?? own.waiting;
  if (!own.active) await new Promise(done => starting.addEventListener('statechange', () => own.active && done()));
  return own;
}

on('notify', 'click', async () => {
  const own = await worker();
  own.active.postMessage({ after: 10000 });
  report('сповіщення за 10 с');
});

on('address', 'click', async () => {
  const own = await worker();
  await (await own.pushManager.getSubscription())?.unsubscribe();
  const pair = await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign']);
  const applicationServerKey = await crypto.subtle.exportKey('raw', pair.publicKey);
  const to = await own.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey });
  report('адреса:', JSON.stringify({ to, key: await crypto.subtle.exportKey('jwk', pair.privateKey) }));
});

on('forget', 'click', async () => {
  const own = await navigator.serviceWorker.getRegistration(ownScope);
  await (await own?.pushManager.getSubscription())?.unsubscribe();
  await own?.unregister();
  await navigator.clearAppBadge?.();
  report('адресу прибрано');
});

on('copy', 'click', async () => {
  await navigator.clipboard.writeText($('report').textContent);
  $('copy').textContent = 'Скопійовано';
});
