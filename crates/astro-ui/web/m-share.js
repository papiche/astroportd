'use strict';
// Lien magique : création du lien partageable d'une sélection de fichiers (dialogue #share). Chargé à la demande.

export default ({ api, toast, t, h, $, when, b64 }) => {
return async paths => {
const box = $('#share-b'), dlg = $('#share');
$('#share-t').textContent = t('Lien magique');
box.replaceChildren(h('p', { class: 'muted' }, t('Création du lien…')));
if (!dlg.open) dlg.showModal();
try {
const r = await api('/api/v1/ucloud/share', { method: 'POST', body: { paths, ttl_hours: 72 } });
const inp = h('input', { value: r.url, readOnly: true, 'aria-label': t('Lien magique'), onfocus: () => inp.select() });
const copy = h('button', { onclick: async () => { try { await navigator.clipboard.writeText(r.url); copy.textContent = t('Copié ✓'); toast(t('Lien magique copié'), 1); } catch { inp.select(); } } }, t('Copier'));
toast(t('Lien magique créé ({0} fichier(s))', r.items), 1);
box.replaceChildren(
h('p', { class: 'muted' }, t('{0} fichier(s), valable jusqu\'au {1}. La clé de déchiffrement est dans la partie après « # » : un navigateur ne l\'envoie jamais au serveur.', r.items, when(r.expires_at))),
inp, h('p', {}, copy),
r.qr_svg && h('img', { alt: t('QR code du lien à scanner avec un smartphone'), src: 'data:image/svg+xml;base64,' + b64(r.qr_svg) }));
} catch (e) { box.replaceChildren(h('p', { class: 'err', role: 'alert' }, e.message)); }
};
};
