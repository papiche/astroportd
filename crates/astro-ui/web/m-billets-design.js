'use strict';
// Concepteur de planche (chargé avec m-billets.js) : on compose le billet — fond, logo, montant, QR — en déplaçant les zones sur
// un aperçu à l'échelle (138 × 60 mm, 6 billets par page A4 paysage) avant de créer quoi que ce soit. La mise en page n'est
// qu'une présentation : elle reste dans ce navigateur et sert à dessiner la planche ; les QR gardent leur contenu.
const W = 138, H = 60, PX = 96 / 25.4, FOLD = 29, KEY = 'bs-design';
const NAMES = { logo: 'Logo', tag: 'Pastille UPlanet', host: 'Adresse affichée', amt: 'Montant', cur: 'Nom de la monnaie', qr1: 'QR À scanner', qr2: 'QR Vérifier', foot: 'Pied du billet' };
const OPTIONAL = ['logo', 'tag', 'host', 'cur', 'foot'];
const RANGE = { logo: [5, 16], tag: [6, 14], host: [6, 14], amt: [12, 34], cur: [6, 20], qr1: [22, 40], qr2: [16, 30], foot: [5, 10] };
const UNIT = { logo: 'mm', qr1: 'mm', qr2: 'mm' };
const STYLES = [['profile', 'Mon Profil'], ['coop', 'Coopérative'], ['eugro', 'Eugro'], ['astroport', 'Astroport']];
// Adresse affichée : du texte seul (les QR gardent leur adresse) ; vide = celle de la station.
const cleanHost = v => String(v ?? '').replace(/[\u0000-\u001f\u007f]/g, '').trim().slice(0, 60);
const defaults = () => ({ style: 'profile', veil: 80, snap: true, host: '', z: {
  logo: { x: 32, y: 3, s: 8, on: true }, tag: { x: 50, y: 3.5, s: 8, on: true }, host: { x: 98, y: 4, s: 8, on: true },
  amt: { x: 32, y: 13, s: 20, on: true }, cur: { x: 32, y: 22.5, s: 12, on: true }, qr1: { x: 60, y: 22, s: 28, on: true }, qr2: { x: 100, y: 28, s: 20, on: true }, foot: { x: 32, y: 54, s: 7, on: true } } });
const num = (v, d, lo, hi) => (Number.isFinite(v) ? Math.min(hi, Math.max(lo, v)) : d);

function load() {
  const L = defaults();
  try {
    const s = JSON.parse(localStorage.getItem(KEY) || 'null');
    if (!s || typeof s !== 'object') return L;
    if (STYLES.some(([k]) => k === s.style)) L.style = s.style;
    L.veil = num(s.veil, L.veil, 0, 100); L.snap = s.snap !== false; L.host = cleanHost(s.host);
    for (const k of Object.keys(L.z)) {
      const o = s.z?.[k]; if (!o) continue;
      L.z[k] = { x: num(o.x, L.z[k].x, 0, W), y: num(o.y, L.z[k].y, 0, H), s: num(o.s, L.z[k].s, RANGE[k][0], RANGE[k][1]), on: OPTIONAL.includes(k) ? o.on !== false : true };
    }
  } catch { /* stockage indisponible : mise en page par défaut */ }
  return L;
}
const save = L => { try { localStorage.setItem(KEY, JSON.stringify(L)); } catch { /* sans conséquence */ } };

// Un QR d'exemple (jamais un vrai code) pour l'aperçu : trois repères et un semis stable.
function fakeQr(seed) {
  const N = 25, ns = 'http://www.w3.org/2000/svg', svg = document.createElementNS(ns, 'svg'), p = document.createElementNS(ns, 'path');
  let r = seed, d = '';
  const bit = () => { r = (r * 1103515245 + 12345) & 0x7fffffff; return (r >> 16) & 1; };
  const finder = (x, y) => x < 7 && y < 7 || x > N - 8 && y < 7 || x < 7 && y > N - 8;
  const ring = (x, y) => { const a = x < 7 ? x : x > N - 8 ? x - (N - 7) : 0, b = y < 7 ? y : y > N - 8 ? y - (N - 7) : 0; return a === 0 || a === 6 || b === 0 || b === 6 || (a >= 2 && a <= 4 && b >= 2 && b <= 4); };
  for (let y = 0; y < N; y++) for (let x = 0; x < N; x++) if (finder(x, y) ? ring(x, y) : bit()) d += `M${x} ${y}h1v1h-1z`;
  svg.setAttribute('viewBox', `0 0 ${N} ${N}`); svg.setAttribute('shape-rendering', 'crispEdges'); p.setAttribute('d', d); svg.append(p);
  return svg;
}

