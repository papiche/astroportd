'use strict';
// « 🙋 Un coup de main ? », côté visiteur, barreaux ② et ③ (docs/design/ACCUEIL.md) : chargé par hello.js seulement quand le
// visiteur accepte d'être guidé, montre son écran ou ouvre la visio.
// - Guider : on dit **où** est le visiteur (chemin, élément actif, défilement, champ rempli ou valide), jamais ce qu'il tape.
// - Moment privé (champ mot de passe ou code à usage unique, ou élément visible sous [data-hello-private]) : on ne dit plus que
//   « privé », et l'écran partagé passe au noir.
// - Le pointeur de l'accompagnant est dessiné ici, dans l'ombre de <astro-hello> (CSSOM : aucun style en ligne).
import { servers, offer } from './call-core.js';

const THROTTLE = 300, RING_MS = 6000;

// Sélecteur stable d'un élément : #id, sinon [name], sinon un chemin court de balises.
export function selector(el) {
  if (!el || el === document.body || !(el instanceof Element)) return '';
  if (el.id && /^[A-Za-z][\w-]{0,60}$/.test(el.id)) return '#' + el.id;
  const name = el.getAttribute('name');
  if (name && /^[\w-]{1,60}$/.test(name)) return `${el.localName}[name="${name}"]`;
  const path = [];
  for (let e = el; e && e !== document.body && path.length < 5; e = e.parentElement) {
    if (e.id && /^[A-Za-z][\w-]{0,60}$/.test(e.id)) { path.unshift('#' + e.id); break; }
    const same = e.parentElement ? [...e.parentElement.children].filter(c => c.localName === e.localName) : [];
    path.unshift(same.length > 1 ? `${e.localName}:nth-of-type(${same.indexOf(e) + 1})` : e.localName);
  }
  return path.join(' > ');
}

const secret = el => el instanceof HTMLInputElement && (el.type === 'password' || /password|one-time-code/.test(el.autocomplete || ''));
const shown = el => el.getClientRects().length > 0 && !el.closest('[hidden]');

// Moment privé : le champ actif est secret, ou une zone privée est à l'écran.
export function isPrivate(active) {
  if (secret(active) || active?.closest?.('[data-hello-private]')) return true;
  return [...document.querySelectorAll('[data-hello-private]')].some(shown);
}

function labelOf(el) {
  if (!(el instanceof Element)) return '';
  const l = el.getAttribute('aria-label') || (el.id && document.querySelector(`label[for="${CSS.escape(el.id)}"]`)?.textContent) || el.closest('label')?.textContent || el.getAttribute('placeholder') || (el.localName === 'button' || el.localName === 'a' ? el.textContent : '');
  return (l || '').replace(/\s+/g, ' ').trim().slice(0, 120);
}

