// Many rooms over one WebSocket (crates/protocol/src/many.rs). A browser opens one at a time to a
// server, so each room waited for the handshakes of those before it: seconds, on a phone.

/** Lines on one connection; the server closes one more than its `MAX_LINES`. */
const MAX_LINES = 32;

/** The connections a line can still join, by address. */
const open = new Map();
/** Addresses whose server knows no lines, as it was last seen. */
const alone = new Set();

/**
 * A room's connection to the server at `url`, to be used as a WebSocket of its own; throws as one.
 * Those asked for while one is there or on its way share it, where the server can do that.
 */
export function dial(url) {
  const shared = open.get(url);
  if (shared && shared.size < MAX_LINES) return shared.line();
  return new Shared(url).line();
}

/** The servers of the rooms here, for the next start (early.js). */
export function remember(urls) {
  try { localStorage.setItem('servers', JSON.stringify([...new Set(urls)])); } catch { /* that start is slower */ }
}

/** The connection to `url` that was begun before the page was loaded, once; undefined: none, or it is over. */
function begun(url) {
  const early = globalThis.early?.get(url);
  globalThis.early?.delete(url);
  return early?.ws.readyState <= 1 ? early : undefined;
}

class Line {
  onopen = null; onmessage = null; onclose = null;
  #state = 0;
  /** What it goes over: a `Shared`, or a WebSocket of its own; and its number there. */
  over; n;

  constructor(over, n) { [this.over, this.n] = [over, n]; }

  get readyState() { return this.#state === 1 ? this.over.readyState : this.#state; }

  send(text) { this.over.send(this.n ? `${this.n} ${text}` : text); }

  close() {
    if (this.#state > 1) return;
    this.#state = 2;
    this.over.close(this);
  }

  opened() {
    if (this.#state !== 0) return;
    this.#state = 1;
    this.onopen?.();
  }

  closed() {
    if (this.#state === 3) return;
    this.#state = 3;
    this.onclose?.();
  }

  /** The server knows no lines: this one goes on over a WebSocket of its own. */
  part(url) {
    const ws = new WebSocket(url);
    this.n = 0;
    this.over = { get readyState() { return ws.readyState; }, send: text => ws.send(text), close: () => ws.close() };
    ws.onopen = () => this.opened();
    ws.onmessage = event => this.onmessage?.(event);
    ws.onclose = () => this.closed();
  }
}

class Shared {
  #url; #ws; #lines = new Map(); #next = 0;
  /** Whether the server knows lines; null: it has said nothing yet. */
  #many = null;

  constructor(url) {
    this.#url = url;
    const early = begun(url), asking = new URL(url);
    asking.searchParams.set('many', '1');
    const ws = this.#ws = early?.ws ?? new WebSocket(asking.href);
    // The first room asks to be let in at once: any server takes that.
    ws.onopen = () => this.#lines.get(0)?.opened();
    ws.onmessage = event => this.#take(event);
    ws.onclose = () => {
      this.#forget();
      const lines = [...this.#lines.values()];
      this.#lines.clear();
      for (const line of lines) line.closed();
    };
    if (!alone.has(url)) open.set(url, this);
    // What it said meanwhile, when the first room listens.
    if (early && ws.readyState === 1) queueMicrotask(() => {
      ws.onopen();
      for (const event of early.said) this.#take(event);
    });
  }

  get readyState() { return this.#ws.readyState; }
  get size() { return this.#lines.size; }

  line() {
    const line = new Line(this, this.#next++);
    this.#lines.set(line.n, line);
    // Its owner has yet to listen.
    if (this.#many) queueMicrotask(() => line.opened());
    return line;
  }

  send(text) { this.#ws.send(text); }

  close(line) {
    this.#lines.delete(line.n);
    if (!this.#lines.size) {
      this.#forget();
      this.#ws.close();
    } else if (this.#many) this.#ws.send(`${line.n}`);
    queueMicrotask(() => line.closed());
  }

  /** No line joins this one any more. */
  #forget() { if (open.get(this.#url) === this) open.delete(this.#url); }

  #take(event) {
    const text = event.data;
    if (this.#many === null) {
      this.#many = text === '{"type":"many"}';
      if (this.#many) {
        alone.delete(this.#url);
        // Left before we knew how to say so.
        if (!this.#lines.has(0)) this.#ws.send('0');
        for (const line of [...this.#lines.values()]) line.opened();
        return;
      }
      alone.add(this.#url);
      this.#forget();
      for (const [n, line] of [...this.#lines]) if (n) {
        this.#lines.delete(n);
        line.part(this.#url);
      }
      if (!this.#lines.size) this.#ws.close();
    }
    if (!this.#many) return void this.#lines.get(0)?.onmessage?.(event);
    const [, n, message] = text.match(/^(?:(\d+)(?: |$))?([^]*)$/);
    const line = this.#lines.get(Number(n ?? 0));
    if (message) return void line?.onmessage?.({ data: message });
    this.#lines.delete(line?.n);
    if (!this.#lines.size) {
      this.#forget();
      this.#ws.close();
    }
    line?.closed();
  }
}
