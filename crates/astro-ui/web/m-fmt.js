'use strict';
// Libellé de l'argent : UNE règle pour tous les écrans (astroportd/CLAUDE.md, « Libellé des monnaies »).
//  1. Un montant s'écrit « nombre + sigle de SA monnaie » : `12,50 Ẑ`, `5,20 Â`. Jamais le nom seul, jamais un « Ẑ » par défaut
//     pour le compte d'une autre UPlanet.
//  2. Le nombre vient de centimes ENTIERS, sans flottant : `zen(520)` → « 5,20 ». Séparateur de la langue de la page.
//  3. Une monnaie se nomme de la même façon partout : « sigle nom-de-la-monnaie · UPlanet » (`coin`) : « Â Âstro · Monnaie libre »,
//     « Ẑ Ẑen · ORIGIN ». Là où plusieurs monnaies se côtoient, chaque montant dit de laquelle il s'agit.
//  4. Le nom de la monnaie (Ẑen, Âstro) s'emploie dans les phrases (« 7 Ẑen envoyés ») ; le sigle, à côté d'un nombre seul.
//  5. Un solde qu'on ne sait pas lire n'est jamais un tiret muet : l'écran dit pourquoi (« Solde indisponible… »).

/** Langue de la page (« fr », « en »…), ou `fr` hors navigateur (tests). */
const pageLang = () => (typeof document !== 'undefined' && document.documentElement?.lang) || 'fr';

/**
 * Centimes entiers → « 12 », « 5,20 » ou, avec `fixed`, toujours deux décimales (« 12,00 ») : colonnes, récapitulatifs.
 * `group` : espaces entre milliers (grands livres). `lang` : langue du séparateur (défaut : celle de la page).
 */
export function zen(c, fixed = false, { group = false, lang } = {}) {
  if (c == null || !Number.isFinite(Number(c))) return '—';
  const n = Math.trunc(Number(c)), a = Math.abs(n), sep = String(lang || pageLang()).startsWith('fr') ? ',' : '.';
  const whole = group ? Math.trunc(a / 100).toLocaleString(lang || pageLang()) : String(Math.trunc(a / 100));
  const cents = a % 100;
  return `${n < 0 ? '-' : ''}${whole}${fixed || cents ? sep + String(cents).padStart(2, '0') : ''}`;
}

/** Montant avec le sigle de sa monnaie : `amount(520, { symbol: 'Â' })` → « 5,20 Â ». `look` absent : Ẑ. */
export const amount = (c, look, o) => `${zen(c, o?.fixed, o)} ${look?.symbol || 'Ẑ'}`;

/**
 * Libellé d'une monnaie : « sigle nom · UPlanet », sans doublon. `l` : `{ symbol, currency, name, origin }` de l'UPlanet ;
 * `short` : sans le nom de l'UPlanet (« Â Âstro »).
 */
export function coin(l, { short = false } = {}) {
  l = l || {};
  const sym = l.symbol || 'Ẑ', cur = l.currency || 'Ẑen', uplanet = l.origin ? 'ORIGIN' : (l.name || '');
  const head = cur && cur !== sym ? `${sym} ${cur}` : sym;
  return short || !uplanet || uplanet === cur ? head : `${head} · ${uplanet}`;
}

/**
 * Saisie d'un montant en Ẑ (« 0,3 », « 1.25 ») → dixièmes de Ẑ (1 dz = 10 centimes), en entiers : au plus deux décimales, arrondi au
 * dixième le plus proche (demi vers le haut). `NaN` si la saisie est illisible (vide, négative, trois décimales, texte).
 */
export const toDeci = v => {
  const m = /^(\d{1,7})(?:[.,](\d{0,2}))?$/.exec(String(v ?? '').trim());
  return m ? Math.floor((Number(m[1]) * 100 + Number((m[2] || '').padEnd(2, '0')) + 5) / 10) : NaN;
};

/** Dixièmes de Ẑ → texte de saisie avec point décimal (« 1.5 »), pour la valeur par défaut d'un champ. */
export const deciText = dz => `${Math.trunc(dz / 10)}.${Math.abs(dz) % 10}`;
