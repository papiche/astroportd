'use strict';
// Ensemble (#/ensemble?peer=<clé>) : juste après « Se rencontrer », face à face. Le dossier commun des deux proches
// (/Ensemble/<nom> : ce que je dépose part chez l'autre, ce qu'il dépose arrive ici, src/together.rs), la photo de vous deux
// prise d'un geste, puis « Qui est Léa ? » : un toucher nomme les visages, et la station rangera seule les prochaines photos.
const HEX = /^[0-9a-f]{64}$/;
const stamp = () => new Date().toISOString().slice(0, 19).replace(/[-:]/g, '').replace('T', '-');
const pause = ms => new Promise(r => setTimeout(r, ms));

export default async function together(root, K, qs) {
  const { h, t, api } = K;
  const css = h('link', { rel: 'stylesheet', href: '/ui/m-pay.css' }); document.head.append(css); K.cleanup(() => css.remove());
  const peer = (qs?.get('peer') || '').toLowerCase();
  const back = h('p', { class: 'pay-acts' }, h('a', { class: 'ck-btn', href: '#/rencontre' }, '🤝 ', t('Se rencontrer')));
  if (!HEX.test(peer)) return root.replaceChildren(h('p', { class: 'err', role: 'alert' }, t('Choisissez d\'abord la personne dans « Se rencontrer ».')), back);
  let v, me;
  try { [v, me] = await Promise.all([api(`/api/v1/me/meet/${peer}/together`, { method: 'POST' }), api('/api/v1/me')]); }
  catch (e) { return root.replaceChildren(h('p', { class: 'err', role: 'alert' }, e.message), back); }
  let gone = false; K.cleanup(() => { gone = true; });
  const dir = v.together, said = h('p', { class: 'pay-hint', role: 'status', 'aria-live': 'polite' }), faces = h('div', { class: 'tg-faces' });
  const cam = h('input', { type: 'file', accept: 'image/*', capture: 'user', hidden: true, onchange: () => { const f = cam.files[0]; cam.value = ''; if (f) shoot(f); } });
  const shot = h('button', { type: 'button', class: 'big-btn', onclick: () => cam.click() }, '📸 ', t('Prendre notre photo'));
  root.replaceChildren(h('section', { class: 'card' },
    h('div', { class: 'pay-firsts-h' }, h('h3', { class: 'pay-name' }, t('Avec {0}', v.label)),
      K.tip(t('Votre dossier commun : ce que vous y déposez part chez {0}, ce que {0} dépose dans le sien arrive ici.', v.label), t('Vous pouvez aussi y glisser des photos depuis Fichiers ou votre téléphone synchronisé.'))),
    h('p', { class: 'pay-acts' }, shot, cam), said, faces,
    h('p', { class: 'pay-acts' }, h('a', { class: 'ck-btn', href: '#/cloud?p=' + encodeURIComponent(dir) }, '📁 ', t('Ouvrir notre dossier')),
      h('a', { class: 'ck-btn', href: `#/rencontre?to=${peer}` }, '← ', v.label))));

  // La photo va dans le dossier commun : la station l'envoie à l'autre (et la fait analyser pour les visages).
  async function shoot(file) {
    shot.disabled = true; faces.replaceChildren(); said.className = 'pay-hint'; said.textContent = t('Envoi de la photo…');
    const path = `${dir}/${stamp()}.${(file.type.split('/')[1] || 'jpg').replace('jpeg', 'jpg')}`;
    try {
      const url = new URL(K.davRoot() + K.enc(path), location.origin).href, auth = await K.auth('PUT', url);
      const r = await fetch(url, { method: 'PUT', headers: { ...(auth && { Authorization: auth }), 'Content-Type': file.type || 'image/jpeg' }, body: file });
      if (!r.ok) throw new Error(t('Photo non enregistrée ({0})', r.status));
    } catch (e) { said.className = 'err'; said.textContent = e.message; shot.disabled = false; return; }
    said.className = 'ok'; said.textContent = '✅ ' + t('Photo rangée dans votre dossier commun et envoyée à {0}.', v.label);
    shot.disabled = false; shot.lastChild.textContent = t('Une autre photo');
    navigator.vibrate?.(40);
    await recognise(path);
  }

  // Les visages de cette photo : la station les trouve en quelques secondes ; un toucher dit qui est qui.
  async function recognise(path) {
    faces.replaceChildren(h('p', { class: 'muted', role: 'status' }, '🔎 ', t('La station cherche vos visages…')));
    let found = [];
    for (let i = 0; i < 30 && !gone; i++) {
      const b = await api('/api/v1/faces/board?dir=' + encodeURIComponent(dir)).catch(() => null);
      if (b && !b.enabled) { faces.replaceChildren(); return; } // pas de reconnaissance sur cette station : rien à dire de plus
      found = (b?.faces || []).filter(f => f.path === path);
      if (found.length) break;
      await pause(3000);
    }
    if (gone) return;
    if (!found.length) return faces.replaceChildren(h('p', { class: 'muted' }, t('Aucun visage trouvé pour l\'instant : vous pourrez les nommer plus tard dans Proches › Trier.')));
    if (found.some(f => f.named && f.pubkey === peer)) return faces.replaceChildren(h('p', { class: 'ok' }, '✅ ', t('{0} est reconnu(e) sur la photo.', v.label)));
    const th = (await api('/api/v1/faces/thumbs', { method: 'POST', body: { ids: found.map(f => f.id), size: 160 } }).catch(() => ({ thumbs: {} }))).thumbs;
    const mine = (me.email || '').split('@')[0] || t('Moi');
    const name = (ids, who) => api('/api/v1/faces/assign', { method: 'POST', body: who === 'me' ? { ids, name: mine, pubkey: me.hex } : { ids, name: v.label, pubkey: peer, contact: v.card_uid || undefined } });
    const pick = async f => {
      faces.querySelectorAll('button').forEach(b => { b.disabled = true; });
      try {
        await name([f.id], 'friend');
        // Deux visages : l'autre, c'est moi.
        if (found.length === 2) await name([found.find(x => x.id !== f.id).id], 'me');
        faces.replaceChildren(h('p', { class: 'ok', role: 'status' }, '✅ ', t('Visages reconnus : la station rangera seule vos prochaines photos ensemble.')));
      } catch (e) { faces.querySelectorAll('button').forEach(b => { b.disabled = false; }); K.toast(e.message); }
    };
    const face = f => h('button', { type: 'button', class: 'tg-face', onclick: () => pick(f), 'aria-label': t('Ce visage est {0}', v.label) },
      th[f.id] ? h('img', { src: th[f.id], alt: '', width: 96, height: 96 }) : h('span', { 'aria-hidden': 'true' }, '🙂'));
    faces.replaceChildren(h('p', {}, h('strong', {}, found.length === 1 ? t('Est-ce {0} ?', v.label) : t('Touchez le visage de {0}', v.label))),
      h('div', { class: 'tg-row' }, ...found.slice(0, 6).map(face)),
      found.length === 1 ? h('p', { class: 'pay-acts' }, h('button', { type: 'button', class: 'ghost', onclick: () => name([found[0].id], 'me').then(() => faces.replaceChildren(h('p', { class: 'ok' }, '✅ ', t('C\'est noté : c\'est vous.'))), e => K.toast(e.message)) }, t('Non, c\'est moi'))) : '');
  }
}
