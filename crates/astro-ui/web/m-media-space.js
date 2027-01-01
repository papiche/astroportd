'use strict';
// Espace de la Médiathèque (m-media.js) : ce que pèsent les œuvres, la part des copies d'amis (redemandables au clic « Lire » tant que
// l'ami les partage) et « Libérer de la place », qui met à la corbeille les copies choisies, les plus lourdes d'abord.

export function makeSpaceUi(K, { files, reload }) {
  const { h, t, api, toast } = K;
  let quota = null;
  const sum = l => l.reduce((n, i) => n + (i.size || 0), 0);
  const refresh = async () => { try { quota = (await api('/api/v1/ucloud/list?path=/')).quota || null; } catch { quota = null; } };

  async function free(copies) {
    const list = [...copies].filter(i => i.size).sort((a, b) => b.size - a.size), pick = new Set();
    const total = h('b', {}), go = h('button', { class: 'danger', disabled: true }, '🗑 ' + t('Supprimer la sélection'));
    const upd = () => { const n = list.filter(i => pick.has(i.fiche)).reduce((s, i) => s + i.size, 0); total.textContent = K.bytes(n); go.disabled = !pick.size; };
    const dlg = h('dialog', { class: 'mm-free', 'aria-label': t('Libérer de la place') },
      h('h3', {}, t('Libérer de la place')),
      h('p', { class: 'muted' }, t('Ces copies viennent de vos proches : vous pouvez les redemander au clic « Lire » tant qu\'ils les partagent. Rien ne touche à vos propres fichiers.')),
      h('ul', { class: 'mm-free-list' }, list.map(i => h('li', {}, h('label', {},
        h('input', { type: 'checkbox', onchange: ev => { ev.target.checked ? pick.add(i.fiche) : pick.delete(i.fiche); upd(); } }),
        ' ', h('span', {}, i.title, ' ', h('small', { class: 'muted' }, t('de {0}', i.copy_of))), ' ', h('b', {}, K.bytes(i.size)))))),
      h('div', { class: 'bar' }, h('span', {}, t('À libérer : '), total), h('span', { class: 'sp' }), h('button', { class: 'ghost', onclick: () => dlg.close() }, t('Fermer')), go));
    go.onclick = async () => {
      go.disabled = true;
      try { await K.trash([...new Set(list.filter(i => pick.has(i.fiche)).flatMap(files))], () => reload()); dlg.close(); }
      catch (e) { go.disabled = false; toast(e.message, 0); }
    };
    dlg.onclose = () => dlg.remove();
    document.body.append(dlg); upd(); dlg.showModal();
  }

  // Ligne d'espace : Médiathèque (dont copies d'amis) et espace utilisé ; le bouton n'apparaît que s'il y a des copies à rendre.
  function bar(items) {
    const copies = items.filter(i => i.copy_of), all = sum(items);
    const pct = quota?.total ? Math.round(quota.used * 100 / quota.total) : null, tight = pct !== null && pct >= 80 && copies.length > 0;
    if (!all && !quota) return '';
    const parts = [all ? t('Médiathèque : {0}', K.bytes(all)) + (sum(copies) ? ' ' + t('(dont {0} de copies d\'amis)', K.bytes(sum(copies))) : '') : '',
      quota ? t('{0} utilisés sur {1}', K.bytes(quota.used), K.bytes(quota.total)) : ''].filter(Boolean);
    return h('p', { class: 'mm-space muted' + (tight ? ' warn' : ''), role: 'status' }, parts.join(' · '), ' ',
      tight ? h('span', {}, t('Espace presque plein.'), ' ') : '',
      copies.some(i => i.size) ? h('button', { class: 'ghost', onclick: () => free(copies) }, '🧹 ' + t('Libérer de la place')) : '');
  }
  return { bar, refresh };
}
