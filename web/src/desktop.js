// The screens on a computer (a Mac or Linux), laid out as the Backseat program for Windows is
// (crates/app-gpui): the rooms' rail, the open room beside it, its chat or stream in the middle,
// the people at the right; settings in a window over them. What the buttons do, the stream's
// element and the chat's log are app.js's own, given here as `ui`.

import { byOwner, persons, takesPassword } from './backseat.js';
import { face as drawFace, h, icon, iconButton, initials, linked, nameColour, offMarks, part } from './dom.js';
import { readInvite } from './invite.js';
import * as kept from './kept.js';
import { community, refusal } from './newroom.js';
import { OFFICIAL } from './servers.js';

/** One author's messages within this long are under one name (as in the program). */
export const GROUP_MS = 5 * 60_000;
/** How long a new message stays over the stream while the chat's history is closed, and how many. */
const OVER_MS = 10_000, OVER = 3;
const EDGE = 8;
/** The settings' pages, with their icons: the groups app.js makes. */
const PAGES = { voice: 'head', notifications: 'bell', pictures: 'file', profile: 'people', look: 'cog' };
/** Each theme's main and accent colours (app.css). */
const SWATCHES = { dusk: ['#22232f', '#7b6cf0'], slate: ['#1f2732', '#5b7cf0'], graphite: ['#292b30', '#3fa89e'], mocha: ['#282320', '#c9773b'], discord: ['#313338', '#5865f2'] };

/** Whether `m` is drawn with its author's name, after `before` (null: the first). */
export const startsGroup = (before, m, sameDay = true) => !before || !sameDay || before.author !== m.author || m.ts - before.ts > GROUP_MS || Boolean(m.reply_to);

/** The place, [left, top], of a box of `size` opened at `point`, wholly within a window of `all`. */
export const within = (point, size, all) => point.map((at, i) => Math.max(EDGE, Math.min(at, all[i] - size[i] - EDGE)));

/** A person's round picture, in the colour of the name. */
export const face = (name, key, size = 32) => drawFace(name, key, size, nameColour(name));

