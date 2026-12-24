import test from 'node:test';
import assert from 'node:assert/strict';
import { Loudness } from '../src/loudness.js';

class Stream { constructor(tracks) { this.tracks = tracks; } getTracks() { return this.tracks; } getAudioTracks() { return this.tracks; } }
globalThis.MediaStream = Stream;

/** An iPhone's: `volume` does nothing, Web Audio runs once it is let. */
function phone() {
  const context = Object.assign(new EventTarget(), { state: 'suspended', gains: [], resume: async () => {} });
  const node = more => ({ connect: next => next, disconnect() {}, ...more });
  context.createMediaStreamSource = () => node();
  context.createGain = () => { const g = node({ gain: { value: 1 } }); context.gains.push(g); return g; };
  context.createMediaStreamDestination = () => node({ stream: new Stream(['through']) });
  const goes = state => { context.state = state; context.dispatchEvent(new Event('statechange')); };
  let made = 0;
  return { context, goes, made: () => made, loudness: new Loudness({ can: false, context: () => { made++; return context; } }) };
}
const element = () => ({ srcObject: null, plays: 0, play() { this.plays++; return Promise.resolve(); } });
const plays = e => e.srcObject?.tracks ?? null;

test('where an element has a volume it is used', () => {
  const loudness = new Loudness({ can: true, context: () => assert.fail('no Web Audio') }), e = element();
  loudness.set(e, ['voice'], 0.4);
  assert.deepEqual([e.volume, plays(e)], [0.4, ['voice']]);
  loudness.set(e, ['voice'], 0.6);
  assert.deepEqual([e.volume, e.plays], [0.6, 1], 'not started again');
});

test('at its loudest it goes past Web Audio', () => {
  const { loudness, made } = phone(), e = element();
  loudness.set(e, ['voice'], 1);
  assert.deepEqual([plays(e), made()], [['voice'], 0]);
});

test('quieter on an iPhone, and heard when Web Audio stops behind a locked screen', () => {
  const { loudness, context, goes } = phone(), e = element();
  loudness.set(e, ['voice'], 0.4);
  assert.deepEqual(plays(e), ['voice'], 'Web Audio is not let yet');
  goes('running');
  assert.deepEqual([plays(e), context.gains[0].gain.value], [['through'], 0.4]);
  loudness.set(e, ['voice'], 0.7);
  assert.deepEqual([context.gains.length, context.gains[0].gain.value], [1, 0.7]);
  goes('interrupted');
  assert.deepEqual(plays(e), ['voice']);
  goes('running');
  assert.deepEqual(plays(e), ['through']);
  loudness.set(e, ['other'], 0.7);
  assert.equal(context.gains.length, 2, 'another track');
  loudness.set(e, [], 1);
  assert.equal(e.srcObject, null);
  goes('interrupted');
  assert.equal(e.srcObject, null, 'forgotten');
});
