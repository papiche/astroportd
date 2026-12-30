'use strict';
// Inviter (#/inviter) : envoyer à quelqu'un les photos où il figure, par un lien qui lui ouvre son MULTIPASS. En tête, les personnes
// reconnues sur mes photos qui n'ont pas encore de MULTIPASS : un geste par personne. `?c=<fiche>` (depuis une fiche du carnet) mène
// droit à son lien. bare() sert « Se rencontrer » quand la personne en face n'a pas encore de compte (invitation sans photo).
// La station n'envoie jamais de message elle-même : le lien part par le téléphone ou la messagerie de l'expéditeur.
const isOpen = i => i.state === 'pending' || i.state === 'opened';
const q = encodeURIComponent;

/** Adresses d'envoi : numéro et email de la fiche quand ils sont connus (WhatsApp veut un numéro international). */
export function ways(text, subject, { phone = '', email = '' } = {}) {
  const tel = phone.replace(/[^\d+]/g, ''), wa = tel.startsWith('+') ? tel.slice(1) : '';
  return [['SMS', `sms:${tel}?&body=${q(text)}`], ['WhatsApp', `https://wa.me/${wa}?text=${q(text)}`], ['Email', `mailto:${q(email)}?subject=${q(subject)}&body=${q(text)}`]];
}

const style = K => { const css = K.h('link', { rel: 'stylesheet', href: '/ui/m-invite.css' }); document.head.append(css); K.cleanup(() => css.remove()); };

/** Le lien prêt à partir : envoyer, copier, ou faire scanner. `face` : la personne est là, le QR d'abord. */
function ready(K, inv, to = {}, face = false) {
  const { h, t } = K, url = inv.url, subject = inv.count ? t('Photos pour vous') : t('Votre MULTIPASS');
  const text = inv.count ? t('Voici des photos pour vous : {0}', url) : t('Créez votre MULTIPASS, et nous serons proches : {0}', url);
  const link = h('input', { readonly: true, value: url, 'aria-label': t('Lien d\'invitation'), onfocus: ev => ev.target.select() });
  const qr = inv.qr_svg ? h('img', { class: 'iv-qr', alt: t('QR code du lien, à scanner avec le téléphone de la personne'), width: 220, height: 220, src: 'data:image/svg+xml;base64,' + btoa(inv.qr_svg) }) : null;
  return h('section', { class: face ? '' : 'card wide', 'aria-live': 'polite' }, h('h2', {}, '💌 ', inv.label ? t('Lien pour {0}', inv.label) : t('Votre lien')), face ? qr : null,
    h('p', { class: 'muted' }, inv.count ? t('{0} photo(s), photos de groupe comprises : la personne les range chez elle en ouvrant ce lien.', inv.count) + (inv.total > inv.count ? ' ' + t('Ce sont les plus récentes, sur {0}.', inv.total) : '') : t('En ouvrant ce lien, la personne crée son MULTIPASS et devient votre proche.'), ' ',
      t('Il sert une seule fois, jusqu\'au {0}.', new Date(inv.expires_at * 1000).toLocaleDateString(K.lang))),
    h('p', { class: 'ck-acts iv-ways' }, navigator.share ? h('button', { type: 'button', onclick: () => navigator.share({ title: subject, text }).catch(() => {}) }, t('Partager')) : null,
      ways(text, subject, to).map(([l, href]) => h('a', { class: 'btn', href, ...(href.startsWith('https') ? { target: '_blank', rel: 'noopener noreferrer' } : {}) }, l))),
    h('p', { class: 'row' }, link, h('button', { type: 'button', class: 'ghost', onclick: () => navigator.clipboard?.writeText(url).then(() => K.toast(t('{0} copié', t('Lien')), 1), e => K.toast(e.message)) }, t('Copier'))),
    face ? null : qr);
}

/** Face à face, la personne n'a pas de MULTIPASS : son lien en QR, à scanner avec l'appareil photo de son téléphone. `joined(hex)` dès
 * qu'elle a créé son compte. Rend la fonction qui arrête l'attente. */
export function bare(K, box, joined) {
  const { h, t, api } = K;
  let timer = 0;
  style(K);
  const name = h('input', { id: 'iv-name', maxlength: 80, autocomplete: 'off', placeholder: t('Son prénom') }), err = h('p', { class: 'err', role: 'alert' });
  const go = h('button', { class: 'big-btn' }, '💌 ', t('Créer son lien'));
  box.replaceChildren(h('form', { class: 'pay-form', onsubmit: async ev => {
    ev.preventDefault(); go.disabled = true; err.textContent = '';
    try {
      const inv = await api('/api/v1/invites', { method: 'POST', body: { bare: true, label: name.value.trim(), days: 1 } });
      if (!box.isConnected) return;
      box.replaceChildren(ready(K, { ...inv, count: 0 }, {}, true), h('p', { class: 'muted', role: 'status' }, '⏳ ', t('Dès que son MULTIPASS est créé, la suite s\'ouvre ici.')));
      clearInterval(timer);
      timer = setInterval(() => api('/api/v1/invites').then(r => {
        const mine = r.invites.find(i => i.token === inv.token);
        if (timer && mine?.claimed_by) { clearInterval(timer); timer = 0; joined(mine.claimed_by); }
      }, () => {}), 4000);
    } catch (e) { err.textContent = e.message; go.disabled = false; }
  } }, h('label', { for: 'iv-name' }, t('Pour qui ?')), name, go), err);
  name.focus();
  return () => { clearInterval(timer); timer = 0; };
}

