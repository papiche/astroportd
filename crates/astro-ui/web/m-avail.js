'use strict';
// « Ma disponibilité » : un seul panneau, le même dans Moi › Compte et en tête de Proches › Accueillir. Trois publics, trois
// choix indépendants (on ne déduit jamais l'un de l'autre) : mes amis réciproques (visio : ils voient si je suis là),
// les visiteurs de la station (« 🙋 Un coup de main ? » des pages publiques), mon site (sa bulle). Plus, sur CET appareil, la
// permission de notifier un appel. Un choix ne change qu'une fois confirmé par la station ; une lecture en échec dit « état
// inconnu » avec « Réessayer », au lieu de cacher la rubrique (on la croirait coupée).
// `onChange` (facultatif) : appelé après un changement confirmé (Accueillir recharge sa file d'attente).

export default function avail(K, { onChange } = {}) {
  const { h, t } = K;
  if (!document.querySelector('link[href="/ui/m-avail.css"]')) document.head.append(h('link', { rel: 'stylesheet', href: '/ui/m-avail.css' }));
  const say = h('p', { class: 'sr-only', role: 'status', 'aria-live': 'polite' });
  const row = (id, label, help) => {
    const box = h('input', { type: 'checkbox', id, disabled: true });
    const note = h('small', { class: 'muted' }, help);
    return { box, note, el: h('div', { class: 'av-row' }, h('label', { for: id }, box, ' ', h('span', {}, label)), note) };
  };
  const friends = row('av-friends', t('Être joignable en visio'), t('Mes amis réciproques voient si je suis là ou en appel, quand une page Astroport est ouverte. Rien n’est gardé.'));
  const visitors = row('av-visitors', t('Accueillir les visiteurs de la station'), t('Ils me demandent un coup de main en direct ; je les vois dans Proches › Accueillir.'));
  const site = row('av-site', t('Ouvrir la bulle de mon site'), t('Les visiteurs de mon site m’écrivent, à moi seul ; sinon ils me laissent un mot.'));
  const who = h('p', { class: 'muted av-who' });
  const device = h('div', { class: 'av-device' });
  const summary = h('p', { class: 'av-sum', role: 'status' });

  // Un choix : la case reste grisée pendant l'envoi ; en cas d'échec elle revient à l'état confirmé.
  const bind = (r, send, on, off) => {
    r.box.onchange = async () => {
      const want = r.box.checked; r.box.disabled = true;
      try { await send(want); say.textContent = want ? on : off; K.toast(want ? on : off, 1); onChange?.(); }
      catch (e) { r.box.checked = !want; K.toast(e.message); }
      r.box.disabled = false; sum();
    };
  };
  bind(friends, on => K.api('/api/v1/presence', { method: 'POST', body: { reachable: on } }), t('Vos amis voient quand vous êtes là'), t('Vos amis ne voient plus si vous êtes là'));
  bind(visitors, on => K.api('/api/v1/hello/available', { method: 'POST', body: { on } }), t('Vous êtes disponible pour accueillir.'), t('Vous n’accueillez plus de nouveaux visiteurs.'));
  bind(site, on => K.api('/api/v1/hello/site', { method: 'POST', body: { on } }), t('La bulle est ouverte sur votre site.'), t('La bulle est fermée sur votre site.'));

  // Résumé d'une ligne, en tête : ce qui est ouvert, à qui.
  function sum() {
    const s = [friends.box.dataset.unknown ? t('visio : état inconnu') : friends.box.checked ? t('joignable par mes amis') : t('visio fermée'),
      visitors.box.dataset.unknown ? t('accueil : état inconnu') : visitors.box.checked ? t('accueil ouvert') : t('accueil fermé'),
      site.box.dataset.unknown ? '' : site.box.checked ? t('bulle du site ouverte') : t('bulle du site fermée')].filter(Boolean);
    summary.textContent = s.join(' · ');
  }
  const unknown = (rows, retry) => rows.forEach(r => {
    r.box.dataset.unknown = '1'; r.box.disabled = true;
    r.note.replaceChildren(t('État inconnu (station injoignable).'), ' ', h('button', { type: 'button', class: 'link', onclick: retry }, t('Réessayer')));
  });
  async function loadPresence() {
    try {
      const p = await K.api('/api/v1/presence');
      delete friends.box.dataset.unknown; friends.box.checked = p.reachable; friends.box.disabled = false;
      friends.note.textContent = t('Mes amis réciproques voient si je suis là ou en appel, quand une page Astroport est ouverte. Rien n’est gardé.');
    } catch { unknown([friends], loadPresence); }
    sum();
  }
  async function loadHello() {
    try {
      const o = await K.api('/api/v1/hello');
      for (const [r, v] of [[visitors, o.available], [site, o.site]]) { delete r.box.dataset.unknown; r.box.checked = v; r.box.disabled = false; }
      visitors.note.textContent = t('Ils me demandent un coup de main en direct ; je les vois dans Proches › Accueillir.');
      site.note.textContent = t('Les visiteurs de mon site m’écrivent, à moi seul ; sinon ils me laissent un mot.');
      who.textContent = !o.named ? t('Les visiteurs vous voient comme « un membre de la station » : ajoutez un nom à votre profil pour qu’ils sachent à qui ils parlent.')
        : t('Les visiteurs vous voient comme « {0} », jamais votre e-mail. Vous êtes disponible tant que l’application est ouverte.', o.name);
    } catch { unknown([visitors, site], loadHello); }
    sum();
  }
  // Cet appareil : la permission du navigateur, telle qu'elle est (jamais demandée sans un geste).
  function paintDevice() {
    const N = window.Notification;
    device.replaceChildren(h('b', {}, t('Cet appareil')), ' · ',
      !N ? h('span', { class: 'muted' }, t('pas de notifications d’appel dans ce navigateur'))
        : N.permission === 'granted' ? h('span', { class: 'muted' }, t('les appels sont notifiés ici'))
          : N.permission === 'denied' ? h('span', { class: 'muted' }, t('notifications bloquées : autorisez-les dans les réglages du navigateur'))
            : h('button', { type: 'button', class: 'ghost', onclick: async () => { await N.requestPermission().catch(() => {}); paintDevice(); } }, t('Être prévenu des appels sur cet appareil')));
  }
  paintDevice(); loadPresence(); loadHello();
  return h('section', { class: 'card av' }, h('h2', {}, '🟢 ', t('Ma disponibilité')), summary,
    h('div', { class: 'av-list' }, friends.el, visitors.el, site.el), who, device, say);
}
