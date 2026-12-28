// What a watched stream does here, to be copied and sent when it does not show. With no
// addresses, names, keys, rooms or messages in it: it goes to a chat.

const SECONDS = 15;
const EVENTS = 30;

const sum = (now, was, name) => now[name] === undefined ? '-' : was?.[name] === undefined ? now[name] : `${now[name]}(+${now[name] - was[name]})`;

/** How bright the picture on the screen is: "mean/most" of 0 to 255; "none" with no picture. */
export function brightness(video, make = () => document.createElement('canvas')) {
  if (!video.videoWidth) return 'none';
  try {
    const canvas = Object.assign(make(), { width: 32, height: 18 }), draw = canvas.getContext('2d', { willReadFrequently: true });
    draw.drawImage(video, 0, 0, 32, 18);
    const { data } = draw.getImageData(0, 0, 32, 18);
    let all = 0, most = 0;
    for (let i = 0; i < data.length; i += 4) {
      const light = Math.round(0.3 * data[i] + 0.59 * data[i + 1] + 0.11 * data[i + 2]);
      all += light;
      most = Math.max(most, light);
    }
    return `${Math.round(all / (data.length / 4))}/${most}`;
  } catch (error) { return error.name; }
}

/** The stream's formats in an SDP with their parameters, as both sides wrote them. */
const formats = sdp => {
  const part = sdp?.split(/^(?=m=)/m).find(p => p.startsWith('m=video ')) ?? '';
  return [...part.matchAll(/^a=rtpmap:(\d+) (H264|H265|VP8|VP9|AV1)\//gm)].map(([, n, name]) => `${n} ${name} ${part.match(new RegExp(`^a=fmtp:${n} (.*?)\\r?$`, 'm'))?.[1] ?? ''}`.trim()).join(' | ') || 'none';
};

export class StreamLog {
  #lines = []; #events = []; #last = null; #from = performance.now(); #codec = '-'; #path = '-'; #sdp = null; #decoder = '-';

  #at() { return ((performance.now() - this.#from) / 1000).toFixed(1); }

  /** Something happened: a word on it. */
  say(what) { this.#events = [...this.#events, `${this.#at()} ${what}`].slice(-EVENTS); }

  /** Each second. `stats`: an RTCStatsReport's values; `sdp`: {ours, theirs}; `track`: the picture's; `presented`: frames the element showed; `heard`: how each sound plays (`Loudness.said`). */
  look({ stats, sdp, video, track, sound, presented, heard = [] }) {
    const of = id => stats.find(s => s.id === id);
    const now = stats.find(s => s.type === 'inbound-rtp' && s.kind === 'video') ?? {};
    const pair = of(stats.find(s => s.type === 'transport')?.selectedCandidatePairId) ?? stats.find(s => s.type === 'candidate-pair' && s.nominated && s.state === 'succeeded');
    const kind = id => of(id)?.candidateType ?? '?';
    if (pair) this.#path = `${kind(pair.localCandidateId)}/${kind(pair.remoteCandidateId)}`;
    const codec = of(now.codecId);
    if (codec) this.#codec = `${codec.payloadType} ${codec.mimeType} ${codec.sdpFmtpLine ?? ''}`;
    this.#decoder = `${now.decoderImplementation ?? '-'}, power efficient ${now.powerEfficientDecoder ?? '-'}`;
    this.#sdp = sdp;
    const was = this.#last, n = name => sum(now, was, name);
    this.#last = now;
    const box = video.getBoundingClientRect(), top = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2), style = getComputedStyle(video);
    this.#lines = [...this.#lines, [
      `${this.#at()} rtp packets ${n('packetsReceived')} lost ${n('packetsLost')} received ${n('framesReceived')} decoded ${n('framesDecoded')} key ${n('keyFramesDecoded')} dropped ${n('framesDropped')} pli ${n('pliCount')} nack ${n('nackCount')} ${now.frameWidth ?? '-'}x${now.frameHeight ?? '-'}`,
      `  video ${video.paused ? 'paused' : 'plays'} ready ${video.readyState} net ${video.networkState} at ${video.currentTime.toFixed(2)} size ${video.videoWidth}x${video.videoHeight} muted ${video.muted} shown ${presented} light ${brightness(video)} error ${video.error?.code ?? 'none'}`,
      `  box ${[box.x, box.y, box.width, box.height].map(Math.round).join(',')} of ${innerWidth}x${innerHeight} on top ${top === video ? 'the video' : `${top?.tagName ?? '-'}.${top?.className ?? ''}`} ${style.display} ${style.visibility} ${style.opacity} track ${track ? `${track.readyState}${track.muted ? ' muted' : ''}${track.enabled ? '' : ' off'}` : 'none'} sound ${sound ? `${sound.readyState}${sound.muted ? ' muted' : ''}` : 'none'}`,
      ...heard.map(line => `  ${line}`),
    ].join('\n')].slice(-SECONDS);
  }

  text(build) {
    return [`Backseat stream, build ${build}`, navigator.userAgent, `installed ${navigator.standalone ?? matchMedia('(display-mode: standalone)').matches}`,
      `path ${this.#path}`, `codec ${this.#codec}`, `decoder ${this.#decoder}`, `ours ${formats(this.#sdp?.ours)}`, `theirs ${formats(this.#sdp?.theirs)}`,
      '', ...this.#events, '', ...this.#lines].join('\n');
  }
}
