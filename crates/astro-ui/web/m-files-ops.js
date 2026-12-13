'use strict';
// Opérations de Fichiers (chargé avec l'écran m-files.js) : téléverser (jauge, Réessayer, Annuler), dossier déposé, nouveau dossier,
// déplacer (fenêtre de choix, avec « Nouveau dossier ici »), et ce que le téléphone a partagé (« Ranger dans mes fichiers »).
// Tout passe par les verbes WebDAV du serveur (PUT, MKCOL, MOVE) : un déplacement ne change que des chemins (rien n'est recopié
// ni re-chiffré). La suppression ne passe PAS par ici : elle range dans la corbeille (`K.trash`, API de l'interface).

const segs = p => p.split('/').filter(Boolean);
export const lastName = p => segs(p).pop() || '';
export const parent = p => '/' + segs(p).slice(0, -1).join('/');
export const join = (d, n) => (d === '/' ? '' : d) + '/' + n;
export const badName = n => !n || n === '.' || n === '..' || n.includes('/') || n.startsWith('.') || n.length > 255;
const WHY = { 403: 'Dossier protégé', 404: 'Introuvable', 409: 'Dossier de destination introuvable', 412: 'Un élément porte déjà ce nom', 413: 'Fichier trop volumineux', 423: 'Élément verrouillé', 507: 'Espace insuffisant' };
// « photo.jpg » pris → « photo (2).jpg » : un dépôt n'écrase jamais un fichier existant.
const unique = (name, taken) => {
  if (!taken.has(name)) return name;
  const i = name.lastIndexOf('.'), base = i > 0 ? name.slice(0, i) : name, tail = i > 0 ? name.slice(i) : '';
  for (let n = 2; ; n++) if (!taken.has(`${base} (${n})${tail}`)) return `${base} (${n})${tail}`;
};

let K, dav = '/dav', locked = () => false, refresh = () => {}, panel = null, queue = [], running = new Set(), total = 0, done = 0, failed = [];
const dest = p => location.origin + dav + K.enc(p);
const why = s => K.t(WHY[s] || 'Erreur {0}', s);

// L'écran Fichiers se (re)branche à chaque affichage : dossier WebDAV, règle des dossiers gérés, rafraîchissement sur place.
export function bind(toolbox, ctx) { K = toolbox; dav = ctx.dav; locked = ctx.locked; refresh = ctx.refresh; }

export async function mv(from, to) {
  const r = await K.req(dav + K.enc(from), { method: 'MOVE', headers: { Destination: dest(to), Overwrite: 'F' } });
  if (!r.ok) throw new Error(why(r.status));
}
export async function mkcol(p) {
  const r = await K.req(dav + K.enc(p), { method: 'MKCOL' });
  if (!r.ok && r.status !== 405) throw new Error(why(r.status)); // 405 : le dossier existe déjà
}
export async function names(dir) { return new Set((await K.api('/api/v1/ucloud/list?path=' + encodeURIComponent(dir))).entries.map(e => e.name)); }
// Déplace `srcs` dans le dossier `dir` ; rend le nombre déplacé et le premier refus (message lisible).
export async function moveAll(srcs, dir) {
  let ok = 0, bad = '';
  for (const s of srcs) {
    if (parent(s) === dir) continue;
    try { await mv(s, join(dir, lastName(s))); ok++; } catch (e) { bad ||= `${lastName(s)} : ${e.message}`; }
  }
  K.toast(bad || K.t('{0} élément(s) déplacé(s)', ok), !bad);
  return ok;
}

