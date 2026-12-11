'use strict';
// Proches › Cercles (#/cercles) : une TOUR de cinq étages (Famille en haut, Contact en bas) où l'on monte ou descend ses proches
// (glisser un visage, ou ▲ ▼ au clavier), et trois portes réglables (écrire, sonner, fichiers) : chacune s'ouvre à partir d'un étage
// (src/proximity.rs).
// Privé : chiffré pour le membre seul, jamais dans sa liste de contacts publique. Par défaut, un ami réciproque est « Ami »,
// une personne suivie sans retour « Contact » : on ne range que les exceptions, d'un geste (un menu par personne).
export const LEVELS = [[5, '🏠', 'Famille'], [4, '💛', 'Proche'], [3, '🤝', 'Ami'], [2, '👋', 'Connaissance'], [1, '📇', 'Contact']];
const SAYS = {
  5: 'Ceux sur qui vous comptez en toutes circonstances.', 4: 'Vos intimes.', 3: 'Vos amis : tout ami réciproque commence ici.',
  2: 'Des personnes que vous connaissez un peu.', 1: 'Vous les suivez, sans plus.',
};

/** Menu du cercle d'une personne ; `onPick(niveau)` à chaque choix. */
export function levelSelect(K, p, onPick) {
  const { h, t } = K;
  return h('select', { 'aria-label': t('Cercle de {0}', p.label), onchange: ev => onPick(Number(ev.target.value)) },
    LEVELS.map(([l, ico, name]) => h('option', { value: l, selected: l === p.level }, `${ico} ${t(name)}`)));
}

// Toile de confiance N² (astro_economy::wot) : seules les rencontres prouvées (code scanné face à face) y font entrer.
// Repliée en bas de page : c'est un horizon (le dividende), pas le geste du jour ; son état tient dans le titre.
function web(K, w) {
  const { h, t } = K, short = w.certs < w.needed;
  const state = w.root || w.member ? '✓' : t('{0} sur {1}', w.certs, w.needed);
  return h('details', { class: 'card wide fold', id: 'ci-wot' }, h('summary', {}, '🕸️ ', t('Toile de confiance'), ' ', h('small', { class: 'muted' }, t('rencontres prouvées : {0}', state))),
    w.root ? h('p', { class: 'ok' }, t('Capitaine : vous en êtes membre d\'office ; vos rencontres y font entrer les autres.'))
      : w.member ? h('p', { class: 'ok' }, h('strong', {}, '✓ ', t('Vous êtes dans la toile : {0} rencontres prouvées avec des membres.', w.certs)))
        : h('p', {}, h('strong', {}, t('Rencontres prouvées avec des membres : {0} sur {1}.', w.certs, w.needed)), ' ',
          short ? t('Montrez votre code « Se rencontrer » à des membres : chaque code scanné face à face compte.')
            : t('C\'est assez, mais dans un même coin de la toile : rencontrez des membres d\'autres groupes.')),
    w.certifiers.length ? h('p', { class: 'muted' }, t('Vous y tiennent : {0}.', w.certifiers.join(', '))) : '',
    h('p', { class: 'muted small' }, t('La toile compte {0} membres. Elle préparera un dividende universel entre nous ; il n\'est pas encore actif.', w.web.members)));
}

// Droits réglables (clés de src/proximity.rs::RIGHTS) : icône, ce que ça permet.
// [icône, nom court, « Me … », verbe]
const RIGHTS = { chat: ['💬', 'Écrire', 'Me écrire', 'Écrire'], call: ['📞', 'Sonner', 'Me faire sonner', 'Faire sonner'], files: ['📎', 'Fichiers', 'Me envoyer des fichiers', 'Envoyer des fichiers'] };
const rname = (K, r) => K.t((RIGHTS[r.right] || [])[2] || r.name);
const HUE = { 5: 340, 4: 28, 3: 48, 2: 160, 1: 210 };
const initials = s => (String(s).trim().split(/\s+/).slice(0, 2).map(w => [...w][0] || '').join('') || '?').toUpperCase();
const hueOf = hex => [...String(hex)].reduce((a, c) => (a * 31 + c.charCodeAt(0)) % 360, 7);
const nameOf = l => LEVELS.find(x => x[0] === l)[2];

