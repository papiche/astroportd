'use strict';
// « Mes Ğ1Billets » : créer une planche de billets papier, les financer un par un, suivre leur état. Réservé aux émetteurs que le
// Capitaine a choisis (l'écran n'apparaît que pour eux). Les parts P1 et P2 ne sont rendues qu'une fois, à la création : on imprime tout de suite.
const DAYS = [[0, 'Sans limite'], [7, '7 jours'], [30, '30 jours'], [90, '3 mois'], [365, '1 an']];
const STATUS = { ready: 'en circulation', redeemed: 'encaissé', expired: 'expiré', returned: 'valeur rendue à l’émetteur', pending: 'encaissement en cours', empty: 'à financer', foreign: 'étranger' };
// Pastille de couleur de chaque état (mêmes couleurs que la vue d'ensemble) et groupe de filtre.
const DOT = { ready: 'bs-s-live', redeemed: 'bs-s-done', pending: 'bs-s-wait', returned: 'bs-s-back', expired: 'bs-s-lost', empty: 'bs-s-todo', foreign: 'bs-s-lost' };
const GROUPS = [['all', 'Tous', () => true], ['todo', 'À financer', b => b.status === 'empty'], ['live', 'En circulation', b => b.status === 'ready' || b.status === 'pending'], ['done', 'Encaissés', b => b.status === 'redeemed'], ['other', 'Expirés et rendus', b => ['expired', 'returned', 'foreign'].includes(b.status)]];
const short = a => a && a.length > 16 ? `${a.slice(0, 6)}…${a.slice(-6)}` : (a || '');
import { zen as fmtZen } from './m-fmt.js';
const fmt = c => fmtZen(c, true);

// Un SVG de QR rendu par la station, inséré sans `innerHTML` (CSP) : on le relit comme un document XML.
function svg(text, cls) {
  if (!text) return document.createTextNode('');
  const doc = new DOMParser().parseFromString(text, 'image/svg+xml'), n = document.importNode(doc.documentElement, true);
  n.setAttribute('class', cls); n.removeAttribute('width'); n.removeAttribute('height');
  return n;
}

