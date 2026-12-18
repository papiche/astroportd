'use strict';
// Coque de navigation, pilotée par la table des routes : onglets de l'espace courant, sous-onglets, retour, interrupteur
// Mon espace ⇄ Ma station (Capitaine), pastille « Aide », solde en Ẑen, pli des sections et bouton de l'assistant.
import { TABS, SEG_ICONS, segments, parentOf, titleOf } from '/ui/m-routes.js';
import { folds } from '/ui/m-fold.js';

export default function shell(K, me) {
  const { h, t } = K;
  const nav = document.querySelector('header nav'), tools = document.querySelector('.tools');
  let space = null, bar = null, fab = null, sw = null;
  // Toute carte titrée se plie d'un geste sur son titre ; l'état est retenu par écran et par titre (m-fold.js).
  folds(document.getElementById('main'));

  const tabs = sp => {
    nav.replaceChildren(...TABS[sp].map(([id, icon, label, to]) => h('a', { href: '#' + to, 'data-r': id }, h('span', { class: 'ic', 'aria-hidden': 'true' }, icon), h('span', { class: 'lb' }, t(label)))));
    nav.setAttribute('aria-label', sp === 'station' ? t('Ma station') : t('Mon espace'));
    document.documentElement.dataset.space = sp;
  };
  const switcher = sp => {
    if (!me.captain) return;
    if (!sw) { sw = h('a', { class: 'space-sw' }); tools.prepend(sw); }
    sw.href = sp === 'station' ? '#/' : help ? '#/services' : '#/cockpit';
    sw.textContent = sp === 'station' ? '🏠 ' + t('Mon espace') : '🛰️ ' + t('Ma station');
    sw.title = sp === 'station' ? t('Retour à mon espace') : t('Gérer la station');
    if (help) sw.append(help);
  };
  // Demandes d'aide d'un Capitaine ami : pastille sur l'interrupteur.
  let help = null;
  const poll = () => K.api('/api/v1/station/admin/assist').then(v => {
    const n = v.incoming.filter(r => r.status === 'pending').length;
    if (!n) { help?.remove(); help = null; if (sw && space !== 'station') sw.href = '#/cockpit'; return; }
    if (!help) { help = h('span', { class: 'ch-badge' }); sw?.append(help); }
    // Une demande d'aide attend : l'interrupteur mène droit à l'écran où l'on y répond.
    if (sw && space !== 'station') sw.href = '#/services';
    help.textContent = n; help.title = t('{0} demande(s) d\'aide en attente', n);
  }, () => {});
  if (me.captain) { poll(); setInterval(poll, 30000); }

  // Solde en Ẑen du membre, discret dans l'en-tête ; un clic ouvre Mes Ẑen sur l'historique des virements. Centimes entiers, mis en forme sans flottant.
  // Autres monnaies du membre (comptes dans les UPlanet Ẑen de la station, portefeuilles offerts) : relues rarement ; la
  // pastille « +N » dit qu'il y a autre chose que ce solde.
  let others = [], purse = null, last = null;
  const paintPurse = () => {
    const c = last?.balance?.zen_cents;
    if (c == null) { purse?.remove(); purse = null; return; }
    if (!purse) { purse = h('a', { class: 'zen-in' }); tools.prepend(purse); }
    const n = others.length, names = others.map(o => o.symbol || o.currency || 'Ẑ').join(', ');
    purse.href = n ? '#/money' : '#/money?h=1';
    purse.textContent = K.cur(`${K.zen(c)} Ẑ`) + (n ? ` +${n}` : '');
    purse.title = (n ? t('Mes monnaies : {0}', `Ẑ, ${names}`) : t('Voir l’historique des virements')) + (last.balance.stale ? ' · ' + t('Dernier solde connu : le réseau est lent.') : '');
    purse.setAttribute('aria-label', K.cur(`${t('Mes Ẑen')} : ${K.zen(c)} Ẑen`) + (n ? ` ; ${t('Mes monnaies : {0}', names)}` : ''));
  };
  const balance = () => K.api('/api/v1/dashboard').then(d => { last = d; paintPurse(); }, () => {});
  const lookOthers = () => K.api('/api/v1/me/wallets').then(w => { others = w.wallets || []; paintPurse(); }, () => {});
  balance(); setInterval(balance, 120000); lookOthers(); setInterval(lookOthers, 300000);

  // Une seule case de recherche pour tout le uCloud, sous les sous-onglets de Fichiers (Dossiers, Photos, Médiathèque) ; son
  // texte grisé ne promet que ce que la station sait chercher (le serveur le dit).
  let hintP = null;
  const finder = res => {
    if (res.tab !== 'files') return null;
    const onFind = res.route.path === '/find', qs = new URLSearchParams(onFind ? location.hash.split('?')[1] || '' : '');
    const q = h('input', { type: 'search', value: qs.get('q') || '', placeholder: t('Chercher dans mes fichiers…'), 'aria-label': t('Chercher dans mes fichiers'), maxlength: 256, autocomplete: 'off', enterkeyhint: 'search' });
    hintP ??= K.api('/api/v1/me/reading').then(r => {
      const text = r.state === 'local' || r.state === 'friend', image = r.state !== 'blocked' && (r.local || []).includes('vision');
      return text && image ? t('Nom, texte d’un document, ce que montre la photo, Léa, Lyon, 2024…') : text ? t('Nom, texte d’un document, Léa, Lyon, 2024…') : image ? t('Nom, ce que montre la photo, Léa, Lyon, 2024…') : t('Nom, description, Léa, Lyon, 2024…');
    }, () => null);
    hintP.then(p => { if (p) q.placeholder = p; });
    return h('form', { class: 'find', role: 'search', onsubmit: ev => { ev.preventDefault(); const v = q.value.trim(); if (!v) return; qs.set('q', v); location.hash = '#/find?' + qs; } },
      q, h('button', { 'aria-label': t('Chercher'), title: t('Chercher') }, '🔍'));
  };
  // UPlanet de la station dont le Capitaine tient la barre (ORIGIN d'abord), demandées une fois.
  let planes = null;
  const held = () => (planes ??= K.api('/api/v1/station/planes').then(r => {
    const mine = (me.email || '').toLowerCase();
    return r.planes.filter(p => p.here || (p.served && (p.captain || '').toLowerCase() === mine)).sort((a, b) => b.here - a.here);
  }, () => []));
  // Économie se règle UPlanet par UPlanet : le choix se fait au-dessus de ses sous-onglets (Caisse, Coopérative, Île Ğ1), qui
  // gardent l'UPlanet choisie (`?plane=`) ; ORIGIN, l'UPlanet de cette adresse, n'en a pas besoin.
  const planeOf = res => (res.space === 'station' && res.tab === 'eco' ? (q => q.get('plane') || q.get('p'))(new URLSearchParams(location.hash.split('?')[1] || '')) : null);
  const picker = (res, row) => {
    if (!me.captain || res.space !== 'station' || res.tab !== 'eco') return;
    const cur = planeOf(res);
    held().then(list => {
      if (list.length < 2 || bar !== row) return;
      const label = p => { const l = (p.here ? K.look() : p.look) || {}; return K.coin({ ...l, origin: p.origin, name: l.name || p.name }); };
      const sel = h('select', { id: 'plane', onchange: () => { location.hash = '#' + res.route.path + (list.find(p => p.name === sel.value)?.here ? '' : '?plane=' + encodeURIComponent(sel.value)); } },
        list.map(p => h('option', { value: p.name, selected: cur ? p.name === cur : p.here }, label(p))));
      row.prepend(h('label', { class: 'pick' }, h('span', {}, t('UPlanet')), sel));
    });
  };
  // Barre sous l'en-tête : retour (écran enfant) ou sous-onglets (écrans frères), et la recherche dans Fichiers.
  const strip = res => {
    const back = parentOf(res), segs = segments(res, me), plane = planeOf(res), keep = plane ? '?plane=' + encodeURIComponent(plane) : '';
    bar?.remove(); bar = null;
    let nav = null;
    if (back) nav = h('nav', { class: 'segs back', 'aria-label': t('Retour') }, h('a', { href: '#' + back.path }, '← ' + t(back.title)), h('strong', {}, t(titleOf(res))));
    else if (segs.length) nav = h('nav', { class: 'segs', 'aria-label': t('Rubrique') }, segs.map(s => h('a', { href: '#' + s.path + keep, 'aria-current': s.path === res.route.path ? 'page' : null }, (SEG_ICONS[s.path] ? SEG_ICONS[s.path] + ' ' : '') + t(s.label))));
    const f = finder(res);
    if (nav || f) document.getElementById('main').before(bar = h('div', { class: 'strip' }, nav, f));
    if (bar) picker(res, bar);
    // Sur téléphone, les sous-onglets défilent : l'actif est amené au centre, et un fondu dit de quel côté il en reste.
    const cur = nav?.querySelector('[aria-current]');
    if (cur && nav.scrollWidth > nav.clientWidth) {
      const edge = () => { nav.classList.toggle('more-r', nav.scrollLeft + nav.clientWidth < nav.scrollWidth - 4); nav.classList.toggle('more-l', nav.scrollLeft > 4); };
      nav.scrollLeft = cur.offsetLeft - (nav.clientWidth - cur.offsetWidth) / 2; edge(); nav.addEventListener('scroll', edge, { passive: true });
    }
  };
  const assistant = res => {
    fab?.remove(); fab = null;
    // ✨ : le parcours du membre (s'installer, se rencontrer, aller plus loin) ; BRO est dans Conversations.
    if (res.space === 'me' && !['/parcours', '/bro'].includes(res.route.path)) document.body.append(fab = h('a', { class: 'fab', href: '#/parcours', 'aria-label': t('Mon parcours'), title: t('Mon parcours') }, '✨'));
  };

  return {
    update(res) {
      if (space !== res.space) { space = res.space; tabs(space); switcher(space); }
      nav.querySelectorAll('a').forEach(a => (a.dataset.r === res.tab ? a.setAttribute('aria-current', 'page') : a.removeAttribute('aria-current')));
      strip(res); assistant(res);
      document.title = `${t(titleOf(res))} · Astroport`;
    },
  };
}
