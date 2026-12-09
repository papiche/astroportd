'use strict';
// Style (Aurore, Sobre, Kraft), mode (auto, clair, sombre) et présentation de l'UPlanet : un seul fichier pour l'application et
// les pages autonomes, chargé avant elles. Les trois styles sont au choix de chacun, sur son appareil ; sans choix, ORIGIN
// montre Kraft (on voit d'un coup d'œil qu'on est dans le bac à sable public) et une UPlanet privée son style par défaut
// (configuration coopérative, qui peut aussi renommer sa monnaie). `/api/v1/look`
// (public) dit qui on est ; la dernière réponse est gardée pour ne pas changer de style à chaque chargement. `window.astroLook`
// la donne à l'application (nom de la monnaie, nom de l'UPlanet).
{
  const root = document.documentElement, $ = id => document.getElementById(id);
  const get = k => { try { return localStorage.getItem(k); } catch { return null; } }, set = (k, v) => { try { localStorage.setItem(k, v); } catch { /* stockage indisponible */ } };
  const STYLES = ['aurore', 'sobre', 'kraft'], MODES = ['auto', 'light', 'dark'], ICON = { auto: '◐', light: '☀', dark: '☾' };
  let look = {}; try { look = JSON.parse(get('look')) || {}; } catch { /* rien en cache */ }
  const apply = () => {
    const ok = STYLES, style = get('style'), m = get('mode'), mode = MODES.includes(m) ? m : 'auto';
    root.dataset.style = ok.includes(style) ? style : ok.includes(look.style) ? look.style : look.origin ? 'kraft' : 'aurore';
    if (mode === 'auto') delete root.dataset.mode; else root.dataset.mode = mode;
    const btn = $('mode'), brand = document.querySelector('.brand');
    if (btn) btn.textContent = ICON[mode];
    if (brand) {
      brand.querySelector('.up')?.remove();
      if (look.name) { const s = document.createElement('small'); s.className = 'up'; s.title = look.origin ? 'ORIGIN : réseau public d\'essai' : look.site || 'UPlanet'; s.textContent = look.name; if (look.logo?.startsWith('data:image/')) { const i = document.createElement('img'); i.src = look.logo; i.alt = ''; s.prepend(i); } brand.append(s); }
    }
    window.astroLook = look;
    return mode;
  };
  const start = () => {
    const mode = apply(), btn = $('mode');
    if (btn) btn.onclick = () => { set('mode', MODES[(MODES.indexOf(apply()) + 1) % MODES.length]); apply(); };
    fetch('/api/v1/look').then(r => (r.ok ? r.json() : null)).then(l => { if (!l) return; look = l; set('look', JSON.stringify(l)); apply(); }, () => { /* hors ligne : le cache suffit */ });
    return mode;
  };
  // Le choix du style se fait dans Moi › Compte (pas dans l'en-tête) : `astroStyle` en donne la liste et le réglage actuel.
  window.astroStyle = { list: STYLES, get: () => root.dataset.style, set: v => { if (STYLES.includes(v)) { set('style', v); apply(); } } };
  apply();
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', start); else start();
}
