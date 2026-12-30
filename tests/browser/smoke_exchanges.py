"""Test de fumée navigateur des échanges de fichiers entre proches : la fiche du carnet montre ce qu'on a reçu de la personne
(avec le dossier), ce qu'on lui a envoyé (déposé ou confié à sa station) et ses portes chez soi ; « Envoyer à des proches »
range les proches par cercle (case « tout l'étage ») et dit honnêtement ce qui est fait et ce qui reste à la station de l'ami.
Ordinateur et 400 px, en français et en anglais.

    ~/.astro/bin/python tests/browser/smoke_exchanges.py [dossier-des-captures]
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
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block'); page = ctx.new_page()
        page.on('console', lambda m: errors.append(m.text) if m.type == 'error' and 'simulé' not in m.text and '400' not in m.text and '404' not in m.text else None); page.on('pageerror', lambda e: errors.append(str(e)))
        ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        noscroll = lambda what: check(not page.evaluate('document.documentElement.scrollWidth > document.documentElement.clientWidth'), f'{tag} : pas de défilement horizontal ({what})')

        # Fiche de Léa : reçu, envoyé, portes.
        page.goto(f'http://127.0.0.1:{port}/#/contacts'); page.wait_for_selector('.ab-list li button')
        page.click('.ab-item:has-text("Léa Martin")'); page.wait_for_selector('.ab-ex .ab-doors')
        ex = page.locator('.ab-ex'); txt = ex.inner_text()
        check('Fichiers échangés' in txt and '1 reçu(s) de sa part' in txt and '1 envoyé(s) par vous' in txt, f'{tag} : la fiche dit ce qui a été échangé, dans chaque sens')
        check(ex.locator('a', has_text='vacances.jpg').get_attribute('href') == '#/cloud?p=%2FPartages%2FDe_Lea', f'{tag} : un fichier reçu mène à son dossier')
        check('confié à sa station' in txt, f'{tag} : un envoi vers une autre station n\'est pas dit « reçu »')
        check(ex.locator('.pill.ok').count() == 2 and '✗' in ex.locator('.pill', has_text='fichiers').inner_text(), f'{tag} : portes ouvertes (écrire, appeler) et fermée (fichiers)')
        noscroll('fiche'); ex.scroll_into_view_if_needed(); page.screenshot(path=str(OUT / f'exchanges-card-{tag}.png'))

        # Envoyer : proches par cercle, « tout l'étage », compte rendu honnête.
        page.goto(f'http://127.0.0.1:{port}/#/cloud'); page.wait_for_selector('ul.files li input[type=checkbox]')
        page.locator('ul.files li input[type=checkbox]').first.check()
        page.click('.fm-selbar button:has-text("Partager…")'); page.click('.fm-share button:has-text("Envoyer à des proches")'); page.wait_for_selector('#send fieldset.send-floor')
        legends = page.locator('#send fieldset.send-floor legend').all_inner_texts()
        check(len(legends) == 2 and 'Famille (1)' in legends[0] and 'Ami (2)' in legends[1], f'{tag} : proches rangés par cercle, du plus proche, étages vides cachés : {legends}')
        page.locator('#sf-floor-3').check()
        check(page.locator('#send input[value="' + 'ab' * 32 + '"]').is_checked() and page.locator('#send input[value="' + 'cd' * 32 + '"]').is_checked() and not page.locator('#send input[value="' + 'ef' * 32 + '"]').is_checked(), f'{tag} : « tout l\'étage » coche l\'étage et lui seul')
        page.locator('#send input[value="' + 'ab' * 32 + '"]').uncheck()
        check(page.evaluate("document.getElementById('sf-floor-3').indeterminate"), f'{tag} : étage à moitié coché montré comme tel')
        page.locator('#send input[value="' + 'ab' * 32 + '"]').check()
        noscroll('envoi'); page.screenshot(path=str(OUT / f'exchanges-send-{tag}.png'))
        page.click('#send button:has-text("Envoyer les fichiers")'); page.wait_for_selector('#send li strong')
        res = page.locator('#send').inner_text()
        check('confié(s) à sa station' in res and 'ne reçoit pas de fichiers de votre part' in res, f'{tag} : « confié » pour l\'ami lointain, refus de Marc dit sans révéler son cercle')
        check('fiche de chaque proche' in res, f'{tag} : l\'écran dit où retrouver ces envois')
        page.screenshot(path=str(OUT / f'exchanges-sent-{tag}.png'))
        ctx.close()

    # En anglais : rien ne reste en français.
    ctx = br.new_context(viewport=dict(width=1280, height=900), service_workers='block'); page = ctx.new_page()
    ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton')); localStorage.setItem('lang', 'en')")
    page.goto(f'http://127.0.0.1:{port}/#/cloud'); page.wait_for_selector('ul.files li input[type=checkbox]')
    page.locator('ul.files li input[type=checkbox]').first.check()
    page.click('.fm-selbar button:has-text("Share…")'); page.locator('.fm-share button', has_text='Send to loved ones').click(); page.wait_for_selector('#send fieldset.send-floor')
    t = page.locator('#send').inner_text()
    check('Send the files' in t and 'Family' in t and 'Envoyer' not in t, 'en : la fenêtre d\'envoi est traduite : ' + t[:120].replace('\n', ' '))
    page.keyboard.press('Escape'); page.click('.fm-selbar button:has-text("Share…")'); page.locator('.fm-share button', has_text='Private secure link').click(); page.wait_for_selector('#share-b input')
    t = page.locator('#share').inner_text()
    check('Magic link' in t and 'valid until' in t and 'Copy' in t and 'Lien' not in t and 'valable' not in t, 'en : le lien magique est traduit : ' + t[:120].replace('\n', ' '))
    check(page.locator('#share-b img').get_attribute('alt').startswith('QR code of the link'), 'en : le QR du lien magique est décrit en anglais')
    page.keyboard.press('Escape')
    page.goto(f'http://127.0.0.1:{port}/#/contacts'); page.wait_for_selector('.ab-list li button')
    page.click('.ab-item:has-text("Léa Martin")'); page.wait_for_selector('.ab-ex .ab-doors')
    t = page.locator('.ab-ex').inner_text()
    check('Files exchanged' in t and 'received from them' in t and 'handed to their station' in t, 'en : la section de la fiche est traduite : ' + t[:120].replace('\n', ' '))
    br.close()

check(not errors, 'aucune erreur de console : ' + str(errors[:3]))
srv.shutdown()
sys.exit(1 if failures else 0)
