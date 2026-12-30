// Classement de l'annuaire des stations (/stations) : la plus proche qui accueille d'abord.
import assert from 'node:assert/strict';
import { rank, canHost, freeSeats, distanceKm } from '../web/stations.js';

const toulouse = { lat: 43.60, lon: 1.44 };
const st = (name, o) => ({ station: name, name, open: true, used: 0, total: 0, join: 'https://' + name + '/register', at: 100, lat: null, lon: null, ...o });

assert.ok(Math.abs(distanceKm(toulouse, { lat: 48.86, lon: 2.35 }) - 588) < 5, 'Toulouse–Paris ≈ 588 km');
assert.equal(freeSeats(st('a', { used: 3, total: 0 })), Infinity, '0 = sans limite');
assert.equal(canHost(st('b', { used: 5, total: 5 })), false, 'complète');
assert.equal(canHost(st('c', { join: null })), false, 'sans adresse publique, injoignable depuis ailleurs');
assert.equal(canHost(st('d', { join: null, self: true })), true, 'celle-ci reste joignable');

const list = [
  st('paris', { lat: 48.86, lon: 2.35, used: 1, total: 500 }),
  st('albi', { lat: 43.93, lon: 2.15, used: 499, total: 500 }),
  st('muret', { lat: 43.46, lon: 1.33, used: 10, total: 10 }), // la plus proche, mais complète
  st('sans-gps', { used: 0, total: 0 }),
  st('fermee', { lat: 43.6, lon: 1.44, open: false }),
];
const near = rank(list, toulouse).map(s => s.name);
assert.deepEqual(near, ['albi', 'paris', 'sans-gps', 'fermee', 'muret'], 'proches qui accueillent, puis sans position, puis celles qui n’accueillent pas (par distance)');
const blind = rank(list, null).map(s => s.name);
assert.equal(blind[0], 'sans-gps', 'sans position du visiteur : la plus libre');
assert.equal(rank([st('x', { lat: 43.6, lon: 1.44, used: 9, total: 10 }), st('y', { lat: 43.62, lon: 1.45, used: 1, total: 10 })], toulouse)[0].name, 'y', 'à moins de 5 km près, la plus libre');
console.log('stations_rank : ok');
// Portail : la porte ouverte à l'arrivée.
import { door } from '../web/stations.js';
assert.equal(door('#membre', null), 'member', 'lien « Retrouver ma station » de la connexion');
assert.equal(door('#nouveau', { url: 'https://a' }), 'new', 'l’adresse prime sur la mémoire');
assert.equal(door('', { url: 'https://a' }), 'member', 'déjà venu : la porte des membres');
assert.equal(door('', null), 'new', 'premier passage : la porte des nouveaux');
console.log('portail : portes OK');
// Disque : places MULTIPASS = tranches de 10 Go du disque LIBRE, parts ZEN Card = tranches de 128 Go ; sans disque annoncé, rien.
import { diskSlots, inviteOf, joinHref } from '../web/stations.js';
assert.deepEqual(diskSlots({ storage_free_gb: 635 }), { gb: 635, multipass: 63, zencard: 4 }, '635 Go libres = 63 places, 4 parts');
assert.deepEqual(diskSlots({ storage_free_gb: 9 }), { gb: 9, multipass: 0, zencard: 0 }, 'moins de 10 Go : aucune place');
assert.equal(diskSlots({ storage_free_gb: null }), null, 'disque non annoncé (station legacy)');
assert.equal(diskSlots({}), null, 'champ absent');
assert.equal(freeSeats(st('e', { used: 0, total: 500, storage_free_gb: 635 })), 63, 'le disque borne les 500 comptes');
assert.equal(freeSeats(st('f', { used: 498, total: 500, storage_free_gb: 3899 })), 2, 'le plafond de comptes borne le disque');
assert.equal(freeSeats(st('g', { used: 0, total: 0, storage_free_gb: 95 })), 9, 'sans plafond : le disque seul');
assert.equal(canHost(st('h', { used: 0, total: 500, storage_free_gb: 8 })), false, 'disque plein : complète');
console.log('disque : places de 10 Go, parts de 128 Go OK');

// Une invitation suit le visiteur vers la station qu'il choisit ; le jeton reste dans le fragment, jamais dans la requête.
const tok = 'ab'.repeat(16);
assert.equal(inviteOf('#invite=' + tok), tok); assert.equal(inviteOf('#invite=../x'), null); assert.equal(inviteOf('#membre'), null);
assert.equal(door('#invite=' + tok, { url: 'https://x.org' }), 'new', 'une invitation ouvre la porte des nouveaux');
assert.equal(joinHref({ self: true }, tok, 'https://a.org'), '/i/' + tok);
assert.equal(joinHref({ url: 'https://b.org/', join: 'https://b.org/register' }, tok, 'https://a.org'), 'https://b.org/claim#origin=https%3A%2F%2Fa.org&token=' + tok);
assert.equal(joinHref({ join: 'https://b.org/register' }, null, 'https://a.org'), 'https://b.org/register');
// Seules les stations qui savent ramener l'invité à ses photos sont proposées.
import { takesInvites } from '../web/stations.js';
const at = (software, url = 'https://b.org') => takesInvites({ software, url });
assert.deepEqual([at('astroportd/3.14.159265'), at('astroportd/3.14.1592653'), at('astroportd/3.15.0'), at('astroportd/4.0.0')], [true, true, true, true]);
assert.deepEqual([at('astroportd/3.14.15926'), at('astroportd/3.9.999999'), at('Astroport.ONE'), at(undefined), at('astroportd/3.14.159265', 'http://b.org')], [false, false, false, false, false]);
assert.equal(takesInvites({ self: true }), true, 'la station de l’invitation, toujours');
console.log('annuaire : invitation emportée OK');
