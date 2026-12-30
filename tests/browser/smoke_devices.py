"""Test de fumée navigateur de l'assistant « 📲 Connecter mon appareil » (Moi › Appareils, m-devices-start.js) : API simulée,
fichiers statiques RÉELS de l'interface.

La plateforme est reconnue (Chromium sans tête se dit Linux) et se change d'un geste ; « Créer le jeton de cet appareil » crée
un appareil « compte complet » (fichiers, contacts, agenda), montre le jeton une fois, puis l'étape « Vérifier » se coche au
premier contact ; Android propose DAVx⁵ (F-Droid) et « Ouvrir dans DAVx⁵ » sans jeton dans l'adresse ; « Masquer l'assistant »
tient après un rechargement, le bouton 📲 le rappelle. Ordinateur et téléphone (400 px), aucun défilement horizontal, aucune
erreur de console.

    ~/.astro/bin/python tests/browser/smoke_devices.py [dossier-des-captures]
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

with sync_playwright() as pw:
    br = pw.chromium.launch()
    for width, tag in [(1280, 'desktop'), (400, 'mobile')]:
        STATE['devices'] = []
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block'); page = ctx.new_page()
        page.on('console', lambda m: errors.append(m.text) if m.type == 'error' and 'simulé' not in m.text else None); page.on('pageerror', lambda e: errors.append(str(e))); page.on('response', lambda r: errors.append(f'{r.status} {r.url}') if r.status >= 400 else None)
        ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        noscroll = lambda what: check(not page.evaluate('document.documentElement.scrollWidth > document.documentElement.clientWidth'), f'{tag} : pas de défilement horizontal ({what})')

        # Un appareil est déjà branché (Téléphone de Léa) : l'assistant attend le bouton 📲, qui le rappelle et s'en souvient.
        page.goto(f'http://127.0.0.1:{port}/#/devices'); page.wait_for_selector('button:has-text("Connecter mon appareil")')
        check(page.locator('.dv-start').count() == 0, f'{tag} : avec un appareil déjà branché, l’assistant ne s’impose pas')
        # « ＋ Ajouter un appareil » propose d'abord « Compte complet », sans dossier à choisir ; un autre droit en demande un.
        page.locator('details.ac-add > summary').click()
        check(page.input_value('#dv-mode') == 'account' and not page.locator('#dv-root').is_visible(), f'{tag} : « Compte complet » d’abord, sans dossier')
        page.select_option('#dv-mode', 'write'); check(page.locator('#dv-root').is_visible(), f'{tag} : « Envoi seul » demande un dossier')
        page.locator('details.ac-add > summary').click()
        page.locator('button', has_text='Connecter mon appareil').click(); page.wait_for_selector('.dv-start')
        page.reload(); page.wait_for_selector('.dv-start')
        check(page.locator('.dv-start button[aria-pressed="true"]', has_text='Linux').count() == 1, f'{tag} : la plateforme est reconnue (Linux)')
        check('davs://' in page.inner_text('.dv-start') and page.locator('.dv-start a[href^="https://www.thunderbird.net"]').count() >= 1, f'{tag} : Linux : gestionnaire de fichiers (davs://) et Thunderbird')
        noscroll('assistant')

        # Étape 1 : un jeton « compte complet », montré une fois ; étape 3 cochée au premier contact.
        page.locator('.dv-start button', has_text='Créer le jeton de cet appareil').click(); page.wait_for_selector('.dv-start input.ac-token')
        sent = [b for p, b in STATE['posts'] if p == '/api/v1/devices'][-1]
        check(sent['mode'] == 'account' and sent['label'], f'{tag} : le jeton créé est un appareil « compte complet » nommé')
        check(page.input_value('.dv-start input.ac-token').startswith('dv_') and 'plus jamais affiché' in page.inner_text('.dv-start'), f'{tag} : le jeton est montré une fois')
        page.wait_for_selector('.dv-start p.ok', timeout=9000)
        check('Connecté' in page.inner_text('.dv-start p.ok') and page.locator('.dv-step.done').count() == 2, f'{tag} : « Vérifier » se coche au premier contact')
        check(page.locator('.row', has_text='Compte complet').count() == 1, f'{tag} : la liste dit « Compte complet », révocable')

        # Android : DAVx⁵, et l'adresse qui ouvre DAVx⁵ ne porte pas le jeton.
        page.locator('.dv-start button', has_text='Android').click()
        href = page.get_attribute('.dv-start a[href^="davx5://"]', 'href') or ''
        check(href.startswith('davx5://alice%40example.org@') and 'dv_' not in href, f'{tag} : « Ouvrir dans DAVx⁵ » sans jeton dans l’adresse')
        check(page.locator('.dv-start a[href*="f-droid.org"]').count() == 1, f'{tag} : DAVx⁵ sur F-Droid')
        b = page.locator('.dv-start .dv-steps .btn').first.bounding_box(); check(b and b['height'] >= 48, f'{tag} : boutons au pouce (48 px)')
        noscroll('Android')
        # iPhone : un profil de la station pour les contacts et l'agenda, sans jeton dans l'adresse.
        page.locator('.dv-start button', has_text='iPhone').click()
        href = page.get_attribute('.dv-start a[href*="apple.mobileconfig"]', 'href') or ''
        check(href == '/api/v1/devices/apple.mobileconfig?login=alice%40example.org', f'{tag} : iPhone : « Installer le profil » (sans jeton) : {href}')
        page.locator('.dv-start button', has_text='Android').click()
        page.screenshot(path=str(OUT / f'devices-start-{tag}.png'), full_page=True)

        # Masquer : tient après rechargement ; le bouton 📲 le rappelle.
        page.locator('.dv-start button', has_text='Masquer l’assistant').click()
        check(page.locator('.dv-start').count() == 0, f'{tag} : « Masquer l’assistant » le retire')
        page.reload(); page.wait_for_selector('button:has-text("Connecter mon appareil")')
        check(page.locator('.dv-start').count() == 0, f'{tag} : masqué, il le reste après rechargement')
        page.locator('button', has_text='Connecter mon appareil').click(); page.wait_for_selector('.dv-start')
        check(page.locator('.dv-start').count() == 1, f'{tag} : le bouton 📲 le rappelle')
        ctx.close()
    br.close()
srv.shutdown()
errors = [e for e in errors if 'favicon' not in e]
check(not errors, 'aucune erreur de console ni réponse en échec : ' + '; '.join(errors[:5]))
sys.exit(1 if failures else 0)
