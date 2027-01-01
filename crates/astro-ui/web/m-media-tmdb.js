'use strict';
// Médiathèque, présentation « catalogue » : bandeau du soir, étagères qui défilent, fiche riche (fond, affiche, note, distribution,
// infos, langues audio, mots-clés cliquables, « dans la même veine »), filtres. Tout vient des fiches déposées : rien n'est demandé au réseau.

const norm = s => String(s ?? '').normalize('NFD').replace(/[̀-ͯ]/g, '').toLowerCase();

// Index des personnes du catalogue : calculé depuis les fiches (distribution et équipe), jamais écrit ailleurs ni mêlé aux contacts.
// Clé : l'identifiant TMDB de la personne (deux homonymes restent deux personnes) ; sans identifiant (fiche corrigée à la main), le nom.
export const personKey = p => (p.tmdb ? 't' + p.tmdb : 'n:' + norm(p.name));
const JOBS = { cast: 'Acteur', Director: 'Réalisation', Screenplay: 'Scénario', Writer: 'Scénario', Novel: 'Scénario', Producer: 'Production', 'Original Music Composer': 'Musique', 'Director of Photography': 'Photographie', Editor: 'Montage', Creator: 'Création' };
export function peopleIndex(items) {
  const m = new Map();
  const add = (p, it, as, character) => {
    const key = personKey(p), e = m.get(key) || { key, name: p.name, tmdb: p.tmdb, works: [] };
    if (!e.works.some(w => w.it.fiche === it.fiche && w.as === as)) e.works.push({ it, as, character });
    m.set(key, e);
  };
  for (const it of items) {
    if (!['film', 'episode', 'video'].includes(it.type)) continue;
    (it.roles?.length ? it.roles : (it.cast || []).map(name => ({ name }))).forEach(c => add(c, it, 'cast', c.character));
    (it.crew?.length ? it.crew : (it.directors || []).map(name => ({ name, job: 'Director' }))).forEach(c => add(c, it, JOBS[c.job] ? c.job : 'Producer'));
  }
  return m;
}

