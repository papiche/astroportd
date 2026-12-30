'use strict';
// Synchronisation du carnet avec un téléphone (CardDAV) et lien avec vos photos et vos MULTIPASS (inviter : m-invite.js). Une fiche reliée à un MULTIPASS
// (clé Nostr dans la fiche, ou email d'un compte de cette station) donne sa clé aux visages du même nom : leurs photos
// se partagent alors toutes seules si vous êtes Proches l'un de l'autre.

export default async function sync(root, K) {
  const { h, t } = K, api = (p, body) => K.api('/api/v1/contacts' + p, body ? { method: 'POST', body } : undefined);
  root.replaceChildren(h('p', { class: 'muted' }, 'Chargement…'));
  const v = await api('');
  const redraw = () => sync(root, K);
  const act = (fn, done) => async ev => { ev.target.disabled = true; try { const r = await fn(); K.toast(t(done, r.linked ?? ''), 1); redraw(); } catch (e) { K.toast(e.message); ev.target.disabled = false; } };

  const phone = h('section', { class: 'card wide' }, h('h2', {}, 'Synchroniser avec mon téléphone'),
    h('p', { class: 'muted' }, 'Android : DAVx⁵ → Ajouter un compte → URL et identifiant. iPhone : Réglages → Contacts → Comptes → Autre → CardDAV. Le mot de passe est votre jeton (voir Mon compte).'),
    h('dl', {}, h('dt', {}, 'Serveur'), h('dd', {}, h('code', {}, v.carddav.server)), h('dt', {}, 'Identifiant'), h('dd', {}, h('code', {}, v.carddav.login))),
    h('p', {}, h('button', { class: 'ghost', onclick: act(() => api('/sync', {}), 'Carnet relu') }, 'Relire le carnet')));

  const state = c => c.pubkey ? [h('span', { class: 'pill ok' }, c.via === 'email' ? 'MULTIPASS de la station' : 'Clé Nostr'), ' ', c.friends ? 'Proches réciproques' : h('span', { class: 'muted' }, 'pas encore Proches')] : h('span', { class: 'muted' }, 'sans lien');
  const rows = v.contacts.map(c => {
    const target = h('input', { placeholder: 'email du MULTIPASS ou npub…', 'aria-label': 'email du MULTIPASS ou npub…', autocomplete: 'off' });
    return h('tr', {}, h('td', {}, h('strong', {}, c.name), c.warning ? h('div', { class: 'err' }, c.warning) : null, h('div', { class: 'muted' }, c.emails.join(', '))), h('td', {}, state(c)),
      h('td', {}, c.faces ? `${c.faces} (${c.faces_linked})` : '—'),
      h('td', {}, target, ' ', h('button', { class: 'ghost', onclick: act(() => api('/link', { path: c.path, target: target.value.trim() }), 'Fiche reliée') }, 'Relier'),
        c.pubkey && c.via === 'vcard' ? [' ', h('button', { class: 'ghost', onclick: act(() => api('/link', { path: c.path, target: null }), 'Fiche déliée') }, 'Délier')] : null));
  });
  const book = h('section', { class: 'card wide' }, h('h2', {}, 'Carnet d\'adresses ', h('small', {}, String(v.contacts.length))),
    v.contacts.length ? h('table', {}, h('thead', {}, h('tr', {}, ['Contact', 'Lien MULTIPASS', 'Visages (reliés)', 'Relier'].map(x => h('th', { scope: 'col' }, x)))), h('tbody', {}, rows))
      : h('p', { class: 'muted' }, 'Aucune fiche. Ajoutez des contacts depuis votre téléphone, ou créez-les ci-dessous à partir de vos photos.'));

  const people = v.people_without_contact.length ? h('section', { class: 'card wide' }, h('h2', {}, 'Personnes reconnues sans fiche'),
    h('ul', {}, v.people_without_contact.map(p => h('li', {}, h('strong', {}, p.name), ` — ${p.faces} `, 'visages', ' ', h('button', { class: 'ghost', onclick: act(() => api('/from-person', { name: p.name }), 'Fiche créée') }, 'Créer la fiche'))))) : null;

  root.replaceChildren(h('h2', {}, t('Synchroniser mon téléphone')), h('div', { class: 'grid' }, phone, book, people));
}
