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
  // ── « 👤 Visages » : qui la station a reconnu dans cette photo, cadré sur l'image. Chaque cadre est un bouton : il ouvre UN
  // panneau pour ce visage (le nommer avec les fiches du carnet, confirmer ou corriger une ressemblance, ne plus le proposer).
  // Sans cadre choisi, le panneau résume et propose « Relancer l'analyse ». C'est aussi ce qu'ouvre le tri des visages : une
  // photo dont l'élément porte `face` (l'id d'un visage) s'ouvre visages affichés, ce visage choisi. ──
  if (!document.getElementById('css-photos-view')) document.head.append(h('link', { id: 'css-photos-view', rel: 'stylesheet', href: '/ui/m-photos.css' }));
  let stopFaces = null; // l'instance de la photo précédente : sa surveillance de taille, ses cadres et son attente s'arrêtent
  function faces(it, pl) {
    stopFaces?.();
    const P = '/api/v1/faces/photo', q = '?path=' + encodeURIComponent(it.path), here = () => viewer.open && cur().items[cur().at] === it;
    const b = h('button', { class: 'ghost', hidden: true, 'aria-expanded': 'false' }, '👤 ' + t('Visages'));
    let data = null, on = !!it.face, sel = it.face || null, tries = 0, ro = null, alive = true, edit = false;
    const box = () => document.getElementById('view-b'), img = () => box()?.querySelector(':scope > img');
    const clear = () => { ro?.disconnect(); ro = null; box()?.querySelectorAll('.vf-layer, .vf-panel').forEach(e => e.remove()); };
    const close = () => viewer.close();
    const changed = () => dispatchEvent(new CustomEvent('faces:changed'));
    const face = () => data?.faces.find(f => f.id === sel);
    const pick = id => { sel = id; edit = false; draw(); };
    const said = () => data.queued ? t('Analyse en cours…') : data.status == null ? t('Cette photo n’a pas encore été regardée.') : data.status === 'unreadable' ? t('Photo illisible pour la reconnaissance.')
      : !data.faces.length ? t('Aucun visage trouvé.') : t('{0} visage(s) : touchez un cadre pour le nommer.', data.faces.length);
    async function send(path, body, ok) {
      try { await api(path, { method: 'POST', body }); toast(ok, 1); changed(); edit = false; await load(); } catch (e) { toast(e.message, 0); }
    }
    const assign = (f, tg) => send('/api/v1/faces/assign', { ids: [f.id], ...tg }, t('C’est noté : {0}', tg.name));
    const forget = f => confirm(t('Ne plus proposer ce visage ? La photo reste dans votre uCloud.')) && send('/api/v1/faces/forget', { ids: [f.id] }, t('Ce visage ne sera plus proposé'));
    // Le panneau du visage choisi : ‹ › passent au visage voisin (de gauche à droite), × revient au résumé.
    async function facePanel(f) {
      const i = data.faces.indexOf(f), n = data.faces.length, step = d => pick(data.faces[(i + d + n) % n].id);
      const head = h('div', { class: 'vf-head' }, n > 1 ? h('button', { class: 'ghost', type: 'button', 'aria-label': t('Visage précédent'), onclick: () => step(-1) }, '‹') : '',
        h('b', {}, t('Visage {0} / {1}', i + 1, n)), n > 1 ? h('button', { class: 'ghost', type: 'button', 'aria-label': t('Visage suivant'), onclick: () => step(1) }, '›') : '',
        h('button', { class: 'ghost', type: 'button', 'aria-label': t('Fermer'), onclick: () => pick(null) }, '×'));
      const nope = h('button', { class: 'ghost', type: 'button', onclick: () => forget(f) }, t('Pas à reconnaître'));
      let body;
      if (edit || (!f.name && !f.suggest)) {
        const fp = (await import('/ui/m-facepick.js')).default({ api, h, t }, { onPick: tg => assign(f, tg), label: f.name ? t('Qui est-ce, si ce n’est pas {0} ?', f.name) : t('Qui est-ce ?') });
        body = [fp.el, nope]; setTimeout(fp.focus, 0);
      } else if (f.name) {
        body = [h('a', { class: 'btn', href: '#/person?n=' + encodeURIComponent(f.name) + (f.contact ? '&uid=' + encodeURIComponent(f.contact) : ''), onclick: close }, '👤 ' + f.name),
          h('button', { class: 'ghost', type: 'button', onclick: () => { edit = true; draw(); } }, t('Ce n’est pas {0}', f.name)), nope];
      } else {
        body = [h('button', { type: 'button', onclick: () => send(`/api/v1/faces/${f.id}/accept`, {}, t('C’est noté : {0}', f.suggest)) }, t('Oui, c’est {0}', f.suggest)),
          h('button', { class: 'ghost', type: 'button', onclick: () => { edit = true; draw(); } }, t('Quelqu’un d’autre')), nope];
      }
      return [head, h('div', { class: 'vf-acts' }, ...body)];
    }
    async function draw() {
      clear();
      const im = img(), bx = box();
      if (!on || !bx || !alive) return;
      if (!im) { setTimeout(() => { if (on && here()) draw(); }, 400); return; } // photo encore en déchiffrement
      if (sel && !face()) sel = null;
      // Cadres posés sur l'image, dans son repère (l'orientation de la photo est déjà appliquée des deux côtés).
      const layer = h('div', { class: 'vf-layer', role: 'group', 'aria-label': t('Visages') });
      const boxes = data.faces.map((f, i) => h('button', { type: 'button', class: 'vf-box' + (f.name ? ' ok' : '') + (f.id === sel ? ' on' : ''), 'aria-pressed': String(f.id === sel),
        'aria-label': t('Visage {0}', i + 1) + ' · ' + (f.name || (f.suggest ? t('Est-ce {0} ?', f.suggest) : t('inconnu'))), onclick: () => pick(f.id === sel ? null : f.id) },
        h('b', { 'aria-hidden': 'true' }, f.name || (f.suggest ? f.suggest + ' ?' : String(i + 1)))));
      layer.append(...boxes);
      const place = () => {
        const W = im.naturalWidth, H = im.naturalHeight, r = im.getBoundingClientRect(), o = viewer.getBoundingClientRect();
        if (!W || !H) return;
        Object.assign(layer.style, { left: r.left - o.left - viewer.clientLeft + viewer.scrollLeft + 'px', top: r.top - o.top - viewer.clientTop + viewer.scrollTop + 'px', width: r.width + 'px', height: r.height + 'px' });
        data.faces.forEach((f, i) => { const [x1, y1, x2, y2] = f.bbox; Object.assign(boxes[i].style, { left: x1 / W * 100 + '%', top: y1 / H * 100 + '%', width: (x2 - x1) / W * 100 + '%', height: (y2 - y1) / H * 100 + '%' }); });
      };
      if (im.complete) place(); else im.addEventListener('load', place, { once: true });
      ro = new ResizeObserver(place); ro.observe(im);
      const f = face();
      const panel = h('div', { class: 'vf-panel', role: 'group', 'aria-label': t('Visages') });
      if (f) panel.append(...await facePanel(f));
      else {
        const again = h('button', { class: 'ghost', type: 'button', disabled: data.queued, onclick: () => { tries = 0; send(P + '/scan', { path: it.path }, t('Analyse relancée : les visages arrivent dans un instant')); } },
          '↻ ' + (data.status == null ? t('Chercher les visages') : t('Relancer l’analyse')));
        panel.append(h('span', { class: 'muted', role: 'status' }, said()), again, data.faces.some(x => !x.name) ? h('a', { class: 'btn ghost', href: '#/people/tri', onclick: close }, t('Trier tous mes visages')) : '');
      }
      if (!alive || !on) return;
      bx.append(layer, panel);
      if (f) boxes[data.faces.indexOf(f)]?.scrollIntoView?.({ block: 'nearest' });
    }
    const paint = () => {
      const n = data.faces.length;
      if (pl) pl.hidden = n > 0;
      b.hidden = !data.enabled;
      b.textContent = '👤 ' + (n ? t('Visages ({0})', n) : t('Visages'));
      b.setAttribute('aria-expanded', String(on));
      if (on) draw();
      // L'analyse tourne : on revient voir tant que la photo est montrée (40 fois au plus).
      if (data.queued && tries++ < 40) setTimeout(() => { if (alive && here()) load(); }, 3000);
    };
    async function load() {
      try { data = await api(P + q); } catch { data = { enabled: false, faces: [] }; }
      if (alive && here()) paint();
    }
    // Échap avec un visage choisi revient au résumé au lieu de fermer la visionneuse.
    const esc = e => { if (on && sel) { e.preventDefault(); pick(null); } };
    viewer.addEventListener('cancel', esc);
    stopFaces = () => { alive = false; on = false; clear(); viewer.removeEventListener('cancel', esc); };
    viewer.addEventListener('close', stopFaces, { once: true });
    b.onclick = () => { on = !on; if (!on) sel = null; b.setAttribute('aria-expanded', String(on)); if (on) draw(); else clear(); };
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
