'use strict';
// Actions sur des photos : quart de tour (JPEG sans perte par l'EXIF) et suppression (corbeille de 30 jours, avec « Annuler »).
// Chargé à la demande par la visionneuse et la bibliothèque.

export default c => {
  const { api, toast, t, h, blobs, trash, picker, mark, viewer, cur, show } = c, names = p => p.split('/').pop();
  // Recharge les vignettes d'une photo modifiée (la miniature est refaite en arrière-plan : on revient un peu plus tard).
  const refreshPhotos = paths => {
    const go = () => { for (const p of paths) { blobs.delete('t:' + p); blobs.delete('o:' + p); } for (const b of picker.all) if (paths.includes(b.dataset.path) && b._go) b._go(); };
    go(); setTimeout(go, 1500); setTimeout(go, 5000);
  };
  async function turn(paths, q) {
    try {
      const r = await api('/api/v1/ucloud/rotate', { method: 'POST', body: { paths, turn: q } });
      toast(t('{0} photo(s) tournée(s)', r.rotated) + (r.failed.length ? ' · ' + r.failed[0].error : ''), r.failed.length ? 0 : 1);
      refreshPhotos(paths);
      const v = cur();
      if (viewer.open && paths.includes(v.items[v.at]?.path)) setTimeout(() => show(v.at), 1600);
    } catch (e) { toast(e.message, 0); }
  }
  async function remove(paths) {
    // « Annuler » remet les photos et réaffiche l'écran (ses tuiles ont été retirées).
    let r;
    try { r = await trash(paths, () => dispatchEvent(new HashChangeEvent('hashchange'))); } catch (e) { toast(e.message, 0); return false; }
    const ok = new Set(r.trashed.map(x => x.path));
    for (const p of ok) picker.set.delete(p);
    for (const b of picker.all) if (ok.has(b.dataset.path)) { b.remove(); picker.all.delete(b); }
    for (const l of picker.lists) for (let i = l.length - 1; i >= 0; i--) if (ok.has(l[i].path)) l.splice(i, 1);
    if (viewer.open) { const v = cur(); show(Math.min(v.at, v.items.length - 1)); }
    mark();
    return ok.size > 0;
  }
  // Boutons de la visionneuse pour la photo `it`. « Fiche plante » attend de savoir s'il y a des visages : une photo où l'on
  // reconnaît quelqu'un n'est pas une photo de plante, le bouton ne s'y montre pas.
  const actions = (it, isImg) => {
    const pl = isImg ? plant(it) : null;
    return [
      ...(isImg ? [[-1, '↺', 'Tourner vers la gauche'], [1, '↻', 'Tourner vers la droite']].map(([q, g, l]) => h('button', { class: 'ghost', 'aria-label': t(l), title: t(l), onclick: () => turn([it.path], q) }, g)) : []),
      copyText(it),
      ...(isImg ? [faces(it, pl), pl, publishCommon(it)] : []),
      h('button', { class: 'ghost danger', onclick: () => remove([it.path]) }, t('Supprimer'))];
  };
  // ── « 👤 Visages » : qui la station a reconnu dans cette photo, cadré et nommé sur l'image ; « Relancer » refait l'analyse
  // de cette seule photo (après un quart de tour, ou si un visage a été manqué). ──
  if (!document.getElementById('css-photos-view')) document.head.append(h('link', { id: 'css-photos-view', rel: 'stylesheet', href: '/ui/m-photos.css' }));
  let stopFaces = null; // l'instance de la photo précédente : sa surveillance de taille et ses cadres s'arrêtent
  function faces(it, pl) {
    stopFaces?.();
    const P = '/api/v1/faces/photo', q = '?path=' + encodeURIComponent(it.path), here = () => viewer.open && cur().items[cur().at] === it;
    const b = h('button', { class: 'ghost', hidden: true, 'aria-expanded': 'false' }, '👤 ' + t('Visages'));
    let data = null, on = false, tries = 0, ro = null;
    const box = () => document.getElementById('view-b'), img = () => box()?.querySelector(':scope > img');
    const clear = () => { ro?.disconnect(); ro = null; box()?.querySelectorAll('.vf-layer, .vf-panel').forEach(e => e.remove()); };
    const close = () => viewer.close();
    // Un visage : son nom (vers sa page), « Est-ce X ? » (un geste pour confirmer), ou « Qui est-ce ? » (le nommer sur place).
    const who = f => f.name ? h('a', { class: 'btn ghost', href: '#/person?n=' + encodeURIComponent(f.name) + (f.contact ? '&uid=' + encodeURIComponent(f.contact) : ''), onclick: close }, f.name)
      : f.suggest ? h('button', { class: 'ghost', onclick: async ev => {
        ev.target.disabled = true;
        try { await api(`/api/v1/faces/${f.id}/accept`, { method: 'POST', body: {} }); toast(t('C’est noté : {0}', f.suggest), 1); load(); } catch (e) { toast(e.message, 0); ev.target.disabled = false; }
      } }, t('Est-ce {0} ?', f.suggest))
        : unknown(f);
    // « Qui est-ce ? » : une case pour nommer ce visage sur place (comme le tri des visages), et le tri pour les autres.
    const unknown = f => {
      const q = h('button', { class: 'ghost' }, t('Qui est-ce ?'));
      q.onclick = () => {
        const name = h('input', { type: 'text', maxlength: 80, autocomplete: 'off', placeholder: t('Son nom'), 'aria-label': t('Son nom') });
        const ok = h('button', { type: 'submit', 'aria-label': t('Nommer ce visage'), title: t('Nommer ce visage') }, '✓');
        const form = h('form', { class: 'vf-name', onsubmit: async ev => {
          ev.preventDefault();
          const n = name.value.trim();
          if (!n) return name.focus();
          ok.disabled = true;
          try { await api('/api/v1/faces/assign', { method: 'POST', body: { ids: [f.id], name: n } }); toast(t('C’est noté : {0}', n), 1); load(); } catch (e) { toast(e.message, 0); ok.disabled = false; }
        } }, name, ok, h('a', { class: 'btn ghost', href: '#/people/tri', onclick: close }, t('Trier les autres visages')));
        q.replaceWith(form); name.focus();
      };
      return q;
    };
    const said = () => data.queued ? t('Analyse en cours…') : data.status == null ? t('Cette photo n’a pas encore été regardée.') : data.status === 'unreadable' ? t('Photo illisible pour la reconnaissance.')
      : !data.faces.length ? t('Aucun visage trouvé.') : '';
    const draw = () => {
      clear();
      const im = img(), bx = box();
      if (!on || !bx) return;
      if (!im) { setTimeout(() => { if (on && here()) draw(); }, 400); return; } // photo encore en déchiffrement
      // Cadres posés sur l'image, dans son repère (l'orientation de la photo est déjà appliquée des deux côtés).
      const layer = h('div', { class: 'vf-layer', 'aria-hidden': 'true' });
      const place = () => {
        const W = im.naturalWidth, H = im.naturalHeight, r = im.getBoundingClientRect(), o = viewer.getBoundingClientRect();
        if (!W || !H) return;
        Object.assign(layer.style, { left: r.left - o.left - viewer.clientLeft + viewer.scrollLeft + 'px', top: r.top - o.top - viewer.clientTop + viewer.scrollTop + 'px', width: r.width + 'px', height: r.height + 'px' });
        layer.replaceChildren(...data.faces.map((f, i) => { const [x1, y1, x2, y2] = f.bbox; const e = h('span', { class: 'vf-box' + (f.name ? ' ok' : '') }, h('b', {}, f.name || (f.suggest ? f.suggest + ' ?' : String(i + 1))));
          Object.assign(e.style, { left: x1 / W * 100 + '%', top: y1 / H * 100 + '%', width: (x2 - x1) / W * 100 + '%', height: (y2 - y1) / H * 100 + '%' }); return e; }));
      };
      if (im.complete) place(); else im.addEventListener('load', place, { once: true });
      ro = new ResizeObserver(place); ro.observe(im);
      const again = h('button', { class: 'ghost', disabled: data.queued, onclick: async ev => {
        ev.target.disabled = true;
        try { await api(P + '/scan', { method: 'POST', body: { path: it.path } }); toast(t('Analyse relancée : les visages arrivent dans un instant'), 1); tries = 0; load(); } catch (e) { toast(e.message, 0); ev.target.disabled = false; }
      } }, '↻ ' + (data.status == null ? t('Chercher les visages') : t('Relancer l’analyse')));
      bx.append(layer, h('div', { class: 'vf-panel', role: 'group', 'aria-label': t('Visages') }, said() ? h('span', { class: 'muted', role: 'status' }, said()) : '', ...data.faces.map(who), again));
    };
    const paint = () => {
      const n = data.faces.length;
      if (pl) pl.hidden = n > 0;
      b.hidden = !data.enabled;
      b.textContent = '👤 ' + (n ? t('Visages ({0})', n) : t('Visages'));
      if (on) draw();
      // L'analyse tourne : on revient voir, sans fin (la visionneuse a pu changer de photo).
      if (data.queued && tries++ < 40) setTimeout(() => { if (here()) load(); }, 3000);
    };
    async function load() {
      try { data = await api(P + q); } catch { data = { enabled: false, faces: [] }; }
      if (here()) paint();
    }
    stopFaces = () => { on = false; clear(); };
    viewer.addEventListener('close', stopFaces, { once: true });
    b.onclick = () => { on = !on; b.setAttribute('aria-expanded', String(on)); if (on) draw(); else clear(); };
    if (pl) pl.hidden = true;
    load();
    return b;
  }
  // « Copier le texte » : seulement si la station a lu un texte dans ce fichier (OCR).
  function copyText(it) {
    const b = h('button', { class: 'ghost', hidden: true }, t('Copier le texte'));
    b.onclick = () => navigator.clipboard.writeText(b.dataset.text).then(() => toast(t('Texte copié')), () => toast(t('Copie impossible')));
    api('/api/v1/ucloud/text?path=' + encodeURIComponent(it.path)).then(r => { if (r.text) { b.dataset.text = r.text; b.hidden = false; } }, () => {});
    return b;
  }
  // « Fiche plante » : ouvre la fiche de la photo (reconnaissance, ce qu'on en sait, notes).
  const plant = it => h('a', { class: 'btn ghost', href: '#/plante?path=' + encodeURIComponent(it.path), onclick: () => viewer.close() }, '🌿 ' + t('Fiche plante'));
  // « Publier en commun » : crée la fiche signée CC-BY-SA-4.0 (remix autorisé, part minimale 40 %) dans la médiathèque.
  const publishCommon = it => h('button', { class: 'ghost', onclick: async ev => {
    const b = ev.target; b.disabled = true;
    const title = names(it.path).replace(/\.[^.]+$/, '').replace(/[_-]+/g, ' ').trim() || names(it.path);
    try {
      await api('/api/v1/ucloud/media/remix', { method: 'POST', body: { title, kind: 'photo', spdx: 'CC-BY-SA-4.0', allow_remix: true, remix_min_bps: 4000, pricing: { mode: 'hat', suggested_deci_zen: 10 }, file_path: it.path } });
      toast(t('Photo publiée dans la médiathèque (CC-BY-SA)'), 1);
    } catch (e) { toast(e.message, 0); b.disabled = false; }
  } }, '✦ ' + t('Publier en commun'));
  return { turn, remove, actions };
};
