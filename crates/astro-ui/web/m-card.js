'use strict';
// Fiche d'un contact, affichée et modifiée au même endroit. Pour « Ma fiche », le profil Nostr et la fiche chiffrée sont réunis : un seul
// formulaire, les champs publics partent aussi sur Nostr, les champs privés (téléphones, adresses, anniversaire, notes) restent dans la fiche.

const KINDS = [['mobile', 'Mobile'], ['work', 'Travail'], ['home', 'Maison'], ['other', 'Autre']];
const copy = o => JSON.parse(JSON.stringify(o));

// Photo de la fiche : envoyer une image (réduite ici à 256 px), prendre l'un des visages reconnus de la personne, ou la retirer.
async function photoEditor(K, box, path, onSaved) {
  const { h, t, api, toast } = K;
  if (!box.hidden) { box.hidden = true; return; }
  box.hidden = false;
  const save = async uri => { try { await api('/api/v1/book/photo', { method: 'POST', body: { path, uri } }); toast(uri ? t('Photo enregistrée') : t('Photo retirée'), 1); onSaved(path, true); } catch (e) { toast(e.message); } };
  const file = h('input', { type: 'file', accept: 'image/*', hidden: true, onchange: async () => {
    const f = file.files[0]; if (!f) return;
    try {
      const bmp = await createImageBitmap(f), k = Math.min(1, 256 / Math.max(bmp.width, bmp.height)), c = document.createElement('canvas');
      c.width = Math.max(1, Math.round(bmp.width * k)); c.height = Math.max(1, Math.round(bmp.height * k)); c.getContext('2d').drawImage(bmp, 0, 0, c.width, c.height);
      save(c.toDataURL('image/jpeg', .85));
    } catch (e) { toast(t('Image illisible')); }
    file.value = '';
  } });
  const faces = h('div', { class: 'ab-faces' }, h('span', { class: 'muted' }, t('Visages reconnus…')));
  box.replaceChildren(h('p', {}, h('button', { type: 'button', onclick: () => file.click() }, t('Envoyer une image')), ' ', h('button', { type: 'button', class: 'ghost danger', onclick: () => save(null) }, t('Retirer la photo')), file), faces);
  try {
    const ids = (await api('/api/v1/book/photo-choices?path=' + encodeURIComponent(path))).faces;
    if (!ids.length) { faces.replaceChildren(h('span', { class: 'muted' }, t('Aucun visage reconnu pour cette personne : envoyez une image.'))); return; }
    const th = (await api('/api/v1/faces/thumbs', { method: 'POST', body: { ids, size: 128 } })).thumbs;
    faces.replaceChildren(h('span', { class: 'muted' }, t('Choisir parmi ses visages :')), ' ', ...ids.filter(i => th[i]).map(i => h('button', { type: 'button', class: 'ab-face', 'aria-label': t('Utiliser ce visage'), onclick: () => save(th[i]) }, h('img', { src: th[i], alt: '', width: 56, height: 56 }))));
  } catch (e) { faces.replaceChildren(h('span', { class: 'muted' }, e.message)); }
}