export default async function circles(root, K) {
  const { h, t, api } = K;
  const css = h('link', { rel: 'stylesheet', href: '/ui/m-circles.css' }); document.head.append(css); K.cleanup(() => css.remove());
  let w = null, sel = null, fl = null;
  const draw = v => {
    const rights = v.rights || [], who = v.people.find(p => p.hex === sel) || null;
    const move = (p, level) => level < 1 || level > 5 || level === p.level ? 0 : (sel = p.hex, api('/api/v1/me/circles', { method: 'POST', body: { hex: p.hex, level } })
      .then(n => { draw(n); K.toast(t('{0} : {1}', p.label, t(nameOf(level))), 1); }, e => K.toast(e.message, 0)));
    const setRight = (r, min) => api('/api/v1/me/circles/right', { method: 'POST', body: { right: r.right, min } })
      .then(n => { draw(n); K.toast(t('{0} : à partir de {1}', rname(K, r), t(nameOf(min))), 1); }, e => K.toast(e.message, 0));
    // Un visage : glisser vers un autre étage (souris, doigt) ; ↑ ↓ au clavier ; toucher = voir ses droits.
    const face = p => {
      const b = h('button', { type: 'button', class: 'ci-face' + (p.hex === sel ? ' on' : '') + (p.friends ? '' : ' pending'), style: `--fh:${hueOf(p.hex)}`,
        title: p.label, 'aria-label': t('{0}, cercle {1}. Flèches haut et bas pour le changer.', p.label, t(nameOf(p.level))) }, initials(p.label));
      let from = null;
      b.addEventListener('pointerdown', ev => { from = { x: ev.clientX, y: ev.clientY, on: false }; b.setPointerCapture(ev.pointerId); });
      b.addEventListener('pointermove', ev => {
        if (!from) return;
        const dx = ev.clientX - from.x, dy = ev.clientY - from.y;
        if (!from.on && Math.hypot(dx, dy) < 8) return;
        from.on = true; b.classList.add('drag'); b.style.transform = `translate(${dx}px,${dy}px)`;
        document.querySelectorAll('.ci-floor').forEach(f => f.classList.remove('over'));
        b.style.pointerEvents = 'none'; const f = document.elementFromPoint(ev.clientX, ev.clientY)?.closest('.ci-floor'); b.style.pointerEvents = ''; f?.classList.add('over');
      });
      const end = ev => {
        if (!from) return;
        const was = from; from = null; b.classList.remove('drag'); b.style.transform = '';
        if (!was.on) { sel = p.hex; draw(v); return; }
        b.style.pointerEvents = 'none'; const f = document.elementFromPoint(ev.clientX, ev.clientY)?.closest('.ci-floor'); b.style.pointerEvents = '';
        document.querySelectorAll('.ci-floor').forEach(x => x.classList.remove('over'));
        if (f) move(p, Number(f.dataset.l)); else draw(v);
      };
      b.addEventListener('pointerup', end); b.addEventListener('pointercancel', () => { from = null; b.classList.remove('drag'); b.style.transform = ''; });
      b.addEventListener('keydown', ev => { if (ev.key === 'ArrowUp' || ev.key === 'ArrowDown') { ev.preventDefault(); move(p, p.level + (ev.key === 'ArrowUp' ? 1 : -1)); } });
      return b;
    };
    const PRESETS = [['Prudent', { chat: 3, call: 4, files: 4 }], ['Équilibré', {}], ['Ouvert', { chat: 1, call: 1, files: 2 }]];
    const preset = ([name, set]) => Promise.all(rights.map(r => api('/api/v1/me/circles/right', { method: 'POST', body: { right: r.right, min: set[r.right] ?? null } })))
      .then(() => api('/api/v1/me/circles')).then(n => { draw(n); K.toast(t('Portes : {0}', t(name)), 1); }, e => K.toast(e.message, 0));
    const same = set => rights.every(r => r.min === (set[r.right] ?? r.default));
    const floor = ([l, ico, name]) => {
      const here = v.people.filter(p => p.level === l);
      return h('div', { class: 'ci-floor' + (l === fl && !who ? ' picked' : ''), 'data-l': l, style: `--h:${HUE[l]}` },
        h('button', { type: 'button', class: 'ci-name', title: t('Voir ce qui est relié à cet étage'), onclick: () => { fl = l; sel = null; draw(v); } }, h('span', { class: 'ci-ico', 'aria-hidden': 'true' }, ico), h('strong', {}, t(name)), h('small', { class: 'muted' }, String(here.length)), h('small', { class: 'muted ci-says' }, t(SAYS[l]))),
        h('div', { class: 'ci-faces' }, here.length ? here.map(face) : h('span', { class: 'muted small' }, t('vide'))),
        rights.map(r => h('button', { type: 'button', class: 'ci-lane' + (l >= r.min ? ' on' : '') + (l === r.min ? ' edge' : ''), 'aria-pressed': String(l >= r.min),
          title: t('{0} : à partir de {1}', rname(K, r), t(nameOf(l))), 'aria-label': t('{0} : à partir de {1}', rname(K, r), t(nameOf(l))),
          onclick: () => l !== r.min && setRight(r, l) }, l === r.min ? (RIGHTS[r.right] || ['•'])[0] : '')));
    };
    const tower = h('div', { class: 'ci-tower' },
      h('div', { class: 'ci-head' }, h('span', {}, ''), h('span', {}, ''),
        rights.map(r => { const [i] = RIGHTS[r.right] || ['•']; return h('span', { class: 'ci-doorname', title: rname(K, r) }, i); })),
      h('div', { class: 'ci-stack' }, LEVELS.map(floor)));
    const facts = fl ? (v.floors || []).find(f => f.level === fl) : null;
    const fcard = () => { const [, ico, name] = LEVELS.find(x => x[0] === fl), here = v.people.filter(p => p.level === fl);
      return h('section', { class: 'card ci-detail' },
        h('h3', {}, `${ico} ${t(name)}`), h('p', { class: 'muted' }, t(SAYS[fl])),
        h('ul', { class: 'ci-can' },
          h('li', {}, '👥 ', t('{0} personnes', here.length), facts && facts.met ? [' · ', h('span', { class: 'ok' }, '✓ ', t('{0} rencontrées en personne', facts.met))] : ''),
          facts ? h('li', {}, '💬 ', t('{0} messages envoyés · {1} reçus (30 jours)', facts.msgs_out, facts.msgs_in)) : '',
          facts ? h('li', {}, '📰 ', t('{0} articles réservés lui sont destinés', facts.articles)) : '',
          facts ? h('li', {}, '📎 ', t('{0} fichiers donnés · {1} reçus (30 jours)', facts.files_out || 0, facts.files_in || 0)) : '',
          rights.map(r => { const ok = fl >= r.min; return h('li', { class: ok ? 'ok' : 'muted' }, ok ? '✓ ' : '✗ ', (RIGHTS[r.right] || [''])[0], ' ', t((RIGHTS[r.right] || [])[3] || r.name)); })),
        here.length ? h('p', { class: 'ci-names' }, here.map(p => h('button', { type: 'button', class: 'ghost', onclick: () => { sel = p.hex; draw(v); } }, p.label))) : h('p', { class: 'muted' }, t('Personne à cet étage pour l\'instant : glissez-y un visage.'))); };
    const detail = !who && fl ? fcard() : who ? h('section', { class: 'card ci-detail' },
      h('h3', {}, h('span', { class: 'ci-face static', style: `--fh:${hueOf(who.hex)}`, 'aria-hidden': 'true' }, initials(who.label)), ' ', who.label),
      h('p', { class: 'muted' }, t('Cercle : {0}', t(nameOf(who.level))), who.ranked ? '' : ' · ' + t('rangé par défaut'),
        who.met_verified ? [' · ', h('span', { class: 'ok' }, '✓ ', t('rencontré en personne'))] : '', who.friends ? '' : [' · ', h('span', {}, '⏳ ', t('pas encore réciproque'))]),
      h('p', { class: 'ck-acts' },
        h('button', { type: 'button', class: 'ck-btn', disabled: who.level >= 5, onclick: () => move(who, who.level + 1) }, '▲ ', t('Monter')),
        h('button', { type: 'button', class: 'ck-btn ghost', disabled: who.level <= 1, onclick: () => move(who, who.level - 1) }, '▼ ', t('Descendre'))),
      h('ul', { class: 'ci-can' }, rights.map(r => { const ok = who.level >= r.min; return h('li', { class: ok ? 'ok' : 'muted' }, ok ? '✓ ' : '✗ ', (RIGHTS[r.right] || [''])[0], ' ', t((RIGHTS[r.right] || [])[3] || r.name), ok ? '' : ' — ' + t('à partir de {0}', t(nameOf(r.min)))); }))
    ) : h('section', { class: 'card ci-detail muted' }, h('p', {}, '👆 ', t('Touchez un visage pour voir ce qu\'il peut faire chez vous, ou glissez-le vers un autre étage.')));
    root.replaceChildren(
      h('p', { class: 'muted' }, '🔒 ', t('Montez ou descendez vos proches : plus un proche est haut, plus il a de droits chez vous. C\'est privé : personne, pas même eux, ne sait où vous les avez rangés.')),
      v.people.length ? h('div', { class: 'ci-wrap' }, tower, detail) : h('div', { class: 'card' }, h('p', {}, t('Vous ne suivez encore personne.')), h('p', { class: 'ck-acts' }, h('a', { class: 'ck-btn', href: '#/people' }, '👥 ' + t('Ouvrir mon carnet')))),
      v.people.length ? h('p', { class: 'ck-acts ci-presets' }, h('span', { class: 'muted' }, t('Réglage rapide des portes :')), PRESETS.map(pr => h('button', { type: 'button', class: 'ck-btn ' + (same(pr[1]) ? '' : 'ghost'), 'aria-pressed': String(same(pr[1])), onclick: () => preset(pr) }, t(pr[0])))) : '',
      v.people.length ? h('p', { class: 'ci-legend' }, rights.map(r => h('span', {}, (RIGHTS[r.right] || ['•'])[0], ' ', t((RIGHTS[r.right] || [])[1] || r.name), ' ', t('dès {0}', t(nameOf(r.min)))))) : '',
      v.people.length ? h('p', { class: 'muted small' }, t('Les trois colonnes de droite sont vos portes : touchez un étage pour dire à partir d\'où la porte s\'ouvre. Elles ne règlent que ce que votre station accepte ; vous ne pouvez pas empêcher les autres de ranger vos proches à leur façon.')) : '',
      h('p', { class: 'ck-acts' }, h('a', { class: 'ck-btn', href: '#/rencontre' }, '🤝 ' + t('Se rencontrer'))),
      w ? web(K, w) : '');
  };
  try { const [v, x] = await Promise.all([api('/api/v1/me/circles'), api('/api/v1/me/wot').catch(() => null)]); w = x; draw(v); }
  catch (e) { root.replaceChildren(h('p', { class: 'err', role: 'alert' }, e.message)); }
}
