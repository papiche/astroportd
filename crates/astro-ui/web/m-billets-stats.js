'use strict';
// Tableau de bord des Ğ1Billets : statistiques globales de l'UPlanet, réservé au Capitaine.
import { zen as fmtZen } from './m-fmt.js';
export default async function billetsStats(box, K, q) {
  const { h, t, api } = K;
  const link = h('link', { rel: 'stylesheet', href: '/ui/m-billets.css' }); document.head.append(link); K.cleanup(() => link.remove());

  const draw = async () => {
    const r = await api('/api/v1/billet/stats').catch(() => null);
    if (!r) { box.replaceChildren(h('h2', {}, t('Ğ1Billets')), h('p', { class: 'muted' }, t('Pas encore de billet dans cette UPlanet.'))); return; }
    const s = r.currency || 'Ẑ';
    const card = (title, ...kids) => h('section', { class: 'card' }, h('h2', {}, t(title)), ...kids);
    const big = (v, unit) => h('p', { class: 'big' }, String(v), h('small', { class: 'muted' }, ' ', unit));
    // `circulating_zen` est déjà une somme de montants en Ẑ (entiers), pas des centimes.
    const zen = z => fmtZen(Math.trunc(z || 0) * 100, false, { group: true });

    // Carte « Situation » : un bloc de chiffres clés.
    const grid = h('div', { class: 'grid' },
      card('Émis', big(r.issued ?? 0, t('billets'))),
      card('Financés', big(r.funded ?? 0, t('billets'))),
      card('En circulation', big(r.circulating ?? 0, t('billets'))),
      card('Valeur en circulation', big(`${zen(r.circulating_zen)} ${s}`, t('en billets vivants'))),
      card('Encaissés', big(r.redeemed ?? 0, t('billets'))),
      card('Expirés', big(r.expired ?? 0, t('billets'))),
      card('Renvoyés', big(r.returned ?? 0, t('billets'))),
      card('En cours', big(r.pending ?? 0, t('billets'))),
    );
    box.replaceChildren(grid);
  };

  await draw();
}