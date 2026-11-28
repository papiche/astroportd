'use strict';
// Options de la station (Capitaine) : moteur FaceID commutable à chaud et file de traitement (les tunnels et l'entraide sont
// dans m-services.js). Rien ne redémarre : la station applique le réglage dès qu'il est enregistré, et le conserve.
// Plus de matrice du relai par kind : les règles de synchro de la station suffisent.
const MODE = { off: 'Arrêté', local: 'ONNX local (cette machine)', remote: 'Brain GPU distant' };
export default async function options(root, K) {
  const { h, t } = K, api = p => K.api('/api/v1/station/admin/' + p), post = (p, body) => K.api('/api/v1/station/admin/' + p, { method: 'POST', body });
  root.replaceChildren(h('p', { class: 'muted' }, t('Chargement…')));
  const [face, tk] = await Promise.all([api('face'), api('tasks').catch(() => null)]);
  const ok = (v, text) => h('li', {}, v ? '✔ ' : '✘ ', text);

  // ── Moteur FaceID ──
  const url = h('input', { id: 'fo-url', placeholder: 'http://brain.local:8190/faces', value: face.url || '', autocomplete: 'off', disabled: !!face.locked });
  const radios = Object.entries(MODE).map(([m, label]) => h('label', {}, h('input', { type: 'radio', name: 'fo-mode', value: m, checked: face.mode === m, disabled: !!face.locked }), ' ' + t(label)));
  const apply = h('button', { disabled: !!face.locked, onclick: async ev => {
    const mode = radios.map(r => r.firstChild).find(r => r.checked)?.value;
    ev.target.disabled = true;
    try { await post('face', { mode, url: url.value.trim() }); K.toast(t('Moteur FaceID appliqué'), 1); options(root, K); } catch (e) { K.toast(e.message); ev.target.disabled = false; }
  } }, t('Appliquer'));
  const running = face.label ? t('En service : {0}', face.label) : t('Aucun moteur en service : les nouvelles photos attendent.');
  const faceCard = h('section', { class: 'card' }, h('h2', {}, t('Reconnaissance des visages')),
    h('p', { class: face.label ? '' : 'degraded', role: 'status' }, running),
    face.locked ? h('p', { class: 'muted' }, t('Imposé par {0} sur la ligne de commande : retirez l\'option pour le régler ici.', face.locked)) : null,
    h('fieldset', { class: 'coop-s' }, h('legend', {}, t('Moteur')), radios, h('label', { for: 'fo-url' }, t('Adresse du Brain (mode distant)')), url),
    h('ul', { class: 'muted' }, ok(face.onnx_compiled, t('fonction ONNX compilée dans ce binaire')), ok(face.models, face.models ? t('modèles : {0}', face.models) : t('modèles introuvables (det_10g.onnx, w600k_r50.onnx)')), ok(face.library, face.library ? t('onnxruntime : {0}', face.library) : t('libonnxruntime introuvable (ORT_DYLIB_PATH)'))),
    h('p', { class: 'muted' }, t('{0} photo(s) en attente · {1} abandonnée(s).', face.pending, face.failed)), h('p', {}, apply));

  // ── File de traitement ──
  let tasksCard = null, tasksSummary = '';
  if (tk) {
    const KIND = { facecloud: 'Reconnaissance des visages', 'bro.upload': 'Dépôts demandés à BRO' };
    const failed = tk.kinds.reduce((n, k) => n + k.failed, 0), waiting = tk.kinds.reduce((n, k) => n + k.pending + k.running, 0);
    tasksSummary = t('{0} en cours ou en attente · {1} abandonnée(s)', waiting, failed);
    const retry = async (kind, ev) => { const btn = ev.currentTarget; btn.disabled = true; try { const r = await post('tasks', { action: 'retry', kind }); K.toast(t('{0} tâche(s) relancée(s)', r.retried), 1); options(root, K); } catch (e) { K.toast(e.message); btn.disabled = false; } };
    const retryAll = async ev => { const btn = ev.currentTarget; btn.disabled = true; try { let n = 0; for (const k of tk.kinds.filter(x => x.failed)) n += (await post('tasks', { action: 'retry', kind: k.kind })).retried; K.toast(t('{0} tâche(s) relancée(s)', n), 1); options(root, K); } catch (e) { K.toast(e.message); btn.disabled = false; } };
    tasksCard = h('section', { class: 'card wide' }, h('h2', {}, t('File de traitement')),
      h('p', { class: 'muted' }, t('Les tâches en arrière-plan (reconnaissance des visages, dépôts demandés à BRO). Une tâche abandonnée après plusieurs essais reste ici jusqu\'à ce que vous la relanciez.')),
      tk.kinds.length ? h('table', {}, h('thead', {}, h('tr', {}, ['Tâche', 'En attente', 'En cours', 'Terminées', 'Abandonnées'].map(x => h('th', { scope: 'col' }, t(x))))),
        h('tbody', {}, tk.kinds.map(k => h('tr', {}, h('td', {}, t(KIND[k.kind] || k.kind)), h('td', {}, String(k.pending)), h('td', {}, String(k.running)), h('td', {}, String(k.done)), h('td', { class: k.failed ? 'down' : '' }, String(k.failed), k.failed ? [' ', h('button', { class: 'ghost', onclick: ev => retry(k.kind, ev) }, t('Relancer'))] : null))))) : h('p', { class: 'muted' }, t('Aucune tâche pour le moment.')),
      tk.kinds.filter(x => x.failed).length > 1 ? h('p', {}, h('button', { onclick: retryAll }, t('Tout relancer'))) : null,
      tk.failed.length ? [h('h3', {}, t('Dernières abandonnées')), h('ul', {}, tk.failed.map(f => h('li', {}, `#${f.id} ${t(KIND[f.kind] || f.kind)} · ${f.attempts} ` + t('essai(s)') + (f.why ? ` — ${f.why}` : ''))))] : null);
  }

  // Les réglages experts sont repliés (avec un résumé de leur état) ; ce qui est ouvert le reste d'un redessin à l'autre.
  const visioCard = (await K.mod('m-visio.js')).default(K);
  const opened = root._opened ||= new Set();
  const fold = (sec, summary) => {
    if (!sec) return null;
    const [title, ...body] = [...sec.childNodes], key = title.textContent;
    const d = h('details', { class: 'card wide fold', open: opened.has(key) }, h('summary', {}, h('strong', {}, key), ' ', h('span', { class: 'muted' }, summary)), ...body);
    d.addEventListener('toggle', () => (d.open ? opened.add(key) : opened.delete(key)));
    return d;
  };
  root.replaceChildren(h('h2', {}, t('Options de la station')), h('p', { class: 'muted' }, t('Les services partagés avec les autres Capitaines et l\'entraide sont dans Réseau ›'), ' ', h('a', { href: '#/services' }, t('Partages')), '.'), h('div', { class: 'grid' },
    fold(tasksCard, tasksSummary), fold(faceCard, t(MODE[face.mode] || '')), fold(visioCard, t('STUN, TURN, essai d\'appel'))));
}
