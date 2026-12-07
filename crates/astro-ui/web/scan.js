'use strict';
// Encaisser un Ğ1Billet : scanner (caméra, photo ou saisie), dire où envoyer la valeur, confirmer. Public : le billet est un titre
// au porteur. Les parts du billet ne sont gardées qu'en mémoire, jamais écrites ni journalisées, et envoyées une seule fois.
import { classify, amount as money, shortAddr, verdict } from '/ui/scan-rules.js';
import { t, locale, localize } from '/ui/scan-i18n.js';
import { makeReader, watch } from '/ui/scan-cam.js';
const amount = c => money(c, locale);

const $ = s => document.querySelector(s);
const el = (tag, attrs = {}, ...kids) => { const e = document.createElement(tag); for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v); e.append(...kids.filter(k => k != null)); return e; };
const st = { parts: [], billet: null, verified: false, dest: '', destOk: false, mode: 'billet', cam: null, last: ['', 0] };

// `?plane=…` : billet d'une autre UPlanet de la station (sans adresse publique), encaissé chez elle par cette page.
const plane = new URLSearchParams(location.search).get('plane') || '';
async function call(path, body) {
  let r;
  if (plane) { if (body) body = { ...body, plane }; else path += (path.includes('?') ? '&' : '?') + 'plane=' + encodeURIComponent(plane); }
  try { r = await fetch('/api/v1/billet/' + path, body ? { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body), cache: 'no-store' } : { cache: 'no-store' }); }
  catch { throw new Error(t('down')); }
  const j = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error((j.code && t(j.code) !== j.code && t(j.code)) || j.error || `Error ${r.status}`);
  return j;
}

// ── Étapes ───────────────────────────────────────────────────────────────────────────────────────────────────────
let booted = false;
function show(id) {
  for (const s of ['s1', 's2', 's3', 'done']) $('#' + s).hidden = s !== id;
  const n = { s1: 0, s2: 1, s3: 2, done: 3 }[id];
  document.querySelectorAll('#steps li').forEach((li, i) => { li.className = i === n ? 'on' : i < n ? 'done' : ''; li.toggleAttribute('aria-current', i === n); });
  if (id !== 's1' && id !== 's2') stopCamera();
  if (booted) $('#' + id + '-t')?.focus(); // pas de focus au chargement : il masquerait l'accueil
}
const hint = t => { $('#hint').textContent = t || ''; };

// ── Caméra : lecteur partagé (scan-cam.js) ───────────────────────────────────────────────────────────────────────
async function startCamera() {
  if (st.cam) return;
  st.cam = 1; // une seule caméra, même si l'on clique deux fois pendant l'autorisation
  try {
    st.cam = await watch($('#video'), onText);
    $('#cam').hidden = false; $('#cam-on').hidden = true;
  } catch (e) {
    st.cam = null;
    hint(e && e.name === 'NotAllowedError' ? t('camDenied') : navigator.mediaDevices?.getUserMedia ? t('camFail') : t('noCam'));
  }
}
function stopCamera() {
  if (typeof st.cam !== 'function') return;
  st.cam(); st.cam = null;
  $('#cam').hidden = true; $('#cam-on').hidden = st.mode === 'dest';
}
function flash() { const c = $('#cam'); c.classList.add('hit'); setTimeout(() => c.classList.remove('hit'), 350); navigator.vibrate?.(40); }

// ── Ce que contient un QR ───────────────────────────────────────────────────────────────────────────────────────
function onText(text) {
  const now = Date.now();
  if (st.last[0] === text && now - st.last[1] < 2500) return; // la même image revient à chaque image de la vidéo
  st.last = [text, now];
  const c = classify(text);
  if (st.mode === 'dest') {
    if (c.kind !== 'address') return hint(t('hintNotAddr'));
    flash(); stopCamera(); $('#dest').value = c.value; checkDest(); return;
  }
  if (c.kind === 'part') { flash(); addPart(c.value); }
  else if (c.kind === 'address') { flash(); checkBillet(c.value); }
  else hint(t('hintNotBillet'));
}

