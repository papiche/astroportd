"""Test de fumée navigateur des modèles de site (src/site_templates.rs, site-templates/LISEZMOI.md) : dans Moi › Compte › Ce que je
publie, la carte « Un modèle pour mon site » montre les modèles livrés (vrais aperçus, vrais CID) et la galerie de la constellation ;
installer, aimer, proposer son dossier, revenir au blog. Téléphone (400 px, sombre) et ordinateur. Aucune erreur de console.

    ~/.astro/bin/python tests/browser/smoke_site_templates.py [dossier-des-captures]
"""
import sys, tempfile
from pathlib import Path
from playwright.sync_api import sync_playwright
from mock_station import *  # noqa: F403

OUT = Path(sys.argv[1] if len(sys.argv) > 1 else tempfile.mkdtemp(prefix='astroportd-captures-'))
srv, port = start()
errors, failures = [], []
def check(cond, msg):
    print(('OK   ' if cond else 'FAIL ') + msg)
    if not cond: failures.append(msg)
posts = lambda path: [b for p_, b in STATE['posts'] if p_ == path]

with sync_playwright() as pw:
    br = pw.chromium.launch()
    for name, vp, scheme in [('ordinateur', dict(width=1280, height=900), 'light'), ('telephone', dict(width=400, height=860), 'dark')]:
        TPL['installed'] = None; STATE['posts'].clear()
        for m in TPL['gallery']: m['liked'] = False; m['likes'] = 3
        TPL['gallery'][:] = [m for m in TPL['gallery'] if not m.get('mine')]
        ctx = br.new_context(viewport=vp, color_scheme=scheme, service_workers='block')
        ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        p = ctx.new_page()
        p.on('pageerror', lambda e: errors.append(str(e)))
        p.on('console', lambda m: m.type == 'error' and errors.append(m.text))
        p.goto(f'http://127.0.0.1:{port}/#/account')
        p.wait_for_selector('details.ac-pub')
        p.click('details.ac-pub > summary')
        p.wait_for_selector('.st-card')
        cards = p.locator('.st-card')
        check(cards.count() == 3, f'{name} : deux modèles livrés et un de la galerie')
        p.wait_for_function("[...document.querySelectorAll('.st-shot')].every(i => i.complete && i.naturalWidth > 0)")
        check(True, f'{name} : chaque aperçu s’affiche (passé par la station, image locale)')
        txt = p.locator('.st-box').inner_text()
        check('Livré avec Astroport' in txt and 'Proposé par Léa' in txt and '❤ 3' in txt, f'{name} : origine et « J’aime » de chaque modèle')
        check('CID' not in txt.split('Un modèle pour mon site')[1][:400], f'{name} : pas de jargon dans le texte visible (l’empreinte est dans l’aide « ? »)')
        box = p.locator('.st-box'); box.scroll_into_view_if_needed()
        box.screenshot(path=str(OUT / f'modeles-galerie-{name}.png'))

        # Installer « Carnet » : un geste, confirmé.
        carnet = p.locator('.st-card', has_text='Carnet')
        carnet.locator('button', has_text='Installer').click()
        carnet.locator('button', has_text='Confirmer ?').click()
        p.wait_for_selector('.st-card.here')
        check(posts('/api/v1/account/site/templates/install')[-1]['cid'] == TPL['builtin'][0]['cid'], f'{name} : l’installation vise le CID du modèle')
        check('Votre site utilise le modèle « Carnet »' in p.locator('.st-box').inner_text(), f'{name} : le modèle installé est dit')
        sizes = p.eval_on_selector_all('.st-card button, .st-card a.btn', 'els => els.filter(e => e.offsetParent).map(e => e.getBoundingClientRect().height)')
        check(all(hh >= 44 for hh in sizes), f'{name} : boutons au pouce ({min(sizes):.0f} px)')

        # Aimer le modèle de Léa.
        lea = p.locator('.st-card', has_text='Vitrine')
        lea.locator('button', has_text='J’aime').click()
        p.wait_for_selector('.st-card button[aria-pressed="true"]')
        check('❤ 4' in lea.inner_text(), f'{name} : le « J’aime » est compté')
        check(lea.locator('a', has_text='Voir en vrai').get_attribute('href').startswith('https://'), f'{name} : « Voir en vrai » mène au modèle chez son auteur')

        # Proposer son propre dossier.
        prop = p.locator('.st-propose')
        prop.locator('button', has_text='Proposer à la galerie').click(); prop.locator('button', has_text='Confirmer ?').click()
        p.wait_for_selector('.st-card:has-text("Proposé par vous")')
        check(posts('/api/v1/account/site/templates/propose')[-1]['folder'] == '/Public/modeles/vitrine', f'{name} : le dossier choisi est proposé')
        box.screenshot(path=str(OUT / f'modeles-installe-{name}.png'))

        # Revenir au blog.
        back = p.locator('.st-box button', has_text='Revenir à mon blog')
        back.click(); p.locator('.st-box button', has_text='Confirmer ?').click()
        p.wait_for_function("!document.querySelector('.st-card.here')")
        check(TPL['installed'] is None, f'{name} : « Revenir à mon blog » retire le modèle')
        ctx.close()
    br.close()

check(not errors, 'aucune erreur de console : ' + ' | '.join(errors[:3]))
print(f'\n{"RÉUSSI" if not failures else "ÉCHEC"} : {len(failures)} échec(s)')
sys.exit(1 if failures else 0)
