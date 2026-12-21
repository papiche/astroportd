'use strict';
// Moi › Mes Ẑen : tous les portefeuilles en une liste (une ligne par monnaie, mêmes gestes ; un geste sur le solde ouvre l'historique, m-history.js), durée couverte, espace, loyer, parts de matériel. Reprend l'ancien écran « Mes chiffres » (#/chiffres), en mots simples.

export default async function money(root, K, q) {
  const { h, t, api, bytes } = K;
  // Centimes entiers (K.zen, jamais de flottant), le même formateur que l'en-tête.
  const zen = c => (c == null ? '—' : K.zen(c));
  // Pas de redessin pendant une saisie ni tant que des codes à noter sont affichés : ils ne seraient plus jamais montrés.
  let hold = false, keepCodes = false;
  root.addEventListener('focusin', ev => { hold = !!ev.target.matches?.('select, input, textarea'); });
  root.addEventListener('focusout', () => { hold = false; });
  // Historique des virements : ouvert d'un geste sur le solde (ici ou dans l'en-tête, `#/money?h=1`), gardé d'un redessin à l'autre.
  // Une seule liste ouverte à la fois : celle d'ORIGIN, ou celle du compte d'une autre UPlanet (`w` : le portefeuille).
  let hist = null, histKey = '';
  const showHistory = async w => {
    const key = w ? (w.here ? w.plane : 'r:' + w.g1pub) : '';
    if (!hist || histKey !== key) {
      hist?.remove();
      hist = (await K.mod('m-history.js')).default(K, w ? { plane: w.plane, label: w.here ? (w.name || w.plane) : `${w.name || w.plane} · ${w.host}`, symbol: w.symbol, ...(w.here ? {} : { remote: w.g1pub }) } : {});
      histKey = key;
    }
    if (!root.contains(hist)) root.append(hist);
    hist.scrollIntoView?.({ behavior: 'smooth', block: 'start' });
  };
  const label = l => K.coin(l); // « Â Âstro · Monnaie libre » : la même façon de nommer une monnaie partout
  const hosting = ho => {
    const sel = h('select', { id: 'mz-payer', 'aria-label': t('Monnaie qui règle mon hébergement') },
      h('option', { value: '', selected: !ho.payer }, t('En Ẑen, ici')), ho.choices.map(c => h('option', { value: c.plane, selected: c.plane === ho.payer }, label(c.look))));
    const out = h('div', { role: 'status' });
    const save = async ev => {
      ev.target.disabled = true;
      try {
        const r = await api('/api/v1/me/payer', { method: 'POST', body: { plane: sel.value || null, lang: document.documentElement.lang?.slice(0, 2) || 'fr' } });
        const row = (k, v) => [h('dt', {}, k), h('dd', {}, h('code', {}, v))];
        const c = r.created;
        keepCodes = !!c;
        out.replaceChildren(...(c ? [h('p', { class: 'degraded' }, t('Votre compte {0} est ouvert. Notez ces codes : ils ne seront plus affichés.', label(r.payer.look))),
          h('dl', {}, row(t('Identifiant'), c.email), row(t('Code PASS'), c.pass), row(t('Jeton de connexion'), c.token), row(t('Clé de secours'), c.card))] : []));
        K.toast(r.payer ? t('Hébergement réglé en {0} dès la semaine prochaine', label(r.payer.look)) : t('Hébergement réglé en Ẑen, ici'), 1);
        if (!c) await draw();
      } catch (e) { K.toast(e.message); } finally { ev.target.disabled = false; }
    };
    return h('section', { class: 'card' }, h('h2', {}, t('Régler mon hébergement')),
      h('p', { class: 'muted' }, t('Vos fichiers restent sur cette station : seule la monnaie qui paie votre espace change. Choisir une UPlanet vous fait entrer dans son salon.')),
      h('p', {}, h('label', { for: 'mz-payer' }, t('Payé en')), ' ', sel, ' ', h('button', { type: 'button', onclick: save }, t('Enregistrer'))),
      ho.payer ? h('p', {}, h('a', { href: '#/salon?plane=' + encodeURIComponent(ho.payer) }, t('Salons des UPlanet'))) : null, out);
  };
  const draw = async () => {
    const [d, fp, me, isle, wl] = await Promise.all([api('/api/v1/dashboard'), api('/api/v1/me/footprint'), api('/api/v1/me'), api('/api/v1/island').catch(() => null), api('/api/v1/me/wallets').catch(() => null)]);
    // Île : les promesses Ğ1 avec le portefeuille, en trois états (promises, en attente de règlement, réglées) ; la carte
    // n'apparaît que si le réseau Ğ1 est coupé ou qu'il y a des promesses. La gestion de l'île reste au Capitaine (#/ile).
    const promises = isle?.promises || [], IS = promises.length || isle?.open ? await K.mod('m-island.js') : null;
    // Une partie absente (station plus ancienne, service coupé) n'éteint pas tout l'écran : sa carte dit « — ».
    const b = d.balance || {}, e = d.energy || {}, w = d.sovereignty || {}, k = fp.disk || {}, ox = fp.opex || {}, cx = { assets: [], ...fp.capex };
    const pct = k.quota_bytes ? k.used_bytes / k.quota_bytes : 0;
    const card = (title, ...kids) => h('section', { class: 'card' }, h('h2', {}, t(title)), ...kids);
    const big = (v, unit) => h('p', { class: 'big' }, v, h('small', { class: 'muted' }, ' ' + unit));
    // ORIGIN (ou la monnaie de cette UPlanet) : le portefeuille d'ici, en tête.
    const originRow = () => h('li', { class: 'mz-w' },
      h('div', { class: 'mz-w-main' }, h('p', { class: 'muted' }, h('strong', {}, K.coin(K.look()))),
        b.error ? h('p', { class: 'degraded', role: 'status' }, b.error) : [h('button', { type: 'button', class: 'zh-open', title: t('Voir l’historique des virements'), 'aria-label': t('{0} Ẑen : voir l’historique des virements', zen(b.zen_cents)), onclick: () => showHistory() }, big(zen(b.zen_cents), 'Ẑ')), h('p', { class: 'muted' }, `${zen(b.g1_cents)} Ğ1`), b.stale ? h('p', { class: 'muted' }, t('Dernier solde connu : le réseau est lent.')) : null]),
      h('div', {}, h('p', { class: 'ck-acts' }, h('a', { class: 'ck-btn', href: '#/payer' }, '📷 ' + t('Payer')), h('a', { class: 'ck-btn', href: '#/recevoir' }, '📲 ' + t('Recevoir')), h('button', { type: 'button', class: 'ck-btn', onclick: () => showHistory() }, '🧾 ' + t('Historique'))),
        h('p', { class: 'ck-acts' }, h('button', { type: 'button', class: 'ghost', onclick: async () => (await K.mod('m-credit.js')).default(K, me.captain ? { to: me.hex } : { mode: 'member' }) }, me.captain ? t('Verser des Ẑen') : t('Envoyer des Ẑen')),
          h('a', { class: 'ghost', href: '#/circule', id: 'money-circule' }, '⭕ ' + t('Mon Ẑ circule')))));
    // Le compte d'une autre UPlanet : celui qui paie l'hébergement d'abord, puis les autres ; solde lu sur la chaîne.
    const others = [...(wl?.wallets || [])].sort((x, y) => !!y.pays_hosting - !!x.pays_hosting);
    const otherRow = x => h('li', { class: 'mz-w' },
      h('div', { class: 'mz-w-main' }, h('p', { class: 'muted' }, h('strong', {}, K.coin(x)), x.label ? h('small', {}, ` — ${x.label}`) : ''),
        x.zen_cents == null ? h('p', { class: 'degraded', role: 'status' }, t('Solde indisponible pour l’instant : le réseau est lent.')) : h('button', { type: 'button', class: 'zh-open', title: t('Voir l’historique des virements'), 'aria-label': t('{0} : voir l’historique des virements', K.amount(x.zen_cents, x)), onclick: () => showHistory(x) }, h('p', { class: 'big' }, K.amount(x.zen_cents, x))),
        x.here ? h('p', { class: 'muted' }, t('Votre compte dans l’UPlanet {0}, ouvert ici', x.name || x.plane), x.pays_hosting ? [' · ', h('strong', {}, t('paie votre hébergement'))] : null, me.captain ? [' · ', h('a', { href: '#/constellation?plane=' + encodeURIComponent(x.plane) }, t('Voir sa caisse'))] : null)
          : h('p', { class: 'muted' }, t('Ouvert sur {0}', `${x.name || x.plane} · ${x.host}`), ' ', h('button', { type: 'button', class: 'ghost', onclick: async ev => {
            ev.target.disabled = true;
            try { await api('/api/v1/me/wallets/forget', { method: 'POST', body: { g1pub: x.g1pub } }); K.toast(t('Retiré de votre liste : le portefeuille reste sur {0}.', x.host), 1); await draw(); } catch (e) { K.toast(e.message); ev.target.disabled = false; }
          } }, t('Retirer de ma liste')))),
      x.g1pub ? h('p', { class: 'ck-acts' },
        h('button', { type: 'button', class: 'ck-btn', onclick: async () => (await K.mod('m-credit.js')).default(K, x.here ? { mode: 'member', plane: x.plane, planeLabel: x.name || x.plane, cur: x.currency, sym: x.symbol } : { mode: 'member', remote: x.g1pub, plane: x.plane, planeLabel: `${x.name || x.plane} · ${x.host}`, cur: x.currency, sym: x.symbol }) }, '💸 ' + t('Payer')),
        x.here ? h('a', { class: 'ck-btn', href: '#/recevoir?plane=' + encodeURIComponent(x.plane) }, '📲 ' + t('Recevoir')) : null,
        h('button', { type: 'button', class: 'ck-btn', onclick: () => showHistory(x) }, '🧾 ' + t('Historique'))) : null);
    root.replaceChildren(
      ...(IS ? [h('section', { class: 'card wide', id: 'mz-promises' }, h('h2', {}, '🏝️ ', t('Mes promesses Ğ1')),
        isle.open ? h('p', { class: 'degraded', role: 'status' }, t('Réseau Ğ1 coupé : vos envois deviennent des promesses, réglées en Ğ1 dès son retour.')) : null,
        isle.open && isle.credit ? h('p', {}, t('Vous pouvez encore promettre {0} Ẑen.', isle.available_zen)) : null,
        h('ol', { class: 'mz-steps' }, IS.STEPS.map(([k, l]) => { const n = promises.filter(p => IS.stepOf(p)[0] === k).length;
          return h('li', { class: n ? 'on' : '' }, h('strong', {}, String(n)), ' ', t(l)); })),
        (n => (n ? h('p', { class: 'err' }, t('{0} promesse(s) refusée(s).', n)) : null))(promises.filter(p => IS.stepOf(p)[0] === 'refused').length),
        h('p', {}, h('a', { class: 'ck-btn', href: '#/island' }, t('Voir mes promesses'))))] : []),
      // Un seul endroit pour tous les portefeuilles : une ligne par monnaie, les mêmes gestes dans le même ordre (Payer, Recevoir, Historique).
      h('section', { class: 'card wide', id: 'mz-wallets-card' }, K.head(t('Mes portefeuilles'), t('Chaque monnaie a son portefeuille, avec les mêmes gestes : payer, recevoir, historique.')),
        h('ul', { class: 'mz-wallets' }, [originRow(), ...others.map(otherRow)])),
      h('h2', { class: 'mz-sec' }, t('Mon hébergement')),
      h('div', { class: 'grid' },
        card('Durée couverte', ...(() => {
          // Hébergement payé par un autre compte (Â…) : la jauge se calcule sur SON solde, pas sur celui d'ORIGIN (sinon « 0 semaine »).
          const px = (wl?.wallets || []).find(x => x.pays_hosting), rent = e.weekly_rent_cents;
          if (px && px.zen_cents != null && rent > 0) {
            const tenths = Math.floor(px.zen_cents * 10 / rent), weeks = tenths / 10;
            return [h('meter', { min: 0, max: e.max_weeks, low: 2, high: 6, optimum: e.max_weeks, value: Math.min(weeks, e.max_weeks), 'aria-label': t('Semaines de loyer couvertes') }),
              big(`${Math.trunc(tenths / 10)}${document.documentElement.lang?.startsWith('fr') ? ',' : '.'}${tenths % 10}`, t('semaine(s) de loyer')), h('p', { class: 'muted' }, `${t('Loyer')} : ${zen(rent)} Ẑ / ${t('semaine')}`),
              h('p', { class: 'muted' }, t('Calculée sur votre compte {0}, qui paie votre hébergement.', label(px)))];
          }
          return [
          e.weeks == null ? h('p', { class: 'muted' }, t('Solde indisponible.')) : [
            h('meter', { min: 0, max: e.max_weeks, low: 2, high: 6, optimum: e.max_weeks, value: Math.min(e.weeks, e.max_weeks), 'aria-label': t('Semaines de loyer couvertes') }),
            big(e.weeks.toFixed(1), t('semaine(s) de loyer')), h('p', { class: 'muted' }, `${t('Loyer')} : ${zen(e.weekly_rent_cents)} Ẑ / ${t('semaine')}`)]]; })()),
        card('Mon espace',
          h('meter', { min: 0, max: 1, low: .7, high: .9, optimum: 0, value: Math.min(pct, 1), 'aria-label': t('Espace utilisé') }),
          big(bytes(k.used_bytes), k.unlimited ? t('sans limite') : `/ ${bytes(k.quota_bytes)}`),
          h('p', { class: 'muted' }, t('{0} fichier(s) chiffré(s) · {1}', w.encrypted_files ?? k.files, bytes(w.encrypted_bytes ?? k.used_bytes)))),
        card('Dépenses des 28 jours', big(zen(ox.total_28d_cents), 'Ẑ'),
          h('p', { class: 'muted' }, `${t('Loyer')} : ${zen(ox.weekly_rent_cents)} Ẑ / ${t('semaine')} · ${t('payé')} ${zen(ox.rent_28d_cents)} Ẑ`),
          h('p', { class: 'muted' }, t('Elles paient l\'usage de la station.'))),
        // Régler son hébergement : en Ẑ ici, ou dans une UPlanet qui l'encaisse (Â…). Les fichiers ne bougent pas : seule la
        // monnaie qui paie change ; on entre au passage dans le salon de cette UPlanet.
        ...(wl?.hosting?.choices?.length ? [hosting(wl.hosting)] : []),
        card('Mes parts de matériel',
          cx.assets.length ? [big(zen(cx.net_cents), t('Ẑen nets')), h('p', { class: 'muted' }, t('Valeur {0} · amortis {1}', zen(cx.value_cents), zen(cx.amortized_cents))), h('ul', { class: 'muted' }, cx.assets.map(a => h('li', {}, `${a.label || a.id} : ${zen(a.net_cents)} Ẑ`)))]
            : h('p', { class: 'muted' }, cx.zencard ? t('Aucune part à votre nom pour l\'instant.') : t('Une ZenCard fait de vous sociétaire : le matériel financé reste votre capital.')))),
      h('p', { class: 'ck-acts' },
        me.billet_issuer ? h('a', { class: 'ck-btn', href: '#/billets' }, '🎫 ' + t('Mes Ğ1Billets')) : null,
        h('a', { class: 'ck-btn', href: '#/constellation' }, '🌍 ' + t('Voir la constellation'))));
    if (hist) root.append(hist);
  };
  await draw();
  if (q?.get('h') === '1') showHistory();
  K.every(30000, () => { if (!hold && !keepCodes) draw().catch(() => {}); });
}
