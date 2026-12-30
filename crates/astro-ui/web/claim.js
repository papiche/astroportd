'use strict';
// Accepter, avec son compte de CETTE station, l'invitation d'une autre station : `/claim#origin=<station>&token=<jeton>`.
// Avec `&kind=wallet`, c'est un portefeuille offert par une UPlanet Ẑen de cette station-là (`/wallet/<jeton>`) : il s'ajoute à
// « Mes Ẑen », et ses codes s'affichent une seule fois.
// Le jeton est dans le fragment (jamais envoyé à un serveur) et retiré de l'adresse dès la lecture. La signature qui prouve
// l'identité est faite par cette station avec la clé du compte : elle ne quitte jamais cette station.
const $ = s => document.querySelector(s);
const lang = (() => { const l = (navigator.language || 'fr').slice(0, 2); return ['fr', 'en', 'es'].includes(l) ? l : 'en'; })();
const T = {
  en: { skip: 'Skip to content', loading: 'Loading…', email: 'Your email address', pass: 'PASS code', go: 'Continue', accept: 'Accept the invitation', none: 'No MULTIPASS yet?', signup: 'Create mine on this station', done0: h => `Accepted: you are now in touch, through ${h}.`, open: 'Open my space',
    ask: (h, who) => `You are invited from ${h}. What is sent to you will be added to the account ${who}.`, login: h => `Log in to accept the invitation from ${h}.`,
    done: (h, n) => `Accepted: the photos from ${h} are on their way (${n}).`, warn: w => `Note: ${w}`, bad: 'This link is incomplete: open it again from the invitation page.', down: 'Station unreachable.',
    invite_gone: 'This link is no longer valid (used, expired or withdrawn).', pass_denied: 'Wrong PASS code.', pass_locked: 'Too many attempts: try again later.',
    wlogin: h => `Log in to add the wallet offered by ${h}.`, wask: (h, c, n, who) => `${h} offers you a ${c} wallet (${n}). It will be opened under your address ${who}, which ${h} will therefore know.`,
    waccept: 'Open this wallet', wdone: c => `${c} wallet added to “My Ẑen”.`, wcodes: h => `These codes open this wallet on ${h}. Keep them: they will not be shown again.`, wmine: 'Open My Ẑen',
    id: 'Login', pcode: 'PASS code', tok: 'Login token', card: 'Recovery key' },
  es: { skip: 'Ir al contenido', loading: 'Cargando…', email: 'Su dirección de correo', pass: 'Código PASS', go: 'Continuar', accept: 'Aceptar la invitación', none: '¿Aún sin MULTIPASS?', signup: 'Crear el mío en esta estación', done0: h => `Aceptado: ya están en contacto, por ${h}.`, open: 'Abrir mi espacio',
    ask: (h, who) => `Le invitan desde ${h}. Lo que le envíen se añadirá a la cuenta ${who}.`, login: h => `Inicie sesión para aceptar la invitación de ${h}.`,
    done: (h, n) => `Aceptado: las fotos de ${h} están en camino (${n}).`, warn: w => `Nota: ${w}`, bad: 'Este enlace está incompleto: ábralo de nuevo desde la página de invitación.', down: 'Estación inaccesible.',
    invite_gone: 'Este enlace ya no es válido (usado, caducado o retirado).', pass_denied: 'Código PASS incorrecto.', pass_locked: 'Demasiados intentos: inténtelo más tarde.',
    wlogin: h => `Inicie sesión para añadir el monedero que le ofrece ${h}.`, wask: (h, c, n, who) => `${h} le ofrece un monedero ${c} (${n}). Se abrirá con su dirección ${who}, que ${h} conocerá.`,
    waccept: 'Abrir este monedero', wdone: c => `Monedero ${c} añadido a «Mis Ẑen».`, wcodes: h => `Estos códigos abren este monedero en ${h}. Guárdelos: no se volverán a mostrar.`, wmine: 'Abrir Mis Ẑen',
    id: 'Identificador', pcode: 'Código PASS', tok: 'Token de conexión', card: 'Clave de recuperación' },
};
const fr = {
  ask: (h, who) => `On vous invite depuis ${h}. Ce qui vous est envoyé sera ajouté au compte ${who}.`, login: h => `Connectez-vous pour accepter l’invitation venue de ${h}.`,
  done0: h => `Accepté : vous voilà proches (${h}).`, done: (h, n) => `Accepté : les photos de ${h} sont en route (${n}).`, warn: w => `À noter : ${w}`, bad: 'Ce lien est incomplet : rouvrez-le depuis la page d’invitation.', down: 'Station injoignable.',
  invite_gone: 'Ce lien ne sert plus (utilisé, expiré ou retiré).', pass_denied: 'Code PASS incorrect.', pass_locked: 'Trop d’essais : réessayez plus tard.',
  wlogin: h => `Connectez-vous pour ajouter le portefeuille que vous offre ${h}.`, wask: (h, c, n, who) => `${h} vous offre un portefeuille ${c} (${n}). Il sera ouvert à votre adresse ${who}, que ${h} connaîtra donc.`,
  waccept: 'Ouvrir ce portefeuille', wdone: c => `Portefeuille ${c} ajouté à « Mes Ẑen ».`, wcodes: h => `Ces codes ouvrent ce portefeuille sur ${h}. Gardez-les : ils ne seront plus affichés.`, wmine: 'Ouvrir Mes Ẑen',
  id: 'Identifiant', pcode: 'Code PASS', tok: 'Jeton de connexion', card: 'Clé de secours',
};
const t = (k, ...a) => { const v = (T[lang] || fr)[k] ?? fr[k]; return typeof v === 'function' ? v(...a) : v; };
if (lang !== 'fr') {
  document.documentElement.lang = lang;
  for (const el of document.querySelectorAll('[data-t]')) { const v = (T[lang] || {})[el.dataset.t]; if (typeof v === 'string') el.textContent = v; }
}
const why = (r, j) => (j.code && t(j.code)) || j.error || t('down');
const params = new URLSearchParams(location.hash.slice(1));
const token = params.get('token') || '', origin = (() => { try { const u = new URL(params.get('origin') || ''); return u.protocol === 'https:' || u.hostname === 'localhost' ? u.origin : ''; } catch { return ''; } })();
history.replaceState(null, '', location.pathname);
const host = origin && new URL(origin).host, wallet = params.get('kind') === 'wallet', link = origin + '/wallet/' + token;
let basic = null, who = '';