export default async function invite(root, K, qs) {
  const { h, t, api } = K;
  style(K);
  const [book, inv] = await Promise.all([api('/api/v1/contacts'), api('/api/v1/invites')]);
  const top = h('div', {}), again = () => invite(root, K);
  // Le lien déjà prêt d'une personne. Un ancien lien sans photo ne sert plus dès qu'on la reconnaît sur des photos : il lui en faut un nouveau.
  const pendingOf = p => p.path && inv.invites.find(i => isOpen(i) && i.contact_path === p.path && (i.count || !p.faces));

  // Le lien d'une personne : celui qui attend déjà, sinon un nouveau (sa fiche est créée si elle n'en a pas).
  async function send(p) {
    top.replaceChildren(h('p', { class: 'muted' }, t('Création du lien…')));
    try {
      const path = p.path || (await api('/api/v1/contacts/from-person', { method: 'POST', body: { name: p.name } })).path;
      const f = (await api('/api/v1/book/card?path=' + q(path)).catch(() => null))?.fields || {};
      const to = { phone: (f.phones?.find(x => x.kind === 'mobile') || f.phones?.[0])?.value, email: f.emails?.[0]?.value || p.emails?.[0] };
      const old = pendingOf({ ...p, path });
      const made = old ? (await api('/api/v1/invites?qr=' + old.token)).invites.find(i => i.token === old.token)
        : await api('/api/v1/invites', { method: 'POST', body: { ...(p.faces ? { person: p.name } : { bare: true }), label: p.name, email: to.email, contact_path: path } });
      if (!old) inv.invites = (await api('/api/v1/invites').catch(() => inv)).invites;
      top.replaceChildren(ready(K, { ...made, label: p.name }, to)); draw();
      scrollTo(0, 0);
    } catch (e) { top.replaceChildren(h('p', { class: 'err', role: 'alert' }, e.message)); }
  }

  const seen = h('ul', { class: 'iv-list' }), sent = h('section', { class: 'card wide' });
  const STATES = { pending: 'pas encore ouverte', opened: 'ouverte', claiming: 'en cours', claimed: 'a rejoint', expired: 'expirée', revoked: 'retirée' };
  const people = [...book.contacts.filter(c => !c.pubkey && c.faces), ...book.people_without_contact].sort((a, b) => b.faces - a.faces);
  function draw() {
    seen.replaceChildren(...people.map(p => h('li', {}, h('span', { class: 'iv-who' }, h('strong', {}, p.name), h('small', { class: 'muted' }, t('{0} visage(s)', p.faces), pendingOf(p) ? ' · ' + t('lien en attente') : '')),
      h('button', { type: 'button', class: pendingOf(p) ? 'ghost' : '', onclick: () => send(p) }, '💌 ', pendingOf(p) ? t('Revoir le lien') : t('Envoyer ses photos')))));
    sent.hidden = !inv.invites.length;
    sent.replaceChildren(h('h2', {}, t('Invitations'), ' ', h('small', {}, String(inv.invites.length))), h('ul', { class: 'iv-list iv-sent' }, inv.invites.map(i => h('li', {},
      h('span', { class: 'iv-who' }, h('strong', {}, i.label || '—'), h('small', { class: 'muted' }, i.count ? t('{0} photo(s)', i.count) + ' · ' : '', K.when(i.claimed_at || i.opened_at || i.created_at))),
      h('span', { class: 'pill' + (i.state === 'claimed' ? ' ok' : '') }, t(STATES[i.state] || i.state)),
      i.claimed_by ? h('a', { class: 'btn ghost', href: '#/rencontre?to=' + i.claimed_by }, t('Et maintenant ?')) : null,
      isOpen(i) ? h('button', { type: 'button', class: 'ghost', onclick: async ev => { ev.target.disabled = true; try { await api('/api/v1/invites/' + i.token, { method: 'DELETE' }); K.toast(t('Lien retiré'), 1); again(); } catch (e) { K.toast(e.message); ev.target.disabled = false; } } }, t('Retirer')) : null))));
  }
  draw();
  root.replaceChildren(top,
    h('section', { class: 'card wide' }, h('div', { class: 'iv-h' }, h('h2', {}, t('Ils sont sur vos photos')),
      K.tip(t('Choisissez une personne : votre station prépare un lien vers toutes les photos où elle figure, et vous l\'envoyez par SMS, WhatsApp ou email.'),
        t('Elle ouvre le lien, crée son MULTIPASS ici ou sur la station de son choix, et ses photos se rangent chez elle. Vous devenez proches.'))),
      people.length ? seen : h('p', { class: 'muted' }, t('Personne à inviter pour l\'instant : nommez des visages, et ceux qui n\'ont pas de MULTIPASS apparaîtront ici.'), ' ', h('a', { href: '#/people/tri' }, t('Trier les visages'))),
      h('p', { class: 'ck-acts' }, h('a', { class: 'btn ghost', href: '#/rencontre?nouveau=1' }, '🤝 ', t('Inviter quelqu\'un sans photo')))),
    sent);
  const c = qs?.get?.('c');
  if (c) {
    const p = book.contacts.find(x => x.path === c);
    if (p && !p.pubkey) await send(p); else top.replaceChildren(h('p', { class: 'err', role: 'alert' }, p ? t('Cette personne a déjà un MULTIPASS.') : t('Fiche introuvable dans votre carnet.')));
  }
}
