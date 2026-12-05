// Règle des libellés de l'argent (m-fmt.js) : centimes entiers, sigle de SA monnaie, une seule façon de nommer une monnaie.
// `node crates/astro-ui/tests/money_rules.mjs`
import assert from 'node:assert/strict';
import { zen, amount, coin } from '../web/m-fmt.js';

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
console.log('argent : règle des libellés OK');
