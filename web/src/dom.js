// Building the page: elements, icons, and parts that are drawn again only when what they show changed.

const PATHS = {
  back: '<path d="M15 5l-7 7 7 7"/>',
  mic: '<rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5 11a7 7 0 0014 0M12 18v3"/>',
  micoff: '<path d="M9 9v2a3 3 0 005 2.2M15 10V6a3 3 0 00-5.8-1M5 11a7 7 0 0011 5.7M19 11a7 7 0 01-.6 2.8M12 18v3M3 3l18 18"/>',
  head: '<path d="M4 14v-2a8 8 0 0116 0v2"/><rect x="3" y="14" width="4" height="6" rx="1.5"/><rect x="17" y="14" width="4" height="6" rx="1.5"/>',
  min: '<path d="M5 9l7 7 7-7"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  send: '<path d="M21 3L10 14M21 3l-7 18-4-7-7-4z"/>',
  out: '<path d="M10 4H5v16h5M15 8l4 4-4 4M19 12H9"/>',
  full: '<path d="M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5"/>',
  small: '<path d="M9 4v5H4M15 4v5h5M9 20v-5H4M15 20v-5h5"/>',
  vol: '<path d="M4 10v4h4l5 4V6L8 10zM16 9a4 4 0 010 6M18.5 6.500a8 8 0 010 11"/>',
  people: '<circle cx="9" cy="8" r="3.5"/><path d="M2.5 20a6.5 6.5 0 0113 0M16 5a3.5 3.5 0 010 6.500M18 14.500a6 6 0 013.5 5.5"/>',
  invite: '<circle cx="10" cy="8" r="3.5"/><path d="M3 20a7 7 0 0113-3.500M19 8v6M16 11h6"/>',
  chat: '<path d="M4 5h16v11H9l-5 4z"/>',
  chatoff: '<path d="M8 5h12v11h-1M15 16H9l-5 4V5M3 3l18 18"/>',
  file: '<path d="M6 3h8l4 4v14H6zM14 3v4h4"/>',
  clip: '<path d="M20 11l-8.5 8.5a5 5 0 01-7-7L13 4a3.3 3.3 0 014.7 4.7l-8.5 8.5a1.7 1.7 0 01-2.4-2.4L14.5 7"/>',
  bell: '<path d="M18 9a6 6 0 00-12 0c0 6-2.5 7-2.5 8h17c0-1-2.5-2-2.5-8M10 20.5h4"/>',
  down: '<path d="M12 4v11M7 11l5 5 5-5M5 20h14"/>',
  play: '<path d="M8 5l11 7-11 7z"/>',
  next: '<path d="M9 6l6 6-6 6"/>',
  search: '<circle cx="11" cy="11" r="6.5"/><path d="M16 16l5 5"/>',
  headoff: '<path d="M4 14v-2a8 8 0 0116 0v2"/><rect x="3" y="14" width="4" height="6" rx="1.5"/><rect x="17" y="14" width="4" height="6" rx="1.5"/><path d="M3 3l18 18"/>',
  unseen: '<path d="M10.7 5.1a10.7 10.7 0 0 1 11.2 6.9 10.7 10.7 0 0 1-1.4 2.5M14.1 14.2a3 3 0 0 1-4.3-4.3M17.5 17.5A10.7 10.7 0 0 1 2.1 12a10.7 10.7 0 0 1 4.4-5.1M3 3l18 18"/>',
  voloff: '<path d="M4 10v4h4l5 4V6L8 10zM17 10l4 4M21 10l-4 4"/>',
  server: '<rect x="3" y="3" width="18" height="7.500" rx="2"/><rect x="3" y="13.500" width="18" height="7.500" rx="2"/><path d="M7 6.750h.01M7 17.250h.01"/>',
  copy: '<rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V6a2 2 0 00-2-2H6a2 2 0 00-2 2v8a2 2 0 002 2h2"/>',
  gear: '<path d="M4 7h9M19 7h1M4 17h1M11 17h9"/><circle cx="16" cy="7" r="3"/><circle cx="8" cy="17" r="3"/>',
  close: '<path d="M6 6l12 12M18 6L6 18"/>',
  screen: '<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/>',
  shield: '<path d="M12 3l7 3v5c0 5-3 8-7 10-4-2-7-5-7-10V6z"/>',
  shielded: '<path d="M12 3l7 3v5c0 5-3 8-7 10-4-2-7-5-7-10V6zM9 12l2 2 4-4"/>',
  qr: '<rect x="4" y="4" width="6" height="6" rx="1"/><rect x="14" y="4" width="6" height="6" rx="1"/><rect x="4" y="14" width="6" height="6" rx="1"/><path d="M14 14h2v2M20 14v2M14 20h2M19 20h1"/>',
  wide: '<rect x="3" y="6" width="18" height="12" rx="2"/>',
  more: '<path d="M6 12h.01M12 12h.01M18 12h.01" stroke-width="3"/>',
  check: '<path d="M5 12.500l4.500 4.500L19 7.500"/>',
  eye: '<path d="M2.100 12a10.700 10.700 0 0119.800 0 10.700 10.700 0 01-19.800 0z"/><circle cx="12" cy="12" r="3"/>',
  lock: '<rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V8a4 4 0 018 0v3"/>',
  globe: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c2.500 2.600 3.800 5.600 3.800 9s-1.300 6.400-3.800 9c-2.500-2.600-3.800-5.600-3.800-9S9.500 5.600 12 3z"/>',
  link: '<path d="M10 14a4 4 0 006 .4l3-3a4 4 0 00-5.700-5.700L12 7M14 10a4 4 0 00-6-.4l-3 3a4 4 0 005.700 5.700L12 17"/>',
  camera: '<rect x="3" y="6" width="12" height="12" rx="2.5"/><path d="M15 11l6-3.500v9L15 13"/>',
  turn: '<path d="M4 9a8 8 0 0114-3l2 2M20 4v4h-4M20 15a8 8 0 01-14 3l-2-2M4 20v-4h4"/>',
  pause: '<path d="M8 5v14M16 5v14" stroke-width="3"/>',
  cog: '<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 00.3 1.800l.1.1a2 2 0 11-2.800 2.800l-.1-.1a1.700 1.700 0 00-2.900 1.200V21a2 2 0 01-4 0v-.1a1.700 1.700 0 00-2.900-1.200l-.1.1a2 2 0 11-2.800-2.800l.1-.1A1.700 1.700 0 003.100 14H3a2 2 0 010-4h.1a1.700 1.700 0 001.200-2.900l-.1-.1A2 2 0 117 4.200l.1.1A1.700 1.700 0 0010 3.100V3a2 2 0 014 0v.1a1.700 1.700 0 002.900 1.200l.1-.1A2 2 0 1119.800 7l-.1.1a1.700 1.700 0 001.200 2.900h.1a2 2 0 010 4h-.1a1.700 1.700 0 00-1.500 1z"/>',
  reply: '<path d="M9 7l-5 5 5 5M4 12h9a6 6 0 016 6"/>',
};

