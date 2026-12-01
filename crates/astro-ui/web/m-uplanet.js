'use strict';
// Ma station › Économie › Caisse d'une autre UPlanet de la station (`#/constellation?plane=<plan>`, choisie au-dessus des
// sous-onglets d'Économie) : la caisse d'une UPlanet dont le Capitaine tient aussi la barre. Ses comptes et leur solde, qui paie un hébergement d'ORIGIN,
// son bilan de la semaine, ses Ğ1Billets. Rien ne se range ici : ORIGIN stocke, cette UPlanet tient les comptes.
import { charterNodes } from '/ui/m-constellation.js';
const zen = c => (c == null ? '—' : (c / 100).toFixed(2));
// Liens de contribution OpenCollective, dans l'ordre où on les propose.
const GIVE = [['member', 'Adhérer (membre résident)'], ['cloud', 'Cloud'], ['satellite', 'Satellite'], ['constellation', 'Constellation (GPU)'], ['collective', 'Page du collectif']];

export default async function uplanet(root, K, q) {
  const { h, t } = K, name = q.get('plane') || q.get('p') || '';
  if (!document.querySelector('link[href="/ui/m-uplanet.css"]')) document.head.append(h('link', { rel: 'stylesheet', href: '/ui/m-uplanet.css' }));
  const card = (title, ...kids) => h('section', { class: 'card' }, h('h2', {}, title), ...kids);
  let r;
  try { r = await K.api('/api/v1/station/uplanet/' + encodeURIComponent(name)); } catch (e) {
    root.replaceChildren(card(t('UPlanet'), h('p', { class: 'err', role: 'alert' }, t(e.message)), h('p', {}, h('a', { href: '#/planes' }, t('Voir les UPlanet de la station')))));
    return;
  }
  const l = r.look || {}, sym = l.symbol || 'Ẑ', money = c => (c == null ? '—' : `${zen(c)} ${sym}`);
  const accounts = r.accounts || [], known = accounts.filter(a => a.zen_cents != null);
  const total = known.reduce((s, a) => s + a.zen_cents, 0);
  // Bilan : la dernière clôture de 20h12 (3×1/3, prélèvement ou bénévolat).
  const e = r.economy || {};
  const bilan = e.kind === 'split' ? h('ul', { class: 'up-shares' }, e.shares.map(s => h('li', {}, h('strong', {}, t(s.name)), ` ${money(s.cents)} · ${s.pct} %`)))
    : e.kind === 'drawdown' ? h('p', {}, t('Semaine en prélèvement sur la trésorerie : il manquait {0}.', money(e.gap_cents)))
    : e.kind === 'volunteer' ? h('p', {}, t('Semaine bénévole : le Capitaine a couvert {0}.', money(e.gap_cents)))
    : h('p', { class: 'muted' }, t('Pas encore de clôture hebdomadaire : la première a lieu à 20h12.'));
  const setup = '#/coop?plane=' + encodeURIComponent(name);
  const ch = r.charter || {}, oc = r.contribute || {}, give = GIVE.filter(([k]) => oc[k]?.startsWith?.('https://'));
  root.replaceChildren(
    h('section', { class: 'card up-head' },
      l.logo?.startsWith?.('data:image/') ? h('img', { src: l.logo, alt: '', width: 48, height: 48 }) : null,
      h('div', {},
        h('h2', {}, `${l.name || name} `, h('small', {}, `${sym} ${l.currency || ''}`)),
        h('p', { class: 'muted' }, l.storage ? t('Elle tient les comptes et paie l’hébergement ; les fichiers restent sur ORIGIN.') : t('Une caisse : elle tient les comptes de ses membres, sans ranger de fichiers.')),
        h('p', { class: 'muted' }, t('Vous en tenez la barre ({0}).', r.captain || '—'), l.site?.startsWith?.('https://') ? [' · ', h('a', { href: l.site, rel: 'noopener' }, t('Site'))] : null))),
    h('div', { class: 'grid' },
      card(t('Comptes'), h('p', { class: 'big' }, String(accounts.length), h('small', { class: 'muted' }, ' ' + t('compte(s)'))),
        h('p', { class: 'muted' }, t('Total lu sur la chaîne : {0}', money(total)), known.length < accounts.length ? ` (${t('{0} solde(s) pas encore lu(s)', accounts.length - known.length)})` : '')),
      card(t('Bilan de la semaine'), bilan, e.love?.total_cents ? h('p', { class: 'muted' }, t('Dons de temps et de matériel : {0}', money(e.love.total_cents))) : null),
      card(t('Ğ1Billets'), h('p', {}, t('Imprimer des billets dans cette monnaie, voir ceux qui circulent.')),
        r.billets ? h('p', {}, h('a', { class: 'ck-btn', href: '#/billets?plane=' + encodeURIComponent(name) }, t('Mes Ğ1Billets en {0}', l.currency || sym))) : h('p', { class: 'muted' }, t('Les Ğ1Billets ne sont pas actifs sur cette UPlanet.'))),
      // Le salon de l’UPlanet : tous ceux qui y ont un portefeuille, d’ici ou d’un autre Astroport ; un message rangé une fois ici.
      card(t('Salon'), h('p', {}, t('Une conversation pour tous ceux qui ont un portefeuille dans cette UPlanet, d’ici ou d’un autre Astroport. Chacun peut ne plus lire certaines personnes.')),
        h('p', {}, h('a', { class: 'ck-btn', href: '#/salon?plane=' + encodeURIComponent(name) }, '🏛 ', t('Ouvrir le salon')))),
      card(t('Ouvrir un compte'), h('p', {}, t('On ne s’inscrit pas sur cette UPlanet : offrez un portefeuille à un membre, ou confiez-lui la facture de son hébergement.')),
        h('p', {}, h('a', { class: 'ck-btn', href: '#/members?offer=' + encodeURIComponent(name) }, t('Offrir un portefeuille à un ami')))),
      card(t('Alimenter les portefeuilles'), give.length
        ? [h('p', {}, t('Un don au collectif OpenCollective de cette UPlanet devient des {0} sur le compte de la même adresse e-mail.', sym)),
          h('p', { class: 'up-give' }, give.map(([k, label]) => h('a', { class: 'ck-btn', href: oc[k], rel: 'noopener', target: '_blank' }, t(label))))]
        : h('p', { class: 'muted' }, t('Pas de collectif OpenCollective publié : la coopérative le renseigne dans sa configuration (OCSLUG, adresses de contribution).')),
        !r.oc_ready && r.configurable ? h('p', {}, h('a', { class: 'ck-btn', href: setup }, t('Brancher OpenCollective'))) : null)),
    ch.text ? h('section', { class: 'card wide' }, h('h2', {}, t('Charte'), ' ', h('small', { class: 'muted' }, `v${ch.version || '1.0'}${ch.custom ? '' : ' · ' + t('texte type')}`), ' ',
        ch.signed ? h('span', { class: 'pill ok' }, t('signée')) : h('span', { class: 'pill warn' }, t('à signer'))),
      // On ne signe que ce qu'on a sous les yeux : le bouton est au bout du texte, déplié d'office tant qu'il reste à signer.
      h('details', { open: !ch.signed && r.configurable }, h('summary', {}, t('Lire la charte de {0}', ch.name || l.name || name)), h('div', { class: 'up-charter' }, charterNodes(ch.text, h)),
        !ch.signed && r.configurable ? h('p', {}, h('button', { type: 'button', class: 'ck-btn', onclick: async ev => {
          ev.target.disabled = true;
          try { await K.api(`/api/v1/station/uplanet/${encodeURIComponent(name)}/charter/accept`, { method: 'POST', body: { sha256: ch.sha256 } }); K.toast(t('Charte signée'), 1); uplanet(root, K, q); }
          catch (err) { K.toast(err.message); ev.target.disabled = false; }
        } }, t('J’ai lu, je signe en tant que Capitaine'))) : null),
      h('p', { class: 'muted' }, t('Empreinte : {0}…', String(ch.sha256 || '').slice(0, 16)))) : null,
    h('section', { class: 'card wide' }, h('h2', {}, t('Les comptes')),
      accounts.length ? K.table(t('Comptes de cette UPlanet'), [t('Compte'), t('Solde'), t('Hébergement')], accounts.map(a => [
        [a.email || a.hex.slice(0, 12), a.captain ? h('small', { class: 'muted' }, ' ⚓ ' + t('Capitaine')) : null],
        money(a.zen_cents),
        a.pays_hosting ? t('paie un hébergement d’ORIGIN') : '—',
      ])) : h('p', { class: 'muted' }, t('Aucun compte pour l’instant.'))));
}