const fail = msg => { $('#title').textContent = ''; $('#lead').textContent = msg; };
async function session(b) {
  try {
    const r = await fetch('/api/v1/me', { headers: { Authorization: 'Basic ' + b }, cache: 'no-store' });
    if (!r.ok) return false;
    who = (await r.json()).email; basic = b; return true;
  } catch { return false; }
}
const post = (url, body) => fetch(url, { method: 'POST', cache: 'no-store', headers: { Authorization: 'Basic ' + basic, 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
async function ask() {
  $('#login').hidden = true; $('#title').textContent = host;
  if (!wallet) { $('#ask').hidden = false; $('#lead').textContent = t('ask', host, who); return; }
  // Portefeuille : d'abord ce qu'il est, et ce que l'autre station saura (l'adresse) ; rien n'est ouvert avant l'accord.
  try {
    const r = await post('/api/v1/me/wallets', { url: link, confirm: false, lang }), j = await r.json().catch(() => ({}));
    if (!r.ok) return fail(why(r, j));
    const l = j.look || {};
    $('#yes').textContent = t('waccept'); $('#ask').hidden = false;
    $('#lead').textContent = t('wask', host, `${l.currency || 'Ẑen'}`, l.name || j.plane, j.email || who);
  } catch { fail(t('down')); }
}
async function init() {
  if (!/^[0-9a-f]{32}$/.test(token) || !origin) return fail(t('bad'));
  $('#title').textContent = host;
  let saved = null;
  try { saved = localStorage.getItem('basic'); } catch { /* pas de session mémorisée */ }
  if (saved && await session(saved)) return ask();
  $('#lead').textContent = wallet ? t('wlogin', host) : t('login', host); $('#login').hidden = false; $('#u').focus();
  // Nouveau venu qui a choisi cette station : l'invitation l'attend dans cet onglet pendant qu'il crée son MULTIPASS (register.js y revient).
  $('#new').hidden = wallet;
  $('#signup').onclick = () => { try { sessionStorage.setItem('claim', JSON.stringify({ origin, token })); } catch { /* il rouvrira le lien */ } };
}
// Pas de session dans ce navigateur (ex. Safari alors que l'application installée a la sienne) : le PASS suffit.
// La session obtenue reste en mémoire, elle n'est pas enregistrée ici.
$('#login').onsubmit = async ev => {
  ev.preventDefault();
  const b = $('#login-go'); b.disabled = true; $('#login-e').textContent = '';
  try {
    const r = await fetch('/api/v1/account/unlock', { method: 'POST', cache: 'no-store', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ email: $('#u').value.trim(), pass: $('#p').value }) }), j = await r.json().catch(() => ({}));
    if (!r.ok) { $('#login-e').textContent = why(r, j); return; }
    $('#p').value = '';
    if (await session(btoa(j.email + ':' + j.token))) ask(); else $('#login-e').textContent = t('down');
  } catch { $('#login-e').textContent = t('down'); } finally { b.disabled = false; }
};
$('#yes').onclick = async ev => {
  ev.target.disabled = true; $('#err').textContent = '';
  if (wallet) return openWallet(ev.target);
  try {
    const r = await fetch('/api/v1/invites/remote-accept', { method: 'POST', cache: 'no-store', headers: { Authorization: 'Basic ' + basic, 'Content-Type': 'application/json' }, body: JSON.stringify({ origin, token }) }), j = await r.json().catch(() => ({}));
    if (!r.ok) { $('#err').textContent = why(r, j); ev.target.disabled = false; return; }
    $('#ask').hidden = true; $('#lead').hidden = true; $('#title').textContent = '';
    $('#done').hidden = false; $('#done-t').textContent = j.count === 0 ? t('done0', j.from) : t('done', j.from, j.sent + (j.later || 0)); $('#done-t').focus();
    if (j.warnings && j.warnings.length) $('#warns').textContent = t('warn', j.warnings.join(' ; '));
  } catch { $('#err').textContent = t('down'); ev.target.disabled = false; }
};
async function openWallet(btn) {
  try {
    const r = await post('/api/v1/me/wallets', { url: link, confirm: true, lang }), j = await r.json().catch(() => ({}));
    if (!r.ok) { $('#err').textContent = why(r, j); btn.disabled = false; return; }
    $('#ask').hidden = true; $('#lead').hidden = true; $('#title').textContent = '';
    $('#done').hidden = false; $('#done-t').textContent = t('wdone', j.wallet?.currency || 'Ẑen'); $('#open').textContent = t('wmine');
    if (j.warning) $('#warns').textContent = t('warn', j.warning);
    const c = j.created;
    if (c) {
      const dl = $('#codes');
      for (const [k, v] of [['id', c.email], ['pcode', c.pass], ['tok', c.token], ['card', c.card]]) {
        if (!v) continue;
        const dt = document.createElement('dt'), dd = document.createElement('dd'), code = document.createElement('code');
        dt.textContent = t(k); code.textContent = v; dd.append(code); dl.append(dt, dd);
      }
      dl.hidden = false; $('#codes-n').textContent = t('wcodes', host); $('#codes-n').hidden = false;
    }
    $('#done-t').focus();
  } catch { $('#err').textContent = t('down'); btn.disabled = false; }
}
$('#open').onclick = () => { location.href = wallet ? '/#/money' : '/'; };
init();
