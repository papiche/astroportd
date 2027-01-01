'use strict';
// Partage d'une œuvre de la Médiathèque (m-media.js) : interrupteur « avec mes amis », cercle minimum qui peut la copier, trace
// (qui l'a copiée, qui la repartage) et déverrouillage attesté d'une copie reçue d'un proche.

const A = '/api/v1/ucloud/media';

// `reopen` : redessine la fiche ouverte (après un déverrouillage, son état change).
export function makeShareBox(K, { reopen }) {
  const { h, t, api, toast } = K;
  function shareBox(list, group) {
    const fiches = list.map(i => i.fiche), sw = h('input', { type: 'checkbox', id: 'mm-sh', checked: list.every(i => i.level === 'circle') }), tr = h('div', { class: 'muted' });
    const trace = async () => {
      try {
        const rs = await Promise.all(fiches.slice(0, 20).map(f => api(A + '/trace?path=' + encodeURIComponent(f))));
        const copies = [...new Map(rs.flatMap(r => r.copies).map(c => [c.label, c])).values()], from = [...new Set(rs.map(r => r.from).filter(Boolean))], again = [...new Set(rs.flatMap(r => r.reshared))];
        tr.replaceChildren(...[from.length && h('p', {}, t('Reçu de {0}', from.join(', '))),
          copies.length ? h('p', {}, t('Copié par : {0}', copies.map(c => `${c.label} (${K.when(c.at)})`).join(', '))) : sw.checked && h('p', {}, t('Personne ne l\'a encore copié.')),
          again.length && h('p', {}, t('Repartagé par : {0}', again.join(', ')))].filter(Boolean));
      } catch (e) { tr.textContent = e.message; }
    };
    sw.onchange = async () => {
      sw.disabled = true;
      try {
        await api(A + '/share', { method: 'POST', body: { paths: fiches, on: sw.checked, ...(group && { list: group }) } });
        list.forEach(i => { i.level = sw.checked ? 'circle' : 'private'; });
        toast(sw.checked ? t('Partagé avec vos amis') : t('Partage retiré : les copies déjà faites restent chez vos amis'), 1);
        trace();
      } catch (e) { sw.checked = !sw.checked; toast(e.message, 0); }
      sw.disabled = false;
    };
    // Une copie reçue d'un proche ne se partage pas, sauf si le membre atteste posséder l'original (ou le droit de la diffuser).
    const locked = list.filter(i => i.copy_of && !i.share_unlocked), one = !group && list[0];
    if (locked.length) { sw.checked = false; sw.disabled = true; }
    const noAud = () => locked.length > 0;
    const setLock = async (it, on) => {
      if (!on && it.level === 'circle') await api(A + '/share', { method: 'POST', body: { paths: [it.fiche], on: false } });
      await api(A + '/unlock', { method: 'POST', body: { path: it.path, on, attest: on } });
      it.share_unlocked = on; if (!on) it.level = 'private';
      toast(on ? t('Partage déverrouillé : vous pouvez maintenant le partager') : t('Partage reverrouillé'), 1);
      reopen();
    };
    const lockBox = group ? (locked.length ? h('p', { class: 'muted' }, t('{0} élément(s) sont des copies de proches : déverrouillez-les un par un (fiche de chacun) pour les partager.', locked.length)) : '')
      : !one?.copy_of ? '' : !one.share_unlocked
        ? h('div', { class: 'mm-lock muted' }, h('p', {}, t('Copie reçue de {0} : seul son auteur peut la partager.', one.copy_of)),
            h('button', { class: 'ghost', onclick: async ev => {
              if (!confirm(t('J\'atteste détenir l\'original de cette œuvre (ou avoir le droit de la partager) et la partager avec mon cercle N¹ sous ma responsabilité.'))) return;
              ev.target.disabled = true;
              try { await setLock(one, true); } catch (e) { ev.target.disabled = false; toast(e.message, 0); }
            } }, '🔓 ' + t('Je possède l\'original : déverrouiller le partage')))
        : h('p', { class: 'muted' }, t('Partage déverrouillé sous votre responsabilité.'), ' ',
            h('button', { class: 'ghost', onclick: async () => { try { await setLock(one, false); } catch (e) { toast(e.message, 0); } } }, '🔒 ' + t('Reverrouiller')));
    // Qui peut le copier : le cercle minimum (Famille pour une copie privée, tous les amis pour une œuvre libre ou créée). Les autres
    // amis N¹ voient le titre sans pouvoir le copier. Le compteur suit le choix, d'après les cercles du membre.
    const who = h('small', { class: 'muted', role: 'status' });
    let people = [];
    const AUD = [[5, 'Famille seulement'], [4, 'Proche et au-delà'], [3, 'Tous mes amis']];
    const cur = Math.min(...list.map(i => i.min_level || 3));
    const aud = h('select', { id: 'mm-aud', 'aria-label': t('Qui peut le copier ?') }, AUD.map(([n, l]) => h('option', { value: n, selected: n === (AUD.some(a => a[0] === cur) ? cur : 3) }, t(l))));
    const count = () => {
      const n = +aud.value, mine = people.filter(p => p.friends), can = mine.filter(p => p.level >= n).length;
      who.textContent = !mine.length || noAud() ? '' : n <= 3 ? t('Vos {0} amis N¹ pourront le voir et le copier.', mine.length)
        : t('{0} proche(s) pourront le copier ; vos {1} amis N¹ verront le titre sans pouvoir le copier.', can, mine.length);
    };
    aud.onchange = async () => {
      aud.disabled = true;
      try {
        for (const f of fiches) await api(A + '/audience', { method: 'POST', body: { path: f, min_level: +aud.value } });
        list.forEach(i => { i.min_level = +aud.value; });
        toast(t('Cercle mis à jour : {0}', aud.selectedOptions[0].textContent), 1);
      } catch (e) { toast(e.message, 0); }
      aud.disabled = false; count();
    };
    api('/api/v1/me/circles').then(c => { people = c.people || []; count(); }).catch(() => {});
    const audBox = noAud() ? '' : h('p', { class: 'mm-aud' }, h('label', { for: 'mm-aud' }, t('Qui peut le copier ?'), ' '), aud);
    trace();
    return h('div', { class: 'mm-share' }, lockBox, h('label', { for: 'mm-sh' }, sw, ' ', t(!group ? 'Partager avec mes amis' : group.kind === 'series' ? 'Partager la série avec mes amis' : 'Partager l\'album avec mes amis')), audBox, who, tr);
  }
  return shareBox;
}
