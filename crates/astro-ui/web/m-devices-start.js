'use strict';
// Moi › Appareils › « 📲 Connecter mon appareil » : l'assistant de départ (mode « starter »). Il choisit la plateforme d'après
// le navigateur, crée un jeton « compte complet » pour CET appareil (fichiers, contacts, agenda, sauf le coffre ; révocable seul,
// sans toucher au jeton principal), dit quelle application libre installer et quoi taper, puis guette le premier contact.
// Le membre n'a jamais à connaître les mots WebDAV, CardDAV ou CalDAV. Aucun jeton dans une adresse : il se colle.
// Masquable : `localStorage['dv-start']` = 'off' | 'on' ; sans choix, il se montre tant qu'aucun appareil n'est branché.
const GUIDE = 'https://papiche.github.io/astroportd/APPAREILS.html';
const KEY = 'dv-start';
const DAVX = { fdroid: 'https://f-droid.org/packages/at.bitfire.davdroid/', play: 'https://play.google.com/store/apps/details?id=at.bitfire.davdroid' };
const TB = 'https://www.thunderbird.net/', CYBERDUCK = 'https://cyberduck.io/', RCLONE = 'https://rclone.org/';

// Plateforme du navigateur qui affiche la page (un iPad récent se dit « Macintosh » mais a un écran tactile).
export const platformOf = (ua = navigator.userAgent, touch = navigator.maxTouchPoints || 0) =>
  /Android/i.test(ua) ? 'android' : /iPhone|iPad|iPod/i.test(ua) || (/Macintosh/.test(ua) && touch > 1) ? 'ios' : /Windows/i.test(ua) ? 'windows' : /Macintosh|Mac OS X/.test(ua) ? 'mac' : 'linux';

export const starterWanted = devices => { try { const v = localStorage.getItem(KEY); return v ? v === 'on' : !devices; } catch { return !devices; } };
export const setStarter = on => { try { localStorage.setItem(KEY, on ? 'on' : 'off'); } catch { /* préférence non conservée */ } };

