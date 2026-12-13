'use strict';
// Modèle « Carnet » : lit le blog du membre dans blog.json (format astroport-blog/1, voir site-templates/LISEZMOI.md) et l'affiche.
// Aucune donnée n'est écrite dans ce fichier : le même modèle sert à tous les membres.
(() => {
  const $ = id => document.getElementById(id);
  const main = $('main');
  const el = (tag, attrs, ...kids) => {
    const e = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs || {})) if (v != null && v !== false) e.setAttribute(k, v);
    e.append(...kids.flat().filter(k => k != null && k !== false));
    return e;
  };
  // Le HTML des articles et des notes vient de la station, déjà nettoyé (aucun script, aucun HTML brut du membre).
  const html = s => [...new DOMParser().parseFromString(s || '', 'text/html').body.childNodes];
  const day = ts => new Date(ts * 1000).toLocaleDateString(document.documentElement.lang || 'fr', { day: 'numeric', month: 'long', year: 'numeric' });
  const size = n => n < 1024 ? `${n} o` : n < 1048576 ? `${Math.round(n / 1024)} Ko` : `${(n / 1048576).toFixed(1)} Mo`;

  // blog.json est à la racine du site ; le modèle peut être rangé plus bas (démonstration chez son auteur) : on remonte.
  async function load() {
    for (const up of ['', '../', '../../', '../../../']) {
      try {
        const r = await fetch(up + 'blog.json', { cache: 'no-cache' });
        if (r.ok) return { blog: await r.json(), root: up };
      } catch { /* dossier suivant */ }
    }
    return null;
  }

  function header(b, root) {
    const p = b.profile;
    document.title = p.name;
    $('name').textContent = p.name;
    $('about').textContent = p.about || '';
    if (p.picture) { $('picture').src = p.picture; $('picture').hidden = false; document.body.classList.add('has-pic'); }
    if (p.banner) { $('banner').style.backgroundImage = `url("${encodeURI(p.banner)}")`; document.body.classList.add('has-banner'); }
    $('feed').href = b.links.feed;
    $('join').href = b.links.register;
  }

  const views = {
    articles(b, root) {
      if (!b.articles.length) return [el('p', { class: 'muted' }, 'Pas encore d’article.')];
      return b.articles.map(a => el('article', { class: 'card' },
        a.image ? el('img', { src: a.image, alt: '', loading: 'lazy', class: 'cover' }) : null,
        el('h2', {}, el('a', { href: `#/a/${encodeURIComponent(a.slug)}` }, a.title)),
        el('p', { class: 'muted' }, `${day(a.published)} · ${a.minutes} min de lecture`),
        el('p', {}, a.summary),
        a.tags.length ? el('p', { class: 'tags' }, a.tags.map(t => el('span', {}, '#' + t))) : null));
    },
    async article(b, root, slug) {
      const a = b.articles.find(x => x.slug === slug);
      if (!a) return [el('p', {}, 'Article introuvable.')];
      const full = await fetch(a.json).then(r => r.json()).catch(() => null);
      return [el('article', { class: 'read' },
        el('p', {}, el('a', { href: '#/' }, '← Tous les articles')),
        el('h1', {}, a.title),
        el('p', { class: 'muted' }, `${day(a.published)} · ${a.minutes} min de lecture`),
        a.image ? el('img', { src: a.image, alt: '', class: 'cover' }) : null,
        el('div', { class: 'prose' }, full ? html(full.html) : el('p', {}, a.summary)),
        el('p', {}, el('a', { href: a.url }, 'Lire et répondre sur la page de l’article')))];
    },
    notes(b) {
      if (!b.notes.length) return [el('p', { class: 'muted' }, 'Pas encore de note.')];
      return b.notes.map(n => el('article', { class: 'card note' }, el('div', { class: 'prose' }, html(n.html)), el('p', { class: 'muted' }, day(n.created))));
    },
    fichiers(b, root) {
      const list = b.files.filter(f => !['index.html', 'style.css', 'carnet.js', 'modele.json', 'apercu.svg'].includes(f.name));
      if (!list.length) return [el('p', { class: 'muted' }, 'Aucun fichier publié.')];
      return [el('ul', { class: 'files' }, list.map(f => el('li', {}, el('a', { href: f.url }, (f.dir ? '📁 ' : '📄 ') + f.name), f.dir ? null : el('small', { class: 'muted' }, size(f.size)))))];
    },
  };

  async function show(b, root) {
    const [, what, arg] = (location.hash || '#/').split('/');
    const view = what === 'a' ? await views.article(b, root, decodeURIComponent(arg || '')) : views[what || 'articles'] ? await views[what || 'articles'](b, root) : views.articles(b, root);
    main.replaceChildren(...view);
    for (const a of document.querySelectorAll('.menu a')) a.toggleAttribute('aria-current', a.getAttribute('href') === `#/${what === 'a' ? '' : what || ''}`);
    if (what === 'a') window.scrollTo(0, 0);
  }

  // La bulle « 🙋 Un coup de main ? » de la station, quand le membre l'a ouverte.
  function bubble(b) {
    if (!b.hello) return;
    document.body.append(el('script', { src: b.hello.src, defer: true, 'data-for': b.hello.for }));
  }

  load().then(got => {
    if (!got) { main.replaceChildren(el('p', {}, 'Ce modèle lit blog.json à la racine du site : installez-le depuis « Mon site public ».')); return; }
    header(got.blog, got.root);
    show(got.blog, got.root);
    bubble(got.blog);
    addEventListener('hashchange', () => show(got.blog, got.root));
  });
})();
