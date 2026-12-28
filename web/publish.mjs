// Puts the app into a folder that is published as it is (the gh-pages branch), as its next build:
//     node publish.mjs ../../pages
// The folder is one published before, or has an empty `.nojekyll`; all else in it is replaced.
// `build.sh` goes first. Phones with the app take the new build by themselves (src/update.js).
import { createHash } from 'node:crypto';
import { cpSync, existsSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { join, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = fileURLToPath(new URL('.', import.meta.url));
const SHIPPED = ['app.css', 'check-sw.js', 'check.css', 'check.html', 'desktop.css', 'icons', 'index.html', 'manifest.webmanifest', 'pkg', 'rooms.css', 'src', 'sw.js'];

const [to] = process.argv.slice(2);
if (!to || !existsSync(join(to, '.nojekyll'))) throw new Error('to which folder? (it has a .nojekyll)');
if (!['chat_web_bg.wasm', 'licenses.txt'].every(name => existsSync(join(here, 'pkg', name)))) throw new Error('run build.sh first');

const line = (name, file) => existsSync(file) ? readFileSync(file, 'utf8').match(new RegExp(`^const ${name} = (.*);$`, 'm'))?.[1] : undefined;
const last = Number(line('BUILD', join(to, 'sw.js')) ?? 0);

const write = (file, values) => {
  let said = readFileSync(file, 'utf8');
  for (const [name, value] of Object.entries(values)) {
    const now = said.replace(new RegExp(`^((?:export )?const ${name} = ).*;$`, 'm'), (_, start) => `${start}${JSON.stringify(value)};`);
    if (now === said) throw new Error(`${file}: no ${name}`);
    said = now;
  }
  writeFileSync(file, said);
};

for (const name of readdirSync(to)) if (!name.startsWith('.')) rmSync(join(to, name), { recursive: true });
for (const name of SHIPPED) cpSync(join(here, name), join(to, name), { recursive: true });

const build = last + 1;
const version = readFileSync(join(here, '..', 'Cargo.toml'), 'utf8').match(/^version = "(.*)"$/m)[1];
write(join(to, 'src', 'build.js'), { BUILD: build, VERSION: version });

const files = {};
for (const entry of readdirSync(to, { recursive: true, withFileTypes: true }).sort((a, b) => join(a.parentPath, a.name) < join(b.parentPath, b.name) ? -1 : 1)) {
  const path = join(entry.parentPath, entry.name);
  const name = path.slice(join(to, sep).length).split(sep).join('/');
  // The worker is the browser's to keep; what starts with a dot is not the app's.
  if (!entry.isFile() || name.startsWith('.') || name === 'sw.js') continue;
  files[name] = createHash('sha256').update(readFileSync(path)).digest('hex');
}
write(join(to, 'sw.js'), { BUILD: build, FILES: files });
console.log(`build ${build} (${version}), ${Object.keys(files).length} files`);