export function start(ctx) {
  // ctx : { api, h, t, shadow, name: () => nom de l'accompagnant, onPrivate(bool), onMedia(kind, on) }
  const { api, h, t, shadow } = ctx;
  let guiding = false, timer = 0, last = '', priv = false;
  const pcs = {}; // media → { pc, stream, video }

  // ── ② Guider ──
  function view() {
    timer = 0;
    const a = document.activeElement, p = isPrivate(a);
    if (p !== priv) { priv = p; ctx.onPrivate(p); Object.values(pcs).forEach(m => m.stream?.getVideoTracks().forEach(tr => { if (m.media === 'screen') tr.enabled = !p; })); }
    if (!guiding) return;
    const max = document.documentElement.scrollHeight - innerHeight;
    const form = a && a !== document.body && 'value' in a && a.localName !== 'button';
    const v = p ? { private: true, path: location.pathname } : {
      path: location.pathname, scroll: max > 0 ? Math.round(scrollY / max * 100) / 100 : 0, el: selector(a), label: labelOf(a),
      valid: form && a.checkValidity ? a.checkValidity() : null, filled: form ? !!a.value : null,
      step: (a?.closest?.('section, form, fieldset, main')?.querySelector('h1, h2, h3, legend')?.textContent || document.title || '').trim().slice(0, 120),
    };
    const key = JSON.stringify(v);
    if (key === last) return;
    last = key;
    api('view', { method: 'POST', body: key }).catch(() => {});
  }
  const soon = () => { if (!timer) timer = setTimeout(view, THROTTLE); };
  for (const ev of ['focusin', 'input', 'change', 'scroll']) addEventListener(ev, soon, { passive: true, capture: true });
  const watcher = new MutationObserver(soon); // une zone privée qui apparaît (écran de résultat de /register)
  watcher.observe(document.body, { subtree: true, attributes: true, attributeFilter: ['hidden', 'class'], childList: true });

  // Pointeur : un anneau autour de l'élément montré, ou à l'endroit de l'écran partagé.
  const ring = h('div', { class: 'ring', hidden: true, 'aria-hidden': 'true' }, h('span', { class: 'ring-name' }));
  shadow.append(ring);
  let ringTimer = 0;
  function point(d) {
    clearTimeout(ringTimer);
    if (d.clear) { ring.hidden = true; return; }
    let r;
    if (d.el) {
      let el = null;
      try { el = document.querySelector(d.el); } catch { /* sélecteur invalide */ }
      if (!el) return;
      // Centré dans la partie libre de l'écran (au-dessus du panneau ouvert : sur téléphone, il en couvre le bas).
      const r0 = el.getBoundingClientRect(), free = ctx.free();
      scrollBy({ top: r0.top - Math.max(8, (free - r0.height) / 2), behavior: 'instant' });
      r = el.getBoundingClientRect();
      // La page ne défile pas assez : le panneau se réduit en bulle le temps de montrer (un toucher le rouvre).
      if (r.bottom > ctx.free()) ctx.shrink();
    } else r = { left: d.x * innerWidth - 24, top: d.y * innerHeight - 24, width: 48, height: 48 };
    place(r);
    ring.firstChild.textContent = t('{0} montre ici', d.name || ctx.name());
    ring.hidden = false;
    ringTimer = setTimeout(() => { ring.hidden = true; }, RING_MS);
  }
  function place(r) {
    const pad = 6;
    Object.assign(ring.style, { left: r.left - pad + 'px', top: r.top - pad + 'px', width: r.width + pad * 2 + 'px', height: r.height + pad * 2 + 'px' });
  }

  // ── ③ Montrer mon écran, 📹 visio : le visiteur fait l'offre, l'accompagnant répond ──
  async function media(kind) {
    if (pcs[kind]) return stop(kind, true);
    if (!window.isSecureContext || !navigator.mediaDevices) throw new Error(t('Il faut une adresse sécurisée (https) pour cela.'));
    const stream = kind === 'screen'
      ? await navigator.mediaDevices.getDisplayMedia({ video: true, audio: false, preferCurrentTab: true, selfBrowserSurface: 'include' })
      : await navigator.mediaDevices.getUserMedia({ audio: true, video: true }).catch(() => navigator.mediaDevices.getUserMedia({ audio: true }));
    let ice = {};
    try { ice = await (await api('ice')).json(); } catch { /* adresses directes seulement */ }
    const pc = new RTCPeerConnection({ iceServers: servers(ice, new URL(ctx.base).hostname) });
    stream.getTracks().forEach(tr => { pc.addTrack(tr, stream); tr.addEventListener('ended', () => stop(kind, true)); });
    const m = { media: kind, pc, stream, video: null };
    if (kind === 'visio') {
      m.video = h('video', { class: 'remote', autoplay: true, playsinline: true });
      pc.ontrack = ev => { m.video.srcObject = ev.streams[0]; };
    }
    pc.onconnectionstatechange = () => { if (pc.connectionState === 'failed') stop(kind, true, t('La connexion n’a pas pu s’établir entre vos deux réseaux.')); };
    pcs[kind] = m;
    if (kind === 'screen' && priv) stream.getVideoTracks().forEach(tr => { tr.enabled = false; });
    ctx.onMedia(kind, true, m.video);
    const sdp = await offer(pc);
    if (pcs[kind] !== m) return;
    await api('signal', { method: 'POST', body: JSON.stringify({ type: 'offer', media: kind, sdp }) });
  }
  function stop(kind, tell, why) {
    const m = pcs[kind];
    if (!m) return;
    delete pcs[kind];
    m.stream.getTracks().forEach(tr => tr.stop());
    m.pc.close();
    if (tell) api('signal', { method: 'POST', body: JSON.stringify({ type: 'hangup', media: kind }) }).catch(() => {});
    ctx.onMedia(kind, false, null, why);
  }
  async function rtc(d) {
    const kind = d.media || 'visio';
    if (d.type === 'answer' && pcs[kind]) await pcs[kind].pc.setRemoteDescription({ type: 'answer', sdp: d.sdp }).catch(() => stop(kind, true));
    else if (d.type === 'hangup' || d.type === 'refuse') stop(kind, false, d.type === 'refuse' ? t('Votre accompagnant ne peut pas pour l’instant.') : '');
  }

  return {
    guide(on) { guiding = on; last = ''; if (on) view(); },
    point, rtc, media,
    get private() { return priv; },
    stop() {
      guiding = false; Object.keys(pcs).forEach(k => stop(k, true)); watcher.disconnect(); ring.remove();
      for (const ev of ['focusin', 'input', 'change', 'scroll']) removeEventListener(ev, soon, { capture: true });
    },
  };
}

