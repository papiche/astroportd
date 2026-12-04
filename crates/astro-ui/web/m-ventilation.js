'use strict';
// Mon Ẑ circule (#/circule) : « Quand je reçois, je donne 10 % à Léa (dès 5 Ẑ) » (docs/design/VENTILATION.md). Ce qui arrive APRÈS le
// démarrage de la règle est réparti vers ses proches ou sa station, jamais ce qui est déjà là ; jusqu'à 100 % ; la règle est signée par
// le membre. Premier écran guidé (exemple, préréglages), barre de répartition + aperçu en Ẑ, conséquences dites avant d'enregistrer,
// bouton éteint expliqué. `mountRule` sert aussi à la règle du compte d'hébergement (m-hosting.js, `cfg.plane`, monnaie `cfg.sym`).
import { MAX_BPS, MAX_LEGS, fmtZen, fmtPct, parsePercent, parseZen, pctInput, zenInput, legKey, totalBps, validate, preview, fromRule, toBody, sameRule, nonce, permille, CIRCLES } from '/ui/m-ventilation-rules.js';

const DAY = 86400;
/** « samedi 28 novembre » : une date que l'on comprend, sans l'heure. */
export const day = s => (s ? new Date(s * 1000).toLocaleDateString(undefined, { weekday: 'long', day: 'numeric', month: 'long' }) : '—');
const PEOPLE = '/api/v1/me/ventilation/people';

/** Menu des destinataires : Ma station, mes proches (N¹), les proches de mes proches (N²), et, si on le lui donne, le Capitaine lui-même. */
export function destSelect(K, { people, current, onPick, self, label }) {
  const { h, t } = K, cur = legKey(current);
  const group = (name, list) => (list.length ? h('optgroup', { label: t(name) }, list.map(p => h('option', { value: p.hex, selected: p.hex === cur }, p.label))) : null);
  const known = new Set((people.people || []).map(p => p.hex).concat(people.station ? ['station'] : [], self ? ['captain'] : []));
  return h('select', {
    'aria-label': label,
    onchange: ev => {
      const v = ev.target.value;
      if (v === 'station') onPick({ to_hex: null, to: 'station', label: t('Ma station'), circle: 'station' });
      else if (v === 'captain') onPick({ to_hex: null, to: 'captain', label: t('Moi'), circle: 'captain' });
      else { const p = (people.people || []).find(x => x.hex === v); onPick(p ? { to_hex: p.hex, to: '', label: p.label, circle: p.circle } : { to_hex: null, to: '', label: '', circle: null }); }
    },
  },
  h('option', { value: '', selected: !cur }, t('— choisir —')),
  self ? h('option', { value: 'captain', selected: cur === 'captain' }, t('Moi')) : null,
  people.station ? h('option', { value: 'station', selected: cur === 'station' }, t('Ma station')) : null,
  group('Mes proches', (people.people || []).filter(p => p.circle === 'N1')),
  group('Proches de mes proches', (people.people || []).filter(p => p.circle === 'N2')),
  // Une destination déjà enregistrée que la liste ne propose plus (compte coopératif, personne partie) : on la garde visible.
  cur && !known.has(cur) ? h('option', { value: cur, selected: true }, `${current.label || t(CIRCLES[current.circle] || 'Destinataire connu')} ✓`) : null);
}

/** Barre de répartition : un segment par part (largeur au prorata, teinte propre), puis ce qui reste. `parts` : [{ n, label, i }] (`i` : le rang de la teinte, le même que celui de la pastille de la légende), `total`. */
export function splitBar(K, parts, total, restLabel) {
  const { h } = K;
  const seg = (cls, n, label, i) => h('span', { class: `vt-seg ${cls}`, style: `flex-grow:${Math.max(0, n)}`, 'data-i': String(i), title: label });
  const used = parts.reduce((s, p) => s + p.n, 0), rest = Math.max(0, total - used);
  return h('div', { class: 'vt-bar', 'aria-hidden': 'true' }, ...parts.filter(p => p.n > 0).map((p, k) => seg('', p.n, p.label, p.i ?? k)), rest > 0 ? seg('kept', rest, restLabel, 'k') : null);
}

/**
 * Règle de ventilation d'un portefeuille, dans `box`. `cfg.base` : `/api/v1/me/ventilation` (le membre) ou
 * `/api/v1/station/hosting/ventilation` (le compte d'hébergement, Capitaine) ; `cfg.plane` : une autre UPlanet de la station ;
 * `cfg.sym` : le sigle de la monnaie du plan (Ẑ par défaut). Rend une fonction qui relit l'état.
 */
