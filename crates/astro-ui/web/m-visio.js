'use strict';
// Visio : diagnostic de la station (STUN, TURN, serveurs supplémentaires) et test réel depuis ce navigateur.
// Ce que la station ne peut pas voir seule — le port UDP ouvert depuis Internet — se prouve ici : un vrai essai d'ICE avec
// les serveurs que les membres utilisent, à lancer depuis un autre réseau (téléphone en 4G, Wi-Fi coupé).
const LEVEL = { ok: '✔', warn: '⚠', fail: '✘' };

// Candidats ICE obtenus avec la configuration réelle de la station : host (réseau local), srflx (STUN), relay (TURN).
export async function iceTest(K, ms = 8000) {
  const r = await K.api('/api/v1/call/ice'), at = `${location.hostname}:${r.stun_port}`;
  const iceServers = [...(r.stun_port ? [{ urls: `stun:${at}` }] : []), ...(r.stun_port && r.turn ? [{ urls: `turn:${at}?transport=udp`, username: r.turn.username, credential: r.turn.credential }] : []),
    ...r.servers.map(u => (typeof u === 'string' ? { urls: u } : u))];
  const pc = new RTCPeerConnection({ iceServers }), kinds = new Set(), errors = [];
  pc.onicecandidate = e => { if (e.candidate?.type) kinds.add(e.candidate.type); };
  pc.onicecandidateerror = e => errors.push(`${e.url || '?'} (${e.errorCode})`);
  pc.createDataChannel('essai');
  await pc.setLocalDescription(await pc.createOffer());
  await new Promise(ok => { const t = setTimeout(ok, ms); pc.addEventListener('icegatheringstatechange', () => { if (pc.iceGatheringState === 'complete') { clearTimeout(t); ok(); } }); });
  pc.close();
  return { stun: kinds.has('srflx'), relay: kinds.has('relay'), host: kinds.has('host'), errors, expectTurn: !!(r.turn || r.servers.some(u => /^turns?:/.test(u.urls || u))), servers: iceServers.length };
}

export default function visio(K) {
  const { h, t } = K, api = '/api/v1/station/admin/visio';
  const out = h('div', { role: 'status' }), pub = h('input', { type: 'checkbox', id: 'vi-pub' });
  const busy = (b, on) => { b.disabled = on; };

  const diag = h('button', { onclick: async ev => {
    busy(ev.target, true); out.replaceChildren(h('p', { class: 'muted' }, t('Sondage en cours…')));
    try {
      const r = await K.api(api, { method: 'POST', body: { public: pub.checked } });
      out.replaceChildren(h('ul', { class: 'vi-steps' }, r.steps.map(s => h('li', { class: s.level === 'ok' ? '' : s.level === 'fail' ? 'down' : 'degraded' },
        `${LEVEL[s.level]} `, h('strong', {}, t(s.title)), ' — ', s.found,
        s.cause ? h('div', { class: 'muted' }, t('Cause probable : '), s.cause) : null,
        s.remedy ? h('div', {}, t('À faire : '), s.remedy) : null))));
    } catch (e) { out.replaceChildren(h('p', { class: 'err' }, e.message)); }
    busy(ev.target, false);
  } }, t('Diagnostiquer la station'));

  const test = h('button', { class: 'ghost', onclick: async ev => {
    if (!window.RTCPeerConnection) return K.toast(t('Ce navigateur ne sait pas faire de visio.'));
    busy(ev.target, true); out.replaceChildren(h('p', { class: 'muted' }, t('Essai d\'appel en cours (8 s au plus)…')));
    try {
      const r = await iceTest(K), say = (cls, txt) => h('p', { class: cls }, txt);
      out.replaceChildren(
        r.relay ? say('', '✔ ' + t('Relais TURN joint : le son et l\'image peuvent passer par une station, même entre deux réseaux fermés.'))
          : r.stun ? say(r.expectTurn ? 'degraded' : '', (r.expectTurn ? '⚠ ' : '✔ ') + t('STUN joint (appel direct possible), mais pas le relais TURN.') + (r.expectTurn ? ' ' + t('Le relais attendu ne répond pas depuis ce réseau : le port UDP est filtré ou non redirigé.') : ''))
            : say('down', '✘ ' + t('Aucun serveur de la station ne répond depuis ce réseau : UDP bloqué, ou port non redirigé sur la box.')),
        ...(r.errors.length ? [h('p', { class: 'muted' }, t('Erreurs du navigateur : {0}', r.errors.join(', ')))] : []),
        h('p', { class: 'muted' }, t('Cet essai éprouve le réseau de cet appareil. Depuis le Wi-Fi de la station tout paraît bon : refaites-le depuis un téléphone en 4G (Wi-Fi coupé) pour prouver l\'accès depuis Internet.')));
    } catch (e) { out.replaceChildren(h('p', { class: 'err' }, e.message)); }
    busy(ev.target, false);
  } }, t('Tester depuis ce navigateur'));

  return h('section', { class: 'card wide' }, h('h2', {}, t('Visio : STUN et TURN')),
    h('p', { class: 'muted' }, t('Pour qu\'un appel passe entre deux réseaux, la station sert de STUN (elle dit à chacun son adresse) et de relais TURN (elle porte le son et l\'image quand rien d\'autre ne passe). Un seul port UDP, le même numéro que l\'interface web, doit être redirigé sur la box.')),
    h('p', {}, diag, ' ', h('label', { for: 'vi-pub' }, pub, ' ', t('Interroger un STUN public (il voit l\'adresse IP de la station)')), ' ', test),
    out,
    h('p', { class: 'muted' }, t('Serveur supplémentaire (CGNAT, ou pour soulager la station) : option --ice-server « stun:hôte:3478 » ou « turn:hôte:3478|utilisateur|secret », ou ice_servers dans station.conf.')));
}
