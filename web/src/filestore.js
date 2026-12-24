// The bytes of the chat's files on this phone, in IndexedDB: as blobs, which the browser holds
// on the disk, so that a big file is never whole in memory. (Not OPFS: before Safari 26 a page
// cannot write there.)

let opened;
const open = () => opened ??= new Promise((resolve, reject) => {
  const ask = indexedDB.open('backseat-files', 1);
  ask.onupgradeneeded = () => {
    ask.result.createObjectStore('files');
    ask.result.createObjectStore('parts');
  };
  ask.onsuccess = () => {
    // The browser closed it by itself: opened anew when next asked.
    ask.result.onclose = () => { opened = undefined; };
    resolve(ask.result);
  };
  ask.onerror = () => { opened = undefined; reject(ask.error); };
});

async function run(mode, act) {
  const db = await open();
  return new Promise((resolve, reject) => {
    const deal = db.transaction(['files', 'parts'], mode);
    const asked = act(deal.objectStore('files'), deal.objectStore('parts'));
    deal.oncomplete = () => resolve(asked?.result);
    deal.onerror = deal.onabort = () => reject(deal.error);
  });
}

const partsOf = id => IDBKeyRange.bound([id, 0], [id, Infinity]);

/** What is known of each file kept (as `Files` puts it). */
export const all = () => run('readonly', files => files.getAll());
export const put = info => run('readwrite', files => { files.put(info, info.file_id); });
/** The file's blobs, in order. */
export const parts = id => run('readonly', (files, parts) => parts.getAll(partsOf(id)));
export const addPart = (id, n, blob) => run('readwrite', (files, parts) => { parts.put(blob, [id, n]); });
export const remove = id => run('readwrite', (files, parts) => { files.delete(id); parts.delete(partsOf(id)); });
/** Bytes the browser would still take; Infinity: it does not say. */
export const free = async () => {
  const { quota, usage } = await navigator.storage?.estimate?.().catch(() => ({})) ?? {};
  return quota === undefined ? Infinity : quota - usage;
};
