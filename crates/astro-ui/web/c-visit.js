'use strict';
// Conversation avec un visiteur (« 🙋 Un coup de main ? », docs/design/ACCUEIL.md), dans le chat : mêmes bulles, même saisie que
// les conversations entre proches. L'en-tête porte ce qui est propre à l'accueil : guider sur la page, voir son écran, visio,
// terminer ; et, quand le visiteur a gardé le contact, le pivot vers sa fiche du carnet et la conversation privée.
// Une salle prise a son flux (`/api/v1/hello/watch`) : messages, où en est le visiteur (avec son accord), poignée de main de la visio.
// Guider : la page du visiteur s'ouvre dans une fenêtre de guide (`#hello-guide=<salle>`, hello-live.js), qui parle à cet écran
// par postMessage (même origine).
import { servers, answer } from './call-core.js';

// `detail` : le panneau de droite du chat ; `close` : retour à la liste ; `changed` : la liste doit se relire.
export default function visit(K, detail, room, { close, changed }) {
  const { h, t } = K;
  const css = h('link', { rel: 'stylesheet', href: '/ui/m-hello.css' }); document.head.append(css);
  const post = (url, body) => K.api(url, { method: 'POST', body });
  const c = { room, pcs: {}, abort: new AbortController(), guide: 'off', view: null, win: null, r: null };
  const ago = s => { const m = Math.max(0, Math.round((Date.now() / 1000 - s) / 60)); return m < 1 ? t('à l’instant') : t('il y a {0} min', m); };
  const who = m => m.from === 'visitor' ? t('Visiteur') : m.from === 'bot' ? t('BRO (réponse automatique)') : m.auto ? t('Votre agent (réponse automatique)') : t('Vous');
  const say = h('p', { class: 'sr-only', role: 'status', 'aria-live': 'polite' });

  // ── En-tête : qui, où ; outils de l'accueil ──
  const title = h('strong', {}), sub = h('small', { class: 'muted' });
  const guideBtn = h('button', { type: 'button', onclick: () => guide() });
  const ask = kind => post('/api/v1/hello/helper-signal', { room, type: 'ask', media: kind }).then(() => { say.textContent = t('Proposition envoyée au visiteur.'); }, e => K.toast(e.message));
  const end = K.sure('⏹ ' + t('Terminer'), () => post('/api/v1/hello/end', { room }).then(() => { stop(); changed(); close(); }, e => K.toast(e.message)), t('La conversation se ferme pour le visiteur aussi.'));
  const friend = h('span', { class: 'hl-friend' }); // 💬 et 📇 dès que le visiteur a gardé le contact
  const head = h('div', { class: 'ch-head' }, h('button', { type: 'button', class: 'ab-back', onclick: close }, '← ' + t('Retour')),
    h('span', { class: 'ab-av' }, '🙋'), h('span', { class: 'ab-name' }, title, sub));
  const tools = h('p', { class: 'ag-row hl-tools' }, guideBtn, h('button', { type: 'button', onclick: () => ask('screen') }, '🖥 ' + t('Demander à voir son écran')),
    h('button', { type: 'button', onclick: () => ask('visio') }, '📹 ' + t('Proposer la visio')), friend, end);
  const where = h('p', { class: 'hl-where', role: 'status' }), media = h('div', { class: 'hl-medias' });
  const log = h('ol', { class: 'hl-log ch-thread', role: 'log', 'aria-live': 'polite' });
  const text = h('textarea', { rows: 1, maxlength: 1000, placeholder: t('Votre réponse'), 'aria-label': t('Votre réponse') });
  const form = h('form', { class: 'ch-form hl-say' }, text, h('button', { type: 'submit', 'aria-label': t('Envoyer la réponse') }, '➤'));
  text.addEventListener('keydown', ev => { if (ev.key === 'Enter' && !ev.shiftKey) { ev.preventDefault(); form.requestSubmit(); } });
  form.onsubmit = async ev => {
    ev.preventDefault();
    const v = text.value.trim(); if (!v) return;
    try { await post('/api/v1/hello/reply', { room, text: v }); text.value = ''; await refresh(); } catch (e) { K.toast(e.message); }
  };
  detail.replaceChildren(head, h('div', { class: 'hl-bar' }, tools, where, media), log, h('div', { class: 'ch-compose' }, form), say);

  // ── Où en est le visiteur, en une ligne ; état du guidage ──
  function paint() {
    const v = c.view;
    where.textContent = c.guide !== 'on' ? (c.guide === 'asked' ? '⏳ ' + t('Le visiteur n’a pas encore accepté d’être guidé.') : '')
      : !v ? '👉 ' + t('Guidage accepté : vous verrez où en est le visiteur.')
      : v.private ? '🔒 ' + t('Moment privé : le visiteur tape un secret. Vous ne voyez rien, c’est normal.')
      : '📍 ' + [v.path, v.step, v.label && '« ' + v.label + ' »', v.filled === true ? (v.valid === false ? t('rempli, mais pas encore valide') : t('rempli')) : v.filled === false ? t('vide') : ''].filter(Boolean).join(' · ');
    guideBtn.textContent = c.guide === 'on' ? '👉 ' + t('Ouvrir sa page pour guider') : c.guide === 'asked' ? '⏳ ' + t('Guidage proposé') : '👉 ' + t('Guider sur la page');
  }
  async function guide() {
    if (c.guide !== 'on') { try { await post('/api/v1/hello/guide', { room, on: true }); say.textContent = t('Proposition envoyée au visiteur.'); } catch (e) { K.toast(e.message); } return; }
    c.win = window.open(c.r.page + '#hello-guide=' + room, 'hello-guide-' + room);
    if (!c.win) K.toast(t('Autorisez les fenêtres pour cette station, puis réessayez.'));
  }

  // ── La salle : messages et état, relus à chaque nouvelle. Un appel pendant une lecture en relance une juste après :
  // aucun message n'attend le prochain événement. ──
  let busy = false, again = false;
  async function refresh() {
    if (busy) { again = true; return; }
    busy = true;
    try {
      do {
        again = false;
        const r = (await K.api('/api/v1/hello')).mine.find(x => x.room === room);
        if (!r) { stop(); changed(); close(); K.toast(t('Conversation terminée'), 1); return; }
        show(r);
      } while (again);
    } catch (e) { K.toast(e.message); } finally { busy = false; }
  }
  function show(r) {
    c.r = r; c.guide = r.guide; paint();
    title.textContent = (r.site ? '🌐 ' : '') + (r.topic || (r.msgs[0]?.text || '').slice(0, 80) || t('Sans sujet'));
    sub.textContent = (r.site ? t('Sur votre site') + ' · ' : r.elsewhere ? t('Visiteur d’une station voisine') + ' · ' : '') + t('Page {0}', r.page) + ' · ' + ago(r.since) + ' · ' + (r.here ? t('le visiteur est là') : t('le visiteur a quitté la page'));
    // Le visiteur a gardé le contact : il a un compte, on lui écrit et on ouvre sa fiche comme pour n'importe quel proche.
    friend.replaceChildren(...(r.friend ? [h('a', { class: 'btn', href: '#/chat?peer=' + r.friend }, '💬 ' + t('Continuer en privé')), ' ', h('a', { class: 'btn ghost', href: '#/people?hex=' + r.friend }, '📇 ' + t('Sa fiche'))] : []));
    if (log.childElementCount !== r.msgs.length) {
      log.replaceChildren(...r.msgs.map(m => h('li', { class: 'ch-msg ' + (m.from === 'helper' ? 'mine me' : m.from === 'bot' ? 'theirs them hl-auto' : 'theirs them') }, h('b', {}, who(m)), h('p', {}, m.text))));
      log.lastChild?.scrollIntoView({ block: 'nearest' });
    }
  }

  // ── Flux en direct de la salle ──
  async function watch() {
    let pause = 1000;
    while (!c.abort.signal.aborted) {
      try {
        const url = new URL('/api/v1/hello/watch?room=' + encodeURIComponent(room), location.origin).href, a = await K.auth('GET', url);
        const r = await fetch(url, { signal: c.abort.signal, headers: a ? { Authorization: a } : {} });
        if (r.status === 404) return refresh();
        if (!r.ok) throw new Error(String(r.status));
        pause = 1000;
        const rd = r.body.pipeThrough(new TextDecoderStream()).getReader();
        let buf = '';
        for (;;) {
          const { value, done } = await rd.read();
          if (done) break;
          buf += value;
          for (let i; (i = buf.indexOf('\n\n')) >= 0;) {
            const block = buf.slice(0, i); buf = buf.slice(i + 2);
            let kind = '', data = '';
            for (const l of block.split('\n')) { if (l.startsWith('event:')) kind = l.slice(6).trim(); else if (l.startsWith('data:')) data += l.slice(5).trim(); }
            if (data && data !== 'ping') { try { live(kind, JSON.parse(data)); } catch { /* ligne incomplète */ } }
          }
        }
      } catch { if (c.abort.signal.aborted) return; }
      await new Promise(ok => setTimeout(ok, pause)); pause = Math.min(pause * 2, 15000);
    }
  }
  function live(kind, d) {
    if (kind === 'state' && d.state === 'ended') { refresh(); return; }
    if (kind === 'state' || kind === 'guide') { c.guide = d.guide; paint(); return; }
    if (kind === 'msg') { refresh(); changed(); return; }
    if (kind === 'view') {
      c.view = d; paint();
      if (c.win && !c.win.closed) c.win.postMessage({ hello: 'view', v: d }, location.origin);
      return;
    }
    if (kind === 'rtc') rtc(d).catch(e => K.toast(e.message));
  }

  // ── Visio et écran partagé : le visiteur offre, on répond ──
  async function rtc(d) {
    const kind = d.media || 'visio';
    if (d.type === 'hangup' || d.type === 'refuse') { if (d.type === 'refuse') say.textContent = t('Le visiteur a dit non merci.'); return stopMedia(kind); }
    if (d.type !== 'offer') return;
    stopMedia(kind);
    let ice = {};
    try { ice = await K.api('/api/v1/call/ice'); } catch { /* adresses directes seulement */ }
    const pc = new RTCPeerConnection({ iceServers: servers(ice, location.hostname) });
    const video = h('video', { class: kind === 'screen' ? 'hl-screen' : 'hl-visio', autoplay: true, playsinline: true });
    const m = { pc, video, stream: null };
    c.pcs[kind] = m;
    pc.ontrack = ev => { video.srcObject = ev.streams[0]; };
    if (kind === 'visio') {
      try { m.stream = await navigator.mediaDevices.getUserMedia({ audio: true, video: true }); } catch { try { m.stream = await navigator.mediaDevices.getUserMedia({ audio: true }); } catch { /* on écoute seulement */ } }
      m.stream?.getTracks().forEach(tr => pc.addTrack(tr, m.stream));
    } else {
      // Montrer sur l'écran partagé : un toucher sur l'image dessine le pointeur chez le visiteur.
      video.addEventListener('click', ev => {
        const b = video.getBoundingClientRect();
        post('/api/v1/hello/point', { room, x: (ev.clientX - b.left) / b.width, y: (ev.clientY - b.top) / b.height }).catch(e => K.toast(e.message));
      });
    }
    const hang = h('button', { type: 'button', onclick: () => { post('/api/v1/hello/helper-signal', { room, type: 'hangup', media: kind }).catch(() => {}); stopMedia(kind); } }, kind === 'screen' ? '⏹ ' + t('Arrêter de regarder') : '⏹ ' + t('Couper la visio'));
    m.box = h('figure', { class: 'hl-media' }, video, h('figcaption', { class: 'muted' }, kind === 'screen' ? t('L’écran du visiteur. Touchez l’image pour lui montrer un endroit.') : t('Visio avec le visiteur')), hang);
    media.append(m.box);
    const sdp = await answer(pc, d.sdp);
    if (c.pcs[kind] === m) await post('/api/v1/hello/helper-signal', { room, type: 'answer', media: kind, sdp });
  }
  function stopMedia(kind) {
    const m = c.pcs[kind]; if (!m) return;
    delete c.pcs[kind]; m.pc.close(); m.stream?.getTracks().forEach(tr => tr.stop()); m.box?.remove();
  }

  // La fenêtre de guide montre un endroit : on le transmet (même origine seulement).
  const onMessage = ev => {
    if (ev.origin !== location.origin || ev.data?.hello !== 'point' || ev.data.room !== room || ev.source !== c.win) return;
    post('/api/v1/hello/point', { room, el: String(ev.data.el || '').slice(0, 300) }).catch(e => K.toast(e.message));
  };
  addEventListener('message', onMessage);
  const onEvent = ev => { if (ev.kind === 'hello') refresh(); };
  K.listen(onEvent);
  const timer = setInterval(refresh, 60000); // « il y a N min », départ du visiteur
  function stop() {
    if (c.abort.signal.aborted) return;
    c.abort.abort(); clearInterval(timer); removeEventListener('message', onMessage); K.listeners?.delete(onEvent);
    Object.keys(c.pcs).forEach(stopMedia); if (c.win && !c.win.closed) c.win.close(); css.remove();
  }
  K.cleanup(stop);
  watch();
  refresh().then(() => { if (matchMedia('(pointer:fine)').matches) text.focus(); });
  return { stop };
}
