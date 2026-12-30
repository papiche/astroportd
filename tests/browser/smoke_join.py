"""Test de fumée navigateur de l'étape 2 : rejoindre une UPlanet ẐEN sans convertir la station.

Constellations : se dire candidate (annoncé dans la balise), parrainer une station dans une UPlanet ẐEN de la station (jeton à
usage unique, à copier), coller un jeton pour rejoindre. Essaim : une station candidate porte un repère, et sa fiche donne son mot
et « Écrire au Capitaine ». Ordinateur et 400 px.

    ~/.astro/bin/python tests/browser/smoke_join.py [dossier-des-captures]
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
# Une station de l'essaim se dit candidate (balise : candidate:zen, candidate:note, candidate:contact).
CONSTELLATION['nodes'][2].update(candidate=True, candidate_note='2 To libres, fibre', contact='cc' * 32)

with sync_playwright() as pw:
    br = pw.chromium.launch()
    for width, tag in [(1280, 'desktop'), (400, 'mobile')]:
        STATE.pop('candidate', None)
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block'); page = ctx.new_page()
        page.on('console', lambda m: errors.append(m.text) if m.type == 'error' and 'simulé' not in m.text else None); page.on('pageerror', lambda e: errors.append(str(e)))
        ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        noscroll = lambda what: check(not page.evaluate('document.documentElement.scrollWidth > document.documentElement.clientWidth'), f'{tag} : pas de défilement horizontal ({what})')

        # 1. Constellations : candidature, parrainage, jeton.
        page.goto(f'http://127.0.0.1:{port}/#/planes'); page.wait_for_selector('#pl-cand')
        page.fill('#pl-cand-note', '2 To libres, fibre'); page.locator('label[for=pl-cand]').click(); page.wait_for_timeout(300)
        check(posts('/api/v1/station/candidate')[-1] == {'on': True, 'note': '2 To libres, fibre'}, f'{tag} : candidature annoncée d’un geste, avec son mot')
        page.locator('main button', has_text='Parrainer une station').first.click(); page.wait_for_selector('textarea[aria-label="Jeton de parrainage"]')
        check(posts('/api/v1/station/planes/sponsor')[-1] == {'name': 'zen1'} and page.input_value('textarea[aria-label="Jeton de parrainage"]').startswith('astro-join:v1|') and 'Usage unique, valable 24 h' in page.inner_text('main') and 'ab12cd34' in page.inner_text('main'), f'{tag} : jeton de parrainage pour zen1, usage unique, empreinte à comparer')
        page.screenshot(path=str(OUT / f'join-planes-{tag}.png'), full_page=True)
        noscroll('Constellations')
        join = page.locator('form', has=page.locator('h3', has_text='Rejoindre une UPlanet'))
        check(join.locator('textarea[aria-label="Jeton de parrainage ou swarm.key reçu"]').get_attribute('placeholder').startswith('astro-join:v1|') and 'même PASS' in join.inner_text(), f'{tag} : rejoindre, le geste courant : on colle le jeton reçu, même PASS')
        check(page.locator('details.pl-found:not([open])').count() == 1, f'{tag} : fonder une UPlanet est replié (rare)')
        join.locator('textarea').fill('astro-join:v1|https://marraine.exemple.org|' + 'ab' * 16 + '|AA'); join.locator('input[aria-label="Nom de l’UPlanet sur cette station"]').fill('astro')
        join.locator('button', has_text='Rejoindre').click(); page.wait_for_timeout(400)
        sent = posts('/api/v1/station/planes')[-1]
        check(sent.get('name') == 'astro' and sent.get('swarm_key', '').startswith('astro-join:v1|') and set(sent) == {'name', 'swarm_key'}, f'{tag} : rejoindre envoie le nom et le jeton, rien d’autre ({sorted(sent)})')
        page.locator('label[for=pl-cand]').click(); page.wait_for_timeout(300)
        check(posts('/api/v1/station/candidate')[-1]['on'] is False, f'{tag} : candidature retirée d’un geste')

        # 2. Essaim : la station candidate, son mot, écrire à son Capitaine.
        page.goto(f'http://127.0.0.1:{port}/#/mesh'); page.wait_for_selector('.ms-node')
        card = page.locator('.ms-node', has_text='Candidate ẐEN')
        check(card.count() == 1, f'{tag} : une seule station porte le repère « Candidate ẐEN »')
        card.click(); page.wait_for_selector('dialog.ms-sheet[open]')
        sheet = page.locator('dialog.ms-sheet')
        link = sheet.locator('a.btn', has_text='Écrire au Capitaine')
        check('2 To libres, fibre' in sheet.inner_text() and link.get_attribute('href') == '#/chat?peer=' + 'cc' * 32, f'{tag} : la fiche donne son mot et mène à la discussion avec son Capitaine')
        page.screenshot(path=str(OUT / f'join-swarm-{tag}.png'))
        ctx.close()
    br.close()
srv.shutdown()
check(not errors, 'aucune erreur de console : ' + '; '.join(errors[:5]))
print(f'\n{len(failures)} échec(s)'); sys.exit(1 if failures else 0)
