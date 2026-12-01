"""Captures des modes d'emploi pas à pas (`docs/PAS_A_PAS.md`) : de vraies captures de l'interface, prises sur la station
simulée de `tests/browser/mock_station.py`, avec le geste à faire entouré et numéroté.

    ~/.astro/bin/python docs/pas/capture.py        → docs/img/pas/pas-<mode d'emploi>-<n>.webp

Playwright, Chromium et Pillow sont requis. À relancer quand un écran décrit dans PAS_A_PAS.md change : le texte du mode
d'emploi nomme les mêmes boutons que ceux qui sont entourés ici.
"""
import io, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tests' / 'browser'))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import mock_station as M  # noqa: E402
import scenes as S  # noqa: E402
from PIL import Image  # noqa: E402
from playwright.sync_api import sync_playwright  # noqa: E402

OUT = ROOT / 'docs' / 'img' / 'pas'

MARK = """([x, y, w, h, n]) => {
  const b = document.createElement('div');
  b.style.cssText = `position:absolute;left:${x - 4}px;top:${y - 4}px;width:${w + 8}px;height:${h + 8}px;border:3px solid #e5322d;border-radius:10px;box-shadow:0 0 0 2px #fff;z-index:99999;pointer-events:none`;
  const c = document.createElement('div'); c.textContent = n;
  c.style.cssText = 'position:absolute;left:-13px;top:-13px;width:26px;height:26px;border-radius:50%;background:#e5322d;color:#fff;font:700 15px/26px system-ui,sans-serif;text-align:center;box-shadow:0 0 0 2px #fff';
  b.append(c); document.body.append(b);
}"""


def shoot(pg, step, out):
    """Entoure les éléments à toucher (`marks` : sélecteurs, dans l'ordre des gestes), puis photographie la zone."""
    for sel in step.get('open', []):
        pg.evaluate("s => document.querySelectorAll(s).forEach(d => d.open = true)", sel)
    pg.wait_for_timeout(step.get('hold', 400))
    region = pg.locator(step['region']).first if step.get('region') else None
    if region is not None:
        region.scroll_into_view_if_needed()
        # La barre d'onglets est fixe : dans une capture de zone, elle masquerait le bas de la carte.
        pg.evaluate("document.querySelectorAll('nav, header').forEach(e => { if (getComputedStyle(e).position === 'fixed' && !e.closest('dialog')) e.style.visibility = 'hidden'; })")
    for n, sel in enumerate(step.get('marks', []), step.get('first', 1)):
        el = pg.locator(sel).first
        if region is None:
            el.evaluate("e => e.scrollIntoView({ block: 'center' })")
        bb = el.bounding_box()
        if not bb:
            raise SystemExit(f'« {sel} » introuvable pour {out.name}')
        pg.evaluate(MARK, [bb['x'] + pg.evaluate('scrollX'), bb['y'] + pg.evaluate('scrollY'), bb['width'], bb['height'], n])
    if region is not None:
        bb = region.bounding_box(); sx, sy = pg.evaluate('scrollX'), pg.evaluate('scrollY')
        png = pg.screenshot(clip=dict(x=max(bb['x'] + sx - 10, 0), y=max(bb['y'] + sy - 10, 0), width=bb['width'] + 20, height=min(bb['height'], 900) + 20), full_page=True)
    else:
        png = pg.screenshot()
    im = Image.open(io.BytesIO(png)).convert('RGB')
    im.save(out, 'WEBP', quality=74, method=6)
    print(out.name, im.size, out.stat().st_size // 1024, 'Ko')


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    servers = {}
    for name, handler in (('membre', S.H), ('capitaine', M.H)):
        srv = M.ThreadingHTTPServer(('127.0.0.1', 0), handler)
        M.threading.Thread(target=srv.serve_forever, daemon=True).start()
        servers[name] = f'http://127.0.0.1:{srv.server_address[1]}'
    with sync_playwright() as pw:
        br = pw.chromium.launch()
        only = set(sys.argv[1:])  # `capture.py uplanet-barre …` : seulement ces procédures
        for proc, steps in S.PROCEDURES.items():
            if only and proc not in only:
                continue
            for i, step in enumerate(steps, 1):
                S.SCENE.update(who=step.get('who', 'alice'), ask=step.get('ask', 'none'), calm=step.get('calm', False), nohost=step.get('nohost', False))
                wide = step.get('wide')
                ctx = br.new_context(viewport=dict(width=wide or 390, height=step.get('height', 700)), device_scale_factor=2, locale='fr-FR', service_workers='block', color_scheme='light')
                if step.get('login', True):
                    me = S.LEA if step.get('who') == 'lea' else S.ALICE
                    ctx.add_init_script(f"localStorage.setItem('basic', btoa('{me['email'] if step.get('server', 'membre') == 'membre' else 'alice@example.org'}:jeton')); localStorage.setItem('space', JSON.stringify('station'))")
                # `localhost` : seule origine http que claim.js admet (acceptation d'un portefeuille offert).
                base = servers[step.get('server', 'membre')]
                pg = ctx.new_page(); pg.goto((base.replace('127.0.0.1', 'localhost') if step.get('localhost') else base) + step['url'])
                if step.get('wait'):
                    pg.wait_for_selector(step['wait'])
                if step.get('prep'):
                    step['prep'](pg)
                shoot(pg, step, OUT / f'pas-{proc}-{i}.webp')
                ctx.close()
        br.close()


if __name__ == '__main__':
    main()
