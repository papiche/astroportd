'use strict';
// Face à face, de téléphone à téléphone (docs/design/PAYER_QR.md). Un écran, trois vues :
//  - Recevoir (#/recevoir) : mon code de paiement, avec un montant si je veux ; l'écran dit quand l'argent arrive ;
//  - Payer (#/payer) : la caméra lit le code de l'autre ;
//  - Se rencontrer (#/rencontre) : mon code « rencontre », scanner le sien, ou chercher parmi les MULTIPASS de la
//    constellation ; les demandes reçues s'acceptent d'un geste.
// Tout code lu (ou personne choisie) ouvre la même fiche : le nom que MA station connaît (jamais un nom venu du QR), et deux
// gestes, Payer (dialogue habituel m-credit.js, île comprise) et Devenir proches.
// Anti-Sybil (Ğ1-N²) : le code « rencontre » porte une preuve de présence signée qui change toutes les 2 minutes ; l'ajout
// fait en le scannant est une rencontre PROUVÉE, l'ajout depuis une liste, un lien ou un code de paiement une NOMINATION.
import { watch } from '/ui/scan-cam.js';

const HEX = /^[0-9a-f]{64}$/, PROOF = /^\d{1,12}\.[0-9a-f]{128}$/, PLANE = /^[A-Za-z0-9._-]{1,64}$/;
import { zen } from './m-fmt.js';
const B32 = 'qpzry9x8gf2tvdw0s3jn54khce6mua7l';
// npub (bech32, NIP-19) → clé hex. La somme de contrôle n'est pas refaite : le QR corrige ses erreurs, la station refuse un inconnu.
const npubHex = s => {
  s = s.toLowerCase();
  if (!/^npub1[02-9ac-hj-np-z]{58}$/.test(s)) return null;
  let acc = 0, bits = 0; const out = [];
  for (const ch of s.slice(5, -6)) { acc = (acc << 5) | B32.indexOf(ch); bits += 5; while (bits >= 8) { bits -= 8; out.push((acc >> bits) & 255); } acc &= (1 << bits) - 1; }
  return out.length === 32 ? out.map(b => b.toString(16).padStart(2, '0')).join('') : null;
};
const amountOf = v => { const a = Number(v); return Number.isInteger(a) && a > 0 && a <= 1e6 ? a : null; };
/** Ce que dit un QR : `{ to, a, m, p }` (clé hex, montant en Ẑen, preuve de présence, UPlanet de la station si le code se règle dans une autre que ORIGIN), ou null si ce n'est pas une personne. */
export function parse(text) {
  const s = String(text || '').trim(), n = s.replace(/^nostr:/i, '');
  if (/^npub1/i.test(n)) { const to = npubHex(n); return to ? { to, a: null, m: null, p: null } : null; }
  try {
    const u = new URL(s), [path, qs] = u.hash.slice(1).split('?');
    if (path !== '/payer' && path !== '/rencontre') return null;
    const q = new URLSearchParams(qs || ''), to = (q.get('to') || '').toLowerCase(), m = q.get('m') || '';
    return HEX.test(to) ? { to, a: amountOf(q.get('a')), m: path === '/rencontre' && PROOF.test(m) ? m : null, p: path === '/payer' && PLANE.test(q.get('p') || '') ? q.get('p') : null } : null;
  } catch { return null; }
}
/** Lien d'un portefeuille offert (`https://<station>/wallet/<jeton>`) : `{ origin, token }`, sinon null. */
export function walletLink(text) {
  try { const u = new URL(String(text || '').trim()), m = u.pathname.match(/^\/wallet\/([0-9a-fA-F]{32})$/); return m && /^https?:$/.test(u.protocol) ? { origin: u.origin, token: m[1].toLowerCase() } : null; } catch { return null; }
}
// Après la rencontre, tant qu'on est face à face : les premières fois ensemble (cochées une fois faites, sur ce téléphone).
// Deux Astroports différents : devenir gardiens l'un de l'autre (chacun survit à une panne de sa station).
function firstTimes(K, hex, v) {
  const { h, t, api } = K, key = 'firsts:' + hex;
  let done; try { done = new Set(JSON.parse(localStorage.getItem(key) || '[]')); } catch { done = new Set(); }
  const mark = id => { done.add(id); try { localStorage.setItem(key, JSON.stringify([...done])); } catch { /* coche non gardée */ } };
  const q = `peer=${hex}&name=${encodeURIComponent(v.label)}`;
  const step = (id, ico, label, href, run) => h('li', {}, h(href ? 'a' : 'button', { class: 'pay-first' + (done.has(id) ? ' done' : ''), ...(href ? { href } : { type: 'button' }),
    onclick: ev => { if (run) run(ev.currentTarget); else mark(id); } }, h('span', { 'aria-hidden': 'true' }, done.has(id) ? '✓' : ico), h('span', {}, t(label))));
  // Gardiens l'un de l'autre : j'accepte sa demande s'il l'a faite, et je lui fais la mienne ; il accepte sur son téléphone.
  const guard = async b => {
    b.disabled = true;
    try {
      const bk = await api('/api/v1/backup');
      const asked = (bk.hosting || []).find(r => r.owner === hex && r.status === 'pending');
      if (asked) await api('/api/v1/backup/respond', { method: 'POST', body: { owner: hex, accept: true, quota_bytes: 5 * 2 ** 30 } });
      if (!(bk.guardians || []).some(g => g.hex === hex)) await api('/api/v1/backup', { method: 'POST', body: { enabled: true, host: hex } });
      mark('guard'); b.classList.add('done'); b.firstChild.textContent = '✓';
      K.toast(asked ? t('Vous êtes gardiens l\'un de l\'autre') : t('Demande envoyée : {0} accepte sur son téléphone, avec le même bouton.', v.label), 1);
    } catch (e) { K.toast(e.message); b.disabled = false; }
  };
  return h('section', { class: 'pay-firsts' },
    h('div', { class: 'pay-firsts-h' }, h('h4', {}, t('Et maintenant, ensemble')), K.tip(t('« Notre photo » ouvre votre dossier commun : ce que l\'un y dépose arrive chez l\'autre. Un toucher nomme vos visages.'), t('Pour la visio, éloignez-vous un peu : côte à côte, le son siffle.'),
      v.here ? '' : t('Gardiens : chacun garde chez lui une copie chiffrée de l\'autre (5 Go proposés, réglables dans Moi › Sauvegarde). Si une station tombe, l\'autre a tout.'))),
    h('ul', {},
      step('photo', '📸', 'Notre photo, notre dossier', `#/ensemble?peer=${hex}`, () => { mark('photo'); }),
      step('chat', '💬', 'Un premier message', `#/chat?${q}`),
      step('call', '📹', 'Essayer la visio', null, () => { mark('call'); K.mod('m-call.js').then(m => m.call(K, hex, v.label), e => K.toast(e.message)); }),
      v.here ? null : step('guard', '🛡️', 'Gardiens l\'un de l\'autre', null, guard),
      v.card ? step('card', '📇', 'Sa fiche dans mon carnet', '#/people?c=' + encodeURIComponent(v.card)) : null));
}
const qrImg = (K, svg, alt) => K.h('img', { alt, width: 256, height: 256, src: 'data:image/svg+xml;base64,' + btoa(svg) });

