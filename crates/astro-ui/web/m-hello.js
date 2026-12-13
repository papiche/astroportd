'use strict';
// Proches › Accueillir (#/accueil) : le membre accueille les visiteurs de la station (« 🙋 Un coup de main ? » des pages
// publiques, /register d'abord) et ceux de **son** site (la bulle qu'il y place), voit qui attend, prend une demande et répond
// en direct (docs/design/ACCUEIL.md). Les demandes arrivent par le flux d'activité (genre « hello ») ; une salle prise a son propre
// flux (`/api/v1/hello/watch`) : messages, où en est le visiteur (avec son accord), poignée de main de la visio.
// Guider : la page du visiteur s'ouvre dans une fenêtre de guide (`#hello-guide=<salle>`, hello-live.js) qui parle à cet écran
// par postMessage (même origine) : la fenêtre de guide n'a besoin d'aucune connexion.
import { servers, answer } from './call-core.js';

export default async function hello(root, K) {
  const { h, t } = K;
  for (const f of ['m-agents.css', 'm-hello.css']) { const css = h('link', { rel: 'stylesheet', href: '/ui/' + f }); document.head.append(css); K.cleanup(() => css.remove()); }
  const post = (url, body) => K.api(url, { method: 'POST', body });
  const say = h('p', { class: 'sr-only', role: 'status', 'aria-live': 'polite' });
  const toggle = h('input', { type: 'checkbox', id: 'hl-on' }), siteToggle = h('input', { type: 'checkbox', id: 'hl-site' }), botToggle = h('input', { type: 'checkbox', id: 'hl-bot' });
  const hint = h('p', { class: 'muted' });
  const waiting = h('ul', { class: 'ag-list' }), waitCard = h('section', { class: 'card' }, h('h2', {}, t('Ils attendent')), waiting);
  const notes = h('ul', { class: 'ag-list' }), notesCard = h('section', { class: 'card' }, h('h2', {}, '✉️ ', t('Mots laissés sur votre site')), notes);
  const rooms = h('div');
  const cards = new Map(); // salle → { card, log, text, where, … , abort, pcs }
  let busy = false, me = K.me();

  const ago = s => { const m = Math.max(0, Math.round((Date.now() / 1000 - s) / 60)); return m < 1 ? t('à l’instant') : t('il y a {0} min', m); };
  // Qui a écrit : le visiteur, ce membre (ou son agent), ou BRO pendant l'attente ; une réponse automatique est toujours dite.
  const who = m => m.from === 'visitor' ? t('Visiteur') : m.from === 'bot' ? t('BRO (réponse automatique)') : m.auto ? t('Votre agent (réponse automatique)') : t('Vous');
  const what = r => r.topic || (r.msgs[0]?.text || '').slice(0, 80) || t('Sans sujet');
  const snippet = () => `<script src="${location.origin}/ui/hello.js" defer data-for="${me?.hex || ''}"></script>`;

  // ── Flux en direct d'une salle prise ──
  async function watch(room, c) {
    let pause = 1000;
    while (!c.abort.signal.aborted) {
      try {
        const url = new URL('/api/v1/hello/watch?room=' + encodeURIComponent(room), location.origin).href, a = await K.auth('GET', url);
        const r = await fetch(url, { signal: c.abort.signal, headers: a ? { Authorization: a } : {} });
        if (r.status === 404) return;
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
            if (data && data !== 'ping') { try { live(c, kind, JSON.parse(data)); } catch { /* ligne incomplète */ } }
          }
        }
      } catch { if (c.abort.signal.aborted) return; }
      await new Promise(ok => setTimeout(ok, pause)); pause = Math.min(pause * 2, 15000);
    }
  }

  function live(c, kind, d) {
    if (kind === 'state' && d.state === 'ended') { stopAll(c); refresh(); return; }
    if (kind === 'state' || kind === 'guide') { c.guide = d.guide; paint(c); return; }
    if (kind === 'msg') { refresh(); return; }
    if (kind === 'view') {
      c.view = d; paint(c);
      if (c.win && !c.win.closed) c.win.postMessage({ hello: 'view', v: d }, location.origin);
      return;
    }
    if (kind === 'rtc') rtc(c, d).catch(e => K.toast(e.message));
  }

  // Où en est le visiteur, en une ligne ; et l'état du guidage.
  function paint(c) {
    const v = c.view;
    c.where.textContent = c.guide !== 'on' ? (c.guide === 'asked' ? '⏳ ' + t('Le visiteur n’a pas encore accepté d’être guidé.') : '')
      : !v ? '👉 ' + t('Guidage accepté : vous verrez où en est le visiteur.')
      : v.private ? '🔒 ' + t('Moment privé : le visiteur tape un secret. Vous ne voyez rien, c’est normal.')
      : '📍 ' + [v.path, v.step, v.label && '« ' + v.label + ' »', v.filled === true ? (v.valid === false ? t('rempli, mais pas encore valide') : t('rempli')) : v.filled === false ? t('vide') : ''].filter(Boolean).join(' · ');
    c.guideBtn.textContent = c.guide === 'on' ? '👉 ' + t('Ouvrir sa page pour guider') : c.guide === 'asked' ? '⏳ ' + t('Guidage proposé') : '👉 ' + t('Guider sur la page');
  }

  async function guide(c, r) {
    if (c.guide !== 'on') { try { await post('/api/v1/hello/guide', { room: r.room, on: true }); say.textContent = t('Proposition envoyée au visiteur.'); } catch (e) { K.toast(e.message); } return; }
    c.win = window.open(r.page + '#hello-guide=' + r.room, 'hello-guide-' + r.room);
    if (!c.win) K.toast(t('Autorisez les fenêtres pour cette station, puis réessayez.'));
  }

  // ── ③ Visio et écran partagé : le visiteur offre, on répond ──
  async function rtc(c, d) {
    const kind = d.media || 'visio';
    if (d.type === 'hangup' || d.type === 'refuse') { if (d.type === 'refuse') say.textContent = t('Le visiteur a dit non merci.'); return stopMedia(c, kind); }
    if (d.type !== 'offer') return;
    stopMedia(c, kind);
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
        post('/api/v1/hello/point', { room: c.room, x: (ev.clientX - b.left) / b.width, y: (ev.clientY - b.top) / b.height }).catch(e => K.toast(e.message));
      });
    }
    const hang = h('button', { type: 'button', onclick: () => { post('/api/v1/hello/helper-signal', { room: c.room, type: 'hangup', media: kind }).catch(() => {}); stopMedia(c, kind); } }, kind === 'screen' ? '⏹ ' + t('Arrêter de regarder') : '⏹ ' + t('Couper la visio'));
    m.box = h('figure', { class: 'hl-media' }, video, h('figcaption', { class: 'muted' }, kind === 'screen' ? t('L’écran du visiteur. Touchez l’image pour lui montrer un endroit.') : t('Visio avec le visiteur')), hang);
    c.media.append(m.box);
    const sdp = await answer(pc, d.sdp);
    if (c.pcs[kind] === m) await post('/api/v1/hello/helper-signal', { room: c.room, type: 'answer', media: kind, sdp });
  }
  function stopMedia(c, kind) {
    const m = c.pcs[kind]; if (!m) return;
    delete c.pcs[kind]; m.pc.close(); m.stream?.getTracks().forEach(tr => tr.stop()); m.box?.remove();
  }
  function stopAll(c) { c.abort.abort(); Object.keys(c.pcs).forEach(k => stopMedia(c, k)); if (c.win && !c.win.closed) c.win.close(); }

  // La fenêtre de guide montre un endroit : on le transmet (même origine seulement).
  const onMessage = ev => {
    if (ev.origin !== location.origin || ev.data?.hello !== 'point') return;
    const c = cards.get(ev.data.room);
    if (c && ev.source === c.win) post('/api/v1/hello/point', { room: c.room, el: String(ev.data.el || '').slice(0, 300) }).catch(e => K.toast(e.message));
  };
  addEventListener('message', onMessage); K.cleanup(() => removeEventListener('message', onMessage));

  function roomCard(r) {
    let c = cards.get(r.room);
    if (!c) {
      const log = h('ol', { class: 'hl-log', role: 'log', 'aria-live': 'polite' });
      const text = h('textarea', { rows: 2, maxlength: 1000, 'aria-label': t('Votre réponse') });
      const form = h('form', { class: 'hl-say' }, text, h('button', { type: 'submit' }, t('Envoyer la réponse')));
      text.addEventListener('keydown', ev => { if (ev.key === 'Enter' && !ev.shiftKey) { ev.preventDefault(); form.requestSubmit(); } });
      form.onsubmit = async ev => {
        ev.preventDefault();
        const v = text.value.trim(); if (!v) return;
        try { await post('/api/v1/hello/reply', { room: r.room, text: v }); text.value = ''; await refresh(); } catch (e) { K.toast(e.message); }
      };
      const end = K.sure('⏹ ' + t('Terminer'), () => post('/api/v1/hello/end', { room: r.room }).then(refresh, e => K.toast(e.message)), t('La conversation se ferme pour le visiteur aussi.'));
      const ask = kind => post('/api/v1/hello/helper-signal', { room: r.room, type: 'ask', media: kind }).then(() => { say.textContent = t('Proposition envoyée au visiteur.'); }, e => K.toast(e.message));
      c = { room: r.room, log, text, head: h('h2', {}), meta: h('p', { class: 'muted' }), where: h('p', { class: 'hl-where', role: 'status' }), media: h('div', { class: 'hl-medias' }), pcs: {}, abort: new AbortController(), guide: r.guide };
      c.guideBtn = h('button', { type: 'button', onclick: () => guide(c, cur.get(r.room) || r) });
      c.card = h('section', { class: 'card wide' }, c.head, c.meta, c.where,
        h('p', { class: 'ag-row hl-tools' }, c.guideBtn, h('button', { type: 'button', onclick: () => ask('screen') }, '🖥 ' + t('Demander à voir son écran')), h('button', { type: 'button', onclick: () => ask('visio') }, '📹 ' + t('Proposer la visio'))),
        c.media, log, form, h('p', {}, end));
      cards.set(r.room, c);
      watch(r.room, c);
    }
    c.guide = r.guide; paint(c);
    c.head.textContent = (r.site ? '🌐 ' : '🙋 ') + what(r);
    c.meta.textContent = (r.site ? t('Sur votre site') + ' · ' : r.elsewhere ? t('Visiteur d’une station voisine') + ' · ' : '') + t('Page {0}', r.page) + ' · ' + ago(r.since) + ' · ' + (r.here ? t('le visiteur est là') : t('le visiteur a quitté la page'));
    if (c.log.childElementCount !== r.msgs.length) {
      c.log.replaceChildren(...r.msgs.map(m => h('li', { class: m.from === 'helper' ? 'me' : m.from === 'bot' ? 'them hl-auto' : 'them' }, h('b', {}, who(m)), h('span', {}, m.text))));
      c.log.lastChild?.scrollIntoView({ block: 'nearest' });
    }
    return c.card;
  }
  const cur = new Map();

  function noteItem(n) {
    const del = h('button', { type: 'button', 'aria-label': t('Effacer ce mot'), onclick: async () => { try { await post('/api/v1/hello/notes/delete', { id: n.id }); refresh(); } catch (e) { K.toast(e.message); } } }, '🗑');
    return h('li', {}, h('span', { class: 'hl-note' }, n.text), h('span', { class: 'muted' }, ' · ', n.page, ' · ', K.when(n.at)),
      n.contact ? h('span', { class: 'muted' }, ' · ', t('Répondre à : {0}', n.contact)) : null, h('span', { class: 'ag-row' }, del));
  }

  async function refresh() {
    if (busy) return; busy = true;
    try {
      const o = await K.api('/api/v1/hello');
      toggle.checked = o.available; siteToggle.checked = o.site; botToggle.checked = o.bot; botCard.hidden = !(o.captain && o.bot_ready);
      hint.textContent = !o.available && !o.site ? t('Vous n’accueillez personne pour l’instant.')
        : !o.named ? t('Les visiteurs vous voient comme « un membre de la station » : ajoutez un nom à votre profil pour qu’ils sachent à qui ils parlent.')
        : t('Les visiteurs vous voient comme « {0} ». Gardez l’application ouverte : vous êtes disponible tant qu’elle l’est.', o.name);
      siteBox.hidden = !o.site;
      waitCard.hidden = !o.available && !o.site;
      waiting.replaceChildren(...(o.waiting.length ? o.waiting.map(r => h('li', {}, h('strong', {}, (r.site ? '🌐 ' : '') + what(r)), h('span', { class: 'muted' }, r.elsewhere ? ' · ' + t('station voisine') : '', ' · ', r.page, ' · ', ago(r.since)),
        h('span', { class: 'ag-row' }, h('button', { type: 'button', onclick: ev => take(r.room, ev.currentTarget) }, '💬 ' + t('Répondre')))))
        : [h('li', { class: 'muted' }, t('Personne n’attend. Vous serez prévenu dès qu’un visiteur demande un coup de main.'))]));
      notesCard.hidden = !o.notes.length;
      notes.replaceChildren(...o.notes.map(noteItem));
      cur.clear(); o.mine.forEach(r => cur.set(r.room, r));
      for (const [id, c] of cards) if (!cur.has(id)) { stopAll(c); cards.delete(id); }
      rooms.replaceChildren(...o.mine.map(roomCard));
    } catch (e) { K.toast(e.message); } finally { busy = false; }
  }

  async function take(room, btn) {
    btn.disabled = true;
    try { await post('/api/v1/hello/take', { room }); say.textContent = t('Vous accueillez ce visiteur.'); await refresh(); cards.get(room)?.text.focus(); }
    catch (e) { K.toast(e.message); btn.disabled = false; refresh(); }
  }

  toggle.onchange = async () => {
    try { await post('/api/v1/hello/available', { on: toggle.checked }); say.textContent = toggle.checked ? t('Vous êtes disponible pour accueillir.') : t('Vous n’accueillez plus de nouveaux visiteurs.'); refresh(); }
    catch (e) { K.toast(e.message); toggle.checked = !toggle.checked; }
  };
  siteToggle.onchange = async () => {
    try { await post('/api/v1/hello/site', { on: siteToggle.checked }); say.textContent = siteToggle.checked ? t('La bulle est ouverte sur votre site.') : t('La bulle est fermée sur votre site.'); refresh(); }
    catch (e) { K.toast(e.message); siteToggle.checked = !siteToggle.checked; }
  };

  botToggle.onchange = async () => {
    try { await post('/api/v1/hello/bot', { on: botToggle.checked }); say.textContent = botToggle.checked ? t('BRO répond aux visiteurs qui attendent.') : t('BRO ne répond plus aux visiteurs.'); refresh(); }
    catch (e) { K.toast(e.message); botToggle.checked = !botToggle.checked; }
  };
  // Capitaine : BRO fait patienter les visiteurs quand personne ne répond (IA de la station, messages dits « réponse automatique »).
  const botCard = h('section', { class: 'card', hidden: true }, h('h2', {}, '🤖 ', t('BRO pendant l’attente')),
    h('p', {}, t('Quand un visiteur attend depuis un moment sans réponse, BRO lui répond quelques mots, jusqu’à ce qu’un membre arrive. Le visiteur voit « réponse automatique ».')),
    h('label', { class: 'hl-check', for: 'hl-bot' }, botToggle, ' ', t('Réponse automatique de BRO pendant l’attente')),
    h('p', { class: 'muted' }, t('Les messages du visiteur sont alors envoyés à l’IA de la station, celle que vous avez réglée pour BRO.')));

  // « Sur mon site » : la ligne à coller dans n'importe quelle page ; le blog /Public la porte déjà.
  const code = h('code', { class: 'hl-snippet' });
  const copy = h('button', { type: 'button', onclick: async () => { try { await navigator.clipboard.writeText(snippet()); say.textContent = t('Copié'); K.toast(t('Copié')); } catch { K.toast(t('Sélectionnez le texte puis copiez-le.')); } } }, '📋 ' + t('Copier'));
  const siteBox = h('div', { hidden: true },
    h('p', {}, t('Votre blog /Public porte déjà la bulle. Pour la mettre sur un autre site, collez cette ligne dans ses pages, avant </body> :')),
    code, h('p', {}, copy),
    h('p', { class: 'muted' }, t('Quand vous êtes là, les visiteurs vous écrivent en direct ; sinon, ils vous laissent un mot ici. Vous pouvez fermer la bulle à tout moment : la ligne ne fait alors plus rien.')));

  K.listen(ev => { if (ev.kind === 'hello') refresh(); });
  const timer = setInterval(refresh, 60000); K.cleanup(() => { clearInterval(timer); cards.forEach(stopAll); }); // « il y a N min », départ du visiteur

  me ??= await K.api('/api/v1/me').catch(() => null);
  code.textContent = snippet();
  root.replaceChildren(
    h('section', { class: 'card' }, h('h2', {}, '🙋 ', t('Accueillir les visiteurs')),
      h('p', {}, t('Quelqu’un découvre la station et bloque, par exemple en créant son MULTIPASS ? Il peut demander un coup de main, et vous lui répondez en direct.')),
      h('label', { class: 'hl-check', for: 'hl-on' }, toggle, ' ', t('Je suis disponible pour accueillir')),
      hint,
      h('p', { class: 'muted' }, t('Le visiteur voit le nom de votre profil, jamais votre e-mail. Il n’a pas de compte : ne lui demandez jamais de mot de passe ni de code PASS.'))),
    h('section', { class: 'card' }, h('h2', {}, '🌐 ', t('Sur mon site')),
      h('p', {}, t('Une bulle « Un coup de main ? » sur votre site : les visiteurs écrivent à vous seul.')),
      h('label', { class: 'hl-check', for: 'hl-site' }, siteToggle, ' ', t('Ouvrir la bulle sur mon site')),
      siteBox),
    botCard, waitCard, rooms, notesCard, say);
  await refresh();
}
