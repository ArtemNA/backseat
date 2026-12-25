import test from 'node:test';
import assert from 'node:assert/strict';
import { Screen, soundOf } from '../src/screen.js';

/** A track with these settings, as a browser has it. */
const track = settings => Object.assign(new EventTarget(), { readyState: 'live', settings, getSettings() { return this.settings; }, stop() { this.readyState = 'ended'; }, applyConstraints: async function (c) { this.wanted = c; this.settings = { ...this.settings, height: c.height.max }; } });
const MOST = { height: 1080, fps: 30 };

/** A browser where `picks` are picked one after another: [picture's settings, sound's or null]; null: closed with nothing picked. */
function browser(...picks) {
  const asked = [], given = [];
  return { asked, given, getDisplayMedia: async how => {
    asked.push(how);
    const next = picks.shift();
    if (!next) throw Object.assign(new Error('Permission denied'), { name: 'NotAllowedError' });
    const picture = track({ width: 1920, height: 1080, ...next[0] }), sound = next[1] && track(next[1]);
    given.push([picture, sound]);
    return { getVideoTracks: () => [picture], getAudioTracks: () => sound ? [sound] : [] };
  } };
}

test('no sound that has the room\u2019s own voices in it', () => {
  const sound = (surface, own) => soundOf(track({ displaySurface: surface }), track({ restrictOwnAudio: own })) !== null;
  assert.deepEqual([sound('browser'), sound('monitor'), sound('monitor', false), sound('window'), sound('monitor', true), sound('window', true)], [true, false, false, false, true, true]);
  assert.equal(soundOf(track({ displaySurface: 'browser' }), undefined), null);
});

test('a sound that may not go is not kept open', async t => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  const media = browser([{ displaySurface: 'monitor' }, {}]), screen = new Screen({ media, most: MOST });
  await screen.open();
  assert.deepEqual([screen.sound, media.given[0][1].readyState, screen.track.readyState], [null, 'ended', 'live']);
  screen.close();
});

test('another one picked takes the place of the first; none picked, that stays', async t => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  const media = browser([{ displaySurface: 'browser' }, {}], null, [{ displaySurface: 'window' }]), screen = new Screen({ media, most: MOST }), lost = [];
  screen.addEventListener('lost', () => lost.push(1));
  await screen.open();
  const [[first, sound]] = media.given;
  await assert.rejects(screen.open(), { name: 'NotAllowedError' });
  assert.deepEqual([screen.track, screen.sound, first.readyState], [first, sound, 'live']);
  await screen.open();
  assert.deepEqual([first.readyState, sound.readyState, screen.sound, screen.track === media.given[1][0]], ['ended', 'ended', null, true]);
  first.dispatchEvent(new Event('ended'));
  assert.equal(lost.length, 0, 'the first one\u2019s end says nothing now');
  screen.track.dispatchEvent(new Event('ended'));
  assert.deepEqual([lost.length, screen.track], [1, null]);
});

test('it is taken no bigger than it is sent, and a window that changes its size is told of', async t => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  const media = browser([{ displaySurface: 'window' }]), screen = new Screen({ media, most: MOST });
  let sized = 0;
  screen.addEventListener('sized', () => sized++);
  await screen.open();
  assert.deepEqual([media.asked[0].video.height, media.asked[0].video.frameRate.max], [{ max: 1080 }, 30]);
  t.mock.timers.tick(3000);
  assert.equal(sized, 0);
  screen.track.settings = { ...screen.track.settings, width: 900 };
  t.mock.timers.tick(3000);
  assert.equal(sized, 1);
  await screen.resize({ height: 720, fps: 30 });
  assert.deepEqual([screen.track.wanted.height, sized], [{ max: 720 }, 2]);
  screen.close();
});
