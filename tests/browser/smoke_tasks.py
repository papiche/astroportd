"""Test de fumée navigateur de la file de traitement (Options de la station) : une tâche abandonnée dit quoi, pour qui, pourquoi
en clair et si relancer peut servir ; on la relance ou on l'oublie une à une. Ordinateur et 400 px, en français et en anglais.

    ~/.astro/bin/python tests/browser/smoke_tasks.py [dossier-des-captures]
"""
import copy
import sys, tempfile
from pathlib import Path
from playwright.sync_api import sync_playwright
import mock_station
from mock_station import *  # noqa: F403

OUT = Path(sys.argv[1] if len(sys.argv) > 1 else tempfile.mkdtemp(prefix='astroportd-captures-'))
srv, port = start()
SAVED = copy.deepcopy(mock_station.ADMIN['tasks'])
errors, failures = [], []
def check(cond, msg):
    print(('OK   ' if cond else 'FAIL ') + msg)
    if not cond: failures.append(msg)

with sync_playwright() as pw:
    br = pw.chromium.launch()
    for width, tag, lang in [(1280, 'desktop', 'fr'), (400, 'mobile', 'fr'), (1280, 'en', 'en')]:
        mock_station.ADMIN['tasks'] = copy.deepcopy(SAVED)
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block'); page = ctx.new_page()
        page.on('console', lambda m: errors.append(m.text) if m.type == 'error' and 'simulé' not in m.text and '404' not in m.text else None); page.on('pageerror', lambda e: errors.append(str(e)))
        ctx.add_init_script(f"localStorage.setItem('basic', btoa('alice@example.org:jeton')); localStorage.setItem('lang', '{lang}')")
        page.goto(f'http://127.0.0.1:{port}/#/options'); page.wait_for_selector('li.task-given')
        items = page.locator('li.task-given')
        first = items.first.inner_text()
        if lang == 'fr':
            check('rapport final.pdf' in first and 'lea@example.org' in first, f'{tag} : la tâche dit quel document et pour qui')
            check('Abandonnée après 1 essai(s) : le serveur répond 403' in first and 'relancer n\'y changera rien' in first, f'{tag} : la raison et ce qu\'elle veut dire')
            check(items.first.locator('button', has_text='Relancer').get_attribute('class') == 'ghost' and 'ghost' not in (items.nth(1).locator('button', has_text='Relancer').get_attribute('class') or ''), f'{tag} : « Relancer » n\'est mis en avant que si cela peut servir')
            check(not page.evaluate('document.documentElement.scrollWidth > document.documentElement.clientWidth'), f'{tag} : pas de défilement horizontal')
            items.first.scroll_into_view_if_needed(); page.screenshot(path=str(OUT / f'tasks-{tag}.png'))
            items.first.locator('button', has_text='Oublier').click(); page.wait_for_function("document.querySelectorAll('li.task-given').length === 1")
            check('Notes' in page.locator('li.task-given').inner_text(), f'{tag} : « Oublier » retire cette tâche, et elle seule')
        else:
            check('Given up after 1 attempt(s)' in first and 'retrying will not help' in first and 'Forget' in first, 'en : la tâche abandonnée est expliquée en anglais : ' + first[:120].replace('\n', ' '))
        ctx.close()
    br.close()

check(not errors, 'aucune erreur de console : ' + str(errors[:3]))
srv.shutdown()
sys.exit(1 if failures else 0)
