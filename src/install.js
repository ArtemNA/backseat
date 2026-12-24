// How this browser puts the app on the phone or the PC, and the page that says so.

/** iPadOS says it is a Mac; a Mac has no touch screen. */
const isIos = ({ ua, touchPoints }) => /iPhone|iPad|iPod/.test(ua) || (/Macintosh/.test(ua) && touchPoints > 1);

/**
 * What the page shows: 'app' (it runs installed), 'ios' (Share, Add to Home Screen),
 * 'ios-inside' (a browser inside another iPhone app: open in Safari first), 'inside' (the same
 * on Android) or 'button' (the browser installs it itself, or its menu does).
 */
export function way({ ua, touchPoints = 0, standalone = false }) {
  if (standalone) return 'app';
  const inside = /FBAN|FBAV|Instagram|Line\/|Telegram|TikTok|musical_ly/.test(ua);
  if (isIos({ ua, touchPoints })) return inside || !/Safari\//.test(ua) ? 'ios-inside' : 'ios';
  return inside || /; wv\)/.test(ua) ? 'inside' : 'button';
}

/** The first of the user's languages there are texts in, else English. */
export function pickLanguage(wanted, known) {
  return wanted.map(l => l.slice(0, 2).toLowerCase()).find(l => known.includes(l)) ?? 'en';
}
