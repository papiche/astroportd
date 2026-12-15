'use strict';
// PASS oublié : la carte imprimée (part 1) n'est envoyée qu'à cette station (POST /api/v1/pass-reset), jamais stockée dans la page ;
// la station la vérifie avec la part qu'elle garde, puis une personne de confiance (gardien ou Capitaine) confirme d'un geste.
const $ = s => document.querySelector(s);
const lang = (() => { const l = (navigator.language || 'fr').slice(0, 2); return ['fr', 'en', 'es'].includes(l) ? l : 'en'; })();
const T = {
  en: { skip: 'Skip to content', title: '🔐 I forgot my PASS code', label: 'Your rescue card', scan: 'Scan the QR with the camera', check: 'Check my card',
    lead: 'Scan your <strong>rescue card</strong> (the QR printed when your account was created), then <strong>call a friend</strong>: the trusted person you choose confirms it is really you, and you choose a new PASS code. Your keys, friends and files do not change.',
    who: 'Who can confirm it is you?', whohelp: 'Choose a person, then call them (or go and see them): they confirm from their own space, without copying anything. They never see your new code.',
    need2: 'You are the Captain: two different guardians must confirm.', nobody: 'Nobody can confirm for you yet: no guardian has been named, and this station has no Captain. Ask the person who signed you up for help.',
    np: 'Choose your new PASS code', p1: 'New PASS code (4 to 6 digits)', p2: 'Once more', save: 'Save my new code', done: 'Done: your PASS code is changed',
    after: 'Log in with your address and your new code. Your other sessions (phone, computer) were closed: log them in again with the new code.', open: 'Log in',
    lost: 'Lost your card? Talk to your Captain: without the card, this is not possible.',
    guardian: 'guardian', captain: 'Captain of your station', anon: 'A guardian without a public name', ask: 'Ask', asked: 'alerted — call now', confirmed: 'confirmed', denied: 'did not recognise the request', online: 'seen recently',
    waiting: 'Waiting for confirmation (until {0}). Call the person you chose.', approved: 'Confirmed! Choose your new code before {0}.', expired: 'The request has expired: choose someone again.',
    left: '{0} request(s) left today.', same: 'The two codes are different.', down: 'Station unreachable.', fail: 'Failed.', cam: 'Camera unavailable: paste the code instead.',
    stop: 'Stop the camera', https: 'The camera only opens on a secure connection (https): paste the code from your card instead.', notcard: 'This QR is not a rescue card: show the QR of your printed card.', denied_cam: 'Camera refused: allow it in your browser, or paste the code.', },
  es: { skip: 'Ir al contenido', title: '🔐 Olvidé mi código PASS', label: 'Su tarjeta de rescate', scan: 'Escanear el QR con la cámara', check: 'Verificar mi tarjeta',
    lead: 'Escanee su <strong>tarjeta de rescate</strong> (el QR impreso al crear su cuenta) y luego <strong>llame a un amigo</strong>: la persona de confianza que elija confirma que es usted, y usted elige un nuevo código PASS. Sus claves, amigos y archivos no cambian.',
    who: '¿Quién puede confirmar que es usted?', whohelp: 'Elija una persona y llámela (o vaya a verla): confirma desde su espacio, sin copiar nada. Nunca ve su nuevo código.',
    need2: 'Usted es el Capitán: dos guardianes distintos deben confirmar.', nobody: 'Nadie puede confirmar por usted todavía: no se ha designado ningún guardián y esta estación no tiene Capitán. Pida ayuda a quien le inscribió.',
    np: 'Elija su nuevo código PASS', p1: 'Nuevo código PASS (4 a 6 cifras)', p2: 'Otra vez', save: 'Guardar mi nuevo código', done: 'Listo: su código PASS ha cambiado',
    after: 'Conéctese con su dirección y su nuevo código. Sus otras sesiones (teléfono, ordenador) se cerraron: vuelva a conectarlas con el nuevo código.', open: 'Conectarme',
    lost: '¿Perdió su tarjeta? Hable con su Capitán: sin la tarjeta, esto no es posible.',
    guardian: 'guardián', captain: 'Capitán de su estación', anon: 'Un guardián sin nombre público', ask: 'Pedir', asked: 'aviso enviado — llame ahora', confirmed: 'ha confirmado', denied: 'no reconoció la solicitud', online: 'visto recientemente',
    waiting: 'Esperando la confirmación (hasta las {0}). Llame a la persona elegida.', approved: '¡Confirmado! Elija su nuevo código antes de las {0}.', expired: 'La solicitud ha caducado: elija de nuevo a alguien.',
    left: 'Le quedan {0} solicitud(es) hoy.', same: 'Los dos códigos son distintos.', down: 'Estación inaccesible.', fail: 'Error.', cam: 'Cámara no disponible: pegue el código.',
    stop: 'Detener la cámara', https: 'La cámara solo se abre con una conexión segura (https): pegue el código de su tarjeta.', notcard: 'Este QR no es una tarjeta de rescate: muestre el QR de su tarjeta impresa.', denied_cam: 'Cámara rechazada: permítala en su navegador o pegue el código.', },
};
const fr = { guardian: 'gardien', captain: 'Capitaine de votre station', anon: 'Un gardien sans nom public', ask: 'Demander', asked: 'alerte envoyée — appelez maintenant', confirmed: 'a confirmé', denied: 'n’a pas reconnu la demande', online: 'vu récemment',
  waiting: 'En attente de confirmation (jusqu’à {0}). Appelez la personne choisie.', approved: 'Confirmé ! Choisissez votre nouveau code avant {0}.', expired: 'La demande a expiré : choisissez de nouveau quelqu’un.',
  left: 'Encore {0} demande(s) possible(s) aujourd’hui.', same: 'Les deux codes sont différents.', down: 'Station injoignable.', fail: 'Échec.', cam: 'Caméra indisponible : collez le code.',
  stop: 'Arrêter la caméra', https: 'La caméra ne s’ouvre que sur une connexion sécurisée (https) : collez plutôt le code de votre carte.', notcard: 'Ce QR n’est pas une carte de secours : montrez le QR de votre carte imprimée.', denied_cam: 'Caméra refusée : autorisez-la dans votre navigateur, ou collez le code.' };
