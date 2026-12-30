"""Test de fumée navigateur des Sources (reprise depuis un autre serveur WebDAV) : on parcourt le serveur dossier par dossier
et on coche ce qu'on veut reprendre ; un comptage (aperçu) ne se fait jamais passer pour une copie ; les dossiers d'une source
enregistrée se changent depuis sa carte. Ordinateur et 400 px.

    ~/.astro/bin/python tests/browser/smoke_sources.py [dossier-des-captures]
"""
import json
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

with sync_playwright() as pw:
    br = pw.chromium.launch()
    for width, tag in [(1280, 'desktop'), (400, 'mobile')]:
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block'); page = ctx.new_page()
        page.on('console', lambda m: errors.append(m.text) if m.type == 'error' and 'simulé' not in m.text and '404' not in m.text else None); page.on('pageerror', lambda e: errors.append(str(e)))
        ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        sent = []
        page.on('request', lambda r: sent.append((r.url.split('/api/v1/pull')[-1], r.post_data)) if '/api/v1/pull/' in r.url and r.method == 'POST' else None)
        noscroll = lambda what: check(not page.evaluate('document.documentElement.scrollWidth > document.documentElement.clientWidth'), f'{tag} : pas de défilement horizontal ({what})')
        page.goto(f'http://127.0.0.1:{port}/#/cloud?p=%2F&m=sources'); page.wait_for_selector('section.card h2:has-text("NextCloud")')

        card = page.locator('section.card').filter(has=page.get_by_role('heading', name='NextCloud', exact=True))
        txt = card.inner_text()
        check('Rien n\'a encore été copié' in txt and '31302 fichier(s) à copier' in txt and 'repris' not in txt.split('Compté')[1][:40], f'{tag} : un comptage ne se fait pas passer pour une copie')
        check('Photos/Vacances' in txt, f'{tag} : la carte dit quels dossiers sont repris')
        check(card.locator('button', has_text='Copier dans mon uCloud').count() == 1 and card.locator('button', has_text='Compter sans copier').count() == 1, f'{tag} : des boutons qui disent ce qu\'ils font')
        noscroll('cartes')

        # Ajouter : se connecter, parcourir, cocher.
        page.fill('#src-url', 'https://cloud.example/remote.php/dav/files/fred'); page.fill('#src-user', 'fred'); page.fill('#src-pass', 'secret')
        page.click('button:has-text("Parcourir le serveur")'); page.wait_for_selector('.src-ex ul.files li')
        check(page.locator('.src-ex ul.files li').count() == 3, f'{tag} : la racine du serveur montre ses dossiers')
        page.click('.src-ex button.link:has-text("Photos")'); page.wait_for_selector('.src-ex button.link:has-text("Vacances")')
        page.click('.src-ex button.link:has-text("Vacances")'); page.wait_for_selector('.src-ex button.link:has-text("Été")')
        check('Photos' in page.locator('.src-ex .crumbs').inner_text() and 'Vacances' in page.locator('.src-ex .crumbs').inner_text(), f'{tag} : le fil d\'Ariane suit la descente')
        page.locator('.src-ex li', has_text='Été').locator('input').check()
        page.click('.src-ex .crumbs button:has-text("Photos")'); page.wait_for_selector('.src-ex button.link:has-text("2019")')
        page.locator('.src-ex li', has_text='2019').locator('input').check()
        check('Dossiers cochés (2)' in page.locator('form.card').inner_text(), f'{tag} : les dossiers cochés restent cochés d\'un dossier à l\'autre')
        noscroll('explorateur'); page.locator('.src-ex').scroll_into_view_if_needed(); page.screenshot(path=str(OUT / f'sources-browse-{tag}.png'))
        page.click('button[type=submit]:has-text("Vérifier et ajouter")'); page.wait_for_timeout(500)
        browse = [json.loads(b) for u, b in sent if u == '/browse']
        check(any(b.get('path') == 'Photos/Vacances' and b.get('username') == 'fred' for b in browse), f'{tag} : l\'explorateur lit chaque dossier avec les identifiants saisis')
        runs = [json.loads(b) for u, b in sent if u == '/run']
        check(any(r.get('dry_run') for r in runs), f'{tag} : après l\'ajout, la station compte d\'abord (rien n\'est copié)')

        # Changer les dossiers d'une source enregistrée.
        card.locator('button', has_text='Choisir les dossiers').click(); page.wait_for_selector('.src-ex li:has-text("Vacances")')
        check('🏠 Photos' in page.locator('.src-ex .crumbs').inner_text(), f'{tag} : l\'explorateur part de la racine de la source')
        check(page.locator('.src-ex li', has_text='Vacances').locator('input').is_checked(), f'{tag} : les dossiers déjà repris sont cochés')
        page.locator('.src-ex').scroll_into_view_if_needed(); page.screenshot(path=str(OUT / f'sources-edit-{tag}.png'))
        page.locator('.src-ex li', has_text='2020').locator('input').check()
        page.click('button:has-text("Enregistrer")'); page.wait_for_timeout(400)
        folders = [json.loads(b) for u, b in sent if u == '/folders']
        check(folders and folders[-1] == {'id': 's2', 'include': ['Vacances', '2020']}, f'{tag} : les dossiers choisis sont enregistrés : {folders}')
        ctx.close()
    br.close()

check(not errors, 'aucune erreur de console : ' + str(errors[:3]))
srv.shutdown()
sys.exit(1 if failures else 0)
