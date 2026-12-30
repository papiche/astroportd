'use strict';
// Envoyer des fichiers du uCloud à des proches (module chargé à la demande) : seuls les proches RÉCIPROQUES (vous vous
// suivez mutuellement) sont proposés, rangés par cercle (le vôtre, connu de vous seul) pour envoyer « à toute ma Famille »
// d'un geste. Un proche hébergé ici reçoit le fichier tout de suite, si sa porte « fichiers » vous est ouverte ; un proche
// d'une autre station le reçoit par un message chiffré, et SA station décide (même porte) avant de rapatrier le fichier.
export default async function send(paths, K) {
  const { h, t } = K;
  let dlg = document.getElementById('send');
  if (!dlg) { dlg = h('dialog', { id: 'send', 'aria-labelledby': 'send-t' }); document.body.append(dlg); }
  const close = h('button', { type: 'button', class: 'x', 'aria-label': t('Fermer'), onclick: () => dlg.close() }, '×');
  const body = h('div', {}, h('p', { class: 'muted' }, t('Chargement des proches…')));
  dlg.replaceChildren(close, h('h2', { id: 'send-t' }, t('Envoyer {0} élément(s)', paths.length)), body);
  if (!dlg.open) dlg.showModal();
  addEventListener('hashchange', () => dlg.close(), { once: true }); // changer d'écran ferme la fenêtre, jamais laissée en travers
  try {
    const [{ friends }, ci] = await Promise.all([K.api('/api/v1/friends'), K.mod('m-circles.js').catch(() => null)]);
    if (!friends.length) return body.replaceChildren(h('p', { class: 'muted' }, t('Aucun proche réciproque pour le moment : suivez quelqu\'un qui vous suit aussi (double suivi) pour lui envoyer des fichiers.')));
    const levels = ci?.LEVELS || [[3, '🤝', 'Ami']];
    const boxes = friends.map(f => h('input', { type: 'checkbox', id: 'sf-' + f.hex, value: f.hex }));
    const go = h('button', { disabled: true }, t('Envoyer les fichiers'));
    const sync = () => { go.disabled = !boxes.some(x => x.checked); floors.forEach(f => { const on = f.members.filter(b => b.checked).length; f.all.checked = on === f.members.length; f.all.indeterminate = on > 0 && on < f.members.length; }); };
    boxes.forEach(b => { b.onchange = sync; });
    // Un étage = une case « tout l'étage » et ses proches ; les étages vides ne s'affichent pas.
    const floors = levels.map(([lv, ico, name]) => {
      const idx = friends.map((f, i) => ((f.level || 3) === lv ? i : -1)).filter(i => i >= 0);
      const members = idx.map(i => boxes[i]);
      const all = h('input', { type: 'checkbox', id: 'sf-floor-' + lv, onchange: ev => { members.forEach(b => { b.checked = ev.target.checked; }); sync(); } });
      return { lv, members, all, el: idx.length ? h('fieldset', { class: 'send-floor' },
        h('legend', {}, h('label', { class: 'send-all' }, all, ` ${ico} ${t(name)} (${idx.length})`)),
        h('ul', { class: 'files' }, idx.map(i => h('li', {}, boxes[i], h('label', { for: 'sf-' + friends[i].hex }, friends[i].label), ' ', h('span', { class: 'muted' }, friends[i].hosted ? t('sur cette station') : t('autre station')))))) : null };
    });
    const form = h('form', { onsubmit: async ev => {
      ev.preventDefault(); go.disabled = true; go.textContent = t('Envoi…');
      try {
        const r = await K.api('/api/v1/ucloud/send', { method: 'POST', body: { paths, friends: boxes.filter(b => b.checked).map(b => b.value) } });
        // Ce qui est fait (déposé ici) et ce qui reste à faire (sa station décide) se disent différemment : jamais « reçu » trop tôt.
        const line = x => h('li', { class: x.error ? 'degraded' : 'ok' }, h('strong', {}, x.label || x.friend.slice(0, 8)), ' : ',
          !x.sent && x.error ? t(x.error) : [x.via === 'maillage' ? t('{0} confié(s) à sa station, qui les rapatrie si vous pouvez lui envoyer des fichiers', x.sent) : t('{0} déposé(s) dans ses Partages', x.sent),
            x.sent > 6 && x.via === 'maillage' ? ' ' + t('Ils partent peu à peu : vous pouvez fermer cette page.') : '', x.error ? ' — ' + t(x.error) : '']);
        body.replaceChildren(h('p', {}, t('{0} fichier(s) :', r.files)), h('ul', {}, r.results.map(line)),
          h('p', { class: 'muted' }, t('Vous retrouvez ces envois sur la fiche de chaque proche (Proches › sa fiche).')));
        K.toast(t('{0} envoi(s) effectué(s)', r.results.reduce((n, x) => n + x.sent, 0)), 1);
      } catch (e) { body.append(h('p', { class: 'err', role: 'alert' }, e.message)); go.disabled = false; go.textContent = t('Envoyer les fichiers'); }
    } }, h('p', { class: 'muted' }, t('Vos cercles, connus de vous seul, servent à choisir vite. Chacun reste libre : un proche qui a fermé sa porte « fichiers » ne reçoit rien.')),
      floors.map(f => f.el), h('p', {}, go));
    body.replaceChildren(form);
  } catch (e) { body.replaceChildren(h('p', { class: 'err', role: 'alert' }, e.message)); }
}
