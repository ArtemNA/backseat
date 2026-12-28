// The one connection's SDP between a browser and the app's webrtcbin. The app matches packets
// by its own fixed payload numbers and writes a few lines browsers do not take as they are, so
// what comes is rewritten before `setRemoteDescription` and what a browser offers before
// `setLocalDescription`. The order of the m-lines (voice, video, the stream's sound, data) is
// the app's (crates/media/src/link.rs).

/** The app's payload numbers (crates/media/src/link.rs). */
export const VOICE = 111;
export const STREAM_SOUND = 110;
export const VIDEO = {
  H264: { pt: 96, rtx: 103, fmtp: 'level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f' },
  H265: { pt: 98, rtx: 107 },
  AV1: { pt: 100, rtx: 113 },
};

const CRLF = '\r\n';

/** `sdp` as its session part and one part per m-line, line ends kept. */
const parts = sdp => sdp.replace(/\r?\n/g, CRLF).split(/^(?=m=)/m);

const isMedia = part => /^m=(audio|video) /.test(part);

/** The number an `a=rtpmap`, `a=fmtp` or `a=rtcp-fb` line is about; null for any other line. */
const numberOf = line => line.match(/^a=(?:rtpmap|fmtp|rtcp-fb):(\d+) /)?.[1] ?? null;

/**
 * Takes RED, ULPFEC and the RTX of RED out of every audio and video m-line. With RED kept,
 * Chromium does not get the packets it asks for again (their RTX names RED, not the codec):
 * a 25 s stream at 1% loss stood still for 12 s, and for 0.3 s without RED.
 */
export const dropFec = sdp => drop(sdp, ['red', 'ulpfec']);

/** Takes the formats `names` and their RTX out of every audio and video m-line. */
export function drop(sdp, names) {
  if (!names.length) return sdp;
  return parts(sdp).map(part => {
    if (!isMedia(part)) return part;
    const gone = new Set([...part.matchAll(new RegExp(`^a=rtpmap:(\\d+) (?:${names.join('|')})/`, 'gim'))].map(m => m[1]));
    for (const [, rtx, of] of part.matchAll(/^a=fmtp:(\d+) apt=(\d+)/gm)) if (gone.has(of)) gone.add(rtx);
    return part.split(CRLF)
      .filter(line => !gone.has(numberOf(line)))
      .map(line => line.startsWith('m=') ? line.split(' ').filter((word, i) => i < 3 || !gone.has(word)).join(' ') : line)
      .join(CRLF);
  }).join('');
}

/**
 * The app names Opus "OPUS/48000", with no channels; RFC 7587 has it always "opus/48000/2", and
 * Chromium refuses the m-line without. An fmtp is added where there is none; both ways in stereo.
 */
