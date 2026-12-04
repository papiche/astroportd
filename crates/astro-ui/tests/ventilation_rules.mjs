// Règles de « Mon Ẑ circule » et des niveaux du compte d'hébergement (m-ventilation-rules.js) :
// parts, total jusqu'à 100 %, formats de Ẑ, aperçu, corps des demandes. `node crates/astro-ui/tests/ventilation_rules.mjs`
import assert from 'node:assert/strict';
import { MAX_BPS, MAX_LEGS, fmtZen, fmtPct, parsePercent, parseZen, pctInput, zenInput, legKey, totalBps, validate, preview, fromRule, toBody, sameRule, levelsTotal, validateLevels, levelsBody, sameLevels, editableLevels, nonce, parseWholeZen, validatePrice, priceTrend, priceBody } from '../web/m-ventilation-rules.js';

// Formats : jamais de flottant sur l'écran, des centimes entiers.
assert.deepEqual([fmtZen(1000), fmtZen(1050), fmtZen(5), fmtZen(0), fmtZen(-250)], ['10', '10,50', '0,05', '0', '-2,50']);
assert.deepEqual([fmtPct(1000), fmtPct(1250), fmtPct(1205), fmtPct(10000), fmtPct(0)], ['10 %', '12,5 %', '12,05 %', '100 %', '0 %']);
assert.deepEqual([pctInput(1250), pctInput(1000), zenInput(1050), zenInput(1000), zenInput(1005)], ['12,5', '10', '10,5', '10', '10,05']);

// Saisies : virgule ou point, signe %, espaces ; hors de 0 à 100 ou illisible = null.
assert.deepEqual(['10', '10 %', ' 12,5 ', '12.25', '100', '0'].map(parsePercent), [1000, 1000, 1250, 1225, 10000, 0]);
assert.deepEqual(['101', '100,01', '-5', 'abc', '1,234', ''].map(parsePercent), [null, null, null, null, null, null]);
assert.deepEqual(['5', '5,5', '5.50', '', ' 1 000 ', '0,05'].map(parseZen), [500, 550, 550, 0, 100000, 5]);
assert.deepEqual(['abc', '-1', '1,234', '1e3'].map(parseZen), [null, null, null, null]);
for (const b of [0, 1, 999, 1000, 1250, 3333, 10000]) assert.equal(parsePercent(pctInput(b)), b, `aller-retour du pourcentage ${b}`);
for (const c of [0, 5, 100, 1050, 123456]) assert.equal(parseZen(zenInput(c)), c, `aller-retour du montant ${c}`);

// On peut pousser la ventilation à 100 % ; au-delà, non. Une règle vide est valable (elle supprime la règle).
const lea = { to_hex: 'aa'.repeat(32), label: 'Léa', circle: 'N1', bps: 6000, min_zen_cents: 500 };
const paul = { to_hex: 'bb'.repeat(32), label: 'Paul', circle: 'N2', bps: 4000, min_zen_cents: 0 };
assert.equal(validate([]), null, 'sans part : pas de règle');
assert.equal(validate([lea, paul]), null, '60 % + 40 % = 100 % : permis');
assert.equal(totalBps([lea, paul]), MAX_BPS);
assert.match(validate([lea, { ...paul, bps: 4001 }]), /100 %/, 'plus de 100 % : refusé');
assert.match(validate([{ ...lea, bps: 0 }]), /0 %/, 'une part nulle');
assert.match(validate([lea, { ...lea }]), /Une seule part/, 'même destinataire deux fois');
assert.match(validate([{ ...lea, to_hex: null, to: '' }]), /Choisissez/, 'sans destinataire');
assert.equal(validate([{ to_hex: null, to: 'station', bps: 10000 }]), null, 'Ma station à 100 %');
assert.equal(validate(Array.from({ length: MAX_LEGS }, (_, i) => ({ to_hex: String(i).repeat(64), bps: 1000 }))), null, 'huit parts');
assert.match(validate(Array.from({ length: MAX_LEGS + 1 }, (_, i) => ({ to_hex: String(i).repeat(64), bps: 100 }))), /Huit/, 'neuf parts');
assert.equal(legKey({ to: 'station' }), 'station');

// Aperçu : la station travaille en centimes de Ğ1 (0,10 Ẑ), arrondi par le bas ; le reste reste chez soi.
let p = preview([lea, paul], 1000); // 10 Ẑ
assert.deepEqual(p, { shares: [600, 400], given: 1000, kept: 0 }, '100 % partent, rien ne reste');
p = preview([{ bps: 1000 }], 5000); // 10 % de 50 Ẑ
assert.deepEqual(p, { shares: [500], given: 500, kept: 4500 });
p = preview([{ bps: 3333 }, { bps: 3333 }], 1000);
assert.equal(p.given + p.kept, 1000, 'rien ne se perd : le reste revient à celui qui reçoit');
assert.ok(p.shares.every(s => s % 10 === 0), 'jamais plus fin que 0,10 Ẑ');
assert.deepEqual(preview([{ bps: 1000 }], 5), { shares: [0], given: 0, kept: 5 }, 'un virement sous 0,10 Ẑ ne part pas');
assert.deepEqual(preview([], 700), { shares: [], given: 0, kept: 700 });