// ── Téléversement : XMLHttpRequest, seul moyen d'avoir la progression de l'envoi sur tous les navigateurs mobiles.
function put(job, onProgress) {
  return K.auth('PUT', new URL(dav + K.enc(job.to), location.origin).href).then(auth => new Promise((ok, ko) => {
    const x = new XMLHttpRequest();
    job.xhr = x;
    x.open('PUT', dav + K.enc(job.to));
    if (auth) x.setRequestHeader('Authorization', auth);
    x.setRequestHeader('Content-Type', job.file.type || 'application/octet-stream');
    x.upload.onprogress = e => e.lengthComputable && onProgress(e.loaded / e.total);
    x.onload = () => (x.status < 300 ? ok() : ko(new Error(why(x.status))));
    x.onerror = () => ko(new Error(K.t('Connexion interrompue')));
    x.onabort = () => ko(Object.assign(new Error(K.t('Annulé')), { aborted: true }));
    x.send(job.file);
  }));
}
function paint() {
  const { h, t } = K, over = !running.size && !queue.length;
  if (!panel?.isConnected) { panel = h('div', { class: 'fm-up', role: 'status', 'aria-live': 'polite' }); document.body.append(panel); }
  const close = () => { panel.remove(); failed = []; };
  const retry = () => { const again = failed.filter(f => f.job); failed = []; total += again.length; queue.push(...again.map(f => f.job)); pump(); };
  // Annuler : ce qui attend ne part pas, ce qui part est interrompu (rien d'incomplet n'est gardé par la station).
  const cancel = () => { const n = queue.length; queue = []; total -= n; for (const j of running) j.xhr?.abort(); };
  panel.replaceChildren(h('strong', {}, over ? t('Téléversement terminé') : t('Téléversement : {0} / {1}', done, total)),
    ...(over ? [h('button', { class: 'ghost x', 'aria-label': t('Fermer'), onclick: close }, '×')] : []),
    ...[...running].map(j => h('div', { class: 'fm-line' }, h('span', {}, lastName(j.to)), h('progress', { max: 1, value: j.value || 0 }))),
    ...failed.slice(0, 6).map(f => h('p', { class: 'err' }, `${f.name} : ${f.why}`)),
    h('div', { class: 'bar fm-up-act' },
      ...(!over ? [h('button', { class: 'ghost', onclick: cancel }, t('Annuler'))] : []),
      ...(over && failed.some(f => f.job) ? [h('button', { onclick: retry }, t('Réessayer ({0})', failed.filter(f => f.job).length))] : [])));
}
function pump() {
  while (running.size < 3 && queue.length) {
    const job = queue.shift();
    running.add(job);
    put(job, v => { job.value = v; paint(); })
      .catch(e => { if (!e.aborted) failed.push({ name: lastName(job.to), why: e.message, job }); })
      .finally(() => { running.delete(job); done++; if (queue.length) pump(); else if (!running.size) finish(); paint(); });
  }
  paint();
}
function finish() {
  K.toast(failed.length ? K.t('{0} fichier(s) non envoyé(s)', failed.length) : K.t('Fichiers envoyés'), !failed.length);
  if (location.hash.startsWith('#/cloud')) refresh();
  total = done = 0;
}
// `list` : [{ file, rel }] où `rel` est le chemin relatif au dossier cible (« Album/été/a.jpg » pour un dossier déposé).
export async function upload(target, list) {
  const { t, toast } = K;
  if (locked(target)) return toast(t('Ce dossier est géré par la station : on n\'y dépose rien à la main.'));
  if (!list.length) return;
  try {
    await K.api('/api/v1/me'); // rouvre la connexion si elle a expiré, avant de lancer les envois
    const taken = await names(target), top = new Map(); // premier niveau rendu unique (fichier ou dossier), jamais d'écrasement
    const base = target === '/' ? '' : target, dirs = new Set(), jobs = [];
    for (const { file, rel } of list) {
      const parts = rel.split('/');
      if (parts[0].startsWith('.')) { failed.push({ name: rel, why: t('Fichier caché ignoré') }); continue; }
      if (!top.has(parts[0])) { const u = unique(parts[0], taken); taken.add(u); top.set(parts[0], u); }
      parts[0] = top.get(parts[0]);
      for (let i = 1; i < parts.length; i++) dirs.add(base + '/' + parts.slice(0, i).join('/'));
      jobs.push({ file, to: base + '/' + parts.join('/') });
    }
    for (const d of [...dirs].sort((a, b) => a.length - b.length)) await mkcol(d);
    total += jobs.length; queue.push(...jobs);
    if (!jobs.length) return paint();
    pump();
  } catch (e) { toast(e.message); }
}
// Dossier déposé : on parcourt l'arborescence fournie par le navigateur (les entrées doivent être lues avant tout `await`).
async function walk(en, rel, out) {
  if (en.isFile) return out.push({ file: await new Promise((ok, ko) => en.file(ok, ko)), rel: rel + en.name });
  const rd = en.createReader();
  for (let b; (b = await new Promise((ok, ko) => rd.readEntries(ok, ko))).length;) for (const c of b) await walk(c, rel + en.name + '/', out);
}
export async function fromDrop(dt) {
  const ens = [...dt.items].filter(i => i.kind === 'file').map(i => i.webkitGetAsEntry?.() || i.getAsFile()), out = [];
  for (const en of ens) { if (en instanceof File) out.push({ file: en, rel: en.name }); else if (en) await walk(en, '', out); }
  return out;
}

