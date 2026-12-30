'use strict';
const $ = s => document.querySelector(s);
// Le français du code sert de clé ; les autres langues sont dans register.lang.js, chargé seulement s'il le faut.
const lang = (() => { const l = (navigator.language || 'fr').slice(0, 2); return ['fr', 'en', 'es'].includes(l) ? l : 'en'; })();
let dict = null;
const t = (s, ...a) => ((dict && dict[s]) || s).replace(/\{(\d)\}/g, (_, i) => a[i]);
// Page déjà écrite en français : chaque morceau de texte connu est remplacé sur place.
async function translate() {
  if (lang === 'fr') return;
  try { dict = (await import('/ui/register.lang.js')).default[lang]; } catch { return; /* la page reste en français */ }
  document.documentElement.lang = $('#lang').value = lang;
  document.title = t(document.title);
  const w = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  while (w.nextNode()) { const n = w.currentNode, k = n.data.trim(); if (dict[k]) n.data = n.data.replace(k, () => dict[k]); }
}
// Seuls l'identifiant et le PASS sont mis en avant ; le reste (clés) est replié dans « Détails techniques » et dans le .txt.
const FIELDS = [
  ['email', 'Identifiant de connexion (email)'],
  ['pass', 'Code PASS (connexion : identifiant + PASS)'],
  ['token', 'Jeton de connexion web (avec l’email)'],
  ['card', 'Clé de secours, part 1 sur 3 (seule, elle ne révèle rien ; avec la part d’un ami qui héberge votre sauvegarde, elle rétablit le compte sur une autre station)'],
  ['nsec', 'Clé secrète Nostr (nsec) : ne la montrez à personne'],
  ['npub', 'Clé publique Nostr (npub)'],
  ['g1pub', 'Portefeuille Ğ1'],
  ['nostrns', 'Espace IPNS'],
];
let card = null, captain = false;
const wtoken = location.pathname.startsWith('/w/') ? encodeURIComponent(location.pathname.slice(3)) : ''; // lien d'accueil de la station
// Invitation d'une autre station en attente dans cet onglet (claim.js) : on y revient, connecté, une fois le compte créé.
const claim = (() => { try { const c = JSON.parse(sessionStorage.getItem('claim')); return c && /^[0-9a-f]{32}$/.test(c.token) && typeof c.origin === 'string' ? c : null; } catch { return null; } })();
$('#guest').onchange = ev => { const g = ev.target.checked; $('#email').required = !g; $('#email').hidden = g; document.querySelector('label[for=email]').hidden = g; $('#alias-box').hidden = !g; };
const msg = { 400: 'Adresse refusée : vérifiez-la.', 409: 'Cette adresse a déjà un MULTIPASS ici.', 429: 'Trop d’inscriptions depuis votre réseau. Patientez un peu.', 501: 'L’inscription est fermée sur cette station.' };
// Bandeau « Vous êtes sur l'UPlanet … » : ce que fait cette UPlanet, la station, sa taille, et où aller pour ranger ses fichiers.
function showUplanet(j) {
  const u = j.uplanet; if (!u) return;
  $('#up-name').textContent = u.name || (u.origin ? 'ORIGIN' : t('sans nom'));
  const cur = u.currency || 'Ẑen', sym = u.symbol || 'Ẑ';
  $('#up-sym').textContent = '(' + (cur === u.name ? sym : cur + ', ' + sym) + ')';
  if (typeof u.logo === 'string' && u.logo.startsWith('data:image/')) { $('#up-logo').src = u.logo; $('#up-logo').hidden = false; }
  $('#up-what').textContent = u.origin ? t('L’UPlanet ouverte à tous : vos fichiers, vos photos et vos partages sont rangés ici.')
    : u.astro ? t('L’UPlanet de la coopérative : elle tient vos comptes en {0} et paie votre hébergement. Vos fichiers peuvent rester sur ORIGIN.', cur)
    : t('Une caisse : elle tient les comptes de ses membres en {0}. Elle ne range pas de fichiers.', cur);
  $('#const').textContent = $('#up-name').textContent;
  if (!u.storage) $('.lead').textContent = t('Votre compte dans cette caisse : votre solde et vos paiements en {0}, lisibles par vous seul.', cur);
  const meta = $('#up-meta'), bits = [];
  if (j.station) bits.push(t('Station {0}', j.station));
  if (j.stations > 1) bits.push(t('{0} stations dans cette UPlanet', j.stations));
  meta.textContent = bits.join(' · ');
  const link = (href, text) => { const a = document.createElement('a'); a.href = href; a.textContent = text; a.rel = 'noopener'; meta.append(document.createElement('br'), a); };
  if (typeof u.site === 'string' && u.site.startsWith('https://')) link(u.site, t('Site de l’UPlanet →'));
  if (!u.storage && !j.accounts_elsewhere && typeof j.origin_stations === 'string') link(j.origin_stations, t('Pour ranger vos fichiers : créer un MULTIPASS sur ORIGIN →'));
  $('#up').hidden = false;
}
async function init() {
  await translate();
  try {
    if (wtoken) { // lien d'accueil : la discussion avec l'hôte s'ouvre à l'arrivée
      const w = await fetch('/api/v1/welcome/' + wtoken, { cache: 'no-store' }), v = await w.json().catch(() => ({}));
      if (!w.ok) { $('#info').textContent = (!dict && v.error) || t('Ce lien d’accueil ne sert plus.'); return; }
      document.title = $('h1').textContent = t('Rejoindre {0}', v.from);
      $('.lead').textContent = t('{0} vous accueille sur sa station{1}. Votre MULTIPASS se crée en un instant, et vous arrivez dans la discussion avec {0}.', v.from, v.label ? ' (' + v.label + ')' : '');
      $('#const').textContent = v.constellation; $('#info').textContent = t('{0} place(s) restante(s) sur ce lien.', v.left);
      $('#open').textContent = t('Ouvrir la discussion'); $('#f').hidden = false; $('#email').focus();
      return;
    }
    const r = await fetch('/api/v1/register', { cache: 'no-store' });
    const j = await r.json();
    $('#const').textContent = j.constellation || '—';
    showUplanet(j);
    if (r.ok && j.captain_setup) { // station neuve : le premier compte est celui du Capitaine, gardé par le code d'installation
      captain = true;
      document.title = $('h1').textContent = $('#go').textContent = t('Créer le compte du Capitaine');
      $('.lead').textContent = t('Cette station n’a pas encore de Capitaine. Ce compte l’administrera : il se crée une seule fois, avec le code d’installation.');
      $('#guest').parentElement.hidden = true; $('#code-box').hidden = false; $('#code').required = true;
      $('#info').textContent = (j.uplanet ? '' : 'Constellation ' + j.constellation + ' · ') + t('Première installation.'); $('#f').hidden = false; $('#code').focus();
    } else if (r.ok && j.open) { $('#info').textContent = (j.uplanet ? '' : 'Constellation ' + j.constellation + ' · ') + t('Inscription ouverte.'); $('#f').hidden = false; $('#email').focus(); }
    else if (j.accounts_elsewhere) { // UPlanet Ẑen ou Â : on ne s'y inscrit pas, les comptes s'y ouvrent autrement
      document.title = $('h1').textContent = t('Ouvrir un compte en {0}', (j.uplanet && j.uplanet.currency) || 'Ẑen');
      $('.lead').textContent = t('On ne s’inscrit pas ici. Votre identité et vos fichiers vivent sur ORIGIN ; votre compte dans cette UPlanet s’y ajoute.');
      const box = $('#info'); box.textContent = ''; box.classList.remove('muted');
      const steps = document.createElement('ol'); steps.className = 'steps';
      const li = (text, href, label) => { const e = document.createElement('li'); e.append(text); if (href) { const a = document.createElement('a'); a.href = href; a.textContent = label; e.append(' ', a); } steps.append(e); };
      li(t('Pas encore de MULTIPASS ? Créez-le une fois, sur ORIGIN.'), typeof j.origin_stations === 'string' ? j.origin_stations : null, t('Trouver une station ORIGIN →'));
      li(t('Le Capitaine vous a envoyé un lien ou un QR de portefeuille ? Ouvrez-le : vous l’acceptez depuis votre propre station.'));
      li(t('Votre hébergement peut être payé depuis ce compte : demandez-le au Capitaine de votre station.'));
      box.append(steps);
      const foot = $('#const').parentElement, back = document.createElement('a'); back.href = '/'; back.textContent = t('Retour à la connexion'); foot.replaceChildren(back);
    }
    else { // complète ou fermée : renvoi vers l'annuaire des stations de l'UPlanet
      $('#info').textContent = ((!dict && j.error) || t('Inscription fermée sur cette station.')) + ' ';
      const a = document.createElement('a'); a.href = '/stations'; a.textContent = t('Trouver une station proche qui accueille encore →'); $('#info').append(a);
    }
  } catch { $('#info').textContent = t('Station injoignable.'); }
}
$('#f').onsubmit = async ev => {
  ev.preventDefault();
  const b = $('#go'); b.disabled = true; $('#err').textContent = '';
  try {
    const r = await fetch(wtoken ? '/api/v1/welcome/' + wtoken : '/api/v1/register', { method: 'POST', cache: 'no-store', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(captain ? { setup_code: $('#code').value.trim(), email: $('#email').value.trim(), lang: $('#lang').value } : $('#guest').checked ? { guest: true, alias: $('#alias').value.trim() || undefined, lang: $('#lang').value } : { email: $('#email').value.trim(), lang: $('#lang').value }) });
    const j = await r.json().catch(() => ({}));
    if (r.status === 409 && j.code === 'email_elsewhere' && j.suggestion) { $('#email').value = j.suggestion; $('#email').focus(); }
    if (!r.ok) {
      // Le message de la station est en français : ailleurs, celui de cette page, choisi d'après le code.
      const own = j.code === 'email_elsewhere' && j.suggestion ? t('Cette adresse a déjà un compte sur une autre station. Pour en avoir un ici, ajoutez +quelquechose avant le @, par exemple {0}.', j.suggestion) : msg[r.status] ? t(msg[r.status]) : '';
      $('#err').textContent = ((dict && !captain) || r.status === 429 ? own : j.error || own) || (!dict && j.error) || t('Échec de l’inscription.'); return;
    }
    card = j;
    // « Garder le contact » avec la personne qui a aidé (hello.js) : seuls l'e-mail et le jeton de connexion web passent.
    if (j.email && j.token) document.dispatchEvent(new CustomEvent('astro:registered', { detail: { email: j.email, token: j.token } }));
    const dl = $('#card');
    dl.replaceChildren();
    $('#k-email').textContent = j.email || '';
    $('#k-pass').textContent = j.pass || '';
    $('#k-pass').parentElement.querySelectorAll('dt')[1].hidden = $('#k-pass').hidden = !j.pass;
    for (const [k, label] of FIELDS) {
      if (!j[k] || k === 'email' || k === 'pass') continue;
      const dt = document.createElement('dt'), dd = document.createElement('dd');
      dt.textContent = t(label); dd.textContent = j[k];
      dl.append(dt, dd);
    }
    // QR de la clé de secours (part 1), rendu par la station (SVG autonome) : lu comme document SVG, jamais inséré comme HTML.
    const qr = $('#qr');
    qr.querySelector('svg')?.remove();
    const svg = j.card_svg && new DOMParser().parseFromString(j.card_svg, 'image/svg+xml').documentElement;
    if (svg && svg.nodeName === 'svg') { qr.append(document.importNode(svg, true)); qr.hidden = false; }
    if (claim) $('#open').textContent = t('Accepter l’invitation');
    $('#f').hidden = true; $('#done').hidden = false; $('#done-t').focus();
  } catch { $('#err').textContent = t('Station injoignable.'); } finally { b.disabled = false; }
};
// Quartier : la position du navigateur, arrondie par la station à 0,01° (≈ 1 km). Rien n'est envoyé sans ce geste.
$('#geo-go').onclick = () => {
  const st = $('#geo-st'), b = $('#geo-go');
  if (!card || !navigator.geolocation) { st.textContent = t('Position indisponible sur cet appareil.'); return; }
  b.disabled = true; st.textContent = t('Recherche de votre position…');
  navigator.geolocation.getCurrentPosition(async p => {
    try {
      const r = await fetch('/api/v1/account/position', { method: 'POST', cache: 'no-store', headers: { 'Content-Type': 'application/json', Authorization: 'Basic ' + btoa(card.email + ':' + card.token) }, body: JSON.stringify({ lat: p.coords.latitude, lon: p.coords.longitude }) });
      const j = await r.json().catch(() => ({}));
      st.textContent = r.ok ? t('Quartier enregistré ✓') : ((!dict && j.error) || t('Échec de l’enregistrement.'));
      if (!r.ok) b.disabled = false;
    } catch { st.textContent = t('Station injoignable.'); b.disabled = false; }
  }, e => { st.textContent = e.code === 1 ? t('Vous avez refusé la position : vous pourrez l’indiquer plus tard.') : t('Position introuvable.'); b.disabled = false; }, { enableHighAccuracy: false, timeout: 15000, maximumAge: 600000 });
};
$('#print').onclick = () => window.print();
$('#save').onclick = () => {
  if (!card) return;
  const text = 'MULTIPASS ' + card.constellation + '\n' + FIELDS.filter(([k]) => card[k]).map(([k, l]) => t(l) + '\n  ' + card[k]).join('\n') + '\n\n' + t('Gardez ce fichier hors ligne. Il ne sera plus jamais affiché.') + '\n';
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob([text], { type: 'text/plain' }));
  a.download = 'multipass-' + card.email + '.txt';
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
};
$('#open').onclick = () => {
  if (!card) return;
  try { localStorage.setItem('basic', btoa(card.email + ':' + card.token)); } catch { /* connexion manuelle */ }
  if (claim) {
    try { sessionStorage.removeItem('claim'); } catch { /* sans suite */ }
    location.href = '/claim#origin=' + encodeURIComponent(claim.origin) + '&token=' + claim.token;
    return;
  }
  location.href = card.chat_peer ? '/#/chat?peer=' + card.chat_peer : '/';
};
init();
