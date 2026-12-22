'use strict';
// Salons des UPlanet Ẑen (#/salon) : une conversation par UPlanet où se retrouvent tous ceux qui y ont un portefeuille, d'ici
// ou d'un autre Astroport. Chaque message est rangé une fois, chez la station de l'UPlanet ; la station du membre lit et écrit
// pour lui (`/api/v1/me/rooms/*`). Sourdine par personne : ses messages disparaissent pour soi seul, sur cette station.
//  - sans `plane` : la liste des salons du membre ;
//  - `plane` (+ `origin` pour un salon lointain) : le salon, relu toutes les 5 s tant que la page est visible.
export default async function room(root, K, query) {
  const { h, t, api } = K;
  for (const f of ['c-chat.css', 'c-room.css']) { const l = h('link', { rel: 'stylesheet', href: '/ui/' + f }); document.head.append(l); K.cleanup(() => l.remove()); }
  const plane = query.get('plane') || '', origin = query.get('origin') || '';
  const href = r => `#/salon?plane=${encodeURIComponent(r.plane)}${r.origin ? '&origin=' + encodeURIComponent(r.origin) : ''}`;
  if (!plane) return list();

  async function list() {
    root.replaceChildren(h('p', { class: 'muted' }, t('Chargement…')));
    let r;
    try { r = await api('/api/v1/me/rooms'); } catch (e) { root.replaceChildren(h('p', { class: 'err', role: 'alert' }, e.message)); return; }
    root.replaceChildren(h('section', { class: 'card' }, h('h2', {}, '🏛 ', t('Salons des UPlanet')),
      h('p', { class: 'muted' }, t('Un salon par UPlanet Ẑen où vous avez un portefeuille : tous ses membres s’y retrouvent, d’ici ou d’un autre Astroport.')),
      r.rooms.length ? h('ul', { class: 'files rm-list' }, r.rooms.map(x => h('li', {}, h('a', { href: href(x) }, h('strong', {}, `${x.symbol || 'Ẑ'} ${x.name || x.plane}`), x.host ? h('small', { class: 'muted' }, ' · ', x.host) : null, x.unread ? h('span', { class: 'ch-badge', 'aria-label': t('{0} non lu(s)', x.unread) }, String(x.unread)) : null))))
        : h('p', { class: 'muted' }, t('Vous n’avez de portefeuille dans aucune UPlanet Ẑen pour l’instant.'))));
  }

  const q = `plane=${encodeURIComponent(plane)}${origin ? '&origin=' + encodeURIComponent(origin) : ''}`;
  const s = { last: 0, msgs: [], members: [], me: '', hidden: 0, look: {} };
  const title = h('strong', {}, plane), count = h('small', { class: 'muted' });
  const who = h('ul', { class: 'files rm-who' }), side = h('details', { class: 'rm-members' }, h('summary', {}, '👥 ', count), h('p', { class: 'muted' }, t('🔕 : vous ne lisez plus cette personne dans ce salon. Elle n’en sait rien.')), who);
  const thread = h('div', { class: 'ch-thread', role: 'log', 'aria-live': 'polite' }), note = h('p', { class: 'muted rm-hidden', hidden: true });
  const text = h('textarea', { rows: 2, maxlength: 4000, placeholder: t('Écrire au salon…'), 'aria-label': t('Message au salon') });
  const send = h('button', { type: 'submit' }, t('Envoyer'));
  const err = h('p', { class: 'err', role: 'alert' });
  const form = h('form', { class: 'ch-form', onsubmit: async ev => {
    ev.preventDefault(); const v = text.value.trim(); if (!v || send.disabled) return;
    // Un seul envoi à la fois : un sablier tant que la station de l'UPlanet n'a pas répondu.
    send.disabled = true; send.textContent = '⏳'; send.setAttribute('aria-busy', 'true'); err.textContent = '';
    try { await api('/api/v1/me/rooms/send', { method: 'POST', body: { plane, origin, text: v } }); text.value = ''; await pull(); }
    catch (e) { err.textContent = e.message; }
    finally { send.disabled = false; send.textContent = t('Envoyer'); send.removeAttribute('aria-busy'); text.focus(); }
  } }, text, send);
  text.onkeydown = ev => { if (ev.key === 'Enter' && !ev.shiftKey && !ev.isComposing) { ev.preventDefault(); form.requestSubmit(); } };
  root.replaceChildren(h('div', { class: 'rm' },
    h('p', {}, h('a', { href: '#/salon' }, '← ', t('Salons'))),
    h('section', { class: 'ch-detail rm-box' }, h('div', { class: 'ch-head' }, h('span', { class: 'ab-av' }, '🏛'), h('span', {}, title, h('br'), h('small', { class: 'muted' }, origin ? t('Salon tenu par {0}', origin.replace(/^https?:\/\//, '')) : t('Salon tenu par cette station')))),
      side, thread, note, err, form)));

  // Auteur d'une station sœur de l'UPlanet : pas dans la liste des membres d'ici, son nom vient avec le message.
  const name = (hex, alt) => s.members.find(m => m.hex === hex)?.name || alt || (hex || '').slice(0, 8);
  const hour = at => new Date(at * 1000).toLocaleString(K.lang, { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' });
  const paint = () => {
    title.textContent = `${s.look.symbol || 'Ẑ'} ${s.look.name || plane}`;
    count.textContent = t('{0} membre(s)', s.members.length);
    who.replaceChildren(...s.members.map(m => h('li', {}, h('span', {}, h('strong', {}, m.name), m.captain ? h('small', { class: 'muted' }, ' · ', t('Capitaine')) : null, m.home ? h('small', { class: 'muted' }, ' · ', m.home.replace(/^https?:\/\//, '')) : null),
      m.hex === s.me ? h('small', { class: 'muted' }, t('vous')) : h('button', { type: 'button', class: 'ghost rm-mute', 'aria-pressed': String(!!m.muted), title: m.muted ? t('Lire de nouveau {0}', m.name) : t('Ne plus lire {0} ici', m.name), onclick: ev => mute(m, ev.currentTarget) }, m.muted ? '🔕' : '🔔'))));
    note.hidden = !s.hidden; note.textContent = t('{0} message(s) masqué(s) : personnes en sourdine.', s.hidden);
    const stick = thread.scrollHeight - thread.scrollTop - thread.clientHeight < 80;
    thread.replaceChildren(...(s.msgs.length ? s.msgs.map(m => h('div', { class: 'ch-msg ' + (m.author === s.me ? 'mine' : 'theirs') },
      m.author === s.me ? null : h('strong', { class: 'rm-author' }, name(m.author, m.name)), h('p', {}, m.text), h('small', { class: 'muted' }, hour(m.at))))
      : [h('p', { class: 'muted ab-empty' }, t('Personne n’a encore écrit ici. Dites bonjour !'))]));
    if (stick) thread.scrollTop = thread.scrollHeight;
  };
  async function mute(m, b) {
    b.disabled = true;
    try { await api('/api/v1/me/rooms/mute', { method: 'POST', body: { plane, origin, author: m.hex, on: !m.muted } }); K.toast(m.muted ? t('Vous lisez de nouveau {0}', m.name) : t('{0} en sourdine dans ce salon', m.name), 1); s.last = 0; s.msgs = []; await pull(); }
    catch (e) { K.toast(e.message); b.disabled = false; }
  }
  let busy = false;
  async function pull() {
    if (busy) return; busy = true;
    try {
      const r = await api(`/api/v1/me/rooms/messages?${q}&after=${s.last}`);
      s.members = r.members || []; s.me = r.me; s.look = r.look || {};
      if (!s.last) { s.msgs = r.messages; s.hidden = r.hidden || 0; } else { s.msgs.push(...r.messages); s.hidden += r.hidden || 0; }
      const fresh = s.last && r.messages.length; s.last = r.last || s.last; err.textContent = ''; paint();
      if (fresh) K.badge?.();
    } catch (e) { err.textContent = e.message; }
    finally { busy = false; }
  }
  await pull();
  K.badge?.(); // lu : la pastille de l'en-tête se met à jour
  thread.scrollTop = thread.scrollHeight;
  const timer = setInterval(() => { if (!document.hidden) pull(); }, 5000);
  K.cleanup(() => clearInterval(timer));
}
