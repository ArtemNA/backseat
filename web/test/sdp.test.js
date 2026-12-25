import test from 'node:test';
import assert from 'node:assert/strict';
import { START_KBIT, binding, drop, dropFec, fingerprint, fromApp, startAt, toApp, videoFormats } from '../src/sdp.js';
import { APP_OFFER } from './app-offer.sdp.js';

const mlines = sdp => sdp.split('\r\n').filter(l => l.startsWith('m='));

// A browser's offer of the one connection, its own numbers in it.
const BROWSER_OFFER = [
  'v=0', 'o=- 1 2 IN IP4 127.0.0.1', 's=-', 't=0 0', 'a=group:BUNDLE 0 1 2 3',
  'm=audio 9 UDP/TLS/RTP/SAVPF 111 63 9', 'a=mid:0', 'a=sendrecv', 'a=rtpmap:111 opus/48000/2', 'a=rtcp-fb:111 transport-cc', 'a=fmtp:111 minptime=10;useinbandfec=1', 'a=rtpmap:63 red/48000/2', 'a=fmtp:63 111/111', 'a=rtpmap:9 G722/8000',
  'm=video 9 UDP/TLS/RTP/SAVPF 96 97 45 46 39 49', 'a=mid:1', 'a=sendrecv', 'a=rtpmap:96 VP8/90000', 'a=rtpmap:97 rtx/90000', 'a=fmtp:97 apt=96', 'a=rtpmap:45 AV1/90000', 'a=rtpmap:46 rtx/90000', 'a=fmtp:46 apt=45', 'a=rtpmap:39 H264/90000', 'a=fmtp:39 profile-level-id=640c1f', 'a=rtpmap:49 H265/90000', 'a=fmtp:49 level-id=93;profile-id=1;tier-flag=0;tx-mode=SRST', 'a=ssrc:5 cname:x',
  'm=audio 9 UDP/TLS/RTP/SAVPF 111', 'a=mid:2', 'a=sendrecv', 'a=rtpmap:111 opus/48000/2',
  'm=application 9 UDP/DTLS/SCTP webrtc-datachannel', 'a=mid:3', 'a=sctp-port:5000', '',
].join('\r\n');

