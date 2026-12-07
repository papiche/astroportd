'use strict';
// Vue d'ensemble des Ğ1Billets d'une UPlanet, réservée au Capitaine : un seul encart (la valeur qui circule, puis où en sont les billets
// émis), l'UPlanet se choisit en tête (chaque UPlanet a sa devise et ses billets), et un bouton mène à la gestion (#/billets).
import { zen as fmtZen, coin } from './m-fmt.js';

// Les états d'un billet émis, dans l'ordre de leur vie ; `cls` colore la barre et la pastille (m-billets.css).
const STATES = [
  ['circulating', 'En circulation', 'bs-s-live', 'financés, pas encore encaissés'],
  ['redeemed', 'Encaissés', 'bs-s-done', 'reçus par leur porteur'],
  ['pending', 'En cours', 'bs-s-wait', 'encaissement en train de se finir'],
  ['returned', 'Renvoyés', 'bs-s-back', 'valeur revenue à l’émetteur'],
  ['expired', 'Expirés', 'bs-s-lost', 'date dépassée, sans retour automatique'],
  ['unfunded', 'À financer', 'bs-s-todo', 'créés mais sans valeur : à financer ou à supprimer'],
];

export default async function billetsStats(box, K, q) {
  const { h, t, api } = K;
  const link = h('link', { rel: 'stylesheet', href: '/ui/m-billets.css' }); document.head.append(link); K.cleanup(() => link.remove());
  let plane = q?.get('plane') || '';

  const draw = async () => {
    const r = await api('/api/v1/billet/stats' + (plane ? `?plane=${encodeURIComponent(plane)}` : '')).catch(() => null);
    const manage = h('a', { class: 'ck-btn primary', href: '#/billets' + (plane ? `?plane=${encodeURIComponent(plane)}` : '') }, t('Gérer mes Ğ1Billets'), ' →');
    const head = h('div', { class: 'bs-head2' }, h('h2', {}, t('Ğ1Billets')), manage);
    if (!r || !r.issued) {
      box.replaceChildren(head, planes(r), h('section', { class: 'card' }, h('p', { class: 'muted' }, t('Aucun billet n’a encore été émis dans cette UPlanet.')),
        h('p', {}, h('a', { class: 'ck-btn', href: '#/billets' + (plane ? `?plane=${encodeURIComponent(plane)}` : '') }, t('Créer une première planche')))));
      return;
    }
    const sym = r.currency || 'Ẑ';
    const n = { ...r, unfunded: Math.max(0, (r.issued || 0) - (r.funded || 0)) };
    const rows = STATES.filter(([k]) => n[k] > 0);
    const total = rows.reduce((a, [k]) => a + n[k], 0) || 1;
    // `circulating_zen` est déjà une somme de montants en Ẑ (entiers), pas des centimes.
    const value = fmtZen(Math.trunc(r.circulating_zen || 0) * 100, false, { group: true });
    box.replaceChildren(head, planes(r), h('section', { class: 'card bs-sum' },
      h('p', { class: 'big' }, `${value} ${sym}`, h('small', { class: 'muted' }, ' ', t('en circulation'))),
      h('p', { class: 'muted' }, t('{0} billet(s) émis, {1} financé(s).', n.issued, n.funded || 0)),
      h('div', { class: 'bs-bar', role: 'img', 'aria-label': rows.map(([k, l]) => `${t(l)} : ${n[k]}`).join(', ') },
        rows.map(([k, l, cls]) => h('span', { class: cls, style: `flex:${n[k]} 0 0`, title: `${t(l)} : ${n[k]}` }))),
      h('ul', { class: 'bs-legend' }, rows.map(([k, l, cls, why]) => h('li', { title: t(why) }, h('i', { class: cls }), h('strong', {}, String(n[k])), ' ', t(l), ' ', h('small', { class: 'muted' }, `· ${Math.round(n[k] * 100 / total)} %`))))));
  };

  // Un sélecteur d'UPlanet seulement s'il y en a plusieurs : chaque UPlanet est une monnaie à part, jamais additionnée aux autres.
  const planes = r => {
    const list = r?.planes || [];
    if (list.length < 2) return h('span', {});
    return h('div', { class: 'bs-planes', role: 'tablist', 'aria-label': t('UPlanet') }, list.map(p => h('button', {
      type: 'button', role: 'tab', class: 'bs-chip', 'aria-selected': String(p.plane === plane), onclick: () => { plane = p.plane; draw(); },
    }, coin({ ...p.look, name: p.look?.name || p.plane }, { short: !p.plane }), p.plane ? '' : ` · ${t('cette UPlanet')}`)));
  };

  await draw();
}
