// Before anything else of the page is loaded: the connections to the servers its rooms were on the
// last time (`remember` in lines.js) are on their way while the rest loads, and lines.js takes them.
// Not a module: those wait for the whole page.
(() => {
  const read = (store, name) => { try { return [JSON.parse(store.getItem(name)) ?? []].flat(); } catch { return []; } };
  let servers = [], starts = [];
  try { [servers, starts] = [read(localStorage, 'servers'), read(sessionStorage, 'starts')]; } catch { /* a page that keeps nothing */ }
  // Started again and again: starts.js makes this one wait.
  if (starts.filter(at => Date.now() - at < 60_000).length >= 3) return;
  const early = globalThis.early = new Map();
  for (const url of servers) try {
    const asking = new URL(url);
    asking.searchParams.set('many', '1');
    const ws = new WebSocket(asking.href), said = [];
    ws.onmessage = event => said.push(event);
    early.set(url, { ws, said });
  } catch { /* said when the room is joined */ }
})();