export function richUi(K, X) {
  const { h, t } = K;
  const names = (type, code) => { try { return new Intl.DisplayNames([K.lang || 'fr'], { type }).of(code) || code; } catch { return code; } };
  const cap = x => x.charAt(0).toLocaleUpperCase(K.lang || 'fr') + x.slice(1);
  const lang = c => cap(names('language', c)), country = c => names('region', c);
  const chan = n => ({ 1: 'mono', 2: '2.0', 6: '5.1', 8: '7.1' }[n] || (n ? n + ' ch' : ''));
  const quality = it => { const v = it.video?.height; return !v ? '' : v >= 2000 ? '4K' : v >= 1000 ? 'Full HD' : v >= 700 ? 'HD' : 'SD'; };
  const hours = m => (m >= 60 ? `${Math.floor(m / 60)} h ${String(m % 60).padStart(2, '0')}` : `${m} min`);
  const when = d => { const x = new Date(d); return Number.isNaN(+x) ? d : x.toLocaleDateString(K.lang || 'fr', { year: 'numeric', month: 'long', day: 'numeric' }); };

  const chip = (label, go) => h('button', { class: 'mm-chip', onclick: go }, label);
  const search = w => chip(w, () => X.search(w));
  const ring = r => {
    const el = h('span', { class: 'mm-ring', role: 'img', 'aria-label': t('Note : {0} sur 10', r.value) }, String(Math.round(r.value * 10)), h('small', {}, '%'));
    el.style.setProperty('--p', String(Math.round(r.value * 10)));
    return el;
  };

  // Image de fond (affiche large de la fiche), posée sans style en ligne.
  const backdrop = (el, it) => {
    const p = it.art?.backdrop || it.art?.still;
    if (p) K.blob(p, false).then(u => { el.style.setProperty('--bd', `url("${u}")`); el.classList.add('has-bd'); }, () => {});
    return el;
  };

  // Carte d'affiche : note en pastille, qualité, titre, année.
  const poster = (it, sub, go) => {
    const b = h('button', { class: 'mm-card', onclick: go }, X.thumb(X.art(it), X.emoji(it.type)));
    if (it.rating) b.append(h('span', { class: 'mm-score-badge' }, '★ ' + it.rating.value));
    const q = quality(it);
    if (q && it.type !== 'music') b.append(h('span', { class: 'mm-q' }, q));
    b.append(h('b', {}, it.title), h('small', { class: 'muted' }, sub || ''));
    return b;
  };

  // Étagère : une ligne qui défile (doigt, molette ou flèches).
  const shelf = (title, cards, sub) => {
    if (!cards.length) return '';
    const row = h('div', { class: 'mm-row', tabindex: 0, role: 'list', 'aria-label': title }, cards.map(c => h('div', { role: 'listitem' }, c)));
    const go = d => row.scrollBy({ left: d * row.clientWidth * 0.85, behavior: 'smooth' });
    return h('section', { class: 'mm-shelf' }, h('div', { class: 'mm-shelf-h' }, h('h2', {}, title, sub ? [' ', h('small', { class: 'muted' }, sub)] : ''), h('span', { class: 'sp' }),
      h('button', { class: 'ghost mm-arrow', 'aria-label': t('Défiler vers la gauche'), onclick: () => go(-1) }, '‹'), h('button', { class: 'ghost mm-arrow', 'aria-label': t('Défiler vers la droite'), onclick: () => go(1) }, '›')), row);
  };

  // Bandeau d'accueil : un film au hasard du jour parmi ceux qui ont une affiche large.
  const banner = films => {
    const pool = films.filter(f => f.art?.backdrop && f.path);
    if (!pool.length) return '';
    const it = pool[Math.floor(Date.now() / 864e5) % pool.length];
    const el = h('section', { class: 'mm-hero mm-banner' }, h('div', { class: 'mm-title' },
      h('small', { class: 'mm-eyebrow' }, t('Ce soir')), h('h2', {}, it.title), facts(it, true), it.tagline || it.overview ? h('p', { class: 'mm-lead' }, it.tagline || it.overview) : '',
      h('p', {}, h('button', { onclick: () => X.play(it) }, '▶ ' + t('Lire')), ' ', h('button', { class: 'ghost', onclick: () => X.detail(it) }, t('Détails')))));
    return backdrop(el, it);
  };

  // Ligne de repères : classification, date, durée, genres.
  const facts = (it, short) => h('p', { class: 'mm-facts' }, it.certification ? h('span', { class: 'mm-cert' }, it.certification) : '',
    it.release_date && !short ? when(it.release_date) : it.year || '', it.runtime_min || it.duration_s ? ' · ' + hours(it.runtime_min || Math.round(it.duration_s / 60)) : '',
    quality(it) ? ' · ' + quality(it) : '', (it.genres || []).length ? [' · ', ...it.genres.slice(0, short ? 3 : 8).flatMap((g, i) => [i ? ' ' : '', short ? g : chip(g, () => X.filter('genre', g))])] : '');

  // Distribution : rangée de cartes avec initiales, nom et rôle.
  const cast = it => {
    const list = it.roles?.length ? it.roles : (it.cast || []).map(name => ({ name }));
    return shelf(t('Distribution'), list.map(c => h('button', { class: 'mm-person', onclick: () => X.person(personKey(c)) },
      h('span', { class: 'mm-face', 'aria-hidden': 'true' }, c.name.split(/\s+/).map(w => w[0]).slice(0, 2).join('').toUpperCase()), h('b', {}, c.name), h('small', { class: 'muted' }, c.character || ''))));
  };

  // « Informations » : les rubriques que la fiche renseigne, rien d'autre.
  const info = it => {
    const rows = [
      [t('Titre original'), it.original_title && it.original_title !== it.title ? it.original_title : ''],
      [t('Langue d\'origine'), it.original_language ? lang(it.original_language) : ''],
      [t('Pays'), (it.countries || []).map(country).join(', ')],
      [t('Sortie'), it.release_date ? when(it.release_date) : ''],
      [t('Production'), (it.companies || []).join(', ')],
      [t('Saga'), it.collection ? search(it.collection) : ''],
      [t('Bandes sonores'), it.audio?.length ? it.audio.map((a, i) => h('span', { class: 'mm-chip static' + (i ? '' : ' on'), title: i ? '' : t('Piste lue par défaut') }, [lang(a.lang), chan(a.channels)].filter(Boolean).join(' · '))) : ''],
      [t('Sous-titres'), (it.subtitles || []).map(s => lang(s.lang || '?')).join(', ')],
      [t('Image'), it.video ? `${it.video.width}×${it.video.height}` : ''],
    ].filter(([, v]) => (Array.isArray(v) ? v.length : v));
    return rows.length ? h('section', { class: 'mm-info' }, h('h2', {}, t('Informations')), h('dl', {}, rows.flatMap(([k, v]) => [h('dt', {}, k), h('dd', {}, v)]))) : '';
  };

  const dirs = it => (it.crew?.length ? it.crew.filter(c => c.job === 'Director') : (it.directors || []).map(name => ({ name })));
  const initials = n => n.split(/\s+/).map(w => w[0]).slice(0, 2).join('').toUpperCase();

  // Page d'une personne : ce qu'elle a fait dans cette médiathèque, par métier.
  const personPage = p => {
    const jobs = [...new Set(p.works.map(w => JOBS[w.as] || 'Production'))];
    const section = job => {
      const ws = p.works.filter(w => (JOBS[w.as] || 'Production') === job).sort((a, b) => (b.it.year || 0) - (a.it.year || 0));
      return h('section', {}, h('h2', {}, t(job), ' ', h('small', { class: 'muted' }, String(ws.length))),
        h('div', { class: 'mm-grid' }, ws.map(w => poster(w.it, [w.it.year, w.character].filter(Boolean).join(' · '), () => X.detail(w.it)))));
    };
    return h('article', { class: 'mm-page' }, h('header', { class: 'mm-hero mm-person-hero' }, h('span', { class: 'mm-face big', 'aria-hidden': 'true' }, initials(p.name)),
      h('div', { class: 'mm-title' }, h('h2', {}, p.name), h('p', { class: 'mm-facts' }, t('{0} œuvre(s) dans votre médiathèque', new Set(p.works.map(w => w.it.fiche)).size), ' · ', jobs.map(j => t(j)).join(', ')))),
      ...jobs.map(section));
  };

  // Onglet « Personnes » : celles du catalogue, les plus présentes d'abord ; la case de recherche les filtre par nom.
  const peopleList = (people, words) => {
    const list = [...people.values()].filter(p => words.every(w => norm(p.name).includes(w))).sort((a, b) => b.works.length - a.works.length || a.name.localeCompare(b.name)).slice(0, 300);
    return list.length ? h('section', {}, h('h2', {}, t('Personnes du catalogue'), ' ', h('small', { class: 'muted' }, String(list.length))),
      h('div', { class: 'mm-grid mm-people' }, list.map(p => h('button', { class: 'mm-person', onclick: () => X.person(p.key) }, h('span', { class: 'mm-face', 'aria-hidden': 'true' }, initials(p.name)), h('b', {}, p.name),
        h('small', { class: 'muted' }, t('{0} œuvre(s)', new Set(p.works.map(w => w.it.fiche)).size)))))) : h('p', { class: 'muted' }, t('Aucune personne ne correspond.'));
  };

  const keywords = it => ((it.keywords || []).length ? h('section', {}, h('h2', {}, t('Mots-clés')), h('p', {}, it.keywords.flatMap(k => [search(k), ' ']))) : '');

  // Dans la même veine : genres, mots-clés, réalisateur et acteurs en commun.
  const similar = (it, items) => {
    const g = new Set(it.genres), k = new Set((it.keywords || []).map(norm)), p = new Set([...(it.directors || []), ...(it.cast || [])]);
    const score = o => o.type === it.type && o.fiche !== it.fiche
      ? (o.genres || []).filter(x => g.has(x)).length * 2 + (o.keywords || []).filter(x => k.has(norm(x))).length + [...(o.directors || []), ...(o.cast || [])].filter(x => p.has(x)).length * 3 + (o.collection && o.collection === it.collection ? 8 : 0) : 0;
    const best = items.map(o => [score(o), o]).filter(([s]) => s >= 2).sort((a, b) => b[0] - a[0]).slice(0, 14).map(x => x[1]);
    return shelf(t('Dans la même veine'), best.map(o => poster(o, o.year, () => X.detail(o))));
  };

  // La fiche : fond + affiche + titre, note, synopsis, puis rangées. `actions` : boutons et blocs propres à la médiathèque.
  const page = (it, visual, actions, items) => {
    const head = h('header', { class: 'mm-hero mm-detail-hero' }, h('div', { class: 'mm-poster' }, visual), h('div', { class: 'mm-title' },
      h('h2', {}, it.title, it.year ? h('small', { class: 'muted' }, ` (${it.year})`) : ''), facts(it),
      it.rating ? h('p', { class: 'mm-rate' }, ring(it.rating), h('span', {}, t('Note des spectateurs'), it.rating.votes ? h('small', { class: 'muted' }, ' · ' + t('{0} avis', it.rating.votes)) : '')) : '',
      it.tagline ? h('p', { class: 'mm-tag' }, it.tagline) : '', ...(it.overview ? [h('h3', {}, t('Synopsis')), h('p', {}, it.overview)] : ['']),
      dirs(it).length ? h('p', {}, h('b', {}, t('Réalisation') + ' : '), dirs(it).flatMap((d, i) => [i ? ' ' : '', chip(d.name, () => X.person(personKey(d)))])) : ''));
    backdrop(head, it);
    return h('article', { class: 'mm-page' }, head, h('div', { class: 'card mm-actions' }, actions.flat(Infinity)), cast(it), info(it), keywords(it), similar(it, items));
  };

  // Filtres et tri : genre, langue audio, ordre. `state` est modifié sur place ; `change` redessine.
  const filters = (items, state, change) => {
    const uniq = f => [...new Set(items.flatMap(f))].sort((a, b) => String(a).localeCompare(String(b)));
    const pick = (label, value, opts, set) => {
      const s = h('select', { 'aria-label': label, onchange: () => { set(s.value); change(); } }, h('option', { value: '' }, label), opts.map(([v, l]) => h('option', { value: v }, l)));
      s.value = value;
      return s;
    };
    return h('div', { class: 'bar mm-filters' },
      pick(t('Tous les genres'), state.genre, uniq(i => i.genres || []).map(g => [g, g]), v => { state.genre = v; }),
      pick(t('Toutes les langues audio'), state.audio, uniq(i => (i.audio || []).map(a => a.lang)).map(c => [c, lang(c)]), v => { state.audio = v; }),
      pick(t('Plus récents d\'abord'), state.sort, [['title', t('Titre')], ['year', t('Année')], ['rating', t('Mieux notés')], ['length', t('Durée')], ['size', t('Plus lourds')]], v => { state.sort = v; }));
  };
  const order = sort => ({ title: (a, b) => a.title.localeCompare(b.title), year: (a, b) => (b.year || 0) - (a.year || 0), rating: (a, b) => (b.rating?.value || 0) - (a.rating?.value || 0),
    length: (a, b) => (b.duration_s || 0) - (a.duration_s || 0), size: (a, b) => (b.size || 0) - (a.size || 0) }[sort] || ((a, b) => (b.added || 0) - (a.added || 0)));

  return { banner, shelf, poster, page, filters, order, lang, quality, hours, personPage, peopleList };
}
