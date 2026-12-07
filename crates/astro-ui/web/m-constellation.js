'use strict';
// « Ma UPlanet » : le nom et la charte, les portefeuilles de la coopérative avec leurs soldes, et l'économie rejouée en carte animée.
// Visible de tous les membres ; seul le Capitaine modifie le nom et la charte (écran Configuration coopérative) et règle
// la PAF de sa machine (dans la Régie 3×1/3).
// **Le même écran pour toutes les UPlanet de la station** (Économie › Caisse, `?plane=<plan>` choisie au-dessus des sous-onglets) :
// une UPlanet voisine dont le Capitaine tient la barre a la même carte, la même vigilance, les mêmes portefeuilles (rendus par son
// guichet), plus ce qui lui est propre (ses comptes, son salon, l'offre de portefeuille, ses liens de contribution) ; la PAF, la
// Régie et les dons OpenCollective d'ORIGIN restent ceux de la machine.
import { flow, short } from '/ui/m-flow.js';

const KIND = { wallet: 'portefeuille', master: 'maître', billets: 'billets', members: 'membres', outside: 'extérieur', intrus: 'intrusion' };
const PRIMAL = { verified: 'reçue du Ğ1 maître ✓', foreign: '✗ venue d\'ailleurs', done: 'envoyée, vérification en cours', unknown: 'envoi interrompu : voir les alertes', pending: 'en attente', master: 'maître', machine: 'identité de la machine · ne reçoit pas de Ẑen' };
import { zen as fmtZen } from './m-fmt.js';
// Centimes entiers, deux décimales, espaces entre milliers : le même formateur que le reste (m-fmt.js), jamais de flottant.
const g1 = c => (c == null ? '—' : fmtZen(c, true, { group: true, lang: 'fr' }));

// Texte de la charte : titres `#`, **gras**, liens `[texte](adresse)` réduits à leur texte ; jamais d'HTML.
export function charterNodes(text, h) {
  return text.split(/\n{2,}/).map(par => {
    const clean = par.replace(/\[([^\]]+)\]\([^)]*\)/g, '$1').trim();
    if (clean.startsWith('# ')) return h('h3', {}, clean.slice(2));
    return h('p', {}, ...clean.split(/(\*\*[^*]+\*\*)/).filter(Boolean).map(x => x.startsWith('**') ? h('strong', {}, x.slice(2, -2)) : x));
  });
}

// Un SVG de QR rendu par la station, inséré sans `innerHTML` (CSP) : on le relit comme un document XML.
function svg(text, cls) {
  if (!text) return document.createTextNode('');
  const doc = new DOMParser().parseFromString(text, 'image/svg+xml'), n = document.importNode(doc.documentElement, true);
  n.setAttribute('class', cls); n.removeAttribute('width'); n.removeAttribute('height');
  return n;
}

// Montant saisi en Ẑ (« 12 », « 12,5 », « 12.50 ») → centimes entiers, sans passer par un flottant ; NaN si illisible.
export const toCents = s => { const m = /^\s*(\d{1,9})(?:[.,](\d{0,2}))?\s*$/.exec(s || ''); return m ? Number(m[1]) * 100 + Number((m[2] || '').padEnd(2, '0')) : NaN; };
const zc = c => `${Math.trunc(c / 100)}.${String(Math.abs(c % 100)).padStart(2, '0')}`;
// Liens de contribution OpenCollective d'une UPlanet voisine, dans l'ordre où on les propose.
const GIVE = [['member', 'Adhérer (membre résident)'], ['cloud', 'Cloud'], ['satellite', 'Satellite'], ['constellation', 'Constellation (GPU)'], ['collective', 'Page du collectif']];