export default async function card(K, { path, me, blank, groups, onSaved, onClose }) {
  const { h, t } = K, api = K.api;
  const d = blank ? { fields: { name: '', phones: [], emails: [], addresses: [], urls: [], groups: [] }, me: false, path: null, diff: null } : await api(me ? '/api/v1/book/me' : '/api/v1/book/card?path=' + encodeURIComponent(path));
  const embedded = (path, name) => {
    const av = h('span', { class: 'ab-av' }, (name || '?')[0].toUpperCase());
    if (path) api('/api/v1/book/photo?path=' + encodeURIComponent(path)).then(r => { if (r.uri) av.replaceChildren(h('img', { src: r.uri, alt: '', width: 64, height: 64, class: 'ab-photo' })); }, () => {});
    return av;
  };
  const f = copy(d.fields), isMe = !!d.me, pub = isMe || !!d.pubkey;
  const box = h('form', { class: 'ab-card', onsubmit: async ev => { ev.preventDefault(); await save(); } });
  const text = (key, label, opts = {}) => {
    const i = h(opts.area ? 'textarea' : 'input', { id: 'f-' + key, value: f[key] || '', rows: opts.area ? 3 : null, maxlength: opts.max || 200, autocomplete: 'off', ...(opts.area ? {} : { type: opts.type || 'text' }), placeholder: opts.ph || '', oninput: () => { f[key] = i.value; } });
    if (opts.area) i.textContent = f[key] || '';
    return h('div', { class: 'ab-f' }, h('label', { for: 'f-' + key }, label, opts.public && pub ? h('small', { class: 'pill ok' }, t('public')) : null), i);
  };
  // Listes : téléphones, emails (type + valeur), sites, adresses.
  const typedList = (key, label, ph, type) => {
    const wrap = h('div', { class: 'ab-f' }, h('label', {}, label)), list = h('div', {});
    const draw = () => {
      list.replaceChildren(...f[key].map((x, i) => h('div', { class: 'ab-row' },
        h('select', { 'aria-label': t('Type'), onchange: ev => { x.kind = ev.target.value; } }, KINDS.map(([v, l]) => h('option', { value: v, selected: x.kind === v }, t(l)))),
        h('input', { value: x.value, type, placeholder: ph, 'aria-label': label, maxlength: 120, oninput: ev => { x.value = ev.target.value; } }),
        h('button', { type: 'button', class: 'ghost', 'aria-label': t('Retirer'), onclick: () => { f[key].splice(i, 1); draw(); } }, '×'))));
    };
    draw();
    wrap.append(list, h('button', { type: 'button', class: 'ghost', onclick: () => { f[key].push({ kind: 'mobile', value: '' }); draw(); const ins = list.querySelectorAll('input'); ins[ins.length - 1]?.focus(); } }, '+ ' + label.toLowerCase()));
    return wrap;
  };
  const urls = () => {
    const wrap = h('div', { class: 'ab-f' }, h('label', {}, t('Sites web'), pub ? h('small', { class: 'pill ok' }, t('le premier est public')) : null)), list = h('div', {});
    const draw = () => list.replaceChildren(...f.urls.map((u, i) => h('div', { class: 'ab-row' }, h('input', { value: u, type: 'url', 'aria-label': t('Site web'), maxlength: 256, oninput: ev => { f.urls[i] = ev.target.value; } }), h('button', { type: 'button', class: 'ghost', 'aria-label': t('Retirer'), onclick: () => { f.urls.splice(i, 1); draw(); } }, '×'))));
    draw(); wrap.append(list, h('button', { type: 'button', class: 'ghost', onclick: () => { f.urls.push(''); draw(); } }, '+ ' + t('site')));
    return wrap;
  };
  const addresses = () => {
    const wrap = h('div', { class: 'ab-f' }, h('label', {}, t('Adresses'))), list = h('div', {});
    const draw = () => list.replaceChildren(...f.addresses.map((a, i) => h('div', { class: 'ab-addr' },
      h('select', { 'aria-label': t('Type'), onchange: ev => { a.kind = ev.target.value; } }, KINDS.filter(k => k[0] !== 'mobile').map(([v, l]) => h('option', { value: v, selected: a.kind === v }, t(l)))),
      ...[['street', 'Rue'], ['code', 'Code postal'], ['city', 'Ville'], ['country', 'Pays']].map(([k, l]) => h('input', { value: a[k] || '', placeholder: t(l), 'aria-label': t(l), maxlength: 120, oninput: ev => { a[k] = ev.target.value; } })),
      h('button', { type: 'button', class: 'ghost', 'aria-label': t('Retirer'), onclick: () => { f.addresses.splice(i, 1); draw(); } }, '×'))));
    draw(); wrap.append(list, h('button', { type: 'button', class: 'ghost', onclick: () => { f.addresses.push({ kind: 'home' }); draw(); } }, '+ ' + t('adresse')));
    return wrap;
  };
  const groupsEditor = () => {
    const wrap = h('div', { class: 'ab-f' }, h('label', { for: 'f-group' }, t('Groupes'))), chips = h('span', {}), inp = h('input', { id: 'f-group', placeholder: t('Ajouter un groupe'), maxlength: 40, autocomplete: 'off' });
    const draw = () => chips.replaceChildren(...f.groups.map((g, i) => h('button', { type: 'button', class: 'chip', title: t('Retirer'), onclick: () => { f.groups.splice(i, 1); draw(); } }, g + ' ×')));
    const add = () => { const v = inp.value.trim(); if (v && !f.groups.includes(v)) f.groups.push(v); inp.value = ''; draw(); };
    inp.onkeydown = ev => { if (ev.key === 'Enter') { ev.preventDefault(); add(); } }; inp.onchange = add;
    inp.setAttribute('list', 'ab-groups'); // `list` est en lecture seule côté DOM
    draw(); wrap.append(chips, h('datalist', { id: 'ab-groups' }, groups.map(g => h('option', { value: g }))), inp);
    return wrap;
  };

  // En-tête : qui est-ce, lien avec un MULTIPASS, visages.
  const pic = h('div', { class: 'ab-picker', hidden: true });
  // Son cercle (privé), réglable d'ici : la même réglette que dans Mes cercles et au moment de payer.
  const circle = h('p', { class: 'ab-circle' });
  if (!isMe && d.pubkey) K.api(`/api/v1/me/meet/${d.pubkey}`).then(v => v.level && K.mod('m-circles.js').then(m => circle.replaceChildren(h('span', { class: 'muted' }, t('Son cercle, connu de vous seul :')), ' ',
    m.levelSelect(K, { ...v, label: f.name }, lv => K.api('/api/v1/me/circles', { method: 'POST', body: { hex: d.pubkey, level: lv } }).then(() => K.toast(t('Cercle enregistré'), 1), e => K.toast(e.message)))))).catch(() => {});
  const chatKey = isMe ? null : ((d.keys || []).find(k => !k.plane || k.plane === d.plane)?.hex || d.pubkey || null); // une personne = une conversation
  const head = h('div', { class: 'ab-head' }, h('button', { type: 'button', class: 'ghost ab-back', onclick: onClose }, '← ' + t('Proches')),
    h('div', { class: 'ab-pic' }, f.picture ? h('img', { src: f.picture, alt: '', width: 64, height: 64, referrerpolicy: 'no-referrer' }) : embedded(d.path, f.name), !isMe && d.path ? h('button', { type: 'button', class: 'ghost', onclick: () => photoEditor(K, pic, d.path, onSaved) }, t('Photo…')) : null),
    h('div', {}, h('h3', {}, f.name || t('Nouvelle fiche'), isMe ? h('span', { class: 'pill ok' }, t('Moi')) : null),
      isMe ? h('p', { class: 'muted' }, t('Votre profil Nostr et votre fiche sont réunis : ce que vous changez ici est publié (champs « public ») et enregistré dans votre fiche chiffrée (tout le reste, qui ne quitte jamais votre uCloud).'))
        : d.pubkey ? [
          // Visio : une personne reliée à un MULTIPASS s'appelle d'ici (la sonnerie ne passe que si elle vous suit aussi).
          h('p', { class: 'ck-acts' }, chatKey ? h('a', { class: 'btn', href: '#/chat?peer=' + chatKey }, '💬 ' + t('Écrire')) : null, h('button', { type: 'button', class: 'ghost', onclick: () => K.mod('m-call.js').then(m => m.call(K, d.pubkey, f.name), e => K.toast(e.message)) }, '📹 ' + t('Appeler')),
            // La fiche est le pivot de la personne : payer, lire ce qu'elle écrit, la ranger, sans chercher ailleurs.
            h('button', { type: 'button', class: 'ghost', onclick: async () => (await K.mod('m-credit.js')).default(K, { mode: 'member', to: d.pubkey, label: f.name }) }, '💸 ' + t('Payer')),
            h('a', { class: 'btn ghost', href: '#/write?tab=friends&who=' + d.pubkey }, '📰 ' + t('Ses articles'))), circle] : [
          // Carnet importé d'un téléphone : la fiche du titulaire y est souvent, avec ses coordonnées. Elle devient « Ma fiche ».
          // Pas encore de MULTIPASS : le lien qui lui ouvre le sien, avec les photos où elle figure (m-invite.js).
          d.path ? h('p', { class: 'ck-acts' }, h('a', { class: 'btn', href: '#/inviter?c=' + encodeURIComponent(d.path) }, '💌 ' + (d.faces ? t('Envoyer ses photos') : t('Inviter'))), h('button', { type: 'button', class: 'ghost', onclick: async ev => {
            if (!confirm(t('Cette fiche est la vôtre ? Elle devient « Ma fiche », et votre fiche actuelle y est réunie.'))) return;
            ev.target.disabled = true;
            try { await api('/api/v1/book/me/choose', { method: 'POST', body: { path: d.path } }); K.toast(t('C\'est désormais « Ma fiche »'), 1); onSaved(d.path, true); } catch (e) { K.toast(e.message); ev.target.disabled = false; }
          } }, '🙋 ' + t('C\'est moi')), ' ', K.tip(t('Votre carnet vient d\'un téléphone ? Votre propre fiche y est sûrement : désignez-la, ses coordonnées rejoignent votre profil sans rien perdre. Les téléphones et adresses restent privés.'))) : null]));

  // Comparaison avec le profil Nostr de la personne : on prend chaque valeur, une par une.
  const compare = () => {
    if (isMe || !d.diff) return null;
    const rows = d.diff.filter(r => r.theirs || r.mine);
    return h('section', { class: 'ab-diff' }, h('h4', {}, t('Son profil Nostr')), h('p', { class: 'muted' }, t('Ce que la personne publie, comparé à votre fiche : prenez les valeurs que vous voulez, une par une.')),
      h('table', {}, h('thead', {}, h('tr', {}, [t('Champ'), t('Votre fiche'), t('Son profil'), ''].map(x => h('th', { scope: 'col' }, x)))),
        h('tbody', {}, rows.map(r => h('tr', {}, h('td', {}, t(r.label)), h('td', {}, r.mine || '—'), h('td', {}, r.theirs || '—'),
          h('td', {}, r.same ? h('span', { class: 'pill ok' }, '✓') : r.can_take ? h('button', { type: 'button', class: 'ghost', onclick: async ev => { ev.target.disabled = true; try { await api('/api/v1/book/take', { method: 'POST', body: { path: d.path, keys: [r.key] } }); K.toast(t('Valeur prise'), 1); onSaved(d.path, true); } catch (e) { K.toast(e.message); ev.target.disabled = false; } } }, t('Prendre')) : null))))));
  };

  // Relier à un MULTIPASS (fiche d'un autre).
  const target = h('input', { placeholder: t('email du MULTIPASS ou npub…'), 'aria-label': t('email du MULTIPASS ou npub…'), autocomplete: 'off' });
  const link = isMe ? null : h('div', { class: 'ab-f' }, h('label', {}, t('Lien avec un MULTIPASS')), h('div', { class: 'ab-row' }, target,
    // Par email, la station cherche aussi chez ses stations sœurs : quelques secondes, dites pendant l'attente.
    h('button', { type: 'button', class: 'ghost', onclick: async ev => {
      const b = ev.currentTarget, v = target.value.trim(); b.disabled = true; if (v.includes('@')) b.textContent = t('Recherche dans les stations sœurs…');
      try { await api('/api/v1/contacts/link', { method: 'POST', body: { path: d.path, target: v } }); K.toast(t('Fiche reliée'), 1); onSaved(d.path, true); } catch (e) { K.toast(e.message); } finally { b.disabled = false; b.textContent = t('Relier'); }
    } }, t('Relier')),
    d.pubkey && d.via === 'vcard' ? h('button', { type: 'button', class: 'ghost', onclick: async () => { try { await api('/api/v1/contacts/link', { method: 'POST', body: { path: d.path, target: null } }); K.toast(t('Fiche déliée'), 1); onSaved(d.path, true); } catch (e) { K.toast(e.message); } } }, t('Délier')) : null),
    h('p', { class: 'muted' }, t('Si vous vous suivez l\'un l\'autre, ses photos où elle est seule avec vous lui seront envoyées ; une photo de groupe attend votre accord.')));

  const keys = null; // « Écrire » est dans l'en-tête, à côté de « Appeler »

  async function save() {
    if (!f.name?.trim()) { K.toast(t('Un nom est nécessaire')); return; }
    const body = copy(f);
    body.phones = body.phones.filter(x => x.value.trim()); body.emails = body.emails.filter(x => x.value.trim()); body.urls = body.urls.filter(x => x.trim());
    body.addresses = body.addresses.filter(a => ['street', 'code', 'city', 'country'].some(k => (a[k] || '').trim()));
    try {
      const r = isMe ? await api('/api/v1/book/me', { method: 'POST', body }) : await api('/api/v1/book/card', { method: 'POST', body: { path: d.path || null, fields: body } });
      K.toast(isMe ? t('Profil publié et fiche enregistrée') : t('Fiche enregistrée'), 1);
      onSaved(r.path || d.path, true);
    } catch (e) { K.toast(e.message); }
  }
  const remove = isMe || !d.path ? null : h('button', { type: 'button', class: 'ghost danger', onclick: async () => {
    if (!confirm(t('Supprimer la fiche de {0} ?', f.name))) return;
    try { await api('/api/v1/book/delete', { method: 'POST', body: { path: d.path } }); K.toast(t('Fiche supprimée'), 1); onSaved(null, true); } catch (e) { K.toast(e.message); }
  } }, t('Supprimer'));

  // Ses visages, reliés à la fiche par son UID : un clic montre la photo d'origine, le visage entouré.
  const seen = !blank && d.faces ? h('section', { class: 'ab-seen' }, h('h4', {}, t('Ses visages ({0})', d.faces)), h('div', { class: 'ab-faces' }, h('span', { class: 'muted' }, t('Chargement…')))) : null;
  if (seen) (async () => {
    const r = await api('/api/v1/book/photo-choices?path=' + encodeURIComponent(d.path)), th = (await api('/api/v1/faces/thumbs', { method: 'POST', body: { ids: r.photos.map(p => p.id), size: 96 } })).thumbs, fr = await K.mod('m-framed.js');
    seen.lastChild.replaceChildren(...r.photos.map(p => h('button', { type: 'button', class: 'ab-face', title: t('Voir la photo'), onclick: () => fr.showFace(K, p, f.name + ' · ' + p.path, r.photos) }, h('img', { src: th[p.id] || '', alt: '', width: 56, height: 56 }))),
      ...(r.total > r.photos.length ? [h('a', { href: '#/people/tri' }, t('et {0} autre(s) sur la table de tri', r.total - r.photos.length))] : []));
  })().catch(e => seen.lastChild.replaceChildren(h('span', { class: 'muted' }, e.message)));
  // Ce qui vous relie, en trois liens distincts (audit, Proches) : nommer un visage ne partage rien ; relier un MULTIPASS permet
  // d'écrire et d'appeler ; le partage de photos demande en plus que vous vous suiviez l'un l'autre.
  const ties = isMe || blank ? null : h('section', { class: 'ab-ties' }, h('h4', {}, t('Ce qui vous relie')), h('ul', {},
    h('li', {}, '👤 ', d.faces ? t('{0} visage(s) nommé(s) à son nom', d.faces) : t('Aucun visage nommé à son nom'), ' · ', h('small', { class: 'muted' }, t('nommer un visage ne partage rien'))),
    h('li', {}, '🔗 ', d.pubkey ? (d.hosted_here ? t('Reliée à un MULTIPASS de la station') : t('Reliée à une clé Nostr')) : t('Pas encore reliée à un MULTIPASS'), ' · ', h('small', { class: 'muted' }, d.pubkey ? t('vous pouvez lui écrire et l’appeler') : t('reliez-la plus bas pour lui écrire et l’appeler'))),
    h('li', {}, '📤 ', d.pubkey ? t('Ses photos où elle est seule avec vous lui sont envoyées si vous vous suivez l’un l’autre ; une photo de groupe attend votre accord.') : t('Rien ne lui est envoyé tant qu’elle n’est pas reliée.'))));
  // Ses photos (souvenirs) : celles où son visage est nommé, réunies ici plutôt que sur une page à part.
  const album = isMe || blank || !f.name ? null : h('section', { class: 'ab-seen ab-album' }, h('h4', {}, '📸 ', t('Ses photos')), h('p', { class: 'muted' }, t('Chargement…')));
  if (album) api('/api/v1/ucloud/person?name=' + encodeURIComponent(f.name) + (d.uid ? '&uid=' + encodeURIComponent(d.uid) : '')).then(r => {
    if (!r.photos) return album.replaceChildren(album.firstChild, h('p', { class: 'muted' }, t('Aucune photo où son visage est nommé.'), ' ', h('a', { href: '#/people/tri' }, t('Trier les visages'))));
    const g = h('div', { class: 'photos ab-photos' }); K.tiles(g, [], r.items.slice(0, 8));
    const day = x => new Date(x * 1000).toLocaleDateString(K.lang, { month: 'short', year: 'numeric', timeZone: 'UTC' });
    album.replaceChildren(album.firstChild, h('p', { class: 'muted' }, t('{0} photo(s), de {1} à {2}', r.photos, day(r.first), day(r.last)), r.trips.length ? ' · ' + t('{0} voyage(s) ensemble', r.trips.length) : ''), g,
      h('p', { class: 'ck-acts' }, h('a', { class: 'btn ghost', href: '#/person?n=' + encodeURIComponent(f.name) + (d.uid ? '&uid=' + encodeURIComponent(d.uid) : '') }, t('Ses souvenirs')), h('a', { class: 'btn ghost', href: '#/find?q=' + encodeURIComponent(f.name) }, t('Toutes ses photos'))));
  }, e => album.lastChild.replaceChildren(e.message));
  // Fichiers échangés avec cette personne, et ce qu'elle peut faire chez vous : la fiche montre le lien, pas seulement l'adresse.
  const ex = !isMe && d.pubkey ? h('section', { class: 'ab-seen ab-ex' }, h('h4', {}, '📎 ', t('Fichiers échangés')), h('p', { class: 'muted' }, t('Chargement…'))) : null;
  if (ex) api('/api/v1/ucloud/exchanges?hex=' + d.pubkey).then(r => {
    const DOORS = [['chat', '💬', 'écrire'], ['call', '📹', 'vous appeler'], ['files', '📎', 'vous envoyer des fichiers']];
    const doors = r.doors ? h('p', { class: 'ab-doors' }, t('Chez vous, selon son cercle :'), ' ', DOORS.map(([k, i, l]) => h('span', { class: 'pill ' + (r.doors[k] ? 'ok' : 'muted'), title: r.doors[k] ? t('porte ouverte') : t('porte fermée') }, (r.doors[k] ? '✓ ' : '✗ ') + i + ' ' + t(l)))) : null;
    const day = K.when;
    const list = (rows, label, item) => rows.length ? h('details', { open: rows.length <= 5 }, h('summary', {}, t(label, rows.length)), h('ul', { class: 'files' }, rows.slice(0, 30).map(item))) : null;
    const got = list(r.received, '{0} reçu(s) de sa part', x => h('li', {}, h('a', { href: '#/cloud?p=' + encodeURIComponent(x.dir) }, x.name), ' ', h('span', { class: 'muted' }, day(x.at))));
    const gave = list(r.sent, '{0} envoyé(s) par vous', x => h('li', {}, x.name, ' ', h('span', { class: 'muted' }, day(x.at), ' · ', x.via === 'maillage' ? t('confié à sa station') : t('déposé'))));
    ex.replaceChildren(...[ex.firstChild, doors, got, gave, got || gave ? null : h('p', { class: 'muted' }, t('Aucun fichier échangé pour l\'instant. Pour lui en envoyer : Fichiers, cochez, puis « Envoyer à des proches ».'))].filter(Boolean));
  }, e => ex.lastChild.replaceChildren(e.message));
  box.append(...[head, pic, ties, album, seen, ex, compare()].filter(Boolean), // append() écrirait « null » pour une partie absente
    h('fieldset', {}, h('legend', {}, t('Identité')), text('name', t('Nom affiché'), { public: true, max: 80 }), h('div', { class: 'ab-2' }, text('given', t('Prénom'), { max: 60 }), text('family', t('Nom de famille'), { max: 60 })), h('div', { class: 'ab-2' }, text('org', t('Société'), { max: 80 }), text('title', t('Fonction'), { max: 80 })), text('birthday', t('Anniversaire'), { type: 'date', max: 12 })),
    h('fieldset', {}, h('legend', {}, t('Joindre')), typedList('phones', t('Téléphones'), '+33 6 12 34 56 78', 'tel'), typedList('emails', t('Emails'), 'nom@exemple.org', 'email'), addresses(), urls(), link, keys),
    h('fieldset', {}, h('legend', {}, pub ? t('Profil public (Nostr)') : t('À propos')), text('about', t('Présentation'), { area: true, max: 500, public: true }), text('picture', t('Image (https)'), { type: 'url', max: 256, public: true }), text('nip05', t('Adresse vérifiée (nom@domaine)'), { ph: 'nom@domaine.org', max: 100, public: true }), text('lud16', t('Adresse Lightning'), { ph: 'nom@domaine.org', max: 100, public: true })),
    h('fieldset', {}, h('legend', {}, t('Classement et notes privées')), groupsEditor(), text('note', t('Notes (privées)'), { area: true, max: 2000 })),
    h('div', { class: 'ab-actions' }, h('button', {}, isMe ? t('Publier et enregistrer') : t('Enregistrer')), remove));
  return box;
}