export async function mountRule(box, K, cfg) {
  const { h, t, api, toast } = K, hosting = cfg.scope === 'hosting', sym = cfg.sym || 'Ẑ';
  const z = c => `${fmtZen(c)} ${sym}`;
  const query = cfg.plane ? `?plane=${encodeURIComponent(cfg.plane)}` : '';
  const withPlane = b => (cfg.plane ? { ...b, plane: cfg.plane } : b);
  let data = null, people = { people: [], station: false }, draft = [], manual = false, example = 1000, failed = null, gesture = nonce(), amountText = '', busy = false, focusLast = false;
  const sync = () => { draft = fromRule(data.rule).map(l => ({ ...l })); manual = !!data.rule?.manual; };
  const saved = () => ({ legs: fromRule(data.rule), manual: !!data.rule?.manual });
  const load = async () => { data = await api(cfg.base + query); sync(); };
  const say = e => { failed = e.message; draw(); };

  const save = async body => {
    if (busy) return;
    busy = true;
    try { data = await api(cfg.base, { method: 'POST', body: withPlane(body) }); sync(); failed = null; toast(body.legs.length ? t('Règle enregistrée : elle démarre le {0}', day(data.rule?.from_at)) : t('Règle supprimée'), 1); } catch (e) { failed = e.message; } finally { busy = false; }
    draw();
  };
  const trigger = async cents => {
    try {
      const r = await api(`${cfg.base}/trigger`, { method: 'POST', body: withPlane({ zen_cents: cents, nonce: gesture, confirm: true }) });
      gesture = nonce(); failed = null;
      toast(r.promised ? t('{0} promis : réglés au retour du réseau', z(r.sent_zen_cents)) : t('{0} répartis', z(r.sent_zen_cents)), 1);
      await load(); draw();
    } catch (e) { say(e); }
  };

  const draw = () => {
    const dirty = !sameRule({ legs: draft, manual }, saved());
    const rule = data.rule, active = rule && rule.legs.length > 0;
    const status = !active ? t('Aucune règle : tout ce que vous recevez reste chez vous.')
      : rule.manual ? t('Règle manuelle : rien ne part tout seul, vous lancez la répartition quand vous voulez.')
        : rule.in_force ? t('Règle en vigueur : chaque fois que vous recevez, vos parts partent toutes seules.')
          : t('La règle démarre le {0} : elle ne touche que ce qui arrive après.', day(rule.from_at));

    const bar = h('div', { class: 'vt-barbox' });
    const totalLine = h('p', { class: 'muted', role: 'status', id: 'vt-total' });
    const out = h('ul', { class: 'vt-out', id: 'vt-out', 'aria-live': 'polite' });
    const conseq = h('p', { class: 'muted small', id: 'vt-conseq' });
    const hint = h('p', { class: 'muted small', id: 'vt-hint' });
    const saveBtn = h('button', { type: 'button', id: 'vt-save', class: 'big-btn', onclick: () => save(toBody(draft, manual)) }, t('Enregistrer la règle'));
    const problem = h('p', { class: 'err', role: 'alert', id: 'vt-problem' });
    const newLeg = (extra = {}) => ({ to_hex: null, to: '', label: '', circle: null, bps: Math.max(100, Math.min(1000, MAX_BPS - totalBps(draft))), min_zen_cents: 0, ...extra });
    const addBtn = h('button', { type: 'button', class: 'ghost', id: 'vt-add', onclick: () => { draft.push(newLeg()); focusLast = true; draw(); } }, '+ ', t('Ajouter une part'));
    const refresh = () => {
      const bad = validate(draft), tot = totalBps(draft), pv = preview(draft, example), same = sameRule({ legs: draft, manual }, saved());
      addBtn.disabled = draft.length >= MAX_LEGS || tot >= MAX_BPS;
      totalLine.textContent = t('Total : {0} · il vous reste {1}', fmtPct(tot), fmtPct(Math.max(0, MAX_BPS - tot)));
      totalLine.className = tot > MAX_BPS ? 'err' : 'muted';
      bar.replaceChildren(splitBar(K, draft.map((l, i) => ({ n: l.bps || 0, label: l.label || '…', i })), Math.max(MAX_BPS, tot), t('Chez vous')));
      out.replaceChildren(...draft.map((l, i) => h('li', {}, h('span', { class: 'vt-sw', 'data-i': String(i) }), h('strong', {}, l.label || '…'), ` : ${z(pv.shares[i])}`)), h('li', { class: 'muted' }, h('span', { class: 'vt-sw kept' }), t('Chez vous : {0}', z(pv.kept))));
      problem.textContent = bad ? t(bad) : '';
      saveBtn.disabled = !!bad || same || busy;
      const start = !same || !rule ? Math.floor(Date.now() / 1000) + 7 * DAY : rule.from_at;
      conseq.textContent = !draft.length ? '' : manual ? t('Mode manuel : rien ne part tant que vous ne lancez pas « Ventiler maintenant ». Rien n\'est touché aujourd\'hui.')
        : t('Rien n\'est touché aujourd\'hui : la règle démarre le {0} et ne vaut que pour ce qui arrive ensuite, jamais pour ce qui est déjà là. Vous la changez ou l\'arrêtez quand vous voulez.', day(start));
      hint.textContent = !bad && same && active ? t('Rien n\'a changé depuis l\'enregistrement.') : '';
    };

    const rows = draft.map((l, i) => {
      const pct = h('input', { type: 'text', inputMode: 'decimal', class: 'vt-num', value: pctInput(l.bps), 'aria-label': t('Part, en pourcentage'), oninput: ev => { const v = parsePercent(ev.target.value); l.bps = v ?? 0; ev.target.setAttribute('aria-invalid', v == null ? 'true' : 'false'); refresh(); } });
      const min = h('input', { type: 'text', inputMode: 'decimal', class: 'vt-num', value: l.min_zen_cents ? zenInput(l.min_zen_cents) : '', placeholder: '0', 'aria-label': t('Montant à partir duquel la part part, en {0}', sym), oninput: ev => { const v = parseZen(ev.target.value); l.min_zen_cents = v ?? 0; ev.target.setAttribute('aria-invalid', v == null ? 'true' : 'false'); refresh(); } });
      return h('li', { class: 'vt-leg' },
        h('span', { class: 'vt-sw', 'data-i': String(i), 'aria-hidden': 'true' }),
        h('div', { class: 'vt-who' }, h('span', {}, t('à')), destSelect(K, { people, current: l, label: t('Destinataire'), onPick: p => { Object.assign(l, p); refresh(); } })),
        h('div', { class: 'vt-how' }, h('span', {}, t('je donne')), pct, h('span', {}, '%'), h('span', { class: 'vt-from' }, t('dès')), min, h('span', {}, sym)),
        h('button', { type: 'button', class: 'ghost vt-x', 'aria-label': t('Retirer cette part'), title: t('Retirer cette part'), onclick: () => { draft.splice(i, 1); draw(); } }, '✕'));
    });
    const amount = h('input', { type: 'text', inputMode: 'decimal', class: 'vt-num', id: 'vt-amount', value: amountText, placeholder: t('ex. 10'), 'aria-label': t('Montant à répartir, en {0}', sym), oninput: ev => { amountText = ev.target.value; } });
    const exampleIn = h('input', { type: 'text', inputMode: 'decimal', class: 'vt-num', id: 'vt-example', value: zenInput(example), 'aria-label': t('Montant reçu pour l\'exemple, en {0}', sym), oninput: ev => { example = parseZen(ev.target.value) ?? 0; refresh(); } });
    const run = () => {
      const c = parseZen(amountText);
      if (!c) { toast(t('Entrez un montant en {0}.', sym), 0); return undefined; }
      return trigger(c);
    };
    const carry = data.carry_zen_cents || 0;
    const preset = (id, text, leg) => h('button', { type: 'button', class: 'ghost', id, onclick: () => { draft.push(newLeg(leg)); focusLast = !leg.to; draw(); } }, text);
    const start = h('div', { class: 'vt-start' },
      h('p', {}, t('Exemple : vous recevez 10 {0} et donnez 10 % à une personne : 1 {1} part chez elle, 9 {2} restent chez vous.', sym, sym, sym)),
      h('p', { class: 'vt-presets' },
        people.station && !hosting ? preset('vt-p-station', t('Donner 10 % à ma station'), { to: 'station', label: t('Ma station'), circle: 'station', bps: 1000 }) : null,
        preset('vt-p-friend', t('Donner 10 % à un proche'), { bps: 1000 })));

    box.replaceChildren(...[
      data.island_open ? h('p', { class: 'degraded', role: 'status' }, '🏝️ ', t('Le réseau est en différé : vos parts deviennent des promesses, réglées au retour du réseau.')) : null,
      h('p', { class: active ? 'ok' : 'muted', role: 'status', id: 'vt-status' }, status),
      hosting ? h('p', { class: 'muted' }, t('Base : la part Armateur de chaque loyer reçu ({0}).', fmtPct(data.armateur_share_bps || 0))) : null,
      h('section', { class: 'card' },
        h('h3', {}, t('Quand je reçois, je donne…')),
        draft.length ? h('ul', { class: 'vt-legs' }, rows) : start,
        h('p', {}, addBtn),
        draft.length ? [bar, totalLine,
          h('p', { class: 'vt-ex' }, h('label', { for: 'vt-example' }, t('Si je reçois')), ' ', exampleIn, ` ${sym} :`), out] : null,
        h('fieldset', { class: 'vt-mode' }, h('legend', {}, t('Quand ça part ?')),
          h('label', {}, h('input', { type: 'radio', name: 'vt-mode', value: 'auto', checked: !manual, onchange: () => { manual = false; refresh(); } }), ' ', t('Automatique : à chaque réception')),
          h('label', {}, h('input', { type: 'radio', name: 'vt-mode', value: 'manual', checked: manual, onchange: () => { manual = true; refresh(); } }), ' ', t('Manuel : je lance quand je veux'))),
        conseq, problem,
        h('p', { class: 'vt-acts' }, saveBtn, active ? K.sure(t('Supprimer la règle'), () => save({ legs: [], manual: false }), t('Plus rien ne sera ventilé ; ce qui est en attente reste chez vous.')) : null),
        hint),
      active || carry > 0 ? h('section', { class: 'card' },
        h('h3', {}, t('Ventiler maintenant')),
        dirty ? h('p', { class: 'muted' }, t('Enregistrez d\'abord vos changements : la répartition suit la règle enregistrée.')) : null,
        active ? [h('p', {}, h('label', { for: 'vt-amount' }, t('Montant à répartir')), ' ', amount, ` ${sym}`),
          h('p', {}, K.sure(t('Ventiler maintenant'), run, t('Ce montant est réparti tout de suite selon la règle enregistrée.'), { id: 'vt-now', disabled: dirty }))] : null,
        carry > 0 ? [h('p', { class: 'degraded', role: 'status', id: 'vt-carry' }, t('{0} en attente : trop petit pour partir, ou virement qui n\'a pas pu se faire.', z(carry))),
          h('p', {}, K.sure(t('Régler les parts en attente'), () => trigger(0), t('Les parts en attente partent maintenant, selon la règle enregistrée.'), { id: 'vt-flush' }))] : null,
        failed ? h('p', { class: 'err', role: 'alert', id: 'vt-failed' }, failed) : null,
        failed || (carry > 0 && !data.island_open)
          ? (K.me()?.captain ? h('div', { class: 'vt-island' }, h('p', { class: 'muted' }, t('Si le réseau Ğ1 ne répond pas bien, vous pouvez forcer le mode Île : les parts deviennent des promesses réglées au retour.')), h('p', {}, h('a', { class: 'ck-btn', id: 'vt-island', href: '#/ile' + query }, '🏝️ ', t('Forcer le mode Île'))), hosting ? h('p', { class: 'muted small' }, t('Le compte d\'hébergement n\'a pas de crédit d\'île : ses parts attendent le retour du réseau.')) : null)
            : h('p', { class: 'muted' }, t('Si le réseau ne répond pas bien, votre Capitaine peut ouvrir le mode Île : vos parts deviendront des promesses réglées au retour du réseau.')))
          : null) : (failed ? h('p', { class: 'err', role: 'alert', id: 'vt-failed' }, failed) : null),
      h('section', { class: 'card' },
        h('h3', {}, t('Dernières répartitions')),
        data.recent?.length ? h('ul', { class: 'files' }, data.recent.map(r => h('li', {}, `${day(r.at)} · `, h('strong', {}, r.label), ` · ${z(r.zen_cents)}`, r.promised ? h('small', { class: 'degraded' }, ` · ${t('promesse')}`) : null)))
          : h('p', { class: 'muted' }, t('Rien n\'est encore parti.')))].filter(Boolean));
    refresh();
    if (focusLast) { focusLast = false; const last = box.querySelector('.vt-leg:last-child select, .vt-leg:last-child input'); (box.querySelector('.vt-leg:last-child select') || last)?.focus(); }
  };

  box.replaceChildren(h('p', { class: 'muted', role: 'status' }, t('Chargement…')));
  try { [data, people] = await Promise.all([api(cfg.base + query), api(PEOPLE).catch(() => ({ people: [], station: false }))]); sync(); } catch (e) { box.replaceChildren(h('p', { class: 'err', role: 'alert' }, e.message)); return () => {}; }
  draw();
  return async () => { await load(); draw(); };
}

export default async function circule(root, K) {
  const { h, t } = K;
  const link = h('link', { rel: 'stylesheet', href: '/ui/m-ventilation.css' }); document.head.append(link); K.cleanup(() => link.remove());
  const box = h('div', { class: 'vt' });
  root.replaceChildren(h('h2', {}, t('Mon Ẑ circule')),
    h('p', { class: 'muted' }, t('Quand vous recevez des Ẑ, une part peut partir toute seule vers vos proches ou votre station. C\'est vous qui fixez la règle et qui la signez ; vous pouvez la changer ou l\'arrêter à tout moment.')), box);
  await mountRule(box, K, { base: '/api/v1/me/ventilation', scope: 'member' });
}
