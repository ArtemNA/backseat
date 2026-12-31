// The form that makes a room, on a phone and on a computer alike: its name, a password if wanted,
// and where, once there is a choice (servers.js).

import { h, icon, iconButton } from './dom.js';
import { MIN_PASSWORD, SAID, makeRoom } from './make.js';
import { choices, readServer } from './servers.js';

/** Of our rooms on a server that many are named, the rest counted. */
const NAMED = 2;

/** What of the server's words a person can use (`SAID`); null: something else. */
export const refusal = (why, text) => ({ [SAID.wait]: text.wait, [SAID.notFromHere]: text.notFromHere, [SAID.ownerOnly]: text.ownerOnlyHow, [SAID.notYours]: text.notYours, [SAID.starting]: text.noServer, 'no-server': text.noServer, old: text.oldServer })[why] ?? null;

const switched = (said, more, act) => {
  const node = h('button', { type: 'button', class: 'set flips', role: 'switch', 'aria-checked': 'false', onclick: () => {
    const on = node.getAttribute('aria-checked') !== 'true';
    node.setAttribute('aria-checked', String(on));
    act(on);
  } }, h('span', { class: 'space' }, h('strong', {}, said), h('span', { class: 'sub' }, more)), h('span', { class: 'switch' }));
  return node;
};

/** A password, seen when asked: `text` the page's. */
export function passwordField(text, props) {
  const input = h('input', { type: 'password', autocomplete: 'off', autocapitalize: 'off', spellcheck: 'false', required: true, ...props });
  const eye = h('span', { class: 'eye' });
  const show = seen => {
    input.type = seen ? 'text' : 'password';
    eye.replaceChildren(iconButton(seen ? 'unseen' : 'eye', seen ? text.hidePassword : text.showPassword, () => show(!seen)));
  };
  show(false);
  return { input, node: h('label', { class: 'field-of' }, h('span', { class: 'caption' }, text.password), h('span', { class: 'secret' }, input, eye)) };
}

/** A name of its own for each form's choice: there may be two on the page. */
let forms = 0;

/** The servers to choose from, `all` as `choices` gives them; `picked()`: the url. */
function chooser(all, text) {
  const group = `where${++forms}`;
  const rooms = o => o.rooms.length > 0 && h('small', {}, text.yourRooms(o.rooms.slice(0, NAMED).join(', '), Math.max(0, o.rooms.length - NAMED)));
  const row = o => {
    if (!o.able) {
      const tip = h('p', { class: 'tip', hidden: true }, text.ownerOnlyHow);
      const node = h('button', { type: 'button', class: 'server off', title: text.ownerOnlyHow, 'aria-expanded': 'false', onclick: () => {
        tip.hidden = !tip.hidden;
        node.setAttribute('aria-expanded', String(!tip.hidden));
        if (!tip.hidden) tip.scrollIntoView({ block: 'nearest' });
        edge();
      } }, h('span', { class: 'space' }, h('b', {}, o.name), rooms(o), h('small', {}, text.ownerOnly)));
      return [node, tip];
    }
    return h('label', { class: 'server' }, h('input', { type: 'radio', name: group, value: o.url, checked: o === all[0] }),
      h('span', { class: 'space' }, h('b', {}, o.name), o.official && h('em', { class: 'official' }, icon('check', 12), text.official), h('small', {}, o.official ? text.officialHow : rooms(o))));
  };
  const list = h('div', { class: 'servers', onscroll: () => edge() }, h('h4', {}, text.communityServers), all.filter(o => !o.official).flatMap(row));
  // Faded where there is more to scroll to.
  const edge = () => {
    list.classList.toggle('above', list.scrollTop > 2);
    list.classList.toggle('below', list.scrollHeight - list.clientHeight - list.scrollTop > 2);
  };
  const node = h('fieldset', { class: 'where' }, h('legend', {}, text.where), all.filter(o => o.official).map(row), list);
  requestAnimationFrame(edge);
  return { node, picked: () => node.querySelector('input:checked')?.value ?? all[0].url };
}

/**
 * The form. `text`: the page's words for it; `name()`: ours, or null when the person has yet to give
 * one; `solve`: the engine's `solveTask`; `made(room)`: {server, room, key, lock, title}; `more`:
 * buttons beside the main one.
 */
export function newRoom(app, { text, titleMax, solve, name, made, more = [], make = makeRoom }) {
  const all = choices(app.places);
  const title = h('input', { maxlength: titleMax, autocomplete: 'off', required: true });
  const password = passwordField(text, { minlength: MIN_PASSWORD, placeholder: text.passwordHint });
  const secret = h('div', { hidden: true }, password.node);
  password.input.disabled = true;
  const servers = all.length > 1 ? chooser(all, text) : null;
  const other = h('input', { autocomplete: 'off', autocapitalize: 'off', spellcheck: 'false', inputmode: 'url', placeholder: text.otherServerHint });
  const deep = h('details', { class: 'deep' }, h('summary', {}, text.advanced), h('label', { class: 'field-of' }, h('span', { class: 'caption' }, text.otherServer), other));
  const says = h('p', { class: 'fault', role: 'alert', hidden: true });
  const say = said => { says.textContent = said ?? ''; says.hidden = !said; };
  const go = h('button', { class: 'main' }, text.create);
  let busy = false;
  const form = h('form', { class: 'new-room', onsubmit: async e => {
    e.preventDefault();
    const me = name();
    if (busy || me === null) return;
    const typed = deep.open && other.value.trim(), server = typed ? readServer(typed) : servers?.picked() ?? all[0].url;
    if (!server) return say(text.badServer);
    const given = password.input.disabled ? null : password.input.value;
    if (given !== null && [...given.trim()].length < MIN_PASSWORD) return say(text.passwordHint);
    say(null);
    [busy, go.disabled, go.textContent] = [true, true, text.creating];
    try {
      const room = await make(server, { password: given, name: me, solve });
      if (form.isConnected) await made({ server, title: title.value.trim(), ...room });
    } catch (error) {
      console.warn('make:', error);
      say(refusal(error.message, text) ?? text.notMade);
    } finally { [busy, go.disabled, go.textContent] = [false, false, text.create]; }
  } }, h('label', { class: 'field-of' }, h('span', { class: 'caption' }, text.roomName), title),
  switched(text.lockIt, text.lockItHow, on => {
    secret.hidden = !on;
    password.input.disabled = !on;
    if (on) password.input.focus();
  }), secret, servers?.node, deep, says, h('div', { class: 'ends' }, ...more, go));
  return form;
}

/** Asks for the password of a room that did not open; `why`: the place's. `enter(password)`. */
export function askPassword({ text, why, enter }) {
  if (why === 'unset') return h('p', { class: 'quiet' }, text.unset);
  const password = passwordField(text, {});
  return h('form', { class: 'unlock', onsubmit: e => { e.preventDefault(); if (password.input.value.trim()) enter(password.input.value); } },
    h('h2', {}, icon('lock', 20), text.locked), h('p', { class: 'quiet' }, text.lockedHow), password.node,
    why === 'wrong' && h('p', { class: 'fault', role: 'alert' }, text.wrongPassword), h('button', { class: 'main' }, text.enter));
}

/** The mark of a room on a server someone else runs, `host`. */
export const community = (host, text, size = 16) => h('span', { class: 'community', title: text.community(host), role: 'img', 'aria-label': text.community(host) }, icon('globe', size));
