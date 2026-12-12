'use strict';
// Sources : remplir son uCloud depuis un AUTRE serveur WebDAV (Nextcloud, ownCloud, une autre station). On parcourt le serveur
// et on coche les dossiers à reprendre ; on compte d'abord (rien n'est copié), puis on copie. La copie tourne en arrière-plan
// et se rejoue sans rien écraser ni dupliquer. Les fichiers arrivent tels quels sous le dossier de dépôt, sans tri.

const KINDS = [['images', 'Images'], ['music', 'Musique'], ['videos', 'Vidéos'], ['documents', 'Documents'], ['archives', 'Archives']];
const STATE = { running: 'En cours', done: 'Terminée', failed: 'Échec' };

export default async function sources(root, K, tabs) {
  const { h, t, bytes, when } = K;
  const call = (path, body) => K.api('/api/v1/pull' + path, body === undefined ? undefined : { method: 'POST', body });
  const list = h('div', { class: 'grid' });
  // L'explorateur d'une source enregistrée vit hors des cartes : leur mise à jour pendant une copie ne le referme pas.
  const editor = h('div');
  let timer = false;

  // Explorateur : un dossier à la fois (fil d'Ariane, sous-dossiers à ouvrir ou à cocher). `read(path)` rend
  // `{ dirs, files, bytes, capped }` ; `picked` : chemins déjà cochés ; `rootName` : nom montré pour la racine.
  const explorer = (read, picked, rootName) => {
    const sel = new Set(picked), box = h('div', { class: 'src-ex', role: 'group', 'aria-label': t('Dossiers du serveur') });
    const chosen = h('p', { class: 'muted', 'aria-live': 'polite' });
    const show = () => chosen.replaceChildren(sel.size ? t('Dossiers cochés ({0}) : {1}', sel.size, [...sel].sort().join(' · ')) : t('Aucun dossier coché : tout « {0} » sera repris.', rootName));
    const open = async path => {
      box.replaceChildren(h('p', { class: 'muted' }, t('Lecture du dossier…')));
      try {
        const r = await read(path), segs = path ? path.split('/') : [];
        const go = (label, to) => h('button', { type: 'button', class: 'link', onclick: () => open(to) }, label);
        const crumbs = h('p', { class: 'crumbs' }, go('🏠 ' + rootName, ''), ...segs.flatMap((s, i) => [' / ', go(s, segs.slice(0, i + 1).join('/'))]));
        const rows = r.dirs.map(d => {
          const p = path ? `${path}/${d}` : d;
          const cb = h('input', { type: 'checkbox', checked: sel.has(p), 'aria-label': t('Reprendre « {0} »', d), onchange: ev => { if (ev.target.checked) sel.add(p); else sel.delete(p); show(); } });
          return h('li', {}, cb, h('button', { type: 'button', class: 'link', title: t('Ouvrir'), onclick: () => open(p) }, `📁 ${d}`), h('span', { class: 'muted' }, '›'));
        });
        box.replaceChildren(...[crumbs,
          rows.length ? h('ul', { class: 'files' }, rows) : h('p', { class: 'muted' }, t('Aucun sous-dossier ici.')),
          h('p', { class: 'muted' }, t('{0} fichier(s) directement dans ce dossier ({1}).', r.files, bytes(r.bytes))),
          r.capped ? h('p', { class: 'muted' }, t('Liste raccourcie : ce dossier a trop de sous-dossiers.')) : null].filter(Boolean));
      } catch (e) { box.replaceChildren(h('p', { class: 'err', role: 'alert' }, e.message)); }
    };
    show();
    return { el: h('div', {}, h('p', { class: 'muted' }, t('Ouvrez un dossier en touchant son nom ; cochez ceux à reprendre (leurs sous-dossiers viennent avec).')), box, chosen), open, picked: () => [...sel] };
  };

  // ── Ajouter : 1. se connecter, 2. choisir les dossiers, 3. où et quoi déposer ──
  let ex = null;
  const hint2 = () => [h('h3', {}, t('2. Choisir les dossiers')), h('p', { class: 'muted' }, t('Touchez « Parcourir le serveur » pour cocher des dossiers. Sans choix, tout le serveur est repris.'))];
  const step2 = h('div', {}, ...hint2());
  const form = h('form', { class: 'card wide', onsubmit: async ev => {
    ev.preventDefault();
    const f = Object.fromEntries(new FormData(ev.target));
    const btn = ev.target.querySelector('button[type=submit]'); btn.disabled = true;
    try {
      const r = await call('', { url: f.url, username: f.src_user, password: f.src_secret, label: f.label, folders: ex ? ex.picked() : [], dest: f.dest, kinds: new FormData(ev.target).getAll('kinds'), sort: !!f.sort });
      ev.target.reset(); ex = null; step2.replaceChildren(...hint2());
      K.toast(t('Source ajoutée'), 1); await draw();
      // Compter d'abord : on voit ce qui viendrait avant de copier quoi que ce soit.
      await call('/run', { id: r.id, dry_run: true }).then(draw).catch(() => {});
    } catch (e) { K.toast(e.message); } finally { btn.disabled = false; }
  } },
    h('h2', {}, t('Ajouter une source')),
    h('h3', {}, t('1. Se connecter au serveur')),
    h('p', { class: 'muted' }, t('Adresse WebDAV du serveur, par exemple https://nextcloud.example/remote.php/dav/files/votre-identifiant. Créez de préférence un mot de passe d\'application : il est rangé chiffré pour vous seul et vous pouvez le révoquer côté serveur.')),
    h('label', { for: 'src-url' }, t('Adresse WebDAV')), h('input', { id: 'src-url', name: 'url', type: 'url', required: true, placeholder: 'https://nextcloud.example/remote.php/dav/files/identifiant' }),
    h('div', { class: 'grid' },
      h('div', {}, h('label', { for: 'src-user' }, t('Identifiant')), h('input', { id: 'src-user', name: 'src_user', required: true })),
      h('div', {}, h('label', { for: 'src-pass' }, t('Mot de passe d\'application')), h('input', { id: 'src-pass', name: 'src_secret', secret: true, required: true }))),
    h('p', {}, h('button', { type: 'button', class: 'ghost', onclick: async () => {
      const fm = form.elements, cred = { url: fm.url.value, username: fm.src_user.value, password: fm.src_secret.value };
      if (!cred.url || !cred.username || !cred.password) return K.toast(t('Adresse, identifiant et mot de passe d\'abord'));
      ex = explorer(path => call('/browse', { ...cred, path }), [], t('Racine du serveur'));
      step2.replaceChildren(h('h3', {}, t('2. Choisir les dossiers')), ex.el); await ex.open('');
    } }, t('Parcourir le serveur'))),
    step2,
    h('h3', {}, t('3. Où et quoi déposer')),
    h('div', { class: 'grid' },
      h('div', {}, h('label', { for: 'src-label' }, t('Libellé (facultatif)')), h('input', { id: 'src-label', name: 'label', placeholder: 'Mon Nextcloud' })),
      h('div', {}, h('label', { for: 'src-dest' }, t('Dossier de dépôt dans le uCloud (facultatif)')), h('input', { id: 'src-dest', name: 'dest', placeholder: '/Imports/Mon Nextcloud' }))),
    h('fieldset', {}, h('legend', {}, t('Types à reprendre')),
      h('p', { class: 'muted' }, t('Ne rien cocher : tout est repris. Ce qui n\'est pas coché reste sur le serveur distant.')),
      h('p', { class: 'inline' }, KINDS.map(([id, l]) => h('label', {}, h('input', { type: 'checkbox', name: 'kinds', value: id }), ' ' + t(l), ' ')))),
    h('p', {}, h('label', {}, h('input', { type: 'checkbox', name: 'sort' }), ' ', t('Ranger automatiquement chaque fichier dans le dossier de son type (Images, Musique, Vidéos, Documents, Archives)'))),
    h('p', { class: 'muted' }, t('Sans rangement, les fichiers arrivent tels qu\'ils sont sur le serveur, sans tri par dates. Seules les adresses publiques sont jointes. Rien n\'est copié à l\'ajout : la station compte d\'abord ce qui viendrait.')),
    h('p', {}, h('button', { type: 'submit' }, t('Vérifier et ajouter'))));

  // ── Changer les dossiers d'une source enregistrée (sa racine reste la même : rien n'est repris en double) ──
  const edit = async s => {
    const e = explorer(path => call('/browse', { id: s.id, path }), s.include || [], s.remote_path || t('Racine du serveur'));
    const close = () => editor.replaceChildren();
    editor.replaceChildren(h('section', { class: 'card wide' }, h('h2', {}, t('Dossiers repris de « {0} »', s.label)), e.el,
      h('p', { class: 'inline' },
        h('button', { onclick: async ev => { ev.target.disabled = true; try { await call('/folders', { id: s.id, include: e.picked() }); K.toast(t('Dossiers enregistrés'), 1); close(); await draw(); } catch (err) { K.toast(err.message); ev.target.disabled = false; } } }, t('Enregistrer')),
        h('button', { class: 'ghost', onclick: close }, t('Annuler'))),
      h('p', { class: 'muted' }, t('Pour un dossier hors de « {0} », ajoutez une autre source.', s.remote_path || '/'))));
    editor.scrollIntoView?.({ behavior: 'smooth' });
    await e.open('');
  };

  const line = r => t('{0} vus · {1} repris · {2} déjà repris · {3} échec(s)', r.remote, r.imported, r.skipped, r.errors) + (r.filtered ? ' · ' + t('{0} laissé(s) (type non demandé)', r.filtered) : '');
  const counted = (r, at) => h('p', { class: 'degraded', role: 'status' }, t('Compté{0} : {1} fichier(s) à copier ({2}), {3} déjà là. Rien n\'a encore été copié : cliquez « Copier dans mon uCloud ».', at ? ' ' + t('le {0}', when(at)) : '', r.imported, bytes(r.bytes), r.skipped));
  const card = s => {
    const j = s.job, running = j?.state === 'running';
    const act = (path, body, msg) => async ev => { ev.target.disabled = true; try { await call(path, body); K.toast(t(msg), 1); } catch (e) { K.toast(e.message); } await draw(); };
    const status = [];
    if (j) {
      status.push(h('p', {}, h('span', { class: 'pill ' + (j.state === 'done' ? 'ok' : j.state === 'failed' ? 'down' : 'degraded') }, t(STATE[j.state])), j.dry_run ? ' ' + t('(on compte, rien n\'est copié)') : ''));
      if (running) status.push(h('progress', { max: Math.max(j.progress.total, 1), value: j.progress.done }), h('p', { class: 'muted' }, t('{0} / {1} fichiers · {2} repris · {3} déjà repris · {4} échec(s)', j.progress.done, j.progress.total, j.progress.imported, j.progress.skipped, j.progress.errors)));
      else if (j.report?.dry_run) status.push(counted(j.report));
      else if (j.report) status.push(h('p', { class: 'muted' }, line(j.report), j.report.imported ? ` · ${bytes(j.report.bytes)}` : '', j.report.stopped ? ' · ' + t('arrêtée avant la fin') : '', j.report.capped ? ' · ' + t('parcours borné') : ''),
        ...(j.report.first_errors || []).map(e => h('p', { class: 'err' }, `${e.path} : ${e.why}`)));
      else if (j.error) status.push(h('p', { class: 'err', role: 'alert' }, j.error));
    } else if (s.last?.report?.dry_run) status.push(counted(s.last.report, s.last.at));
    else if (s.last) status.push(h('p', { class: 'muted' }, t('Dernière copie : {0}', when(s.last.at)), ' · ', line(s.last.report)));
    else status.push(h('p', { class: 'muted' }, t('Jamais lancée.')));
    const where = s.include?.length ? s.include.map(p => (s.remote_path ? s.remote_path + '/' : '') + p).join(' · ') : s.remote_path || t('tout le serveur');
    return h('section', { class: 'card' }, h('h2', {}, s.label), h('p', { class: 'muted' }, h('code', {}, s.url)),
      h('p', {}, t('Dossiers : {0}', where), ' → ', h('code', {}, s.sort ? t('dossier de chaque type') : s.dest_prefix)),
      s.kinds?.length || s.sort ? h('p', { class: 'muted' }, s.kinds?.length ? t('Types repris : {0}', s.kinds.map(k => t(KINDS.find(x => x[0] === k)?.[1] || k)).join(', ')) : t('Tous les types'), s.sort ? ' · ' + t('rangement automatique') : '') : null, ...status,
      h('p', { class: 'inline' },
        running ? h('button', { class: 'ghost', onclick: act('/stop', {}, 'Arrêt demandé') }, t('Arrêter'))
          : [h('button', { onclick: act('/run', { id: s.id }, 'Copie lancée') }, t('Copier dans mon uCloud')),
            h('button', { class: 'ghost', onclick: act('/run', { id: s.id, dry_run: true }, 'On compte…') }, t('Compter sans copier')),
            h('button', { class: 'ghost', onclick: () => edit(s) }, t('Choisir les dossiers')),
            h('button', { class: 'ghost', onclick: ev => confirm(t('Retirer cette source ? Ce qui a déjà été repris reste dans votre uCloud.')) && act('/remove', { id: s.id }, 'Source retirée')(ev) }, t('Retirer'))]));
  };

  async function draw() {
    const r = await call('');
    list.replaceChildren(...(r.sources.length ? r.sources.map(card) : [h('section', { class: 'card wide' }, h('p', { class: 'muted' }, t('Aucune source : ajoutez-en une ci-dessous pour remplir votre uCloud depuis un autre serveur.')))]));
    // Tant qu'une copie tourne, l'écran se met à jour seul.
    if (r.sources.some(s => s.job?.state === 'running') && !timer) { timer = true; K.every(2000, () => draw().catch(() => {})); }
  }
  root.replaceChildren(tabs, list, editor, form);
  await draw();
}
