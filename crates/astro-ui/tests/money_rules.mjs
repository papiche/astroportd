// Règle des libellés de l'argent (m-fmt.js) : centimes entiers, sigle de SA monnaie, une seule façon de nommer une monnaie.
// `node crates/astro-ui/tests/money_rules.mjs`
import assert from 'node:assert/strict';
import { zen, amount, coin, toDeci, deciText } from '../web/m-fmt.js';

const sp = s => s.replace(/\s/g, ' '); // les espaces de milliers varient selon la langue (insécables)

// Centimes entiers, séparateur de la langue, zéros inutiles retirés sauf avec `fixed`.
assert.equal(zen(520), '5,20');
assert.equal(zen(1200), '12');
assert.equal(zen(1200, true), '12,00');
assert.equal(zen(5, true), '0,05');
assert.equal(zen(0), '0');
assert.equal(zen(-520), '-5,20');
assert.equal(zen(-5), '-0,05', 'le signe survit quand la partie entière est nulle');
assert.equal(zen(520, false, { lang: 'en' }), '5.20');
assert.equal(zen(520, true, { lang: 'fr-FR' }), '5,20');
assert.equal(sp(zen(1234567, true, { group: true, lang: 'fr' })), '12 345,67');
// Jamais de flottant : une fraction de centime est tronquée, jamais arrondie ni écrite.
assert.equal(zen(520.9), '5,20');
assert.equal(zen(19.99, true), '0,19');
// Un solde qu'on ne sait pas lire n'est pas un zéro : un tiret, que l'écran explique.
for (const bad of [null, undefined, NaN, 'abc', Infinity]) assert.equal(zen(bad), '—', String(bad));
assert.equal(zen('520'), '5,20', 'un nombre reçu en texte');

// « nombre + sigle de SA monnaie » ; sans monnaie connue : Ẑ.
assert.equal(amount(520, { symbol: 'Â' }), '5,20 Â');
assert.equal(amount(520, { symbol: '☉', currency: 'Sol' }, { fixed: true }), '5,20 ☉');
assert.equal(amount(1200), '12 Ẑ');
assert.equal(amount(1200, null, { fixed: true }), '12,00 Ẑ');
assert.equal(amount(null, { symbol: 'Â' }), '— Â');

// Une monnaie se nomme toujours « sigle nom · UPlanet », sans doublon.
assert.equal(coin({ symbol: 'Â', currency: 'Âstro', name: 'Monnaie libre' }), 'Â Âstro · Monnaie libre');
assert.equal(coin({ symbol: 'Ẑ', currency: 'Ẑen', origin: true }), 'Ẑ Ẑen · ORIGIN');
assert.equal(coin({ symbol: 'Â', currency: 'Âstro', name: 'Monnaie libre' }, { short: true }), 'Â Âstro');
assert.equal(coin({ symbol: 'Â', currency: 'Âstro', name: 'Âstro' }), 'Â Âstro', 'nom d’UPlanet identique à celui de la monnaie : une seule fois');
assert.equal(coin({ symbol: 'Ẑ', currency: 'Ẑ', name: 'Marché' }), 'Ẑ · Marché', 'sigle = nom de monnaie : une seule fois');
assert.equal(coin(), 'Ẑ Ẑen');
assert.equal(coin({}), 'Ẑ Ẑen');
assert.equal(coin({ symbol: '☉', currency: 'Sol', name: 'Pays Basque' }), '☉ Sol · Pays Basque');

// Saisie d'un montant en Ẑ → dixièmes (1 dz = 10 centimes), sans flottant ; illisible : NaN, jamais « gratuit ».
assert.equal(toDeci('0,3'), 3);
assert.equal(toDeci('0.3'), 3);
assert.equal(toDeci('10'), 100);
assert.equal(toDeci(' 2 '), 20);
assert.equal(toDeci('1.25'), 13, 'arrondi au dixième le plus proche, demi vers le haut');
assert.equal(toDeci('0.35'), 4);
assert.equal(toDeci('0.34'), 3);
assert.equal(toDeci('0.1'), 1);
assert.equal(toDeci('0.29'), 3, '0,29 ne dérive pas comme 0.29 * 10 en flottant');
assert.equal(toDeci('1.15'), 12, '1,15 × 10 vaut 11,499… en flottant : ici 12');
for (const bad of ['', '  ', 'abc', '-1', '1.234', '1e3', '1,2,3', null, undefined, '12345678']) assert.ok(Number.isNaN(toDeci(bad)), String(bad));
assert.equal(deciText(15), '1.5');
assert.equal(deciText(3), '0.3');
assert.equal(deciText(100), '10.0');
// Un dixième de Ẑ s'écrit avec le formateur commun : 1 dz = 10 centimes.
assert.equal(amount(3 * 10, null, { fixed: true }), '0,30 Ẑ');
console.log('argent : règle des libellés OK');