// ── Fenêtre de guide (côté accompagnant) : la même page, ouverte par l'écran Accueillir avec `#hello-guide=<salle>`. ──
// Un toucher montre l'endroit au visiteur (rien n'est cliqué, aucun formulaire n'est envoyé) ; le contour suit le champ où il
// en est et la page suit son défilement. Tout passe par l'écran Accueillir qui l'a ouverte (postMessage, même origine).
export function guideMode({ h, t, shadow, room }) {
  const opener = window.opener;
  const bar = h('div', { class: 'guidebar', role: 'status' }, h('strong', {}, t('👉 Mode guide')), h('span', {}, ' ' + t('Touchez un endroit de la page pour le montrer au visiteur.')),
    h('button', { type: 'button', class: 'ghost', onclick: () => window.close() }, t('Quitter')));
  const box = h('div', { class: 'ring them', hidden: true, 'aria-hidden': 'true' }, h('span', { class: 'ring-name' }, t('Le visiteur est ici')));
  const priv = h('p', { class: 'priv', hidden: true }, t('🔒 Moment privé chez le visiteur : vous ne voyez rien, c’est normal.'));
  shadow.append(bar, box, priv);
  if (!opener || opener.closed) { bar.lastChild.previousSibling.textContent = ' ' + t('Ouvrez cette page depuis l’écran Accueillir de votre application.'); return; }
  let el = null;
  const place = () => {
    if (!el) { box.hidden = true; return; }
    const r = el.getBoundingClientRect(), pad = 6;
    Object.assign(box.style, { left: r.left - pad + 'px', top: r.top - pad + 'px', width: r.width + pad * 2 + 'px', height: r.height + pad * 2 + 'px' });
    box.hidden = false;
  };
  addEventListener('scroll', place, { passive: true }); addEventListener('resize', place);
  addEventListener('message', ev => {
    if (ev.origin !== location.origin || ev.source !== opener || ev.data?.hello !== 'view') return;
    const v = ev.data.v || {};
    priv.hidden = !v.private;
    if (v.private) { el = null; place(); return; }
    try { el = v.el ? document.querySelector(v.el) : null; } catch { el = null; }
    if (typeof v.scroll === 'number') scrollTo({ top: v.scroll * (document.documentElement.scrollHeight - innerHeight) });
    place();
  });
  // Montrer, sans agir : le clic est retenu avant la page.
  const show = ev => {
    if (ev.composedPath().some(n => n === shadow.host)) return;
    ev.preventDefault(); ev.stopPropagation();
    if (ev.type !== 'click') return;
    const target = ev.target.closest('input, select, textarea, button, a, label, [role], h1, h2, h3, p, li, img') || ev.target;
    opener.postMessage({ hello: 'point', room, el: selector(target) }, location.origin);
  };
  // (Pas « pointerdown » : l'annuler supprimerait « mousedown », seul à pouvoir empêcher le focus.)
  for (const t of ['click', 'submit', 'mousedown', 'touchstart']) addEventListener(t, show, { capture: true, passive: false });
  // Ni saisie ni activation : un champ de la page ne garde jamais le focus dans la fenêtre de guide.
  addEventListener('focusin', ev => { if (!ev.composedPath().includes(shadow.host)) setTimeout(() => ev.target.blur?.()); }, true);
  const unfocus = () => { if (document.activeElement && document.activeElement !== document.body && document.activeElement !== shadow.host) document.activeElement.blur?.(); };
  unfocus(); addEventListener('load', unfocus); // la page a pu donner le focus à un champ en s'ouvrant (autofocus)
}
