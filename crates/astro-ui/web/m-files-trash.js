'use strict';
// Corbeille de Fichiers : ce que le membre a supprimé y reste 30 jours (il compte dans son espace), puis la station l'efface
// pour de bon, la nuit. Restaurer remet chaque élément à sa place (« nom (2) » si la place est prise, dossier recréé au besoin).

export default async function trash(root, K, go) {
  const { h, t } = K, sel = new Set();
  const ICON = { dir: '📁', image: '🖼', video: '🎬', audio: '🎵', text: '📝', pdf: '📕', file: '📄' };
  const day = 86400, now = () => Date.now() / 1000;
  const back = h('button', { class: 'ghost', onclick: () => go('/') }, '← ', t('Dossiers'));
  const list = h('div', {}), head = h('div', { class: 'bar fbar' }, back, h('h2', { class: 'fm-h' }, '🗑 ', t('Corbeille')), h('span', { class: 'sp' }));
  const restoreBtn = h('button', { disabled: true, onclick: () => restore([...sel]) }, '↩ ' + t('Restaurer'));
  const wipe = K.sure(t('Supprimer définitivement'), () => empty([...sel]), t('Définitif : la suppression ne peut pas être annulée.'));
  const wipeBtn = wipe.querySelector('button'); wipeBtn.disabled = true;
  // Les gestes groupés n'apparaissent qu'avec une sélection (chaque ligne a son « Restaurer »).
  const sync = () => { restoreBtn.disabled = wipeBtn.disabled = !sel.size; restoreBtn.hidden = wipe.hidden = !sel.size; if (wipeBtn.dataset.armed) wipeBtn._disarm(); };
  let items = [];

  async function load() {
    try { ({ items } = await K.api('/api/v1/ucloud/trash')); } catch (e) { return list.replaceChildren(h('p', { class: 'err', role: 'alert' }, e.message)); }
    for (const id of [...sel]) if (!items.some(x => x.id === id)) sel.delete(id);
    draw();
  }
  function draw() {
    if (!items.length) {
      list.replaceChildren(h('div', { class: 'card fm-empty' }, h('p', { class: 'fm-ic big', 'aria-hidden': 'true' }, '🗑'), h('p', {}, t('La corbeille est vide.')),
        h('p', { class: 'muted' }, t('Ce que vous supprimez y reste 30 jours : vous pouvez le restaurer d\'un geste.'))));
      return sync();
    }
    const size = items.reduce((s, x) => s + (x.size || 0), 0);
    const all = K.sure(t('Vider la corbeille'), () => empty([]), t('Définitif : tout ce qui est dans la corbeille sera effacé.'));
    list.replaceChildren(
      h('p', { class: 'muted' }, t('{0} élément(s), {1}. Ils sont effacés pour de bon 30 jours après leur suppression ; d\'ici là, ils comptent dans votre espace.', items.length, K.bytes(size))),
      h('div', { class: 'bar' }, restoreBtn, wipe, h('span', { class: 'sp' }), all),
      h('ul', { class: 'files' }, items.map(x => {
        const k = x.type === 'dir' ? 'dir' : K.kind(x.mime), left = Math.max(0, Math.ceil((x.expires - now()) / day)), from = x.path.slice(0, x.path.lastIndexOf('/')) || '/';
        return h('li', { 'data-id': x.id },
          h('label', { class: 'fm-check' }, h('input', { type: 'checkbox', checked: sel.has(x.id), 'aria-label': t('Sélectionner {0}', x.name), onchange: ev => { ev.target.checked ? sel.add(x.id) : sel.delete(x.id); sync(); } })),
          h('span', { class: 'fm-ic', 'aria-hidden': 'true' }, ICON[k] || ICON.file),
          h('span', { class: 'fm-name' }, h('strong', {}, x.name), h('small', { class: 'muted' }, ' · ', t('dans {0}', from === '/' ? t('Fichiers') : from), ' · ', left > 1 ? t('effacé dans {0} jours', left) : t('effacé cette nuit'))),
          h('span', { class: 'muted fm-size' }, x.type === 'dir' ? '' : K.bytes(x.size)),
          h('button', { class: 'ghost', onclick: () => restore([x.id]) }, t('Restaurer')));
      })));
    sync();
  }
  async function restore(ids) {
    try {
      const r = await K.api('/api/v1/ucloud/trash/restore', { method: 'POST', body: { ids } }), first = r.restored[0];
      const dir = first ? first.path.slice(0, first.path.lastIndexOf('/')) || '/' : '/';
      K.toast(r.failed.length ? r.failed[0].error : t('{0} élément(s) restauré(s)', r.restored.length), !r.failed.length, first ? [t('Ouvrir le dossier'), () => go(dir)] : null);
      ids.forEach(id => sel.delete(id)); load();
    } catch (e) { K.toast(e.message); }
  }
  async function empty(ids) {
    try {
      const r = await K.api('/api/v1/ucloud/trash/empty', { method: 'POST', body: ids.length ? { ids } : {} });
      K.toast(t('{0} élément(s) effacé(s), {1} libérés', r.removed, K.bytes(r.freed)), 1);
      sel.clear(); load();
    } catch (e) { K.toast(e.message); }
  }
  root.replaceChildren(head, list);
  await load();
}
