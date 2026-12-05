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

// Montant en centimes entiers, sans flottant : 520 → « 5,20 ».
const zc = c => `${Math.trunc(c / 100)},${String(c % 100).padStart(2, '0')}`;

// Ce que valent ses portefeuilles ici : vides (alors on peut les effacer), garnis, ou pas lisibles (réseau lent : jamais effaçables).
function purse(K, p, lk) {
  const { h, t } = K, ws = p.wallets || [];
  if (ws.some(w => w.captain)) return { empty: false, text: null };
  if (!ws.length || ws.some(w => w.g1_cents == null)) return { empty: false, text: h('small', { class: 'muted' }, t('Solde illisible pour l’instant')) };
  if (ws.every(w => w.g1_cents === 0)) return { empty: true, text: h('small', { class: 'muted' }, t('Portefeuille vide')) };
  return { empty: false, text: h('small', { class: 'muted' }, ws.filter(w => w.zen_cents != null).map(w => `${zc(w.zen_cents)} ${(lk.get(w.plane) || {}).symbol || 'Ẑ'}`).join(' · ') || t('Solde illisible pour l’instant')) };
}

// Effacer un portefeuille vide : deux gestes (le bouton demande de confirmer), la station revérifie le solde avant d'effacer.
function forget(K, p, done) {
  const { h, t, api } = K;
  const b = h('button', { type: 'button', class: 'ghost mb-forget', onclick: async () => {
    if (!b.dataset.sure) {
      b.dataset.sure = '1'; b.textContent = t('Confirmer l’effacement');
      setTimeout(() => { if (b.isConnected && b.dataset.sure) { delete b.dataset.sure; b.textContent = '🗑 ' + t('Effacer'); } }, 6000);
      return;
    }
    b.disabled = true;
    try { await api('/api/v1/station/people/forget', { method: 'POST', body: { email: p.email } }); K.toast(t('{0} : portefeuille effacé.', p.name || p.email), 1); done(p.email); }
    catch (e) { K.toast(e.message); b.disabled = false; delete b.dataset.sure; b.textContent = '🗑 ' + t('Effacer'); }
  } }, '🗑 ' + t('Effacer'));
  b.title = t('Efface ce portefeuille vide et ses clés ici. Sa personne peut en rouvrir un depuis chez elle.');
  return b;
}

// Ceux qui n'ont ici qu'un portefeuille : leur station, leur site, leurs portefeuilles. `done(email)` : l'un d'eux vient d'être effacé.
export function others(K, pp, done = () => {}) {
  const { h, t } = K, lk = looks(pp), list = (pp?.people || []).filter(p => !p.here);
  if (!list.length) return null;
  return h('section', { class: 'card mb-others' }, h('h2', {}, t('Portefeuille seul'), ' ', h('small', { class: 'muted' }, String(list.length))),
    h('p', { class: 'muted' }, t('Leur MULTIPASS et leurs fichiers sont sur un autre Astroport : ici, ils ont un portefeuille dans une de vos UPlanet Ẑen.')),
    h('ul', { class: 'mb-olist' }, list.map(p => h('li', {},
      h('span', { class: 'mb-names' }, h('strong', {}, p.name || p.email), p.name ? h('small', { class: 'muted' }, p.email) : null),
      h('small', { class: 'muted' }, p.home ? [t('MULTIPASS sur'), ' ', h('a', { href: p.home, ...ext }, short(p.home))] : t('Station d’attache inconnue')),
      p.website ? h('a', { class: 'mb-site', href: p.website, ...ext, title: p.website }, '↗ ', short(p.website)) : null,
      (v => [v.text, where(K, p, lk), v.empty ? forget(K, p, done) : null])(purse(K, p, lk))))));
}
