'use strict';
// Fiche plante d'une photo (#/plante?path=/Photos/x.jpg), comme la fiche d'un film : l'espèce (proposée par uPl@ntNet d'après
// ce que la station et le cercle ont déjà vu, par Pl@ntNet si le membre ou la coopérative a une clé, ou tapée à la main), puis ce qu'on en sait — comestible ?, préparation, propriétés médicinales,
// dangers, notes —, prérempli depuis Wikipédia et toujours modifiable. Rangée chiffrée dans l'uCloud du membre (/_/Plantes),
// cherchable depuis Fichiers. Rien ne part sans un geste du membre.
const FIELDS = [['description', 'En bref'], ['edible', 'Comestible ?'], ['preparation', 'Préparation'], ['medicinal', 'Propriétés médicinales'], ['dangers', 'Dangers'], ['notes', 'Mes notes']];

// Toutes mes plantes (#/plantes), celles que j'ai publiées dans le commun (#/plantes?m=pub : licence, soutiens, versions
// dérivées — elles ne sont plus mêlées aux films de la Médiathèque) et l'Atlas botanique du cercle (mailles UMAP sans GPS fin).
async function plantList(root, K, qs) {
  const { h, t } = K;
  const css = h('link', { rel: 'stylesheet', href: '/ui/m-plant.css' }); document.head.append(css); K.cleanup(() => css.remove());
  let items = [], atlas = null, pub = null, mode = ['atlas', 'pub'].includes(qs.get('m')) ? qs.get('m') : 'mine', filter = '', open = null;
  const loadAtlas = async () => { try { atlas = (await K.api('/api/v1/ucloud/plants/atlas')).points || []; } catch (e) { note.textContent = e.message; atlas = []; } };
  // Fiches publiées : celles de la médiathèque de type « plante » (les miennes et celles de mes amis), avec la boîte du commun.
  let cascade = null;
  const loadPub = async () => {
    try {
      // m-media.js d'abord : il charge la part de traduction « media », où sont les phrases de la boîte du commun.
      const [r] = await Promise.all([K.api('/api/v1/ucloud/media'), K.mod('m-media.js')]);
      const { makeCascadeUi } = await K.mod('m-media-cascade.js');
      const mcss = h('link', { rel: 'stylesheet', href: '/ui/m-media.css' }); document.head.append(mcss); K.cleanup(() => mcss.remove());
      cascade = makeCascadeUi(root, K, { licences: [], art: it => it.art?.poster || null, load: async () => { pub = null; await loadPub(); draw(); }, detail: it => { open = it; draw(); } });
      pub = (r.items || []).filter(i => i.type === 'plant');
    } catch (e) { note.textContent = e.message; pub = []; }
  };
  const find = h('input', { type: 'search', placeholder: t('Chercher une plante'), 'aria-label': t('Chercher une plante'), maxlength: 80, oninput: () => draw() });
  const tabs = h('div', { class: 'bar' },
    h('button', { class: 'ghost', 'data-m': 'mine', onclick: () => { mode = 'mine'; draw(); } }, '🌿 ' + t('Mes plantes')),
    h('button', { class: 'ghost', 'data-m': 'pub', onclick: async () => { mode = 'pub'; open = null; if (!pub) await loadPub(); draw(); } }, '🌍 ' + t('Publiées')),
    h('button', { class: 'ghost', 'data-m': 'atlas', onclick: async () => { mode = 'atlas'; if (!atlas) await loadAtlas(); draw(); } }, '🗺 ' + t('Atlas du cercle')));
  const body = h('div', {}), note = h('p', { class: 'muted', role: 'status' }), learn = h('div', { class: 'pl-learn' });
  root.replaceChildren(h('div', { class: 'bar' }, find), tabs, note, learn, body);
  learnBox(learn, K);
  const drawAtlas = () => {
    const q = find.value.trim().toLowerCase();
    const pts = (atlas || []).filter(p => {
      if (filter === 'edible' && !p.edible) return false;
      if (filter === 'medicinal' && !p.medicinal) return false;
      if (filter === 'toxic' && !p.dangers) return false;
      return !q || (p.title + ' ' + p.scientific + ' ' + (p.common || []).join(' ') + ' ' + p.umap).toLowerCase().includes(q);
    });
    note.textContent = t('{0} observation(s) sur la maille du cercle (arrondie à ~1 km, sans GPS fin)', pts.length);
    const flt = h('div', { class: 'bar' }, [['', 'Toutes'], ['edible', 'Comestible'], ['medicinal', 'Médicinale'], ['toxic', 'Toxique']].map(([k, l]) =>
      h('button', { class: 'ghost', 'aria-pressed': String(filter === k), onclick: () => { filter = k; draw(); } }, t(l))));
    // Mini-carte SVG autonome (hors ligne) projetant les mailles UMAP du cercle.
    let svg = '';
    if (pts.length) {
      const lats = pts.map(p => p.lat), lons = pts.map(p => p.lon);
      const minLa = Math.min(...lats) - 0.05, maxLa = Math.max(...lats) + 0.05, minLo = Math.min(...lons) - 0.05, maxLo = Math.max(...lons) + 0.05;
      const NS = 'http://www.w3.org/2000/svg', el = document.createElementNS(NS, 'svg');
      el.setAttribute('viewBox', '0 0 320 140'); el.setAttribute('role', 'img'); el.setAttribute('aria-label', t('Atlas du cercle'));
      el.style.cssText = 'width:100%;max-height:10rem;border:1px solid var(--line);border-radius:var(--r);background:var(--panel);margin-block:.5rem';
      for (const p of pts) {
        const cx = 16 + ((p.lon - minLo) / (maxLo - minLo || 1)) * 288, cy = 124 - ((p.lat - minLa) / (maxLa - minLa || 1)) * 108;
        const c = document.createElementNS(NS, 'circle');
        c.setAttribute('cx', cx.toFixed(1)); c.setAttribute('cy', cy.toFixed(1)); c.setAttribute('r', '5');
        c.setAttribute('fill', p.dangers ? '#c0392b' : p.edible ? '#27ae60' : '#2980b9');
        const ti = document.createElementNS(NS, 'title'); ti.textContent = `${p.title} (${p.umap})`; c.append(ti); el.append(c);
      }
      svg = el;
    }
    const cards = pts.length ? h('div', { class: 'pl-cards' }, pts.map(p => h('a', { class: 'mm-card pl-card', href: '#/plantes?m=pub' },
      h('b', {}, p.title || p.scientific), h('small', { class: 'muted' }, [p.scientific, p.umap, p.author_label].filter(Boolean).join(' · ')),
      h('small', {}, [p.edible ? '🍽 ' + t('Comestible') : '', p.medicinal ? '💊 ' + t('Médicinale') : '', p.dangers ? '☠ ' + t('Toxique') : '', p.paid_by_me ? '✓' : ''].filter(Boolean).join(' · ')))))
      : h('p', { class: 'muted' }, t('Aucune plante partagée avec zone géographique pour l’instant.'));
    body.replaceChildren(flt, svg, cards);
  };
  const line = (label, v) => (v ? h('p', {}, h('b', {}, t(label) + ' : '), v) : '');
  const drawPub = () => {
    const q = find.value.trim().toLowerCase();
    if (open) {
      const it = open, img = h('img', { class: 'pl-photo', alt: '' }), p = it.plant || {};
      K.blob(it.art?.poster || it.path, true).then(u => { img.src = u; }, () => img.remove());
      note.textContent = '';
      return body.replaceChildren(h('p', {}, h('button', { class: 'ghost', onclick: () => { open = null; draw(); } }, '← ' + t('Publiées'))),
        h('section', { class: 'card wide pl-head' }, img, h('div', {},
          h('h2', {}, it.title), h('p', { class: 'muted' }, [p.scientific, p.family, it.commons?.spdx].filter(Boolean).join(' · ')),
          line('Noms communs', (p.common || []).join(', ')), line('Comestible ?', p.edible), line('Propriétés médicinales', p.medicinal), line('Dangers', p.dangers),
          p.umap ? h('p', { class: 'muted' }, t('Zone : {0} (arrondie à ~1 km)', p.umap)) : '',
          it.overview ? h('p', {}, it.overview) : '',
          cascade ? cascade.commonsBox(it, img) : '',
          it.path ? h('p', {}, h('a', { class: 'btn ghost', href: '#/plante?path=' + encodeURIComponent(it.path) }, '🌿 ' + t('Ouvrir la fiche plante'))) : '')));
    }
    const shown = (pub || []).filter(i => !q || [i.title, i.plant?.scientific, ...(i.plant?.common || [])].join(' ').toLowerCase().includes(q));
    note.textContent = pub?.length ? t('{0} fiche(s) publiée(s)', pub.length) : '';
    body.replaceChildren(cascade?.slateBtn || '', h('div', { class: 'pl-cards' }, ...(shown.length ? shown.map(i => {
      const img = h('img', { alt: '', loading: 'lazy' });
      K.blob(i.art?.poster || i.path, true).then(u => { img.src = u; }, () => img.remove());
      return h('button', { class: 'mm-card pl-card', onclick: () => { open = i; draw(); window.scrollTo?.({ top: 0 }); } }, img, h('b', {}, i.title),
        h('small', { class: 'muted' }, [i.plant?.scientific, i.commons?.spdx, i.level === 'circle' ? t('Partagé avec mes amis') : ''].filter(Boolean).join(' · ')));
    }) : [h('p', { class: 'muted' }, pub?.length ? t('Aucune plante ne correspond.') : t('Aucune fiche publiée : ouvrez une de vos plantes et choisissez « Publier dans le commun ».'))])));
  };
  const draw = () => {
    tabs.querySelectorAll('button').forEach(b => b.setAttribute('aria-pressed', String(b.dataset.m === mode)));
    if (mode === 'atlas') return drawAtlas();
    if (mode === 'pub') return drawPub();
    const q = find.value.trim().toLowerCase(), shown = items.filter(i => !q || (i.name + ' ' + i.scientific).toLowerCase().includes(q));
    note.textContent = items.length ? t('{0} plante(s)', items.length) : '';
    body.replaceChildren(h('div', { class: 'pl-cards' }, ...(shown.length ? shown.map(i => {
      const img = h('img', { alt: '', loading: 'lazy' });
      K.blob(i.photo, true).then(u => { img.src = u; }, () => img.remove());
      return h('a', { class: 'mm-card pl-card', href: '#/plante?path=' + encodeURIComponent(i.photo) }, img, h('b', {}, i.name || t('Plante sans nom')),
        h('small', { class: 'muted' }, i.scientific || ''),
        h('small', {}, [i.edible ? '🍽 ' + t('Comestible') : '', i.medicinal ? '💊 ' + t('Médicinale') : '', i.toxic ? '☠ ' + t('Toxique') : ''].filter(Boolean).join(' · ')));
    }) : [h('p', { class: 'muted' }, items.length ? t('Aucune plante ne correspond.') : t('Aucune fiche pour l’instant : ouvrez une photo de plante dans la visionneuse et choisissez « Fiche plante ».'))])));
  };
  try { items = (await K.api('/api/v1/ucloud/plants')).items || []; } catch (e) { note.textContent = e.message; }
  if (mode === 'pub') await loadPub(); else if (mode === 'atlas') await loadAtlas();
  draw();
}