const t = (k, ...a) => a.reduce((s, v, i) => s.replace(`{${i}}`, v), (T[lang] || fr)[k] ?? fr[k]);
if (lang !== 'fr') {
  document.documentElement.lang = lang;
  // Les traductions ne portent que des <strong> : on les reconstruit en nœuds (jamais d'innerHTML).
  const rich = v => v.split(/(<strong>.*?<\/strong>)/).filter(Boolean).map(p => p.startsWith('<strong>') ? Object.assign(document.createElement('strong'), { textContent: p.slice(8, -9) }) : document.createTextNode(p));
  for (const el of document.querySelectorAll('[data-t]')) { const v = (T[lang] || {})[el.dataset.t]; if (typeof v === 'string') el.replaceChildren(...rich(v)); }
  document.title = (T[lang] || {}).title || document.title;
}
const el = (tag, props, ...kids) => { const e = Object.assign(document.createElement(tag), props || {}); e.append(...kids); return e; };
const hour = s => new Date(s * 1000).toLocaleTimeString(lang, { hour: '2-digit', minute: '2-digit' });
const card = () => $('#card').value.split(/\s+/).find(w => w.startsWith('astro-share:')) || '';
let poll = 0, stop = null;

const call = async body => {
  const r = await fetch('/api/v1/pass-reset', { method: 'POST', cache: 'no-store', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ ...body, card: card() }) });
  const j = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(j.error || t('fail'));
  return j;
};
const fail = e => { $('#err').textContent = e instanceof TypeError ? t('down') : e.message; };