// Menu « ＋ Ajouter » : fichiers, dossier, photo, nouveau dossier.
export function addMenu(path) {
  const { h, t, toast } = K;
  const pick = attrs => { const i = h('input', { type: 'file', hidden: true, ...attrs, onchange: () => { send([...i.files]); i.value = ''; } }); return i; };
  const send = fs => upload(path, fs.map(file => ({ file, rel: (file.webkitRelativePath || file.name) })));
  const inFiles = pick({ multiple: true }), inDir = pick({ webkitdirectory: true }), inCam = pick({ accept: 'image/*,video/*', capture: 'environment' });
  const nameIn = h('input', { 'aria-label': t('Nom du dossier'), placeholder: t('Nom du nouveau dossier'), onkeydown: ev => ev.key === 'Enter' && makeDir() });
  const makeDir = async () => {
    const n = nameIn.value.trim();
    if (badName(n)) return toast(t('Nom invalide : ni « / », ni point au début.'));
    try { if ((await names(path)).has(n)) return toast(t('Un élément porte déjà ce nom')); await mkcol(join(path, n)); nameIn.value = ''; refresh(); } catch (e) { toast(e.message); }
  };
  const menu = h('div', { class: 'card fm-menu', hidden: true },
    h('div', { class: 'bar' },
      h('button', { onclick: () => inFiles.click() }, '⬆ ' + t('Téléverser des fichiers')),
      h('button', { class: 'ghost', onclick: () => inDir.click() }, t('Un dossier')),
      h('button', { class: 'ghost', onclick: () => inCam.click() }, t('Prendre une photo'))),
    h('div', { class: 'bar' }, nameIn, h('button', { class: 'ghost', onclick: makeDir }, '＋ ' + t('Nouveau dossier'))),
    h('p', { class: 'muted fm-tip' }, t('Astuce : glissez des fichiers dans la page, ou collez une capture d\'écran (Ctrl+V).')),
    inFiles, inDir, inCam);
  return { menu, files: () => inFiles.click(), folder: () => { menu.hidden = false; nameIn.focus(); } };
}