// uPl@ntNet (Mes plantes) : ce que la station a appris des fiches confirmées, ce que le cercle lui apporte, combien de fois elle a
// vu juste, et le choix d'apprendre avec le cercle (espèce et empreinte d'image seulement).
async function learnBox(box, K) {
  const { h, t } = K;
  let s;
  try { s = await K.api('/api/v1/ucloud/plant/learn'); } catch { return; }
  if (!s.available) return;
  const share = h('input', { type: 'checkbox', id: 'pl-share', checked: !!s.share });
  share.onchange = async () => {
    share.disabled = true;
    try { const r = await K.api('/api/v1/ucloud/plant/learn', { method: 'POST', body: { share: share.checked } });
      K.toast(r.share ? t('{0} plante(s) partagée(s) avec votre cercle', r.published) : t('Vos plantes ne sont plus partagées'), 1); }
    catch (e) { share.checked = !share.checked; K.toast(e.message); }
    share.disabled = false;
  };
  const seen = s.mine || s.circle ? t('{0} fiche(s) apprises, {1} venues du cercle, {2} espèce(s)', s.mine, s.circle, s.species) : t('Rien appris pour l’instant : chaque espèce que vous confirmez lui apprend à la reconnaître.');
  box.replaceChildren(h('p', {}, h('b', {}, '🌱 uPl@ntNet'), ' · ', seen,
    s.trials ? h('span', {}, ' · ', t('a vu juste {0} fois sur {1}', s.hits, s.trials)) : null, ' ',
    K.tip(t('uPl@ntNet reconnaît une plante d’après les fiches déjà confirmées, ici et dans votre cercle, sans rien envoyer sur Internet. Il apprend chaque fois que vous enregistrez l’espèce d’une fiche.'))),
    h('p', { class: 'pl-share' }, share, ' ', h('label', { for: 'pl-share' }, t('Apprendre avec mon cercle')), ' ',
      K.tip(t('Vos amis profitent de vos plantes reconnues, et vous des leurs. Seuls partent le nom de l’espèce et une empreinte de l’image : jamais la photo, ni le lieu, ni vos notes. Décocher retire tout.'))));
}

