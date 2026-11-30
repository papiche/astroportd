'use strict';
// Offre de portefeuille (`/wallet/<jeton>`) : dit quelle UPlanet l'offre, puis mène le membre à SA station (`/claim`), où il
// accepte connecté. Le jeton voyage dans le fragment de l'adresse de destination, que le navigateur n'envoie à aucun serveur.
const $ = s => document.querySelector(s);
const lang = (() => { const l = (navigator.language || 'fr').slice(0, 2); return ['fr', 'en', 'es'].includes(l) ? l : 'en'; })();
const T = {
  en: { skip: 'Skip to content', loading: 'Loading…', here: 'My account is on this station', away: 'My account is on another station', awaylabel: 'Address of your station', go: 'Continue', none: 'I don’t have a MULTIPASS yet',
    note: 'You keep your station, your files and your friends: this wallet is simply added to “My Ẑen”.',
    lead: (h, c, n) => `The station ${h} offers you a ${c} wallet (${n}).`, gone: 'This offer is no longer valid (used, expired or withdrawn).', bad: 'Invalid station address.', down: 'Station unreachable.' },
  es: { skip: 'Ir al contenido', loading: 'Cargando…', here: 'Mi cuenta está en esta estación', away: 'Mi cuenta está en otra estación', awaylabel: 'Dirección de su estación', go: 'Continuar', none: 'Aún no tengo MULTIPASS',
    note: 'Conserva su estación, sus archivos y sus amigos: este monedero simplemente se añade a «Mis Ẑen».',
    lead: (h, c, n) => `La estación ${h} le ofrece un monedero ${c} (${n}).`, gone: 'Esta oferta ya no es válida (usada, caducada o retirada).', bad: 'Dirección de estación no válida.', down: 'Estación inaccesible.' },
};
const fr = {
  lead: (h, c, n) => `La station ${h} vous offre un portefeuille ${c} (${n}).`, gone: 'Cette offre ne sert plus (utilisée, expirée ou retirée).', bad: 'Adresse de station invalide.', down: 'Station injoignable.',
};
const t = (k, ...a) => { const v = (T[lang] || fr)[k] ?? fr[k]; return typeof v === 'function' ? v(...a) : v; };
if (lang !== 'fr') {
  document.documentElement.lang = lang;
  for (const el of document.querySelectorAll('[data-t]')) { const v = (T[lang] || {})[el.dataset.t]; if (typeof v === 'string') el.textContent = v; }
}
const token = (location.pathname.match(/^\/wallet\/([0-9a-fA-F]{32})$/) || [])[1]?.toLowerCase() || '';
const claim = origin => origin + '/claim#origin=' + encodeURIComponent(location.origin) + '&token=' + token + '&kind=wallet';

async function init() {
  if (!token) { $('#title').textContent = ''; $('#lead').textContent = t('gone'); return; }
  try {
    const r = await fetch('/api/v1/wallet-offer/' + token, { cache: 'no-store' }), j = await r.json().catch(() => ({}));
    if (!r.ok) { $('#title').textContent = ''; $('#lead').textContent = r.status === 410 || r.status === 404 ? t('gone') : (j.error || t('down')); return; }
    const look = j.look || {};
    $('#title').textContent = j.label || `${look.symbol || 'Ẑ'} ${look.currency || 'Ẑen'}`;
    $('#lead').textContent = t('lead', location.host, look.currency || 'Ẑen', look.name || j.plane);
    $('#note').hidden = false; $('#choose').hidden = false; $('#here').focus();
  } catch { $('#lead').textContent = t('down'); }
}
$('#here').onclick = () => { location.href = claim(location.origin); };
$('#away-open').onclick = () => { $('#away').hidden = false; $('#choose').hidden = true; $('#away-host').focus(); };
$('#away').onsubmit = ev => {
  ev.preventDefault();
  try {
    const raw = $('#away-host').value.trim(), u = new URL(/^https?:\/\//.test(raw) ? raw : 'https://' + raw);
    if (!u.hostname.includes('.') && u.hostname !== 'localhost') throw new Error('hôte');
    location.href = claim(u.origin);
  } catch { $('#away-e').textContent = t('bad'); }
};
init();
