"""Test de fumée navigateur : le Capitaine tient la barre de toutes les UPlanet de sa station et émet dans chaque devise.

Constellations : une UPlanet Ẑen ajoutée (« Â Âstro ») attend son Capitaine ; « Prendre la barre » crée son compte là-bas, avec la
même adresse, et montre ses codes une seule fois. Mes Ğ1Billets : on choisit l'UPlanet, la planche part dans cette devise et chaque
billet l'affiche. Ordinateur et 400 px.

    ~/.astro/bin/python tests/browser/smoke_helm.py [dossier-des-captures]
"""
import sys
from pathlib import Path
from playwright.sync_api import sync_playwright
from mock_station import *  # noqa: F403

OUT = Path(sys.argv[1] if len(sys.argv) > 1 else '.')
srv, port = start()
errors, failures = [], []
def check(cond, msg):
    print(('OK   ' if cond else 'FAIL ') + msg)
    if not cond: failures.append(msg)
posts = lambda path: [b for p_, b in STATE['posts'] if p_ == path]
STATE['billet_issuer'] = True

with sync_playwright() as pw:
    br = pw.chromium.launch()
    for width, tag in [(1280, 'desktop'), (400, 'mobile')]:
        STATE.pop('zen1_captain', None)
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block'); page = ctx.new_page()
        page.on('console', lambda m: errors.append(m.text) if m.type == 'error' and 'simulé' not in m.text else None); page.on('pageerror', lambda e: errors.append(str(e)))
        ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        noscroll = lambda what: check(not page.evaluate('document.documentElement.scrollWidth > document.documentElement.clientWidth'), f'{tag} : pas de défilement horizontal ({what})')

        # 1. Constellations : prendre la barre de zen1.
        page.goto(f'http://127.0.0.1:{port}/#/planes'); page.wait_for_selector('main table')
        check('Â Âstro' in page.inner_text('main table'), f'{tag} : la devise de l’UPlanet ajoutée est dite dans la liste')
        check(page.locator('main table img.pl-logo').count() == 1 and page.locator('main table a', has_text='site').get_attribute('href') == 'https://monnaie-libre.fr', f'{tag} : logo et site de l’UPlanet dans la liste')
        page.locator('main button', has_text='Prendre la barre').click(); page.wait_for_selector('main h3:has-text("Vous êtes aussi le Capitaine")')
        text = page.inner_text('main')
        check(posts('/api/v1/station/planes/captain')[-1]['name'] == 'zen1', f'{tag} : la barre de zen1 est demandée')
        check('Vous êtes aussi le Capitaine de « zen1 »' in text and 'Même code PASS et même clé de secours que sur ORIGIN' in text and '4821' not in text, f'{tag} : compte dérivé d’ORIGIN, aucun code à noter')
        check(page.locator('main a', has_text='Ouvrir la caisse').last.get_attribute('href') == '#/constellation?plane=zen1', f'{tag} : la caisse de zen1 s’ouvre ici, dans la même interface')
        check(not any(x in page.inner_text('main') for x in ('8091', '4102', 'Certificats HTTPS', 'Station d’accueil')), f'{tag} : ni port, ni domaine, ni certificat propre à une UPlanet')
        check(page.locator('main button', has_text='Prendre la barre').count() == 0 and page.locator('main table tr', has_text='Monnaie libre').locator('text=vous en êtes Capitaine').count() == 1, f'{tag} : la liste dit que vous êtes Capitaine de zen1')
        row = page.locator('main table tr', has_text='Monnaie libre')
        check(row.locator('a', has_text='Signer la charte').get_attribute('href') == '#/constellation?plane=zen1' and row.locator('a', has_text='Brancher OpenCollective').get_attribute('href') == '#/coop?plane=zen1', f'{tag} : À faire : signer la charte, brancher OpenCollective, chacun avec son lien')
        check(row.locator('a', has_text='Ouvrir la caisse').get_attribute('href') == '#/constellation?plane=zen1', f'{tag} : la caisse s’ouvre depuis sa ligne')
        page.screenshot(path=str(OUT / f'helm-planes-{tag}.png'), full_page=True)
        noscroll('Constellations')

        # 2. Mes Ğ1Billets : choisir l'UPlanet, la planche porte sa devise.
        page.goto(f'http://127.0.0.1:{port}/#/billets'); page.wait_for_selector('#bs-plane')
        opts = page.locator('#bs-plane option').all_inner_texts()
        check(len(opts) == 2 and 'cette UPlanet' in opts[0] and opts[1].startswith('Â Âstro'), f'{tag} : choix entre cette UPlanet et Â Âstro ({opts})')
        page.select_option('#bs-plane', 'zen1'); page.wait_for_timeout(200)
        page.select_option('#bs-count', '2'); page.fill('#bs-amount', '20')
        page.locator('main button', has_text='Créer la planche').click(); page.wait_for_selector('.bs-bill')
        check(posts('/api/v1/billet/issue')[-1].get('plane') == 'zen1', f'{tag} : la planche est demandée dans zen1')
        amts = page.locator('.bs-amt').all_inner_texts()
        check(amts == ['20 Âstro', '20 Âstro'], f'{tag} : chaque billet affiche la devise ({amts})')
        page.locator('main button', has_text='Financer').first.click(); page.wait_for_timeout(300)
        check(posts('/api/v1/billet/fund')[-1].get('plane') == 'zen1', f'{tag} : le financement part dans la même UPlanet')
        page.screenshot(path=str(OUT / f'helm-billets-{tag}.png'), full_page=True)
        noscroll('Mes Ğ1Billets')
        ctx.close()
    br.close()
srv.shutdown()
check(not errors, 'aucune erreur de console : ' + '; '.join(errors[:5]))
print(f'\n{len(failures)} échec(s)'); sys.exit(1 if failures else 0)
