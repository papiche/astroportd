'use strict';
// Fichiers (uCloud) : l'explorateur du membre. Une barre qui suit la sélection (rien de coché : « ＋ Ajouter » seul), liste ou
// grille avec miniatures, tri et filtre retenus, « Qui voit ce fichier ? » sur chaque ligne, corbeille avec « Annuler », raccourcis
// clavier, glisser-déposer (depuis l'ordinateur ou d'un dossier à l'autre), coller une capture, jauge d'espace. Les opérations
// WebDAV sont dans m-files-ops.js, la corbeille dans m-files-trash.js. Mise à jour sur place : un geste ne recharge pas l'écran.

// Dossiers fonctionnels du VFS (tiroir système « _ » : coffre, contacts, agenda ; partages et sauvegardes d'amis) et fichiers cachés :
// ni renommés, ni déplacés, ni remplis à la main. Copie de `vfs::RESERVED_ROOTS` (astro-dav), vérifiée par un test.
const RESERVED = ['_', 'Partages', 'Sauvegardes'];
const segs = p => p.split('/').filter(Boolean);
const locked = p => segs(p).some((s, i) => (i === 0 && RESERVED.includes(s)) || s.startsWith('.'));
const ICON = { dir: '📁', image: '🖼', video: '🎬', audio: '🎵', text: '📝', pdf: '📕', file: '📄' };
// Ce qui a quitté l'espace du membre, du plus large au plus restreint (`seen` de l'API) ; rien = privé.
const SEEN = [['public', '🌍', 'Public'], ['link', '🔗', 'Lien'], ['invite', '✉', 'Invitation'], ['friend', '👥', 'Proches']];
const SORTS = [['name', 'Nom (A → Z)'], ['new', 'Plus récents'], ['old', 'Plus anciens'], ['big', 'Plus gros']];
const store = { get: (k, d) => { try { return localStorage.getItem(k) || d; } catch { return d; } }, set: (k, v) => { try { localStorage.setItem(k, v); } catch { /* préférence non retenue */ } } };

