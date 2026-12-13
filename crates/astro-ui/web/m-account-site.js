'use strict';
// Moi › Compte › Ce que je publie › Mon site public › « Un modèle pour mon site » (src/site_templates.rs, site-templates/LISEZMOI.md).
// Des sites tout faits, écrits par des codeurs : ceux livrés avec la station, et ceux que des membres proposent (galerie Nostr,
// kind 30857, avec leurs « J'aime »). Installer copie le modèle dans Public ; ce qui était à la même place est rangé dans
// « Retirés de Public », jamais effacé. Chaque fichier est vérifié par son empreinte avant d'être installé.
export function templates(K, box) {
  const { h, t } = K, api = (op, body) => K.api('/api/v1/account/site/templates' + (op ? '/' + op : ''), body ? { method: 'POST', body } : undefined);
  const short = cid => cid.slice(0, 10) + '…' + cid.slice(-6);
  const urls = [];
  K.cleanup(() => urls.forEach(u => URL.revokeObjectURL(u)));

  // L'aperçu passe par la station (la page n'affiche que des images d'ici) : elle le vérifie contre l'empreinte du modèle.
  const preview = (m, img) => api('preview', { cid: m.cid }).then(r => {
    if (!r.data) return;
    const bin = Uint8Array.from(atob(r.data), c => c.charCodeAt(0)), u = URL.createObjectURL(new Blob([bin], { type: r.mime }));
    urls.push(u); img.src = u;
  }, () => {});

  const card = (m, installed) => {
    const img = h('img', { alt: '', class: 'st-shot', loading: 'lazy' });
    preview(m, img);
    const here = installed && installed.cid === m.cid;
    const who = m.source === 'astroport' ? t('Livré avec Astroport') : m.mine ? t('Proposé par vous') : t('Proposé par {0}', m.author_name);
    const install = here ? h('span', { class: 'pill ok' }, '✓ ' + t('Installé'))
      : K.sure(t('Installer'), async ev => {
        ev.target.disabled = true;
        try {
          const r = await api('install', { cid: m.cid });
          K.toast(r.moved.length ? t('Modèle installé. {0} fichier(s) déjà en place rangé(s) dans « Retirés de Public ».', r.moved.length) : t('Modèle installé : votre site a changé.'), 1);
          load();
        } catch (e) { K.toast(e.message); ev.target.disabled = false; }
      }, t('Installer « {0} » ? Les fichiers qui occupent les mêmes places dans Public sont rangés dans « Retirés de Public » : rien n’est effacé.', m.name), { class: '' });
    const like = m.source === 'nostr' && !m.mine
      ? h('button', { type: 'button', class: 'ghost', disabled: m.liked, 'aria-pressed': m.liked ? 'true' : 'false', onclick: async ev => {
        ev.target.disabled = true;
        try { await api('like', { cid: m.cid }); K.toast(t('Merci : votre « J’aime » aide les autres membres à choisir.'), 1); load(); } catch (e) { K.toast(e.message); ev.target.disabled = false; }
      } }, m.liked ? '❤ ' + t('Vous aimez') : '♡ ' + t('J’aime'))
      : null;
    return h('article', { class: 'st-card' + (here ? ' here' : '') },
      img,
      h('h3', {}, m.name, m.version ? h('small', { class: 'muted' }, ' ' + m.version) : null),
      h('p', { class: 'muted' }, who, m.source === 'nostr' ? ` · ❤ ${m.likes}` : ''),
      m.description ? h('p', {}, m.description) : null,
      h('p', { class: 'muted st-meta' }, `${t('Licence')} ${m.license} · ${m.files} ${t('fichiers')} · ${K.bytes(m.size)}`, ' ',
        K.tip(t('Empreinte {0} : la station vérifie chaque fichier contre elle avant de l’installer. Un modèle modifié après sa publication est refusé.', short(m.cid)))),
      h('p', { class: 'row' }, install, ' ', m.demo ? h('a', { class: 'btn ghost', href: m.demo, target: '_blank', rel: 'noopener' }, t('Voir en vrai')) : null, ' ', like));
  };

  const propose = folders => {
    if (!folders.length) return h('p', { class: 'muted' }, t('Vous codez ? Rangez votre modèle dans un dossier de Public avec un fichier modele.json : vous pourrez le proposer ici à toute la constellation.'), ' ',
      h('a', { href: 'https://github.com/papiche/astroportd/blob/main/site-templates/LISEZMOI.md', target: '_blank', rel: 'noopener' }, t('Guide du codeur')));
    const pick = h('select', { 'aria-label': t('Dossier du modèle') }, folders.map(f => h('option', { value: f }, f)));
    return h('div', { class: 'st-propose' },
      h('h3', {}, t('Proposer mon modèle')),
      h('p', { class: 'muted' }, t('La station calcule l’empreinte de votre modèle et le publie à votre nom : les membres de la constellation le voient dans leur galerie. Pour une nouvelle version, modifiez le dossier puis proposez-le à nouveau.')),
      h('p', { class: 'row' }, pick, ' ', K.sure(t('Proposer à la galerie'), async ev => {
        ev.target.disabled = true;
        try { const r = await api('propose', { folder: pick.value, origin: location.origin }); K.toast(t('« {0} » est dans la galerie.', r.name), 1); load(); } catch (e) { K.toast(e.message); } finally { ev.target.disabled = false; }
      }, t('Publier ce modèle à votre nom ? Tout le monde pourra l’installer.'), { class: '' })));
  };

  async function load() {
    let r;
    try { r = await api(''); } catch (e) { box.replaceChildren(h('p', { class: 'muted' }, e.message)); return; }
    const inst = r.installed;
    const now = inst
      ? h('p', { class: 'row' }, t('Votre site utilise le modèle « {0} ».', inst.name), ' ', K.sure(t('Revenir à mon blog'), async ev => {
        ev.target.disabled = true;
        try { await api('remove', {}); K.toast(t('Le modèle est rangé dans « Retirés de Public » : votre blog est revenu.'), 1); load(); } catch (e) { K.toast(e.message); ev.target.disabled = false; }
      }, t('Retirer le modèle ? Ses fichiers sont rangés dans « Retirés de Public ».'), { class: 'ghost' }))
      : h('p', { class: 'muted' }, t('Votre site affiche votre blog tel quel. Choisissez un modèle pour lui donner une autre allure : vos articles, notes et fichiers y apparaissent tout seuls.'));
    const all = [...r.builtin, ...r.gallery];
    box.replaceChildren(
      K.head(t('Un modèle pour mon site'), t('Des sites tout faits, écrits par des codeurs de la coopérative. Vos articles, vos notes et vos fichiers s’y affichent tout seuls ; la bulle « Un coup de main ? » aussi, si vous l’avez ouverte.'), t('Chaque modèle porte une empreinte (un CID IPFS) : la station vérifie chaque fichier contre elle avant de l’installer. Les « J’aime » sont ceux des membres de cette station.')),
      now,
      h('div', { class: 'st-grid' }, all.map(m => card(m, inst))),
      propose(r.folders));
  }
  load();
}