export default function starter(K, { davUrl, login, refresh, onHide }) {
  const { h, t } = K;
  const host = location.host, PL = { android: '🤖 Android', ios: '🍎 iPhone / iPad', linux: '🐧 Linux', windows: '🪟 Windows', mac: '🍏 Mac' };
  let pf = platformOf(), made = null, watch = 0;
  const code = v => h('code', {}, v);
  const copy = (text, what) => h('button', { class: 'ghost', type: 'button', onclick: () => navigator.clipboard?.writeText(text).then(() => K.toast(t('{0} copié', what), 1), e => K.toast(e.message)) }, t('Copier'));
  const app = (href, label) => h('a', { class: 'btn ghost', href, target: '_blank', rel: 'noopener' }, label);
  // Profil Apple (contacts + agenda) servi par la station, sans secret : iOS demande le mot de passe (le jeton) à l'installation.
  const profile = () => h('a', { class: 'btn', href: '/api/v1/devices/apple.mobileconfig?login=' + encodeURIComponent(login) }, '⬇ ' + t('Installer le profil'));
  const ol = (...li) => h('ol', { class: 'dv-steps' }, li.map(x => h('li', {}, ...[x].flat())));

  // ── 1. Le jeton de cet appareil ──
  const name = h('input', { id: 'dv-s-name', maxlength: 60 }), tokenOut = h('div');
  const create = h('button', { type: 'button', onclick: async ev => {
    ev.target.disabled = true;
    try {
      made = await K.api('/api/v1/devices', { method: 'POST', body: { label: name.value.trim() || PL[pf].slice(3), mode: 'account' } });
      const inp = h('input', { value: made.token, readOnly: true, 'aria-label': t('Jeton'), class: 'ac-token', onfocus: () => inp.select() });
      tokenOut.replaceChildren(h('p', { class: 'warn', role: 'note' }, t('Copiez-le maintenant : il ne sera plus jamais affiché.')), h('p', {}, inp, ' ', copy(made.token, t('jeton'))));
      K.toast(t('Appareil ajouté'), 1); refresh(); paint(); watchFirst();
    } catch (e) { K.toast(e.message); ev.target.disabled = false; }
  } }, '🔑 ' + t('Créer le jeton de cet appareil'));

  // ── 4. Le premier contact : l'appareil s'est-il servi de son jeton ? ──
  const seen = h('p', { role: 'status', class: 'muted' }, t('Le jeton créé, cette étape se coche toute seule au premier contact de l’appareil.'));
  async function watchFirst() {
    const id = made?.id, me = ++watch;
    seen.textContent = '⏳ ' + t('En attente du premier contact de l’appareil…');
    for (let i = 0; i < 120 && me === watch && seen.isConnected; i++) {
      await new Promise(r => setTimeout(r, 5000));
      try {
        const d = (await K.api('/api/v1/devices')).devices.find(x => x.id === id);
        if (!d) { seen.textContent = t('Cet appareil a été révoqué.'); return; }
        if (d.last_used) { seen.textContent = '✅ ' + t('Connecté : « {0} » a joint votre station {1}.', d.label, K.when(d.last_used)); seen.className = 'ok'; paint(); refresh(); return; }
      } catch { /* réseau lent : on réessaie */ }
    }
  }

  // ── 2 et 3 : quoi installer, quoi taper, selon la plateforme ──
  const vals = () => h('dl', { class: 'dv-vals' },
    h('dt', {}, t('Adresse')), h('dd', {}, code(davUrl), ' ', copy(davUrl, t('adresse'))),
    h('dt', {}, t('Identifiant')), h('dd', {}, code(login), ' ', copy(login, t('Identifiant'))),
    h('dt', {}, t('Mot de passe')), h('dd', {}, made ? t('le jeton créé à l’étape 1') : h('span', { class: 'muted' }, t('créez d’abord le jeton (étape 1)'))));
  const GUIDES = {
    android: () => [
      [t('Installez DAVx⁵, libre et gratuit.'), ' ', app(DAVX.fdroid, 'F-Droid'), ' ', app(DAVX.play, 'Play Store')],
      [t('Dans DAVx⁵ : ＋, puis « Connexion avec une URL et un nom d’utilisateur ». Collez l’adresse, l’identifiant et le jeton.'), ' ',
        h('a', { class: 'btn ghost', href: `davx5://${encodeURIComponent(login)}@${host}/dav/` }, '↗ ' + t('Ouvrir dans DAVx⁵'))],
      t('Cochez « Contacts » et l’agenda : ils vont et viennent entre le téléphone et la station.'),
      t('Vos fichiers : DAVx⁵ › ☰ › « Montages WebDAV » › ＋, même adresse, nommez-le « uCloud ». Il apparaît dans l’application Fichiers.')],
    ios: () => [
      [t('Contacts et agenda d’un coup : touchez « Installer le profil », Safari le télécharge.'), ' ', profile()],
      t('Réglages › « Profil téléchargé » › Installer. Quand le mot de passe est demandé, collez le jeton (étape 1).'),
      [h('details', { class: 'fold' }, h('summary', {}, t('Sans profil, à la main')),
        h('p', {}, t('Contacts : Réglages › Contacts › Comptes › Ajouter un compte › Autre › « Ajouter un compte CardDAV ».')),
        h('p', {}, t('Serveur : {0} ; utilisateur : votre identifiant ; mot de passe : le jeton.', host), ' ', copy(host, t('serveur'))),
        h('p', {}, t('Agenda : même chemin dans Réglages › Calendrier, « Ajouter un compte CalDAV », mêmes réponses.')))],
      t('Fichiers : l’app Fichiers ne sait pas les ouvrir ; utilisez « Documents » (Readdle) ou « FE File Explorer », ou ajoutez cette page à l’écran d’accueil.')],
    linux: () => [
      [t('Fichiers : dans le gestionnaire de fichiers (Nautilus, Nemo), Ctrl+L puis l’adresse ci-contre ; identifiant et jeton. Ctrl+D la garde en favori.'), ' ', code(`davs://${host}/dav/`), ' ', copy(`davs://${host}/dav/`, t('adresse'))],
      t('Dolphin (KDE) : même geste avec webdavs:// au lieu de davs://.'),
      [t('Contacts et agenda : Thunderbird › Nouveau carnet d’adresses › CardDAV, puis Nouvel agenda › Sur le réseau, avec l’adresse ci-dessous.'), ' ', app(TB, 'Thunderbird')]],
    windows: () => [
      t('Fichiers : Explorateur › Ce PC › « Ajouter un emplacement réseau », l’adresse ci-dessous, puis l’identifiant et le jeton.'),
      [t('Ou Cyberduck, libre : nouvelle connexion « WebDAV (HTTPS) ».'), ' ', app(CYBERDUCK, 'Cyberduck')],
      [t('Contacts et agenda : Thunderbird › Nouveau carnet d’adresses › CardDAV, puis Nouvel agenda › Sur le réseau.'), ' ', app(TB, 'Thunderbird')]],
    mac: () => [
      t('Fichiers : Finder › Aller › « Se connecter au serveur » (⌘K), l’adresse ci-dessous, puis l’identifiant et le jeton.'),
      [t('Contacts et agenda d’un coup : « Installer le profil », puis Réglages Système › Profils (ou Confidentialité et sécurité › Profils) › Installer ; le mot de passe est le jeton.'), ' ', profile()],
      t('Contacts et agenda : Réglages Système › Comptes Internet › « Ajouter un autre compte » › CardDAV, puis CalDAV ; type « Manuel », serveur : {0}.', host),
      [t('Ou Thunderbird pour les deux.'), ' ', app(TB, 'Thunderbird')]],
  };
  // Hors connexion (ordinateurs) : une copie locale synchronisée des dossiers importants, pour les lieux à réseau intermittent.
  const offline = () => (['linux', 'windows', 'mac'].includes(pf) ? h('details', { class: 'fold' }, h('summary', {}, '🔄 ' + t('Garder une copie hors connexion (facultatif)')),
    h('p', {}, t('rclone, libre, garde un dossier de votre ordinateur synchronisé avec le uCloud, dans les deux sens.'), ' ', app(RCLONE, 'rclone')),
    h('p', { class: 'muted' }, t('Le pas à pas (et la conduite à tenir en cas de conflit) est dans le guide.'), ' ', h('a', { href: GUIDE + '#hors-connexion', target: '_blank', rel: 'noopener' }, '📖 ' + t('Guide')))) : '');

  const chips = h('div', { class: 'bar', role: 'group', 'aria-label': t('Mon appareil') });
  const body = h('div');
  const section = h('section', { class: 'card wide dv-start' });
  function paint() {
    chips.replaceChildren(...Object.entries(PL).map(([k, l]) => h('button', { type: 'button', class: 'ghost', 'aria-pressed': String(k === pf), onclick: () => { pf = k; paint(); } }, l)));
    if (!name.value) name.placeholder = t('Mon {0}', PL[pf].slice(3));
    const step = (n, title, done, ...x) => h('div', { class: 'dv-step' + (done ? ' done' : '') }, h('h3', {}, h('span', { class: 'dv-n', 'aria-hidden': 'true' }, done ? '✓' : String(n)), ' ', title), ...x);
    body.replaceChildren(
      step(1, t('Un jeton pour cet appareil'), !!made, made ? '' : h('p', { class: 'muted' }, t('Il ouvre vos fichiers, vos contacts et votre agenda, jamais votre coffre ; vous le révoquez seul, d’un geste.')),
        made ? '' : h('p', {}, h('label', { for: 'dv-s-name' }, t('Nom de l’appareil')), ' ', name, ' ', create), tokenOut),
      step(2, t('L’application et les réglages'), false, ol(...GUIDES[pf]()), vals()),
      step(3, t('Vérifier'), seen.className === 'ok', seen),
      offline());
  }
  section.append(head(), chips, body,
    h('p', { class: 'muted dv-foot' }, h('a', { href: GUIDE, target: '_blank', rel: 'noopener' }, '📖 ' + t('Guide pas à pas avec images')), ' · ',
      h('button', { type: 'button', class: 'ghost', onclick: () => { setStarter(false); watch++; onHide(); } }, t('Masquer l’assistant'))));
  function head() {
    return K.head('📲 ' + t('Connecter mon appareil'), t('Trois étapes, environ deux minutes : un jeton pour l’appareil, l’application et ses réglages, puis la vérification.'),
      t('Une seule application libre par appareil suffit : DAVx⁵ sur Android ; les réglages de l’iPhone ; Thunderbird et le gestionnaire de fichiers sur ordinateur. Chaque appareil a son propre jeton, que vous révoquez dans la liste des appareils sans toucher aux autres.'));
  }
  paint();
  return section;
}
