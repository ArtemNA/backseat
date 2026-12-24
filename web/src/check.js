// The phone check (check.html): what this phone's browser really does, in a report to copy.
// Not a part of the app; nothing here is sent anywhere but into the room joined.

import { RoomChat } from './chat.js';
import { Links } from './links.js';
import { newProfile } from './profile.js';
import { scan } from './qr.js';
import { Room } from './room.js';
import { VIDEO } from './sdp.js';

const $ = id => document.getElementById(id);

// The report and the summary outlive the page (a phone ends it when it likes) until "again".
// The push address is apart: it goes with "forget".
const keep = (key, value) => { try { localStorage.setItem(key, value); } catch { /* shown, not kept */ } };
const kept = key => { try { return localStorage.getItem(key) ?? ''; } catch { return ''; } };
let log = kept('check-report');
const results = JSON.parse(kept('check-results') || '{}');

function report(...words) {
  log += `${new Date().toLocaleTimeString('uk')} ${words.join(' ')}\n`;
  keep('check-report', log);
  $('report').textContent = log;
}

/** A line of the summary: `good` true, false, or null for what could not be tried. */
function result(what, good, text) {
  results[what] = `${good === null ? '–' : good ? '✓' : '✗'} ${what}: ${text}`;
  keep('check-results', JSON.stringify(results));
  showResults();
}

function showResults() {
  $('results').replaceChildren(...Object.values(results).map(text => Object.assign(document.createElement('li'), { textContent: text })));
}
showResults();

/** Runs what a button asks for, once at a time; what goes wrong is in the report. */
function on(id, event, act) {
  let busy = false;
  $(id).addEventListener(event, async e => {
    if (busy) return;
    busy = true;
    try { await act(e); } catch (error) { report(`${id}: ${error.name}: ${error.message}`); } finally { busy = false; }
  });
}

const pause = ms => new Promise(done => setTimeout(done, ms));

/** What `ready` gives once it is something, or null after `ms`. */
async function until(ready, ms) {
  for (const end = Date.now() + ms; Date.now() < end; await pause(200)) {
    const got = ready();
    if (got) return got;
  }
  return null;
}

const engine = import('../pkg/chat_web.js').then(async module => { await module.default(); return module; });

const listen = track => {
  const audio = new Audio();
  audio.srcObject = new MediaStream([track]);
  audio.play().catch(error => report('звук не грає:', error.message));
  return audio;
};

const codecs = () => [...new Set((RTCRtpReceiver.getCapabilities('video')?.codecs ?? []).map(c => c.mimeType.slice(6)))];

report('нова сторінка', navigator.userAgent);
navigator.userAgentData?.getHighEntropyValues(['model', 'platformVersion']).then(is => report('телефон:', is.model || '?', is.platformVersion), () => {});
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
  test = { mic, sound, near, far, audio: null, last: null, hidden: 0, heard: 0, wasHidden: false };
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
  // Seconds behind the lock (a page put to sleep there is measured when it wakes), and those
  // of them when the microphone gave any sound: a muted one gives none at all.
  if (document.hidden || test.wasHidden) {
    test.hidden += span;
    if (now.energy > last.energy) test.heard += span;
  }
  test.wasHidden = document.hidden;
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
  const { hidden, heard } = test;
  if (hidden < 5) result('Мікрофон при заблокованому екрані', null, 'екран не блокувався, спробуй ще раз');
  else result('Мікрофон при заблокованому екрані', heard > hidden * 0.8, `працював ${heard.toFixed(0)} з ${hidden.toFixed(0)} с`);
  test.mic.stop();
  test.near.close();
  test.far.close();
  await test.sound.close();
  test = null;
  $('lock').textContent = 'Почати';
  $('heard').hidden = false;
});

for (const [id, yes] of [['heard-yes', true], ['heard-no', false]]) {
  on(id, 'click', () => {
    result('Звук при заблокованому екрані', yes, yes ? 'чути' : 'не чути');
    $('heard').hidden = true;
  });
}