// Ce qui est propre à une UPlanet voisine (`r` : `/api/v1/station/uplanet/<plan>`) : ses comptes, son salon, ses billets, son bilan.
function tillCards(K, r, name) {
  const { h, t } = K, l = r.look || {}, sym = l.symbol || 'Ẑ', money = c => (c == null ? '—' : `${g1(c)} ${sym}`), enc = encodeURIComponent(name);
  const card = (title, ...kids) => h('section', { class: 'card' }, h('h2', {}, title), ...kids);
  const accounts = r.accounts || [], known = accounts.filter(a => a.zen_cents != null), total = known.reduce((n, a) => n + a.zen_cents, 0);
  const e = r.economy || {};
  const bilan = e.kind === 'split' ? h('ul', { class: 'up-shares' }, e.shares.map(x => h('li', {}, h('strong', {}, t(x.name)), ` ${money(x.cents)} · ${x.pct} %`)))
    : e.kind === 'drawdown' ? h('p', {}, t('Semaine en prélèvement sur la trésorerie : il manquait {0}.', money(e.gap_cents)))
    : e.kind === 'volunteer' ? h('p', {}, t('Semaine bénévole : le Capitaine a couvert {0}.', money(e.gap_cents)))
    : h('p', { class: 'muted' }, t('Pas encore de clôture hebdomadaire : la première a lieu à 20h12.'));
  const oc = r.contribute || {}, give = GIVE.filter(([k]) => oc[k]?.startsWith?.('https://'));
  return [
    h('section', { class: 'card up-head' }, l.logo?.startsWith?.('data:image/') ? h('img', { src: l.logo, alt: '', width: 48, height: 48 }) : null,
      h('div', {}, h('p', {}, h('strong', {}, `${sym} ${l.currency || ''}`), ' · ', t('Une monnaie : elle tient les comptes de ses membres ; les fichiers restent sur ORIGIN.')),
        h('p', { class: 'muted' }, t('Vous en tenez la barre ({0}).', r.captain || '—'), l.site?.startsWith?.('https://') ? [' · ', h('a', { href: l.site, rel: 'noopener' }, t('Site'))] : null))),
    h('div', { class: 'grid' },
      card(t('Comptes'), h('p', { class: 'big' }, String(accounts.length), h('small', { class: 'muted' }, ' ' + t('compte(s)'))),
        h('p', { class: 'muted' }, t('Total lu sur la chaîne : {0}', money(total)), known.length < accounts.length ? ` (${t('{0} solde(s) pas encore lu(s)', accounts.length - known.length)})` : '')),
      card(t('Bilan de la semaine'), bilan, e.love?.total_cents ? h('p', { class: 'muted' }, t('Dons de temps et de matériel : {0}', money(e.love.total_cents))) : null),
      card(t('Ğ1Billets'), r.billets ? h('p', {}, h('a', { class: 'ck-btn', href: '#/billets?plane=' + enc }, t('Mes Ğ1Billets en {0}', l.currency || sym))) : h('p', { class: 'muted' }, t('Les Ğ1Billets ne sont pas actifs sur cette UPlanet.'))),
      // Le salon de l'UPlanet : tous ceux qui y ont un portefeuille, d'ici ou d'un autre Astroport.
      card(t('Salon'), h('p', {}, t('Une conversation pour tous ceux qui ont un portefeuille dans cette UPlanet, d’ici ou d’un autre Astroport. Chacun peut ne plus lire certaines personnes.')),
        h('p', {}, h('a', { class: 'ck-btn', href: '#/salon?plane=' + enc }, '🏛 ', t('Ouvrir le salon')))),
      card(t('Ouvrir un compte'), h('p', {}, t('On ne s’inscrit pas sur cette UPlanet : offrez un portefeuille à un membre, ou confiez-lui la facture de son hébergement.')),
        h('p', {}, h('a', { class: 'ck-btn', href: '#/members?offer=' + enc }, t('Offrir un portefeuille à un ami')))),
      card(t('Alimenter les portefeuilles'), give.length
        ? [h('p', {}, t('Un don au collectif OpenCollective de cette UPlanet devient des {0} sur le compte de la même adresse e-mail.', sym)),
          h('p', { class: 'up-give' }, give.map(([k, label]) => h('a', { class: 'ck-btn', href: oc[k], rel: 'noopener', target: '_blank' }, t(label))))]
        : h('p', { class: 'muted' }, t('Pas de collectif OpenCollective publié : la coopérative le renseigne dans sa configuration (OCSLUG, adresses de contribution).')),
        !r.oc_ready && r.configurable ? h('p', {}, h('a', { class: 'ck-btn', href: '#/coop?plane=' + enc }, t('Brancher OpenCollective'))) : null)),
    h('section', { class: 'card wide' }, h('h2', {}, t('Les comptes')),
      accounts.length ? K.table(t('Comptes de cette UPlanet'), [t('Compte'), t('Solde'), t('Hébergement')], accounts.map(a => [
        [a.email || a.hex.slice(0, 12), a.captain ? h('small', { class: 'muted' }, ' ⚓ ' + t('Capitaine')) : null],
        money(a.zen_cents),
        a.pays_hosting ? t('paie un hébergement d’ORIGIN') : '—',
      ])) : h('p', { class: 'muted' }, t('Aucun compte pour l’instant.'))),
  ];
}

