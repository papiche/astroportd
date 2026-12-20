'use strict';
// Proches › Accueillir (#/accueil) : le membre accueille les visiteurs de la station (« 🙋 Un coup de main ? » des pages
// publiques, /register d'abord) et ceux de **son** site (la bulle qu'il y place) : il se dit disponible, voit qui attend et prend
// une demande (docs/design/ACCUEIL.md). La conversation elle-même se tient dans le chat (c-visit.js), comme avec un proche :
// « Répondre » y mène, et les conversations en cours y sont épinglées en tête.

export default async function hello(root, K) {
  const { h, t } = K;
  for (const f of ['m-agents.css', 'm-hello.css']) { const css = h('link', { rel: 'stylesheet', href: '/ui/' + f }); document.head.append(css); K.cleanup(() => css.remove()); }
  const post = (url, body) => K.api(url, { method: 'POST', body });
  const say = h('p', { class: 'sr-only', role: 'status', 'aria-live': 'polite' });
  const toggle = h('input', { type: 'checkbox', id: 'hl-on' }), siteToggle = h('input', { type: 'checkbox', id: 'hl-site' }), botToggle = h('input', { type: 'checkbox', id: 'hl-bot' });
  const hint = h('p', { class: 'muted' });
  const waiting = h('ul', { class: 'ag-list' }), waitCard = h('section', { class: 'card' }, h('h2', {}, t('Ils attendent')), waiting);
  const notes = h('ul', { class: 'ag-list' }), notesCard = h('section', { class: 'card' }, h('h2', {}, '✉️ ', t('Mots laissés sur votre site')), notes);
  // Conversations en cours : elles se tiennent dans le chat ; ici, un rappel qui y mène.
  const mineList = h('ul', { class: 'ag-list' }), mineCard = h('section', { class: 'card', hidden: true }, h('h2', {}, '💬 ', t('Vos conversations en cours')), mineList);
  let busy = false, again = false, me = K.me();

  const ago = s => { const m = Math.max(0, Math.round((Date.now() / 1000 - s) / 60)); return m < 1 ? t('à l’instant') : t('il y a {0} min', m); };
  const what = r => r.topic || (r.msgs[0]?.text || '').slice(0, 80) || t('Sans sujet');
  const snippet = () => `<script src="${location.origin}/ui/hello.js" defer data-for="${me?.hex || ''}"></script>`;
  const go = room => { location.hash = '#/chat?hello=' + encodeURIComponent(room); };

  // Un mot laissé avec une adresse ou un numéro : la personne entre dans le carnet d'un geste (nom demandé, mot gardé en note).
  function keep(n) {
    return h('button', { type: 'button', class: 'ghost', onclick: async () => {
      const mail = /@/.test(n.contact), name = prompt(t('Nom de cette personne dans votre carnet ?'), mail ? n.contact.split('@')[0] : '');
      if (!name?.trim()) return;
      const fields = { name: name.trim(), emails: mail ? [{ kind: 'home', value: n.contact }] : [], phones: mail ? [] : [{ kind: 'mobile', value: n.contact }], addresses: [], urls: [], groups: [t('Visiteurs')], note: n.text };
      try { const r = await post('/api/v1/book/card', { path: null, fields }); K.toast(t('Fiche créée dans votre carnet'), 1, [t('Ouvrir la fiche'), () => { location.hash = '#/people?c=' + encodeURIComponent(r.path); }]); } catch (e) { K.toast(e.message); }
    } }, '📇 ' + t('Ajouter au carnet'));
  }

  function noteItem(n) {
    const del = h('button', { type: 'button', 'aria-label': t('Effacer ce mot'), onclick: async () => { try { await post('/api/v1/hello/notes/delete', { id: n.id }); refresh(); } catch (e) { K.toast(e.message); } } }, '🗑');
    return h('li', {}, h('span', { class: 'hl-note' }, n.text), h('span', { class: 'muted' }, ' · ', n.page, ' · ', K.when(n.at)),
      n.contact ? h('span', { class: 'muted' }, ' · ', t('Répondre à : {0}', n.contact)) : null, h('span', { class: 'ag-row' }, n.contact ? keep(n) : null, del));
  }

  // Un appel pendant une lecture en relance une juste après (sinon une nouvelle arrivée pendant la lecture attendait la suivante).
  async function refresh() {
    if (busy) { again = true; return; }
    busy = true;
    try { do { again = false; await load(); } while (again); } catch (e) { K.toast(e.message); } finally { busy = false; }
  }
  async function load() {
    {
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
      mineCard.hidden = !o.mine.length;
      mineList.replaceChildren(...o.mine.map(r => h('li', {}, h('strong', {}, (r.site ? '🌐 ' : '') + what(r)), h('span', { class: 'muted' }, ' · ', r.page, ' · ', ago(r.since)),
        h('span', { class: 'ag-row' }, h('button', { type: 'button', onclick: () => go(r.room) }, '💬 ' + t('Ouvrir la conversation'))))));
    }
  }

  async function take(room, btn) {
    btn.disabled = true;
    try { await post('/api/v1/hello/take', { room }); go(room); }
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
  const timer = setInterval(refresh, 60000); K.cleanup(() => clearInterval(timer)); // « il y a N min », départ du visiteur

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
    botCard, waitCard, mineCard, notesCard, say);
  await refresh();
}