function chips() {
  const items = [];
  if (st.billet) items.push(el('li', { class: 'ok' }, t('chipBillet')));
  for (let i = 0; i < 2; i++) items.push(el('li', { class: i < st.parts.length ? 'ok' : '' }, i < st.parts.length ? t('chipRead', i + 1) : t('chipTodo', i + 1)));
  $('#chips').replaceChildren(...items);
}
function card() {
  const v = st.billet, c = $('#card');
  if (!v) { c.hidden = true; return; }
  const ver = verdict(v), lines = [];
  if (ver.ok) {
    lines.push(el('div', { class: 'big' }, `${amount(v.zen_cents)} Ẑen`), el('p', {}, t('g1', amount(v.value_g1_cents))));
    lines.push(el('p', {}, v.authentic === true ? t('authentic') : t('unverified')));
    if (v.place?.ready_at) lines.push(el('p', { class: 'sc-place' }, t('placeFresh', Math.max(1, Math.ceil((v.place.ready_at * 1000 - Date.now()) / 60000)))));
    if (v.place) lines.push(el('p', { class: 'sc-place' }, v.place.mode === 'require' ? t('placeRequire', v.place.radius_m) : t('placeAsk')));
    if (v.expires_at) lines.push(el('p', {}, t('until', new Date(v.expires_at * 1000).toLocaleDateString(locale, { day: 'numeric', month: 'long', year: 'numeric' }))));
  } else lines.push(el('p', {}, el('strong', {}, t(ver.key))));
  c.className = 'sc-card' + (ver.ok ? '' : ' bad'); c.replaceChildren(...lines); c.hidden = false;
}
function refresh() {
  chips(); card(); loadCarnet();
  const ready = st.verified && st.billet?.status === 'ready';
  $('#s1-next').hidden = !ready;
  if (ready) hint(t('hintReady'));
}
// ── Carnet de route d'un billet traçant : lu par tous, enrichi par celui qui tient le billet (deux parts lues) ───────────────────
const stepNode = s => {
  const li = el('li', {}, el('strong', {}, new Date(s.at * 1000).toLocaleDateString(locale, { day: 'numeric', month: 'long', year: 'numeric' })));
  if (s.lat != null && s.lon != null) { const a = el('a', { href: `https://www.openstreetmap.org/?mlat=${s.lat}&mlon=${s.lon}#map=11/${s.lat}/${s.lon}`, rel: 'noopener noreferrer', target: '_blank' }, `📍 ${s.lat}, ${s.lon}`); li.append(' · ', a); }
  if (s.note) li.append(el('p', {}, s.note));
  if (typeof s.blog === 'string' && s.blog.startsWith('https://')) li.append(el('p', {}, el('a', { href: s.blog, rel: 'noopener noreferrer nofollow', target: '_blank' }, '🔗 ', s.blog.replace(/^https:\/\//, '').slice(0, 60))));
  if (typeof s.photo === 'string' && s.photo.startsWith('data:image/jpeg;base64,')) { const im = el('img', { src: s.photo, alt: '', class: 'sc-step-img' }); li.append(im); }
  return li;
};
async function loadCarnet() {
  const v = st.billet, box = $('#carnet');
  if (!v?.place || v.status !== 'ready') { box.hidden = true; return; }
  let r; try { r = await call('carnet?g1pub=' + encodeURIComponent(v.g1pub)); } catch { r = { steps: [] }; }
  const steps = r.steps || [];
  $('#carnet-list').replaceChildren(...(steps.length ? steps.map(stepNode) : [el('li', { class: 'muted' }, t('carnetEmpty'))]));
  $('#carnet-add').hidden = !st.verified; box.hidden = false;
}
// Photo : réduite et ré-encodée ici (le navigateur n'emporte ni EXIF ni position) ; la station nettoie encore, par sécurité.
async function shrink(file) {
  const bmp = await createImageBitmap(file);
  for (const [side, q] of [[640, .7], [640, .5], [480, .5], [400, .4], [320, .35]]) {
    const k = Math.min(1, side / Math.max(bmp.width, bmp.height)), c = document.createElement('canvas');
    c.width = Math.max(1, Math.round(bmp.width * k)); c.height = Math.max(1, Math.round(bmp.height * k));
    c.getContext('2d').drawImage(bmp, 0, 0, c.width, c.height);
    const blob = await new Promise(res => c.toBlob(res, 'image/jpeg', q));
    if (blob && blob.size <= 45000) return await new Promise((res, rej) => { const f = new FileReader(); f.onload = () => res(f.result); f.onerror = rej; f.readAsDataURL(blob); });
  }
  throw new Error('photo');
}
$('#c-photo').onchange = async ev => {
  const f = ev.target.files[0], im = $('#c-prev'); st.photo = null; im.hidden = true; $('#c-err').textContent = '';
  if (!f) return;
  try { st.photo = await shrink(f); im.src = st.photo; im.hidden = false; } catch { $('#c-err').textContent = t('cPhotoFail'); }
};
$('#c-go').onclick = async () => {
  const b = $('#c-go'), err = $('#c-err'); err.textContent = ''; b.disabled = true;
  try {
    const body = { parts: st.parts, note: $('#c-note').value.trim(), blog: $('#c-blog').value.trim(), photo: st.photo || '' };
    if ($('#c-geo').checked) { err.textContent = t('placeAsking'); const g = await position(); err.textContent = ''; if (g) body.geo = g; }
    await call('step', body);
    for (const id of ['#c-note', '#c-blog', '#c-photo']) $(id).value = '';
    st.photo = null; $('#c-prev').hidden = true; $('#c-geo').checked = false; hint(t('cDone'));
    await loadCarnet();
  } catch (e) { err.textContent = e.message; } finally { b.disabled = false; }
};

function resetParts(why) { st.parts = []; st.verified = false; chips(); hint(why); refresh(); }

async function checkBillet(addr) {
  hint(t('hintChecking'));
  try {
    st.billet = await call('check?g1pub=' + encodeURIComponent(addr)); st.verified = false; st.parts = [];
    refresh();
    hint(st.billet.status === 'ready' ? t('hintValue') : '');
  } catch (e) { hint(e.message); }
}
async function addPart(p) {
  if (st.parts.includes(p)) return hint(t('hintSame'));
  if (st.parts.length >= 2) return;
  st.parts.push(p); chips();
  if (st.parts.length < 2) return hint(t('hintFirst'));
  hint(t('hintChecking'));
  try {
    const known = st.billet?.g1pub, v = await call('identify', { parts: st.parts });
    if (known && v.g1pub !== known) return resetParts(t('hintMismatch'));
    st.billet = v; st.verified = true; refresh();
    if (v.status !== 'ready') hint('');
  } catch (e) { resetParts(e.message + ' ' + t('retry')); }
}

// ── Étape 2 : destination ───────────────────────────────────────────────────────────────────────────────────────
let destTimer = 0;
function checkDest() {
  clearTimeout(destTimer); $('#s2-next').disabled = true; st.destOk = false;
  const c = classify($('#dest').value), s = $('#dest-state');
  if (!$('#dest').value.trim()) { s.textContent = ''; return; }
  if (c.kind !== 'address') { s.textContent = t('destNotAddr'); return; }
  s.textContent = t('destChecking');
  destTimer = setTimeout(async () => {
    try {
      const r = await call('destination?g1pub=' + encodeURIComponent(c.value));
      st.destOk = r.ok; st.dest = r.g1pub; $('#s2-next').disabled = !r.ok;
      s.textContent = r.ok ? t('destOk', shortAddr(r.g1pub)) : t('destNo');
    } catch (e) { s.textContent = e.message; }
  }, 350);
}

// ── Raccourci « mon compte » : si ce navigateur a une session sur cette station, un geste remplit l'adresse de son portefeuille ───
async function mineFrom(basic) {
  try {
    const r = await fetch('/api/v1/account', { headers: { Authorization: 'Basic ' + basic }, cache: 'no-store' });
    const a = r.ok ? await r.json() : null, addr = a && a.wallet && classify(a.wallet).kind === 'address' ? a.wallet : ''; // le portefeuille Duniter du MULTIPASS, pas sa clé Nostr
    if (!addr) return false;
    const b = $('#dest-mine'); b.textContent = t('mine', a.email || ''); b.hidden = false; $('#login').hidden = true;
    b.onclick = () => { $('#dest').value = addr; checkDest(); };
    return true;
  } catch { return false; /* le raccourci est un confort : sans lui, on colle ou on scanne l'adresse */ }
}
// Session mémorisée par ce navigateur ; sinon (iPhone dont l'application installée a la sienne…) email + PASS, gardés en mémoire seulement.
async function showMine() {
  let basic = null;
  try { basic = localStorage.getItem('basic'); } catch { /* pas de session mémorisée */ }
  if (basic && await mineFrom(basic)) return;
  $('#login').hidden = false;
}
$('#login-go').onclick = async () => {
  const b = $('#login-go'), e = $('#login-e'); b.disabled = true; e.textContent = '';
  try {
    const r = await fetch('/api/v1/account/unlock', { method: 'POST', cache: 'no-store', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ email: $('#u').value.trim(), pass: $('#p').value }) }), j = await r.json().catch(() => ({}));
    if (!r.ok) { e.textContent = (j.code && t(j.code) !== j.code && t(j.code)) || j.error || t('down'); return; }
    $('#p').value = '';
    if (!await mineFrom(btoa(j.email + ':' + j.token))) e.textContent = t('noWallet');
  } catch { e.textContent = t('down'); } finally { b.disabled = false; }
};

// ── Événements ──────────────────────────────────────────────────────────────────────────────────────────────────
$('#cam-on').onclick = () => { st.mode = 'billet'; startCamera(); };
$('#manual-go').onclick = () => { const t = $('#manual').value; if (t.trim()) { onText(t); $('#manual').value = ''; } };
$('#file').onchange = async ev => {
  const f = ev.target.files[0]; ev.target.value = '';
  if (!f) return;
  try {
    const read = await makeReader(), bmp = await createImageBitmap(f), text = await read(bmp);
    if (text) { st.last = ['', 0]; onText(text); } else hint(t('noQr'));
  } catch { hint(t('badImage')); }
};
$('#s1-next').onclick = () => { st.mode = 'dest'; show('s2'); $('#dest').focus(); };
$('#dest').oninput = checkDest;
$('#dest-cam').onclick = () => { st.mode = 'dest'; $('#dest-state').before($('#cam')); startCamera(); };
$('#s2-back').onclick = () => { stopCamera(); st.mode = 'billet'; $('#chips').before($('#cam')); show('s1'); };
$('#s2-next').onclick = () => {
  stopCamera(); const v = st.billet;
  $('#recap').replaceChildren(el('div', { class: 'big' }, `${amount(v.zen_cents)} Ẑen`), el('p', {}, t('sentTo', amount(v.value_g1_cents))), el('p', {}, el('strong', {}, shortAddr(st.dest))));
  const pl = v.place; $('#place').hidden = !pl; $('#place').textContent = pl ? (pl.mode === 'require' ? t('placeRequire', pl.radius_m) : t('placeAsk')) : '';
  $('#share-row').hidden = pl?.mode !== 'ask'; $('#share').checked = false;
  $('#err').textContent = ''; show('s3');
};
$('#s3-back').onclick = () => show('s2');
// Position du téléphone, demandée au geste du porteur (jamais avant) ; `null` s'il refuse ou si elle n'est pas disponible.
const position = () => new Promise(res => navigator.geolocation ? navigator.geolocation.getCurrentPosition(p => res({ lat: p.coords.latitude, lon: p.coords.longitude }), () => res(null), { enableHighAccuracy: true, timeout: 20000, maximumAge: 30000 }) : res(null));
$('#go').onclick = async () => {
  const b = $('#go'); b.disabled = true; $('#err').textContent = '';
  try {
    // Lieu : « à destination » exige la position (refus = pas d'encaissement) ; « traceur » ne la prend que si le porteur a coché la case.
    const pl = st.billet?.place; let geo = null;
    if (pl && (pl.mode === 'require' || $('#share').checked)) {
      $('#err').textContent = t('placeAsking'); geo = await position(); $('#err').textContent = '';
      if (!geo && pl.mode === 'require') { $('#err').textContent = t('placeDenied'); return; }
    }
    const r = await call('redeem', geo ? { parts: st.parts, dest: st.dest, geo } : { parts: st.parts, dest: st.dest });
    st.parts = []; st.verified = false;
    $('#done-t').textContent = r.status === 'done' ? t('doneT', amount(r.zen_cents)) : t('pendT');
    $('#done-p').textContent = r.status === 'done' ? t('doneP', shortAddr(r.dest)) : t('pendP', shortAddr(r.dest));
    show('done');
  } catch (e) { $('#err').textContent = e.message; }
  finally { b.disabled = false; }
};
$('#again').onclick = () => { st.billet = null; st.parts = []; st.verified = false; st.mode = 'billet'; $('#dest').value = ''; $('#s2-next').disabled = true; $('#dest-state').textContent = ''; refresh(); show('s1'); startCamera(); };
addEventListener('pagehide', stopCamera);
showMine();

// ── Démarrage : le lien de vérification d'un billet porte son adresse (`/scan?g1pub=…`) ─────────────────────────
localize(); chips(); show('s1'); booted = true;
const first = new URLSearchParams(location.search).get('g1pub');
if (first && classify(first).kind === 'address') checkBillet(first);
else hint(t('hintFrame'));
startCamera();