export default async function pay(root, K, qs) {
  const link = K.h('link', { rel: 'stylesheet', href: '/ui/m-pay.css' }); document.head.append(link); K.cleanup(() => link.remove());
  const me = await K.api('/api/v1/me'), hash = location.hash;
  return hash.startsWith('#/recevoir') ? receive(root, K, me, qs) : face(root, K, qs, me, hash.startsWith('#/rencontre'));
}

async function receive(root, K, me, qs) {
  const { h, t, api } = K;
  // Ses comptes dans les autres UPlanet de cette station : on choisit sur quelle monnaie on se fait payer (`?plane=` d'emblée).
  const wl = await api('/api/v1/me/wallets').catch(() => null), here = (wl?.wallets || []).filter(x => x.here);
  let plane = qs?.get('plane') || ''; if (!here.some(x => x.plane === plane)) plane = '';
  const cur = () => here.find(x => x.plane === plane)?.currency || 'Ẑen';
  const inCur = x => x.replace('Ẑen', cur());
  const qr = h('div', { class: 'pay-qr' });
  const said = h('p', { class: 'ok pay-got', role: 'status', 'aria-live': 'polite' });
  const amount = h('input', { id: 'pay-amount', type: 'number', min: 1, max: 1000000, step: 1, inputmode: 'numeric', placeholder: t('libre') });
  const amountLabel = h('label', { for: 'pay-amount' });
  const words = () => { amountLabel.textContent = inCur(t('Montant précis (Ẑen)')); };
  let base, seen, seenH;
  const draw = async () => {
    const a = amountOf(amount.value), q = new URLSearchParams();
    if (a) q.set('amount', a);
    if (plane) q.set('plane', plane);
    const qq = q.toString();
    let r;
    try { r = await api(`/api/v1/me/zen/receive${qq ? `?${qq}` : ''}`); } catch (e) { qr.replaceChildren(h('p', { class: 'err', role: 'alert' }, e.message)); return; }
    qr.replaceChildren(h('p', { class: 'pay-ask' }, r.amount_zen ? inCur(t('{0} Ẑen demandés', r.amount_zen)) : t('Montant au choix de la personne')),
      qrImg(K, r.qr_svg, t('Mon code pour être payé')), h('p', { class: 'pay-who' }, me.email || ''));
  };
  const pick = here.length ? h('p', { class: 'pay-row' }, h('label', { for: 'pay-plane' }, t('Dans quelle monnaie ?')), ' ',
    h('select', { id: 'pay-plane', onchange: ev => { plane = ev.target.value; base = seen = seenH = undefined; said.textContent = ''; words(); draw(); look().catch(() => {}); } },
      h('option', { value: '', selected: !plane }, K.coin({ ...K.look(), origin: true })), ...here.map(x => h('option', { value: x.plane, selected: x.plane === plane }, K.coin({ ...x, name: x.name || x.plane }))))) : null;
  words();
  // Le code s'affiche tout de suite (montant libre) ; le montant précis se règle juste dessous, sur une ligne, sans changer d'écran.
  root.replaceChildren(
    h('section', { class: 'card' }, pick, qr, said,
      h('form', { class: 'pay-form pay-row', onsubmit: ev => { ev.preventDefault(); draw(); } },
        amountLabel, amount, h('button', { type: 'submit' }, t('Demander'))),
      h('p', { class: 'muted pay-help' }, t('Montrez ce code à la personne qui vous paie : elle le vise avec « Payer » dans son application.'))),
    h('p', { class: 'pay-acts' }, h('a', { class: 'ck-btn', href: '#/payer' }, '📷 ', t('Payer quelqu\'un'))));
  // Dire quand l'argent arrive : le solde monte, ou une promesse arrive (réseau Ğ1 coupé). Dans une autre UPlanet : un virement entrant de plus.
  async function look() {
    if (plane) {
      const r = await api('/api/v1/me/zen/history?plane=' + encodeURIComponent(plane)).catch(() => null);
      if (!r?.items) return;
      if (!seenH) { seenH = new Set(r.items.map(x => x.id)); return; }
      const fresh = r.items.filter(x => x.dir === 'in' && !seenH.has(x.id)); r.items.forEach(x => seenH.add(x.id));
      if (fresh.length) { said.textContent = '✅ ' + inCur(t('Paiement reçu : +{0} Ẑen', zen(fresh.reduce((n, x) => n + x.zen_cents, 0)))); navigator.vibrate?.([60, 60, 60]); }
      return;
    }
    const [d, isle] = await Promise.all([api('/api/v1/dashboard').catch(() => null), api('/api/v1/island').catch(() => null)]);
    const z = d?.balance?.zen_cents, got = (isle?.promises || []).filter(p => !p.sent);
    if (!seen) { seen = new Set(got.map(p => p.id)); base = z; return; }
    const fresh = got.filter(p => !seen.has(p.id)); fresh.forEach(p => seen.add(p.id));
    if (fresh.length) said.textContent = '🏝️ ' + t('Promesse reçue : {0} Ẑen, réglée en Ğ1 au retour du réseau', fresh.map(p => p.amount_zen).join(' + '));
    else if (z != null && base != null && z > base) { said.textContent = '✅ ' + t('Paiement reçu : +{0} Ẑen', zen(z - base)); navigator.vibrate?.([60, 60, 60]); }
    if (z != null) base = z;
  }
  await draw();
  await look().catch(() => {});
  K.every(8000, () => look().catch(() => {}));
}

