'use strict';
// Plans de la station (ORIGIN et UPlanet privées) : voir, fonder (la station crée sa clé), rejoindre avec un jeton de parrainage (ou
// la swarm.key) ; parrainer une station dans une UPlanet ẐEN ; se dire candidate (annoncé dans la balise). Rien n'est jamais supprimé : retirer un plan ne touche ni à sa base, ni à ses comptes, ni à sa clé.
export default async function planes(root, K) {
  const { h, t } = K;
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
  // ORIGIN et ẐEN : garder les deux, ou ẐEN seul (refusé si ORIGIN héberge des MULTIPASS).
  const origin = r => {
    if (!r.planes.some(p => !p.origin) && !r.origin_paused) return null;
    // Seule une UPlanet qui héberge les fichiers des membres (Â) peut reprendre l'adresse d'ORIGIN ; une caisse, jamais.
    const zen = r.planes.filter(p => !p.origin && p.look?.storage), heir = zen.length > 1 ? h('select', { 'aria-label': t('Reprend l\'adresse') }, zen.map(p => h('option', {}, p.name))) : null;
    const go = (action, ok) => async () => {
      try { const x = await K.api('/api/v1/station/planes/origin', { method: 'POST', body: { action, heir: heir?.value || zen[0]?.name } }); K.toast(ok, 1); if (x.service?.state === 'error') K.toast(x.service.error); draw(); } catch (e) { K.toast(e.message); }
    };
    if (r.origin_paused) return h('div', { class: 'card' }, h('h3', {}, t('ORIGIN en pause')),
      h('p', {}, t('La station ne sert que ẐEN ; ORIGIN est gardé.')),
      h('p', {}, K.sure(t('Remettre ORIGIN'), go('restore', t('ORIGIN reviendra au prochain démarrage')), t('ORIGIN sera de nouveau servi au prochain démarrage.'))));
    const n = r.origin_members || 0;
    return h('div', { class: 'card' }, h('h3', {}, t('ORIGIN et ẐEN')),
      h('p', {}, h('strong', {}, t('Garder les deux')), ' — ', t('ORIGIN garde les fichiers, les amis et les partages de tous ; chaque UPlanet Ẑen ajoutée tient ses comptes à côté (réglage conseillé).')),
      !zen.length ? h('p', { class: 'muted' }, t('Seule l’UPlanet Â peut remplacer ORIGIN : une caisse n’héberge pas les fichiers des membres.'))
        : [h('p', {}, h('strong', {}, t('Basculer en Â')), ' — ', t('ORIGIN n\'est plus servi (données gardées) ; l’UPlanet Â reprend son adresse.')),
          n ? h('p', { class: 'muted', role: 'status' }, t('Impossible pour l\'instant : ORIGIN héberge {0} MULTIPASS.', n))
            : h('p', {}, heir, ' ', K.sure(t('Basculer en Â'), go('stop', t('Bascule enregistrée : redémarrez la station')), t('ORIGIN ne sera plus servi au prochain démarrage.'))) ]);
  };
  // Après un réglage pris au redémarrage (domaine, HTTPS) : le bouton, ou la commande hors systemd.
  const applied = (x, msg) => result.replaceChildren(h('p', { class: 'ok', role: 'status' }, msg), x.restart
    ? h('p', {}, K.sure(t('Redémarrer la station'), async () => { try { await K.api('/api/v1/station/restart', { method: 'POST' }); K.toast(t('Redémarrage demandé : la page se rechargera au retour de la station.'), 1); back(); } catch (e) { K.toast(e.message); } }, t('La station sera indisponible quelques secondes.')))
    : h('p', {}, t('Puis redémarrez la station sur la machine :'), ' ', h('code', {}, x.restart_command)));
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
    return h('div', { class: 'card' }, h('h3', {}, t('Rejoindre une UPlanet ẐEN')),
      h('p', { class: 'muted' }, t('Cochez pour que votre station apparaisse comme candidate dans l\'essaim et sur la carte. Un Capitaine d\'UPlanet ẐEN pourra vous écrire et vous envoyer un jeton de parrainage.')),
      h('p', {}, h('label', { for: 'pl-cand' }, on, ' ', t('Ma station est candidate pour rejoindre une UPlanet ẐEN'))),
      h('p', {}, h('label', { for: 'pl-cand-note' }, t('Un mot pour les Capitaines (facultatif)'), ' ', note), ' ', h('button', { type: 'button', class: 'ghost', onclick: save }, t('Enregistrer'))));
  };
  // Domaine public d'une constellation (`--public-domain`) : vérifié par le DNS, écrit dans son station.conf.
  const domain = p => {
    const cell = h('span', {}), inp = h('input', { value: p.domain || '', placeholder: p.origin ? 'station.mondomaine.org' : `${p.name}.mondomaine.org`, inputMode: 'url', spellcheck: false, maxlength: 253, 'aria-label': t('Domaine public de « {0} »', p.name) });
    const save = async v => {
      try { const x = await K.api('/api/v1/station/planes/domain', { method: 'POST', body: { name: p.name, domain: v } }); applied(x, x.domain ? t('« {0} » : {1} pointe vers {2}.', p.name, x.domain, x.ips.join(', ')) : t('« {0} » n\'a plus de domaine propre.', p.name)); draw(); } catch (e) { K.toast(e.message); }
    };
    const edit = () => cell.replaceChildren(inp, ' ', h('button', { type: 'button', onclick: () => save(inp.value) }, t('Vérifier et enregistrer')), ...(p.domain ? [' ', h('button', { type: 'button', class: 'ghost', onclick: () => save(null) }, t('Retirer'))] : []));
    cell.append(p.domain ? h('a', { href: `https://${p.domain}/`, target: '_blank', rel: 'noopener' }, p.domain) : h('span', { class: 'muted' }, '—'), ' ', h('button', { type: 'button', class: 'ghost', onclick: edit, 'aria-label': t('Régler le domaine de « {0} »', p.name) }, '✎'));
    return cell;
  };
  // Certificats : la station les obtient elle-même (Let's Encrypt, ports 80/443, tous les domaines ci-dessus), ou un reverse proxy les tient.
  const https = r => {
    const on = !!r.https, mail = h('input', { type: 'email', value: r.https?.email || '', placeholder: t('capitaine@exemple.org (facultatif)'), maxlength: 254, 'aria-label': t('Contact Let\'s Encrypt') });
    const set = async v => { try { const x = await K.api('/api/v1/station/planes/https', { method: 'POST', body: { on: v, email: mail.value } }); applied(x, v ? t('HTTPS par la station : certificats demandés au redémarrage.') : t('HTTPS confié à votre reverse proxy.')); x.warnings.forEach(w => result.append(h('p', { class: 'degraded' }, w))); draw(); } catch (e) { K.toast(e.message); } };
    return h('div', { class: 'card' }, h('h3', {}, t('Certificats HTTPS')),
      h('p', { class: on ? 'ok' : 'muted' }, on ? t('La station obtient et renouvelle seule les certificats de tous les domaines ci-dessus (ports 80 et 443 de la box vers cette machine).') + (r.front_tls ? '' : ' ' + t('Pris en compte au prochain démarrage.')) : t('Chaque constellation écoute en clair sur son port : votre reverse proxy (Nginx Proxy Manager…) tient les certificats.')),
      h('p', {}, h('label', {}, t('Contact Let\'s Encrypt'), ' ', mail)),
      h('p', {}, on ? h('button', { type: 'button', class: 'ghost', onclick: () => set(false) }, t('Confier à mon reverse proxy')) : h('button', { type: 'button', onclick: () => set(true) }, t('La station gère les certificats')), on ? h('button', { type: 'button', class: 'ghost', onclick: () => set(true) }, t('Enregistrer le contact')) : null));
  };
  // Capitaine d'une constellation ajoutée : celui d'ici en prend aussi la barre (même adresse), sans code d'installation.
  const helm = async (ev, p) => {
    ev.target.disabled = true;
    try {
      const c = (await K.api('/api/v1/station/planes/captain', { method: 'POST', body: { name: p.name, lang: document.documentElement.lang?.slice(0, 2) || 'fr' } })).created;
      const row = (k, v) => [h('dt', {}, k), h('dd', {}, h('code', {}, v))];
      result.replaceChildren(h('h3', {}, t('Vous êtes aussi le Capitaine de « {0} »', p.name)),
        h('p', { class: 'degraded', role: 'status' }, t('Ces codes ouvrent votre compte dans cette constellation. Notez-les : ils ne seront plus affichés.')),
        h('dl', {}, row(t('Identifiant'), c.email), row(t('Code PASS'), c.pass), row(t('Jeton de connexion'), c.token), row(t('Clé de secours'), c.card)),
        h('p', { class: 'muted' }, t('Depuis ici, vous émettez ses Ğ1Billets (Mes Ğ1Billets) et offrez ses portefeuilles (Membres).')),
        h('p', {}, h('a', { href: p.domain ? `https://${p.domain}/` : `http://${p.http}/`, target: '_blank', rel: 'noopener' }, t('Ouvrir « {0} »', p.name))));
      draw(); result.scrollIntoView?.({ behavior: 'smooth' });
    } catch (e) { K.toast(e.message); ev.target.disabled = false; }
  };
  // Type d'une UPlanet ajoutée : logo, sigle et monnaie, lien vers son site ; Â (Âstro) héberge les fichiers, les autres sont des caisses.
  const kind = l => h('span', {}, l.logo ? h('img', { class: 'pl-logo', src: l.logo, alt: '' }) : null, `${l.symbol} ${l.currency}`, l.storage ? '' : h('small', { class: 'muted' }, ' · ' + t('caisse')),
    l.site ? [' ', h('a', { href: l.site, target: '_blank', rel: 'noopener' }, t('site') + ' ↗')] : null);
  const captain = p => p.here ? h('small', { class: 'muted' }, t('vous')) : p.captain ? h('small', {}, p.captain)
    : p.served ? h('button', { type: 'button', onclick: ev => helm(ev, p) }, t('Prendre la barre')) : h('span', { class: 'muted' }, '—');
  const draw = async () => {
    const r = await K.api('/api/v1/station/planes');
    state.replaceChildren(
      ...[service(r.service)].filter(Boolean),
      h('p', { class: r.multi_process ? 'ok' : 'muted' }, r.multi_process
        ? t('Cette station sert plusieurs constellations dans un seul processus.')
        : t('Cette station ne sert pour l\'instant que la constellation ORIGIN (astroportd serve). Pour en servir aussi d\'autres, privées, dans le même processus, lancez « astroportd planes » à la place.')),
      K.table(t('Constellations de cette station'), ['Constellation', 'Type', 'Capitaine', 'Domaine public', 'Adresse', 'Base', 'État', ''],
        r.planes.map(p => [h('strong', {}, p.name), p.origin ? 'ORIGIN' : p.look ? kind(p.look) : t('Constellation privée'), captain(p), domain(p), `http://${p.http}`, p.db_exists ? t('créée') : t('pas encore créée'),
          p.running ? K.pill('ok') : h('span', { class: 'pill disabled' }, t('au prochain démarrage')),
          p.origin ? h('small', { class: 'muted' }, t('plan de base')) : h('span', {}, sponsor(p), ' ', K.sure(t('Retirer'), async () => {
            try { await K.api('/api/v1/station/planes/remove', { method: 'POST', body: { name: p.name } }); K.toast(t('Constellation retirée'), 1); draw(); } catch (e) { K.toast(e.message); }
          }, t('Retirer la constellation « {0} » de la configuration ? Sa base, ses comptes et sa clé restent sur le disque.', p.name)))])),
      https(r),
      ...[origin(r), await candidacy()].filter(Boolean),
      ...(r.pending.length ? [h('p', { class: 'degraded', role: 'status' }, t('Redémarrez « astroportd planes » pour servir : {0}.', r.pending.join(', ')))] : []),
      ...(r.stopping?.length ? [h('p', { class: 'degraded', role: 'status' }, t('Redémarrez la station pour arrêter : {0}.', r.stopping.join(', ')))] : []), ...[restart(r)].filter(Boolean));
  };

  // ── Ajouter une constellation ──
  const name = h('input', { placeholder: 'zen1', 'aria-label': t('Nom de la constellation'), required: true, maxlength: 32, pattern: '[a-z0-9]([a-z0-9\\-]*[a-z0-9])?', autocomplete: 'off' });
  const found = h('input', { type: 'radio', name: 'how', id: 'pl-found', checked: true }), join = h('input', { type: 'radio', name: 'how', id: 'pl-join' });
  const key = h('textarea', { rows: 3, placeholder: 'astro-join:v1|https://…   (ou /key/swarm/psk/1.0.0/…)', 'aria-label': t('Jeton de parrainage ou swarm.key reçu'), hidden: true, spellcheck: false });
  join.onchange = found.onchange = () => { key.hidden = !join.checked; };
  const form = h('form', { class: 'card', onsubmit: async ev => {
    ev.preventDefault();
    const body = { name: name.value.trim() };
    if (join.checked) body.swarm_key = key.value;
    try {
      const r = await K.api('/api/v1/station/planes', { method: 'POST', body });
      K.toast(r.from ? t('Constellation « {0} » ajoutée : offre de {1}', r.name, r.from) : t('Constellation « {0} » ajoutée', r.name), 1);
      const created = r.created_key ? h('div', {}, h('p', {}, t('Voici la swarm.key de cette constellation : donnez-la, par un canal sûr, à chaque station qui doit la rejoindre. Sans elle personne n\'y entre.')),
        h('textarea', { rows: 4, readOnly: true, 'aria-label': 'swarm.key', onfocus: ev2 => ev2.target.select() }, r.created_key)) : null;
      const sv = r.service?.state, note = sv === 'switched' ? [h('p', { class: 'ok' }, t('Le démarrage automatique lance maintenant toutes les constellations : redémarrez la station pour servir la nouvelle.'))]
        : sv === 'error' ? [h('p', { class: 'err', role: 'alert' }, t('Démarrage automatique non mis à jour : {0}', r.service.error))] : [];
      result.replaceChildren(h('p', {}, t('Écoute HTTP {0} · libp2p {1} · clé enregistrée dans {2}', r.http, r.p2p, r.swarm_key_path)), ...note, ...(created ? [created] : []));
      name.value = ''; key.value = ''; draw();
    } catch (e) { K.toast(e.message); }
  } },
  h('h3', {}, t('Ajouter une constellation')),
  h('p', {}, h('label', {}, t('Nom'), ' ', name), h('small', { class: 'muted' }, ' ' + t('lettres minuscules, chiffres et tirets'))),
  h('p', {}, h('label', { class: 'pl-opt' }, found, ' ' + t('Fonder une constellation neuve : la station crée sa clé de réseau privé')), h('br'), h('label', { class: 'pl-opt' }, join, ' ' + t('Rejoindre une constellation existante : coller le jeton de parrainage (ou la swarm.key) reçu d\'un Capitaine'))),
  key, h('p', {}, h('button', {}, t('Ajouter'))));

  root.replaceChildren(h('h2', {}, t('Constellations')),
    h('div', { class: 'grid' }, h('section', { class: 'card wide' }, state, form, result)));
  try { await draw(); } catch (e) { state.replaceChildren(h('p', { class: 'err', role: 'alert' }, e.message)); }
}
