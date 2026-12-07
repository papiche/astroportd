// Tout script de l'interface (`web/*.js`) doit au moins se lire : une parenthèse en trop dans un seul écran suffit à le
// rendre inutilisable (« Unexpected token ')' » sur #/billets en 3.5.0), et aucun autre test ne charge les écrans en entier.
import { readdirSync, readFileSync, writeFileSync, mkdtempSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const web = join(dirname(fileURLToPath(import.meta.url)), '..', 'web');
const tmp = mkdtempSync(join(tmpdir(), 'astro-syntax-'));
let bad = 0, n = 0;
for (const f of readdirSync(web).filter((f) => f.endsWith('.js'))) {
  const copy = join(tmp, 'check.mjs'); // lu comme module, comme le navigateur le fait
  writeFileSync(copy, readFileSync(join(web, f)));
  const r = spawnSync(process.execPath, ['--check', copy], { encoding: 'utf8' });
  n++;
  if (r.status !== 0) { bad++; console.error(`✗ ${f}\n${r.stderr.split('\n').slice(0, 6).join('\n')}`); }
}
if (bad) { console.error(`${bad} script(s) illisible(s) sur ${n}`); process.exit(1); }
console.log(`web_syntax : ${n} scripts de l'interface se lisent`);
