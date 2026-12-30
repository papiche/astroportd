// La bulle « Un coup de main ? » est traduite en entier : chaque texte de hello.js, hello-live.js, les sujets de register.html et les
// refus de la station ont leur phrase en anglais et en espagnol, sans phrase disparue.  node crates/astro-ui/tests/hello_lang.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import dict from '../web/hello-lang.js';
const read = f => readFileSync(new URL(f, import.meta.url), 'utf8');
const js = [read('../web/hello.js'), read('../web/hello-live.js')].join('\n').replace(/\/\*.*?\*\//g, '').replace(/(^|\s)\/\/ .*$/gm, '');
const topics = read('../web/register.html').match(/data-topics="([^"]+)"/)[1].split('|');
const refusals = [...read('../../../src/hello.rs').matchAll(/HelloError::\w+\("([^"]+)"/g)].map(m => m[1].charAt(0).toUpperCase() + m[1].slice(1) + '.');
const said = [...[...js.matchAll(/\bt\('([^']+)'/g), ...js.matchAll(/const DOWN = '([^']+)'/g)].map(m => m[1]), ...topics];
assert.ok(said.length > 70, 'textes trouvés : ' + said.length);
// Un texte accentué hors de t(…) serait oublié par la traduction.
const bare = [...js.matchAll(/(t\()?'([^'\n]*[éèêàçù’…][^'\n]*)'/g)].filter(m => !m[1] && !said.includes(m[2])).map(m => m[2]);
assert.deepEqual(bare, [], 'textes hors de t()');
const holes = s => [...new Set(s.match(/\{\d\}/g) || [])].sort().join();
for (const l of ['en', 'es']) {
  assert.deepEqual(said.filter(k => !dict[l][k]), [], `phrases sans traduction (${l})`);
  assert.deepEqual(Object.keys(dict[l]).filter(k => !said.includes(k) && !refusals.includes(k)), [], `phrases en trop (${l})`);
  for (const [k, v] of Object.entries(dict[l])) assert.equal(holes(v), holes(k), `${l} : ${k}`);
}
console.log('hello_lang : ok');
