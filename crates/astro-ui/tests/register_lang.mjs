// La page d'inscription est traduite en entier : chaque texte de register.html et de register.js a sa phrase en anglais et en
// espagnol, avec les mêmes {0}, et le dictionnaire ne garde aucune phrase disparue.  node crates/astro-ui/tests/register_lang.mjs
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import dict from '../web/register.lang.js';
const read = f => readFileSync(new URL('../web/' + f, import.meta.url), 'utf8');
const html = read('register.html').replace(/<(script|style)\b[\s\S]*?<\/\1>|<!--[\s\S]*?-->/g, ''), js = read('register.js');
const neutral = new Set(['journalctl --user -u astroportd', 'léa-x7k2p9@…', 'Français', 'English', 'Español']);
const used = new Set([
  ...html.split(/<[^>]*>/).map(s => s.trim()).filter(s => /\p{L}/u.test(s) && !neutral.has(s)),
  ...[/\bt\('([^']+)'/g, /\['\w+', '([^']+)'\]/g, /\d{3}: '([^']+)'/g].flatMap(re => [...js.matchAll(re)].map(m => m[1])),
]);
assert.ok(used.size > 70, 'textes trouvés : ' + used.size);
const holes = s => [...new Set(s.match(/\{\d\}/g) || [])].sort().join();
for (const l of ['en', 'es']) {
  assert.deepEqual([...used].filter(k => !dict[l][k]), [], `phrases sans traduction (${l})`);
  assert.deepEqual(Object.keys(dict[l]).filter(k => !used.has(k)), [], `phrases en trop (${l})`);
  for (const [k, v] of Object.entries(dict[l])) assert.equal(holes(v), holes(k), `${l} : ${k}`);
}
console.log('register_lang : ok');
