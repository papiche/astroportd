'use strict';
// « Qui est-ce ? » : une case qui complète avec les fiches du carnet (nom, société, email : la recherche du carnet côté
// station, sans accents ni casse). Deux fiches du même nom restent deux choix, chacune avec ce qui la distingue ; une nouvelle
// fiche ne se crée que si on la choisit. Clavier : ↑ ↓ parcourent, Entrée choisit, Échap ferme la liste.
// Rend { el, focus } ; `onPick` reçoit la cible du rangement : { name, contact } (une fiche) ou { name, new: true }.
const norm = s => s.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase().replace(/\s+/g, ' ').trim();
let seq = 0;

export default function facePick(K, { onPick, label }) {
  const { h, t } = K, id = 'fp' + ++seq;
  const inp = h('input', { type: 'text', id: id + '-i', role: 'combobox', 'aria-autocomplete': 'list', 'aria-expanded': 'false', 'aria-controls': id + '-l',
    autocomplete: 'off', maxlength: 80, placeholder: t('Nom, prénom, société…'), 'aria-label': label || t('Qui est-ce ?'), 'data-1p-ignore': '' });
  const list = h('ul', { id: id + '-l', role: 'listbox', class: 'fp-list', hidden: true, 'aria-label': t('Fiches du carnet') });
  const said = h('small', { class: 'muted fp-more', role: 'status' });
  let opts = [], at = -1, asked = 0, timer = 0;
  const shown = () => !list.hidden;
  const mark = () => {
    [...list.children].forEach((li, i) => li.setAttribute('aria-selected', String(i === at)));
    if (at >= 0) inp.setAttribute('aria-activedescendant', `${id}-o${at}`); else inp.removeAttribute('aria-activedescendant');
    list.children[at]?.scrollIntoView?.({ block: 'nearest' });
  };
  const close = () => { list.hidden = true; inp.setAttribute('aria-expanded', 'false'); at = -1; mark(); };
  const choose = o => { if (!o) return; close(); onPick(o.target); };
  // Rang : le nom exact, puis un mot du nom qui commence par ce qui est tapé, puis le reste (société, email…).
  const rank = (c, q) => { const n = norm(c.name || ''); return n === q ? 0 : n.startsWith(q) ? 1 : n.split(' ').some(w => w.startsWith(q)) ? 2 : 3; };
  function draw(q, cards) {
    const nq = norm(q), sorted = cards.filter(c => c.name).sort((a, b) => rank(a, nq) - rank(b, nq) || a.name.localeCompare(b.name));
    const top = sorted.slice(0, 6), names = new Map();
    for (const c of top) names.set(norm(c.name), (names.get(norm(c.name)) || 0) + 1);
    opts = top.map(c => ({
      target: { name: c.name, ...(c.uid && { contact: c.uid }) },
      main: c.name + (c.me ? ' · ' + t('moi') : ''),
      // Ce qui distingue deux fiches du même nom ; sinon, seulement la société.
      sub: [c.org, names.get(norm(c.name)) > 1 && (c.emails?.[0] || c.phones?.[0]?.value), c.faces ? t('{0} visage(s)', c.faces) : ''].filter(Boolean).join(' · '),
    }));
    if (!sorted.some(c => norm(c.name) === nq)) opts.push({ target: { name: q.trim(), new: true }, main: '＋ ' + t('Nouvelle fiche « {0} »', q.trim()), sub: '' });
    list.replaceChildren(...opts.map((o, i) => h('li', { id: `${id}-o${i}`, role: 'option', class: o.target.new ? 'fp-new' : '', onpointerdown: e => e.preventDefault(), onclick: () => choose(o) },
      h('span', {}, o.main), o.sub ? h('small', { class: 'muted' }, o.sub) : '')));
    said.textContent = sorted.length > top.length ? t('{0} autres fiches : précisez le nom', sorted.length - top.length) : '';
    at = 0; list.hidden = false; inp.setAttribute('aria-expanded', 'true'); mark();
  }
  // Une réponse arrivée après une autre plus récente est ignorée ; une panne n'est jamais prise pour un carnet vide.
  async function search() {
    const q = inp.value.trim(), me = ++asked;
    if (!q) { close(); said.textContent = ''; return; }
    try {
      const r = await K.api('/api/v1/book?q=' + encodeURIComponent(q));
      if (me === asked) draw(q, r.contacts || []);
    } catch (e) {
      if (me !== asked) return;
      draw(q, []); said.replaceChildren(t('Carnet indisponible : {0}', e.message), ' ', h('button', { type: 'button', class: 'link', onclick: search }, t('Réessayer')));
    }
  }
  inp.addEventListener('input', () => { clearTimeout(timer); timer = setTimeout(search, 160); });
  inp.addEventListener('keydown', e => {
    if (e.isComposing) return;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (!shown()) { search(); return; }
      at = (at + (e.key === 'ArrowDown' ? 1 : -1) + opts.length) % opts.length; mark();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      if (shown() && opts[at]) choose(opts[at]); else if (inp.value.trim()) search();
    } else if (e.key === 'Escape' && shown()) { e.preventDefault(); e.stopPropagation(); close(); }
  });
  inp.addEventListener('blur', () => setTimeout(close, 150));
  if (!document.querySelector('link[href="/ui/m-facepick.css"]')) document.head.append(h('link', { rel: 'stylesheet', href: '/ui/m-facepick.css' }));
  return { el: h('div', { class: 'fp' }, inp, list, said), focus: () => inp.focus() };
}
