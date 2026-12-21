'use strict';
// Actions sur des photos : quart de tour (JPEG sans perte par l'EXIF) et suppression (corbeille de 30 jours, avec « Annuler »).
// Chargé à la demande par la visionneuse et la bibliothèque.

// État partagé par toutes les photos : la fabrique est rappelée à chaque photo montrée, l'instance précédente (cadres,
// surveillance de taille, écouteurs, menu) doit donc s'arrêter d'ici (audit C18). Textes lus : un appel par photo (C19).
let stopFaces = null, stopMenu = null;
const texts = new Map();
// Les enrichissements (texte lu, visages) attendent que l'on s'arrête sur la photo : défiler vite ne lance rien (C19).
const settle = (here, go) => setTimeout(() => { if (here()) go(); }, 350);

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
  // Barre de la visionneuse pour `it` : « 👤 Visages » (`lead`, posé avant Partager) puis « Plus » (`rest`), qui range les
  // gestes moins fréquents ; la suppression y est à part et dit sa portée. « Fiche plante » est toujours là : quand une
  // personne est visible (ou que la détection n'a pas répondu), la fiche demande d'entourer la plante avant tout envoi.
  const actions = (it, isImg) => {
    stopMenu?.();
    const pl = isImg ? plant(it) : null;
    const item = (label, run, cls) => h('button', { type: 'button', role: 'menuitem', class: 'ghost' + (cls ? ' ' + cls : ''), onclick: run }, label);
    const menu = h('details', { class: 'vt-more' }, h('summary', { class: 'btn ghost', 'aria-haspopup': 'menu' }, t('Plus')),
      h('div', { class: 'vt-menu', role: 'menu' },
        ...(isImg ? [item('↺ ' + t('Tourner vers la gauche'), () => turn([it.path], -1)), item('↻ ' + t('Tourner vers la droite'), () => turn([it.path], 1))] : []),
        copyText(it),
        ...(isImg ? [pl, item('✦ ' + t('Publier dans les communs…'), () => publishCommon(it))] : []),
        h('hr'),
        item('🗑 ' + t('Supprimer (corbeille, 30 jours)'), () => remove([it.path]), 'danger')));
    // Un choix, Échap ou un geste ailleurs referme le menu (Échap ne ferme pas la visionneuse).
    const ac = new AbortController(), o = { signal: ac.signal };
    menu.addEventListener('click', e => { if (e.target.closest('[role=menuitem], a')) menu.open = false; }, o);
    // Le menu s'ouvre du côté où la visionneuse a le plus de place, et ne la dépasse jamais (il défile au besoin).
    menu.addEventListener('toggle', () => {
      if (!menu.open) return;
      const list = menu.lastElementChild, v = viewer.getBoundingClientRect(), b = menu.firstElementChild.getBoundingClientRect();
      const above = b.top - v.top - 8, below = v.bottom - b.bottom - 8, down = below > above;
      menu.classList.toggle('down', down);
      list.style.maxHeight = Math.max(120, down ? below : above) + 'px';
    }, o);
    menu.addEventListener('keydown', e => { if (e.key === 'Escape' && menu.open) { e.preventDefault(); e.stopPropagation(); menu.open = false; menu.querySelector('summary').focus(); } }, o);
    viewer.addEventListener('pointerdown', e => { if (!menu.contains(e.target)) menu.open = false; }, o);
    stopMenu = () => ac.abort();
    viewer.addEventListener('close', stopMenu, o);
    return { lead: isImg ? [faces(it, pl)] : [], rest: [menu] };
  };
  // ── « 👤 Visages » : qui la station a reconnu dans cette photo, cadré sur l'image. Chaque cadre est un bouton : il ouvre UN
  // panneau pour ce visage (le nommer avec les fiches du carnet, confirmer ou corriger une ressemblance, ne plus le proposer).
  // Sans cadre choisi, le panneau résume et propose « Relancer l'analyse ». C'est aussi ce qu'ouvre le tri des visages : une
  // photo dont l'élément porte `face` (l'id d'un visage) s'ouvre visages affichés, ce visage choisi. ──
  if (!document.getElementById('css-photos-view')) document.head.append(h('link', { id: 'css-photos-view', rel: 'stylesheet', href: '/ui/m-photos.css' }));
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
      if (pl) pl.href = plantHref(it, n > 0 || data.failed);
      b.hidden = !data.enabled;
      b.textContent = '👤 ' + (n ? t('Visages ({0})', n) : t('Visages'));
      b.setAttribute('aria-expanded', String(on));
      if (on) draw();
      // L'analyse tourne : on revient voir tant que la photo est montrée (40 fois au plus).
      if (data.queued && tries++ < 40) setTimeout(() => { if (alive && here()) load(); }, 3000);
    };
    async function load() {
      try { data = await api(P + q); } catch { data = { enabled: false, faces: [], failed: true }; }
      if (alive && here()) paint();
    }
    // Échap avec un visage choisi revient au résumé au lieu de fermer la visionneuse.
    const esc = e => { if (on && sel) { e.preventDefault(); pick(null); } };
    viewer.addEventListener('cancel', esc);
    const stop = () => { alive = false; on = false; clear(); viewer.removeEventListener('cancel', esc); viewer.removeEventListener('close', stop); };
    stopFaces = stop;
    viewer.addEventListener('close', stop, { once: true });
    b.onclick = () => { on = !on; if (!on) sel = null; b.setAttribute('aria-expanded', String(on)); if (on) draw(); else clear(); };
    settle(here, load);
    return b;
  }
  // « Copier le texte » : seulement si la station a lu un texte dans ce fichier (OCR).
  function copyText(it) {
    const b = h('button', { type: 'button', role: 'menuitem', class: 'ghost', hidden: true }, '📋 ' + t('Copier le texte'));
    b.onclick = () => navigator.clipboard.writeText(b.dataset.text).then(() => toast(t('Texte copié')), () => toast(t('Copie impossible')));
    const here = () => viewer.open && cur().items[cur().at] === it, k = it.path;
    const fill = r => { if (r?.text) { b.dataset.text = r.text; b.hidden = false; } };
    if (texts.has(k)) fill(texts.get(k));
    else settle(here, () => api('/api/v1/ucloud/text?path=' + encodeURIComponent(k)).then(r => { if (texts.size > 200) texts.clear(); texts.set(k, r); fill(r); }, () => {}));
    return b;
  }
  // « Fiche plante » : ouvre la fiche de la photo. `visage=1` tant qu'on ne sait pas qu'aucune personne n'y est visible.
  const plantHref = (it, faced) => '#/plante?path=' + encodeURIComponent(it.path) + (faced ? '&visage=1' : '');
  const plant = it => h('a', { class: 'btn ghost', role: 'menuitem', href: plantHref(it, true), onclick: () => viewer.close() }, '🌿 ' + t('Fiche plante'));
  // « Publier dans les communs » (audit A05) : rien ne part avant d'avoir vu la photo, le titre, la licence et ses conditions,
  // et les visages qu'elle montre. Un double clic ne publie qu'une fois. Ce n'est pas un lien privé (c'est Partager).
  function publishCommon(it) {
    const base = names(it.path).replace(/\.[^.]+$/, '').replace(/[_-]+/g, ' ').trim() || names(it.path);
    const title = h('input', { id: 'pc-title', value: base, maxLength: 200, required: true });
    const thumb = h('img', { class: 'pc-thumb', alt: '' }), shown = document.querySelector('#view-b > img');
    if (shown?.src) thumb.src = shown.src; else thumb.remove();
    const who = h('p', { class: 'muted', role: 'status' });
    api('/api/v1/faces/photo?path=' + encodeURIComponent(it.path)).then(d => { const n = (d.faces || []).length;
      if (n) { who.className = 'pc-warn'; who.textContent = '⚠ ' + t('{0} visage(s) sur cette photo : ces personnes sont-elles d’accord ?', n); } },
    () => { who.textContent = t('Visages non vérifiés : regardez qui apparaît sur la photo.'); });
    const go = h('button', { type: 'submit' }, t('Publier dans les communs'));
    const form = h('form', { method: 'dialog' }, h('h3', { id: 'pc-h' }, '✦ ', t('Publier dans les communs')), thumb,
      h('label', { for: 'pc-title' }, t('Titre')), title,
      h('ul', { class: 'pc-terms' },
        h('li', {}, t('Lisible et copiable par tous, avec votre nom comme auteur.')),
        h('li', {}, t('Licence CC BY-SA 4.0 : chacun peut la reprendre en vous citant, et partage à l’identique.')),
        h('li', {}, t('Remix autorisé : au moins 40 % de ce qu’il rapporte vous revient.')),
        h('li', {}, t('Pour l’envoyer à quelques personnes seulement, utilisez plutôt Partager (lien privé).'))),
      who, h('p', { class: 'bar' }, h('button', { type: 'button', class: 'ghost', onclick: () => dlg.close() }, t('Annuler')), go));
    const dlg = h('dialog', { class: 'pc-dlg', 'aria-labelledby': 'pc-h' }, form);
    form.onsubmit = async e => {
      e.preventDefault();
      if (go.disabled) return;
      go.disabled = true;
      try {
        await api('/api/v1/ucloud/media/remix', { method: 'POST', body: { title: title.value.trim() || base, kind: 'photo', spdx: 'CC-BY-SA-4.0', allow_remix: true, remix_min_bps: 4000, pricing: { mode: 'hat', suggested_deci_zen: 10 }, file_path: it.path } });
        toast(t('Photo publiée dans la médiathèque (CC-BY-SA)'), 1);
        dlg.close();
      } catch (err) { toast(err.message, 0); go.disabled = false; }
    };
    dlg.addEventListener('close', () => dlg.remove());
    document.body.append(dlg); dlg.showModal(); title.focus();
  }
  return { turn, remove, actions };
};