// 2. The camera. What the code says may be a secret: only its length is in the report.
on('qr', 'click', async () => {
  $('camera').hidden = false;
  try {
    const from = performance.now();
    const text = await scan($('camera'), await engine, { signal: AbortSignal.timeout(60000) }).catch(error => { result('Камера і QR', false, error.message); throw error; });
    result('Камера і QR', Boolean(text), text ? `прочитано за ${((performance.now() - from) / 1000).toFixed(1)} с, знаків: ${text.length}` : 'не прочитано за 60 с');
  } finally {
    $('camera').hidden = true;
  }
});

// 3. A room, as a new person each time: joins, writes, speaks, watches and leaves by itself.
const step = text => { $('step').textContent = text; report(text); };

on('join', 'click', async () => {
  $('join').disabled = true;
  let mic = null, room = null, links = null, chat = null, awakeHere = null;
  try {
    // In the tap, as the phone asks for it only then.
    mic = await microphone().catch(error => { report('мікрофон:', error.message); return null; });
    awakeHere = await navigator.wakeLock?.request('screen').catch(() => null);
    const loaded = await engine;
    // As the server reads an invite's code: the letters that look like digits are digits.
    const code = $('room').value.toUpperCase().replace(/[^A-Z0-9]/g, '').replace(/O/g, '0').replace(/[IL]/g, '1').replace(/U/g, 'V');
    for (const what of ['Кімната', 'Чат', 'Мій голос', 'Голос інших', 'Стрім']) delete results[what];
    let refused = '', welcome = false, proven = 0;
    const delivered = new Set(), sounds = [];

    step('Заходжу в кімнату. Сервер може прокидатися до хвилини');
    room = new Room($('server').value.trim(), { room: code, name: $('name').value.trim() || 'phone' });
    links = new Links(room, { iceServers: [{ urls: 'stun:stun.l.google.com:19302' }], without: JSON.parse(kept('not-shown') || '[]') });
    chat = new RoomChat(loaded, { profile: newProfile(loaded), name: $('name').value.trim() || 'phone', room: code, links });
    room.addEventListener('welcome', e => { welcome = true; report('у кімнаті, інших:', e.detail.peers.length); });
    room.addEventListener('down', () => report('немає сервера, пробую знову'));
    room.addEventListener('error', e => { refused = e.detail; report('сервер:', e.detail); });
    let opened = 0;
    links.addEventListener('open', e => { opened++; report('з’єднано з', e.detail.peer); });
    links.addEventListener('closed', e => report('з’єднання закрито:', e.detail.peer));
    links.addEventListener('track', e => {
      const { what, track } = e.detail;
      if (what !== 'video') sounds.push(listen(track));
      else { $('stream').srcObject = new MediaStream([track]); $('stream').play().catch(() => {}); }
    });
    chat.addEventListener('peer', () => { proven++; report('чат є'); });
    chat.addEventListener('delivered', e => delivered.add(e.detail.id));
    chat.addEventListener('message', e => report('повідомлення, знаків:', e.detail.message.text.length));
    let speaking = false;
    room.addEventListener('signal', e => { if (speaking && e.detail.kind === 'c/hi') room.signal(e.detail.from, 'c/hi', ''); });

    await until(() => welcome || refused, 90000);
    if (!welcome) return result('Кімната', false, refused ? `сервер не пустив: ${refused}` : 'сервер не відповів за 90 с');
    if (!room.peers.size) step('У кімнаті порожньо. Зайди в неї в Backseat на ПК, я чекаю 2 хвилини');
    if (!await until(() => room.peers.size, 120000)) return result('Кімната', null, 'зайшов, але там нікого не було, решту не перевірено');
    if ($('step').textContent.startsWith('У кімнаті порожньо')) step('Хтось зайшов, з’єднуюся');
    if (!await until(() => proven, 40000)) return result('Кімната', false, 'зайшов, але з’єднання з іншими немає');
    result('Кімната', true, 'зайшов і з’єднався');

    step('Пишу в чат');
    const id = chat.send(chat.room, 'Перевірка з телефона');
    const arrived = await until(() => delivered.has(id), 15000);
    result('Чат', Boolean(arrived), arrived ? 'повідомлення дійшло' : 'повідомлення не дійшло за 15 с');

    /** Packets of voice gone and come, over all the links. */
    const voice = async () => {
      const sum = { sent: 0, came: 0 };
      for (const peer of room.peers.keys()) {
        for (const s of (await links.stats(peer))?.values() ?? []) {
          if (s.type === 'outbound-rtp' && s.kind === 'audio') sum.sent += s.packetsSent;
          if (s.type === 'inbound-rtp' && s.kind === 'audio') sum.came += s.packetsReceived;
        }
      }
      return sum;
    };
    if (mic) {
      step('Я в голосі 15 секунд: скажи щось, а на ПК послухай');
      const before = await voice();
      speaking = true;
      links.setMic(mic);
      for (const peer of room.peers.keys()) {
        room.signal(peer, 'c/hi', 'join');
        if (room.id < peer) room.signal(peer, 'c/via');
      }
      await pause(15000);
      const after = await voice();
      const sent = after.sent - before.sent, came = after.came - before.came;
      report(`голос: надіслано ${sent}, отримано ${came}, звуків стоїть ${sounds.filter(s => s.paused).length}`);
      result('Мій голос', sent > 300, sent > 300 ? 'іде в кімнату' : 'майже нічого не пішло');
      result('Голос інших', came > 100 ? true : null, came > 100 ? 'приходить' : 'ніхто не був у голосі');
    } else result('Мій голос', false, 'мікрофон не дозволено');

    const streamer = [...room.peers.values()].find(p => p.streaming);
    if (!streamer) result('Стрім', null, 'ніхто не стрімив');
    else {
      step('Дивлюся стрім 20 секунд');
      $('stream').hidden = false;
      const watch = () => room.send({ type: 'subscribe', streamer: streamer.id, quality: '720p30 2000' });
      const format = pt => Object.keys(VIDEO).find(name => VIDEO[name].pt === pt) ?? '?';
      watch();
      const picture = async () => {
        const all = [...(await links.stats(streamer.id))?.values() ?? []];
        const video = all.find(s => s.type === 'inbound-rtp' && s.kind === 'video');
        const road = all.find(s => s.type === 'candidate-pair' && s.nominated && s.bytesReceived) ?? all.find(s => s.type === 'transport');
        return { bytes: road?.bytesReceived ?? 0, packets: video?.packetsReceived ?? 0, frames: video?.framesDecoded ?? 0, came: video?.framesReceived ?? 0, freezes: video?.freezeCount ?? 0, lost: video?.packetsLost ?? 0, size: `${video?.frameWidth ?? 0}x${video?.frameHeight ?? 0}`, codec: format(all.find(s => s.id === video?.codecId)?.payloadType), by: video?.decoderImplementation ?? '?' };
      };
      let formats = links.formats(streamer.id);
      report('стрім: спільні формати:', formats.join(' ') || 'немає');
      await pause(5000);
      let from = await picture();
      const dark = [];
      // Named by the browser, come and not shown: without it the app sends another. Chromium
      // does not say what came before it has shown any; then only H.264 is left, which every
      // phone shows.
      while (from.packets > 50 && !from.frames && formats.length > 1) {
        const bad = formats.includes(from.codec) ? [from.codec] : formats.filter(name => name !== 'H264');
        if (bad.length === formats.length) break;
        dark.push(...bad);
        report(`стрім: приходить (${from.packets} пакетів), а картинки немає; пробую без ${bad.join(' і ')}`);
        keep('not-shown', JSON.stringify([...new Set([...JSON.parse(kept('not-shown') || '[]'), ...bad])]));
        room.send({ type: 'unsubscribe', streamer: streamer.id });
        const before = opened;
        links.refuse(streamer.id, bad);
        if (!await until(() => opened > before, 40000)) break;
        formats = links.formats(streamer.id);
        watch();
        await pause(5000);
        from = await picture();
      }
      await pause(15000);
      const to = await picture();
      const rate = (to.frames - from.frames) / 15;
      const [track] = $('stream').srcObject?.getVideoTracks() ?? [];
      report(`стрім: ${to.codec} ${to.size}, декодер ${to.by}, пакетів ${to.packets}, кадрів прийшло ${to.came}, показано ${to.frames}, втрачено ${to.lost}, завмирань ${to.freezes}`);
      report(`стрім: усього даних за 15 с ${((to.bytes - from.bytes) / 1000).toFixed(0)} КБ, доріжка ${track ? `${track.readyState}${track.muted ? ', мовчить' : ''}` : 'немає'}, відео ${$('stream').paused ? 'стоїть' : 'грає'} ${$('stream').videoWidth}x${$('stream').videoHeight}`);
      // Much came over the connection and none of it as a picture: a format not in `formats`.
      const foreign = !to.packets && to.bytes - from.bytes > 500_000;
      result('Стрім', rate > 20, rate > 0 ? `${to.codec} ${to.size}, ${rate.toFixed(0)} кадрів/с, завмирань: ${to.freezes - from.freezes}${dark.length ? `; без ${dark.join(', ')}, бо картинки не було` : ''}`
        : foreign ? `іде у форматі, якого цей телефон не показує. У вікні стріму на ПК вибери ${formats[0] === 'H264' ? 'H.264' : formats.join(', ')}`
        : to.packets ? `${to.codec} приходить, але не показується` : 'нічого не приходить');
      room.send({ type: 'unsubscribe', streamer: streamer.id });
    }
  } catch (error) {
    result('Кімната', false, `перевірка зламалась: ${error.message}`);
    throw error;
  } finally {
    links?.stop();
    room?.leave();
    await chat?.stop();
    mic?.stop();
    await awakeHere?.release();
    $('stream').hidden = true;
    $('join').disabled = false;
    step('Готово, підсумок унизу');
  }
});

