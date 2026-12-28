import test from 'node:test';
import assert from 'node:assert/strict';
import { Camera } from '../src/camera.js';

/** A phone that opens one camera at a time. `broken`: which does not open; `deaf`: no microphone. */
function phone({ broken = null, deaf = false } = {}) {
  const asked = [], open = new Set();
  const make = (kind, more) => {
    const track = Object.assign(new EventTarget(), { kind, readyState: 'live', muted: false, ...more, stop() { this.readyState = 'ended'; open.delete(this); }, applyConstraints: async c => { track.sized = c.height.ideal; } });
    return track;
  };
  const media = { asked, open, getUserMedia: async ({ video, audio }) => {
    const facing = video.facingMode.ideal;
    asked.push(`${facing}${audio ? ' with sound' : ''}`);
    if (audio && deaf) throw new Error('NotAllowedError');
    if (open.size) throw new Error('NotReadableError');
    if (facing === media.broken) throw new Error('NotFoundError');
    const picture = make('video', { facing }), sound = audio ? [make('audio')] : [];
    open.add(picture);
    return { getVideoTracks: () => [picture], getAudioTracks: () => sound };
  }, broken };
  return media;
}

test('the microphone in the same question; the picture alone when it is refused', async () => {
  assert.equal((await new Camera({ media: phone(), ios: false }).open({})).kind, 'audio');
  const media = phone({ deaf: true }), camera = new Camera({ media, ios: false });
  assert.equal(await camera.open({}), null);
  assert.deepEqual([media.asked, camera.track.readyState], [['environment with sound', 'environment'], 'live']);
  await assert.rejects(new Camera({ media: phone({ broken: 'environment' }), ios: false }).open());
});

test('the other camera, the first one closed before; back to it when the other does not open', async () => {
  const media = phone(), camera = new Camera({ media, ios: false }), tracks = [];
  camera.addEventListener('track', e => tracks.push(e.detail.track.facing));
  await camera.open();
  await camera.flip();
  assert.deepEqual([tracks, camera.facing, media.open.size], [['environment', 'user'], 'user', 1]);
  media.broken = 'environment';
  await camera.flip();
  assert.deepEqual([camera.facing, camera.track.facing, camera.track.readyState], ['user', 'user', 'live']);
  camera.close();
  assert.equal(media.open.size, 0);
});

test('pressed twice in a row it still opens one at a time', async () => {
  const media = phone(), camera = new Camera({ media, ios: false });
  await camera.open();
  await Promise.all([camera.flip(), camera.flip()]);
  assert.deepEqual([camera.facing, camera.track.readyState, media.open.size], ['environment', 'live', 1]);
});

test('back in front: an Android phone\u2019s camera is opened anew, an iPhone\u2019s goes on by itself', async t => {
  const android = phone(), camera = new Camera({ media: android, ios: false });
  await camera.open();
  const was = camera.track;
  await camera.wake();
  assert.notEqual(camera.track, was, 'it says it is live, and shows nothing');
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const iphone = phone(), other = new Camera({ media: iphone, ios: true });
  await other.open();
  await other.wake();
  assert.equal(iphone.asked.length, 1);
  other.track.muted = true;
  const waking = other.wake();
  t.mock.timers.tick(1500);
  await waking;
  assert.equal(iphone.asked.length, 2, 'it did not come back');
  other.close();
  await other.wake();
  assert.equal(iphone.asked.length, 2, 'closed: stays so');
});

test('a camera that is gone for good says so', async () => {
  const media = phone(), camera = new Camera({ media, ios: false });
  let lost = 0;
  camera.addEventListener('lost', () => lost++);
  await camera.open();
  media.getUserMedia = async () => { throw new Error('NotReadableError'); };
  await camera.wake();
  await camera.flip();
  assert.equal(lost, 2);
});