function fixOpus(sdp) {
  return parts(sdp).map(part => {
    if (!part.startsWith('m=audio ')) return part;
    const lines = part.split(CRLF).map(line => line.replace(/^(a=rtpmap:\d+ )opus\/48000(?:\/2)?$/i, '$1opus/48000/2'));
    const opus = lines.map(line => line.match(/^a=rtpmap:(\d+) opus\//)?.[1]).filter(Boolean);
    return lines.flatMap(line => {
      const n = numberOf(line);
      if (!opus.includes(n)) return [line];
      if (line.startsWith('a=fmtp:')) return [line.includes('stereo=') ? line : `${line};stereo=1`];
      const bare = line.startsWith('a=rtpmap:') && !lines.some(l => l.startsWith(`a=fmtp:${n} `));
      return bare ? [line, `a=fmtp:${n} minptime=10;useinbandfec=1;stereo=1`] : [line];
    }).join(CRLF);
  }).join('');
}

/**
 * Takes out the word on which way up a picture is. Named by both, a browser sends a phone's camera
 * as the sensor sees it, and the app shows it lying; without it the picture itself is turned.
 */
const upright = sdp => sdp.replace(/^a=extmap:\d+(?:\/\w+)? urn:3gpp:video-orientation\r?\n/gm, '');

/**
 * The bitrate a picture sent from here starts with. Left alone a browser begins at 300 kbit/s, in
 * 320x180, and with the app at the other end, which reports little of what arrives, took 40 s to
 * reach 720p. From here it still goes down at once when the way is narrow.
 */
export const START_KBIT = 2000;

/** `sdp` of the other side, by which a browser starts sending its picture at `kbit`. */
export function startAt(sdp, kbit) {
  return parts(sdp).map(part => {
    if (!part.startsWith('m=video ')) return part;
    const said = `x-google-start-bitrate=${kbit}`, lines = part.split(CRLF);
    const formats = lines.map(line => line.match(/^a=rtpmap:(\d+) (?!rtx\/)/i)?.[1]).filter(Boolean);
    return lines.flatMap(line => {
      const n = numberOf(line);
      if (!formats.includes(n)) return [line];
      if (line.startsWith('a=fmtp:')) return [line.includes('x-google-start-bitrate') ? line : `${line};${said}`];
      return line.startsWith('a=rtpmap:') && !lines.some(l => l.startsWith(`a=fmtp:${n} `)) ? [line, `a=fmtp:${n} ${said}`] : [line];
    }).join(CRLF);
  }).join('');
}

/** What the app sent (an offer or an answer), as a browser takes it. */
export const fromApp = sdp => startAt(upright(fixOpus(dropFec(sdp))), START_KBIT);

/** The app's formats that `sdp` has for the stream's picture. */
export const videoFormats = sdp => {
  const video = parts(sdp).find(part => part.startsWith('m=video ')) ?? '';
  return Object.keys(VIDEO).filter(name => new RegExp(`^a=rtpmap:\\d+ ${name}/`, 'im').test(video));
};

/**
 * A browser's offer with the app's payload numbers in place of its own: the app takes voice as
 * 111 whatever the offer says, so with others nothing it sends is heard here.
 * Of `VIDEO` it keeps what this browser named, H265 with the browser's own fmtp. (H265 has not
 * been tried against the app: it needs a browser with a hardware decoder.)
 */
export function toApp(offer, codecs = Object.keys(VIDEO).filter(name => videoFormats(offer).includes(name))) {
  const h265 = offer.match(/^a=rtpmap:(\d+) H265\/90000/m)?.[1];
  const itsOwn = h265 && offer.match(new RegExp(`^a=fmtp:${h265} (.*?)\\r?$`, 'm'))?.[1];
  const sound = pt => ({
    pts: [pt],
    lines: [`a=rtpmap:${pt} opus/48000/2`, `a=rtcp-fb:${pt} transport-cc`, `a=fmtp:${pt} minptime=10;useinbandfec=1;stereo=1`],
  });
  const video = {
    pts: [...codecs.map(c => VIDEO[c].pt), ...codecs.map(c => VIDEO[c].rtx)],
    lines: codecs.flatMap(name => {
      const { pt, rtx, fmtp = name === 'H265' ? itsOwn : undefined } = VIDEO[name];
      return [
        `a=rtpmap:${pt} ${name}/90000`,
        ...['nack', 'nack pli', 'ccm fir', 'transport-cc'].map(fb => `a=rtcp-fb:${pt} ${fb}`),
        ...(fmtp ? [`a=fmtp:${pt} ${fmtp}`] : []),
        `a=rtpmap:${rtx} rtx/90000`,
        `a=fmtp:${rtx} apt=${pt}`,
      ];
    }),
  };
  const want = [['audio', sound(VOICE)], ['video', video], ['audio', sound(STREAM_SOUND)]];
  let media = 0;
  const out = parts(upright(offer)).map(part => {
    if (!isMedia(part)) return part;
    const [kind, { pts, lines }] = want[media++] ?? [];
    if (!part.startsWith(`m=${kind} `)) throw new Error('not the m-lines of the one connection');
    const kept = part.split(CRLF).filter(line => line && numberOf(line) === null);
    kept[0] = [...kept[0].split(' ').slice(0, 3), ...pts].join(' ');
    return [...kept, ...lines, ''].join(CRLF);
  });
  if (media !== want.length) throw new Error('not the m-lines of the one connection');
  return out.join('');
}

/** The certificate's SHA-256 in `sdp`, upper-case hex with no colons. */
export function fingerprint(sdp) {
  const found = sdp.match(/^a=fingerprint:sha-256 ([0-9a-f:]+)/im);
  if (!found) throw new Error('no SHA-256 fingerprint in the SDP');
  return found[1].replaceAll(':', '').toUpperCase();
}

/** What ties a chat proof to this link: both certificates, the same text on both sides. */
export const binding = (ours, theirs) => [fingerprint(ours), fingerprint(theirs)].sort().join('|');
