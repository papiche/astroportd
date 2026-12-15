'use strict';
// Rapprochement des virements (Capitaine, page Constellation ; chargé à la demande) : chaque sortie d'un portefeuille de la
// coopérative doit avoir été voulue par une station de l'UPlanet. On montre ce qui demande l'attention — inexpliqué, en attente
// d'une station sœur, voulu mais jamais vu — et pourquoi, sans rien bloquer : les Capitaines examinent et décident.
import { zen as fmtZen } from './m-fmt.js';

const g1 = c => fmtZen(c, true, { group: true, lang: 'fr' });
const short = a => a && a.length > 16 ? `${a.slice(0, 6)}…${a.slice(-6)}` : (a || '');
const MARK = { orphan: '🚨', silent: '📵', waiting: '⏳', unseen: '❓' };
const SAYS = {
  orphan: 'Aucune station ne l\'a voulu : clé peut-être compromise.',
  silent: 'Encore inexpliqué après un jour : une station sœur reste muette.',
  waiting: 'En attente des intentions d\'une station sœur.',
  unseen: 'Voulu par cette station, jamais vu sur la chaîne.',
};

export default function reconcile(K, rc) {
  const { h } = K, t = K.t;
  if (rc.error) return h('section', { class: 'card wide' }, h('h2', {}, t('Rapprochement des virements')), h('p', { class: 'degraded', role: 'status' }, rc.error));
  const n = rc.counts || {}, items = rc.items || [], alert = items.some(i => i.verdict !== 'waiting');
  const lag = rc.indexer_head ? rc.now - rc.indexer_head : null;
  const late = rc.indexer_head == null ? t('Dernier bloc de l\'indexeur inconnu : rien n\'est déclaré « jamais vu » pour l\'instant.')
    : lag > rc.indexer_late_after ? t('L\'indexeur a {0} min de retard : rien n\'est déclaré « jamais vu » avant qu\'il rattrape la chaîne.', Math.round(lag / 60)) : null;
  const row = i => h('li', {}, h('div', {}, MARK[i.verdict] || '•', ' ', h('strong', {}, `${g1(i.g1_cents)} Ğ1`), ' · ', K.when(i.at), ' · ',
    h('strong', {}, i.wallet || h('code', { title: i.from }, short(i.from))), ' → ', h('code', { title: i.to }, short(i.to))),
  h('p', { class: 'muted' }, t(SAYS[i.verdict] || i.verdict), i.note ? ` (${i.note})` : ''));
  const sisters = Array.isArray(rc.sisters) ? h('details', {}, h('summary', {}, t('Stations sœurs : {0}', rc.sisters.length)),
    rc.sisters.length ? h('ul', {}, rc.sisters.map(s => h('li', {}, h('strong', {}, s.name), ' — ',
      s.upto == null ? t('ne publie pas ses intentions (ancienne version) : ses sorties restent non jugeables')
        : rc.now - s.beacon_at > 12 * 3600 ? t('muette depuis le {0}', K.when(s.beacon_at)) : t('intentions publiées jusqu\'au {0}', K.when(s.upto)))))
      : h('p', { class: 'muted' }, t('Aucune autre station connue : cette station juge seule.'))) : null;
  return h('section', { class: 'card wide' + (alert ? ' cs-alert' : ''), id: 'cs-recon' },
    K.head((alert ? '🚨 ' : '🧾 ') + t('Rapprochement des virements'), t('Chaque sortie d\'un portefeuille de la coopérative doit avoir été voulue par une station de l\'UPlanet. Rien n\'est bloqué : une sortie inexpliquée s\'examine entre Capitaines.')),
    h('p', {}, t('{0} rapprochée(s) · {1} en attente · {2} non jugeable(s)', n.matched || 0, (n.waiting || 0) + (n.silent || 0), n.shared || 0)),
    late ? h('p', { class: 'degraded', role: 'status' }, late) : null,
    items.length ? h('ul', { class: 'cs-intr' }, items.map(row)) : h('p', { class: 'ok' }, t('Chaque sortie examinée est expliquée.')),
    sisters);
}
