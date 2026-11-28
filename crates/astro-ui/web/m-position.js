'use strict';
// Position de la station (Capitaine) : la case UMAP (0,01°, ~1 km) où elle est inscrite, et si la machine y est vraiment.
// Quatre façons de la remplir — saisie, ville, GPS du navigateur, IP à la demande — qui ne font que pré-remplir : seule la case UMAP
// est enregistrée. `geo` est la vue du bail du maillage (cases tenues ou cédées), ou null.
const cell = (la, lo) => {
  const f = v => { const s = (Math.round(v * 100) / 100).toFixed(2); return s === '-0.00' ? '0.00' : s; };
  return Number.isFinite(la) && Number.isFinite(lo) && Math.abs(la) <= 90 && Math.abs(lo) <= 180 ? `_${f(la)}_${f(lo)}` : '';
};

export default async function position(K, geo, redraw) {
  const { h, t } = K, api = '/api/v1/station/admin/geo';
  if (!document.querySelector('link[href="/ui/m-position.css"]')) document.head.append(h('link', { rel: 'stylesheet', href: '/ui/m-position.css' }));
  let cur;
  try { cur = await K.api(api); } catch (e) { return h('section', { class: 'card wide' }, h('h2', {}, t('Position de la station')), h('p', { class: 'degraded' }, e.message)); }
  let source = cur.source || 'saisie';
  const lat = h('input', { type: 'number', step: '0.01', min: -90, max: 90, value: cur.declared ? cur.lat : '', inputmode: 'decimal', 'aria-label': t('Latitude') });
  const lon = h('input', { type: 'number', step: '0.01', min: -180, max: 180, value: cur.declared ? cur.lon : '', inputmode: 'decimal', 'aria-label': t('Longitude') });
  // Où est la machine ? « Ici » (maison, gîte) : elle tient le quartier ; chez un hébergeur (hôtel) : une machine sur place le tient.
  const present = h('select', { id: 'po-present', 'aria-label': t('Où est la machine ?') },
    h('option', { value: 'here' }, t('Ici, chez moi (maison ou gîte)')), h('option', { value: 'away' }, t('Chez un hébergeur, loin d\'ici (hôtel)')));
  present.value = cur.declared && !cur.present ? 'away' : 'here';
  const preview = h('code', { class: 'po-umap' });
  const msg = h('p', { class: 'muted', role: 'status' });
  const refresh = () => { const c = cell(parseFloat(lat.value), parseFloat(lon.value)); preview.textContent = c || '—'; };
  lat.oninput = lon.oninput = () => { source = 'saisie'; refresh(); };
  const fill = (la, lo, src, note) => { lat.value = la; lon.value = lo; source = src; refresh(); msg.textContent = note; };
  refresh();

  // Villes : liste embarquée dans la station (aucun appel réseau) ; un clic pré-remplit le centre-ville, à affiner ensuite.
  const q = h('input', { type: 'search', placeholder: t('Chercher une ville'), autocomplete: 'off', 'aria-label': t('Chercher une ville') });
  const hits = h('ul', { class: 'po-hits' });
  let wait = 0;
  q.oninput = () => {
    clearTimeout(wait);
    wait = setTimeout(async () => {
      if (q.value.trim().length < 2) return hits.replaceChildren();
      try {
        const r = await K.api(api, { method: 'POST', body: { action: 'city', q: q.value.trim() } });
        hits.replaceChildren(...r.cities.map(c => h('li', {}, h('button', { class: 'ghost', type: 'button', onclick: () => { fill(c.lat, c.lon, 'ville', t('Centre de {0} : affinez avec le GPS ou la saisie si la station est ailleurs dans la ville.', c.name)); hits.replaceChildren(); q.value = ''; } }, `${c.name} (${c.country}) · ${c.umap}`))));
      } catch (e) { K.toast(e.message); }
    }, 250);
  };
  const gps = h('button', { class: 'ghost', type: 'button', onclick: () => {
    if (!navigator.geolocation) return K.toast(t('Ce navigateur ne sait pas se géolocaliser.'));
    msg.textContent = t('Demande au navigateur…');
    navigator.geolocation.getCurrentPosition(p => fill(p.coords.latitude, p.coords.longitude, 'navigateur', t('Position du navigateur (celle de cet appareil : vérifiez qu\'il est bien là où est la station).')),
      e => { msg.textContent = ''; K.toast(e.message || t('Position refusée.')); }, { timeout: 10000, maximumAge: 600000 });
  } }, t('Ma position (navigateur)'));
  const ip = h('button', { class: 'ghost', type: 'button', onclick: async ev => {
    ev.target.disabled = true; msg.textContent = t('Appel à ipapi.co…');
    try {
      const r = (await K.api(api, { method: 'POST', body: { action: 'locate' } })).suggestion;
      fill(r.lat, r.lon, 'ip', t('Estimation d\'après l\'adresse IP{0} : approximative, à corriger si besoin.', r.city ? ` (${r.city})` : ''));
    } catch (e) { msg.textContent = ''; K.toast(e.message); }
    ev.target.disabled = false;
  } }, t('Deviner d\'après mon IP'));
  const save = h('button', { type: 'button', onclick: async ev => {
    const la = parseFloat(lat.value), lo = parseFloat(lon.value);
    if (!cell(la, lo)) return K.toast(t('Latitude et longitude attendues.'));
    ev.target.disabled = true;
    try { await K.api(api, { method: 'POST', body: { lat: la, lon: lo, present: present.value === 'here', source } }); K.toast(t('Position enregistrée'), 1); redraw(); } catch (e) { K.toast(e.message); ev.target.disabled = false; }
  } }, t('Enregistrer'));
  let armed = false;
  const clear = h('button', { class: 'ghost', type: 'button', onclick: async ev => {
    if (!armed) { armed = true; ev.target.textContent = t('Confirmer ?'); return; }
    try { await K.api(api, { method: 'POST', body: { action: 'clear' } }); redraw(); } catch (e) { K.toast(e.message); }
  } }, t('Effacer la position'));

  const held = geo?.held?.length || 0, yielded = geo?.yielded || [];
  const lease = !geo || !cur.declared ? null : yielded.length
    ? h('p', { class: 'degraded', role: 'status' }, t('{0} case(s) tenue(s) par une autre station, dont {1}. Elle l\'était avant vous ou y est vraiment : cette station ne publie pas pour elles.', yielded.length, yielded[0].cell))
    : h('p', { class: 'muted' }, t('Cette station tient {0} case(s) de territoire.', held));
  return h('section', { class: 'card wide' }, h('h2', {}, t('Position de la station')),
    h('p', { class: cur.declared ? '' : 'degraded', role: 'status' }, cur.declared
      ? [t('Inscrite dans la case UMAP'), ' ', h('code', {}, cur.umap), ' · ', cur.present ? t('la machine y est') : t('machine hébergée ailleurs')]
      : t('Aucune position : la station n\'apparaît pas sur la carte et ne tient aucun quartier.')),
    lease,
    h('p', { class: 'muted' }, t('La case UMAP (0,01°, environ 1 km) est ce qui est enregistré. Une ville ou une estimation ne servent qu\'à pré-remplir.')),
    h('p', {}, q), hits,
    h('div', { class: 'bar' }, h('label', {}, t('Latitude'), ' ', lat), ' ', h('label', {}, t('Longitude'), ' ', lon), ' ', t('Case :'), ' ', preview),
    h('p', {}, h('label', { for: 'po-present' }, t('Où est la machine ?'), ' ', present), ' ', h('span', { class: 'muted' }, t('Hôtel : une machine sur place, dans cette case, tient alors le quartier.'))),
    h('div', { class: 'bar' }, gps, ' ', ip, ' ', save, ' ', cur.declared ? clear : null),
    msg,
    h('p', { class: 'muted' }, t('« Deviner d\'après mon IP » envoie l\'adresse IP de la station à ipapi.co, à votre demande seulement.')));
}