// PAF de cette machine (Capitaine) : 1×PAF reste au compte d'hébergement (Armateur), 2×PAF à son MULTIPASS, estimée d'après ce que la machine apporte.
function pafBlock(K, p, reload) {
  const { h, t } = K, z = c => g1(c) + ' Ẑ', sg = p.suggestion;
  const inp = h('input', { id: 'cs-paf', type: 'text', inputMode: 'decimal', autocomplete: 'off', size: 8, value: zc(p.paf_cents ?? sg.paf_cents), 'aria-describedby': 'cs-paf-h' });
  const save = async cents => { try { await K.api('/api/v1/station/paf', { method: 'POST', body: { paf_cents: cents } }); K.toast(t('PAF enregistrée : elle sera réglée dès le redémarrage de la station.')); reload(); } catch (e) { K.toast(e.message); } };
  return h('details', { class: 'cs-paf', open: p.paf_cents == null }, h('summary', {}, h('strong', {}, '💶 ', t('PAF de cette machine')), ' · ',
    p.paf_cents != null ? t('{0} par semaine', z(p.paf_cents)) + ' · ' + t('Armateur {0} · Capitaine {1}', z(p.paf_cents), z(2 * p.paf_cents)) : t('Non fixée : la station ne règle aucune charge hebdomadaire.')),
    p.pending_restart ? h('p', { class: 'muted' }, '⏳ ', t('Enregistrée, pas encore réglée : redémarrez la station.')) : null,
    p.source === 'flag' ? h('p', { class: 'muted' }, t('La commande de lancement impose --weekly-costs : elle l\'emporte sur cette valeur.')) : null,
    h('p', { class: 'muted', id: 'cs-paf-h' }, t('Estimation : {0} d\'énergie ({1} W {2} × {3} Ẑ/kWh) + {4} de capacité (Power-Score {5}) = {6}, par paliers de {7}.', z(sg.energy_cents), sg.watts, sg.watts_source === 'measured' ? t('mesurés') : t('supposés'), g1(sg.kwh_price_cents), z(sg.capacity_cents), sg.power_score, z(sg.paf_cents), z(p.step_cents))),
    sg.coverage_pct != null ? h('p', { class: sg.bingo_cents ? '' : 'muted' }, '☀️ ', t('Le solaire couvre {0} % de la consommation du mois : effort d\'autosuffisance {1}.', sg.coverage_pct, z(sg.solar_cents)), sg.bingo_cents ? [' ', h('strong', {}, t('🎯 Bingo résilience : la production dépasse la consommation, {0} de plus.', z(sg.bingo_cents)))] : null) : null,
    p.coop_default_cents != null ? h('p', { class: 'muted' }, t('Valeur par défaut de la coopérative : {0}.', z(p.coop_default_cents))) : null,
    h('form', { class: 'row', onsubmit: ev => { ev.preventDefault(); const c = toCents(inp.value); if (!Number.isInteger(c) || c > p.max_cents) return K.toast(t('Montant invalide')); save(c); } },
      h('label', { for: 'cs-paf' }, t('PAF (Ẑ par semaine)')), ' ', inp, ' ', h('button', { type: 'submit', class: 'ck-btn' }, t('Enregistrer')), ' ',
      h('button', { type: 'button', class: 'ck-btn', onclick: () => { inp.value = zc(sg.paf_cents); } }, t('Reprendre l\'estimation'))));
}

