'use strict';
// « 🙋 Un coup de main ? » — accueil en direct d'un visiteur sans compte par un membre volontaire (docs/design/ACCUEIL.md).
// À inclure sur une page de la station : <script src="/ui/hello.js" defer data-topics="Sujet 1|Sujet 2"></script>
// Sur le site d'un membre (n'importe quel site) : data-for="<sa clé>" — lui seul répond ; absent, on lui laisse un mot.
// Guidage, écran partagé et visio : hello-live.js, chargé seulement quand le visiteur les accepte.
// - La bulle n'apparaît que si un membre est disponible (GET /api/v1/hello/status) : jamais de bouton qui ne mène nulle part.
// - Le jeton de la conversation reste dans sessionStorage (la conversation suit le visiteur de page en page) et passe en en-tête,
//   jamais dans une adresse : le flux est lu par fetch, pas par EventSource.
// - Le visiteur la lit dans la langue de son navigateur : le français du code sert de clé, hello-lang.js traduit hors du français.
// - Shadow DOM (styles isolés, /ui/hello.css), aucun innerHTML, aucun style en ligne : compatible avec la CSP de la station.
(() => {
  const me = document.currentScript;
  if (!me || customElements.get('astro-hello')) return;
  const base = new URL(me.src).origin, KEY = 'astro-hello', POLL = 45000, SLOW = 90;
  const topics = (me.dataset.topics || '').split('|').map(s => s.trim()).filter(Boolean).slice(0, 6);
  const owner = /^[0-9a-f]{64}$/.test(me.dataset.for || '') ? me.dataset.for : null, LAST = KEY + '-last';
  const api = (path, opts = {}) => fetch(base + '/api/v1/hello/' + path, { cache: 'no-store', ...opts, headers: { 'Content-Type': 'application/json', ...(sess && { Authorization: 'Bearer ' + sess.room + '.' + sess.token }), ...opts.headers } });
  const lang = (() => { const l = (navigator.language || 'fr').slice(0, 2); return ['fr', 'en', 'es'].includes(l) ? l : 'en'; })();
  let dict = {};
  const t = (s, ...a) => (dict[s] || s).replace(/\{(\d)\}/g, (_, i) => a[i]);
  let sess = null;
  try { sess = JSON.parse(sessionStorage.getItem(KEY) || 'null'); } catch { /* stockage refusé : pas de reprise */ }

  function h(tag, attrs, ...kids) {
    const e = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs || {})) {
      if (v == null || v === false) continue;
      if (k.startsWith('on')) e.addEventListener(k.slice(2), v); else e.setAttribute(k, v === true ? '' : v);
    }
    e.append(...kids.flat().filter(k => k != null && k !== false));
    return e;
  }

  const DOWN = 'La station ne répond pas. Réessayez dans un instant.';
  // Refus de la station (en français) : traduit s'il est connu, sinon dit tel quel aux francophones et en général aux autres.
  const fail = j => { const e = j.error && j.error.charAt(0).toUpperCase() + j.error.slice(1) + '.'; return !e || (lang !== 'fr' && !dict[e]) ? t(DOWN) : t(e); };
  const store = (k, v) => { try { if (v) sessionStorage.setItem(k, JSON.stringify(v)); else sessionStorage.removeItem(k); } catch { /* stockage refusé */ } };

  // « Marie peut vous aider », « Marie et Paul peuvent… », « Marie, Paul et d’autres peuvent… », « Un membre peut… ».
  const helpers = s => {
    const n = (s.names || []).slice(0, 2), more = s.helpers > n.length;
    if (!n.length) return s.helpers > 1 ? t('Des membres peuvent vous aider') : t('Un membre peut vous aider');
    if (!more) return n.length === 1 ? t('{0} peut vous aider', n[0]) : t('{0} et {1} peuvent vous aider', ...n);
    return t('{0} et d’autres peuvent vous aider', n.join(', '));
  };

  class AstroHello extends HTMLElement {
    connectedCallback() {
      const root = this.attachShadow({ mode: 'open' });
      root.append(h('link', { rel: 'stylesheet', href: base + '/ui/hello.css' }));
      this.bubble = h('button', { type: 'button', class: 'bubble', hidden: true, 'aria-expanded': 'false', onclick: () => this.open() }, h('span', { 'aria-hidden': 'true' }, '🙋'), ' ', h('span', { class: 'bt' }, t('Un coup de main ?')), h('span', { class: 'dot', hidden: true }));
      this.who = h('small', { class: 'who' });
      this.bubble.append(this.who);
      this.body = h('div', { class: 'body' });
      this.say = h('p', { class: 'sr', role: 'status', 'aria-live': 'polite' });
      this.heading = h('h2', { id: 'hello-t' }, t('Un coup de main'));
      this.panel = h('section', { class: 'panel', hidden: true, role: 'dialog', 'aria-labelledby': 'hello-t' },
        h('header', {}, this.heading, h('button', { type: 'button', class: 'x', 'aria-label': t('Réduire'), onclick: () => this.close() }, '–')), this.body, this.say);
      root.append(this.bubble, this.panel);
      this.addEventListener('keydown', ev => { if (ev.key === 'Escape') this.close(); });
      // Fenêtre de guide de l'accompagnant (ouverte par son écran Accueillir) : pas de bulle, le mode guide.
      const g = /^#hello-guide=([0-9a-f]{16})$/.exec(location.hash);
      if (g) { import(base + '/ui/hello-live.js').then(m => m.guideMode({ h, t, shadow: root, room: g[1] }), () => {}); return; }
      if (sess) { this.open(); this.listen(); } else { this.poll(); }
      // « Garder le contact » : la page d'inscription annonce le compte créé (register.js).
      document.addEventListener('astro:registered', ev => this.keep(ev.detail));
    }

    // ── Y a-t-il quelqu'un ? ──
    async poll() {
      clearTimeout(this.timer);
      if (sess) return;
      try {
        const s = await (await api('status' + (owner ? '?for=' + owner : ''))).json();
        this.bubble.hidden = !s.open && !s.notes && this.panel.hidden;
        this.bubble.querySelector('.bt').textContent = s.open ? t('Un coup de main ?') : t('Laisser un mot');
        this.who.textContent = s.open ? helpers(s) : '';
        this.status = s;
      } catch { this.bubble.hidden = this.panel.hidden; }
      this.timer = setTimeout(() => this.poll(), document.hidden ? POLL * 4 : POLL);
    }

    open() {
      this.panel.hidden = false; this.bubble.hidden = true; this.bubble.setAttribute('aria-expanded', 'true');
      this.shadowRoot.querySelector('.ring:not(.them)')?.setAttribute('hidden', ''); // le geste montré s'efface quand le panneau revient
      this.bubble.querySelector('.dot').hidden = true;
      if (!sess && !this.body.firstChild) this.ask();
      (this.panel.querySelector('textarea, input, button.go') || this.panel.querySelector('button')).focus();
    }

    close() {
      this.panel.hidden = true; this.bubble.setAttribute('aria-expanded', 'false');
      this.bubble.hidden = !sess && !this.status?.open && !this.status?.notes;
      this.bubble.focus();
    }

    // ── 1. Demander ──
    ask(error) {
      if (!this.status?.open && this.status?.notes) { this.note(); return; }
      this.heading.textContent = t('Un coup de main');
      const text = h('textarea', { rows: 3, maxlength: 1000, 'aria-label': t('Votre question'), placeholder: t('Dites-nous ce qui vous bloque…') });
      const err = h('p', { class: 'err', role: 'alert' }, error || '');
      const send = async topic => {
        if (!topic && !text.value.trim()) { err.textContent = t('Choisissez un sujet ou écrivez quelques mots.'); text.focus(); return; }
        this.body.querySelectorAll('button').forEach(b => { b.disabled = true; });
        try {
          const r = await api('knock', { method: 'POST', body: JSON.stringify({ topic: topic || '', text: text.value, page: location.pathname, lang: (navigator.language || 'fr').slice(0, 2), for: owner || undefined }) });
          const j = await r.json().catch(() => ({}));
          if (!r.ok) { if (r.status === 503) this.status = { ...this.status, open: false }; this.ask(fail(j)); return; }
          sess = { room: j.room, token: j.token, since: Date.now() };
          try { sessionStorage.setItem(KEY, JSON.stringify(sess)); } catch { /* la conversation ne suivra pas d'une page à l'autre */ }
          this.listen();
        } catch { this.ask(t(DOWN)); }
      };
      this.body.replaceChildren(
        h('p', { class: 'lead' }, owner ? t('{0} est là et peut vous répondre en direct.', this.status?.names?.[0] || t('L’auteur du site'))
          : this.status?.names?.length ? t('{0}, membre de cette station, peut vous répondre en direct.', this.status.names[0]) : t('Un membre de cette station peut vous répondre en direct.')),
        ...(topics.length ? [h('div', { class: 'chips', role: 'group', 'aria-label': t('Sujets fréquents') }, topics.map(tp => h('button', { type: 'button', class: 'chip', onclick: () => send(t(tp)) }, t(tp))))] : []),
        text,
        h('button', { type: 'button', class: 'go', onclick: () => send('') }, t('Envoyer')),
        err,
        h('p', { class: 'fine' }, t('Pas besoin de compte. La personne qui vous aide voit seulement ce que vous écrivez ici, jamais ce que vous tapez dans la page.')));
    }

    // ── 1 bis. Laisser un mot (site d'un membre absent) ──
    note(error) {
      this.heading.textContent = t('Laisser un mot');
      const text = h('textarea', { rows: 4, maxlength: 1000, 'aria-label': t('Votre mot'), placeholder: t('Votre message à l’auteur du site…') });
      const contact = h('input', { type: 'text', maxlength: 120, autocomplete: 'email', 'aria-label': t('Comment vous répondre (facultatif)'), placeholder: t('E-mail ou téléphone, si vous voulez une réponse') });
      const err = h('p', { class: 'err', role: 'alert' }, error || '');
      const go = h('button', { type: 'button', class: 'go', onclick: async () => {
        if (!text.value.trim()) { err.textContent = t('Écrivez quelques mots.'); text.focus(); return; }
        go.disabled = true;
        try {
          const r = await api('note', { method: 'POST', body: JSON.stringify({ for: owner, text: text.value, contact: contact.value, page: location.pathname }) });
          if (!r.ok) { this.note(fail(await r.json().catch(() => ({})))); return; }
          this.body.replaceChildren(h('p', { class: 'lead' }, t('Merci ! Votre mot est arrivé.')), h('p', { class: 'fine' }, contact.value.trim() ? t('L’auteur du site vous répondra s’il le souhaite.') : t('Vous n’avez pas laissé de contact : l’auteur ne pourra pas vous répondre.')),
            h('button', { type: 'button', class: 'go', onclick: () => { this.body.replaceChildren(); this.close(); } }, t('Fermer')));
        } catch { this.note(t(DOWN)); }
      } }, t('Envoyer'));
      this.body.replaceChildren(h('p', { class: 'lead' }, t('L’auteur du site n’est pas là en ce moment. Laissez-lui un mot : il le lira dans son application.')), text, contact, go, err,
        h('p', { class: 'fine' }, t('Pas besoin de compte. Votre contact n’est donné qu’à l’auteur du site.')));
    }

    // ── 2. La conversation ──
    room() {
      this.log = h('ol', { class: 'log', role: 'log', 'aria-live': 'polite' });
      this.wait = h('p', { class: 'wait' });
      const text = h('textarea', { rows: 2, maxlength: 1000, 'aria-label': t('Votre message'), placeholder: t('Votre message…') });
      const form = h('form', { class: 'say' }, text, h('button', { type: 'submit', class: 'go' }, t('Envoyer')));
      text.addEventListener('keydown', ev => { if (ev.key === 'Enter' && !ev.shiftKey) { ev.preventDefault(); form.requestSubmit(); } });
      form.addEventListener('submit', async ev => {
        ev.preventDefault();
        const v = text.value.trim(); if (!v) return;
        const r = await api('say', { method: 'POST', body: JSON.stringify({ text: v }) }).catch(() => null);
        if (r?.ok) text.value = ''; else this.say.textContent = t('Message non envoyé : réessayez.');
      });
      this.live = h('span', { class: 'live' }, t('En attente'));
      // Outils, une fois quelqu'un là : montrer son écran, visio ; l'accord pour le guidage s'affiche ici.
      this.screenBtn = h('button', { type: 'button', class: 'ghost', onclick: () => this.media('screen') }, t('🖥 Montrer mon écran'));
      this.visioBtn = h('button', { type: 'button', class: 'ghost', onclick: () => this.media('visio') }, t('📹 Visio'));
      this.tools = h('div', { class: 'tools', hidden: true }, this.screenBtn, this.visioBtn);
      this.ask2 = h('div', { class: 'consent', hidden: true });
      this.media$ = h('div', { class: 'media' });
      this.priv = h('p', { class: 'priv', hidden: true, role: 'status' }, t('🔒 Moment privé : votre accompagnant ne voit pas cet écran.'));
      this.body.replaceChildren(h('p', { class: 'bar' }, this.live, h('button', { type: 'button', class: 'ghost', onclick: () => this.leave() }, t('Terminer'))), this.wait, this.ask2, this.priv, this.media$, this.log, this.tools, form);
      text.focus();
    }

    async listen() {
      if (!this.log) this.room();
      this.abort?.abort(); this.abort = new AbortController();
      const signal = this.abort.signal;
      let pause = 1000;
      clearInterval(this.tick); this.tick = setInterval(() => this.waiting(), 15000);
      while (sess && !signal.aborted) {
        try {
          const r = await api('events', { signal });
          if (r.status === 404 || r.status === 401) { this.ended('gone'); return; }
          if (!r.ok) throw new Error(String(r.status));
          pause = 1000;
          const rd = r.body.pipeThrough(new TextDecoderStream()).getReader();
          let buf = '', first = true;
          for (;;) {
            const { value, done } = await rd.read();
            if (done) break;
            buf += value;
            for (let i; (i = buf.indexOf('\n\n')) >= 0;) {
              const block = buf.slice(0, i); buf = buf.slice(i + 2);
              let kind = 'message', data = '';
              for (const line of block.split('\n')) { if (line.startsWith('event:')) kind = line.slice(6).trim(); else if (line.startsWith('data:')) data += line.slice(5).trim(); }
              if (!data || data === 'ping') continue;
              if (first) { this.log.replaceChildren(); first = false; } // une reconnexion renvoie tout : on repart de zéro
              this.event(kind, JSON.parse(data));
            }
          }
        } catch { if (signal.aborted) return; }
        await new Promise(ok => setTimeout(ok, pause)); pause = Math.min(pause * 2, 15000);
      }
    }

    event(kind, d) {
      if (kind === 'state') {
        this.state = d;
        if (d.state === 'ended') { this.ended(d.reason); return; }
        if (d.state === 'joined') {
          this.heading.textContent = d.helper; this.live.textContent = t('En direct'); this.live.classList.add('on'); this.wait.hidden = true; this.tools.hidden = false; this.say.textContent = t('{0} vous répond.', d.helper);
          store(LAST, { token: sess.token, helper: d.helper });
          this.guide(d.guide);
        } else this.waiting();
        return;
      }
      if (kind === 'guide') { this.guide(d.guide); return; }
      if (kind === 'point') { this.livePart().then(l => l.point(d), () => {}); return; }
      if (kind === 'rtc') { this.livePart().then(l => l.rtc(d), () => {}); if (d.type === 'ask') this.offerMedia(d.media); return; }
      if (kind !== 'msg') return;
      const mine = d.from === 'visitor';
      // Réponse automatique (BRO pendant l'attente, ou l'agent d'un membre) : toujours dite comme telle au visiteur.
      this.log.append(h('li', { class: mine ? 'me' : d.auto ? 'them auto' : 'them' }, mine ? null : h('b', {}, (d.name || t('Accompagnant')) + (d.auto ? ' · ' + t('réponse automatique') : '')), h('span', {}, d.text)));
      this.log.lastChild.scrollIntoView({ block: 'nearest' });
      if (!mine && this.panel.hidden) this.bubble.querySelector('.dot').hidden = false;
    }

    helper() { return this.state?.helper || t('Votre accompagnant'); }

    // ── ② ③ : le module en direct, chargé à la demande ──
    livePart() {
      this.lp ??= import(base + '/ui/hello-live.js').then(m => m.start({
        api, h, t, base, shadow: this.shadowRoot, name: () => this.helper(),
        free: () => (this.panel.hidden ? innerHeight : this.panel.getBoundingClientRect().top),
        shrink: () => { if (!this.panel.hidden) { this.panel.hidden = true; this.bubble.hidden = false; this.bubble.setAttribute('aria-expanded', 'false'); } },
        onPrivate: p => { this.priv.hidden = !p; },
        onMedia: (kind, on, video, why) => {
          (kind === 'screen' ? this.screenBtn : this.visioBtn).textContent = kind === 'screen' ? (on ? t('⏹ Arrêter le partage') : t('🖥 Montrer mon écran')) : (on ? t('⏹ Couper la visio') : t('📹 Visio'));
          if (video) this.media$.replaceChildren(video); else if (kind === 'visio' && !on) this.media$.replaceChildren();
          if (on && kind === 'screen') this.say.textContent = t('Vous montrez votre écran. Il passe au noir pendant les moments privés.');
          if (why) this.say.textContent = why;
        },
      }));
      return this.lp;
    }

    async media(kind) {
      try { const l = await this.livePart(); await l.media(kind); } catch (e) { this.say.textContent = e?.name === 'NotAllowedError' ? t('Partage annulé.') : (e?.message || t('Impossible pour l’instant.')); }
    }

    // L'accompagnant propose : visio ou écran (rien ne démarre sans un geste du visiteur).
    offerMedia(kind) {
      this.ask2.replaceChildren(h('p', {}, kind === 'screen' ? t('{0} vous propose de voir votre écran.', this.helper()) : t('{0} vous propose une visio.', this.helper())),
        h('button', { type: 'button', class: 'go', onclick: () => { this.ask2.hidden = true; this.media(kind); } }, kind === 'screen' ? t('🖥 Montrer mon écran') : t('📹 Ouvrir la visio')),
        h('button', { type: 'button', class: 'ghost', onclick: () => { this.ask2.hidden = true; api('signal', { method: 'POST', body: JSON.stringify({ type: 'refuse', media: kind }) }).catch(() => {}); } }, t('Non merci')));
      this.ask2.hidden = false; if (this.panel.hidden) this.bubble.querySelector('.dot').hidden = false;
    }

    // Guidage : proposé → le visiteur accepte ou non ; accordé → le module en direct dit où il en est ; retiré → plus rien.
    guide(g) {
      if (g === 'asked') {
        const yes = ok => api('consent', { method: 'POST', body: JSON.stringify({ on: ok }) }).catch(() => {});
        this.ask2.replaceChildren(h('p', {}, t('{0} propose de vous guider sur cette page : votre accompagnant verra où vous en êtes et pourra vous montrer où cliquer, jamais ce que vous tapez.', this.helper())),
          h('button', { type: 'button', class: 'go', onclick: () => yes(true) }, t('👉 D’accord')), h('button', { type: 'button', class: 'ghost', onclick: () => yes(false) }, t('Non merci')));
        this.ask2.hidden = false; if (this.panel.hidden) this.bubble.querySelector('.dot').hidden = false;
        return;
      }
      if (g === 'on') {
        this.ask2.replaceChildren(h('p', {}, t('👉 {0} vous guide sur cette page.', this.helper())), h('button', { type: 'button', class: 'ghost', onclick: () => api('consent', { method: 'POST', body: JSON.stringify({ on: false }) }).catch(() => {}) }, t('Arrêter le guidage')));
        this.ask2.hidden = false;
        this.livePart().then(l => l.guide(true), () => { this.say.textContent = t('Le guidage n’a pas pu démarrer.'); });
        return;
      }
      this.ask2.hidden = true;
      this.lp?.then(l => l.guide(false), () => {});
    }

    // ── La boucle : « Garder le contact » ──
    keep(acc) {
      let last = null;
      try { last = JSON.parse(sessionStorage.getItem(LAST) || 'null'); } catch { /* rien */ }
      if (!last || !acc?.email || !acc?.token) return;
      const card = h('div', { class: 'keep' });
      const go = h('button', { type: 'button', class: 'go', onclick: async () => {
        go.disabled = true;
        try {
          const r = await fetch(base + '/api/v1/hello/befriend', { method: 'POST', cache: 'no-store', headers: { 'Content-Type': 'application/json', Authorization: 'Basic ' + btoa(acc.email + ':' + acc.token) }, body: JSON.stringify({ token: last.token }) });
          const j = await r.json().catch(() => ({}));
          if (!r.ok) { card.replaceChildren(h('p', { class: 'err' }, fail(j))); return; }
          store(LAST, null);
          card.replaceChildren(h('p', { class: 'lead' }, t('🤝 Vous êtes maintenant amis avec {0}.', j.name)),
            h('p', { class: 'fine' }, t('Cette personne est dans votre application, rubrique Proches : vous pourrez lui écrire, l’appeler, ou naviguer ensemble.')),
            h('a', { class: 'go link', href: base + '/#/people' }, t('Ouvrir mon application')));
        } catch { card.replaceChildren(h('p', { class: 'err' }, t(DOWN))); }
      } }, t('🤝 Garder le contact'));
      card.append(h('p', { class: 'lead' }, t('{0} vous a aidé. Garder le contact ?', last.helper)), h('p', { class: 'fine' }, t('Vous deviendrez amis : votre premier contact dans le réseau.')), go,
        h('button', { type: 'button', class: 'ghost', onclick: () => { store(LAST, null); card.remove(); } }, t('Non merci')));
      this.heading.textContent = t('Bienvenue !');
      if (this.log) this.body.prepend(card); else this.body.replaceChildren(card);
      this.panel.hidden = false; this.bubble.hidden = true;
    }

    waiting() {
      if (!this.wait || this.state?.state === 'joined') return;
      const s = Math.round((Date.now() - (sess?.since || Date.now())) / 1000);
      this.wait.hidden = false;
      this.wait.textContent = s < SLOW ? t('Quelqu’un arrive : en général, en moins de deux minutes. Vous pouvez continuer sur la page en attendant.')
        : t('Personne n’a encore répondu. Vous pouvez attendre encore, ou revenir plus tard : votre question reste là tant que la page est ouverte.');
    }

    async leave() {
      await api('leave', { method: 'POST' }).catch(() => null);
      this.ended('left');
    }

    ended(reason) {
      this.abort?.abort(); clearInterval(this.tick);
      this.lp?.then(l => l.stop(), () => {}); this.lp = null;
      sess = null; this.log = null; this.state = null;
      try { sessionStorage.removeItem(KEY); } catch { /* rien à effacer */ }
      this.heading.textContent = t('Conversation terminée');
      this.body.replaceChildren(
        h('p', { class: 'lead' }, reason === 'gone' || reason === 'idle' || reason === 'expired' ? t('Cette conversation n’est plus ouverte.') : t('Merci, et bonne continuation !')),
        h('button', { type: 'button', class: 'go', onclick: () => { this.body.replaceChildren(); this.close(); this.poll(); } }, t('Fermer')));
      this.say.textContent = t('Conversation terminée') + '.';
    }
  }

  customElements.define('astro-hello', AstroHello);
  const mount = () => { const e = document.createElement('astro-hello'); e.lang = Object.keys(dict).length ? lang : 'fr'; document.body.append(e); };
  const start = () => { if (document.body) mount(); else document.addEventListener('DOMContentLoaded', mount); };
  if (lang === 'fr') start();
  else import(base + '/ui/hello-lang.js').then(m => { dict = m.default[lang]; }, () => { /* la bulle reste en français */ }).then(start);
})();