export default async function plant(root, K, qs) {
  if (!qs.get('path')) return plantList(root, K, qs);
  const { h, t } = K, path = qs.get('path') || '';
  const lang = (K.lang || 'fr').slice(0, 2), name = path.split('/').pop();
  root.replaceChildren(h('h2', {}, '🌿 ', t('Fiche plante')), h('p', { class: 'muted' }, t('Chargement…')));
  let v;
  let learn = null;
  try { [v, learn] = await Promise.all([K.api('/api/v1/ucloud/plant?path=' + encodeURIComponent(path)), K.api('/api/v1/ucloud/plant/learn').catch(() => null)]); } catch (e) { root.lastChild.replaceWith(h('p', { class: 'err', role: 'alert' }, e.message)); return; }
  const local = !!learn?.available;
  const css = h('link', { rel: 'stylesheet', href: '/ui/m-plant.css' }); document.head.append(css); K.cleanup(() => css.remove());
  const img = h('img', { class: 'pl-photo', alt: name });
  K.blob(path, true).then(u => { img.src = u; }, () => img.remove());
  // Une miniature vide (fichier sans vignette) ne doit pas laisser un cadre blanc : on retombe sur la photo entière.
  img.addEventListener('load', () => { if (!img.naturalWidth && !img.dataset.full) { img.dataset.full = '1'; K.blob(path, false).then(u => { img.src = u; }, () => img.remove()); } });

  const field = (id, label, value, rows) => {
    const el = rows ? h('textarea', { id: 'pl-' + id, rows, value }) : h('input', { id: 'pl-' + id, value });
    return [h('label', { for: el.id }, t(label)), el];
  };
  const val = id => root.querySelector('#pl-' + id)?.value.trim() || '';
  let gbif = null;
  // Seule une partie de la photo peut partir (audit B13) : une plante sur une photo de groupe, sans les visages. `zone` :
  // [x, y, largeur, hauteur] en millièmes de la photo telle qu'on la voit. La visionneuse ouvre avec `visage=1` quand une
  // personne est visible (ou que la détection n'a pas répondu) : alors rien ne part tant que la zone n'est pas entourée.
  const faced = qs.get('visage') === '1';
  let zone = null;
  const cropBox = recog => {
    const full = h('img', { alt: name, draggable: false });
    K.blob(path, false).then(u => { full.src = u; }, () => {});
    const z = h('div', { class: 'pl-zone', hidden: true }), wrap = h('div', { class: 'pl-cw' }, full, z);
    const say = h('p', { class: 'muted', role: 'status' });
    const place = () => {
      z.hidden = !zone;
      if (zone) Object.assign(z.style, { left: zone[0] / 10 + '%', top: zone[1] / 10 + '%', width: zone[2] / 10 + '%', height: zone[3] / 10 + '%' });
      say.textContent = !v.available ? t('Entourez la plante : uPl@ntNet la reconnaît mieux seule, et apprend de cette zone.')
        : zone ? t('Seule la zone entourée partira vers Pl@ntNet, sans les informations de la photo.')
        : faced ? t('Une personne est visible : entourez seulement la plante, rien ne part avant.') : t('Toute la photo partira, sans ses informations (lieu, appareil). Glissez sur l’image pour n’en envoyer qu’une partie.');
      if (recog) { recog.disabled = faced && !zone; recog.textContent = zone ? t('Reconnaître la zone entourée') : recog.dataset.label; }
    };
    let a = null;
    const at = e => { const r = full.getBoundingClientRect(), c = v => Math.min(1000, Math.max(0, Math.round(v * 1000)));
      return [c((e.clientX - r.left) / r.width), c((e.clientY - r.top) / r.height)]; };
    wrap.onpointerdown = e => { e.preventDefault(); wrap.setPointerCapture(e.pointerId); a = at(e); };
    wrap.onpointermove = e => { if (!a) return; const b = at(e); zone = [Math.min(a[0], b[0]), Math.min(a[1], b[1]), Math.abs(b[0] - a[0]), Math.abs(b[1] - a[1])]; place(); };
    wrap.onpointerup = () => { a = null; if (zone && (zone[2] < 50 || zone[3] < 50)) zone = null; place(); };
    place();
    return h('details', { class: 'pl-crop', open: faced || !!zone }, h('summary', {}, '✂ ', v.available ? t('Choisir la partie à envoyer') : t('Entourer la plante')), say, wrap,
      h('p', {}, h('button', { type: 'button', class: 'ghost', onclick: () => { zone = null; place(); } }, t('Effacer la zone'))));
  };

  const paint = (f, warning) => {
    const sp = f.species || {};
    gbif = sp.gbif || null;
    const choose = m => () => {
      root.querySelector('#pl-sci').value = m.scientific; root.querySelector('#pl-common').value = [].concat(m.common || []).join(', '); root.querySelector('#pl-family').value = m.family || ''; gbif = m.gbif || null;
    };
    const props = f.proposals.length ? h('fieldset', { class: 'pl-props' }, h('legend', {}, t('Propositions de Pl@ntNet')),
      f.proposals.map((m, i) => h('label', { class: 'pl-prop' }, h('input', { type: 'radio', name: 'pl-prop', checked: m.scientific === sp.scientific, onchange: choose(m) }),
        ' ', h('span', {}, h('strong', {}, m.common[0] || m.scientific), ' ', h('em', {}, m.scientific), ` · ${m.score} %`, m.danger ? h('span', { class: 'pl-bad', title: m.danger }, ' ⚠') : null, i === 0 ? h('small', { class: 'muted' }, ' · ', t('la plus probable')) : null))))
      : null;
    const guessBox = h('div', { class: 'pl-guess' });
    const seenB = local ? h('button', { type: 'button', class: 'ghost', onclick: ev => guess(ev.target, guessBox, choose) }, '🌱 ' + t('Déjà vu ?')) : null;
    const label = f.proposals.length ? t('Relancer la reconnaissance') : t('Reconnaître la plante');
    const recog = v.available ? h('button', { type: 'button', class: f.proposals.length ? 'ghost' : '', 'data-label': label,
      onclick: ev => run(ev.target, () => K.api('/api/v1/ucloud/plant', { method: 'POST', body: { path, lang, ...(zone && { crop: zone }) } })) }, label) : null;
    const crop = v.available || local ? cropBox(recog) : null;
    const src = f.source ? h('p', { class: 'muted' }, t('Prérempli depuis Wikipédia : '), h('a', { href: f.source.url, target: '_blank', rel: 'noopener noreferrer' }, f.source.title), ` (${f.source.license}). `, t('À vérifier et compléter.')) : null;
    root.replaceChildren(
      h('h2', {}, '🌿 ', sp.common?.[0] || sp.scientific || t('Fiche plante')),
      h('section', { class: 'card wide pl-head' }, img, h('div', {},
        h('p', { class: 'muted' }, name),
        h('p', { class: 'pl-warn', role: 'note' }, '⚠ ', t('Une reconnaissance peut se tromper : ne consommez jamais une plante sur la seule foi de cette fiche.')),
        warning ? h('p', { class: 'degraded', role: 'status' }, warning) : null)),
      h('section', { class: 'card wide' }, h('h3', {}, t('Quelle plante ?')),
        v.available ? null : h('p', { class: 'muted' }, t('Écrivez son nom, ou ajoutez votre clé Pl@ntNet (gratuite) pour la reconnaissance automatique :'), ' ', h('a', { href: '#/devices' }, t('Moi › Appareils'))),
        h('p', { class: 'pl-acts' }, seenB, recog), crop, guessBox, props,
        h('div', { class: 'pl-grid' }, ...field('sci', 'Nom latin (ou le nom que vous connaissez)', sp.scientific || ''), ...field('common', 'Noms communs (séparés par des virgules)', (sp.common || []).join(', ')), ...field('family', 'Famille botanique', sp.family || '')),
        h('p', {}, h('button', { type: 'button', class: 'ghost', onclick: ev => run(ev.target, () => save(true)) }, t('Compléter depuis Wikipédia')),
          ' ', h('small', { class: 'muted' }, t('Remplit seulement les rubriques vides.')))),
      h('section', { class: 'card wide' }, h('h3', {}, t('Ce qu’on en sait')), src,
        h('div', { class: 'pl-grid' }, FIELDS.flatMap(([id, label]) => field(id, label, f[id] || '', id === 'notes' || id === 'description' ? 3 : 5)))),
      h('p', { class: 'pl-save' }, h('button', { type: 'button', onclick: ev => run(ev.target, () => save(false), t('Fiche de la plante enregistrée')) }, t('Enregistrer la fiche')),
        ' ', h('a', { class: 'btn ghost', href: '#/plantes' }, t('Toutes mes plantes'))),
      ...(sp.scientific ? [publishBox(sp)] : []));
  };
  const publishBox = sp => {
    const pf = v.parent_fiche || null;
    const minPct = pf ? Math.ceil((pf.remix_min_bps || 0) / 100) : 0;
    const lic = h('select', { 'aria-label': t('Licence') }, [['CC-BY-SA-4.0', 'CC BY-SA'], ['CC-BY-4.0', 'CC BY'], ['CC0-1.0', 'CC0']].map(([val, l]) => h('option', { value: val, selected: pf?.spdx === val }, l)));
    const price = h('input', { type: 'number', min: '0', step: '0.1', value: '0', 'aria-label': t('Prix suggéré (Ẑen)') });
    const shareIn = pf ? h('input', { type: 'number', min: String(minPct), max: '100', value: String(Math.max(40, minPct)), 'aria-label': t('Part du photographe (%)') }) : null;
    const done = h('span', {});
    const pub = async ev => {
      const b = ev.target; b.disabled = true;
      try {
        await save(false);
        const dz = Math.round(parseFloat(price.value || '0') * 10);
        const body = {
          title: sp.common?.[0] ? `${sp.scientific} — ${sp.common[0]}` : sp.scientific,
          kind: 'plant', spdx: lic.value, allow_remix: true, remix_min_bps: 3000,
          pricing: dz > 0 ? { mode: 'hat', suggested_deci_zen: dz } : { mode: 'free' },
          plant_from_photo: path,
          ...(pf ? { parent_fiche_path: pf.path, parent_share_bps: Math.round(parseFloat(shareIn.value || String(minPct)) * 100) } : { file_path: path }),
        };
        await K.api('/api/v1/ucloud/media/remix', { method: 'POST', body });
        K.toast(t('Fiche plante publiée dans le commun'), 1);
        done.replaceChildren(' ', h('a', { class: 'btn ghost', href: '#/plantes?m=pub' }, '🌍 ' + t('Voir mes plantes publiées')));
      } catch (e) { K.toast(e.message, 0); }
      b.disabled = false;
    };
    return h('section', { class: 'card wide' }, h('h3', {}, t('Publier dans le commun')),
      h('p', { class: 'muted' }, t('Vos notes personnelles et votre position GPS exacte ne sont jamais publiées.')),
      pf ? h('p', { class: 'muted' }, t('Photo d’origine par {0} ({1}, minimum {2} %) : publiée sans dupliquer l’image.', pf.author_label || '…', pf.spdx, minPct)) : null,
      h('div', { class: 'pl-grid' },
        h('label', {}, t('Licence')), lic,
        h('label', {}, t('Prix suggéré (Ẑen, 0 = libre)')), price,
        ...(pf ? [h('label', {}, t('Part du photographe (%)')), shareIn] : [])),
      h('p', {}, h('button', { type: 'button', class: 'ghost', onclick: pub }, '🌿 ' + t('Publier dans le commun')), done));
  };
  const save = wiki => {
    const sci = val('sci');
    const fiche = { species: sci ? { scientific: sci, common: val('common').split(',').map(s => s.trim()).filter(Boolean), family: val('family'), gbif } : null, wiki,
      ...(zone && { crop: { x: zone[0], y: zone[1], w: zone[2], h: zone[3] } }) };
    for (const [id] of FIELDS) fiche[id] = val(id);
    if (wiki && !sci) throw new Error(t('Écrivez d’abord le nom de la plante.'));
    return K.api('/api/v1/ucloud/plant/fiche', { method: 'POST', body: { path, lang, fiche } });
  };
  // uPl@ntNet : les fiches déjà vues les plus proches votent ; rien ne part de la station. Il propose, le membre choisit : une
  // proposition ne remplit les champs qu'à son geste, et l'espèce n'est apprise qu'à l'enregistrement de la fiche.
  const guess = async (b, box, choose) => {
    b.disabled = true;
    box.replaceChildren(h('p', { class: 'muted', role: 'status' }, t('uPl@ntNet compare avec ce qu’il a déjà vu…')));
    try {
      const r = await K.api('/api/v1/ucloud/plant/local', { method: 'POST', body: { path, ...(zone && { crop: zone }) } });
      const st = r.status || {}, n = (st.mine || 0) + (st.circle || 0);
      box.replaceChildren(r.guesses.length
        ? h('fieldset', { class: 'pl-props' }, h('legend', {}, '🌱 ', t('D’après {0} fiche(s) déjà vue(s)', n)),
          r.guesses.map(g => h('label', { class: 'pl-prop' }, h('input', { type: 'radio', name: 'pl-prop', onchange: choose(g) }),
            ' ', h('span', {}, h('strong', {}, g.common || g.scientific), ' ', h('em', {}, g.scientific), ` · ${g.score} % · `, t('{0} fiche(s)', g.votes),
              g.circle ? h('small', { class: 'muted' }, ' · ', t('avec le cercle')) : null, g.danger ? h('span', { class: 'pl-bad', title: g.danger }, ' ⚠ ', g.danger) : null))))
        : h('p', { class: 'muted', role: 'status' }, n ? t('uPl@ntNet n’a encore rien vu de semblable. Écrivez son nom et enregistrez : il l’apprendra.') : t('uPl@ntNet n’a encore rien appris. Écrivez son nom et enregistrez : ce sera sa première plante.')));
    } catch (e) { box.replaceChildren(h('p', { class: 'err', role: 'alert' }, e.message)); }
    b.disabled = false;
  };
  // Un geste à la fois : bouton occupé pendant l'appel ; la fiche revenue fait foi.
  const run = async (b, call, ok) => {
    b.disabled = true; b.dataset.label = b.textContent; b.textContent = t('Un instant…');
    try { const r = await call(); v.exists = true; paint(r.fiche, r.warning); if (ok) K.toast(ok, 1); }
    catch (e) { K.toast(e.message); b.disabled = false; b.textContent = b.dataset.label; }
  };
  paint(v.fiche);
}