export default async function constellation(box, K, q) {
  const { h, t } = K;
  // Économie › Caisse d'une autre UPlanet de la station (choisie au-dessus des sous-onglets) : le même écran, par son guichet.
  const plane = q?.get('plane') || q?.get('p') || '', enc = encodeURIComponent(plane), qs = plane ? '?plane=' + enc : '';
  box.replaceChildren(h('h2', {}, t('Ma UPlanet')), h('p', { class: 'muted' }, t('Chargement…')));
  const link = h('link', { rel: 'stylesheet', href: '/ui/m-flow.css' }); document.head.append(link); K.cleanup(() => link.remove());
  let ov, led, till = null;
  try {
    [ov, led, till] = await Promise.all([K.api('/api/v1/constellation' + qs), K.api('/api/v1/constellation/ledger' + qs).catch(() => null), plane ? K.api('/api/v1/station/uplanet/' + enc) : null]);
  } catch (e) {
    box.replaceChildren(h('h2', {}, t('Ma UPlanet')), h('p', { class: 'err', role: 'alert' }, t(e.message)), ...(plane ? [h('p', {}, h('a', { href: '#/planes' }, t('Voir les UPlanet de la station')))] : []));
    return;
  }
  const me = await K.api('/api/v1/me').catch(() => ({})), c = ov.charter || {}, hist = ov.history || {};
  const ex = await K.api('/api/v1/expenses' + qs).catch(() => null);
  const total = ov.wallets.reduce((n, w) => n + (w.zen_cents || 0), 0);

  // Santé de la coopérative : les quatre portefeuilles que la clôture hebdomadaire alimente, en tête et en grand ; les autres restent dans le tableau.
  const byName = new Map(ov.wallets.map(w => [w.name, w]));
  const HEALTH = [['TREASURY', 'Trésorerie', 'Le fonctionnement courant'], ['RND', 'Recherche et développement', 'Les projets et les nouveautés'], ['ASSETS', 'Actifs durables', 'Machines et biens durables'], ['IMPOT', 'Provision d\'impôt', 'Mise de côté pour l\'impôt sur les sociétés']].filter(([n]) => byName.has(n));
  const tile = ([n, label, hint]) => { const w = byName.get(n), known = w.zen_cents != null; return h('div', { class: 'cs-tile', title: w.address }, h('span', { class: 'muted' }, t(label)), h('b', {}, known ? g1(w.zen_cents) + ' Ẑ' : '—'), h('small', { class: 'muted' }, !known ? t('Solde indisponible pour l’instant : le réseau est lent.') : ex?.pending?.[n] ? t('{0} dépense(s) à approuver', ex.pending[n]) : t(hint))); };
  const rest = HEALTH.length ? ov.wallets.filter(w => !HEALTH.some(([n]) => n === w.name)) : ov.wallets;
  const rows = rest.map(w => h('tr', { class: w.name === 'INTRUSION' && w.g1_cents > 0 ? 'cs-bad' : '' }, h('td', {}, h('strong', {}, w.name)), h('td', { class: 'muted', title: w.address }, `${w.address.slice(0, 6)}…${w.address.slice(-4)}`),
    h('td', { class: 'n' }, g1(w.g1_cents)), h('td', { class: 'n' }, g1(w.zen_cents)), h('td', { class: w.primal === 'verified' ? 'ok' : w.primal === 'foreign' || w.primal === 'unknown' ? 'down' : '' }, t(PRIMAL[w.primal] || w.primal))));
  // Dépenses (brûler des Ẑen) : journal public, demande de tout membre, vote des Capitaines. Rien ne part sans pièce publique ni quorum.
  const ST = { pending: ['⏳', 'En attente'], approved: ['✅', 'Approuvée'], rejected: ['⛔', 'Refusée'], paid: ['🔥', 'Payée'] };
  const vote = (id, approve) => async () => { try { await K.api(`/api/v1/expenses/${id}/vote${qs}`, { method: 'POST', body: { approve } }); constellation(box, K, q); } catch (e) { K.toast(e.message); } };
  const fx = { w: h('select', { 'aria-label': t('Portefeuille') }, HEALTH.map(([n, l]) => h('option', { value: n }, t(l)))), a: h('input', { inputMode: 'decimal', size: 8, 'aria-label': t('Montant (Ẑ)') }), m: h('input', { maxLength: 300, 'aria-label': t('Pourquoi cette dépense ?') }), l: h('input', { type: 'url', placeholder: 'https://…', 'aria-label': t('Lien vers la facture ou le ticket de caisse') }) };
  const ask = ev => { ev.preventDefault(); const cents = toCents(fx.a.value); if (!Number.isInteger(cents) || cents % 10) return K.toast(t('Montant invalide')); K.api('/api/v1/expenses' + qs, { method: 'POST', body: { wallet: fx.w.value, zen_cents: cents, motive: fx.m.value, link: fx.l.value } }).then(() => { K.toast(t('Demande publiée : les Capitaines vont la lire.'), 1); constellation(box, K, q); }, e => K.toast(e.message)); };
  const spend = ex && HEALTH.length ? h('details', { class: 'cs-spend' }, h('summary', {}, h('strong', {}, t('Dépenses de la coopérative')), ' · ', Object.values(ex.pending).reduce((n, v) => n + v, 0) ? t('{0} à approuver', Object.values(ex.pending).reduce((n, v) => n + v, 0)) : t('rien en attente')),
    h('p', { class: 'muted' }, t('Payer avec l\'argent commun renvoie les Ẑen à la coopérative. Chaque dépense a une pièce lue des seuls Capitaines et leur accord : trois au moins, la majorité au-delà.')),
    ex.missing_captains ? h('p', { class: 'degraded', role: 'status' }, ex.captains ? t('Cette UPlanet n\'a que {0} Capitaine(s) : une approbation suffit. Il en manque {1} pour la règle complète (trois approbations au moins).', ex.captains, ex.missing_captains) : t('Aucun Capitaine connu : personne ne peut approuver une dépense.')) : null,
    ex.i_am_captain ? h('details', { class: 'cs-how' }, h('summary', {}, t('Comment voter ? (Capitaines)')), h('ol', {}, [
      t('Lisez la demande et sa pièce (le lien « pièce »), puis Approuvez ou Refusez. Une voix par Capitaine ; vous pouvez changer d\'avis : votre dernier vote compte.'),
      t('Avec {0} Capitaine(s), une demande est approuvée à {1} approbation(s) ({2} pour la vôtre) ; elle est refusée quand les refus rendent ce nombre impossible.', ex.captains, ex.quorum, ex.quorum_own),
      t('Moins de trois Capitaines : une approbation suffit, même pour sa propre demande. Dès trois : la majorité, trois au moins, et l\'auteur ne vote pas la sienne.'),
      t('Si l\'auteur modifie sa demande, tous les votes sont à refaire.'),
      t('Une fois approuvée, la station de tour renvoie les Ẑen à la coopérative (lundi, mardi ou mercredi) et publie la preuve. Rien n\'est brûlé avant.')].map(x => h('li', {}, x)))) : null,
    ex.expenses.length ? h('ul', { class: 'cs-exp' }, ex.expenses.slice(0, 20).map(e => h('li', {}, `${ST[e.status][0]} `, h('strong', {}, `${g1(e.zen_cents)} Ẑ`), ` · ${t((HEALTH.find(x => x[0] === e.wallet) || [])[1] || e.wallet)} — ${e.motive} · `, h('em', {}, t(ST[e.status][1])), e.status === 'paid' ? null : ' · ' + t('{0} approbation(s) sur {1}', e.approvals.length, e.quorum), ' · ', e.link ? h('a', { href: e.link, rel: 'noopener', target: '_blank' }, t('pièce')) : t('pièce réservée aux Capitaines'),
      ex.i_am_captain && e.status === 'pending' ? [' ', h('button', { type: 'button', class: 'ck-btn', onclick: vote(e.id, true) }, t('Approuver')), ' ', h('button', { type: 'button', class: 'ghost', onclick: vote(e.id, false) }, t('Refuser'))] : null))) : h('p', { class: 'muted' }, t('Aucune dépense pour l\'instant.')),
    h('form', { class: 'row', onsubmit: ask }, h('p', {}, h('strong', {}, t('Demander une dépense'))), fx.w, ' ', fx.a, ' Ẑ ', fx.m, ' ', fx.l, ' ', h('button', { type: 'submit', class: 'ck-btn' }, t('Publier la demande'))),
    h('p', { class: 'muted' }, t('La demande (montant et justification) est publique ; la pièce n\'est lue que par les Capitaines.'))) : null;
  const wallets = h('section', { class: 'card wide' }, h('h2', {}, t('Portefeuilles de la coopérative')),
    h('p', { class: 'muted' }, t('Visibles par tous les membres : l\'argent commun n\'a rien de caché. Soldes lus sur la chaîne Ğ1.')),
    ov.chain ? null : h('p', { class: 'degraded', role: 'status' }, t('Cette station n\'est pas reliée à la chaîne Ğ1 : les soldes ne sont pas disponibles.')),
    HEALTH.length ? [h('h3', {}, t('Santé de la coopérative')), h('p', { class: 'muted' }, t('Alimentés chaque semaine par la clôture 3×1/3.')), h('div', { class: 'cs-health', role: 'group', 'aria-label': t('Santé de la coopérative') }, HEALTH.map(tile)), spend, h('h3', {}, t('Autres portefeuilles'))] : null,
    h('div', { class: 'tw' }, h('table', { class: 'cs-wallets' }, h('thead', {}, h('tr', {}, h('th', {}, t('Portefeuille')), h('th', {}, t('Adresse')), h('th', { class: 'n' }, 'Ğ1'), h('th', { class: 'n' }, 'Ẑen'), h('th', {}, t('Transaction primale')))), h('tbody', {}, rows))),
    h('p', {}, h('strong', {}, t('Total : {0} Ẑen', g1(total)))));

  // Alimenter la coopérative (Capitaine) : n'importe quel portefeuille Ğ1 (Cesium, Gecko…) peut verser sur le Ğ1 maître.
  const dp = ov.deposit, qr = svg(dp?.qr, 'cs-qr');
  const deposit = dp ? h('section', { class: 'card wide cs-dep' }, h('h2', {}, t('Alimenter la coopérative')),
    h('p', { class: 'muted' }, t('Depuis n\'importe quel portefeuille Ğ1 (Cesium, Gecko…), virez des Ğ1 sur l\'adresse du Ğ1 maître : il finance les Ẑen et sa première transaction marque tous les portefeuilles de l\'UPlanet.')),
    h('div', { class: 'cs-dep-row' }, qr, h('div', {}, h('p', {}, h('strong', {}, t('Adresse du Ğ1 maître'))),
      h('p', { class: 'cs-addr' }, h('code', {}, dp.address), ' ', h('button', { type: 'button', class: 'ghost', 'aria-label': t('Copier l\'adresse'), onclick: () => navigator.clipboard.writeText(dp.address).then(() => K.toast(t('Adresse copiée'), 1), e => K.toast(e.message)) }, '📋 ', t('Copier'))),
      h('p', {}, t('Solde du Ğ1 maître : {0} Ğ1', g1(dp.g1_cents))),
      h('p', {}, h('button', { type: 'button', onclick: async () => (await K.mod('m-credit.js')).default(K, plane ? { plane, planeLabel: till?.look?.currency } : { to: me.hex }) }, t('Verser des Ẑen à un membre')))))) : null;
  // Dons OpenCollective (Capitaine) : ce qui est à créditer en Ẑen (l'`oc2uplanet.sh` du legacy). La station liste, le Capitaine confirme.
  const oc = me.captain && !plane ? await K.api('/api/v1/station/oc/donations').catch(() => null) : null;
  const OCK = { usage: 'crédit d\'usage', satellite: 'part satellite', constellation: 'part constellation', labo: 'R&D' };
  const ocPending = (oc?.donations || []).filter(d => d.status === 'pending' || d.status === 'failed');
  const ocCard = oc?.configured ? h('section', { class: 'card wide' }, h('h2', {}, t('Dons OpenCollective')),
    oc.error ? h('p', { class: 'degraded', role: 'status' }, oc.error) : null,
    h('p', {}, t('{0} don(s) déjà versé(s) ce mois-ci · {1} à créditer ({2} Ẑen)', oc.done || 0, oc.pending || 0, g1(oc.pending_zen_cents || 0)), oc.blocked ? ' · ' + t('{0} bloqué(s)', oc.blocked) : '', oc.elsewhere ? ' · ' + t('{0} pour une autre station', oc.elsewhere) : ''),
    ocPending.length ? h('ul', {}, ocPending.slice(0, 10).map(d => h('li', {}, `${d.email} : ${g1(d.zen_cents)} Ẑen (${t(OCK[d.kind] || d.kind)})`, d.detail ? ` — ${d.detail}` : ''))) : null,
    (oc.donations || []).some(d => d.status === 'blocked') ? h('details', {}, h('summary', {}, t('Dons bloqués')), h('ul', {}, oc.donations.filter(d => d.status === 'blocked').map(d => h('li', {}, `${d.email || '?'} : ${g1(d.zen_cents)} — ${d.detail}`)))) : null,
    oc.pending ? K.sure(t('Créditer {0} don(s)', oc.pending), async () => { try { await K.api('/api/v1/station/oc/sync', { method: 'POST', body: { confirm: true } }); K.toast(t('Dons crédités'), 1); constellation(box, K, q); } catch (e) { K.toast(e.message); } }, t('{0} Ẑen quittent le Ğ1 maître vers les membres et la coopérative', g1(oc.pending_zen_cents))) : null,
    h('p', { class: 'muted' }, oc.auto ? t('Crédit automatique activé (OC_AUTO_CREDIT) : la station verse seule.') : t('Crédit automatique désactivé : la station liste, vous confirmez (réglage OC_AUTO_CREDIT).'))) : null;
  // Ğ1Billets de l'UPlanet : suivi agrégé, visible de tous (aucun détail personnel).
  const bl = ov.billets, cell = (n, label) => h('div', {}, h('b', {}, String(n)), h('span', { class: 'muted' }, t(label)));
  const billets = bl && bl.issued ? h('section', { class: 'card wide' }, h('h2', {}, t('Ğ1Billets en circulation')),
    h('div', { class: 'cs-bil' }, cell(bl.issued, 'créés'), cell(bl.circulating, 'en circulation'), cell(bl.redeemed, 'encaissés'), cell(bl.returned, 'renvoyés à l’émetteur'), cell(bl.expired, 'expirés non renvoyés')),
    h('p', {}, h('strong', {}, t('Valeur en circulation : {0} Ẑen', bl.circulating_zen)), bl.pending ? ' · ' + t('{0} encaissement(s) à terminer', bl.pending) : ''),
    h('p', { class: 'muted' }, t('Un billet financé mais pas encore encaissé est une valeur qui circule hors de tout compte : elle revient à la coopérative quand on l’encaisse. Sur la carte, ils forment le point « billets ».'))) : null;
  // ── Capitaine : intrus = émetteurs extérieurs (primale ≠ maître) dont les Ğ1 ont été renvoyés vers INTRUSION ──
  const vg = ov.vigilance, rowOf = new Map();
  const copy = a => h('button', { type: 'button', class: 'ghost', 'aria-label': t('Copier l\'adresse'), onclick: () => navigator.clipboard.writeText(a).then(() => K.toast(t('Adresse copiée'), 1), e => K.toast(e.message)) }, '📋');
  const addr = a => [h('code', { title: a }, a), ' ', copy(a)];
  const who = w => w.startsWith('g1') && w.length > 40 ? h('span', {}, h('code', { title: w }, short(w)), ' ', copy(w)) : h('strong', {}, w);
  const wrong = vg?.wrongful?.length ? h('details', {}, h('summary', {}, t('Renvois à tort vers INTRUSION : {0}', vg.wrongful.length)),
    h('ul', {}, vg.wrongful.map(w => h('li', {}, `${g1(w.cents)} Ğ1 · ${K.when(w.at)} · `, t('source'), ' ', who(w.source), ' → ', who(w.via), ' → INTRUSION'))),
    h('p', { class: 'muted' }, t('Source conforme : renvoi fait par erreur.'))) : null;
  const intruders = vg?.intruders?.length ? h('ul', { class: 'cs-intr' }, vg.intruders.map(x => { const li = h('li', {}, h('div', {}, '🚨 ', ...addr(x.address)),
    h('p', { class: 'muted' }, t('{0} Ğ1 renvoyés vers INTRUSION ({1} virement(s)) · dernier le {2} · reçus par', g1(x.cents), x.count, K.when(x.last_at)), ' ', ...x.via.flatMap(w => [who(w), ' '])),
    h('p', { class: 'cs-chain' }, h('span', { class: 'muted' }, t('Primales :')), ...x.chain.slice(1).flatMap((c, i) => [i ? '→' : '', c.master ? h('strong', { class: 'ok' }, t('Ğ1 maître de cette UPlanet')) : c.address ? h('span', {}, h('code', { title: c.address }, short(c.address)), ' ', copy(c.address)) : h('span', { class: 'muted' }, t('suite à lire chez l\'indexeur'))]),
      x.chain.length < 2 ? h('span', { class: 'muted' }, t('inconnue')) : null)); rowOf.set(x.address, li); return li; })) : null;
  const vigil = vg && h('section', { class: 'card wide' + (vg.alert ? ' cs-alert' : ''), id: 'cs-vigil' }, h('h2', {}, vg.alert ? '🚨 ' : '🛡️ ', t('Vigilance des portefeuilles')),
    vg.error ? h('p', { class: 'degraded' }, vg.error) : null,
    vg.officials?.bad?.length ? h('div', { role: 'alert' }, h('p', { class: 'down' }, h('strong', {}, t('Portefeuilles officiels non conformes :'))), h('ul', {}, vg.officials.bad.map(o => h('li', {}, h('strong', {}, o.name), ' ', ...addr(o.address), ' ← ', o.primal ? who(o.primal) : t('aucune'))))) : vg.officials ? h('p', { class: 'ok' }, t('Portefeuilles officiels conformes sur la chaîne : {0}/{1}', vg.officials.checked - vg.officials.unverified, vg.officials.checked)) : null,
    vg.intrusion?.above_reserve_cents > 0 ? h('p', { class: 'down', role: 'alert' }, t('INTRUSION détient {0} Ğ1 au-delà de sa réserve de 1 Ğ1 : ils repartent vers le Ğ1 maître, chaque semaine, par la station de tour.', g1(vg.intrusion.above_reserve_cents))) : null,
    intruders || h('p', { class: 'ok' }, t('Aucune intrusion.')),
    wrong,
    vg.unknown_source_cents ? h('p', { class: 'muted' }, t('{0} Ğ1 renvoyés sans émetteur retrouvé (vidage complet).', g1(vg.unknown_source_cents))) : null,
    vg.pending ? h('p', { class: 'muted' }, t('{0} renvoi(s) encore à analyser.', vg.pending)) : null,
    h('p', { class: 'muted' }, t('Règle : tout virement reçu doit venir d\'un portefeuille dont la primale remonte au Ğ1 maître.')));
  const view = h('div', {}), bar = h('div', { class: 'fl-bar' });
  const banner = hist.partial ? h('p', { class: 'degraded', role: 'status' }, hist.error ? t('Historique partiel : la dernière lecture de l\'indexeur a échoué ({0}).', hist.error) : hist.indexer ? t('Historique partiel : l\'indexeur n\'a pas encore été lu.') : t('Historique partiel : cette station n\'a pas d\'indexeur Ğ1 (--squid-url) ; seuls les soldes d\'aujourd\'hui sont connus.')) : null;
  const legend = h('div', { class: 'fl-legend' }, Object.entries(KIND).filter(([k]) => k !== 'intrus' || led?.nodes?.some(n => n.kind === 'intrus')).map(([k, label]) => h('span', {}, h('i', { class: 'fl-lg-' + k }), t(label))));
  let api = null;
  if (led && led.events.length) {
    const play = h('button', { type: 'button' }, '▶ ' + t('Rejouer')), range = h('input', { type: 'range', min: 0, max: 1000, value: 1000, 'aria-label': t('Date dans l\'histoire') });
    const speed = h('select', { 'aria-label': t('Vitesse') }, [1, 4, 16].map(v => h('option', { value: v }, `×${v}`))), when = h('span', { class: 'muted', role: 'status' });
    const reduced = matchMedia('(prefers-reduced-motion: reduce)').matches;
    // Pendant la lecture, l'intrus dont un virement passe s'éclaire dans la liste.
    api = flow(view, led, { reduced, onEvent: (from, to) => { for (const n of [from, to]) { const li = n.kind === 'intrus' && rowOf.get(n.id); if (li) { li.classList.add('on'); setTimeout(() => li.classList.remove('on'), 1500); } } } });
    const show = st => { when.textContent = `${K.when(st.cur)} · ${t('{0} virement(s) rejoué(s)', st.idx)}`; if (document.activeElement !== range) range.value = api.t1 > api.t0 ? Math.round(1000 * (st.cur - api.t0) / (api.t1 - api.t0)) : 1000; play.textContent = (st.playing ? '⏸ ' + t('Pause') : '▶ ' + t('Rejouer')); };
    api.on(show); show(api.state);
    play.onclick = () => api.toggle();
    range.oninput = () => { api.pause(); api.seek(api.t0 + (api.t1 - api.t0) * range.value / 1000); };
    speed.onchange = () => api.speed(Number(speed.value));
    bar.append(play, range, speed, when);
    K.cleanup(() => api.destroy());
  } else {
    view.append(h('p', { class: 'muted' }, t('Aucun virement à rejouer pour l\'instant.')));
  }
  const map = h('section', { class: 'card wide' }, h('h2', {}, t('L\'économie en mouvement')),
    h('p', { class: 'muted' }, t('Chaque virement est une impulsion dans un tuyau ; la taille d\'un portefeuille suit son solde. Les membres sont regroupés : aucune adresse personnelle n\'apparaît.')),
    banner, view, bar, legend,
    led?.truncated ? h('p', { class: 'muted' }, t('Historique tronqué aux {0} virements les plus anciens.', led.events.length)) : null, vigil);

  const sg = c.signatories || {}, list = sg.list || [], mine = list.find(x => x.mine);
  const sign = h('button', { type: 'button', onclick: async ev => {
    ev.target.disabled = true;
    // Une UPlanet voisine : signée par la clé du Capitaine là-bas, par son guichet.
    const url = plane ? `/api/v1/station/uplanet/${enc}/charter/accept` : '/api/v1/constellation/charter/accept';
    try { await K.api(url, { method: 'POST', body: { sha256: c.sha256 } }); K.toast(t('Charte signée'), 1); constellation(box, K, q); } catch (e) { K.toast(e.message); ev.target.disabled = false; }
  } }, t('Je signe cette charte (v{0})', c.version || '1.0'));
  const signatories = h('div', {}, h('h3', {}, t('Capitaines signataires')),
    list.length ? h('ul', { class: 'cs-sign' }, list.map(x => h('li', {}, x.current ? '✅ ' : '⬜ ', h('code', {}, x.captain), x.here ? ' · ' + t('cette station') : '', ' — ',
      x.current ? t('a signé la version {0}', sg.version) : x.version ? t('a signé la version {0}, ancienne', x.version) : t('n\'a pas encore signé'), x.at ? ' · ' + K.when(x.at) : '')))
      : h('p', { class: 'muted' }, t('Aucun Capitaine connu de cette station.')),
    me.captain && mine && !mine.current ? h('p', {}, sign) : null,
    h('p', { class: 'muted' }, t('Un Capitaine signe d\'un événement Nostr public ; une nouvelle version de la charte demande une nouvelle signature.')));
  const charter = h('section', { class: 'card wide cs-charter' }, h('h2', {}, t('Charte'), h('small', { class: 'muted' }, ` · v${c.version || '1.0'}${c.custom ? '' : ' · ' + t('charte type')}`)),
    ...charterNodes(c.text || '', h),
    h('p', { class: 'muted' }, c.custom && c.signed_by ? t('Signée par la clé de la coopérative {0}… ; empreinte {1}…', c.signed_by.slice(0, 12), (c.sha256 || '').slice(0, 12)) : t('Texte proposé par défaut : le Capitaine peut le remplacer et le publier, signé par la coopérative.')),
    signatories,
    me.captain ? h('p', {}, h('a', { href: '#/coop' + qs }, t('Modifier le nom et la charte'))) : null);

  const [ec, paf] = me.captain && !plane ? await Promise.all([K.api('/api/v1/station/economy').catch(() => null), K.api('/api/v1/station/paf').catch(() => null)]) : [];
  const regie = ec && h('section', { class: 'card wide' }, h('h2', {}, t('Régie coopérative 3×1/3'), h('small', { class: 'muted' }, ec.week ? ` · ${t('semaine')} ${ec.week}` : '')),
    ec.kind === 'split' ? [h('div', { class: 'shares' }, ec.shares.map(x => h('div', {}, h('strong', {}, x.name), h('progress', { max: 100, value: x.pct, 'aria-label': `${x.name} ${x.pct} %` }), h('span', { class: 'muted' }, `${g1(x.cents)} Ẑ · ${x.pct} %`)))),
      h('p', { class: 'muted' }, t('Surplus réparti {0} Ẑ · provision fiscale {1} Ẑ · prime du Capitaine {2} Ẑ', g1(ec.allocation.surplus_cents), g1(ec.allocation.is_provision_cents), g1(ec.allocation.captain_bonus_cents)))]
      : ec.kind === 'none' ? h('p', { class: 'muted' }, t('Aucune clôture hebdomadaire enregistrée.'))
      : h('p', { class: 'degraded' }, ec.kind === 'drawdown' ? t('Semaine {0} : trésorerie entamée ({1} Ẑ).', ec.week, g1(ec.gap_cents)) : t('Semaine {0} : bénévolat actif, apport du Capitaine de {1} Ẑ.', ec.week, g1(ec.gap_cents))),
    h('h3', {}, 'Love Ledger'), h('p', {}, t('{0} Ẑ donnés sur {1} semaine(s)', g1(ec.love.total_cents), ec.love.weeks)),
    h('p', {}, h('a', { class: 'ck-btn', href: '#/coop' }, t('Configuration coopérative'))),
    paf ? pafBlock(K, paf, () => constellation(box, K, q)) : null);

  const banner2 = vg?.alert ? h('p', { class: 'card cs-alert down', role: 'alert' }, '🚨 ', vg.intruders?.length ? t('Des Ğ1 venus de l\'extérieur de cette UPlanet ont été renvoyés vers INTRUSION.') : t('INTRUSION détient des Ğ1 au-delà de sa réserve.'), ' ', h('button', { type: 'button', onclick: () => document.getElementById('cs-vigil')?.scrollIntoView({ behavior: 'smooth' }) }, t('Voir les intrus'))) : null;
  const title = (plane && till?.look?.name) || c.name || plane || t('Ma UPlanet');
  box.replaceChildren(...[banner2, h('h2', {}, title), h('p', { class: 'muted' }, c.name ? t('Le nom de cette constellation') : t('Cette constellation n\'a pas encore de nom : le Capitaine le choisit dans la configuration coopérative.')),
    ...(till ? tillCards(K, till, plane) : []), wallets, map, deposit, ocCard, billets, regie, charter].filter(Boolean));
}
