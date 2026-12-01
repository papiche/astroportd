"""Test de fumée navigateur : une seule interface, ORIGIN, pour toutes les UPlanet de la station.

Le Capitaine choisit une autre UPlanet dans le sélecteur de l'en-tête : sa caisse s'ouvre ici (comptes et soldes, qui paie un
hébergement d'ORIGIN, bilan de la semaine, Ğ1Billets dans sa devise), sans changer d'adresse ; revenir à ORIGIN rouvre le cockpit.
Sans la barre de cette UPlanet, la caisse refuse et renvoie aux constellations. Le membre voit, dans Mes Ẑen, son compte de
l'UPlanet voisine (sur cette station, « paie votre hébergement »), sans bouton pour le retirer. Ordinateur et 400 px.

    ~/.astro/bin/python tests/browser/smoke_uplanet.py [dossier-des-captures]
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
STATE['billet_issuer'] = True
WALLETS['mine'] = [dict(here=True, host='station.exemple.org', plane='zen1', hex='aa' * 32, g1pub='g1Alice', email='alice@example.org', name='Monnaie libre', currency='Âstro', symbol='Â', zen_cents=12000, pays_hosting=True)]

with sync_playwright() as pw:
    br = pw.chromium.launch()
    for width, tag in [(1280, 'desktop'), (400, 'mobile')]:
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block'); page = ctx.new_page()
        # Le cockpit d'ORIGIN appelle des API que la station simulée n'a pas (404) : on ne compte que celles de la caisse et de Mes Ẑen.
        page.on('console', lambda m: errors.append(m.text) if m.type == 'error' and not any(x in m.text for x in ('simulé', '403', '404')) else None); page.on('pageerror', lambda e: errors.append(str(e)))
        page.on('response', lambda r: r.status == 404 and any(x in r.url for x in ('uplanet', 'wallets', 'billet', 'money')) and errors.append('404 ' + r.url))
        ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        noscroll = lambda what: check(not page.evaluate('document.documentElement.scrollWidth > document.documentElement.clientWidth'), f'{tag} : pas de défilement horizontal ({what})')

        # 1. Sans la barre de zen1 : pas de zen1 dans le sélecteur, et sa caisse refuse.
        STATE.pop('zen1_captain', None)
        page.goto(f'http://127.0.0.1:{port}/#/cockpit'); page.wait_for_selector('main')
        page.wait_for_timeout(400)
        check(page.locator('#plane').count() == 0, f'{tag} : pas de sélecteur tant qu’on ne tient qu’une UPlanet')
        page.goto(f'http://127.0.0.1:{port}/#/uplanet?p=zen1'); page.wait_for_selector('main .err')
        check('ne tenez pas la barre' in page.inner_text('main .err') and page.locator('main a[href="#/planes"]').count() == 1, f'{tag} : caisse refusée, renvoi aux constellations')

        # 2. Avec la barre : le sélecteur propose « Â Monnaie libre » et ouvre sa caisse ici.
        STATE['zen1_captain'] = 'alice@example.org'
        page.goto(f'http://127.0.0.1:{port}/?r={tag}#/cockpit'); page.wait_for_selector('#plane')
        opts = page.locator('#plane option').all_inner_texts()
        check(opts == ['ORIGIN', 'Â Monnaie libre'], f'{tag} : sélecteur ORIGIN + l’UPlanet tenue ({opts})')
        page.select_option('#plane', 'zen1'); page.wait_for_selector('main .up-head')
        text = page.inner_text('main')
        check('#/uplanet?p=zen1' in page.url, f'{tag} : la caisse s’ouvre ici, sans changer d’adresse')
        check('Monnaie libre' in text and 'Vous en tenez la barre (alice@example.org)' in text, f'{tag} : nom de l’UPlanet et barre tenue')
        check('120.00 Â' in text and '25.50 Â' in text and '145.50 Â' in text and '1 solde(s) pas encore lu(s)' in text, f'{tag} : soldes, total, solde non lu')
        check('paie un hébergement d’ORIGIN' in text and '⚓ Capitaine' in text, f'{tag} : qui paie un hébergement, le Capitaine marqué')
        check('Trésorerie' in text and '33.4 %' in text and 'Dons de temps et de matériel : 42.00 Â' in text, f'{tag} : bilan 3×1/3 de la semaine')
        check(page.locator('main a', has_text='Mes Ğ1Billets en Âstro').get_attribute('href') == '#/billets?plane=zen1', f'{tag} : lien vers les billets de cette devise')
        check(page.input_value('#plane') == 'zen1', f'{tag} : le sélecteur montre l’UPlanet ouverte')
        noscroll('caisse')
        page.screenshot(path=str(OUT / f'uplanet-{tag}.png'), full_page=True)

        # 3. Les billets s'ouvrent d'emblée dans la devise de cette UPlanet.
        page.locator('main a', has_text='Mes Ğ1Billets en Âstro').click(); page.wait_for_timeout(600)
        check(page.input_value('#bs-plane') == 'zen1', f'{tag} : Mes Ğ1Billets présélectionne zen1')

        # 4. Revenir à ORIGIN rouvre le cockpit.
        page.goto(f'http://127.0.0.1:{port}/#/uplanet?p=zen1'); page.wait_for_selector('main .up-head')
        page.select_option('#plane', 'origin'); page.wait_for_timeout(500)
        check(page.url.endswith('#/cockpit'), f'{tag} : ORIGIN rouvre le cockpit')

        # 5. Mes Ẑen du membre : son compte dans l'UPlanet voisine, sur cette station, qui paie son hébergement.
        page.goto(f'http://127.0.0.1:{port}/#/money'); page.wait_for_selector('main .mz-wallets')
        w = page.inner_text('main .mz-wallets')
        check('120.00 Â' in w and 'Sur cette station · UPlanet Monnaie libre' in w and 'paie votre hébergement' in w, f'{tag} : Mes autres monnaies montre le compte de la station ({w!r})')
        check(page.locator('main .mz-wallets button').count() == 0, f'{tag} : rien à retirer pour un compte de cette station')
        noscroll('Mes Ẑen')
        page.screenshot(path=str(OUT / f'uplanet-money-{tag}.png'), full_page=True)
        ctx.close()
    br.close()
srv.shutdown()
check(not errors, f'aucune erreur dans la console ({errors})')
sys.exit(1 if failures else 0)