export function desktop(root, app, ui) {
  const { text, settings } = ui, own = text.pc;
  /** What of the window is open: kept from one visit to the next. */
  const open = { folk: true, history: false };
  kept.get('desktop').then(was => { Object.assign(open, was); ui.update(); }).catch(() => {});
  const toggle = what => {
    open[what] = !open[what];
    kept.set({ desktop: { ...open } }).catch(() => {});
    ui.update();
  };
  /** The people beside a stream: only when asked for there. `only`: the chat, with the stream in its small window. */
  let folkBeside = false, only = false;
  /** What is looked for: {text, all}; null: nothing. */
  let looking = null;
  const at = () => ui.at();
  const watching = place => app.watching?.place === place;
  const streamerName = () => app.watching ? app.watching.place.room.peers.get(app.watching.watch.streamer)?.name ?? '' : '';
  const badge = n => n > 0 && h('span', { class: 'count', 'aria-label': text.unread(n) }, n > 99 ? '99+' : n);
  const small = (name, label, act, more = '') => iconButton(name, label, act, `small ${more}`);
  const time = said => said && h('span', { class: 'time' }, said);
  const caption = (said, lasts) => h('h2', { class: 'caption' }, said, time(lasts));

  // ---- Menus and cards at the pointer

  const pop = (point, label, ...content) => {
    root.querySelector('dialog.pop')?.close();
    const box = h('dialog', { class: 'pop', 'aria-label': label, onclose: () => box.remove(), oncontextmenu: e => { e.preventDefault(); if (e.target === box) box.close(); }, onclick: e => {
      const r = box.getBoundingClientRect();
      if (e.target === box && (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom)) box.close();
    } }, ...content);
    root.append(box);
    box.showModal();
    const [left, top] = within(point, [box.offsetWidth, box.offsetHeight], [innerWidth, innerHeight]);
    box.style.left = `${left}px`;
    box.style.top = `${top}px`;
    return box;
  };
  /** `items`: [icon, label, act, class], or null for a line between. */
  const menu = (point, label, items) => {
    const box = pop(point, label, ...items.filter(i => i !== false).map(i => i === null ? h('hr') : h('button', { type: 'button', class: `item ${i[3] ?? ''}`, ...i[3] === 'on' && { 'aria-pressed': 'true' }, onclick: () => { box.close(); i[2](); } }, icon(i[0], 16), i[1], i[3] === 'on' && h('span', { class: 'dot' }))));
    return box;
  };
  const under = node => { const r = node.getBoundingClientRect(); return [r.left, r.bottom + 4]; };
  const pointer = e => e.clientX || e.clientY ? [e.clientX, e.clientY] : under(e.currentTarget);

  const roomMenu = (point, place) => menu(point, own.roomMenu, [
    ['invite', own.copyInvite, () => ui.invite(place)],
    takesPassword(place.saved) && place.state === 'in' && ['lock', text.newRoom.change, () => ui.changePassword(place)],
    null,
    ['unseen', h('span', { class: 'two' }, h('span', {}, text.hidden.here), h('span', { class: 'sub' }, ui.hiddenHint(place))), () => app.setHides(place, !app.hides(place.saved.room)), app.hides(place.saved.room) ? 'on' : ''],
    null,
    ['close', own.removeRoom, () => ui.remove(place), 'danger'],
  ]);

  const stateOf = m => m.streaming ? text.isLive : m.speaking ? text.speaking : m.away !== null ? text.away(m.away) : m.trusted !== null || m.old || m.waits ? text.online : text.connecting;
  const personCard = (point, m, place) => {
    const box = pop(point, m.name, h('div', { class: 'who-card' }, face(m.name, m.key, 40), h('div', {}, h('strong', {}, m.name), h('div', { class: 'sub' }, stateOf(m), m.relayed && ui.overServer()))),
      ...ui.warned(m, place),
      m.key && m.trusted && h('button', { type: 'button', class: 'main', onclick: () => { box.close(); ui.goPrivate(app.privateWith(m.key), true); } }, own.privately),
      m.key && m.trusted && m.key !== app.me && h('button', { type: 'button', class: 'plain', onclick: () => { box.close(); ui.openSecurity(m); } }, icon(m.compared ? 'shielded' : 'shield', 16), m.compared ? `${text.security}: ${text.compared.toLowerCase()}` : text.security));
    return box;
  };

  // ---- The rail: private chats, the rooms, one more

  const railMark = r => r.watching ? h('span', { class: 'mark play' }, icon('play', 11)) : r.live ? h('span', { class: 'mark live-mark' }, icon('screen', 11)) : r.voice ? h('span', { class: 'mark voice-mark' }, icon('head', 11)) : null;
  const rail = part('nav', { class: 'rail', 'aria-label': text.rooms }, () => ({
    home: ['home', 'private'].includes(at().screen), private: app.privates().reduce((n, p) => n + p.unread, 0),
    rooms: app.places.map(place => ({ label: place.label, from: ui.from(place), here: at().place === place, unread: app.unread[place.conv] ?? 0, watching: watching(place), live: app.members(place).some(m => m.streaming), voice: app.speaking === place || place.voice.members.size > 0 })),
  }), now => [
    h('button', { type: 'button', class: 'tile home-tile', title: text.privates, 'aria-label': text.privates, 'aria-current': now.home && 'page', onclick: ui.goHome }, icon('chat', 22), badge(now.private)),
    h('hr'),
    ...now.rooms.map((r, i) => h('button', { type: 'button', class: `tile${r.unread ? ' new' : ''}`, style: `--colour: ${nameColour(r.label)}`, title: r.from ? `${r.label}\n${text.newRoom.community(r.from)}` : r.label, 'aria-label': r.from ? `${r.label}. ${text.newRoom.community(r.from)}` : r.label, 'aria-current': r.here && 'page',
      onclick: () => ui.goRoom(app.places[i], true), oncontextmenu: e => { e.preventDefault(); roomMenu(pointer(e), app.places[i]); } }, initials(r.label), r.unread ? badge(r.unread) : railMark(r), r.from && h('span', { class: 'mark foreign' }, icon('globe', 11)))),
    h('button', { type: 'button', class: 'tile add', title: text.add, 'aria-label': text.add, onclick: ui.goAdd }, icon('plus', 22)),
  ]);

  // ---- The side: the open room's streams and voice, or the private chats

  const place = () => at().screen === 'room' ? at().place : null;
  const sideHead = part('header', { class: 'head' }, () => place() ? { room: place().label, from: ui.from(place()) } : { home: true }, now => now.home ? h('h1', {}, text.privates) : [
    h('button', { type: 'button', class: 'room-name', 'aria-label': own.roomMenu, onclick: e => roomMenu(under(e.currentTarget), place()) }, h('h1', {}, now.room), icon('min', 14)),
    now.from && community(now.from, text.newRoom),
    small('invite', text.invite, () => ui.invite(place())),
  ]);
  const roomSide = part('div', { class: 'part' }, () => {
    const here = place();
    return here && { conv: here.conv, state: here.state, chat: !only || !watching(here),
      live: app.members(here).filter(m => m.streaming).map(m => ({ ...m, on: watching(here) && app.watching.watch.streamer === m.id, linking: ui.linking(m), time: ui.lasting(here.times.live(m.id)) })),
      ours: app.live === here && { name: app.myName, time: ui.lasting(here.times.stream) },
      time: ui.lasting(here.times.anyone),
      mine: app.speaking === here && { name: app.myName, mic: app.mic, sound: app.sound, time: ui.lasting(here.times.mine) },
      voice: [...here.voice.members].map(([id, s]) => ({ id, ...s, name: here.room.peers.get(id)?.name ?? '', time: ui.lasting(here.times.voice(id)) })) };
  }, now => now && [
    caption(own.text),
    h('button', { type: 'button', class: 'channel', 'aria-current': 'page', onclick: () => root.querySelector('.composer textarea')?.focus() }, h('span', {}, '#'), own.chat),
    caption(own.live(now.live.length + (now.ours ? 1 : 0))),
    now.ours && h('div', { class: 'live-row' }, face(now.ours.name, app.me, 28), h('span', { class: 'two' }, h('strong', {}, now.ours.name), time(now.ours.time)), h('span', { class: 'red-dot' })),
    ...now.live.map(m => h('div', { class: 'live-row' }, face(m.name, m.key, 28), h('span', { class: 'two' }, h('strong', {}, m.name), time(m.time)), h('span', { class: 'red-dot' }), h('span', { class: 'space' }),
      m.on ? h('span', { class: 'sub' }, own.watching) : !m.trusted && !m.waits ? m.linking && h('span', { class: 'sub' }, text.linking) : !m.streams ? small('server', text.noStream, () => ui.toast(text.noStream)) : h('button', { type: 'button', class: 'main tiny', onclick: () => ui.watch(place(), m.id) }, text.watch))),
    !now.live.length && !now.ours && h('p', { class: 'none' }, own.nobodyLive),
    caption(own.voice(now.voice.length + (now.mine ? 1 : 0)), now.time),
    now.mine && h('div', { class: 'voice-row', 'data-who': 'me' }, face(now.mine.name, null, 24), h('span', { class: 'space' }, now.mine.name), offMarks(now.mine, 14), time(now.mine.time)),
    ...now.voice.map(m => h('button', { type: 'button', class: 'voice-row', 'data-who': m.id, onclick: e => { const one = app.members(place()).find(o => o.id === m.id); if (one) personCard(pointer(e), one, place()); } }, face(m.name, null, 24), h('span', { class: 'space' }, m.name), offMarks(m, 14), time(m.time))),
    !now.mine && h('button', { type: 'button', class: 'join-voice', disabled: now.state !== 'in', onclick: () => ui.joinVoice(place()) }, icon('head', 16), text.joinVoice),
  ].filter(Boolean));
  const homeSide = part('div', { class: 'part' }, () => !place() && { all: app.privates().map(({ last, ...p }) => ({ ...p, where: app.where(p.key)?.label ?? null, here: at().conv === p.conv })) }, now => now && [
    ...now.all.map(p => h('button', { type: 'button', class: `dm${p.where ? '' : ' gone'}`, 'aria-current': p.here && 'page', onclick: () => ui.goPrivate(p.conv, true) }, h('span', { class: `who${p.away !== null ? ' away' : p.where ? ' online' : ''}` }, face(p.name, p.key, 32)),
      h('span', { class: 'two' }, h('span', { class: 'name' }, p.name), h('span', { class: 'sub' }, p.where ? own.onlineIn(p.where) : own.offline)), badge(p.unread))),
    !now.all.length && h('p', { class: 'none wrap' }, own.noPrivates),
  ].filter(Boolean));
  const voiceBar = part('div', { class: 'voice-bar' }, () => app.speaking && { label: app.speaking !== place() && app.speaking.label, mic: app.mic, sound: app.sound, hold: settings.hold }, now => now && [
    h('button', { type: 'button', class: 'in-voice', title: text.voice, onclick: () => ui.openVoice() }, h('strong', {}, text.speaking), now.label && h('span', { class: 'sub' }, now.label)),
    now.hold ? ui.talkButton('small') : small(now.mic ? 'mic' : 'micoff', now.mic ? text.turnMicOff : text.turnMicOn, () => app.setMic(!now.mic), now.mic ? '' : 'off'),
    small(now.sound ? 'head' : 'headoff', now.sound ? text.turnSoundOff : text.turnSoundOn, () => app.setSound(!now.sound), now.sound ? '' : 'off'),
    small('out', text.leaveVoice, ui.leave, 'off'),
  ]);
  const userBar = part('div', { class: 'user-bar' }, () => {
    const some = place() ? [place().state] : app.places.map(p => p.state);
    return { name: app.myName, state: some.includes('in') ? 'connected' : some.includes('joining') ? 'connecting' : 'none' };
  }, now => [face(now.name, null, 32), h('div', { class: 'two' }, h('strong', {}, now.name), h('span', { class: `link ${now.state}` }, own[now.state])), small('cog', text.settings, () => openSettings())]);
  /** The app's main button, over our name; live anywhere, what goes on instead (`ui.onair`). */
  const goLive = part('div', { class: 'go-live' }, () => ui.canStream && !app.live && place() && { state: place().state }, now => now && h('button', { type: 'button', class: 'main', disabled: now.state !== 'in', onclick: () => ui.stream(place()) }, icon('screen', 16), own.goLive));
  const side = h('aside', { class: 'side' }, sideHead, h('div', { class: 'side-scroll' }, roomSide, homeSide), goLive, ui.onair, voiceBar, userBar);

  // ---- The middle

  const burger = () => small('min', text.rooms, () => root.classList.toggle('drawer'), 'burger');
  const searchBox = () => {
    const field = h('input', { type: 'search', 'aria-label': text.search, placeholder: text.search, autocomplete: 'off', oninput: () => {
      looking = field.value.trim() ? { all: looking?.all ?? false, text: field.value.trim() } : null;
      ui.update();
    }, onkeydown: e => { if (e.key === 'Escape') { field.value = ''; looking = null; ui.update(); } } });
    return h('label', { class: 'search' }, icon('search', 14), field);
  };
  const results = () => part('div', { class: 'column results' }, () => looking && { ...looking, found: app.search(looking.text).filter(m => looking.all || m.conv === at().conv).map(m => ({ conv: m.conv, author: m.author, ts: m.ts, said: ui.saidIn(m) })) }, now => now && [
    h('header', { class: 'head' }, h('h2', {}, own.found(now.found.length)), small('close', text.close, () => { looking = null; root.querySelector('.search input').value = ''; ui.update(); })),
    h('div', { class: 'chips' }, [false, true].map(all => h('button', { type: 'button', 'aria-pressed': String(all === now.all), onclick: () => { looking = { ...looking, all }; ui.update(); } }, all ? own.all : own.here))),
    h('div', { class: 'side-scroll' }, now.found.map(m => {
      const room = app.places.find(p => p.conv === m.conv), key = app.other(m.conv);
      const where = room ? `# ${room.label}` : key ? `@${app.name(key)}` : null;
      return where && h('button', { type: 'button', class: 'found', onclick: () => room ? ui.goRoom(room, true) : ui.goPrivate(m.conv, true) }, h('span', { class: 'sub' }, where, ' \u00b7 ', ui.day.format(m.ts)), h('strong', {}, app.name(m.author)), h('span', { class: 'cut' }, m.said));
    }), !now.found.length && h('p', { class: 'none' }, text.nothing)),
  ]);

  const folkShown = here => watching(here) && !only ? folkBeside && !open.history : open.folk;
  const folkColumn = here => part('div', { class: 'column folk' }, () => !looking && folkShown(here) && { all: persons(byOwner(app.members(here), app.myName).others), me: app.myName, hidden: here.room.hidden }, now => now && [
    caption(own.online(app.headcount(here))),
    h('div', { class: 'side-scroll' },
      h('div', { class: 'person' }, face(now.me, app.me, 32), h('span', { class: 'two' }, h('span', { class: 'name' }, own.you(now.me)), now.hidden && h('span', { class: 'sub' }, text.hidden.mark))),
      now.all.map(m => h('button', { type: 'button', class: 'person', onclick: e => m.key && m.trusted && m.key !== app.me ? ui.goPrivate(app.privateWith(m.key), true) : personCard(pointer(e), m, here), oncontextmenu: e => { e.preventDefault(); personCard(pointer(e), m, here); } },
        h('span', { class: `who${m.away !== null ? ' away' : m.trusted !== null ? ' online' : ''}` }, face(m.name, m.key, 32)),
        h('span', { class: 'two' }, h('span', { class: 'name' }, m.name), (m.away !== null || m.trusted === null && !m.old && !m.waits) && h('span', { class: 'sub' }, stateOf(m))),
        m.relayed && h('span', { class: 'relay', title: text.relayed }, icon('server', 14)), (m.trusted === false || m.between || m.old) && h('span', { class: 'alarm' }, '!'), m.streaming && h('span', { class: 'live-badge' }, 'LIVE')))),
  ]);

  const notes = here => part('div', { class: 'notes' }, () => ({ state: here.state, why: here.why, bad: ui.warnings(here).map(m => m.id), missed: app.members(here).filter(m => m.missed).map(m => m.name), waits: app.members(here).filter(m => m.waits).map(m => m.name) }), ({ state, why, bad, missed, waits }) => [
    !['in', 'shut'].includes(state) && h('p', {}, { joining: text.joining, lost: text.lost, refused: text.refused }[state], state === 'refused' && why ? `: ${refusal(why, text.newRoom) ?? why}` : ''),
    ...bad.map(id => { const m = app.members(here).find(o => o.id === id); return m && h('button', { type: 'button', onclick: e => personCard(pointer(e), m, here) }, h('strong', {}, `${m.name}: `), m.trusted === false ? ui.whyNot(m) : m.between ? text.between : text.tooOld); }),
    missed.length > 0 && h('p', {}, h('strong', {}, text.noWay(missed.join(', '))), ` ${text.noWayHint}`),
    waits.length > 0 && h('p', {}, text.hidden.waits(waits.join(', '))),
  ]);

  /** The bar over the picture: whose it is, its quality, its sound, how big. */
  const watchBar = here => {
    const loud = h('input', { type: 'range', min: 0, max: 100, step: 5, 'aria-label': text.volume, oninput: () => ui.streamLoud(Number(loud.value)), onchange: () => ui.setSettings({}) });
    const said = part('div', { class: 'said-by' }, () => watching(here) && { by: streamerName(), relayed: here.links.limits(app.watching.watch.streamer) !== null, now: ui.flowing() }, now => now && [h('strong', {}, now.by), now.relayed && ui.overServer(), now.now && h('span', { class: 'sub' }, `${now.now.height}p \u00b7 ${text.fps(now.now.fps)}`)]);
    const quality = h('button', { type: 'button', class: 'drop', onclick: () => {
      const box = ui.openQuality(), [, top] = under(quality), { right } = quality.getBoundingClientRect();
      box.classList.add('at');
      const [x, y] = within([right - box.offsetWidth, top], [box.offsetWidth, box.offsetHeight], [innerWidth, innerHeight]);
      box.style.left = `${x}px`;
      box.style.top = `${y}px`;
    } }, own.quality, icon('min', 14));
    const sound = part('span', {}, () => ui.streamHeard(), on => small(on ? 'vol' : 'voloff', on ? text.streamSoundOff : text.streamSoundOn, ui.muteStream));
    const node = h('div', { class: 'watch-bar' }, said, h('span', { class: 'space' }), quality, sound, loud, small('wide', own.theater, () => ui.setFull(true, false)), small('full', text.full, () => ui.setFull(true)), h('button', { type: 'button', class: 'stop', onclick: () => app.unwatch() }, text.stopWatching));
    node.update = () => {
      said.update();
      sound.update();
      if (document.activeElement !== loud) loud.value = settings.streamLoud;
    };
    return node;
  };
  const onlyBar = here => part('div', { class: 'only-bar' }, () => watching(here) && only && { by: streamerName(), on: ui.streamHeard() }, now => now && [icon('play', 14), h('span', { class: 'space' }, `${own.watchingWho(now.by)} \u00b7 ${now.on ? own.soundOn : own.soundOff}`), h('button', { type: 'button', onclick: () => setOnly(false) }, own.toStream)]);
  const setOnly = is => { only = is; ui.update(); };

  /** A chat with what lies around it: `here` the room, or null for a private one. */
  const middle = (conv, to, here) => {
    looking = null;
    const [log, composer] = ui.chat(conv, to);
    const hole = h('div', { class: 'hole' });
    ui.placed.observe(hole);
    const tabs = part('div', { class: 'heads' }, () => here ? { on: watching(here), only } : { name: app.name(app.other(conv) ?? app.me), live: app.where(app.other(conv)) !== null, waits: app.waitsFor(app.other(conv) ?? app.me) }, now => !here ? [face(now.name, null, 24), h('h1', {}, now.name), h('span', { class: 'sub' }, now.waits ? text.hidden.waitsOne : now.live ? text.online : own.offline)]
      : now.on ? [[false, 'play', own.stream], [true, 'chat', own.only]].map(([is, name, said]) => h('button', { type: 'button', class: 'tab', 'aria-current': is === now.only && 'page', onclick: () => setOnly(is) }, icon(name, 14), said))
        : h('span', { class: 'tab', 'aria-current': 'page' }, `# ${own.chat}`));
    const folkButton = here && part('span', {}, () => folkShown(here), on => small('people', on ? own.hidePeople : own.showPeople, () => {
      if (!watching(here) || only) return toggle('folk');
      folkBeside = !on;
      if (folkBeside && open.history) toggle('history'); else ui.update();
    }, on ? 'lit' : ''));
    const parts = [tabs, folkButton, here && notes(here), here && ui.shutOut(here), here && watchBar(here), here && onlyBar(here), here && folkColumn(here), results()].filter(Boolean);
    const [, , noted, shut, watched, chatOnly] = here ? parts : [];
    const node = h('section', { class: 'middle' }, h('header', { class: 'head' }, burger(), tabs, h('span', { class: 'space' }), searchBox(), folkButton), here && h('div', { class: 'told' }, noted, shut), here && watched, here && chatOnly, hole,
      h('header', { class: 'head history-head' }, h('h2', {}, `# ${own.chat}`), h('button', { type: 'button', class: 'fold', onclick: () => toggle('history') }, '\u25c2 ', own.hide)),
      log, h('div', { class: 'write' }, composer, h('button', { type: 'button', class: 'fold', onclick: () => toggle('history') }, own.history, ' \u25b8')), ...parts.slice(here ? 6 : 1));
    node.update = () => {
      for (const one of parts) one.update();
      log.update();
      const on = Boolean(here && watching(here) && !only);
      node.classList.toggle('streams', on);
      node.classList.toggle('past', on && open.history);
    };
    return node;
  };

  const homeScreen = () => {
    const node = h('section', { class: 'middle empty' }, h('header', { class: 'head' }, burger()), h('p', { class: 'none wrap' }, app.privates().length ? text.choose : own.noPrivates));
    node.update = () => {};
    return node;
  };

  /** As the program's first window: two ways into a room. */
  const addScreen = () => {
    const server = app.places[0]?.saved.server ?? OFFICIAL[0].url, first = !app.places.length;
    const name = h('input', { value: app.myName, required: true, maxlength: ui.nameMax, autocomplete: 'nickname', placeholder: own.nameHint });
    const code = h('input', { autocomplete: 'off', autocapitalize: 'off', spellcheck: 'false', required: true, value: at().invite ?? '' });
    const to = ui.invitedTo(code);
    const field = (said, input) => h('label', { class: 'field-of' }, h('span', { class: 'caption' }, said), input);
    const steps = h('div', { class: 'steps' });
    const form = (act, ...fields) => {
      const made = h('form', { onsubmit: e => { e.preventDefault(); act(); } }, ...fields);
      steps.replaceChildren(made);
      made.querySelector('input').focus();
    };
    const said = () => name.reportValidity();
    const enter = () => {
      if (!said()) return;
      const read = readInvite(code.value);
      if (!read) return ui.toast(text.badCode);
      ui.enter({ ...read, server: read.server ?? server }, name.value.trim());
    };
    const ends = go => h('div', { class: 'ends' }, h('button', { type: 'button', class: 'plain', onclick: start }, text.back), h('button', { class: 'main' }, go));
    const invited = () => form(enter, field(text.code, code), to, ends(own.enter));
    const start = () => steps.replaceChildren(way('chat', own.invited, own.invitedHow, () => said() && invited()),
      way('plus', own.make, own.makeHow, () => said() && making()));
    const making = () => {
      const made = ui.make({ name: () => said() ? name.value.trim() : null, more: [h('button', { type: 'button', class: 'plain', onclick: start }, text.back)] });
      steps.replaceChildren(made);
      made.querySelector('input').focus();
    };
    if (at().invite) invited(); else start();
    const node = h('section', { class: 'join' }, h('div', { class: 'card-of' }, h('h1', {}, 'Backseat'), h('p', { class: 'about' }, own.about), field(text.name, name), steps,
      h('footer', {}, !first && h('button', { type: 'button', class: 'plain', onclick: ui.back }, text.cancel), h('span', { class: 'space' }), h('button', { type: 'button', class: 'plain', onclick: () => openSettings() }, icon('cog', 16), text.settings))));
    node.update = () => {};
    return node;
  };

  // ---- A message

  const links = said => linked(said).filter(p => typeof p !== 'string').map(a => a.href);
  const message = (m, conv, answer, { said, sent, cancel, head }) => {
    const mine = m.author === app.me, name = mine ? app.myName : app.name(m.author);
    const more = point => menu(point, own.more, [
      ['reply', text.reply, () => answer(m)],
      Boolean(m.text) && ['copy', own.copyText, () => ui.copy(getSelection().toString() || m.text)],
      links(m.text ?? '').length > 0 && ['link', own.copyLink, () => ui.copy(links(m.text)[0])],
      ...!mine && app.places.some(p => p.conv === conv) ? [null, ['chat', own.privately, () => ui.goPrivate(app.privateWith(m.author), true)]] : [],
    ]);
    const time = ui.clock.format(m.ts);
    return h('article', { class: `message${head ? ' first' : ''}`, oncontextmenu: e => { if (e.target.closest('a, img')) return; e.preventDefault(); more(pointer(e)); } },
      head ? face(name, m.author, 32) : h('time', { class: 'beside-time', datetime: new Date(m.ts).toISOString() }, time),
      h('div', { class: 'body' },
        head && h('div', { class: 'by' }, h('strong', {}, name), h('time', { datetime: new Date(m.ts).toISOString() }, time)),
        m.reply_to && h('div', { class: 'answered' }, said ? ui.lastLine(said) : '\u2026'),
        m.text && h('div', { class: 'text' }, linked(m.text)),
        ...ui.attachments(m, conv),
        sent && h('div', { class: 'sub sent' }, sent === 'delivered' && icon('check', 12), text.sent[sent], cancel && ui.undo(m))),
      h('div', { class: 'tools' }, small('reply', text.reply, () => answer(m)), small('more', own.more, e => more(under(e.currentTarget)))));
  };

  // ---- Settings, a window

  let page = 'voice', settingsBox = null;
  const themes = () => h('div', { class: 'themes', role: 'group', 'aria-label': text.theme }, Object.entries(SWATCHES).map(([theme, [main, accent]]) => h('button', { type: 'button', 'aria-pressed': String(theme === settings.theme), onclick: () => ui.setTheme(theme) }, h('span', { class: 'swatch', style: `background: linear-gradient(90deg, ${main} 50%, ${accent} 50%)` }), text.themes[theme])));
  const openSettings = () => {
    const what = () => ({ ...ui.settingsState(), page });
    const titles = { voice: text.voiceAndWatching, notifications: text.notifications, pictures: text.pictures, profile: text.profile, look: text.look };
    const pages = part('nav', { 'aria-label': text.settings }, () => ({ page, some: Object.entries(ui.settingGroups()).filter(([, g]) => g).map(([name]) => name) }), now => [h('h1', {}, text.settings), h('div', { class: 'caption' }, 'Backseat'),
      ...now.some.map(name => h('button', { type: 'button', 'aria-current': name === now.page && 'page', onclick: () => { page = name; settingsBox.update(); } }, icon(PAGES[name], 16), titles[name])),
      h('span', { class: 'space' }), ...ui.about()]);
    const inside = part('div', { class: 'page' }, what, () => ui.settingGroups()[page] ?? null);
    const title = part('h2', {}, () => titles[page], said => said);
    const box = settingsBox = h('dialog', { class: 'settings', 'aria-label': text.settings, onclose: () => { box.remove(); settingsBox = null; }, onclick: e => { if (e.target === box) box.close(); } }, pages, h('div', { class: 'pane' }, h('header', {}, title, iconButton('close', text.close, () => box.close())), inside));
    box.update = () => {
      if (!ui.settingGroups()[page]) page = 'voice';
      for (const one of [pages, inside, title]) one.update();
    };
    root.append(box);
    box.showModal();
  };

  // ---- New messages over the stream

  const came = new Map();
  app.addEventListener('message', ({ detail: { message: m, live } }) => {
    if (!live) return;
    came.set(m.id, Date.now());
    setTimeout(() => { came.delete(m.id); ui.update(); }, OVER_MS);
  });
  const recent = () => app.watching && at().place === app.watching.place && !only && !open.history ? app.history(app.watching.place.conv, { limit: OVER }).filter(m => came.has(m.id)) : [];

  root.classList.add('pc');
  return {
    rail, side, message, themes, recent, setOnly,
    only: () => only,
    screens: {
      home: homeScreen, add: addScreen,
      room: () => middle(at().conv, text.roomChat, at().place),
      private: () => middle(at().conv, app.name(app.other(at().conv) ?? app.me), null),
    },
    talking: talks => { for (const one of side.querySelectorAll('[data-who]')) one.classList.toggle('talks', talks.has(Number(one.dataset.who))); },
    /** Another screen is shown. */
    moved: () => root.classList.remove('drawer'),
    update: () => {
      if (!app.watching) only = folkBeside = false;
      for (const one of [rail, sideHead, roomSide, homeSide, goLive, userBar]) one.update();
      if (!ui.holding()) voiceBar.update();
      settingsBox?.update();
    },
  };
}

/** One of the ways to choose from: an icon, what it is, a line on it. */
export const way = (name, title, about, act) => h('button', { type: 'button', class: 'way', onclick: act }, h('span', { class: 'round' }, icon(name, 20)), h('span', { class: 'two' }, h('strong', {}, title), about && h('span', { class: 'sub' }, about)), icon('next', 16));