export default async function files(root, K, q) {
  const { h, t } = K;
  if (!document.querySelector('link[href="/ui/m-files.css"]')) document.head.append(h('link', { rel: 'stylesheet', href: '/ui/m-files.css' }));
  const path = q.get('p') || '/', mode = q.get('m');
  const go = (p, m) => { location.hash = '#/cloud?' + new URLSearchParams({ p, ...(m && { m }) }); };
  if (mode === 'sources' || mode === 'organize') {
    const tabs = h('div', { class: 'bar' }, h('button', { class: 'ghost', onclick: () => go(path) }, '← ', t('Dossiers')),
      h('button', { class: mode === 'sources' ? '' : 'ghost', onclick: () => go(path, 'sources') }, t('Sources')),
      h('button', { class: mode === 'organize' ? '' : 'ghost', onclick: () => go(path, 'organize') }, t('Ranger')));
    return (await K.mod(mode === 'sources' ? 'm-sources.js' : 'm-organize.js')).default(root, K, tabs);
  }
  const [O, r0] = await Promise.all([K.mod('m-files-ops.js'), K.api('/api/v1/ucloud/list?path=' + encodeURIComponent(path))]);
  if (mode === 'trash') return (await K.mod('m-files-trash.js')).default(root, K, go);
  if (mode === 'inbox') return O.inbox(root, K, go);
  let r = r0;
  K.dav(r.dav);
  const open = !locked(path), sel = new Set();
  let view = store.get('fm-view', 'list'), sort = store.get('fm-sort', 'name'), filter = '', anchor = null, shown = [];
  const refresh = async () => {
    try { r = await K.api('/api/v1/ucloud/list?path=' + encodeURIComponent(path)); } catch (e) { return K.toast(e.message); }
    const alive = new Set(r.entries.map(x => x.path));
    for (const p of [...sel]) if (!alive.has(p)) sel.delete(p);
    draw();
  };
  O.bind(K, { dav: r.dav || K.davRoot(), locked, refresh });

  // Fichiers rangés par la médiathèque : une fiche `<nom>.media.json` voisine désigne le film, son affiche, ses images et ses
  // sous-titres par leur NOM. Les renommer, déplacer ou supprimer d'ici casserait la fiche : ils se gèrent dans la médiathèque.
  const managed = p => {
    const n = segs(p).pop() || '', stems = r.entries.map(x => x.name).filter(m => m.endsWith('.media.json')).map(m => m.slice(0, -11));
    return stems.some(st => n.startsWith(st + '.') && (n.slice(st.length + 1) === 'media.json' || /^(poster|backdrop|still|cover|logo)\.jpg$/.test(n.slice(st.length + 1)) || /\.vtt$/.test(n) || !n.slice(st.length + 1).includes('.')));
  };
  const fixed = p => locked(p) || managed(p);
  const kind = x => (x.type === 'dir' ? 'dir' : K.kind(x.mime));
  // Le tiroir système et les dossiers remplis par la station se présentent par ce qu'ils contiennent.
  const label = x => (path === '/' && x.name === '_' ? t('Coffre, contacts et agenda') : x.name);
  const note = x => (path !== '/' ? '' : x.name === 'Partages' ? t('reçus de vos proches') : x.name === 'Sauvegardes' ? t('confiées par vos amis') : x.name === 'Media' ? t('copies de vos proches') : x.name === 'Vidéos' || x.name === 'Musique' ? t('vos fichiers') : '');

  // ── Ouvrir : dossier, visionneuse (photo, vidéo, musique, texte, PDF), sinon téléchargement.
  const viewable = x => x.type === 'file' && ['image', 'video', 'audio', 'text', 'pdf'].includes(kind(x));
  const act = x => {
    if (x.type === 'dir') return go(x.path);
    if (viewable(x)) { const list = shown.filter(viewable); return K.open(list, list.indexOf(x)); }
    K.blob(x.path).then(u => h('a', { href: u, download: x.name }).click(), e => K.toast(e.message));
  };

  // ── Sélection : case, clic sur la ligne quand une sélection existe, Maj+clic pour une plage, appui long au doigt.
  const pick = (x, ev) => {
    if (ev?.shiftKey && anchor) {
      const a = shown.findIndex(y => y.path === anchor), b = shown.findIndex(y => y.path === x.path);
      if (a >= 0 && b >= 0) { for (let i = Math.min(a, b); i <= Math.max(a, b); i++) sel.add(shown[i].path); return paintSel(); }
    }
    if (sel.has(x.path)) sel.delete(x.path); else sel.add(x.path);
    anchor = x.path; paintSel();
  };
  const press = (el, x) => {
    let timer = 0, x0 = 0, y0 = 0;
    el.addEventListener('pointerdown', ev => { if (ev.pointerType !== 'touch') return; x0 = ev.clientX; y0 = ev.clientY; timer = setTimeout(() => { timer = 0; el._long = true; navigator.vibrate?.(20); pick(x); }, 500); });
    el.addEventListener('pointermove', ev => { if (timer && Math.hypot(ev.clientX - x0, ev.clientY - y0) > 10) { clearTimeout(timer); timer = 0; } });
    el.addEventListener('pointerup', () => { clearTimeout(timer); timer = 0; });
    el.addEventListener('contextmenu', ev => { if (el._long || timer) ev.preventDefault(); });
    el.addEventListener('click', ev => {
      if (el._long) { el._long = false; ev.preventDefault(); ev.stopPropagation(); return; }
      if (ev.target.closest('button, a, input, label, .fm-act')) return;
      if (sel.size || ev.shiftKey || ev.ctrlKey || ev.metaKey) pick(x, ev);
    }, true);
  };

  // ── Une ligne (liste) ou une tuile (grille).
  const badges = x => (x.seen || []).length || x.from
    ? h('button', { class: 'fm-seen', title: t('Qui voit ce fichier ?'), 'aria-label': t('Qui voit {0} ?', x.name), onclick: () => who(x) },
      ...SEEN.filter(([k]) => x.seen?.includes(k)).map(([, i, l]) => h('span', { title: t(l) }, i)), x.from ? h('span', { title: t('Reçu de {0}', x.from) }, '📥') : null)
    : null;
  const thumb = (x, big) => {
    const k = kind(x), ic = h('span', { class: 'fm-ic' + (big ? ' big' : ''), 'aria-hidden': 'true' }, ICON[k] || ICON.file);
    if (k !== 'image' || (!x.thumb && !big)) return ic;
    const img = h('img', { alt: '', decoding: 'async', class: 'fm-th' + (big ? ' big' : '') });
    const io = new IntersectionObserver(es => { if (es.some(e => e.isIntersecting)) { io.disconnect(); K.blob(x.path, !!x.thumb).then(u => { img.src = u; ic.replaceWith(img); }, () => {}); } }, { rootMargin: '200px' });
    io.observe(ic); return ic;
  };
  const box = x => h('label', { class: 'fm-check' }, h('input', { type: 'checkbox', checked: sel.has(x.path), 'aria-label': t('Sélectionner {0}', x.name), onclick: ev => pick(x, ev) }));
  const more = x => fixed(x.path)
    ? h('span', { class: 'muted fm-lock', title: locked(x.path) ? t('Géré par la station') : t('Géré par la médiathèque') }, '🔒')
    : h('button', { class: 'ghost fm-more', 'aria-label': t('Actions pour {0}', x.name), 'aria-haspopup': 'true', onclick: ev => rowMenu(x, ev.currentTarget) }, '⋯');
  const row = x => {
    const li = h('li', { 'data-path': x.path, 'data-dir': x.type === 'dir' ? 1 : null, class: sel.has(x.path) ? 'sel' : '', draggable: fixed(x.path) ? null : 'true' },
      box(x), thumb(x), h('span', { class: 'fm-name' }, h('button', { class: 'link', onclick: () => act(x) }, label(x)), note(x) ? h('small', { class: 'muted' }, ' · ', note(x)) : null),
      badges(x), h('span', { class: 'muted fm-size' }, x.type === 'dir' ? '' : K.bytes(x.size)), h('span', { class: 'muted fm-date' }, K.when(x.mtime)), more(x));
    press(li, x); return li;
  };
  const tile = x => {
    const d = h('div', { class: 'fm-tile' + (sel.has(x.path) ? ' sel' : ''), 'data-path': x.path, 'data-dir': x.type === 'dir' ? 1 : null, draggable: fixed(x.path) ? null : 'true' },
      box(x), h('button', { class: 'fm-face', onclick: () => act(x), 'aria-label': label(x) }, thumb(x, true)),
      h('span', { class: 'fm-cap' }, label(x)), badges(x), more(x));
    press(d, x); return d;
  };

  // ── Barre du haut : chemin, filtre, affichage, tri, Ajouter ; elle devient la barre de sélection quand on coche.
  const crumbs = h('nav', { class: 'crumbs', 'aria-label': t('Chemin') }, h('a', { href: '#/cloud', 'data-drop': '/' }, t('Fichiers')));
  segs(path).forEach((n, i) => { const p = '/' + segs(path).slice(0, i + 1).join('/'); crumbs.append(' / ', h('a', { href: '#/cloud?p=' + encodeURIComponent(p), 'data-drop': p }, i === 0 && n === '_' ? t('Coffre, contacts et agenda') : n)); });
  const find = h('input', { type: 'search', class: 'fm-filter', placeholder: t('Filtrer ce dossier'), 'aria-label': t('Filtrer ce dossier'), oninput: () => { filter = find.value.trim().toLowerCase(); draw(); } });
  const viewBtn = h('button', { class: 'ghost fm-view', onclick: () => { view = view === 'grid' ? 'list' : 'grid'; store.set('fm-view', view); draw(); } });
  const sortSel = h('select', { class: 'fm-sort', 'aria-label': t('Trier'), onchange: () => { sort = sortSel.value; store.set('fm-sort', sort); draw(); } }, SORTS.map(([v, l]) => h('option', { value: v, selected: v === sort }, t(l))));
  const add = open ? O.addMenu(path) : null;
  const addBtn = add && h('button', { class: 'primary', 'aria-expanded': 'false', onclick: () => { add.menu.hidden = !add.menu.hidden; addBtn.setAttribute('aria-expanded', String(!add.menu.hidden)); } }, '＋ ' + t('Ajouter'));
  const top = h('div', { class: 'bar fbar' }, crumbs, h('span', { class: 'sp' }), find, sortSel, viewBtn, addBtn);
  const count = h('strong', { 'aria-live': 'polite' });
  const one = () => r.entries.find(x => x.path === [...sel][0]);
  const delBtn = h('button', { class: 'ghost danger', onclick: () => trash([...sel]) }, '🗑 ' + t('Supprimer'));
  const mvBtn = h('button', { class: 'ghost', onclick: () => O.chooser([...sel]) }, t('Déplacer…'));
  const renBtn = h('button', { class: 'ghost', onclick: () => rename(one()) }, t('Renommer'));
  const selBar = h('div', { class: 'fm-selbar', role: 'toolbar', 'aria-label': t('Sélection'), hidden: true },
    h('button', { class: 'ghost', 'aria-label': t('Tout désélectionner'), title: t('Tout désélectionner') + ' (Échap)', onclick: () => { sel.clear(); paintSel(); } }, '✕'), count,
    h('button', { class: 'ghost', onclick: () => { shown.forEach(x => sel.add(x.path)); paintSel(); } }, t('Tout sélectionner')), h('span', { class: 'sp' }),
    h('button', { onclick: () => shareMenu([...sel]) }, t('Partager…')), mvBtn, renBtn, delBtn);
  const paintSel = () => {
    for (const el of root.querySelectorAll('[data-path]')) { const on = sel.has(el.dataset.path); el.classList.toggle('sel', on); const c = el.querySelector('.fm-check input'); if (c) c.checked = on; }
    const ps = [...sel], frozen = ps.some(fixed) || !open;
    selBar.hidden = !ps.length; top.hidden = !!ps.length;
    count.textContent = t('{0} sélectionné(s)', ps.length);
    mvBtn.hidden = delBtn.hidden = frozen; renBtn.hidden = frozen || ps.length !== 1;
  };

  // ── Le dossier, en liste ou en grille, trié et filtré.
  const listBox = h('div', { class: 'fm-list' });
  const order = { name: (a, b) => a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: 'base' }), new: (a, b) => b.mtime - a.mtime, old: (a, b) => a.mtime - b.mtime, big: (a, b) => (b.size || 0) - (a.size || 0) };
  const empty = () => h('div', { class: 'card fm-empty' }, h('p', { class: 'fm-ic big', 'aria-hidden': 'true' }, '📂'),
    h('p', {}, filter ? t('Rien ne correspond à « {0} » dans ce dossier.', filter) : open ? t('Ce dossier est vide. Déposez des fichiers ici, ou :') : t('Dossier vide.')),
    !filter && add ? h('p', { class: 'bar' }, h('button', { onclick: add.files }, '⬆ ' + t('Téléverser des fichiers')), h('button', { class: 'ghost', onclick: add.folder }, '＋ ' + t('Nouveau dossier'))) : null);
  function draw() {
    shown = r.entries.filter(x => !filter || label(x).toLowerCase().includes(filter)).sort((a, b) => (a.type !== 'dir') - (b.type !== 'dir') || order[sort](a, b));
    viewBtn.textContent = view === 'grid' ? '☰' : '▦';
    viewBtn.title = view === 'grid' ? t('Afficher en liste') : t('Afficher en grille'); viewBtn.setAttribute('aria-label', viewBtn.title);
    find.hidden = r.entries.length < 13 && !filter;
    listBox.replaceChildren(!shown.length ? empty() : view === 'grid' ? h('div', { class: 'fm-grid' }, shown.map(tile)) : h('ul', { class: 'files' }, shown.map(row)));
    paintSel(); foot();
  }

  // ── Renommer sur place (Entrée valide, Échap annule ; l'extension n'est pas sélectionnée).
  function rename(x) {
    if (!x || fixed(x.path)) return;
    const el = root.querySelector(`[data-path="${CSS.escape(x.path)}"]`), btn = el?.querySelector('.fm-name button, .fm-cap');
    if (!btn) return;
    const old = x.name, dot = old.lastIndexOf('.');
    const back = () => inp.replaceWith(btn);
    const ok = async () => {
      const n = inp.value.trim();
      if (n === old) return back();
      if (O.badName(n)) return K.toast(t('Nom invalide : ni « / », ni point au début.'));
      try { await O.mv(x.path, O.join(O.parent(x.path), n)); sel.delete(x.path); refresh(); } catch (e) { K.toast(e.message); }
    };
    const inp = h('input', { value: old, class: 'fm-ren', 'aria-label': t('Nouveau nom'), onkeydown: ev => { ev.stopPropagation(); if (ev.key === 'Enter') ok(); else if (ev.key === 'Escape') back(); }, onblur: () => setTimeout(() => inp.isConnected && back(), 150) });
    btn.replaceWith(inp); inp.focus(); inp.setSelectionRange(0, dot > 0 && x.type !== 'dir' ? dot : old.length);
  }

  // ── Corbeille : « Supprimer » y range pour 30 jours ; le message propose « Annuler ».
  async function trash(paths) {
    paths = paths.filter(p => !fixed(p));
    if (!paths.length) return;
    try { await K.trash(paths, refresh); sel.clear(); refresh(); } catch (e) { K.toast(e.message); }
  }

  // ── Menu ⋯ d'une ligne.
  function rowMenu(x, from) {
    const old = root.querySelector('.fm-act'); old?.remove();
    if (old?._for === x.path) return;
    const away = ev => { if (!m.contains(ev.target) && !from.contains(ev.target)) { m.remove(); from.setAttribute('aria-expanded', 'false'); document.removeEventListener('click', away, true); } };
    const close = () => { m.remove(); document.removeEventListener('click', away, true); from.setAttribute('aria-expanded', 'false'); from.focus(); };
    const item = (l, f) => h('button', { class: 'ghost', role: 'menuitem', onclick: () => { close(); f(); } }, l);
    const m = h('div', { class: 'fm-act card', role: 'menu', onkeydown: ev => { if (ev.key === 'Escape') close(); } },
      item('👁 ' + t('Qui voit ce fichier ?'), () => who(x)), item(t('Partager…'), () => shareMenu([x.path])),
      item(t('Renommer'), () => rename(x)), item(t('Déplacer…'), () => O.chooser([x.path])),
      x.type === 'file' ? item(t('Télécharger'), () => K.blob(x.path).then(u => h('a', { href: u, download: x.name }).click(), e => K.toast(e.message))) : null,
      item('🗑 ' + t('Supprimer'), () => trash([x.path])));
    m._for = x.path; from.setAttribute('aria-expanded', 'true');
    from.closest('[data-path]').append(m); m.querySelector('button').focus();
    setTimeout(() => document.addEventListener('click', away, true)); // un clic ailleurs referme le menu
  }

  // ── « Partager… » : une seule porte, trois façons, chacune dit qui verra.
  function shareMenu(paths) {
    const one = paths.length === 1 ? r.entries.find(x => x.path === paths[0]) : null, out = path === '/Public' || path.startsWith('/Public/');
    const dlg = h('dialog', { class: 'fm-dlg fm-share', 'aria-labelledby': 'fm-sh-t' }), pubBox = h('div', { class: 'card', hidden: true });
    const opt = (ic, title, why, f) => h('button', { class: 'fm-opt', onclick: f }, h('span', { class: 'fm-ic', 'aria-hidden': 'true' }, ic), h('span', {}, h('strong', {}, title), h('small', { class: 'muted' }, why)));
    dlg.append(h('button', { class: 'x', 'aria-label': t('Fermer'), onclick: () => dlg.close() }, '×'), h('h2', { id: 'fm-sh-t' }, t('Partager {0} élément(s)', paths.length)),
      opt('🔗', t('Lien sécurisé privé'), t('Un lien à copier, valable 3 jours : seul qui l\'a peut ouvrir.'), () => { dlg.close(); K.share(paths); }),
      opt('👥', t('Envoyer à des proches'), t('Une copie chez les proches que vous choisissez.'), () => { dlg.close(); K.mod('m-send.js').then(m => m.default(paths, K)); }),
      opt('🌍', out ? t('Retirer de Public') : t('Publier'), out ? t('Ne plus être lisible par tout le monde.') : t('Lisible par tout le monde, sans mot de passe, sur votre site.'), () => { pubBox.hidden = false; K.mod('m-publish.js').then(m => m.default(pubBox, paths, K, path, () => { dlg.close(); refresh(); })); }),
      one?.type === 'file' ? opt('✦', t('Publier en commun'), t('Dans votre médiathèque, sous licence libre CC-BY-SA.'), async () => {
        dlg.close();
        const n = one.name, k = kind(one), title = n.replace(/\.[^.]+$/, '').replace(/[_-]+/g, ' ').trim() || n;
        const what = k === 'image' ? 'photo' : k === 'audio' ? 'music' : k === 'video' ? 'video' : 'document';
        try { await K.api('/api/v1/ucloud/media/remix', { method: 'POST', body: { title, kind: what, spdx: 'CC-BY-SA-4.0', allow_remix: true, remix_min_bps: 4000, pricing: { mode: 'hat', suggested_deci_zen: 10 }, file_path: one.path } }); K.toast(t('Publié dans votre médiathèque (CC-BY-SA)'), 1); } catch (e) { K.toast(e.message); }
      }) : null, pubBox);
    dlg.onclose = () => dlg.remove(); document.body.append(dlg); dlg.showModal();
  }

  // ── « Qui voit ce fichier ? » : ce qui a quitté l'espace du membre, dit en clair.
  async function who(x) {
    const dlg = h('dialog', { class: 'fm-dlg fm-who', 'aria-labelledby': 'fm-who-t' }), body = h('div', {}, h('p', { class: 'muted' }, t('Chargement…')));
    dlg.append(h('button', { class: 'x', 'aria-label': t('Fermer'), onclick: () => dlg.close() }, '×'), h('h2', { id: 'fm-who-t' }, t('Qui voit « {0} » ?', label(x))), body);
    dlg.onclose = () => dlg.remove(); document.body.append(dlg); dlg.showModal();
    try {
      const a = await K.api('/api/v1/ucloud/audience?path=' + encodeURIComponent(x.path)), lines = [];
      const line = (ic, txt) => h('li', {}, h('span', { 'aria-hidden': 'true' }, ic), ' ', txt);
      lines.push(line('🔒', t('Vous, chiffré sur votre station.')));
      if (a.from) lines.push(line('📥', t('Reçu de {0} : cette personne a aussi le fichier.', a.from)));
      if (a.public) lines.push(line('🌍', t('Tout le monde : il est dans votre dossier Public, lisible sans mot de passe.')));
      if (a.link) lines.push(line('🔗', t('Qui a reçu le lien sécurisé privé créé le {0}, jusqu\'à son expiration.', K.when(a.link))));
      if (a.invite) lines.push(line('✉', t('La personne invitée le {0}, avec ce fichier joint.', K.when(a.invite))));
      if (a.friends?.length) lines.push(line('👥', t('Envoyé à {0} : chacun en garde une copie.', a.friends.map(f => f.name || f.hex.slice(0, 8)).join(', '))));
      const alone = lines.length === 1;
      body.replaceChildren(h('ul', { class: 'fm-who-l' }, lines),
        h('p', { class: alone ? 'ok' : 'muted' }, alone ? t('Ce fichier n\'a jamais quitté votre espace : vous seul pouvez le voir.') : t('Une copie déjà remise ne se reprend pas ; un lien expire seul ; Public se retire.')),
        h('menu', {}, a.public ? h('button', { class: 'ghost', onclick: () => { dlg.close(); shareMenu([x.path]); } }, t('Retirer de Public')) : null, h('button', { onclick: () => { dlg.close(); shareMenu([x.path]); } }, t('Partager…'))));
    } catch (e) { body.replaceChildren(h('p', { class: 'err' }, e.message)); }
  }

  // ── Bas de page : jauge d'espace (corbeille comprise), corbeille, outils.
  const footBox = h('div', { class: 'fm-foot' });
  function foot() {
    const qu = r.quota, pct = qu?.total ? Math.min(100, Math.round(qu.used * 100 / qu.total)) : null;
    footBox.replaceChildren(
      ...(qu ? [h('div', { class: 'fm-quota' + (pct >= 90 ? ' warn' : '') }, h('progress', { max: 100, value: pct ?? 0, 'aria-label': t('Espace utilisé') }), h('small', { class: 'muted' }, t('{0} utilisés sur {1}', K.bytes(qu.used), K.bytes(qu.total))))] : []),
      h('p', { class: 'fm-tools' }, h('a', { href: '#/cloud?m=trash' }, '🗑 ' + (r.trash ? t('Corbeille ({0})', r.trash) : t('Corbeille'))),
        h('a', { href: '#/cloud?m=sources' }, t('Importer d\'un autre cloud')), h('a', { href: '#/cloud?m=organize' }, t('Ranger automatiquement')),
        h('a', { href: '#/move' }, t('Déménager de Google ou Apple'))));
  }

  // ── Accueil de Fichiers (racine) : récents, reçus, favoris ; et ce que dit le dossier ouvert.
  const intro = path === '/' ? h('p', { class: 'muted fm-intro' }, '🔒 ', t('Tout ici est chiffré et privé, sauf ce que vous partagez.'))
    : path === '/Public/Blog' || path.startsWith('/Public/Blog/') ? h('p', { class: 'degraded fm-intro' }, '🌍 ', t('Photos de vos articles et notes, publiques : tout le monde peut les lire. Chaque photo ne compte qu’une fois dans votre espace ; la photo de l\'article reste en ligne si vous la supprimez ici.'))
    : path === '/Public' || path.startsWith('/Public/') ? h('p', { class: 'degraded fm-intro' }, '🌍 ', t('Ce dossier est public : tout le monde peut le lire, sans mot de passe.'))
      : /^\/Partages(\/|$)/.test(path) ? h('p', { class: 'muted fm-intro' }, '📥 ', t('Fichiers reçus de vos proches : cette copie est à vous.'))
        : /^\/Media(\/|$)/.test(path) ? h('p', { class: 'muted fm-intro' }, '📥 ', t('Films, séries et musiques copiés de vos proches : ils ne sont jamais réencodés et se redemandent au clic « Lire ». Gérez-les depuis la Médiathèque ; vos propres fichiers sont dans Vidéos et Musique.')) : null;
  const recent = h('section', { class: 'fm-recent', hidden: true });
  if (path === '/') K.api('/api/v1/ucloud/recent?limit=12').then(x => {
    if (!x.items?.length) return;
    recent.hidden = false;
    recent.replaceChildren(h('h2', {}, t('Récents'), ' ', h('a', { class: 'muted fm-all', href: '#/favoris' }, '⭐ ' + t('Favoris'))),
      h('div', { class: 'fm-strip' }, x.items.map(it => h('button', { class: 'fm-rc', title: it.path, onclick: () => (viewable(it) ? K.open(x.items.filter(viewable), x.items.filter(viewable).indexOf(it)) : go(O.parent(it.path))) }, thumb(it, true), h('span', {}, it.name)))));
  }, () => {});

  // ── Glisser-déposer : fichiers de l'ordinateur (dépôt) ou éléments de la liste (déplacement) sur un dossier ou le chemin.
  const IN = 'application/x-astro-paths', isIn = ev => ev.dataTransfer?.types?.includes(IN), isFiles = ev => ev.dataTransfer?.types?.includes('Files');
  const target = ev => ev.target.closest?.('[data-dir], [data-drop]');
  const dest = el => el?.dataset.drop || el?.dataset.path;
  let hot = null;
  const light = el => { if (hot !== el) { hot?.classList.remove('fm-drop'); hot = el; hot?.classList.add('fm-drop'); } };
  const on = (type, f) => { root.addEventListener(type, f); };
  on('dragstart', ev => {
    const el = ev.target.closest?.('[data-path][draggable]'); if (!el) return;
    const p = el.dataset.path, ps = sel.has(p) ? [...sel] : [p];
    ev.dataTransfer.setData(IN, JSON.stringify(ps)); ev.dataTransfer.effectAllowed = 'move';
  });
  on('dragover', ev => {
    if (isIn(ev)) { const el = target(ev); if (el && !locked(dest(el))) { ev.preventDefault(); light(el); } else light(null); return; }
    if (!isFiles(ev) || !open) return; ev.preventDefault(); light(target(ev) || listBox);
  });
  on('dragleave', ev => { if (!ev.relatedTarget || !root.contains(ev.relatedTarget)) light(null); });
  on('drop', async ev => {
    const el = target(ev), to = dest(el); light(null);
    if (isIn(ev)) {
      ev.preventDefault();
      const ps = JSON.parse(ev.dataTransfer.getData(IN) || '[]').filter(p => p !== to && !(to + '/').startsWith(p + '/'));
      if (to && ps.length && !locked(to)) { await O.moveAll(ps, to); sel.clear(); refresh(); }
      return;
    }
    if (!isFiles(ev)) return;
    ev.preventDefault();
    try { O.upload(to || path, await O.fromDrop(ev.dataTransfer)); } catch (e) { K.toast(e.message); }
  });

  // ── Clavier : / filtre, Ctrl+A tout, Échap, Suppr → corbeille, F2 renommer, Retour arrière → dossier parent. Coller : déposer.
  const typing = e => e.target.closest?.('input:not([type=checkbox]), textarea, select, [contenteditable]') || document.querySelector('dialog[open]');
  const key = ev => {
    if (!root.isConnected) return;
    if (ev.key === 'Escape' && sel.size && !document.querySelector('dialog[open]')) { sel.clear(); paintSel(); return; }
    if (typing(ev) || ev.altKey) return;
    const mod = ev.ctrlKey || ev.metaKey;
    if (ev.key === '/' && !mod) { ev.preventDefault(); find.hidden = false; find.focus(); }
    else if (mod && ev.key.toLowerCase() === 'a') { ev.preventDefault(); shown.forEach(x => sel.add(x.path)); paintSel(); }
    else if ((ev.key === 'Delete' || (ev.key === 'Backspace' && mod)) && sel.size) { ev.preventDefault(); trash([...sel]); }
    else if (ev.key === 'F2' && sel.size === 1) { ev.preventDefault(); rename(one()); }
    else if (ev.key === 'Backspace' && !mod && path !== '/') { ev.preventDefault(); go(O.parent(path)); }
  };
  const paste = ev => {
    if (!root.isConnected || !open || typing(ev)) return;
    const fs = [...(ev.clipboardData?.files || [])];
    if (!fs.length) return;
    ev.preventDefault();
    const stamp = new Date().toISOString().slice(0, 19).replace(/[T:]/g, '-');
    O.upload(path, fs.map((f, i) => ({ file: f, rel: f.name && f.name !== 'image.png' ? f.name : `${t('Capture')} ${stamp}${i ? '-' + i : ''}.${(f.type.split('/')[1] || 'png').replace('jpeg', 'jpg')}` })));
  };
  document.addEventListener('keydown', key); document.addEventListener('paste', paste);
  K.cleanup(() => { document.removeEventListener('keydown', key); document.removeEventListener('paste', paste); });

  root.replaceChildren(top, selBar, ...(add ? [add.menu] : []), ...(intro ? [intro] : []), recent, listBox, footBox);
  draw();
}