// Les personnes qui peuvent confirmer : nom public seulement, et ce que chacune a fait.
const render = v => {
  $('#err').textContent = '';
  $('#who').hidden = false;
  $('#need2').hidden = v.need < 2;
  $('#nobody').hidden = (v.validators || []).length > 0;
  const open = v.status !== 'approved';
  $('#list').replaceChildren(...(v.validators || []).map(p => {
    const name = p.name || (p.role === 'captain' ? t('captain') : t('anon'));
    const role = p.role === 'captain' ? (p.name ? ` (${t('captain')})` : '') : ` — ${t('guardian')}`;
    const state = { asked: t('asked'), confirmed: t('confirmed'), denied: t('denied') }[p.state];
    const li = el('li', {}, `${p.online ? '🟢' : '⚪'} `, el('strong', { textContent: name }), role, state ? ` · ${state}` : '');
    if (open && p.state === 'available') {
      const b = el('button', { type: 'button', textContent: `${t('ask')} — ${name}` });
      b.onclick = async () => { b.disabled = true; try { render(await call({ op: 'ask', to: p.id })); } catch (e) { fail(e); b.disabled = false; } };
      li.append(' ', b);
    }
    return li;
  }));
  const status = { waiting: t('waiting', v.expires_at ? hour(v.expires_at) : ''), approved: t('approved', v.set_before ? hour(v.set_before) : ''), expired: t('expired') }[v.status] || '';
  $('#rs').textContent = [status, v.status === 'none' || v.status === 'expired' ? t('left', v.asks_left) : ''].filter(Boolean).join(' ');
  if (v.status === 'waiting' && !poll) poll = setInterval(() => call({ op: 'status' }).then(render).catch(() => {}), 5000);
  if (v.status !== 'waiting') { clearInterval(poll); poll = 0; }
  if (v.status === 'approved' && $('#np').hidden) { $('#np').hidden = false; $('#np-t').focus(); }
};

$('#f').onsubmit = async ev => {
  ev.preventDefault();
  stopCam();
  const b = $('#check'); b.disabled = true;
  try { render(await call({ op: 'check' })); $('#who-t').focus(); } catch (e) { fail(e); } finally { b.disabled = false; }
};

$('#np').onsubmit = async ev => {
  ev.preventDefault();
  const [a, c] = [$('#p1').value.trim(), $('#p2').value.trim()];
  if (a !== c) { $('#err').textContent = t('same'); return; }
  const b = $('#save'); b.disabled = true;
  try {
    await call({ op: 'set', pass: a });
    clearInterval(poll); poll = 0;
    $('#card').value = ''; $('#p1').value = ''; $('#p2').value = ''; $('#err').textContent = '';
    for (const s of ['#f', '#who', '#np']) $(s).hidden = true;
    $('#done').hidden = false; $('#done-t').focus();
  } catch (e) { fail(e); } finally { b.disabled = false; }
};

// Caméra : le lecteur partagé (scan-cam.js : BarcodeDetector, sinon jsQR), pour que tout navigateur lise la carte. Le bouton
// est toujours là : sans caméra (page en http, refus, appareil sans caméra), il dit pourquoi et propose de coller le code.
const scanLabel = $('#scan').textContent;
const stopCam = () => { if (stop) stop(); stop = null; $('#cam').hidden = true; Object.assign($('#scan'), { disabled: false, textContent: scanLabel }); };
$('#scan').hidden = false;
$('#scan').onclick = async () => {
  $('#err').textContent = '';
  if (stop) { stopCam(); return; }
  if (!window.isSecureContext || !navigator.mediaDevices?.getUserMedia) { $('#err').textContent = t('https'); return; }
  const v = $('#cam');
  $('#scan').disabled = true;
  try {
    const { watch } = await import('/ui/scan-cam.js');
    v.hidden = false;
    stop = await watch(v, text => {
      const c = text.split(/\s+/).find(w => w.startsWith('astro-share:'));
      if (!c) { $('#err').textContent = t('notcard'); return; }
      $('#card').value = c;
      stopCam();
      $('#f').requestSubmit();
    });
    $('#scan').disabled = false;
    $('#scan').textContent = t('stop');
  } catch (e) { stopCam(); $('#err').textContent = e?.name === 'NotAllowedError' ? t('denied_cam') : t('cam'); }
};