/** An element: `on...` are handlers, `class` and the rest attributes (null or false: none). */
export function h(tag, props = {}, ...children) {
  const made = document.createElement(tag);
  for (const [name, value] of Object.entries(props)) {
    if (name.startsWith('on')) made.addEventListener(name.slice(2), value);
    else if (name === 'value') made.value = value;
    else if (value !== null && value !== undefined && value !== false) made.setAttribute(name, value === true ? '' : value);
  }
  made.append(...children.flat().filter(c => c !== null && c !== undefined && c !== false));
  return made;
}

export function icon(name, size = 24) {
  const span = h('span', { class: 'icon', 'aria-hidden': 'true' });
  span.innerHTML = `<svg width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">${PATHS[name]}</svg>`;
  return span;
}

/** A button that is an icon; `label` is what it is called. */
export const iconButton = (name, label, act, more = '') => h('button', { type: 'button', class: `ib ${more}`, 'aria-label': label, title: label, onclick: act }, icon(name));

/**
 * An element whose children are `build(what)`, made again when `what()` is not what it was:
 * the rest of the page (what is typed, a video, the scroll) stays.
 */
export function part(tag, props, what, build) {
  const node = h(tag, props);
  let last;
  node.update = () => {
    const now = what();
    const said = JSON.stringify(now) ?? '';
    if (said === last) return;
    last = said;
    node.replaceChildren(...[build(now)].flat().filter(Boolean));
  };
  node.update();
  return node;
}

/** The first letters a person or a room is shown by (the app's `initials`). */
export function initials(label) {
  const words = label.split(/[^\p{L}\p{N}]+/u).filter(Boolean).map(w => [...w]);
  if (!words.length) return [...label.trim()][0] ?? '';
  const [a, b] = words;
  const second = b ? b[0] : a.slice(1).find(c => c !== c.toLowerCase()) ?? a[1] ?? '';
  return (a[0] + second).toUpperCase();
}

const COLOURS = ['#a04f6d', '#7a5fb0', '#2f8296', '#8a6a35', '#4b7a4f', '#5b6bb5'];

const NAMED = ['#c2622d', '#3a8a5c', '#5d5fa8', '#7a4e9a', '#2f7f95', '#9a4e6b', '#7a6a2e'];

/** The colour of a name, a person's or a room's, as in the app on a PC (its `name_colour`). */
export const nameColour = name => NAMED[[...name].reduce((sum, c) => (Math.imul(sum, 31) + c.codePointAt(0)) >>> 0, 0) % NAMED.length];

/** A person's round picture; the colour is their key's. */
export function face(name, key, size = 40, colour = COLOURS[parseInt((key ?? '0').slice(0, 6), 16) % COLOURS.length]) {
  return h('span', { class: 'face', 'aria-hidden': 'true', style: `--size: ${size}px; background: ${colour}` }, ([...name][0] ?? '').toUpperCase());
}

/** Beside or on someone in voice: whether their microphone or sound is off. `what`: {mic, sound}, false when it is off. */
export const offMarks = ({ mic, sound }, size = 16) => [!mic && h('span', { class: 'off' }, icon('micoff', size)), !sound && h('span', { class: 'off' }, icon('headoff', size))];

/** A text's pieces: strings and links (http and https only). */
export function linked(text) {
  const out = [];
  let at = 0;
  for (const found of text.matchAll(/https?:\/\/[^\s<>"\\]+/gi)) {
    const said = found[0].replace(/[.,;:!?)\]}\u00bb\u201d']+$/, '');
    if (!URL.canParse(said)) continue;
    out.push(text.slice(at, found.index), h('a', { href: said, target: '_blank', rel: 'noopener noreferrer' }, said));
    at = found.index + said.length;
  }
  return [...out, text.slice(at)];
}