// 4. Notifications: one of the page's own, and the address for one sent from outside. That
// address and its key are made for this check alone and go with "forget".
report('сповіщення:', window.Notification?.permission ?? 'немає', '; push:', 'PushManager' in window, '; число на значку:', 'setAppBadge' in navigator);

const ownScope = './check/';

/** What the worker noted, also while this page slept, once each. */
async function readNotes() {
  const notes = await caches.open('check');
  for (const key of await notes.keys()) {
    const note = await notes.match(key);
    if (!await notes.delete(key)) continue;
    const text = await note.text();
    report('сповіщення:', text);
    const [, not, push] = text.match(/(не )?показано: (Backseat: push)?/) ?? [];
    if (text.includes('показано')) result(push ? 'Сповіщення ззовні' : 'Сповіщення', !not, not ? text : 'телефон його показав');
  }
}
navigator.serviceWorker?.addEventListener('message', () => readNotes());
document.addEventListener('visibilitychange', () => { if (!document.hidden) readNotes(); });
if ('caches' in window) readNotes();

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
  keep('check-address', JSON.stringify({ to, key: await crypto.subtle.exportKey('jwk', pair.privateKey) }));
  report('адреса є, вона піде у звіт');
});

on('forget', 'click', async () => {
  localStorage.removeItem('check-address');
  const own = await navigator.serviceWorker.getRegistration(ownScope);
  await (await own?.pushManager.getSubscription())?.unsubscribe();
  await own?.unregister();
  await navigator.clearAppBadge?.();
  report('адресу прибрано');
});

on('copy', 'click', async () => {
  const address = kept('check-address');
  await navigator.clipboard.writeText([Object.values(results).join('\n'), log, address && `адреса: ${address}`].filter(Boolean).join('\n\n'));
  $('copy').textContent = 'Скопійовано';
});

on('again', 'click', () => {
  log = '';
  for (const what of Object.keys(results)) delete results[what];
  keep('check-report', '');
  keep('check-results', '{}');
  localStorage.removeItem('not-shown');
  showResults();
  $('report').textContent = '';
});
