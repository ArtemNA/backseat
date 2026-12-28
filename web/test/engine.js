// The chat's engine for the tests, from web/pkg (`build.sh` makes it); null when not built.
import { existsSync, readFileSync } from 'node:fs';

const at = new URL('../pkg/', import.meta.url);

/** Each `name` is an engine of its own, with a store of its own. */
export async function loadEngine(name = '') {
  if (!existsSync(new URL('chat_web_bg.wasm', at))) return null;
  const engine = await import(new URL(`chat_web.js?${name}`, at));
  engine.initSync({ module: readFileSync(new URL('chat_web_bg.wasm', at)) });
  return engine;
}

/** A file of data/. (profile.json: a person made up for these tests, their keys used nowhere.) */
export const data = name => readFileSync(new URL(`data/${name}`, import.meta.url), 'utf8');