// Pose chaque zone d'une carte selon la mise en page (position en mm, taille propre à la zone).
export function apply(card, L) {
  card.querySelectorAll('[data-z]').forEach(e => {
    const k = e.dataset.z, z = L.z[k]; if (!z) return;
    e.hidden = !z.on; e.style.left = `${z.x}mm`; e.style.top = `${z.y}mm`;
    if (k === 'logo') e.firstChild.style.height = `${z.s}mm`;
    else if (k === 'qr1' || k === 'qr2') { const q = e.querySelector('svg'); q.style.width = q.style.height = `${z.s}mm`; }
    else e.style.fontSize = `${z.s}pt`;
  });
  const v = L.veil / 100, bg = card.dataset.bg, flat = card.dataset.flat;
  // Planche à imprimer : le voile est déjà dans l'image (voir `flatten`), rien de transparent que le pilote d'impression puisse ignorer.
  if (flat) card.style.backgroundImage = `url("${flat}")`;
  else if (bg) card.style.backgroundImage = `linear-gradient(rgba(255,255,255,${v}),rgba(255,255,255,${v})),url("${bg}")`;
}

// Fond + voile blanc **fondus dans une seule image opaque** (JPEG, à 300 dpi, rognée comme `background-size: cover`). À
// l'écran, le voile est une couche semi-transparente ; certains pilotes d'impression l'ignorent et sortent l'image à pleine
// force. Une image déjà éclaircie s'imprime pareil partout. `null` si l'image ne se lit pas (autre origine sans CORS) : la
// planche garde alors le voile en couche.
export function flatten(src, veil) {
  return new Promise(done => {
    if (!src) return done(null);
    const img = new Image(); img.crossOrigin = 'anonymous';
    img.onload = () => {
      try {
        const w = Math.round(W / 25.4 * 300), hh = Math.round(H / 25.4 * 300), c = document.createElement('canvas'); c.width = w; c.height = hh;
        const g = c.getContext('2d'), r = Math.max(w / img.width, hh / img.height), dw = img.width * r, dh = img.height * r;
        g.fillStyle = '#fff'; g.fillRect(0, 0, w, hh); g.drawImage(img, (w - dw) / 2, (hh - dh) / 2, dw, dh);
        g.fillStyle = `rgba(255,255,255,${num(veil, 80, 0, 100) / 100})`; g.fillRect(0, 0, w, hh);
        done(c.toDataURL('image/jpeg', 0.92));
      } catch { done(null); }
    };
    img.onerror = () => done(null); img.src = src;
  });
}

// Un billet : `d` = { strip, q1, q2 (nœuds SVG), amount (nombre et sigle), cur (nom de la monnaie), plane, host, foot, icon, wide, background, fold, scan, verify }.
export function card(K, L, d) {
  const { h } = K, el = h('article', { class: 'bs-bill bd-card' });
  if (d.background) { el.classList.add('bs-img'); el.dataset.bg = d.background; }
  if (d.flat) el.dataset.flat = d.flat;
  const z = (k, ...kids) => h('div', { class: `bd-z bd-${k}` }, ...kids);
  const parts = {
    strip: h('div', { class: 'bd-z bd-strip' }, d.strip, h('span', {}, d.fold)),
    logo: z('logo', d.icon ? h('img', { class: 'bd-logo' + (d.wide ? ' wide' : ''), src: d.icon, alt: '' }) : h('span', {})),
    tag: d.plane ? z('tag', h('b', { class: 'bs-plane' }, d.plane)) : z('tag'),
    host: z('host', d.host), amt: z('amt', d.amount), cur: z('cur', d.cur || ''),
    qr1: z('qr1', h('figure', { class: 'bd-fig' }, d.q1, h('figcaption', {}, d.scan))),
    qr2: z('qr2', h('figure', { class: 'bd-fig' }, d.q2, h('figcaption', {}, d.verify))),
    foot: z('foot', d.foot),
  };
  for (const [k, e] of Object.entries(parts)) { if (k !== 'strip') e.dataset.z = k; el.append(e); }
  parts.qr1.querySelector('svg')?.classList.add('bs-qr'); parts.qr2.querySelector('svg')?.classList.add('bs-qr');
  apply(el, L);
  return el;
}

