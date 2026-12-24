// How this browser puts the app on the phone or the PC, and the page that says so.

/** iPadOS says it is a Mac; a Mac has no touch screen. */
export const isIos = ({ ua, touchPoints }) => /iPhone|iPad|iPod/.test(ua) || (/Macintosh/.test(ua) && touchPoints > 1);

/** A phone or a tablet; an Android tablet that asks for desktop sites says it is Linux. */
export const isPhone = ({ ua, touchPoints }) => !/Windows/.test(ua) && (/Android/.test(ua) || isIos({ ua, touchPoints }) || touchPoints > 1);

/**
 * What the page shows: 'windows' (there is an app for it), 'app' (it runs installed), 'ios'
 * (Share, Add to Home Screen), 'ios-inside' (a browser inside another iPhone app: open in Safari
 * first), 'inside' (the same on Android), 'button' (the browser installs it itself, or its menu
 * does) or 'desktop' (a Mac or Linux: no app, nothing to install).
 */
export function way({ ua, touchPoints = 0, standalone = false }) {
  if (/Windows/.test(ua)) return 'windows';
  if (standalone) return 'app';
  const inside = /FBAN|FBAV|Instagram|Line\/|Telegram|TikTok|musical_ly/.test(ua);
  if (isIos({ ua, touchPoints })) return inside || !/Safari\//.test(ua) ? 'ios-inside' : 'ios';
  // An Android tablet asks for desktop sites as Linux; its touch screen tells.
  if (!/Android/.test(ua) && touchPoints < 2) return 'desktop';
  return inside || /; wv\)/.test(ua) ? 'inside' : 'button';
}

/** The first of the user's languages there are texts in, else English. One not chosen is null. */
export function pickLanguage(wanted, known) {
  return wanted.filter(Boolean).map(l => l.slice(0, 2).toLowerCase()).find(l => known.includes(l)) ?? 'en';
}