export default async function billets(box, K, q) {
  const { h, t } = K;
  const link = h('link', { rel: 'stylesheet', href: '/ui/m-billets.css' }); document.head.append(link); K.cleanup(() => link.remove());
  const me = await K.api('/api/v1/me').catch(() => ({}));
  if (!me.billet_issuer) { box.replaceChildren(h('h2', {}, t('Mes Ğ1Billets')), h('p', { class: 'muted' }, t('Le Capitaine ne vous a pas autorisé à créer des Ğ1Billets.'))); return; }

  const sheet = h('div', { class: 'bs-sheet-box' }), listBox = h('div', {});
  // Le parcours d'un billet : l'étape en cours se met en valeur (créer → imprimer → financer → suivre).
  const STEPS = ['Créer', 'Imprimer', 'Financer', 'Suivre'], steps = h('ol', { class: 'bs-steps', 'aria-label': t('Étapes') }, STEPS.map((x, i) => h('li', {}, h('b', {}, String(i + 1)), ' ', t(x))));
  const setStep = n => [...steps.children].forEach((li, i) => { li.className = i < n ? 'done' : i === n ? 'cur' : ''; li.ariaCurrent = i === n ? 'step' : null; });
  setStep(0);
  // Le Capitaine émet aussi dans les autres UPlanet de la station dont il tient la barre (même adresse) : chaque billet porte leur devise.
  let plane = '', own = null, looks = {};
  const cur = l => l?.currency || 'Ẑen';
  const where = h('select', { id: 'bs-plane' }), whereRow = h('p', { hidden: true, class: 'bs-where' }, h('label', { for: 'bs-plane' }, t('UPlanet'), ' ', where));
  where.onchange = () => { plane = where.value; sheet.replaceChildren(); sync(); loadList(); };
  const num = (id, v, min, max) => h('input', { id, type: 'number', min, max, value: v, inputmode: 'numeric' });
  const count = h('select', { id: 'bs-count' }, [6, 5, 4, 3, 2, 1].map(n => h('option', { value: n }, String(n))));
  const amount = num('bs-amount', 10, 0, 10000);
  const days = h('select', { id: 'bs-days' }, DAYS.map(([d, l]) => h('option', { value: d }, t(l))));
  // Suivi et destination (facultatifs) : « traceur » demande la position au scan ; « à destination » ne s'encaisse que sur place.
  const placeSel = h('select', { id: 'bs-place' }, [['', 'Aucun suivi'], ['ask', 'Traceur : voir où il est encaissé'], ['require', 'À destination : ne s’encaisse que sur place']].map(([v, l]) => h('option', { value: v }, t(l))));
  const lat = h('input', { id: 'bs-lat', type: 'text', inputmode: 'decimal', placeholder: '48.8566', autocomplete: 'off' }), lon = h('input', { id: 'bs-lon', type: 'text', inputmode: 'decimal', placeholder: '2.3522', autocomplete: 'off' });
  const radius = h('select', { id: 'bs-radius' }, [[100, '100 m'], [500, '500 m'], [2000, '2 km'], [10000, '10 km'], [50000, '50 km']].map(([v, l]) => h('option', { value: v, selected: v === 500 }, l)));
  const here = h('button', { type: 'button' }, '📍 ', t('Ma position actuelle')), hereState = h('span', { class: 'muted', role: 'status' });
  here.onclick = () => { hereState.textContent = t('Recherche de la position…'); navigator.geolocation?.getCurrentPosition(p => { lat.value = p.coords.latitude.toFixed(5); lon.value = p.coords.longitude.toFixed(5); hereState.textContent = ''; }, () => { hereState.textContent = t('Position indisponible : saisissez les coordonnées.'); }, { enableHighAccuracy: true, timeout: 20000 }) || (hereState.textContent = t('Position indisponible : saisissez les coordonnées.')); };
  const placeBox = h('div', { class: 'bs-place', hidden: true },
    h('div', { class: 'bs-form' }, h('label', { for: 'bs-lat' }, t('Latitude')), lat, h('label', { for: 'bs-lon' }, t('Longitude')), lon, h('label', { for: 'bs-radius' }, t('Rayon autorisé')), radius), h('p', {}, here, ' ', hereState));
  const placeNote = h('p', { class: 'muted' });
  placeSel.addEventListener('input', () => {
    placeBox.hidden = placeSel.value !== 'require';
    placeNote.textContent = placeSel.value === 'ask' ? t('Le porteur voit la demande au scan et peut la refuser : le billet s’encaisse quand même. Seule votre liste « Mes billets » montre où il a été encaissé.')
      : placeSel.value === 'require' ? t('Refusé tant que le téléphone n’est pas dans le rayon. Les coordonnées sont chiffrées (ni le relai ni le scan ne les montrent) et le porteur est prévenu au scan. Un téléphone peut tricher : c’est une preuve de bonne foi, pas une garantie.') : '';
  });
  const back = h('input', { id: 'bs-return', type: 'checkbox', disabled: '' });
  const total = h('p', { class: 'muted', role: 'status' });
  const err = h('p', { class: 'err', role: 'alert' });
  // Le sigle de l'UPlanet choisie (Â, ☉…) : jamais « ẑ » quand on émet dans une autre devise.
  const amountLabel = h('label', { for: 'bs-amount' }), sym = () => (plane ? looks[plane]?.symbol : own?.symbol) || 'Ẑ';
  // Le concepteur visuel : fond, logo, montant et QR se placent à la main avant de créer la planche (habillages lus ici, sans chercher dans les profils).
  const D = await K.mod('m-billets-design.js'), dlink = h('link', { rel: 'stylesheet', href: '/ui/m-billets-design.css' }); document.head.append(dlink); K.cleanup(() => dlink.remove());
  const sty = await K.api('/api/v1/billet/styles').catch(() => ({ styles: {} }));
  const design = D.designer(K, { styles: sty.styles || {}, plane: sty.plane || '', host: location.host, symbol: sty.look?.symbol || 'Ẑ', currency: sty.look?.currency || 'Ẑen' });
  const sync = () => { design.setAmount(`${Number(amount.value) || 0} ${sym()}`); design.setCurrency(cur(plane ? looks[plane] : own)); const v = Number(days.value) > 0, s = sym(); back.disabled = !v; if (!v) back.checked = false; amountLabel.textContent = t('Valeur de chaque billet ({0})', s); const sum = Number(count.value) * (Number(amount.value) || 0); total.textContent = t('La coopérative avance 1 Ğ1 de dépôt par billet ; il lui revient à l’encaissement.'); go.textContent = t('Créer et activer ({0} {1})', sum, s); };
  [count, amount, days].forEach(e => e.addEventListener('input', sync));
  const go = h('button', { type: 'button', class: 'primary' });
  go.onclick = async () => {
    err.textContent = '';
    let place;
    if (placeSel.value === 'require') {
      const la = Number(lat.value.replace(',', '.')), lo = Number(lon.value.replace(',', '.'));
      if (!lat.value.trim() || !lon.value.trim() || !Number.isFinite(la) || !Number.isFinite(lo) || Math.abs(la) > 90 || Math.abs(lo) > 180) { err.textContent = t('Indiquez le lieu : latitude et longitude (ou « Ma position actuelle »).'); return; }
      place = { mode: 'require', lat: la, lon: lo, radius_m: Number(radius.value) };
    } else if (placeSel.value === 'ask') place = { mode: 'ask' };
    go.disabled = true;
    try {
      const r = await K.api('/api/v1/billet/issue', { method: 'POST', body: { plane, count: Number(count.value), amount_zen: Number(amount.value) || 0, valid_days: Number(days.value) || null, return_to_issuer: back.checked, place, style: design.style(), origin: location.origin } });
      await show(r); setStep(1); for (const b of r.billets) await b.fund(); setStep(2); loadList();
    } catch (e) { err.textContent = t(e.message); } finally { go.disabled = false; }
  };
  // Créer une planche est occasionnel : le formulaire est plié dès qu'on a des billets ; la gestion (alerte, liste) passe d'abord.
  // Trois modèles : un geste règle durée, retour et suivi ; la phrase dit l'avantage. Tout reste modifiable dans « Options ».
  const TPL = [['gift', 'Cadeau', 'Un billet à offrir : sans limite de durée, il se dépense avec un simple téléphone.', 0, false, ''],
    ['event', 'Événement', 'Pour un temps limité : 30 jours, et ce qui n’est pas utilisé vous revient.', 30, true, ''],
    ['trip', 'Voyageur', 'Un billet qui voyage : vous voyez où il est utilisé.', 0, false, 'ask']];
  const tplNote = h('p', { class: 'muted', role: 'status' });
  const tplBtns = TPL.map(([k, name, note, d, r, pl]) => h('button', { type: 'button', class: 'bs-chip', 'aria-pressed': 'false', onclick: () => {
    days.value = String(d); days.dispatchEvent(new Event('input')); back.checked = r && !back.disabled; placeSel.value = pl; placeSel.dispatchEvent(new Event('input'));
    tplBtns.forEach(x => x.setAttribute('aria-pressed', String(x === tplBtns[TPL.findIndex(v => v[0] === k)]))); tplNote.textContent = t(note); sync();
  } }, t(name)));
  const opts = h('details', { class: 'bs-opts' }, h('summary', {}, t('Options : durée, retour, suivi, aspect')),
    h('div', { class: 'bs-form' }, h('label', { for: 'bs-days' }, t('Durée de validité')), days),
    h('p', {}, h('label', {}, back, ' ', t('Si le billet n’est pas encaissé à la date de fin, sa valeur revient sur mon portefeuille'))),
    h('p', {}, h('label', { for: 'bs-place' }, t('Suivi et destination'), ' ', placeSel)), placeBox, placeNote, design.el);
  const form = h('details', { class: 'card wide bs-new', id: 'bs-new' }, h('summary', {}, h('strong', {}, '➕ ', t('Nouvelle planche'))),
    K.tip(t('Chaque billet est une clé Ğ1 jetable. Le porteur l’encaisse avec la caméra sur la page /scan, sans compte.'),
      t('Avec le retour automatique, la station garde deux des trois parts (chiffrées, pour elle seule) : elle peut renvoyer la valeur à la date de fin, mais elle garde le billet en dépôt jusque-là.')),
    h('div', { class: 'bs-planes', role: 'group', 'aria-label': t('Modèle') }, tplBtns), tplNote,
    h('div', { class: 'bs-form' }, h('label', { for: 'bs-count' }, t('Nombre de billets')), count, amountLabel, amount),
    opts, total, err, h('p', {}, go));
  tplBtns[0].click();

  async function show(r) {
    const pl = plane, rows = r.billets.map((b, i) => {
      const state = h('span', { class: 'muted', role: 'status' }), btn = h('button', { type: 'button' }, t('Financer'));
      const fund = async () => {
        btn.disabled = true; state.textContent = t('Financement…');
        try { const f = await K.api('/api/v1/billet/fund', { method: 'POST', body: { plane: pl, g1pub: b.g1pub } }); state.textContent = f.already ? t('✅ Déjà financé') : t('✅ Financé'); loadList(); }
        catch (e) { state.textContent = '❌ ' + t(e.message); btn.disabled = false; }
      };
      btn.onclick = fund; b.fund = fund; b.state = state;
      // Un billet pas encore financé se retire de Nostr : planche pliée ou abandonnée, il n'encombre pas la liste.
      const del = K.sure(t('Supprimer'), async ev => {
        ev.target.disabled = true;
        try { await K.api('/api/v1/billet/delete', { method: 'POST', body: { plane: pl, g1pub: b.g1pub } }); b.deleted = true; btn.disabled = true; del.hidden = true; state.textContent = t('🗑 Supprimé de Nostr'); loadList(); }
        catch (e) { ev.target.disabled = false; state.textContent = '❌ ' + t(e.message); }
      }, t('Supprimer ce billet de Nostr ? La planche imprimée ne vaudra plus rien.'));
      b.del = del;
      return h('div', { class: 'bs-fund' }, h('strong', {}, `#${i + 1}`), h('code', { title: b.g1pub }, short(b.g1pub)), btn, ' ', del, state);
    });
    const all = h('button', { type: 'button', class: 'primary' }, t('Tout financer'));
    all.onclick = async () => { all.disabled = true; for (const b of r.billets) if (!b.deleted) await b.fund(); all.disabled = false; setStep(3); };
    const print = h('button', { type: 'button' }, '🖨️ ' + t('Imprimer la planche'));
    print.onclick = () => { setStep(2); window.print(); };
    const L = design.layout(), host = L.host || location.host, st = sty.styles?.[L.style] || r.style || {};
    // Le fond éclairci par le voile devient une seule image : l'imprimante n'a plus de transparence à rendre.
    const flat = await D.flatten(st.background, L.veil);
    const cards = r.billets.map(b => D.card(K, L, { strip: svg(b.qr_p2, 'bs-qr'), q1: svg(b.qr_p1, 'bs-qr'), q2: svg(b.qr_verify, 'bs-qr'), amount: `${b.amount_zen} ${r.look?.symbol || 'Ẑ'}`, cur: cur(r.look), plane: r.plane, host,
      foot: [short(b.g1pub), b.expires_at ? t('valable jusqu’au {0}', new Date(b.expires_at * 1000).toLocaleDateString()) : '', b.return_to_issuer ? t('retour à l’émetteur') : '', b.place?.mode === 'require' ? t('à encaisser sur place') : b.place ? t('position demandée') : ''].filter(Boolean).join(' · '),
      icon: st.icon, wide: st.logo_wide, background: st.background, flat, fold: t('SOUS LE PLI'), scan: t('À scanner'), verify: t('Vérifier') }));
    sheet.replaceChildren(
      h('section', { class: 'card wide bs-warn' }, h('h2', {}, t('Planche créée')),
        h('p', { class: 'degraded', role: 'status' }, t('Imprimez maintenant : les QR ne s’affichent qu’une seule fois.')),
        h('p', {}, print, ' ', all), ...rows),
      h('div', { class: 'bs-sheet', 'aria-label': t('Planche de billets à imprimer') }, ...cards));
    sheet.scrollIntoView?.({ behavior: 'smooth' });
  }


  // La liste « Mes billets » : un résumé en une phrase, des filtres, et pour chaque billet l'action qui convient à son état.
  let issued = [], coinLook = null, filter = 'all', firstLoad = true;
  const fundOne = async (b, btn) => {
    btn.disabled = true;
    try { await K.api('/api/v1/billet/fund', { method: 'POST', body: { plane, g1pub: b.g1pub } }); K.toast(t('✅ Financé')); return true; }
    catch (e) { btn.disabled = false; K.toast(t(e.message)); return false; }
  };
  const drop = b => K.sure(t('Supprimer'), async ev => { ev.target.disabled = true; try { await K.api('/api/v1/billet/delete', { method: 'POST', body: { plane, g1pub: b.g1pub } }); K.toast(t('Billet supprimé de Nostr')); loadList(); } catch (e) { ev.target.disabled = false; K.toast(t(e.message)); } }, t('Supprimer ce billet de Nostr ? La planche imprimée ne vaudra plus rien.'));
  // Carnet de route d'un billet traçant, vu par son émetteur : chaque étape avec sa position EXACTE (lui seul la voit) et un bouton pour la retirer.
  const osm = (la, lo) => `https://www.openstreetmap.org/?mlat=${la}&mlon=${lo}#map=14/${la}/${lo}`;
  const stepsNode = b => h('details', { class: 'bs-steps-d' }, h('summary', {}, '🧭 ', t('{0} étape(s)', b.steps.length)),
    h('ol', {}, b.steps.map(s => h('li', {},
      h('strong', {}, new Date(s.at * 1000).toLocaleDateString()), ' ',
      s.exact ? h('a', { href: osm(s.exact.lat, s.exact.lon), target: '_blank', rel: 'noopener noreferrer', title: t('Position exacte : vous seul la voyez') }, `📍 ${s.exact.lat.toFixed(5)}, ${s.exact.lon.toFixed(5)}`) : (s.lat != null ? h('span', { class: 'muted' }, `≈ ${s.lat}, ${s.lon}`) : null),
      s.note ? h('p', { class: 'bs-note' }, s.note) : null,
      s.blog ? h('p', {}, h('a', { href: s.blog, target: '_blank', rel: 'noopener noreferrer nofollow' }, '🔗 ', s.blog.replace(/^https:\/\//, '').slice(0, 50))) : null,
      s.has_photo ? h('span', { class: 'muted' }, '🖼 ', t('photo publique')) : null, ' ',
      K.sure(t('Retirer'), async ev => { ev.target.disabled = true; try { await K.api('/api/v1/billet/step/hide', { method: 'POST', body: { plane, g1pub: b.g1pub, id: Number(s.id) } }); K.toast(t('Étape retirée du carnet public')); loadList(); } catch (e) { ev.target.disabled = false; K.toast(t(e.message)); } }, t('Retirer cette étape du carnet public ?'))))));
  function drawList() {
    const todo = issued.filter(b => b.status === 'empty'), live = issued.filter(b => b.status === 'ready' || b.status === 'pending');
    const circ = live.reduce((a, b) => a + (b.amount_zen || 0), 0), sym = coinLook?.symbol || 'Ẑ';
    if (!issued.length) { listBox.replaceChildren(h('section', { class: 'card wide' }, h('h2', {}, t('Mes billets créés')), h('p', { class: 'muted' }, t('Aucun billet pour l’instant.')))); return; }
    const chips = h('div', { class: 'bs-planes', role: 'tablist', 'aria-label': t('Filtrer') }, GROUPS.map(([k, l, f]) => { const n = issued.filter(f).length; return n || k === 'all' ? h('button', { type: 'button', role: 'tab', class: 'bs-chip', 'aria-selected': String(k === filter), onclick: () => { filter = k; drawList(); } }, `${t(l)} (${n})`) : null; }));
    const rows = issued.filter((GROUPS.find(g => g[0] === filter) || GROUPS[0])[2]);
    // Des billets créés mais pas financés ne valent rien : on le dit tout de suite, avec le geste qui règle ça.
    const alert = todo.length ? h('p', { class: 'degraded', role: 'status' }, t('{0} billet(s) créé(s) mais pas encore financé(s) : ils ne valent rien tant qu’ils ne le sont pas.', todo.length), ' ',
      (() => { const bt = h('button', { type: 'button', class: 'primary' }, t('Financer ces {0} billet(s)', todo.length)); bt.onclick = async () => { bt.disabled = true; for (const b of todo) await fundOne(b, bt); loadList(); }; return bt; })()) : null;
    listBox.replaceChildren(h('section', { class: 'card wide' }, K.head(t('Mes billets créés'), t('↩ : la valeur revient sur votre portefeuille à la date de fin si le billet n’est pas encaissé. 📍 : traceur. 🎯 : à destination.')),
      h('p', { class: 'muted' }, t('{0} billet(s) créé(s) · {1} {2} en circulation.', issued.length, circ, sym)), alert, chips,
      rows.length ? h('div', { class: 'tw' }, h('table', { class: 'bs-list' }, h('thead', {}, h('tr', {}, ['Billet', 'Valeur', 'État', 'Fin', ''].map(x => h('th', {}, x ? t(x) : '')))),
        h('tbody', {}, rows.map(b => h('tr', {}, h('td', {}, h('code', { title: b.g1pub }, short(b.g1pub))), h('td', {}, `${b.amount_zen ?? '—'} ${cur(coinLook)}${b.return_to_issuer ? ' ↩' : ''}${b.place ? (b.place.mode === 'require' ? ' 🎯' : ' 📍') : ''}`),
          h('td', {}, h('div', { class: 'bs-statecell' }, h('span', { class: 'bs-state' }, h('i', { class: DOT[b.status] || 'bs-s-todo' }), t(STATUS[b.status] || b.status), b.scan ? [' · ', h('a', { href: `https://www.openstreetmap.org/?mlat=${b.scan.lat}&mlon=${b.scan.lon}#map=15/${b.scan.lat}/${b.scan.lon}`, target: '_blank', rel: 'noopener noreferrer' }, '📍 ', t('encaissé ici'))] : null), b.steps?.length ? stepsNode(b) : null)), h('td', {}, b.expires_at ? new Date(b.expires_at * 1000).toLocaleDateString() : '—'),
          h('td', { class: 'bs-act' }, b.status === 'empty' ? [(() => { const bt = h('button', { type: 'button', class: 'primary' }, t('Financer')); bt.onclick = async () => { if (await fundOne(b, bt)) loadList(); }; return bt; })(), ' ', drop(b)] : null)))))) : h('p', { class: 'muted' }, t('Aucun billet dans cette catégorie.'))));
  }

  async function loadList() {
    try {
      const r = await K.api('/api/v1/billet/issued' + (plane ? `?plane=${encodeURIComponent(plane)}` : ''));
      if (!plane) own = r.look;
      if (!plane && r.planes?.length) {
        looks = Object.fromEntries(r.planes.map(p => [p.plane, p.look])); sync();
        where.replaceChildren(h('option', { value: '' }, `${K.coin(own, { short: true })} · ${t('cette UPlanet')}`),
          ...r.planes.map(p => h('option', { value: p.plane, disabled: !p.captain, title: p.captain ? '' : t('Prenez-en la barre dans Constellations') }, K.coin({ ...p.look, name: p.look?.name || p.plane }))));
        whereRow.hidden = false;
        // Venu de la caisse d'une UPlanet (`#/billets?plane=…`) : cette UPlanet d'emblée, si vous en tenez la barre.
        const want = q?.get('plane'); q = null;
        if (want && r.planes.some(p => p.plane === want && p.captain)) { where.value = plane = want; sync(); return loadList(); }
      }
      issued = r.billets; coinLook = r.look; if (firstLoad) { form.open = !issued.length; firstLoad = false; } drawList();
    } catch (e) { listBox.replaceChildren(h('p', { class: 'err', role: 'alert' }, t(e.message))); }
  }
  sync();
  // Le Capitaine passe d'ici à la vue d'ensemble de l'UPlanet (et inversement) sans repasser par les menus.
  const overview = me.captain ? h('a', { class: 'ck-btn', href: '#/billets-stats' }, t('Vue d’ensemble de l’UPlanet'), ' →') : null;
  box.replaceChildren(h('div', { class: 'bs-head2' }, h('h2', {}, t('Mes Ğ1Billets')), overview), whereRow, sheet, listBox, form);
  await loadList();
}
