'use strict';
// Mon parcours (#/parcours, ouvert par ✨ partout dans l'espace du membre) : trois étapes, cochées d'après l'état réel —
// s'installer, se rencontrer (face à face : proche, dossier commun et photo, message, visio, gardien sur un autre Astroport),
// aller plus loin. L'Accueil n'en montre que la prochaine étape (journey()). BRO reste dans Conversations.
const firsts = id => { try { if (typeof localStorage === 'undefined') return false; return Object.keys(localStorage).some(k => k.startsWith('firsts:') && JSON.parse(localStorage.getItem(k) || '[]').includes(id)); } catch { return false; } };
const installed = () => typeof matchMedia === 'function' && matchMedia('(display-mode: standalone)').matches || globalThis.navigator?.standalone === true;

/** Le téléphone : coché seulement quand un appareil « compte complet » (fichiers, contacts, agenda) a joint la station.
 * Un jeton jamais servi, ou un appareil limité à un dossier, ne déclare pas contacts et agenda synchronisés. */
export function phone(devices) {
  const list = devices?.devices || [], full = list.filter(d => d.root === '/');
  if (full.some(d => d.last_used)) return { done: true, why: '' };
  if (full.length) return { done: false, why: 'Jeton créé : saisissez-le dans le téléphone, l\'étape se coche à son premier contact.' };
  if (list.some(d => d.last_used)) return { done: false, why: 'Un dossier est déjà relié : ajoutez le compte complet pour les contacts et l\'agenda.' };
  return { done: false, why: 'Photos, contacts et agenda quittent Google et Apple pour votre station.' };
}

/** Les trois étapes : `[[titre, [{ icon, done, title, why, href? , app? }]]]`. Toute donnée absente (null) = pas faite. */
export function journey({ dash, faces, friends, backup, me, devices, reading, ensemble, invites } = {}) {
  // Déjà un proche : la suite s'ouvre sur sa fiche, jamais sur « Mon code » (on ne se rencontre pas deux fois).
  const near = friends?.friends || [], meet = near.length === 1 ? '#/rencontre?to=' + near[0].hex : near.length ? '#/rencontre?avec=1' : '#/rencontre';
  const files = dash?.sovereignty?.encrypted_files || 0;
  return [
    ['S\'installer', [
      { icon: '📲', done: installed(), title: 'Installer l\'application', why: 'Une icône sur votre écran d\'accueil, comme une vraie application.', app: true },
      { icon: '🖼️', done: files > 0, title: 'Envoyer vos premières photos', why: 'Elles sont chiffrées avant de quitter votre appareil.', href: '#/cloud' },
      { icon: '📱', ...phone(devices), title: 'Synchroniser votre smartphone', href: '#/devices' }]],
    ['Se rencontrer', [
      { icon: '🤝', done: near.length > 0, title: 'Rencontrer un proche', why: 'Montrez-vous vos codes : vous voilà amis, chacun dans le carnet de l\'autre.', href: '#/rencontre' },
      { icon: '💌', done: (invites?.invites || []).some(i => i.state === 'claimed'), title: 'Envoyer ses photos à un proche', why: 'Il reçoit un lien, crée son MULTIPASS et retrouve chez lui les photos où il figure.', href: '#/inviter' },
      { icon: '📸', done: (ensemble?.entries || []).length > 0, title: 'Notre photo, notre dossier', why: 'Un dossier commun : ce que l\'un y dépose arrive chez l\'autre.', href: meet },
      { icon: '💬', done: firsts('chat'), title: 'Un premier message', why: 'Vos conversations restent entre vous et vos stations.', href: '#/chat' },
      { icon: '📹', done: firsts('call'), title: 'Essayer la visio', why: 'D\'un téléphone à l\'autre, sans passer par un géant du web.', href: meet },
      { icon: '🛡️', done: (backup?.guardians || []).some(g => !g.same_station), title: 'Un gardien sur un autre Astroport', why: 'Si votre station tombe, votre compte et vos fichiers sont retrouvés.', href: '#/backup' }]],
    ['Aller plus loin', [
      ...(faces?.enabled ? [{ icon: '🫂', done: (faces.people || []).length > 0, title: 'Reconnaître un visage', why: 'Nommez une personne : ses photos se rangent toutes seules.', href: '#/people' }] : []),
      { icon: '🤖', done: !!me?.ai, title: 'Brancher un assistant', why: 'BRO répond avec l\'IA de votre station ou la vôtre ; il dit où part chaque message.', href: '#/devices?card=ai' },
      ...(reading?.state ? [{ icon: '🔎', done: reading.state === 'local' || reading.state === 'friend', title: 'Rendre vos documents cherchables', why: 'Retrouvez une photo ou un papier par le texte qu\'il contient.', href: '#/devices?card=reading' }] : [])]],
  ];
}

/** Tout ce qu'il faut pour cocher le parcours (appels en échec = null). */
export async function load(K) {
  const soft = p => K.api(p).catch(() => null);
  const [me, dash, faces, friends, backup, devices, reading, ensemble, invites] = await Promise.all([K.api('/api/v1/me'), soft('/api/v1/dashboard'), soft('/api/v1/faces'), soft('/api/v1/friends'), soft('/api/v1/backup'), soft('/api/v1/devices'), soft('/api/v1/me/reading'), soft('/api/v1/ucloud/list?path=%2FEnsemble'), soft('/api/v1/invites')]);
  return { me, dash, faces, friends, backup, devices, reading, ensemble, invites };
}

export default async function parcours(root, K) {
  const { h, t } = K;
  const css = h('link', { rel: 'stylesheet', href: '/ui/m-home.css' }); document.head.append(css); K.cleanup(() => css.remove());
  const d = await load(K), st = journey(d), all = st.flatMap(x => x[1]), done = all.filter(x => x.done).length;
  // Installer : le navigateur le propose lui-même ; on dit seulement où toucher.
  const how = () => h('details', { class: 'jr-how' }, h('summary', {}, t('Comment ?')),
    h('p', {}, '🤖 ', t('Android : menu ⋮ du navigateur › « Installer l\'application » (ou « Ajouter à l\'écran d\'accueil »).')),
    h('p', {}, '🍏 ', t('iPhone : bouton Partager › « Sur l\'écran d\'accueil ».')));
  const item = x => h('li', { class: x.done ? 'done' : '' }, h('span', { class: 'jr-ico', 'aria-hidden': 'true' }, x.done ? '✅' : x.icon),
    h('div', {}, x.done || !x.href ? h('strong', {}, t(x.title)) : h('a', { href: x.href }, h('strong', {}, t(x.title))), x.done ? null : h('p', { class: 'muted' }, t(x.why)), x.app && !x.done ? how() : null));
  root.replaceChildren(
    h('section', { class: 'hm-hero' }, h('h2', {}, done === all.length ? '🎉 ' + t('Vous êtes chez vous') : '✨ ' + t('Mon parcours')),
      h('progress', { max: all.length, value: done, 'aria-label': t('Étapes terminées') }), h('p', { class: 'muted' }, t('{0} sur {1}', done, all.length))),
    ...st.map(([title, list]) => { const left = list.filter(x => !x.done).length;
      return h('section', { class: 'card' }, h('h2', {}, t(title), h('small', { class: 'muted' }, left ? ` · ${list.length - left}/${list.length}` : ' · ✓')), h('ul', { class: 'hm-steps' }, list.map(item))); }),
    d.me?.ai ? h('p', { class: 'pay-acts' }, h('a', { class: 'ck-btn', href: '#/bro' }, '🤖 ', t('Demander à BRO'))) : '');
}
