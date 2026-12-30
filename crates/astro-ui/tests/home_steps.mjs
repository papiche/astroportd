// Étapes « Bien démarrer » de l'accueil d'un membre (web/m-home.js) : fonction pure, rejouée sans navigateur.
//   node crates/astro-ui/tests/home_steps.mjs
import { readFileSync, writeFileSync, mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import assert from 'node:assert/strict';

const src = readFileSync(join(dirname(fileURLToPath(import.meta.url)), '../web/m-home.js'), 'utf8');
const tmp = join(mkdtempSync(join(tmpdir(), 'home-')), 'm-home.mjs');
writeFileSync(tmp, src);
const { news } = await import(pathToFileURL(tmp));
// Un seul modèle d'étapes pour l'accueil et Mon parcours (web/m-journey.js).
const jsrc = readFileSync(join(dirname(fileURLToPath(import.meta.url)), '../web/m-journey.js'), 'utf8');
const jtmp = join(dirname(tmp), 'm-journey.mjs');
writeFileSync(jtmp, jsrc);
const { journey, phone } = await import(pathToFileURL(jtmp));
const flat = d => journey(d).flatMap(x => x[1]), step = (d, w) => flat(d).find(s => s.title.includes(w));

// Compte neuf : rien de fait ; appels en échec (null) : jamais d'exception.
let r = flat({ dash: { sovereignty: { encrypted_files: 0 } }, faces: { enabled: true, people: [] }, friends: { friends: [] }, backup: { mine: null }, me: { ai: false } });
assert.ok(r.every(s => !s.done));
assert.ok(flat({}).every(s => !s.done));
// Reconnaissance des visages absente de la station : l'étape n'existe pas.
assert.ok(!flat({ faces: { enabled: false } }).some(s => s.title.includes('visage')));
// Lecture des documents : l'étape n'existe que si la station sait lire ; cochée quand elle lit (ici ou chez un ami).
assert.equal(step({}, 'documents'), undefined);
assert.equal(step({ reading: { state: 'off' } }, 'documents').done, false);
assert.equal(step({ reading: { state: 'friend' } }, 'documents').done, true);
// Le téléphone (audit B16) : un jeton créé ne suffit pas ; un dossier seul ne vaut pas contacts et agenda.
assert.equal(phone({ devices: [{ root: '/', last_used: null }] }).done, false, 'jeton jamais servi');
assert.match(phone({ devices: [{ root: '/', last_used: null }] }).why, /premier contact/);
assert.equal(phone({ devices: [{ root: '/Photos', last_used: 1 }] }).done, false, 'un dossier seul');
assert.equal(phone({ devices: [{ root: '/', last_used: 1 }] }).done, true);
assert.equal(step({ devices: { devices: [{ root: '/', last_used: 1 }] } }, 'smartphone').done, true);
// Après une rencontre, la suite s'ouvre sur la personne, jamais sur « Mon code » : elle-même si elle est seule, sinon « Avec qui ? ».
for (const [n, href] of [[0, '#/rencontre'], [1, '#/rencontre?to=h0'], [2, '#/rencontre?avec=1']]) {
  const d = { friends: { friends: Array.from({ length: n }, (_, i) => ({ hex: 'h' + i })) } };
  for (const w of ['Notre photo', 'visio']) assert.equal(step(d, w).href, href, `${n} proche(s) : ${w}`);
}
assert.equal(step({ invites: { invites: [{ state: 'opened' }] } }, 'ses photos').done, false);
assert.equal(step({ invites: { invites: [{ state: 'claimed' }] } }, 'ses photos').done, true);
// L'assistant ne promet plus que rien ne part ailleurs (audit A06).
assert.ok(!step({}, 'assistant').why.includes('rien envoyer'));
console.log('accueil : étapes OK');

// « Pour vous » : rien à faire = encart vide ; partages en attente d'abord, puis ressemblances (avant les visages inconnus).
assert.deepEqual(news({ faces: null, shares: null }), []);
let n = news({ faces: { suggestions: [{}, {}], unknown: 9 }, shares: { pending: [{ count: 12, name: 'Fred' }] } });
assert.equal(n.length, 2); assert.deepEqual(n[0].text.slice(1), [12, 'Fred']); assert.equal(n[1].href, '#/people/tri?grand'); assert.deepEqual(n[1].text, ['{0} visage(s) à confirmer', 2]);
assert.deepEqual(news({ faces: { suggestions: [], unknown: 4 } })[0].text, ['{0} visage(s) à nommer', 4]);
// Un ami en secours passe avant tout le reste.
n = news({ faces: { suggestions: [{}], unknown: 0 }, shares: { pending: [] }, backup: { hosting: [{ label: 'Léa', rescue: { station: 'x' } }, { label: 'Max' }] } });
assert.deepEqual(n.map(x => x.icon), ['🆘', '🫂']); assert.equal(n[0].href, '#/backup'); assert.deepEqual(n[0].text[1], 'Léa');
// Un agent attend une réponse : juste après l'ami en secours, avant le reste ; une demande déjà tranchée ne compte pas.
n = news({ faces: { suggestions: [{}] }, backup: { hosting: [{ label: 'Léa', rescue: { station: 'x' } }] }, agents: { requests: [{ state: 'granted', agent: 'X', site: 'a.org' }, { state: 'pending', mode: 'accord', agent: 'BORIS', site: 'framagit.org' }] } });
assert.deepEqual(n.map(x => x.icon), ['🆘', '🤖', '🫂']); assert.deepEqual(n[1].text, ['{0} demande l\'accès à {1}', 'BORIS', 'framagit.org']); assert.equal(n[1].href, '#/agents');
assert.deepEqual(news({ agents: { requests: [{ state: 'granted', agent: 'X', site: 'a.org' }] } }), []);
// L'appelant est nommé : le nom donné à l'agent, et le programme qui parle s'il dit autre chose.
assert.equal(news({ agents: { requests: [{ state: 'pending', agent: 'BORIS', client: 'Claude Code 2.1.3', site: 'a.org' }] } })[0].text[1], 'BORIS (Claude Code 2.1.3)');
assert.equal(news({ agents: { requests: [{ state: 'pending', agent: 'OpenClaw', client: 'openclaw 0.9', site: 'a.org' }] } })[0].text[1], 'OpenClaw');
// Vigie de Public : un fichier qui en dit trop passe avant les photos et les visages ; rien à signaler = rien d'affiché.
// Une photo HEIC non servie n'en dit pas trop (les autres photos partent nettoyées) : elle n'alarme pas l'accueil.
n = news({ faces: { suggestions: [{}] }, shares: { pending: [{ count: 1, name: 'Fred' }] }, fp: { privacy: { unserved: 2, sensitive: 3 } } });
assert.deepEqual(n.map(x => x.icon), ['🔒', '📸', '🫂']); assert.equal(n[0].text[1], 3); assert.equal(n[0].href, '#/cloud?p=%2FPublic');
assert.deepEqual(news({ fp: { privacy: { unserved: 2, sensitive: 0 } } }), []);
console.log('accueil : « Pour vous » OK');

// Gardiens : aucun hors de cette station = alerte tant qu'il n'y en a pas ; un gardien d'ailleurs la fait taire.
n = news({ backup: { hosting: [], guardians: [] } });
assert.deepEqual(n.map(x => x.icon), ['⚠️']); assert.equal(n[0].href, '#/backup');
assert.deepEqual(news({ backup: { guardians: [{ label: 'Bob', same_station: true }] } }).map(x => x.icon), ['⚠️'], 'un gardien sur la même station ne protège pas');
assert.deepEqual(news({ backup: { guardians: [{ label: 'Léa', same_station: false }] } }), []);
assert.deepEqual(news({ backup: { mine: null } }), [], 'ancienne réponse sans gardiens : pas d\'alerte inventée');
// Restauration en cours : le suivi du retour des fichiers, après un secours éventuel ; terminée = plus rien.
n = news({ backup: { hosting: [{ label: 'Léa', rescue: {} }], guardians: [{ same_station: false }], restore: { state: 'late', returned: ['Léa'], waiting: [{ label: 'Paul', seen_days: 4 }] } } });
assert.deepEqual(n.map(x => x.icon), ['🆘', '📦']); assert.deepEqual(n[1].text.slice(1), [1, 1]);
assert.deepEqual(news({ backup: { guardians: [{ same_station: false }], restore: { state: 'done', returned: ['Léa'], waiting: [] } } }), []);
console.log('accueil : gardiens et retour des fichiers OK');
