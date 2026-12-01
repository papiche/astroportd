'use strict';
// Membres : où vit chaque personne des UPlanet de la station. Un MULTIPASS a son uCloud ici, ou seulement un portefeuille dans
// une de nos UPlanet Ẑen (son MULTIPASS et ses fichiers sont alors sur un autre Astroport). `GET /api/v1/station/people`.
const short = u => { try { const x = new URL(u); return (x.host + x.pathname).replace(/\/$/, '').replace(/^www\./, ''); } catch { return u; } };
const ext = { target: '_blank', rel: 'noopener noreferrer external' };
export const looks = pp => new Map((pp?.planes || []).map(p => [p.plane, p.look || {}]));

// Ses portefeuilles (une pastille par UPlanet, vers sa Caisse, et 💸 pour y virer des Ẑ) et « Écrire » (la discussion avec sa clé d'ORIGIN).
export function where(K, p, lk, hex) {
  const { h, t } = K, peer = p?.hex || hex;
  return h('span', { class: 'mb-where' },
    ...(p?.wallets || []).map(w => {
      const l = lk.get(w.plane) || {};
      return [h('a', { class: 'pill', href: '#/constellation?plane=' + encodeURIComponent(w.plane), title: t('Portefeuille dans {0}', l.name || w.plane) }, `${l.symbol || 'Ẑ'} ${l.name || w.plane}`),
        // Virer des Ẑ à ce portefeuille : la caisse de la même UPlanet paie.
        w.captain ? null : h('button', { type: 'button', class: 'ghost mb-pay', title: t('Virer des Ẑ dans {0}', l.name || w.plane), 'aria-label': t('Virer des Ẑ dans {0}', l.name || w.plane), onclick: async () => (await K.mod('m-credit.js')).default(K, { plane: w.plane, planeLabel: l.name || w.plane, cur: l.currency, sym: l.symbol, to: w.hex }) }, '💸')];
    }).flat(),
    peer ? h('a', { class: 'mb-chat', href: '#/chat?peer=' + peer }, '💬 ', t('Écrire')) : null);
}

// Ceux qui n'ont ici qu'un portefeuille : leur station, leur site, leurs portefeuilles.
export function others(K, pp) {
  const { h, t } = K, lk = looks(pp), list = (pp?.people || []).filter(p => !p.here);
  if (!list.length) return null;
  return h('section', { class: 'card mb-others' }, h('h2', {}, t('Portefeuille seul'), ' ', h('small', { class: 'muted' }, String(list.length))),
    h('p', { class: 'muted' }, t('Leur MULTIPASS et leurs fichiers sont sur un autre Astroport : ici, ils ont un portefeuille dans une de vos UPlanet Ẑen.')),
    h('ul', { class: 'mb-olist' }, list.map(p => h('li', {},
      h('span', { class: 'mb-names' }, h('strong', {}, p.name || p.email), p.name ? h('small', { class: 'muted' }, p.email) : null),
      h('small', { class: 'muted' }, p.home ? [t('MULTIPASS sur'), ' ', h('a', { href: p.home, ...ext }, short(p.home))] : t('Station d’attache inconnue')),
      p.website ? h('a', { class: 'mb-site', href: p.website, ...ext, title: p.website }, '↗ ', short(p.website)) : null,
      where(K, p, lk)))));
}
