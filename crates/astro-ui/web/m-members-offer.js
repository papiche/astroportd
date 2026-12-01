'use strict';
// Offrir un portefeuille d'une UPlanet Ẑen de la station à un ami (Membres › Offrir un portefeuille) : un lien et un QR à
// usage unique (30 jours). L'ami l'accepte depuis SA station (scan dans Payer, bouton dans la discussion, ou page du lien) ;
// le compte est ouvert ici avec l'adresse de son MULTIPASS. `want` : l'UPlanet à proposer d'abord (venu de sa Caisse). On peut aussi l'envoyer par message à quelqu'un de la constellation.
export default async function offer(K, box, want) {
  const { h, t, api, toast } = K;
  const qrImg = svg => h('img', { class: 'mo-qr', alt: t('QR du portefeuille offert'), width: 200, height: 200, src: 'data:image/svg+xml;base64,' + btoa(svg) });
  const name = p => `${p.look?.symbol || 'Ẑ'} ${p.look?.currency || 'Ẑen'} · ${p.look?.name || p.plane}`;
  const day = s => new Date(s * 1000).toLocaleDateString();
  let data = null;

  // Envoyer le lien par message : chercher quelqu'un dans la constellation (proches, amis d'amis, autres stations).
  const sendTo = o => {
    const id = 'mo-q-' + o.token.slice(0, 8), out = h('ul', { class: 'files mo-found' }), input = h('input', { id, type: 'search', autocomplete: 'off', placeholder: t('Prénom, nom…') });
    let timer = 0;
    const go = async () => {
      const q = input.value.trim();
      if (q.length < 2) return out.replaceChildren();
      try {
        const r = await api(`/api/v1/me/meet?q=${encodeURIComponent(q)}`);
        out.replaceChildren(...(r.people.length ? r.people.map(p => h('li', {}, h('button', { type: 'button', class: 'ghost', onclick: async ev => {
          ev.target.disabled = true;
          try { await api('/api/v1/chat/send', { method: 'POST', body: { peer: p.hex, text: `${t('Je vous offre un portefeuille {0}.', o.look?.currency || 'Ẑen')} ${o.label ? o.label + ' ' : ''}${o.url}` } }); toast(t('Envoyé à {0}', p.label), 1); }
          catch (e) { toast(e.message); ev.target.disabled = false; }
        } }, h('strong', {}, p.label), ' ', h('small', { class: 'muted' }, p.friends ? t('votre proche') : p.here ? t('sur cette station') : t('autre station'))))) : [h('li', { class: 'muted' }, t('Personne de ce nom dans la constellation.'))]));
      } catch (e) { out.replaceChildren(h('li', { class: 'err' }, e.message)); }
    };
    input.oninput = () => { clearTimeout(timer); timer = setTimeout(go, 300); };
    return h('div', { class: 'mo-send' }, h('label', { for: id }, t('Envoyer par message à…'), input), out);
  };

  const card = o => {
    const url = o.url ? h('input', { value: o.url, readOnly: true, 'aria-label': t('Lien du portefeuille offert'), onfocus: ev => ev.target.select() }) : null;
    const copy = o.url && navigator.clipboard ? h('button', { type: 'button', class: 'ghost', onclick: () => navigator.clipboard.writeText(o.url).then(() => toast(t('Lien copié'), 1), () => url.select()) }, t('Copier')) : null;
    const share = o.url && navigator.share ? h('button', { type: 'button', class: 'ghost', onclick: () => navigator.share({ title: name(o), url: o.url }).catch(() => {}) }, t('Partager')) : null;
    const revoke = h('button', { type: 'button', class: 'ghost danger', onclick: async ev => {
      ev.target.disabled = true;
      try { await api(`/api/v1/station/wallet-offers/${o.token}/revoke`, { method: 'POST' }); toast(t('Offre retirée'), 1); await draw(); } catch (e) { toast(e.message); ev.target.disabled = false; }
    } }, t('Retirer'));
    return h('div', { class: 'mo-card' }, o.qr_svg ? qrImg(o.qr_svg) : null,
      h('div', { class: 'mo-body' },
        h('p', {}, h('strong', {}, name(o)), o.label ? ` — ${o.label}` : ''),
        h('p', { class: 'muted' }, t('À usage unique, valable jusqu’au {0}.', day(o.expires_at))),
        o.url ? h('p', { class: 'row' }, url, ' ', copy, ' ', share) : h('p', { class: 'err' }, t('La station n’a pas d’adresse publique : réglez son domaine pour que le lien serve ailleurs.')),
        o.url ? sendTo(o) : null, h('p', {}, revoke)));
  };

  const form = () => {
    const ps = data.planes || [];
    const sel = h('select', { id: 'mo-plane' }, ...ps.map(p => h('option', { value: p.plane, disabled: !p.here, selected: p.plane === want }, name(p))));
    const label = h('input', { id: 'mo-label', maxlength: 80, placeholder: t('Bienvenue chez nous !') });
    const go = h('button', { type: 'submit', class: 'primary' }, t('Créer l’offre'));
    return h('form', { class: 'mo-form', onsubmit: async ev => {
      ev.preventDefault(); go.disabled = true;
      try { const o = await api('/api/v1/station/wallet-offers', { method: 'POST', body: { plane: sel.value, label: label.value.trim() } }); label.value = ''; await draw(); if (o.warning) toast(o.warning); }
      catch (e) { toast(e.message); } finally { go.disabled = false; }
    } }, h('label', { for: 'mo-plane' }, t('UPlanet'), sel), h('label', { for: 'mo-label' }, t('Un mot pour lui (facultatif)'), label), go);
  };

  // Virer des Ẑ au portefeuille ouvert : la caisse de SON UPlanet paie, entre portefeuilles de cette UPlanet.
  const pay = x => {
    const p = (data.planes || []).find(p => p.plane === x.plane);
    if (!p?.here) return null;
    return h('button', { type: 'button', class: 'ghost', onclick: async () => (await K.mod('m-credit.js')).default(K, { plane: x.plane, planeLabel: p.look?.name || x.plane, cur: p.look?.currency, sym: p.look?.symbol, to: x.hex }) }, '💸 ', t('Virer des Ẑ'));
  };

  const draw = async () => {
    try { data = await api('/api/v1/station/wallet-offers'); } catch (e) { box.replaceChildren(h('p', { class: 'err' }, e.message)); return; }
    const w = data.wallets || [];
    box.replaceChildren(
      h('p', { class: 'muted' }, t('Votre ami garde sa station, ses fichiers et ses amis : le portefeuille s’ajoute à « Mes Ẑen ». Il l’accepte depuis chez lui (scan dans Payer, bouton dans un message, ou la page du lien), et son compte est ouvert ici avec l’adresse de son MULTIPASS.')),
      form(),
      ...(data.offers || []).map(card),
      ...(w.length ? [h('details', { class: 'mo-open' }, h('summary', {}, t('Portefeuilles ouverts ({0})', w.length)),
        h('ul', { class: 'files' }, w.map(x => h('li', {}, h('strong', {}, x.name || (x.holder || '').slice(0, 8)), ' ', h('small', { class: 'muted' }, `${x.plane} · ${day(x.at)}`), ' ', pay(x)))))] : []));
  };
  const css = h('link', { rel: 'stylesheet', href: '/ui/m-members-offer.css' }); document.head.append(css); K.cleanup?.(() => css.remove());
  await draw();
}
