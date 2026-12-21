'use strict';
// Photo ENTIÈRE d'un visage, le visage entouré : pour savoir qui est désigné sur une photo de groupe (table de tri, Trier en grand,
// fiche d'une personne). `bbox` est dans le repère de l'image tournée selon l'EXIF, comme ce qu'affiche le navigateur : on le
// place en pourcentages de la taille naturelle de l'image. `f` : { path, bbox }.

// Feuille de style chargée une fois, à la première photo (hors coque : seuls les écrans de visages en ont besoin).
export function css(K) {
  if (!document.querySelector('link[href="/ui/m-framed.css"]')) document.head.append(K.h('link', { rel: 'stylesheet', href: '/ui/m-framed.css' }));
}

export function framed(K, f) {
  css(K);
  const ring = K.h('span', { class: 'fr-ring', hidden: true }), img = K.h('img', { alt: f.path.split('/').pop() }), box = K.h('span', { class: 'fr-framed' }, img, ring);
  img.onload = () => {
    const [x1, y1, x2, y2] = f.bbox, W = img.naturalWidth, H = img.naturalHeight;
    Object.assign(ring.style, { left: x1 / W * 100 + '%', top: y1 / H * 100 + '%', width: (x2 - x1) / W * 100 + '%', height: (y2 - y1) / H * 100 + '%' });
    ring.hidden = false;
  };
  K.blob(f.path).then(u => { img.src = u; }, e => box.replaceChildren(K.h('p', { class: 'err' }, K.t('Photo indisponible : ') + e.message)));
  return box;
}

// « Voir la photo » (table de tri, Trier en grand, fiche d'une personne) : la visionneuse de l'uCloud, visages affichés et ce
// visage choisi, pour le nommer ou le corriger sur place. `list` (facultatif) : les autres photos à parcourir avec les flèches.
export function showFace(K, f, _caption, list) {
  const all = list?.length ? list : [f];
  K.open(all.map(p => ({ path: p.path, mime: 'image/jpeg', face: p.id })), Math.max(0, all.indexOf(f)));
}