// Lecture d'une règle de la station et corps de la demande : un proche par sa clé, la station par son mot-clé.
const rule = { legs: [{ to_hex: lea.to_hex, to: 'g1xxxx', label: 'Léa', circle: 'N1', bps: 6000, min_zen_cents: 500 }, { to_hex: null, to: 'g1hosting', label: 'Ma station', circle: 'station', bps: 1000 }], manual: false, from_at: 1, in_force: true };
const legs = fromRule(rule);
assert.deepEqual(legs.map(legKey), [lea.to_hex, 'station']);
assert.deepEqual(toBody(legs, false), { legs: [{ to_hex: lea.to_hex, bps: 6000, min_zen_cents: 500 }, { to: 'station', bps: 1000, min_zen_cents: 0 }], manual: false });
assert.deepEqual(fromRule(null), []);
assert.ok(sameRule({ legs, manual: false }, { legs: fromRule(rule), manual: false }), 'rien n\'a changé');
assert.ok(!sameRule({ legs, manual: false }, { legs, manual: true }), 'Automatique → Manuel est un changement');
assert.ok(!sameRule({ legs, manual: false }, { legs: legs.map(l => ({ ...l, bps: l.bps + 1 })), manual: false }));

// Niveaux : montants fixes en Ẑ, « moi » ou un proche.
const lv = { armateur_zen_cents: 300, legs: [{ to: 'captain', label: 'Moi', zen_cents: 600 }, { to: 'g1x', to_hex: lea.to_hex, label: 'Léa', zen_cents: 150 }] };
assert.equal(levelsTotal(lv), 1050);
assert.equal(validateLevels(lv), null);
assert.equal(validateLevels({ armateur_zen_cents: 0, legs: [] }), null, 'des niveaux à zéro sont permis (économie coupée)');
assert.match(validateLevels({ ...lv, armateur_zen_cents: -1 }), /Armateur/);
assert.match(validateLevels({ ...lv, armateur_zen_cents: 1.5 }), /Armateur/);
assert.match(validateLevels({ ...lv, legs: [{ to: 'captain', zen_cents: 0 }] }), /0 Ẑ/);
assert.match(validateLevels({ ...lv, legs: [{ to: 'captain', zen_cents: 5 }, { to: 'captain', zen_cents: 5 }] }), /Une seule jambe/);
assert.match(validateLevels({ ...lv, legs: [{ to: '', zen_cents: 5 }] }), /Choisissez/);
assert.deepEqual(levelsBody(lv), { armateur_zen_cents: 300, legs: [{ to: 'captain', zen_cents: 600 }, { to_hex: lea.to_hex, zen_cents: 150 }] });
const copy = editableLevels(lv);
copy.legs[0].zen_cents = 700;
assert.equal(lv.legs[0].zen_cents, 600, 'la copie éditable ne touche pas l\'original');
assert.ok(sameLevels(lv, editableLevels(lv)) && !sameLevels(lv, copy));

// Un geste = un identifiant, deux gestes = deux identifiants.
assert.ok(typeof nonce() === 'string' && nonce().length >= 8 && nonce() !== nonce());
console.log('ventilation : formats, saisies, total jusqu\'à 100 %, aperçu, niveaux : ok');

// Largeur d'un segment de la barre de répartition : des millièmes entiers, 0 si le total est nul.
import { permille } from '../web/m-ventilation-rules.js';
assert.deepEqual([permille(1, 4), permille(300, 900), permille(0, 10), permille(5, 0), permille(-3, 10)], [250, 333, 0, 0, 0]);
assert.equal(permille(6000, 10000) + permille(4000, 10000), 1000, 'les parts d\'une règle à 100 % remplissent la barre');
console.log('ventilation_rules : ok');

// Prix des loyers : Ẑ ENTIERS (jamais de centimes), 0 = gratuit, plafond lu sur la station.
assert.deepEqual(['3', '0', ' 1 000 ', '10000'].map(parseWholeZen), [300, 0, 100000, 1000000]);
assert.deepEqual(['', ' ', '3,5', '3.5', '-1', 'abc', '1e3', '1234567890'].map(parseWholeZen), [null, null, null, null, null, null, null, null], 'ni décimale, ni vide, ni négatif');
assert.equal(validatePrice(300, 1000000), null);
assert.equal(validatePrice(0, 1000000), null, '0 = gratuit est un prix');
assert.match(validatePrice(null, 1000000), /entiers/);
assert.match(validatePrice(350, 1000000), /entiers/, 'un centime ne passe pas, même venu d\'ailleurs');
assert.match(validatePrice(1000100, 1000000), /trop haut/);
assert.deepEqual([priceTrend(300, 500), priceTrend(500, 300), priceTrend(300, 300), priceTrend(0, 100)], ['up', 'down', 'same', 'up'], 'de gratuit à payant, le prix monte');
assert.deepEqual(priceBody(300, ''), { price_zen_cents: 300 });
assert.deepEqual(priceBody(0, 'zen1'), { price_zen_cents: 0, plane: 'zen1' });
console.log('ventilation_rules : prix des loyers : ok');