// ── Choix du dossier de destination (arborescence navigable, avec création d'un dossier sur place).
export function chooser(srcs) {
  const { h, t, toast } = K;
  const dlg = h('dialog', { class: 'fm-dlg', 'aria-label': t('Déplacer vers…') }), list = h('ul', { class: 'files' }), cur = h('p', { class: 'muted' });
  const go = h('button', {}, t('Déplacer ici'));
  const nameIn = h('input', { 'aria-label': t('Nom du dossier'), placeholder: t('Nom du nouveau dossier') });
  let at = '/';
  const inside = d => srcs.some(s => d === s || d.startsWith(s + '/'));
  const draw = async d => {
    at = d; cur.textContent = d;
    go.disabled = locked(d) || inside(d) || srcs.every(s => parent(s) === d);
    try {
      const r = await K.api('/api/v1/ucloud/list?path=' + encodeURIComponent(d));
      list.replaceChildren(...(d === '/' ? [] : [h('li', {}, h('button', { class: 'link', onclick: () => draw(parent(d)) }, '↑ ' + t('Dossier parent')))]),
        ...r.entries.filter(x => x.type === 'dir' && !locked(x.path) && !inside(x.path)).map(x => h('li', {}, h('span', { 'aria-hidden': 'true' }, '📁'), h('button', { class: 'link', onclick: () => draw(x.path) }, x.name))));
      if (!list.children.length) list.append(h('li', { class: 'muted' }, t('Aucun sous-dossier')));
    } catch (e) { toast(e.message); }
  };
  const make = async () => {
    const n = nameIn.value.trim();
    if (badName(n)) return toast(t('Nom invalide : ni « / », ni point au début.'));
    if (locked(at)) return toast(t('Ce dossier est géré par la station : on n\'y dépose rien à la main.'));
    try { await mkcol(join(at, n)); nameIn.value = ''; draw(join(at, n)); } catch (e) { toast(e.message); }
  };
  nameIn.onkeydown = ev => { if (ev.key === 'Enter') make(); };
  go.onclick = async () => { go.disabled = true; await moveAll(srcs, at); dlg.close(); refresh(); };
  dlg.append(h('h2', {}, t('Déplacer {0} élément(s) vers…', srcs.length)), cur, list,
    h('div', { class: 'bar fm-mk' }, nameIn, h('button', { class: 'ghost', onclick: make }, '＋ ' + t('Nouveau dossier ici'))),
    h('menu', {}, h('button', { class: 'ghost', onclick: () => dlg.close() }, t('Annuler')), go));
  dlg.onclose = () => dlg.remove();
  document.body.append(dlg); dlg.showModal(); draw('/');
}

// ── « Partager » depuis le téléphone (service worker, cache éphémère `astro-share`) : ranger les fichiers reçus dans le uCloud,
// ou en faire une note du blog. Rien ne part vers la station avant le geste du membre.
export async function inbox(root, toolbox, go) {
  K = toolbox;
  const { h, t } = K;
  let meta = null, files = [];
  try {
    const c = await caches.open('astro-share'), m = await c.match('/ui/share/meta');
    if (m) { meta = await m.json(); for (let i = 0; i < (meta.files || 0); i++) { const r = await c.match('/ui/share/file/' + i); if (r) files.push(new File([await r.blob()], decodeURIComponent(r.headers.get('X-Name') || 'fichier'), { type: r.headers.get('Content-Type') || 'application/octet-stream' })); } }
  } catch { /* cache indisponible */ }
  if (!files.length) { go('/'); return; }
  const r = await K.api('/api/v1/ucloud/list?path=/'), dirs = r.entries.filter(x => x.type === 'dir' && !locked(x.path)).map(x => x.path);
  dav = r.dav || dav; locked = p => /^\/(_|Partages|Sauvegardes)(\/|$)/i.test(p) || segs(p).some(s => s.startsWith('.'));
  refresh = () => {};
  const DEF = '/' + t('À ranger');
  const sel = h('select', { 'aria-label': t('Dossier') }, [DEF, '/', ...dirs.filter(d => d !== DEF)].map(d => h('option', { value: d }, d === '/' ? t('Fichiers') : d)));
  const forget = () => caches.delete('astro-share').catch(() => {});
  const keep = h('button', { onclick: async () => {
    keep.disabled = true;
    if (sel.value === DEF) await mkcol(DEF).catch(() => {});
    await upload(sel.value, files.map(file => ({ file, rel: file.name })));
    await forget(); go(sel.value);
  } }, '⬆ ' + t('Ranger dans mes fichiers'));
  root.replaceChildren(h('section', { class: 'card fm-inbox' },
    h('h2', {}, t('{0} fichier(s) reçu(s) du partage', files.length)),
    h('ul', { class: 'muted' }, files.slice(0, 12).map(f => h('li', {}, `${f.name} · ${K.bytes(f.size)}`))),
    h('div', { class: 'bar' }, sel, keep),
    h('p', {}, h('a', { href: '#/write?shared=1' }, '✏️ ' + t('En faire une note de mon blog')), ' · ',
      h('button', { class: 'link', onclick: async () => { await forget(); go('/'); } }, t('Ne rien garder')))));
}
