'use strict';
// Compte d'hébergement (#/hebergement, Capitaine, Économie › Hébergement ; docs/design/VENTILATION.md §4) : niveaux ARMATEUR (reste au
// compte technique) et CAPITAINE (jambes en montants fixes : « Moi » ou le cercle N¹ ∪ N²), en vigueur la semaine suivante, puis la
// règle de ventilation du compte technique, repliée tant qu'elle est vide. L'UPlanet se choisit au-dessus des sous-onglets (`?plane=`) :
// niveaux, prix des loyers (Ẑ entiers, par défaut dans ce plan), règle et monnaie suivent le plan. Le contrôle de l'Île (#/ile) est un clic plus loin.
import { MAX_LEGS, fmtZen, parseZen, zenInput, validateLevels, levelsBody, levelsTotal, sameLevels, editableLevels, parseWholeZen, validatePrice, priceTrend, priceBody } from '/ui/m-ventilation-rules.js';

const short = x => (x ? `${x.slice(0, 8)}…${x.slice(-4)}` : '—');
const BASE = '/api/v1/station/hosting';

export default async function hosting(root, K, q) {
  const { h, t, api, toast } = K;
  const V = await K.mod('m-ventilation.js');
  const link = h('link', { rel: 'stylesheet', href: '/ui/m-ventilation.css' }); document.head.append(link); K.cleanup(() => link.remove());
  const plane = q?.get?.('plane') || '', query = plane ? `?plane=${encodeURIComponent(plane)}` : '';
  // Monnaie du plan : celle de cette adresse, ou celle que la liste des UPlanet de la station donne au plan choisi.
  let look = (!plane && K.look?.()) || {};
  if (plane) { try { look = (await api('/api/v1/station/planes')).planes.find(p => p.name === plane)?.look || {}; } catch { look = {}; } }
  const sym = look.symbol || 'Ẑ', currency = look.currency || look.name || '';
  const z = c => `${fmtZen(c)} ${sym}`;
  let data, people = { people: [], station: false }, draft = null, failed = null, busy = false, focusLast = false;
  const current = () => (data.pending || data).levels;
  const load = async () => {
    data = await api(`${BASE}/levels${query}`);
    draft = editableLevels(current());
  };
  const post = async lv => {
    if (busy) return;
    busy = true;
    try { data = await api(`${BASE}/levels`, { method: 'POST', body: { ...levelsBody(lv), ...(plane ? { plane } : {}) } }); draft = editableLevels(current()); failed = null; toast(t('Niveaux enregistrés : en vigueur la semaine prochaine'), 1); } catch (e) { failed = e.message; } finally { busy = false; }
    draw();
  };
  // Prix des loyers de ce plan (`/station/hosting/price`) : en Ẑ entiers, facturé une semaine après qu'il est fixé.
  let price = null, priceErr = null, ptext = '', pfailed = null, pbusy = false;
  const loadPrice = async () => { try { price = await api(`${BASE}/price${query}`); priceErr = null; ptext = String(price.price_zen_cents / 100); } catch (e) { price = null; priceErr = e.message; } };
  const postPrice = async cents => {
    if (pbusy) return;
    pbusy = true;
    try { price = await api(`${BASE}/price`, { method: 'POST', body: priceBody(cents, plane) }); ptext = String(price.price_zen_cents / 100); pfailed = null; toast(price.billing_from ? t('Prix enregistré : facturé à partir du {0}', V.day(price.billing_from)) : t('Prix enregistré'), 1); } catch (e) { pfailed = e.message; } finally { pbusy = false; }
    draw();
  };
  const split = lv => t('Armateur {0}, Capitaine {1}', z(lv.armateur_zen_cents), z(levelsTotal(lv) - lv.armateur_zen_cents));
  const nextWeek = () => { const d = new Date(); d.setDate(d.getDate() + ((8 - (d.getDay() || 7)) % 7 || 7)); return Math.floor(d.getTime() / 1000); };

  const priceCard = () => {
    const head = h('h3', {}, t('Prix des loyers'));
    if (!price) return h('section', { class: 'card', id: 'hs-price' }, head, h('p', { class: 'err', role: 'alert', id: 'hs-pfail-load' }, priceErr));
    const cur = price.price_zen_cents, max = price.max_zen_cents, week = Math.floor(Date.now() / 1000) + 7 * 86400;
    const problem = h('p', { class: 'err', role: 'alert', id: 'hs-pproblem' }), conseq = h('p', { class: 'muted small', id: 'hs-pconseq' }), acts = h('p', { class: 'vt-acts' });
    const refresh = () => {
      const c = parseWholeZen(ptext), e = validatePrice(c, max), same = !e && c === cur;
      problem.textContent = e ? t(e) : '';
      conseq.textContent = e || same ? '' : c === 0 ? t('Les loyers deviennent gratuits à partir du {0}. Rien n\'est prélevé ni rendu aujourd\'hui.', V.day(week)) : t('Rien n\'est prélevé aujourd\'hui : ce prix est facturé à partir du {0}.', V.day(week));
      const off = !!e || same || pbusy;
      acts.replaceChildren(!off && priceTrend(cur, c) === 'up'
        ? K.sure(t('Enregistrer le prix'), () => postPrice(c), t('Le prix monte : {0} par semaine au lieu de {1}.', z(c), z(cur)), { id: 'hs-price-save' })
        : h('button', { type: 'button', class: 'big-btn', id: 'hs-price-save', disabled: off, onclick: () => postPrice(c) }, t('Enregistrer le prix')));
    };
    const input = h('input', { type: 'text', inputMode: 'numeric', class: 'vt-num', id: 'hs-price-in', value: ptext, 'aria-label': t('Prix des loyers, par semaine, en {0} entiers', sym), oninput: ev => { ptext = ev.target.value; ev.target.setAttribute('aria-invalid', parseWholeZen(ptext) == null ? 'true' : 'false'); refresh(); } });
    const own = price.members_with_own_price;
    const card = h('section', { class: 'card', id: 'hs-price' }, head,
      h('p', { class: 'muted' }, t('Chaque MULTIPASS hébergé ici paie ce prix chaque semaine, en {0}. C\'est aussi le réglage de Membres › Formule par défaut.', sym)),
      h('p', { id: 'hs-pnow' }, price.set ? (cur > 0 ? t('Prix actuel : {0} par semaine.', z(cur)) : t('Gratuit : aucun loyer n\'est prélevé.')) : t('Gratuit tant que rien n\'est fixé.')),
      price.billing_from ? h('p', { class: 'degraded', role: 'status', id: 'hs-pbilling' }, '🗓️ ', t('Facturation à partir du {0}.', V.day(price.billing_from))) : null,
      h('p', { class: 'muted small', id: 'hs-pwho' }, t('Concerne {0} compte(s) hébergé(s) ici.', price.hosted_members), own ? ' ' + t('Les comptes qui ont leur propre prix ({0}) ne changent pas.', own) : ''),
      h('div', { class: 'vt-lv' }, h('label', { for: 'hs-price-in' }, t('Prix par semaine (0 : gratuit)')), h('span', { class: 'vt-how' }, input, h('span', {}, `${sym} ${t('par semaine')}`))),
      conseq, problem,
      pfailed ? h('p', { class: 'err', role: 'alert', id: 'hs-pfailed' }, `${pfailed} ${t('Corrigez le prix puis réessayez.')}`) : null,
      acts);
    refresh();
    return card;
  };
  const ventBox = h('div', { class: 'vt' });
  const rule = h('details', { class: 'hs-rule card' });
  const draw = () => {
    const totalLine = h('p', { class: 'muted', role: 'status', id: 'hs-total' });
    const bar = h('div', { class: 'vt-barbox' });
    const problem = h('p', { class: 'err', role: 'alert', id: 'hs-problem' });
    const hint = h('p', { class: 'muted small', id: 'hs-hint' });
    const conseq = h('p', { class: 'muted small', id: 'hs-conseq' });
    const saveBtn = h('button', { type: 'button', class: 'big-btn', id: 'hs-save', onclick: () => post(draft) }, t('Enregistrer les niveaux'));
    const refresh = () => {
      const e = validateLevels(draft), same = sameLevels(draft, current());
      totalLine.textContent = t('Charge hebdomadaire : {0} ({1})', z(levelsTotal(draft)), split(draft));
      bar.replaceChildren(V.splitBar(K, [{ n: Math.max(0, draft.armateur_zen_cents), label: t('Armateur'), i: 0 }, ...draft.legs.map((l, i) => ({ n: l.zen_cents || 0, label: l.label || t('Capitaine'), i: i + 1 }))], Math.max(1, levelsTotal(draft)), ''));
      problem.textContent = e ? t(e) : '';
      saveBtn.disabled = !!e || same || busy;
      hint.textContent = !e && same ? t('Niveaux inchangés.') : '';
      conseq.textContent = same ? '' : t('Rien n\'est touché aujourd\'hui : ces niveaux s\'appliquent à partir du {0}. Les loyers de cette semaine suivent les niveaux en vigueur.', V.day(nextWeek()));
    };
    const armateur = h('input', { type: 'text', inputMode: 'decimal', class: 'vt-num', id: 'hs-armateur', value: zenInput(draft.armateur_zen_cents), 'aria-label': t('Niveau Armateur, par semaine, en {0}', sym), oninput: ev => { const v = parseZen(ev.target.value); draft.armateur_zen_cents = v ?? -1; ev.target.setAttribute('aria-invalid', v == null ? 'true' : 'false'); refresh(); } });
    const rows = draft.legs.map((l, i) => h('li', { class: 'vt-leg hs-row' },
      h('span', { class: 'vt-sw', 'data-i': String(i + 1), 'aria-hidden': 'true' }),
      h('div', { class: 'vt-who' }, h('span', {}, t('à')), V.destSelect(K, { people, current: l, self: true, label: t('Destinataire'), onPick: p => { Object.assign(l, p); refresh(); } })),
      h('div', { class: 'vt-how' },
        h('input', { type: 'text', inputMode: 'decimal', class: 'vt-num', value: zenInput(l.zen_cents), 'aria-label': t('Montant par semaine, en {0}', sym), oninput: ev => { const v = parseZen(ev.target.value); l.zen_cents = v ?? 0; ev.target.setAttribute('aria-invalid', v == null ? 'true' : 'false'); refresh(); } }),
        h('span', {}, `${sym} ${t('par semaine')}`)),
      h('button', { type: 'button', class: 'ghost vt-x', 'aria-label': t('Retirer cette jambe'), title: t('Retirer cette jambe'), onclick: () => { draft.legs.splice(i, 1); draw(); } }, '✕')));
    const w = data.wallet || {};
    const stdBtn = !sameLevels(data.levels, data.standard) || data.pending ? K.sure(t('Revenir aux niveaux standard'), () => post(editableLevels(data.standard)), t('Armateur et Capitaine reprennent la PAF de la machine, dès la semaine prochaine.'), { id: 'hs-standard' }) : null;
    root.replaceChildren(h('h2', {}, t('Compte d\'hébergement')),
      h('p', { class: 'muted hs-who' }, data.plane ? t('UPlanet {0}', data.plane) : null, currency && (plane || look.origin === false) ? [data.plane ? ' · ' : '', t('Monnaie : {0}', `${sym} ${currency}`)] : null),
      h('div', { class: 'hs' },
        h('section', { class: 'card' },
          h('h3', {}, t('Solde du compte technique')),
          h('div', { class: 'hs-wallet' }, h('p', { class: 'big', id: 'hs-balance' }, w.zen_cents == null ? '—' : fmtZen(w.zen_cents), h('small', { class: 'muted' }, ` ${sym}`)), h('code', { class: 'muted', title: w.address || '' }, short(w.address))),
          w.zen_cents == null ? h('p', { class: 'degraded', role: 'status' }, t('Solde indisponible pour l’instant : le réseau est lent.')) : null,
          h('p', { class: 'muted' }, t('Les loyers des MULTIPASS hébergés arrivent ici ; chaque dimanche, la station garde la part Armateur et verse celle du Capitaine.'))),
        h('section', { class: 'card' },
          h('h3', {}, t('Niveaux de la semaine')),
          h('p', { id: 'hs-now' }, t('En vigueur : {0} par semaine.', split(data.levels))),
          data.pending ? h('p', { class: 'degraded', role: 'status', id: 'hs-pending' }, '🗓️ ', t('Nouveaux niveaux en vigueur la semaine prochaine, à partir du {0} : {1}.', V.day(data.pending.since), split(data.pending.levels))) : null,
          bar, totalLine,
          h('div', { class: 'vt-lv' }, h('label', { for: 'hs-armateur' }, t('Armateur (reste au compte technique)')), h('span', { class: 'vt-how' }, armateur, h('span', {}, `${sym} ${t('par semaine')}`))),
          h('h4', {}, t('Capitaine : à qui verser')),
          rows.length ? h('ul', { class: 'vt-legs' }, rows) : h('p', { class: 'muted' }, t('Aucune jambe : rien n\'est versé au Capitaine.')),
          h('p', {}, h('button', { type: 'button', class: 'ghost', id: 'hs-add', disabled: draft.legs.length >= MAX_LEGS, onclick: () => { draft.legs.push({ to: '', to_hex: null, label: '', zen_cents: 100 }); focusLast = true; draw(); } }, '+ ', t('Ajouter une jambe'))),
          conseq, problem,
          failed ? h('p', { class: 'err', role: 'alert', id: 'hs-failed' }, failed) : null,
          h('p', { class: 'vt-acts' }, saveBtn, stdBtn), hint,
          h('p', { class: 'muted small' }, t('Niveaux standard (PAF de la machine) : {0}.', split(data.standard)), ' ', t('Les jambes vont à vous-même ou au cercle N¹ ∪ N² (dans l\'UPlanet).'))),
        priceCard(),
        rule));
    refresh();
    if (focusLast) { focusLast = false; root.querySelector('.hs-row:last-child select')?.focus(); }
  };

  root.replaceChildren(h('h2', {}, t('Compte d\'hébergement')), h('p', { class: 'muted', role: 'status' }, t('Chargement…')));
  try { [, people] = await Promise.all([load(), api('/api/v1/me/ventilation/people').catch(() => people), loadPrice()]); } catch (e) { root.replaceChildren(h('h2', {}, t('Compte d\'hébergement')), h('p', { class: 'err', role: 'alert' }, e.message)); return; }
  // La règle du compte technique est repliée tant qu'elle est vide : l'écran reste court ; elle s'ouvre seule si elle sert.
  rule.replaceChildren(h('summary', {}, t('Ventilation du compte d\'hébergement')),
    h('p', { class: 'muted' }, t('Une part de chaque loyer reçu (la part Armateur) peut partir toute seule vers vos proches ou une autre station ; le règlement du dimanche suit les niveaux ci-dessus.')), ventBox);
  draw();
  await V.mountRule(ventBox, K, { base: `${BASE}/ventilation`, scope: 'hosting', plane, sym });
  if (ventBox.querySelector('#vt-status.ok, #vt-carry, #vt-failed')) rule.open = true;
}
