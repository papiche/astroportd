'use strict';
// Règles de « Mon Ẑ circule » (m-ventilation.js) et du compte d'hébergement (m-hosting.js) : pures, sans DOM, testées sans
// navigateur (tests/ventilation_rules.mjs). Montants entiers en centimes de Ẑ (100 = 1 Ẑ), parts en points de base
// (10 000 = 100 %) : aucun flottant ne porte de l'argent (docs/design/VENTILATION.md §10).
export const MAX_BPS = 10000;
export const MAX_LEGS = 8;
// 1 Ğ1 = 10 Ẑ : la station verse en centimes de Ğ1, soit 0,10 Ẑ au plus fin.
export const ZEN_PER_G1 = 10;

/** 1050 → « 10,50 » ; 1000 → « 10 ». */
export const fmtZen = c => {
  const n = Math.abs(Math.trunc(c || 0)), e = Math.floor(n / 100), r = n % 100;
  return `${c < 0 ? '-' : ''}${e}${r ? `,${String(r).padStart(2, '0')}` : ''}`;
};

/** 1250 → « 12,5 % » ; 10000 → « 100 % ». */
export const fmtPct = bps => {
  const w = Math.floor((bps || 0) / 100), f = (bps || 0) % 100;
  return `${w}${f ? `,${String(f).padStart(2, '0').replace(/0$/, '')}` : ''} %`;
};

/** Saisie d'un pourcentage (« 10 », « 12,5 », « 10 % ») → points de base ; `null` si illisible ou hors de 0 à 100. */
export const parsePercent = text => {
  const s = String(text ?? '').replace(/[%\s]/g, '').replace(',', '.');
  if (!/^\d+(\.\d{1,2})?$/.test(s)) return null;
  const v = Math.round(parseFloat(s) * 100);
  return v <= MAX_BPS ? v : null;
};

/** Saisie d'un montant en Ẑ (« 5 », « 5,5 », « 5.50 ») → centimes ; vide = 0 ; `null` si illisible. */
export const parseZen = text => {
  const s = String(text ?? '').replace(/\s/g, '').replace(',', '.');
  if (s === '') return 0;
  if (!/^\d+(\.\d{1,2})?$/.test(s)) return null;
  const v = Math.round(parseFloat(s) * 100);
  return Number.isSafeInteger(v) ? v : null;
};

/** Valeur d'un champ de pourcentage : 1250 → « 12,5 » (sans le signe). */
export const pctInput = bps => fmtPct(bps).replace(' %', '');
/** Valeur d'un champ de montant : 1050 → « 10,5 ». */
export const zenInput = c => fmtZen(c).replace(/,(\d)0$/, ',$1');

/** Un destinataire se reconnaît à sa clé (proche) ou à son mot-clé (`station`, `captain`). */
export const legKey = l => l.to_hex || l.to || '';

export const totalBps = legs => legs.reduce((s, l) => s + (Number.isInteger(l.bps) ? l.bps : 0), 0);

/** Message (français, à traduire par l'écran) du premier défaut d'une règle ; `null` si elle est bonne. Vide = pas de règle. */
export function validate(legs) {
  if (legs.length > MAX_LEGS) return 'Huit destinataires au plus.';
  if (legs.some(l => !legKey(l))) return 'Choisissez à qui donner.';
  if (legs.some(l => !(l.bps > 0))) return 'Chaque part doit dépasser 0 %.';
  if (new Set(legs.map(legKey)).size !== legs.length) return 'Une seule part par destinataire.';
  if (totalBps(legs) > MAX_BPS) return 'Le total ne peut pas dépasser 100 %.';
  return null;
}

/**
 * Ce qui partirait d'un virement de `zen` centimes : la station travaille en centimes de Ğ1 (arrondi par le bas), le reste
 * revient à celui qui reçoit. → { shares: [centimes de Ẑ par part], given, kept }.
 */
export function preview(legs, zen) {
  const g1 = Math.floor(Math.max(0, zen) / ZEN_PER_G1);
  const shares = legs.map(l => Math.floor(g1 * (l.bps || 0) / MAX_BPS) * ZEN_PER_G1);
  const given = shares.reduce((a, b) => a + b, 0);
  return { shares, given, kept: Math.max(0, zen) - given };
}

/** Part de `n` dans `total`, en millièmes entiers (largeur d'un segment de la barre) ; 0 si le total est nul. */
export const permille = (n, total) => (total > 0 ? Math.round((1000 * Math.max(0, n)) / total) : 0);