// Payer (meet = false) ou Se rencontrer (meet = true).
async function face(root, K, qs, me, meet) {
  const { h, t, api } = K;
  const panel = h('section', { class: 'card' });
  const hint = h('p', { class: 'pay-hint', role: 'status', 'aria-live': 'polite' });
  const video = h('video', { 'aria-label': t('Caméra'), muted: true, playsinline: true });
  const cam = h('div', { class: 'pay-cam' }, video, h('div', { class: 'frame' }));
  let stop = null, last = '', off = true, poll = 0, codeTimer = 0, wait = null;
  // Choisir la personne sans la filmer (proches) : sous la caméra, ou à sa place quand il n'y en a pas.
  const pick = h('button', { type: 'button', class: 'ghost', onclick: () => chooseFriend() }, t('Choisir dans mes proches'));
  const halt = () => { off = true; stop?.(); stop = null; };
  const quiet = () => { halt(); clearInterval(poll); clearInterval(codeTimer); wait?.(); wait = null; };
  K.cleanup(quiet);
  const again = () => h('button', { type: 'button', class: 'ghost', onclick: () => scan() }, '📷 ', t('Scanner un autre code'));

  // Mon code « rencontre » : preuve redemandée chaque minute (elle vaut quelques minutes : une photo envoyée au loin expire).
  const myCode = box => {
    const draw = () => api('/api/v1/me/meet/code').then(r => box.replaceChildren(qrImg(K, r.qr_svg, t('Mon code pour se rencontrer')), h('p', { class: 'pay-who' }, me.email || '')),
      e => box.replaceChildren(h('p', { class: 'err', role: 'alert' }, e.message)));
    clearInterval(codeTimer); codeTimer = setInterval(draw, 60000);
    return draw();
  };

  // La fiche d'une personne : son nom connu ici, où en est le lien, Payer et Devenir proches.
  // Un code qui se règle dans une AUTRE UPlanet de la station (`p`) : pas de fiche de proche (le nom vient de ce plan, jamais du QR) ;
  // le récapitulatif du versement nomme le destinataire que CE plan connaît.
  const planePerson = async c => {
    const wl = await api('/api/v1/me/wallets').catch(() => null), w = (wl?.wallets || []).find(x => x.here && x.plane === c.p);
    if (!w) { panel.replaceChildren(h('p', { class: 'err', role: 'alert' }, t('Ce code est un paiement dans l’UPlanet « {0} », où vous n’avez pas de compte sur cette station.', c.p)), h('p', { class: 'pay-acts' }, again())); return; }
    const name = w.name || c.p, cur = w.currency || 'Ẑen';
    const note = h('p', { class: 'degraded', role: 'status' }, '⚠️ ', t('Ce code ne donne pas de nom : vérifiez la personne dans le récapitulatif avant de confirmer.'));
    panel.replaceChildren(h('h3', { class: 'pay-name' }, t('Payer dans {0}', name)), note,
      h('p', { class: 'pay-acts' }, h('button', { type: 'button', class: 'big-btn', onclick: async () => (await K.mod('m-credit.js')).default(K, { mode: 'member', to: c.to, amount: c.a || undefined, note, plane: c.p, planeLabel: name, cur, sym: w.symbol }) },
        '💸 ', c.a ? t('Payer {0} Ẑen', c.a).replace('Ẑen', cur) : t('Payer'))),
      h('p', { class: 'pay-acts' }, again()));
  };
  const person = async c => {
    quiet();
    if (c.p && !meet) return planePerson(c);
    let v;
    try { v = await api(`/api/v1/me/meet/${c.to}`); } catch (e) { panel.replaceChildren(h('p', { class: 'err', role: 'alert' }, e.message), h('p', { class: 'pay-acts' }, again())); return; }
    const err = h('p', { class: 'err', role: 'alert' });
    const state = v.friends ? h('p', { class: 'ok', role: 'status' }, '👥 ', t('Votre proche'))
      : v.i_follow ? h('p', { class: 'muted', role: 'status' }, '⏳ ', t('Demande faite : {0} l\'accepte sur son téléphone, ou scanne votre code.', v.label))
      : v.follows_me ? h('p', { class: 'ok', role: 'status' }, '🤝 ', t('{0} vous a ajouté à ses proches.', v.label))
      : h('p', { class: 'degraded', role: 'status' }, '⚠️ ', t('Pas encore dans vos proches : vérifiez que c\'est bien la bonne personne.'));
    // Cercle (privé) : réglable ici d'un geste ; il dit aussi combien prévenir au moment de payer.
    const ring = v.level ? await K.mod('m-circles.js') : null, circle = ring?.LEVELS.find(x => x[0] === v.level);
    const level = ring ? h('p', { class: 'pay-level' }, h('span', { class: 'muted' }, t('Son cercle, connu de vous seul :')), ' ',
      ring.levelSelect(K, v, lv => api('/api/v1/me/circles', { method: 'POST', body: { hex: c.to, level: lv } }).then(() => person({ ...c, m: null }), e => { err.textContent = e.message; }))) : '';
    const payBtn = h('button', { type: 'button', class: meet ? 'ghost' : 'big-btn', onclick: async () => {
      const note = v.friends && v.level >= 3 ? h('p', { class: 'ok', role: 'status' }, circle[1], ' ', t('{0}, votre proche ({1})', v.label, t(circle[2])))
        : v.level === 2 ? h('p', { class: 'degraded', role: 'status' }, '👋 ', t('{0} : une connaissance. Vérifiez son nom dans le récapitulatif avant de confirmer.', v.label))
        : h('p', { class: 'degraded', role: 'status' }, '⚠️ ', t('Cette personne n\'est pas dans vos proches : vérifiez son nom dans le récapitulatif avant de confirmer.'));
      (await K.mod('m-credit.js')).default(K, { mode: 'member', to: c.to, label: v.label, amount: c.a || undefined, note });
    } }, '💸 ', c.a ? t('Payer {0} Ẑen', c.a) : t('Payer'));
    const friendBtn = v.i_follow ? null : h('button', { type: 'button', class: meet ? 'big-btn' : 'ghost', onclick: async () => {
      try { await api(`/api/v1/me/meet/${c.to}`, { method: 'POST', body: c.m ? { proof: c.m } : {} }); person({ ...c, m: null }); }
      catch (e) { err.textContent = e.message; }
    } }, '🤝 ', v.follows_me ? t('Accepter : devenir proches') : t('Devenir proches'));
    const waiting = v.i_follow && !v.friends ? h('div', { class: 'pay-qr' }) : null;
    panel.replaceChildren(h('h3', { class: 'pay-name' }, v.label), state, level,
      v.met?.verified ? h('p', { class: 'muted' }, '✓ ', t('Rencontrés en personne')) : '',
      c.m && !v.i_follow ? h('p', { class: 'muted' }, t('Code scanné face à face : votre rencontre sera vérifiée.')) : '',
      h('p', { class: 'pay-acts' }, ...(meet ? [friendBtn, payBtn] : [payBtn, friendBtn]).filter(Boolean)), err, waiting || '',
      meet && v.friends ? firstTimes(K, c.to, v) : '', h('p', { class: 'pay-acts' }, again()));
    if (waiting) {
      await myCode(waiting);
      poll = setInterval(() => api(`/api/v1/me/meet/${c.to}`).then(n => { if (n.friends) { person(c); K.toast(t('Vous êtes proches avec {0}', n.label), 1); navigator.vibrate?.([60, 60, 60]); } }, () => {}), 4000);
    }
  };

  const onText = text => {
    if (off || text === last) return; last = text;
    // Portefeuille offert par une UPlanet Ẑen (ici ou ailleurs) : on l'accepte depuis cette station, connecté.
    const w = walletLink(text);
    if (w) { quiet(); location.href = `/claim#origin=${encodeURIComponent(w.origin)}&token=${w.token}&kind=wallet`; return; }
    const c = parse(text);
    if (!c) { hint.textContent = t('Ce code n\'est pas celui d\'une personne.'); return; }
    if (c.to === me.hex) { hint.textContent = t('C\'est votre propre code : visez celui de l\'autre personne.'); return; }
    cam.classList.add('hit'); navigator.vibrate?.(40);
    person(c);
  };
  const scan = async () => {
    quiet(); last = ''; off = false; cam.classList.remove('hit'); pick.hidden = false;
    hint.textContent = t('Visez le code de la personne.');
    panel.replaceChildren(cam, hint);
    try { const s = await watch(video, onText); if (off) s(); else stop = s; } // écran quitté pendant l'autorisation
    catch (e) {
      halt(); hint.textContent = e?.name === 'NotAllowedError' ? t('La caméra est refusée : autorisez-la pour ce site dans les réglages du navigateur.') : t('Pas de caméra disponible ici : choisissez la personne dans vos proches.');
      // Sans caméra, le cadre noir ne sert à rien : le geste possible prend toute la place.
      panel.replaceChildren(hint, meet ? '' : h('p', { class: 'pay-acts' }, h('button', { type: 'button', class: 'big-btn', onclick: chooseFriend }, '👥 ', t('Choisir dans mes proches'))));
      if (!meet) pick.hidden = true;
    }
  };
  const chooseFriend = async () => { quiet(); (await K.mod('m-credit.js')).default(K, { mode: 'member' }); };
  const find = () => {
    quiet();
    const out = h('ul', { class: 'files pay-found' });
    let timer = 0;
    const input = h('input', { id: 'meet-q', type: 'search', autocomplete: 'off', placeholder: t('Prénom, nom…'), oninput: () => { clearTimeout(timer); timer = setTimeout(go, 300); } });
    const go = async () => {
      const q = input.value.trim();
      if (q.length < 2) { out.replaceChildren(); return; }
      try {
        const r = await api(`/api/v1/me/meet?q=${encodeURIComponent(q)}`);
        out.replaceChildren(...(r.people.length ? r.people.map(p => h('li', {}, h('button', { type: 'button', class: 'ghost pay-pick', onclick: () => person({ to: p.hex, a: null, m: null }) },
          h('strong', {}, p.label), ' ', h('small', { class: 'muted' }, p.friends ? t('votre proche') : p.here ? t('sur cette station') : t('autre station'))))) : [h('li', { class: 'muted' }, t('Personne de ce nom dans la constellation.'))]));
      } catch (e) { out.replaceChildren(h('li', { class: 'err' }, e.message)); }
    };
    panel.replaceChildren(h('div', { class: 'pay-firsts-h' }, h('label', { for: 'meet-q' }, t('Chercher dans la constellation')),
      K.tip(t('Choisir quelqu\'un dans la liste le relie à vous sans rencontre vérifiée : scannez son code quand vous vous voyez.'))), input, out);
    input.focus();
  };

  if (!meet) {
    root.replaceChildren(panel,
      h('p', { class: 'pay-acts' }, pick,
        h('a', { class: 'ck-btn', href: '#/recevoir' }, '📲 ', t('Recevoir'))));
  } else {
    // La personne en face n'a pas de compte : son lien à scanner ; son MULTIPASS créé, sa fiche s'ouvre ici, prête pour la suite.
    const newcomer = async () => {
      quiet(); bar.querySelectorAll('button').forEach(b => b.setAttribute('aria-pressed', 'false'));
      wait = (await K.mod('m-invite.js')).bare(K, panel, hex => { quiet(); navigator.vibrate?.([60, 60, 60]); person({ to: hex, a: null, m: null }); });
    };
    // Venu de ✨ avec plusieurs proches : avec qui ? (la fiche de la personne porte photo, message, visio, gardiens).
    const withWhom = async () => {
      quiet();
      const list = (await api('/api/v1/friends')).friends;
      if (!list.length) return open('code');
      panel.replaceChildren(h('h3', { class: 'pay-name' }, t('Avec qui ?')), h('ul', { class: 'files pay-found' }, list.map(f => h('li', {}, h('button', { type: 'button', class: 'ghost pay-pick', onclick: () => person({ to: f.hex, a: null, m: null }) }, h('strong', {}, f.label))))));
    };
    const tabs = [['code', '📲 ', 'Mon code'], ['scan', '📷 ', 'Scanner son code'], ['find', '🔎 ', 'Chercher']];
    const bar = h('p', { class: 'pay-tabs', role: 'group' });
    const open = id => {
      bar.querySelectorAll('button').forEach(b => b.setAttribute('aria-pressed', String(b.dataset.v === id)));
      if (id === 'scan') return scan();
      if (id === 'find') return find();
      quiet();
      const box = h('div', { class: 'pay-qr' });
      panel.replaceChildren(box, h('p', { class: 'muted pay-help' }, t('À scanner depuis son application MULTIPASS : Proches › Se rencontrer.')),
        h('p', { class: 'pay-acts' }, h('button', { type: 'button', class: 'ghost', onclick: newcomer }, '💌 ', t('Pas encore de MULTIPASS ?'))));
      return myCode(box);
    };
    bar.replaceChildren(...tabs.map(([id, ico, l]) => h('button', { type: 'button', class: 'ghost', 'data-v': id, onclick: () => open(id) }, ico, t(l))));
    // Demandes reçues : qui vient de m'ajouter (30 min) ; accepter d'un geste, ou plus tard.
    const later = new Set(), asks = h('section', { class: 'card', hidden: true, 'aria-live': 'polite' });
    const ask = () => api('/api/v1/me/meet').then(r => {
      const list = r.requests.filter(x => !later.has(x.hex));
      asks.hidden = !list.length;
      asks.replaceChildren(h('h3', {}, t('Demandes')), h('ul', { class: 'files' }, list.map(x => h('li', {}, '🤝 ', t('{0} vient de vous ajouter', x.label), ' ',
        h('button', { type: 'button', onclick: () => api(`/api/v1/me/meet/${x.hex}`, { method: 'POST', body: {} }).then(() => { K.toast(t('Vous êtes proches avec {0}', x.label), 1); ask(); }, e => K.toast(e.message, 0)) }, t('Accepter')), ' ',
        h('button', { type: 'button', class: 'ghost', onclick: () => { later.add(x.hex); ask(); } }, t('Plus tard'))))));
    }, () => {});
    // Le mode d'emploi tient dans le « ? » : les onglets suffisent à qui l'a fait une fois.
    root.replaceChildren(h('div', { class: 'pay-firsts-h' }, bar, K.tip(t('L\'un montre « Mon code », l\'autre le scanne ; puis on échange.'), t('Vous voilà proches, au cercle « Ami », et chacun a la fiche de l\'autre dans son carnet.'),
      t('Le code change chaque minute : une photo envoyée au loin ne vaut pas rencontre.'))), asks, panel);
    K.every(5000, ask); ask();
    const direct = parse(`${location.origin}/#/rencontre?${qs?.toString() || ''}`);
    if (direct && direct.to !== me.hex) return person(direct);
    if (qs?.get('nouveau')) return newcomer();
    if (qs?.get('avec')) return withWhom();
    return open('code');
  }
  // Lien ouvert par l'appareil photo du téléphone (ou depuis un message) : droit à la fiche de la personne.
  const direct = parse(`${location.origin}/#/payer?${qs?.toString() || ''}`);
  if (direct && direct.to !== me.hex) return person(direct);
  return scan();
}