test('RED, ULPFEC and the RTX of RED go; the codecs and their own RTX stay', () => {
  const sdp = dropFec(APP_OFFER);
  assert.doesNotMatch(sdp, /red\/|ulpfec\//);
  assert.deepEqual(mlines(sdp), [
    'm=audio 9 UDP/TLS/RTP/SAVPF 111',
    'm=video 0 UDP/TLS/RTP/SAVPF 96 98 100 103 107 113',
    'm=audio 0 UDP/TLS/RTP/SAVPF 110',
    'm=application 0 UDP/DTLS/SCTP webrtc-datachannel',
  ]);
  assert.deepEqual([...sdp.matchAll(/apt=(\d+)/g)].map(m => m[1]), ['96', '98', '100']);
});

test('a port with the number of one that goes stays', () => {
  const sdp = 'v=0\r\nm=audio 97 UDP/TLS/RTP/SAVPF 111 97\r\na=rtpmap:111 opus/48000/2\r\na=rtpmap:97 red/48000\r\n';
  assert.deepEqual(mlines(dropFec(sdp)), ['m=audio 97 UDP/TLS/RTP/SAVPF 111']);
});

test("the app's Opus gets its two channels and one fmtp", () => {
  const sdp = fromApp(APP_OFFER);
  assert.deepEqual(sdp.match(/a=rtpmap:\d+ opus.*/gi), ['a=rtpmap:111 opus/48000/2', 'a=rtpmap:110 opus/48000/2']);
  assert.deepEqual(sdp.match(/a=fmtp:11[01] .*/g), ['a=fmtp:111 minptime=10;useinbandfec=1;stereo=1', 'a=fmtp:110 minptime=10;useinbandfec=1;stereo=1']);
  assert.equal(fromApp(sdp), sdp, 'done twice it is the same');
});

test("a browser's offer carries the app's numbers and nothing else", () => {
  const sdp = toApp(BROWSER_OFFER);
  assert.deepEqual(mlines(sdp), [
    'm=audio 9 UDP/TLS/RTP/SAVPF 111',
    'm=video 9 UDP/TLS/RTP/SAVPF 96 98 100 103 107 113',
    'm=audio 9 UDP/TLS/RTP/SAVPF 110',
    'm=application 9 UDP/DTLS/SCTP webrtc-datachannel',
  ]);
  assert.doesNotMatch(sdp, /VP8|G722|red\/|:45 |:46 |:39 |:49 |640c1f/);
  assert.match(sdp, /a=rtpmap:96 H264\/90000\r\n/);
  assert.match(sdp, /a=fmtp:98 level-id=93;profile-id=1;tier-flag=0;tx-mode=SRST\r\n/, 'H265 as the browser has it');
  assert.match(sdp, /a=fmtp:113 apt=100\r\n/);
  for (const kept of ['a=mid:0', 'a=mid:1', 'a=ssrc:5 cname:x', 'a=sctp-port:5000']) assert.ok(sdp.includes(`${kept}\r\n`), kept);
  assert.ok(sdp.endsWith('\r\n') && !sdp.includes('\r\n\r\n'));
});

test('a format the browser did not name is not offered', () => {
  // An iPhone 13 names no AV1: offered all the same, the app would send what shows nothing.
  const offer = BROWSER_OFFER.replace('a=rtpmap:45 AV1/90000\r\n', '');
  assert.deepEqual(videoFormats(offer), ['H264', 'H265']);
  assert.equal(mlines(toApp(offer))[1], 'm=video 9 UDP/TLS/RTP/SAVPF 96 98 103 107');
});

test('a format that did not show is dropped with its RTX, on both sides', () => {
  const ours = toApp(drop(BROWSER_OFFER, ['H265']));
  assert.equal(mlines(ours)[1], 'm=video 9 UDP/TLS/RTP/SAVPF 96 100 103 113');
  const theirs = drop(fromApp(APP_OFFER), ['H265']);
  assert.deepEqual(videoFormats(theirs), ['H264', 'AV1']);
  assert.equal(mlines(theirs)[1], 'm=video 0 UDP/TLS/RTP/SAVPF 96 100 103 113');
  assert.equal(drop(theirs, []), theirs);
});

test('an offer with other m-lines is refused', () => {
  const at = BROWSER_OFFER.indexOf('m=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:2');
  const cut = BROWSER_OFFER.slice(0, at) + BROWSER_OFFER.slice(BROWSER_OFFER.indexOf('m=application'));
  assert.throws(() => toApp(cut), /m-lines/);
  assert.throws(() => toApp(BROWSER_OFFER.replace('m=video', 'm=audio')), /m-lines/);
});

test('the binding is the same text on both sides, written as the app writes it', () => {
  const [a, b] = ['0f:A0', 'ff:01'].map(f => `v=0\r\na=fingerprint:sha-256 ${f}\r\n`);
  assert.equal(fingerprint(a), '0FA0');
  assert.equal(binding(a, b), '0FA0|FF01');
  assert.equal(binding(b, a), binding(a, b));
  assert.throws(() => fingerprint('v=0\r\na=fingerprint:sha-1 00\r\n'));
});

test('a picture sent from here starts at a good bitrate; voice and the repeats are left alone', () => {
  const sdp = startAt(fromApp(APP_OFFER), 1234);
  const said = sdp.match(/a=fmtp:\d+ .*x-google-start-bitrate=.*/g).map(line => line.match(/^a=fmtp:(\d+)/)[1]);
  assert.deepEqual(said.sort(), ['100', '96', '98'], 'each format once, those with no fmtp too');
  assert.ok(sdp.includes(`x-google-start-bitrate=${START_KBIT}`) && !sdp.includes('1234'), 'done twice it is the same');
});

test('neither side is told which way up a picture is: it comes turned already', () => {
  const line = 'a=extmap:3 urn:3gpp:video-orientation\r\n', other = 'a=extmap:4 urn:ietf:params:rtp-hdrext:sdes:mid\r\n';
  const offer = BROWSER_OFFER.replace('a=mid:1\r\n', `a=mid:1\r\n${line}${other}`);
  for (const sdp of [toApp(offer), fromApp(offer)]) assert.deepEqual([sdp.includes('orientation'), sdp.includes(other)], [false, true]);
});