/** Parts éditables d'une règle lue sur la station (`null` : aucune). */
export const fromRule = rule => (rule?.legs || []).map(l => ({
  to_hex: l.to_hex || null, to: l.circle === 'station' ? 'station' : l.to, label: l.label, circle: l.circle, bps: l.bps, min_zen_cents: l.min_zen_cents || 0,
}));

/** Corps de `POST …/ventilation`. */
export const toBody = (legs, manual) => ({
  legs: legs.map(l => ({ ...(l.to_hex ? { to_hex: l.to_hex } : { to: l.to }), bps: l.bps, min_zen_cents: l.min_zen_cents || 0 })),
  manual: !!manual,
});

/** Les deux brouillons disent-ils la même chose ? (le bouton Enregistrer ne s'allume que si quelque chose change). */
export const sameRule = (a, b) => JSON.stringify(toBody(a.legs, a.manual)) === JSON.stringify(toBody(b.legs, b.manual));

// ─── Niveaux ARMATEUR / CAPITAINE (espace Capitaine) ───

/** Charge hebdomadaire totale : l'Armateur plus toutes les jambes du Capitaine. */
export const levelsTotal = lv => (lv.armateur_zen_cents || 0) + (lv.legs || []).reduce((s, l) => s + (l.zen_cents || 0), 0);

/** Défaut des niveaux saisis ; `null` s'ils sont bons. */
export function validateLevels(lv) {
  if (!Number.isSafeInteger(lv.armateur_zen_cents) || lv.armateur_zen_cents < 0) return 'Montant de l\'Armateur illisible.';
  if (lv.legs.length > MAX_LEGS) return 'Huit destinataires au plus.';
  if (lv.legs.some(l => !legKey(l))) return 'Choisissez à qui verser.';
  if (lv.legs.some(l => !(Number.isSafeInteger(l.zen_cents) && l.zen_cents > 0))) return 'Chaque jambe doit verser plus de 0 Ẑ.';
  if (new Set(lv.legs.map(legKey)).size !== lv.legs.length) return 'Une seule jambe par destinataire.';
  return null;
}

/** Corps de `POST /station/hosting/levels` : « moi » = `{ to: 'captain' }`, un proche = `{ to_hex }`. */
export const levelsBody = lv => ({
  armateur_zen_cents: lv.armateur_zen_cents,
  legs: lv.legs.map(l => ({ ...(l.to === 'captain' ? { to: 'captain' } : l.to_hex ? { to_hex: l.to_hex } : { to: l.to }), zen_cents: l.zen_cents })),
});

export const sameLevels = (a, b) => JSON.stringify(levelsBody(a)) === JSON.stringify(levelsBody(b));

/** Copie éditable de niveaux lus sur la station. */
export const editableLevels = lv => ({ armateur_zen_cents: lv.armateur_zen_cents, legs: lv.legs.map(l => ({ ...l })) });

// ─── Prix des loyers d'un plan (carte « Prix des loyers ») : Ẑ ENTIERS par semaine, 0 = gratuit ───

/** Saisie d'un prix en Ẑ entiers (« 3 », « 1 000 », « 0 ») → centimes (multiple de 100) ; `null` si vide, décimale ou illisible. */
export const parseWholeZen = text => {
  const s = String(text ?? '').replace(/\s/g, '');
  if (!/^\d{1,9}$/.test(s)) return null;
  return Number(s) * 100;
};

/** Défaut du prix saisi (message français, à traduire par l'écran) ; `null` s'il est bon. `max` : plafond en centimes. */
export const validatePrice = (cents, max) => {
  if (cents == null) return 'Saisissez un prix en Ẑ entiers (0 pour gratuit).';
  if (cents % 100) return 'Le prix se règle en Ẑ entiers.';
  if (cents > max) return 'Prix trop haut pour une semaine.';
  return null;
};

/** `'up'` si le prix monte (confirmation en deux clics), `'down'` s'il baisse, `'same'` sinon. */
export const priceTrend = (was, now) => (now > was ? 'up' : now < was ? 'down' : 'same');

/** Corps de `POST /station/hosting/price` (`plane` : une autre UPlanet de la station). */
export const priceBody = (cents, plane) => ({ price_zen_cents: cents, ...(plane ? { plane } : {}) });

/** Identifiant d'un geste (un double clic rejoue le même geste, jamais deux paiements). */
export const nonce = () => (globalThis.crypto?.randomUUID ? globalThis.crypto.randomUUID() : `${Date.now().toString(36)}${Math.random().toString(36).slice(2)}`);

/** Nom d'un cercle pour un membre (sans sigle). */
export const CIRCLES = { N1: 'Mes proches', N2: 'Proches de mes proches', station: 'Ma station', captain: 'Capitaine', coop: 'Coopérative' };
