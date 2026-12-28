// Reads a QR code through the camera.

const EVERY_MS = 200;
/** The longer side of the picture looked at: enough for a dense code, light enough for a phone. */
const SIDE = 960;

/** The luma of an RGBA picture, a byte a pixel. */
export function grey(rgba) {
  const luma = new Uint8Array(rgba.length / 4);
  for (let i = 0; i < luma.length; i++) luma[i] = (rgba[4 * i] * 77 + rgba[4 * i + 1] * 150 + rgba[4 * i + 2] * 29) >> 8;
  return luma;
}

/** The browser's own reader where it has one (Chrome on Android), else the engine's. */
async function reader(engine) {
  const formats = await globalThis.BarcodeDetector?.getSupportedFormats().catch(() => []) ?? [];
  if (formats.includes('qr_code')) {
    const detector = new BarcodeDetector({ formats: ['qr_code'] });
    return async video => (await detector.detect(video))[0]?.rawValue;
  }
  const canvas = document.createElement('canvas');
  const context = canvas.getContext('2d', { willReadFrequently: true });
  return async video => {
    const scale = Math.min(1, SIDE / Math.max(video.videoWidth, video.videoHeight));
    canvas.width = Math.round(video.videoWidth * scale);
    canvas.height = Math.round(video.videoHeight * scale);
    context.drawImage(video, 0, 0, canvas.width, canvas.height);
    return engine.readQr(grey(context.getImageData(0, 0, canvas.width, canvas.height).data), canvas.width);
  };
}

/**
 * Shows the back camera in `video` until `take(text)` says true to a code it saw; that text.
 * Null once `signal` is aborted. Rejects when there is no camera or it is not allowed.
 * With `hold` the camera goes on after the code, unseen, until that is aborted: only while a page
 * captures does Safari tell a link the phone's own address, and a PC on the same Wi-Fi may be
 * reached by no other.
 */
export async function scan(video, engine, { signal, hold, take = () => true } = {}) {
  const stream = await navigator.mediaDevices.getUserMedia({ video: { facingMode: 'environment', width: { ideal: 1920 }, height: { ideal: 1080 } } });
  let held = false;
  const stop = () => stream.getTracks().forEach(track => track.stop());
  try {
    video.srcObject = stream;
    video.muted = video.playsInline = true;
    await video.play();
    const read = await reader(engine);
    while (!signal?.aborted) {
      const text = video.videoWidth ? await read(video).catch(() => undefined) : undefined;
      if (text && take(text)) {
        held = Boolean(hold && !hold.aborted);
        if (held) hold.addEventListener('abort', stop, { once: true });
        return text;
      }
      await new Promise(resolve => setTimeout(resolve, EVERY_MS));
    }
    return null;
  } finally {
    if (!held) stop();
    video.srcObject = null;
  }
}
