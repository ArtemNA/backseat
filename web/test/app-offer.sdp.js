// The one connection's offer as the app (0.6.0-beta.1, GStreamer 1.28) writes it; the ICE
// names and the certificate are made up.
const ICE = ['a=ice-ufrag:abcd', 'a=ice-pwd:abcdefghijklmnopqrstuvwx'];
const PRINT = `a=fingerprint:sha-256 ${Array(32).fill('AB').join(':')}`;
const FEEDBACK = ['nack', 'nack pli', 'ccm fir', 'transport-cc'];
const part = (mline, mid, lines, first) => [
  mline, 'c=IN IP4 0.0.0.0', 'a=setup:actpass', ...ICE, ...(first ? [] : ['a=bundle-only']),
  'a=rtcp-mux', 'a=rtcp-rsize', 'a=sendrecv', ...lines, `a=mid:${mid}`, PRINT, 'a=rtcp-mux-only',
];
const codec = (pt, name, red, fec, rtx, redRtx) => ({
  main: [`a=rtpmap:${pt} ${name}/90000`, ...FEEDBACK.map(f => `a=rtcp-fb:${pt} ${f}`), ...(pt === 96 ? ['a=fmtp:96 packetization-mode=1'] : [])],
  rest: [`a=rtpmap:${red} red/90000`, `a=rtpmap:${fec} ulpfec/90000`, `a=rtpmap:${rtx} rtx/90000`, `a=fmtp:${rtx} apt=${pt}`, `a=rtpmap:${redRtx} rtx/90000`, `a=fmtp:${redRtx} apt=${red}`],
});
const video = [codec(96, 'H264', 101, 102, 103, 104), codec(98, 'H265', 105, 106, 107, 108), codec(100, 'AV1', 109, 112, 113, 114)];

export const APP_OFFER = [
  'v=0', 'o=- 1 0 IN IP4 0.0.0.0', 's=-', 't=0 0', 'a=ice-options:trickle',
  'a=group:BUNDLE audio0 video1 audio2 application3',
  ...part('m=audio 9 UDP/TLS/RTP/SAVPF 111 97 99', 'audio0', ['a=rtpmap:111 OPUS/48000', 'a=rtcp-fb:111 transport-cc', 'a=rtpmap:97 red/48000', 'a=rtpmap:99 ulpfec/48000'], true),
  ...part('m=video 0 UDP/TLS/RTP/SAVPF 96 98 100 101 102 103 104 105 106 107 108 109 112 113 114', 'video1', [...video.flatMap(v => v.main), ...video.flatMap(v => v.rest)]),
  ...part('m=audio 0 UDP/TLS/RTP/SAVPF 110 115 116', 'audio2', ['a=rtpmap:110 OPUS/48000', 'a=rtcp-fb:110 transport-cc', 'a=rtpmap:115 red/48000', 'a=rtpmap:116 ulpfec/48000']),
  'm=application 0 UDP/DTLS/SCTP webrtc-datachannel', 'c=IN IP4 0.0.0.0', 'a=setup:actpass', ...ICE,
  'a=bundle-only', 'a=mid:application3', 'a=sctp-port:5000', PRINT, '',
].join('\r\n');