export function designer(K, { styles = {}, plane = '', host = '', symbol = 'Ẑ', currency = 'Ẑen' }) {
  const { h, t } = K, L = load();
  let sel = 'amt', drag = null, amount = `10 ${symbol}`, money = currency;
  const sample = () => ({ strip: fakeQr(7), q1: fakeQr(11), q2: fakeQr(23), amount, cur: money, plane, host: L.host || host, foot: `g1NdMa…CBk5qU · ${t('valable jusqu’au {0}', '04/01/2027')}`, fold: t('SOUS LE PLI'), scan: t('À scanner'), verify: t('Vérifier'), ...pick() });
  const pick = () => { const s = styles[L.style] || {}; return { icon: s.icon, wide: s.logo_wide, background: s.background }; };
  let cardEl = card(K, L, sample());
  const stage = h('div', { class: 'bd-stage bd-edit' }, cardEl);
  const warn = h('p', { class: 'degraded', role: 'status' });
  const info = h('strong', {}), range = h('input', { type: 'range', id: 'bd-size' }), out = h('output', {});
  const optBox = h('p', { class: 'bd-opts' });
  const rescale = () => { const s = stage.clientWidth / (W * PX) || 1; cardEl.style.transform = `scale(${s})`; stage.style.height = `${H * PX * s}px`; return s; };
  const rect = k => { const z = L.z[k], e = cardEl.querySelector(`[data-z="${k}"]`); return { k, x: z.x, y: z.y, w: e.offsetWidth / PX, h: e.offsetHeight / PX }; };
  const check = () => {
    const rs = Object.keys(L.z).filter(k => L.z[k].on).map(rect), msg = [];
    const hit = (a, b) => a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
    for (let i = 0; i < rs.length; i++) for (let j = i + 1; j < rs.length; j++) {
      const a = rs[i], b = rs[j];
      if ((a.k.startsWith('qr') || b.k.startsWith('qr')) && hit(a, b)) msg.push(t('{0} et {1} se chevauchent : un QR doit rester dégagé pour se lire.', t(NAMES[a.k]), t(NAMES[b.k])));
    }
    for (const r of rs) if (r.x < FOLD) msg.push(t('{0} est sous le pli : il sera caché quand le billet est plié.', t(NAMES[r.k])));
    warn.textContent = msg.join(' '); warn.hidden = !msg.length;
  };
  const mark = () => { cardEl.querySelectorAll('[data-z]').forEach(e => e.classList.toggle('bd-sel', e.dataset.z === sel)); };
  const controls = () => {
    const z = L.z[sel], [lo, hi] = RANGE[sel];
    info.textContent = t(NAMES[sel]); range.min = lo; range.max = hi; range.step = 1; range.value = z.s; out.textContent = `${z.s} ${UNIT[sel] || 'pt'}`; mark();
  };
  const changed = () => { apply(cardEl, L); check(); save(L); };
  const select = k => { sel = k; controls(); };
  range.addEventListener('input', () => { L.z[sel].s = Number(range.value); out.textContent = `${range.value} ${UNIT[sel] || 'pt'}`; clampTo(sel); changed(); });
  const clampTo = k => {
    const e = cardEl.querySelector(`[data-z="${k}"]`), z = L.z[k]; if (!e || e.hidden) return;
    z.x = Math.min(Math.max(0, z.x), Math.max(0, W - e.offsetWidth / PX)); z.y = Math.min(Math.max(0, z.y), Math.max(0, H - e.offsetHeight / PX));
    if (L.snap) { z.x = Math.round(z.x); z.y = Math.round(z.y); }
  };
  const bind = () => {
    cardEl.querySelectorAll('[data-z]').forEach(e => {
      e.tabIndex = 0; e.setAttribute('role', 'button'); e.setAttribute('aria-label', t(NAMES[e.dataset.z]));
      e.addEventListener('focus', () => select(e.dataset.z));
      e.addEventListener('pointerdown', ev => { const k = e.dataset.z; select(k); drag = { k, sx: ev.clientX, sy: ev.clientY, ox: L.z[k].x, oy: L.z[k].y }; e.setPointerCapture?.(ev.pointerId); ev.preventDefault(); });
      e.addEventListener('pointermove', ev => {
        if (!drag) return; const s = rescale() * PX, z = L.z[drag.k];
        z.x = drag.ox + (ev.clientX - drag.sx) / s; z.y = drag.oy + (ev.clientY - drag.sy) / s; clampTo(drag.k); changed();
      });
      const end = () => { drag = null; };
      e.addEventListener('pointerup', end); e.addEventListener('pointercancel', end);
      e.addEventListener('keydown', ev => {
        const k = e.dataset.z, step = ev.shiftKey ? 5 : 1, d = { ArrowLeft: [-step, 0], ArrowRight: [step, 0], ArrowUp: [0, -step], ArrowDown: [0, step] }[ev.key];
        if (!d) return; ev.preventDefault(); L.z[k].x += d[0]; L.z[k].y += d[1]; clampTo(k); changed();
      });
    });
  };
  const rebuild = () => { const n = card(K, L, sample()); cardEl.replaceWith(n); cardEl = n; bind(); rescale(); changed(); mark(); };

  // Fond : un habillage prêt à l'emploi, votre profil ou celui de la coopérative (leurs bandeaux, sans chercher dans les profils).
  const thumbs = h('div', { class: 'bd-thumbs', role: 'radiogroup', 'aria-label': t('Fond et logo') }, STYLES.map(([k, label]) => {
    const b = h('button', { type: 'button', class: 'bd-thumb', role: 'radio', 'data-k': k }, styles[k]?.background ? h('img', { src: styles[k].background, alt: '' }) : h('span', {}), h('small', {}, t(label)));
    b.onclick = () => { L.style = k; mark2(); rebuild(); };
    return b;
  }));
  const mark2 = () => thumbs.querySelectorAll('.bd-thumb').forEach(b => { const on = b.dataset.k === L.style; b.classList.toggle('on', on); b.setAttribute('aria-checked', String(on)); });
  const veil = h('input', { type: 'range', id: 'bd-veil', min: 0, max: 100, step: 5, value: L.veil });
  veil.addEventListener('input', () => { L.veil = Number(veil.value); changed(); });
  const snap = h('input', { type: 'checkbox', id: 'bd-snap' }); snap.checked = L.snap; snap.onchange = () => { L.snap = snap.checked; save(L); };
  for (const k of OPTIONAL) {
    const c = h('input', { type: 'checkbox' }); c.checked = L.z[k].on; c.onchange = () => { L.z[k].on = c.checked; changed(); controls(); };
    optBox.append(h('label', {}, c, ' ', t(NAMES[k])), ' ');
  }
  // Le texte de l'adresse affichée se règle ici ; vide, c'est l'adresse de la station.
  const hostIn = h('input', { id: 'bd-host', type: 'text', maxlength: 60, value: L.host, placeholder: host, autocomplete: 'off', spellcheck: false, 'aria-describedby': 'bd-host-h' });
  hostIn.addEventListener('input', () => { L.host = cleanHost(hostIn.value); const n = cardEl.querySelector('.bd-host'); if (n) n.textContent = L.host || host; changed(); });
  const reset = h('button', { type: 'button' }, t('Remettre la disposition d’origine'));
  reset.onclick = () => { const d = defaults(); L.z = d.z; L.veil = d.veil; L.host = ''; hostIn.value = ''; veil.value = L.veil; optBox.querySelectorAll('input').forEach(c => { c.checked = true; }); rebuild(); controls(); };

  bind(); mark2(); controls();
  const ro = typeof ResizeObserver === 'function' ? new ResizeObserver(() => { rescale(); }) : null; ro?.observe(stage);
  K.cleanup(() => ro?.disconnect());
  queueMicrotask(() => { rescale(); check(); });
  const el = h('section', { class: 'card wide bs-design' }, h('h2', {}, t('Composer mon billet')),
    h('p', { class: 'muted' }, t('Glissez chaque zone (ou choisissez-la au clavier puis les flèches) : l’aperçu est à l’échelle réelle d’un billet. Rien n’est créé tant que vous n’avez pas cliqué sur « Créer la planche ».')),
    thumbs, stage, warn,
    h('div', { class: 'bd-tools' }, h('span', {}, info, ' ', range, ' ', out), h('label', { for: 'bd-veil' }, t('Voile blanc sur le fond'), ' ', veil), h('label', {}, snap, ' ', t('Aimanter au millimètre'))),
    h('p', { class: 'muted' }, t('Éléments affichés :'), ' ', optBox),
    h('p', {}, h('label', { for: 'bd-host' }, t('Adresse affichée'), ' ', hostIn)),
    h('p', { class: 'muted', id: 'bd-host-h' }, t('Texte seul, imprimé sur le billet : les QR gardent l’adresse réelle de la station. Vide : l’adresse de la station.')), h('p', {}, reset));
  return { el, layout: () => L, style: () => L.style, setCurrency(c) { money = c; const n = cardEl.querySelector('.bd-cur'); if (n) { n.textContent = c; check(); } }, setAmount(a) { amount = a; const n = cardEl.querySelector('.bd-amt'); if (n) { n.textContent = a; check(); } } };
}
