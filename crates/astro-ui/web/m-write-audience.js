'use strict';
// « Qui peut lire » d'une note ou d'un article : la TOUR de Proches › Cercles en miniature. On coche des étages, on nomme des personnes
// de son N¹ / N², on ajoute des groupes de discussion, on écarte quelqu'un ; une ligne dit combien de personnes liront.
// Le serveur calcule les lecteurs (src/proximity.rs::recipients) ; le relai ne livre le texte qu'à eux (NIP-70).
import { LEVELS } from './m-circles.js';

const HUE = { 5: 340, 4: 28, 3: 48, 2: 160, 1: 210 };
const initials = s => (String(s).trim().split(/\s+/).slice(0, 2).map(w => [...w][0] || '').join('') || '?').toUpperCase();
const hueOf = hex => [...String(hex)].reduce((a, c) => (a * 31 + c.charCodeAt(0)) % 360, 7);

/**
 * `me` : réponse de /api/v1/me/blog (`groups`, `near`). `init` : `{ audience, audience_spec }` d'un texte déjà publié.
 * Rend un élément dont `.get()` donne `{ audience: 'public' | 'friends' | 'custom', audience_spec? }` à joindre à la publication.
 */
export function audiencePicker(K, me, init = {}) {
  const { h, t } = K;
  const css = h('link', { rel: 'stylesheet', href: '/ui/m-circles.css' }); document.head.append(css); K.cleanup(() => css.remove());
  const old = String(init.audience || 'public');
  let mode = old === 'friends' ? 'friends' : old === 'custom' || old.startsWith('group:') ? 'custom' : 'public';
  const spec = { circles: [], people: [], groups: [], except: [], ...(init.audience_spec || {}) };
  if (old.startsWith('group:')) spec.groups = [old.slice(6)];
  let v = null, q = '';
  const box = h('div', { class: 'au' });
  const toggle = (list, x) => { const i = list.indexOf(x); i < 0 ? list.push(x) : list.splice(i, 1); };
  const people = () => [...(v?.people || []).map(p => ({ hex: p.hex, label: p.label, level: p.level })), ...(me.near || []).map(p => ({ hex: p.hex, label: p.label, level: 0 }))];
  const label = hex => people().find(p => p.hex === hex)?.label || hex.slice(0, 8);
  const readers = () => {
    const set = new Set((v?.people || []).filter(p => spec.circles.includes(p.level)).map(p => p.hex));
    spec.people.forEach(x => set.add(x)); spec.except.forEach(x => set.delete(x));
    return set.size;
  };
  const chip = (hex, list, cls) => h('button', { type: 'button', class: 'au-chip ' + cls, title: t('Retirer'), onclick: () => { toggle(list, hex); draw(); } }, label(hex), ' ✕');
  const draw = () => {
    const modes = [['public', '🌍', 'Tout le monde'], ['friends', '🤝', 'Mes amis'], ['custom', '🏢', 'À la carte']];
    const bar = h('div', { class: 'au-modes', role: 'group', 'aria-label': t('Qui peut lire') }, modes.map(([k, ico, name]) =>
      h('button', { type: 'button', class: 'ghost', 'aria-pressed': String(mode === k), onclick: () => { mode = k; draw(); } }, `${ico} ${t(name)}`)));
    const parts = [bar];
    if (mode === 'public') parts.push(h('p', { class: 'muted small' }, t('Publié sur votre site : tout le monde peut le lire.')));
    if (mode === 'friends') parts.push(h('p', { class: 'muted small' }, t('Vos amis réciproques seulement, dans leur application ; jamais sur votre site public.')));
    if (mode === 'custom') {
      const byLevel = l => (v?.people || []).filter(p => p.level === l);
      const floors = h('div', { class: 'au-tower' }, LEVELS.map(([l, ico, name]) => {
        const on = spec.circles.includes(l), here = byLevel(l);
        return h('button', { type: 'button', class: 'au-floor' + (on ? ' on' : ''), style: `--h:${HUE[l]}`, 'data-l': l, 'aria-pressed': String(on),
          onclick: () => { toggle(spec.circles, l); draw(); } },
        h('span', { class: 'au-check', 'aria-hidden': 'true' }, on ? '☑' : '☐'), h('span', {}, `${ico} ${t(name)}`),
        h('span', { class: 'au-faces' }, here.slice(0, 6).map(p => h('i', { class: 'au-dot', style: `--fh:${hueOf(p.hex)}`, title: p.label }, initials(p.label))), here.length > 6 ? h('small', { class: 'muted' }, `+${here.length - 6}`) : ''),
        h('small', { class: 'muted' }, String(here.length)));
      }));
      // Personnes nommées : N¹ et N², par leur nom.
      const taken = new Set([...spec.people, ...spec.except]);
      const found = q.trim() ? people().filter(p => !taken.has(p.hex) && p.label.toLowerCase().includes(q.trim().toLowerCase())).slice(0, 6) : [];
      const search = h('input', { type: 'search', placeholder: t('Ajouter une personne (nom)'), 'aria-label': t('Ajouter une personne'), value: q, autocomplete: 'off' });
      search.oninput = () => { q = search.value; const pos = search.selectionStart; draw(); const n = box.querySelector('input[type=search]'); n.focus(); n.setSelectionRange(pos, pos); };
      const inFloors = (v?.people || []).filter(p => spec.circles.includes(p.level) && !spec.except.includes(p.hex));
      const except = h('select', { 'aria-label': t('Sauf…'), onchange: ev => { if (ev.target.value) { spec.except.push(ev.target.value); draw(); } } },
        h('option', { value: '' }, t('Sauf…')), inFloors.map(p => h('option', { value: p.hex }, p.label)));
      const n = readers();
      parts.push(
        h('p', { class: 'muted small' }, t('Cochez les étages qui liront, comme dans Proches › Cercles.')), floors,
        h('div', { class: 'au-names' }, spec.people.map(x => chip(x, spec.people, 'add')), search, found.length ? h('ul', { class: 'au-found' }, found.map(p => h('li', {}, h('button', { type: 'button', class: 'ghost', onclick: () => { spec.people.push(p.hex); q = ''; draw(); } },
          p.label, ' ', h('small', { class: 'muted' }, p.level ? t(LEVELS.find(x => x[0] === p.level)[2]) : t('ami d\'ami')))))) : ''),
        inFloors.length ? h('div', { class: 'au-names' }, spec.except.map(x => chip(x, spec.except, 'del')), except) : '',
        (me.groups || []).length ? h('div', { class: 'au-groups' }, h('b', {}, '👥 ', t('Groupes de discussion')), (me.groups || []).map(g => h('label', { class: 'au-group' },
          h('input', { type: 'checkbox', checked: spec.groups.includes(g.id), onchange: () => { toggle(spec.groups, g.id); draw(); } }), ' ', g.name || t('Groupe'), ' ', h('small', { class: 'muted' }, `(${g.members})`)))) : '',
        h('p', { class: 'au-sum' + (n || spec.groups.length ? '' : ' warn') }, n || spec.groups.length
          ? [`🔒 ${n === 1 ? t('1 personne lira') : t('{0} personnes liront', n)}`, spec.groups.length ? ' ' + t('+ {0} groupe(s)', spec.groups.length) : '', ' · ', t('texte chiffré : seules ces personnes peuvent le lire ; jamais sur votre site public.')]
          : t('Personne n\'est coché : cochez un étage, nommez quelqu\'un ou choisissez un groupe.')));
    }
    box.replaceChildren(...parts);
  };
  draw();
  K.api('/api/v1/me/circles').then(x => { v = x; draw(); }, () => {});
  box.get = () => (mode === 'custom' ? { audience: 'custom', audience_spec: { circles: spec.circles, people: spec.people, groups: spec.groups, except: spec.except } } : { audience: mode });
  return box;
}
