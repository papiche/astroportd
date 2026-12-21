'use strict';
import { zen, amount, coin } from './m-fmt.js'; // libellé de l'argent : une seule règle (voir m-fmt.js)
const $ = (s, e = document) => e.querySelector(s);
// Monnaie de la constellation : « Ẑen » et « Ẑ » par défaut ; une UPlanet privée peut les renommer (configuration coopérative,
// lue par look.js). Appliqué à tout texte posé par `h` (« ẐEN », le type de constellation, reste).
const LOOK = () => window.astroLook || {};
const cur = s => { const l = LOOK(); return typeof s === 'string' && l.currency && (l.currency !== 'Ẑen' || l.symbol !== 'Ẑ') ? s.replace(/Ẑen/g, l.currency).replace(/Ẑ(?![A-Za-zÀ-ÿ])/g, l.symbol || 'Ẑ') : s; };
// Champs qui ne sont PAS des identifiants : sans ces marques, Chrome et les gestionnaires de mots de passe y proposent le
// compte de la station (seul le formulaire de connexion déclare `username` / `current-password`).
const NOFILL = { autocomplete: 'off', 'data-1p-ignore': '', 'data-lpignore': 'true', 'data-bwignore': '', 'data-form-type': 'other' };
const TYPED = /^(text|search|url|email|tel|number|password)?$/;
const h = (tag, props, ...kids) => {
const e = document.createElement(tag);
props = props || {};
// `secret: true` : une clé d'API ou un jeton, masqué SANS être un mot de passe (un vrai `type=password` attire toujours les
// identifiants enregistrés du navigateur).
if (props.secret) props = { ...props, type: 'text', class: ((props.class || '') + ' secret').trim(), spellcheck: false, autocapitalize: 'off', secret: null };
if ((tag === 'input' && TYPED.test(props.type || '')) || tag === 'textarea') props = { ...NOFILL, ...props };
for (const [k, v] of Object.entries(props)) {
if (v == null || v === false) continue;
if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
else if (k === 'class') e.className = v;
else if (k in e) e[k] = k === 'title' || k === 'placeholder' ? cur(v) : v;
else e.setAttribute(k, k === 'aria-label' ? cur(v) : v);
}
e.append(...kids.flat().filter(x => x != null && x !== false).map(x => (tag === 'textarea' ? x : cur(x)))); // le texte à modifier reste tel quel
return e;
};
const store = {
get: k => { try { return localStorage.getItem(k); } catch { return null; } },
set: (k, v) => { try { v == null ? localStorage.removeItem(k) : localStorage.setItem(k, v); } catch { /* stockage indisponible : session éphémère */ } },
};
const b64 = s => btoa(String.fromCharCode(...new TextEncoder().encode(s)));
const bytes = n => { if (n == null) return '—'; const u = ['o', 'Ko', 'Mo', 'Go', 'To']; let i = 0; while (n >= 1024 && i < 4) { n /= 1024; i++; } return `${n < 10 && i ? n.toFixed(1) : Math.round(n)} ${u[i]}`; };
const when = t => (t ? new Date(t * 1000).toLocaleString('fr', { dateStyle: 'medium', timeStyle: 'short' }) : '—');
const span = s => { s = Math.floor(s); const d = Math.floor(s / 86400), hh = Math.floor(s % 86400 / 3600), m = Math.floor(s % 3600 / 60); return d ? t('{0} j {1} h', d, hh) : hh ? `${hh} h ${m} min` : `${m} min`; };
const enc = p => p.split('/').map(encodeURIComponent).join('/');
// `act` : [libellé, geste] — un bouton dans le message (« Annuler » d'une mise à la corbeille), qui reste alors 9 s.
const toast = (msg, ok, act) => { const t = h('div', { class: 'toast' + (ok ? ' ok' : '') }, msg, act && h('button', { class: 'ghost', onclick: () => { t.remove(); act[1](); } }, act[0])), box = $('#toasts'); box.append(t); while (box.children.length > 4) box.firstChild.remove(); setTimeout(() => t.remove(), act ? 9000 : 4500); };
const lastName = p => p.slice(p.lastIndexOf('/') + 1);
const ext = () => window.nostr && !window.nostr.astro; // l'extension du navigateur, pas notre signataire distant
async function authHeader(method, url) {
const basic = store.get('basic');
if (basic) return 'Basic ' + basic;
if (store.get('nip07') && ext()) {
const ev = await window.nostr.signEvent({ kind: 27235, created_at: Math.floor(Date.now() / 1000), tags: [['u', url], ['method', method], ['nonce', [...crypto.getRandomValues(new Uint8Array(8))].map(b => b.toString(16).padStart(2, '0')).join('')]], content: '' });
return 'Nostr ' + b64(JSON.stringify(ev));
}
return null;
}
let loginP = null;
function login() {
loginP ??= new Promise(done => {
const d = $('#login'), f = $('#login-f'), er = $('#login-e'), nip = $('#login-n'), two = $('#login-2'), away = $('#login-x'), go = $('#login-ok');
const ok = () => { d.close(); f.reset(); step(1); loginP = null; $('#out').hidden = false; done(); };
const probe = async a => (await fetch('/api/v1/me', { headers: a ? { Authorization: a } : {} })).ok;
// Deux temps : l'identifiant d'abord. Le PASS n'est demandé que si le compte vit ici ; ailleurs, on y mène le membre
// (son PASS ne part jamais vers une station qui n'est pas la sienne).
const pin = on => { f.p.inputMode = on ? 'numeric' : 'text'; f.p.placeholder = on ? t('4 à 6 chiffres') : ''; $('#login-pl').textContent = t(on ? 'Code PASS' : 'Jeton'); $('#login-k').textContent = t(on ? 'Jeton de station' : 'Code PASS'); };
$('#login-k').onclick = () => { pin(f.p.inputMode !== 'numeric'); f.p.value = ''; f.p.focus(); };
const step = (n, box) => { if (n === 2) pin(true); two.hidden = n !== 2; f.p.required = n === 2; away.hidden = !box; away.replaceChildren(...(box || [])); go.textContent = t(n === 2 ? 'Se connecter' : 'Continuer'); };
$('#login-h').textContent = location.host;
er.textContent = '';
nip.hidden = !ext();
d.oncancel = ev => ev.preventDefault();
f.u.oninput = () => { if (!two.hidden || !away.hidden) step(1); };
const pre = new URLSearchParams(location.search).get('u');
if (pre && !f.u.value) f.u.value = pre.slice(0, 200);
f.onsubmit = async ev => {
ev.preventDefault();
er.textContent = '';
let u = f.u.value.trim(), p = f.p.value;
if (two.hidden) {
const r = await fetch('/api/v1/locate?q=' + encodeURIComponent(u)).then(x => x.ok ? x.json() : null).catch(() => null);
if (r?.where === 'elsewhere') return step(1, [h('p', {}, t('Votre espace est sur {0}. Votre code PASS ne se tape que là-bas.', r.station)), h('a', { class: 'btn', href: `${r.url}/?u=${encodeURIComponent(u)}` }, t('Aller sur ma station'))]);
if (r?.where === 'unknown') return step(1, [h('p', {}, t('Aucun MULTIPASS trouvé pour cet identifiant, ni ici ni sur les stations que nous connaissons.')), h('p', {}, h('a', { href: '/stations#membre' }, t('Retrouver ma station')), ' · ', h('a', { href: '/register' }, t('Créer mon MULTIPASS')))]);
step(2); return f.p.focus(); // ici, ou recherche indisponible : on n'empêche jamais de se connecter
}
if (/^\d{4,6}$/.test(p)) { // code PASS : la station le vérifie (essais limités) et rend le jeton
const r = await fetch('/api/v1/account/unlock', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ email: u, pass: p }) }), j = await r.json().catch(() => ({}));
if (!r.ok) return er.textContent = j.error || 'Connexion refusée.';
u = j.email; p = j.token;
}
const basic = b64(u + ':' + p);
if (await probe('Basic ' + basic)) { store.set('basic', basic); store.set('nip07', null); ok(); } else er.textContent = t('Identifiant ou jeton refusé.');
};
nip.onclick = async () => {
store.set('basic', null); store.set('nip07', '1');
try { if (await probe(await authHeader('GET', new URL('/api/v1/me', location.origin).href))) return ok(); } catch { /* refus de l'extension */ }
store.set('nip07', null); er.textContent = 'Extension Nostr refusée ou compte inconnu.'; store.set('nip07_off', '1');
};
if (ext() && !store.get('nip07_off')) nip.onclick().then(() => { if (loginP) { store.set('nip07_off', '1'); d.showModal(); } });
else d.showModal();
});
return loginP;
}
async function req(path, { method = 'GET', body, headers, signal } = {}) {
for (let i = 0; i < 3; i++) {
const url = new URL(path, location.origin).href, a = await authHeader(method, url);
const r = await fetch(url, { method, cache: 'no-store', headers: { ...(a && { Authorization: a }), ...(body && { 'Content-Type': 'application/json' }), ...headers }, body: body && JSON.stringify(body), signal });
if (r.status !== 401) return r;
await login();
}
throw new Error('Connexion requise');
}
async function api(path, opts) {
const r = await req(path, opts), j = await r.json().catch(() => ({}));
if (!r.ok) throw Object.assign(new Error(j.error || r.statusText || (r.status === 413 ? 'envoi trop gros pour la station (413)' : 'erreur HTTP ' + r.status)), { code: j.code, suggestion: j.suggestion });
return j;
}
$('#out').onclick = () => { store.set('basic', null); store.set('nip07', null); store.set('nip07_off', '1'); location.reload(); };
const blobs = new Map();
let dav = '/dav';
function blobUrl(path, thumb) {
const k = (thumb ? 't:' : 'o:') + path;
if (!blobs.has(k)) {
const get = t => req(dav + enc(path) + (t ? '?thumb' : '')).then(async r => { if (!r.ok) throw new Error(`${path} : ${r.status}`); return URL.createObjectURL(await r.blob()); });
blobs.set(k, thumb ? get(true).catch(() => blobUrl(path)) : get(false));
}
return blobs.get(k);
}
const seen = new IntersectionObserver(es => es.forEach(e => { if (e.isIntersecting) { seen.unobserve(e.target); e.target._go(); } }), { rootMargin: '200px' });
const lazy = (el, go) => { el._go = go; seen.observe(el); return el; };
// Nature d'un fichier d'après son type MIME : ce que la visionneuse sait montrer (image, vidéo, musique, texte, PDF), sinon « file ».
const kindOf = m => { m ||= ''; return m.startsWith('image/') ? 'image' : m.startsWith('video/') ? 'video' : m.startsWith('audio/') ? 'audio' : m === 'application/pdf' ? 'pdf' : /^text\/|\/(json|xml)\b/.test(m) ? 'text' : 'file'; };
const viewer = $('#view');
let items = [], at = 0;
async function show(i) {
if (!items.length) { viewer.close(); return; }
at = (i + items.length) % items.length;
const it = items[at], box = $('#view-b');
box.replaceChildren(h('p', { class: 'muted' }, 'Déchiffrement…'));
const k = kindOf(it.mime) === 'text' && it.size > 5e6 ? 'file' : kindOf(it.mime), isImg = k === 'image', name = lastName(it.path); // un très gros texte se télécharge
$('#view-p').hidden = $('#view-n').hidden = items.length < 2;
const shareB = h('button', { class: 'ghost', onclick: () => share([it.path]) }, t('Partager'));
$('#view-t').replaceChildren(h('span', {}, `${at + 1} / ${items.length} · ${lastName(it.path)} · ${when(it.taken_at || it.mtime)} `), shareB);
// Visages, Partager, Plus : le reste (tourner, texte, plante, communs, supprimer) est rangé dans Plus.
photos().then(m => { if (items[at] !== it) return; const a = m.actions(it, isImg); shareB.before(...a.lead); shareB.after(...a.rest); });
try {
// Texte : lu tel quel (200 000 caractères au plus), jamais interprété. PDF : la page n'accepte pas de cadre (CSP) ; il s'ouvre
// dans un onglet, ou se télécharge. Le reste se télécharge.
const el = k === 'text' ? h('pre', { class: 'view-txt' }, (await (await req(dav + enc(it.path))).text()).slice(0, 200000))
  : await blobUrl(it.path).then(u => k === 'video' ? h('video', { src: u, controls: true, autoplay: true, onloadedmetadata: e => { if (it.at_ms) e.target.currentTime = it.at_ms / 1000; } })
    : k === 'audio' ? h('div', { class: 'view-doc' }, h('p', { class: 'view-ic' }, '🎵'), h('audio', { src: u, controls: true, autoplay: true }))
      : k === 'image' ? h('img', { src: u, alt: name })
        : h('div', { class: 'view-doc' }, h('p', { class: 'view-ic' }, k === 'pdf' ? '📕' : '📄'), h('p', {}, name), h('p', { class: 'bar' }, k === 'pdf' ? h('a', { class: 'btn', href: u, target: '_blank', rel: 'noopener' }, t('Ouvrir le PDF')) : null, h('a', { class: 'btn ghost', href: u, download: name }, t('Télécharger')))));
if (items[at] === it && viewer.open) box.replaceChildren(el);
} catch (e) { if (items[at] === it && viewer.open) box.replaceChildren(h('p', { class: 'err' }, e.message)); } // l'erreur d'une photo quittée n'efface pas la suivante
}
function open(list, i) { items = list; viewer.showModal(); show(i); }
$('#view-x').onclick = () => viewer.close();
$('#view-p').onclick = () => show(at - 1);
$('#view-n').onclick = () => show(at + 1);
viewer.addEventListener('close', () => $('#view-b').replaceChildren());
// Flèches, Début et Fin parcourent les photos, sauf pendant une saisie (nommer un visage) ou dans le panneau des visages.
// Pas de raccourci pour Partager : une lettre tapée ne doit jamais créer un lien.
const typing = e => e.isComposing || e.target.closest?.('input, textarea, select, [contenteditable], .vf-panel');
viewer.addEventListener('keydown', e => { if (typing(e)) return; if (e.key === 'ArrowRight') show(at + 1); else if (e.key === 'ArrowLeft') show(at - 1); else if (e.key === 'Home') show(0); else if (e.key === 'End') show(items.length - 1); });
let x0 = null;
$('#view-b').addEventListener('pointerdown', e => { x0 = e.target.closest('.vf-panel, .vf-box, input, button, a') ? null : e.clientX; }); // glisser change de photo, pas un geste dans le panneau
$('#view-b').addEventListener('pointerup', e => { if (x0 !== null && Math.abs(e.clientX - x0) > 60) show(at + (e.clientX < x0 ? 1 : -1)); x0 = null; });
const del = p => req(dav + enc(p), { method: 'DELETE' });
const picker = { on: false, set: new Set(), all: new Set(), lists: new Set(), change: () => {} };
function mark() {
for (const b of picker.all) { if (!b.isConnected) { picker.all.delete(b); continue; } const on = picker.set.has(b.dataset.path); b.classList.toggle('sel', on); b.setAttribute('aria-pressed', String(on)); }
picker.change();
}
function togglePick(path) { if (picker.set.has(path)) picker.set.delete(path); else picker.set.add(path); mark(); }
const photos = async () => (await mod('m-photos.js')).default({ api, toast, t, h, blobs, del, trash, picker, mark, viewer, cur: () => ({ items, at }), show });
$('#share-x').onclick = () => $('#share').close();
const share = async paths => (await mod('m-share.js')).default({ api, toast, t, h, $, when, b64 })(paths);
let cleanups = [];
const every = (ms, fn) => { const t = setInterval(fn, ms); cleanups.push(() => clearInterval(t)); };
const pill = s => h('span', { class: 'pill ' + s }, t({ ok: 'OK', degraded: 'Dégradé', down: 'Panne', disabled: 'Inactif', warn: 'À regarder', info: 'Info', run: 'En cours' }[s] || s));
const table = (cap, head, rows) => h('table', {}, h('caption', { class: 'muted' }, cap), h('thead', {}, h('tr', {}, head.map(x => h('th', { scope: 'col' }, x)))), h('tbody', {}, rows.map(r => h('tr', {}, r.map(c => h('td', {}, Array.isArray(c) ? c.flat(Infinity) : c))))));
// Tuiles de photos ajoutées à `grid` ; `list` est la liste que la visionneuse parcourt (flèches, Début, Fin).
function tiles(grid, list, its) {
for (const it of its) {
list.push(it); picker.lists.add(list);
const img = h('img', { alt: '', decoding: 'async' });
const btn = h('button', { class: 'tile', 'aria-label': lastName(it.path), onclick: () => (picker.on ? togglePick(it.path) : open(list, list.indexOf(it))) }, img, kindOf(it.mime) === 'video' && h('span', { class: 'badge' }, '▶'), h('span', { class: 'tick', 'aria-hidden': 'true' }, '✓'));
btn.dataset.path = it.path; picker.all.add(btn);
grid.append(lazy(btn, () => (kindOf(it.mime) === 'image' ? blobUrl(it.path, !!it.thumb).then(u => { img.src = u; }) : 0)));
}
}
const feed = [], listeners = new Set(), started = Date.now();
// Messages non lus : pastille sur l'onglet Proches et lien « 💬 N » dans l'en-tête, vers la conversation du dernier message reçu.
let lastPeer = '';
function badge(n) {
const a = $('nav a[data-r=people]'); let b = a?.querySelector('.ch-badge'), l = $('#chat-in');
if (!n) { b?.remove(); l?.remove(); return; }
if (a && !b) a.append(b = h('span', { class: 'ch-badge' })); if (b) b.textContent = n;
if (!l) $('.tools').prepend(l = h('a', { id: 'chat-in', class: 'chat-in' }));
l.href = '#/chat' + (lastPeer ? '?peer=' + lastPeer : ''); l.replaceChildren('💬 ', h('b', {}, String(n))); l.title = t('{0} message(s) non lu(s)', n); l.setAttribute('aria-label', l.title);
}
// Conversations et salons des UPlanet (sans les personnes en sourdine) ; sans chat sur cette station : pas de pastille.
const refreshBadge = () => Promise.all([api('/api/v1/chat'), api('/api/v1/me/rooms').catch(() => ({}))]).then(([c, r]) => badge(c.unread + (r.unread || 0))).catch(() => {});
function startLive() {
startLive = () => {};
live(ev => {
if (ev.source === 'room:msg') { refreshBadge(); if (!location.hash.startsWith('#/salon')) toast(t('Nouveau message dans un salon'), 1); }
if (ev.source === 'chat:msg') { if (/^[0-9a-f]{64}$/.test(ev.message)) lastPeer = ev.message; refreshBadge(); if (!location.hash.startsWith('#/chat')) toast(t('Nouveau message'), 1); }
if (ev.kind === 'call') mod('m-call.js').then(m => m.signal(K, ev.data), e => toast(e.message)); // visio
// Accueil des visiteurs : un nouveau message mène à sa conversation (chat), une demande à la file d'attente (Accueillir).
if (ev.kind === 'hello' && /^hello:(knock|msg)$/.test(ev.source) && !location.hash.startsWith('#/accueil') && !location.hash.includes('hello=')) toast(ev.message, 1, [t('Répondre'), () => { location.hash = ev.source === 'hello:msg' && ev.data?.hello ? '#/chat?hello=' + encodeURIComponent(ev.data.hello) : '#/accueil'; }]);
if (ev.source === 'hello:friend' && /^[0-9a-f]{64}$/.test(ev.data?.friend || '')) toast(ev.message, 1, [t('Sa fiche'), () => { location.hash = '#/people?hex=' + ev.data.friend; }]);
feed.push(ev); if (feed.length > 200) feed.shift();
listeners.forEach(l => l(ev));
if (ev.at * 1000 > started - 5000) { if (ev.kind === 'economy' || ev.kind === 'agent' || ev.kind === 'cosurf') toast(ev.message, 1); else if (ev.source === 'bro:upload') toast(ev.message, 1); }
}, new AbortController().signal);
}
async function live(onEvent, signal) {
let last = '', wait = 500;
while (!signal.aborted) {
try {
const url = new URL('/api/v1/activity', location.origin).href, a = await authHeader('GET', url);
const r = await fetch(url, { signal, headers: { ...(a && { Authorization: a }), ...(last && { 'Last-Event-ID': last }) } });
if (r.status === 401) await login();
if (!r.ok) throw new Error(String(r.status));
wait = 500;
const rd = r.body.pipeThrough(new TextDecoderStream()).getReader();
let buf = '';
for (;;) {
const { value, done } = await rd.read();
if (done) break;
buf += value;
for (let i; (i = buf.indexOf('\n\n')) >= 0;) {
const blk = buf.slice(0, i); buf = buf.slice(i + 2);
let data = '', ev = '';
for (const l of blk.split('\n')) { if (l.startsWith('id:')) last = l.slice(3).trim(); else if (l.startsWith('event:')) ev = l.slice(6).trim(); else if (l.startsWith('data:')) data += l.slice(5).trimStart(); }
if (data && ev !== 'lag') { try { onEvent(JSON.parse(data)); } catch { /* ligne incomplète */ } }
}
}
} catch { if (signal.aborted) return; }
await new Promise(ok => setTimeout(ok, wait)); wait = Math.min(wait * 2, 30000);
}
}
// Le français sert de clé ; m-lang-<lg>.js traduit (sinon le français reste).
let dict = {};
// Phrases propres à un écran : chargées avec lui (voir m-lang-<lg>.js).
let PARTS = new Set(); const parts = new Set();
// Le chat (`c-*`) a son propre dictionnaire, `c-lang-<lg>.js`, chargé avec son premier fichier.
const mod = async f => { const c = f.startsWith('c-'), p = c ? 'c' : f.slice(2, -3); if (lang !== 'fr' && (c || PARTS.has(p)) && !parts.has(p)) { parts.add(p); try { Object.assign(dict, (await import(c ? `/ui/c-lang-${lang}.js` : `/ui/m-lang-${lang}-${p}.js`)).default); tr(document.body); } catch (e) { toast(e.message); } } return import('/ui/' + f); };
const LANGS = ['fr', 'en', 'es'], lsGet = () => { try { return localStorage.getItem('lang'); } catch { return null; } };
const lang = LANGS.find(l => l === (lsGet() || navigator.language.slice(0, 2))) || 'fr';
const t = (s, ...a) => cur(a.reduce((r, v, i) => r.replace(`{${i}}`, v), dict[s] ?? s));
const tr = n => {
if (n.nodeType === 3) { const k = n.nodeValue.trim(); if (dict[k]) n.nodeValue = n.nodeValue.replace(k, dict[k]); return; }
if (n.nodeType !== 1) return;
for (const a of ['placeholder', 'aria-label', 'title']) { const v = n.getAttribute(a); if (dict[v]) n.setAttribute(a, dict[v]); }
n.childNodes.forEach(tr);
};
const setLang = l => { try { localStorage.setItem('lang', l); } catch { /* préférence non conservée */ } location.reload(); };
async function loadLang() {
document.documentElement.lang = lang;
if (lang === 'fr') return;
try { const m = await import(`/ui/m-lang-${lang}.js`); dict = m.default; PARTS = new Set(m.parts.split(' ')); } catch (e) { toast(e.message); return; }
tr(document.body); new MutationObserver(ms => ms.forEach(m => m.addedNodes.forEach(tr))).observe(document.body, { childList: true, subtree: true });
}
// Écrans lourds chargés à la demande (hors budget de la coque) : ils reçoivent la boîte à outils ci-dessous.
// Confirmation sans boîte bloquante : un premier clic arme le bouton (et dit ce qui va se passer), le second exécute ; il se désarme seul après 5 s.
// `b._disarm()` : l'écran désarme le bouton quand ce qu'il confirmerait change (ex. la sélection de fichiers).
const sure = (label, run, why, attrs) => {
  let timer = 0;
  const note = h('small', { class: 'muted', role: 'status' }), disarm = () => { clearTimeout(timer); delete b.dataset.armed; b.textContent = label; note.textContent = ''; }, b = h('button', { class: 'ghost', ...attrs, onclick: ev => {
    if (b.dataset.armed) {
      disarm(); const r = run(ev);
      // Geste en cours (paiement…) : un sablier à la place du bouton, qu'on ne peut plus toucher avant la réponse.
      if (r?.finally) { b.disabled = true; b.textContent = '⏳'; b.setAttribute('aria-busy', 'true'); b.title = t('En cours…'); r.finally(() => { b.disabled = false; b.textContent = label; b.removeAttribute('aria-busy'); b.title = ''; }); }
      return r;
    }
    b.dataset.armed = 1; b.textContent = t('Confirmer ?'); note.textContent = ' ' + (why || '');
    timer = setTimeout(disarm, 5000);
  } }, label);
  b._disarm = disarm;
  return h('span', {}, b, note);
};
// Bulle d'aide « ? » et titre de carte qui la porte : partagés par tous les écrans (une seule apparence, un seul comportement).
const tip = (...x) => h('details', { class: 'tip' }, h('summary', { 'aria-label': t('Aide'), title: t('Aide') }, '?'), h('div', { class: 'tip-body' }, x.map(p => h('p', {}, p))));
const head = (title, ...x) => h('div', { class: 'ac-head' }, h('h2', {}, title), x.length ? tip(...x) : null);
// Corbeille : « Supprimer » y range pour 30 jours ; le message propose « Annuler » (restauration immédiate), puis `after()`.
async function trash(paths, after = () => {}) {
const r = await api('/api/v1/ucloud/trash', { method: 'POST', body: { paths } }), ids = r.trashed.map(x => x.id);
for (const x of r.trashed) { blobs.delete('t:' + x.path); blobs.delete('o:' + x.path); }
const undo = async () => { try { const b = await api('/api/v1/ucloud/trash/restore', { method: 'POST', body: { ids } }); toast(t('{0} élément(s) restauré(s)', b.restored.length), 1); after(); } catch (e) { toast(e.message); } };
if (r.failed.length) toast(`${lastName(r.failed[0].path)} : ${r.failed[0].error}`);
else if (ids.length) toast(t('{0} élément(s) mis à la corbeille', ids.length), 1, [t('Annuler'), undo]);
return r;
}
const K = { look: LOOK, trash, share: p => share(p), kind: kindOf, zen, amount, coin, cur, tip, head, req, auth: authHeader, sure, mod, t, lang, setLang, login: (u, p) => store.set('basic', btoa(`${u}:${p}`)), h, api, toast, when, bytes, span, pill, table, open, blob: blobUrl, tiles, every, enc, del, picker, mark, photos, dav: v => { if (v) dav = v; }, davRoot: () => dav, cleanup: f => cleanups.push(f), me: () => me, listen: f => { listeners.add(f); cleanups.push(() => listeners.delete(f)); }, chatUnread: n => badge(n), badge: () => refreshBadge(), feed, listeners };
const lazyView = f => async (root, q) => (await mod(f)).default(root, K, q);
let me = null, shell = null;
async function route() {
cleanups.forEach(c => c()); cleanups = [];
blobs.forEach(p => p.then(URL.revokeObjectURL, () => {})); blobs.clear();
// Chaque navigation reçoit un `<main>` neuf : le code encore en cours d'un écran quitté (chargement lent) n'écrit plus que dans
// un arbre détaché, jamais dans l'écran suivant, et son erreur éventuelle n'y apparaît pas.
const [p, qs] = (location.hash.slice(1) || '/').split('?'), main = h('main', { id: 'main', tabindex: '-1' }, h('p', { class: 'muted' }, 'Chargement…'));
$('#main').replaceWith(main);
try {
if (!me) { me = await api('/api/v1/me'); mod('m-nostr.js').then(m => m.default(me, api), () => {}); mod('m-ux.js').then(m => m.default(), () => {}); }
const R = await mod('m-routes.js');
const res = R.resolve(p, me, /(^|&)(plane|p)=/.test(qs || '') ? 'station' : store.get('space') || 'me');
if (res.redirect) { location.replace('#' + res.redirect + (qs ? '?' + qs : '')); return; }
if (res.route.path === '/bro' && !me.ai) { toast(t('Déclarez une IA dans Moi › Appareils pour utiliser l\'assistant')); location.hash = '#/devices?card=ai'; return; }
if (res.route.space !== 'both') store.set('space', res.space);
(shell ??= (await mod('m-shell.js')).default(K, me)).update(res);
await lazyView(res.route.file)(main, new URLSearchParams(qs || ''));
$('#out').hidden = false;
startLive(); refreshBadge();
} catch (e) { main.replaceChildren(h('p', { class: 'err', role: 'alert' }, e.message)); }
}
let stale; const had = !!navigator.serviceWorker?.controller;
addEventListener('hashchange', () => (stale && !$('.call-local') ? location.reload() : route()));
addEventListener('offline', () => toast('Hors ligne : la station est injoignable'));
addEventListener('online', () => toast('Connexion rétablie', 1));
// Les adresses Nostr (« Répondre » d'un blog ami) ouvrent l'éditeur de CETTE station : la réponse part d'ici, la synchro N² l'apporte.
for (const s of ['web+astro', 'web+nostr']) try { navigator.registerProtocolHandler?.(s, '/#/write?nostr=%s'); } catch { /* navigateur sans gestionnaires */ }
if ('serviceWorker' in navigator) navigator.serviceWorker.oncontrollerchange = () => { stale = had; }, navigator.serviceWorker.register('/ui/sw.js', { scope: '/' }).catch(() => { /* contexte non sécurisé : sans PWA */ });
loadLang().then(route);
