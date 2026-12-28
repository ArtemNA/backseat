// What this browser keeps between starts: a few named values in IndexedDB.

let opened;
const open = () => opened ??= new Promise((resolve, reject) => {
  const ask = indexedDB.open('backseat', 1);
  ask.onupgradeneeded = () => ask.result.createObjectStore('kept');
  ask.onsuccess = () => {
    // A later build that changes what is here can only do it once nobody holds it.
    ask.result.onversionchange = () => { ask.result.close(); opened = undefined; };
    // The browser closed it by itself: opened anew when next asked.
    ask.result.onclose = () => { opened = undefined; };
    resolve(ask.result);
  };
  ask.onerror = () => { opened = undefined; reject(ask.error); };
});

let over = false;
/** Another page has the rooms now (only.js): nothing of this one is written any more. */
export const giveUp = () => { over = true; };

async function run(mode, act) {
  if (over && mode === 'readwrite') throw new Error('another page has the rooms');
  const db = await open();
  return new Promise((resolve, reject) => {
    const deal = db.transaction('kept', mode);
    const asked = act(deal.objectStore('kept'));
    deal.oncomplete = () => resolve(asked?.result);
    deal.onerror = deal.onabort = () => reject(deal.error);
  });
}

export const get = name => run('readonly', kept => kept.get(name));

/** Puts `next(value)` in place of what `name` is, with nothing of another page or the worker between. */
export const change = (name, next) => run('readwrite', kept => {
  const asked = kept.get(name);
  asked.onsuccess = () => kept.put(next(asked.result), name);
});

/** Keeps all of `values` (name to value) or, when that fails, none. */
export const set = values => run('readwrite', kept => { for (const [name, value] of Object.entries(values)) kept.put(value, name); });
