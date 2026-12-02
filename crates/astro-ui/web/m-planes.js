'use strict';
// Mes UPlanet (Réseau › UPlanet) : ORIGIN tient les fichiers, le réseau et l'interface ; chaque UPlanet ajoutée n'apporte qu'une
// monnaie, ses comptes et un salon (Â ouvre en plus le partage de services entre stations). Une ligne par UPlanet : ce qu'elle
// fait, ses comptes, ce qu'il reste à faire (chaque point avec son geste), l'écran où la gérer. Puis rejoindre (le geste courant,
// avec la candidature), fonder (rare, replié). Aucun port, aucun domaine propre : tout passe par ORIGIN.
// Rien n'est jamais supprimé : retirer une UPlanet ne touche ni à sa base, ni à ses comptes, ni à sa clé.
export default async function planes(root, K) {
  const { h, t } = K;
  if (!document.querySelector('link[href="/ui/m-planes.css"]')) document.head.append(h('link', { rel: 'stylesheet', href: '/ui/m-planes.css' }));
  const state = h('div', {}), result = h('div', {});
  // Après un redémarrage demandé, on attend le retour de la station puis on recharge la page.
  const back = async () => {
    await new Promise(ok => setTimeout(ok, 3000));
    for (let i = 0; i < 60; i++) {
      try { if ((await fetch('/health', { cache: 'no-store' })).ok) return location.reload(); } catch { /* la station redémarre */ }
      await new Promise(ok => setTimeout(ok, 2000));
    }
  };
  // Démarrage automatique : une unité systemd qui lance encore « serve » ne servirait que ORIGIN au prochain démarrage.
  const service = sv => !sv ? null
    : sv.mismatch ? h('div', { class: 'degraded', role: 'alert' }, h('p', {}, t('Le démarrage automatique lance encore « serve » : au prochain démarrage, seule la constellation ORIGIN sera servie.')),
        h('p', {}, t('Faites-lui lancer :'), ' ', h('code', {}, sv.command), ' ', t('(« astroportd init --systemd » le fait pour vous).')),
        h('p', {}, K.sure(t('Basculer le service en multi-constellations'), async () => {
          try { const x = await K.api('/api/v1/station/planes/service', { method: 'POST', body: {} }); K.toast(x.state === 'switched' ? t('Démarrage automatique basculé sur « planes »') : t('Rien à basculer'), 1); draw(); } catch (e) { K.toast(e.message); }
        }, t('L\'unité systemd sera réécrite (l\'ancienne est gardée à côté).'))))
    : sv.unit === 'planes' ? h('p', { class: 'ok' }, t('Démarrage automatique : toutes les constellations sont lancées (« astroportd planes »).'))
    : sv.unit === 'serve' ? h('p', { class: 'muted' }, t('Démarrage automatique : « astroportd serve » (la constellation ORIGIN seule).'))
    : sv.unit === 'foreign' ? h('p', { class: 'muted' }, t('Une unité systemd personnalisée est installée ({0}) : faites-lui lancer « astroportd planes ».', sv.path))
    : h('p', { class: 'muted' }, t('Pas de démarrage automatique (systemd) : « astroportd init --systemd » l\'installe.'));
  const restart = r => r.restart_needed && r.service?.restart && !r.service.mismatch
    ? h('p', {}, K.sure(t('Redémarrer la station'), async () => {
      try { await K.api('/api/v1/station/restart', { method: 'POST' }); K.toast(t('Redémarrage demandé : la page se rechargera au retour de la station.'), 1); back(); } catch (e) { K.toast(e.message); }
    }, t('La station sera indisponible quelques secondes.'))) : null;
  // Parrainer une station dans une UPlanet ẐEN de celle-ci : un jeton à usage unique, où la swarm.key voyage chiffrée.
  const sponsor = p => h('button', { type: 'button', class: 'ghost', onclick: async ev => {
    ev.target.disabled = true;
    try {
      const x = await K.api('/api/v1/station/planes/sponsor', { method: 'POST', body: { name: p.name } });
      const tok = h('textarea', { rows: 3, readOnly: true, spellcheck: false, 'aria-label': t('Jeton de parrainage'), onfocus: e => e.target.select() }, x.token);
      result.replaceChildren(h('h3', {}, t('Jeton de parrainage pour « {0} »', p.name)), tok,
        h('p', {}, navigator.clipboard ? h('button', { type: 'button', onclick: () => navigator.clipboard.writeText(x.token).then(() => K.toast(t('Jeton copié'), 1), () => tok.select()) }, t('Copier')) : null),
        h('p', { class: 'muted' }, t('Usage unique, valable {0} h. Envoyez-le par message (chiffré) au Capitaine de la station candidate : chez lui, Constellations › Rejoindre, coller le jeton.', x.hours)),
        ...(x.fingerprint ? [h('p', { class: 'muted' }, t('Empreinte de la clé, à comparer avec lui après l\'ajout : {0}', x.fingerprint))] : []));
      result.scrollIntoView?.({ behavior: 'smooth' });
    } catch (e) { K.toast(e.message); } finally { ev.target.disabled = false; }
  } }, t('Parrainer une station'));
  // Candidature à une UPlanet ẐEN : annoncée dans la balise, avec un mot et la clé du Capitaine.
  const candidacy = async () => {
    const c = await K.api('/api/v1/station/candidate').catch(() => null);
    if (!c) return null;
    const on = h('input', { type: 'checkbox', id: 'pl-cand', checked: !!c.on }), note = h('input', { id: 'pl-cand-note', value: c.note || '', maxlength: 280, placeholder: t('Ex. : 2 To libres, fibre, prête pour la coopérative') });
    const save = async () => { try { await K.api('/api/v1/station/candidate', { method: 'POST', body: { on: on.checked, note: note.value } }); K.toast(on.checked ? t('Candidature annoncée') : t('Candidature retirée'), 1); } catch (e) { K.toast(e.message); } };
    on.onchange = save;
    return h('div', { class: 'card' }, h('h3', {}, t('Pas encore de jeton ?')),
      h('p', { class: 'muted' }, t('Cochez pour que votre station apparaisse comme candidate dans l\'essaim et sur la carte. Un Capitaine d\'UPlanet ẐEN pourra vous écrire et vous envoyer un jeton de parrainage.')),
      h('p', {}, h('label', { for: 'pl-cand' }, on, ' ', t('Ma station est candidate pour rejoindre une UPlanet ẐEN'))),
      h('p', {}, h('label', { for: 'pl-cand-note' }, t('Un mot pour les Capitaines (facultatif)'), ' ', note), ' ', h('button', { type: 'button', class: 'ghost', onclick: save }, t('Enregistrer'))));
  };
  // Capitaine d'une constellation ajoutée : celui d'ici en prend aussi la barre (même adresse), sans code d'installation.
  const helm = async (ev, p) => {
    ev.target.disabled = true;
    try {
      const c = (await K.api('/api/v1/station/planes/captain', { method: 'POST', body: { name: p.name, lang: document.documentElement.lang?.slice(0, 2) || 'fr' } })).created;
      const row = (k, v) => [h('dt', {}, k), h('dd', {}, h('code', {}, v))];
      // Dérivé de votre MULTIPASS ORIGIN : même PASS, même clé de secours ; sinon (pas de compte ORIGIN ici), ses propres codes.
      result.replaceChildren(h('h3', {}, t('Vous êtes aussi le Capitaine de « {0} »', p.name)),
        ...(c.derived ? [h('p', { class: 'ok', role: 'status' }, t('Même code PASS et même clé de secours que sur ORIGIN : rien de plus à noter.'))]
          : [h('p', { class: 'degraded', role: 'status' }, t('Ces codes ouvrent votre compte dans cette constellation. Notez-les : ils ne seront plus affichés.')),
            h('dl', {}, row(t('Identifiant'), c.email), row(t('Code PASS'), c.pass), row(t('Jeton de connexion'), c.token), row(t('Clé de secours'), c.card))]),
        h('p', { class: 'muted' }, t('Depuis ici, vous émettez ses Ğ1Billets (Mes Ğ1Billets) et offrez ses portefeuilles (Membres).')),
        h('p', {}, h('a', { href: eco(p, '/constellation') }, t('Ouvrir la caisse'))));
      draw(); result.scrollIntoView?.({ behavior: 'smooth' });
    } catch (e) { K.toast(e.message); ev.target.disabled = false; }
  };
  // L'UPlanet : son nom, sa devise (logo, sigle), son site.
  const ident = p => {
    const l = p.look || {}, name = p.origin ? 'ORIGIN' : l.name || p.name;
    return h('span', { class: 'pl-id' }, l.logo ? h('img', { class: 'pl-logo', src: l.logo, alt: '' }) : null,
      h('span', {}, h('strong', {}, name), name !== p.name && !p.origin ? h('small', { class: 'muted' }, ` (${p.name})`) : null, h('br'),
        h('small', {}, l.symbol ? `${l.symbol} ${l.currency}` : t('Constellation privée')),
        l.site ? [' · ', h('a', { href: l.site, target: '_blank', rel: 'noopener' }, t('site') + ' ↗')] : null));
  };
  // Ce qu'elle fait, dans le partage des rôles : ORIGIN range, Â facture, les autres tiennent une caisse.
  const ROLE = { origin: 'Fichiers, réseau et interface', astro: 'Monnaie de l’infrastructure : partages entre stations, hébergement', till: 'Caisse' };
  // Sous le rôle, qui tient la barre : la confirmation attendue après l'attribution automatique.
  const role = p => h('span', {}, p.role ? t(ROLE[p.role]) : h('span', { class: 'muted' }, t('Pas encore servie')), h('br'),
    p.mine ? h('small', { class: 'ok' }, '⚓ ' + t('vous en êtes Capitaine')) : p.captain ? h('small', { class: 'muted' }, t('tenue par {0}', p.captain)) : null);
  // Ce qu'il reste à faire, chacun avec son geste : c'est la colonne qui dit si tout va bien.
  // Économie de cette UPlanet (Caisse, Coopérative, Île Ğ1) : la même pour toutes, ORIGIN sans `?plane=`.
  const eco = (p, path) => '#' + path + (p.here ? '' : '?plane=' + encodeURIComponent(p.name));
  const todo = p => {
    const out = [], go = (label, href) => out.push(h('a', { class: 'ck-btn pl-todo', href }, t(label)));
    if (!p.running) out.push(h('span', { class: 'pill disabled' }, t('au prochain démarrage')));
    if (p.todo?.includes('captain')) out.push(p.served ? h('button', { type: 'button', onclick: ev => helm(ev, p) }, t('Prendre la barre')) : h('span', { class: 'muted' }, t('sans Capitaine')));
    if (p.todo?.includes('charter')) go('Signer la charte', eco(p, '/constellation'));
    if (p.todo?.includes('oc') && (p.here || p.configurable)) go('Brancher OpenCollective', eco(p, '/coop'));
    if (!out.length && p.served && (p.mine || p.here)) out.push(h('span', { class: 'ok' }, '✓ ' + t('prête')));
    return h('span', { class: 'pl-todos' }, out);
  };
  // Ouvrir son écran (ici : l'Économie ; ailleurs : sa caisse), parrainer une station, et, replié, retirer.
  const actions = p => h('span', { class: 'pl-acts' },
    p.here || p.mine ? h('a', { href: eco(p, '/constellation') }, t('Ouvrir la caisse')) : null,
    p.origin ? null : [' ', sponsor(p), ' ', h('details', { class: 'pl-more' }, h('summary', { 'aria-label': t('Plus d’actions pour « {0} »', p.name) }, '⋯'),
      K.sure(t('Retirer'), async () => {
        try { await K.api('/api/v1/station/planes/remove', { method: 'POST', body: { name: p.name } }); K.toast(t('UPlanet retirée'), 1); draw(); } catch (e) { K.toast(e.message); }
      }, t('Retirer « {0} » de cette station ? Sa base, ses comptes et sa clé restent sur le disque.', p.name)))]);
  const draw = async () => {
    const r = await K.api('/api/v1/station/planes');
    const several = r.planes.length > 1;
    state.replaceChildren(
      // D'abord ce qui empêche de servir les UPlanet ajoutées : le démarrage automatique, un redémarrage en attente.
      ...[service(r.service)].filter(Boolean),
      ...(several && !r.multi_process ? [h('p', { class: 'degraded', role: 'status' }, t('Cette station ne sert pour l\'instant que ORIGIN (astroportd serve). Pour servir aussi les UPlanet ajoutées, lancez « astroportd planes » à la place.'))] : []),
      ...(r.pending.length ? [h('p', { class: 'degraded', role: 'status' }, t('Redémarrez « astroportd planes » pour servir : {0}.', r.pending.join(', ')))] : []),
      ...(r.stopping?.length ? [h('p', { class: 'degraded', role: 'status' }, t('Redémarrez la station pour arrêter : {0}.', r.stopping.join(', ')))] : []), ...[restart(r)].filter(Boolean),
      K.table(t('UPlanet de cette station'), [t('UPlanet'), t('Rôle'), t('Comptes'), t('À faire'), ''],
        r.planes.map(p => [ident(p), role(p), p.accounts ?? '—', todo(p), actions(p)])));
  };

  // ── Rejoindre (le geste courant), puis fonder (rare, replié) ──
  const add = async (body, out, btn, reset) => {
    btn.disabled = true;
    try {
      const r = await K.api('/api/v1/station/planes', { method: 'POST', body });
      K.toast(r.from ? t('UPlanet « {0} » ajoutée : offre de {1}', r.name, r.from) : t('UPlanet « {0} » ajoutée', r.name), 1);
      const created = r.created_key ? h('div', {}, h('p', { class: 'degraded' }, t('Voici la swarm.key de cette constellation : donnez-la, par un canal sûr, à chaque station qui doit la rejoindre. Sans elle personne n\'y entre.')),
        h('textarea', { rows: 4, readOnly: true, 'aria-label': 'swarm.key', onfocus: ev2 => ev2.target.select() }, r.created_key)) : null;
      const sv = r.service?.state, note = sv === 'switched' ? [h('p', { class: 'ok' }, t('Le démarrage automatique lance maintenant toutes les constellations : redémarrez la station pour servir la nouvelle.'))]
        : sv === 'error' ? [h('p', { class: 'err', role: 'alert' }, t('Démarrage automatique non mis à jour : {0}', r.service.error))] : [];
      out.replaceChildren(h('p', { class: 'ok', role: 'status' }, r.created_key ? t('UPlanet fondée. Redémarrez la station pour la servir.') : t('Ajoutée. Au redémarrage, vous en devenez Capitaine, avec le même PASS.')),
        ...note, ...(created ? [created] : []), h('p', { class: 'muted' }, t('Clé enregistrée dans {0}', r.swarm_key_path)));
      reset(); draw();
    } catch (e) { K.toast(e.message); } finally { btn.disabled = false; }
  };
  const nameInput = label => h('input', { placeholder: 'astro', 'aria-label': label, required: true, maxlength: 32, pattern: '[a-z0-9]([a-z0-9\\-]*[a-z0-9])?', autocomplete: 'off', spellcheck: false });
  const jName = nameInput(t('Nom de l’UPlanet sur cette station')), key = h('textarea', { id: 'pl-key', rows: 3, required: true, placeholder: 'astro-join:v1|https://…', 'aria-label': t('Jeton de parrainage ou swarm.key reçu'), spellcheck: false });
  const jOut = h('div', {}), jBtn = h('button', {}, t('Rejoindre'));
  const joinForm = h('form', { class: 'card', onsubmit: ev => { ev.preventDefault(); add({ name: jName.value.trim(), swarm_key: key.value }, jOut, jBtn, () => { jName.value = ''; key.value = ''; }); } },
    h('h3', {}, t('Rejoindre une UPlanet')),
    h('p', { class: 'muted' }, t('On rejoint une UPlanet sur invitation : son Capitaine vous envoie un jeton de parrainage. Au redémarrage, vous en devenez Capitaine, avec le même PASS.')),
    h('p', {}, h('label', { for: 'pl-key' }, t('Jeton reçu')), key),
    h('p', {}, h('label', {}, t('Nom'), ' ', jName), h('small', { class: 'muted' }, ' ' + t('lettres minuscules, chiffres et tirets'))),
    h('p', {}, jBtn), jOut);
  const fName = nameInput(t('Nom de l’UPlanet à fonder')), fOut = h('div', {}), fBtn = h('button', {}, t('Fonder'));
  const foundForm = h('details', { class: 'card pl-found' }, h('summary', {}, h('strong', {}, t('Fonder une UPlanet')), ' · ', h('small', { class: 'muted' }, t('une coopérative neuve'))),
    h('form', { onsubmit: ev => { ev.preventDefault(); add({ name: fName.value.trim() }, fOut, fBtn, () => { fName.value = ''; }); } },
      h('p', { class: 'muted' }, t('Rare : la station crée la clé de réseau d’une nouvelle coopérative, et vous en êtes la marraine. Gardez cette clé hors ligne : qui l’a entre dans la coopérative.')),
      h('p', {}, h('label', {}, t('Nom'), ' ', fName), ' ', fBtn), fOut));

  root.replaceChildren(h('h2', {}, t('Mes UPlanet')),
    h('p', { class: 'muted' }, t('ORIGIN tient les fichiers, le réseau et l’interface de tous. Chaque UPlanet ajoutée n’apporte qu’une monnaie, ses comptes et un salon : Â ouvre en plus le partage de services entre stations et peut encaisser l’hébergement.')),
    h('div', { class: 'grid' }, h('section', { class: 'card wide' }, state, result)),
    h('div', { class: 'grid pl-two' }, joinForm, await candidacy().catch(() => null)), foundForm);
  try { await draw(); } catch (e) { state.replaceChildren(h('p', { class: 'err', role: 'alert' }, e.message)); }
}
