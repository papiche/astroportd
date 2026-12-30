"""Test de fumée navigateur du parcours « PASS oublié » (page publique /pass, alertes de Moi › Sauvegarde et de « Pour vous »).

Côté titulaire : carte refusée, carte reconnue, choix de la personne qui confirme, attente, confirmation, nouveau code (deux fois),
codes différents refusés, fin du parcours. Côté gardien : la demande à confirmer (case « je l'ai reconnu » avant de confirmer),
le refus ; côté titulaire connecté : la demande en cours et « Ce n'est pas moi : annuler ». Ordinateur et 400 px.

    ~/.astro/bin/python tests/browser/smoke_pass.py [dossier-des-captures]
"""
import subprocess, sys, tempfile
from pathlib import Path
import qrcode
from PIL import Image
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
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block', locale='fr-FR'); page = ctx.new_page()
        page.on('console', lambda m: errors.append(m.text) if m.type == 'error' and '400' not in m.text and '401' not in m.text and '403' not in m.text and '404' not in m.text else None); page.on('pageerror', lambda e: errors.append(str(e)))
        noscroll = lambda what: check(not page.evaluate('document.documentElement.scrollWidth > document.documentElement.clientWidth'), f'{tag} : pas de défilement horizontal ({what})')
        STATE['pass'] = STATE['pass_to'] = STATE['pass_done'] = None

        # Le lien sous la fenêtre de connexion mène à /pass.
        page.goto(f'http://127.0.0.1:{port}/'); page.wait_for_load_state('networkidle')
        check(page.locator('#login-2 a[href="/pass"]').count() == 1, f'{tag} : lien « PASS oublié ? » sous la connexion')

        page.goto(f'http://127.0.0.1:{port}/pass'); page.wait_for_selector('#card')
        check(page.locator('#who').is_hidden() and page.locator('#np').is_hidden(), f'{tag} : au départ, seule la carte est demandée')
        noscroll('départ'); page.screenshot(path=str(OUT / f'pass-0-{tag}.png'), full_page=True)

        # Une carte inconnue : l'erreur est dite, rien d'autre ne s'ouvre.
        page.fill('#card', 'astro-share:v1|bob@example.org|xx'); page.click('#check')
        page.wait_for_function("document.querySelector('#err').textContent.length > 0")
        check('aucun compte' in page.locator('#err').inner_text() and page.locator('#who').is_hidden(), f'{tag} : carte inconnue refusée')

        # La carte d'Alice : Léa (gardienne, en ligne) et le Capitaine sans nom public.
        page.fill('#card', PASS_CARD); page.click('#check'); page.wait_for_selector('#who:not([hidden])')
        items = page.locator('#list li').all_inner_texts()
        check(len(items) == 2 and '🟢' in items[0] and 'Léa' in items[0] and 'gardien' in items[0], f'{tag} : Léa, gardienne en ligne')
        check('Capitaine de votre station' in items[1] and '⚪' in items[1], f'{tag} : le Capitaine sans nom public est nommé par son rôle')
        check('3 demande' in page.locator('#rs').inner_text() and page.locator('#err').inner_text() == '', f'{tag} : demandes restantes dites, erreur effacée')
        check(page.locator('#need2').is_hidden() and page.locator('#nobody').is_hidden(), f'{tag} : pas de règle des deux gardiens pour un membre')
        noscroll('qui confirme'); page.screenshot(path=str(OUT / f'pass-1-{tag}.png'), full_page=True)

        # Demander à Léa : en attente, plus de bouton pour elle, l'autre reste possible.
        page.click('#list li:first-child button'); page.wait_for_function("document.querySelector('#rs').textContent.includes('En attente')")
        items = page.locator('#list li').all_inner_texts()
        check('alerte envoyée' in items[0] and page.locator('#list li:first-child button').count() == 0 and page.locator('#list li:nth-child(2) button').count() == 1, f'{tag} : Léa prévenue, le Capitaine reste possible')
        check(page.locator('#np').is_hidden(), f'{tag} : pas de nouveau code avant confirmation')
        noscroll('en attente'); page.screenshot(path=str(OUT / f'pass-2-{tag}.png'), full_page=True)

        # Léa confirme : la page le voit seule (relecture toutes les 5 s) et ouvre le choix du code.
        STATE['pass'] = 'approved'
        page.wait_for_selector('#np:not([hidden])', timeout=8000)
        check('Confirmé' in page.locator('#rs').inner_text() and 'a confirmé' in page.locator('#list li:first-child').inner_text(), f'{tag} : confirmation vue sans recharger')
        check(page.evaluate("document.activeElement.id") == 'np-t', f'{tag} : le regard est porté sur le choix du code')
        check(page.locator('#list button').count() == 0, f'{tag} : plus personne à demander une fois confirmé')
        noscroll('confirmé'); page.screenshot(path=str(OUT / f'pass-3-{tag}.png'), full_page=True)

        # Deux codes différents, puis un code trop simple, puis le bon.
        page.fill('#p1', '4826'); page.fill('#p2', '4827'); page.click('#save')
        check('différents' in page.locator('#err').inner_text() and STATE['pass_done'] is None, f'{tag} : deux codes différents refusés')
        page.fill('#p1', '1111'); page.fill('#p2', '1111'); page.click('#save')
        page.wait_for_function("document.querySelector('#err').textContent.includes('simple')")
        check(STATE['pass_done'] is None, f'{tag} : code trop simple refusé par la station')
        page.fill('#p1', '4826'); page.fill('#p2', '4826'); page.click('#save'); page.wait_for_selector('#done:not([hidden])')
        check(STATE['pass_done'] == '4826' and page.locator('#f').is_hidden() and page.locator('#np').is_hidden() and page.locator('#who').is_hidden(), f'{tag} : nouveau code enregistré, le reste se referme')
        check(page.input_value('#card') == '' and page.locator('#done a[href="/"]').count() == 1, f'{tag} : la carte est effacée de la page, lien pour se connecter')
        noscroll('fait'); page.screenshot(path=str(OUT / f'pass-4-{tag}.png'), full_page=True)
        ctx.close()

        # Côté gardienne (connectée) : la demande d'Alice, dans « Pour vous » et dans Moi › Sauvegarde.
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block', locale='fr-FR'); page = ctx.new_page()
        page.on('pageerror', lambda e: errors.append(str(e)))
        ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        STATE['backup'] = dict(mine=None, friends=[], hosting=[], share=None, pass_confirm=[dict(owner='cd' * 32, label='Alice', station='ici', at=1790000000, captain=False)], pass_reset=None)
        page.goto(f'http://127.0.0.1:{port}/#/'); page.wait_for_selector('.hm-news')
        check('Alice a oublié son code PASS' in page.locator('.hm-news').inner_text(), f'{tag} : la demande d’Alice dans « Pour vous »')
        page.goto(f'http://127.0.0.1:{port}/#/backup'); page.wait_for_selector('section[role=alert]')
        alert = page.locator('section[role=alert]', has_text='a oublié son code PASS')
        yes = alert.locator('button', has_text='Confirmer que c')
        check(yes.is_disabled(), f'{tag} : « Confirmer » attend la case « je l’ai reconnu(e) »')
        noscroll('gardienne'); page.screenshot(path=str(OUT / f'pass-guardian-{tag}.png'), full_page=True)
        alert.locator('input[type=checkbox]').check()
        check(yes.is_enabled(), f'{tag} : la case cochée ouvre « Confirmer »')
        n = len(STATE['posts']); yes.click(); page.wait_for_timeout(400)
        sent = [b for p, b in STATE['posts'][n:] if p == '/api/v1/backup/pass-reset']
        check(sent == [dict(op='answer', owner='cd' * 32, accept=True)], f'{tag} : la confirmation part, sans rien d’autre')
        n = len(STATE['posts']); alert.locator('button', has_text='Ce n').click(); page.wait_for_timeout(400)
        sent = [b for p, b in STATE['posts'][n:] if p == '/api/v1/backup/pass-reset']
        check(sent == [dict(op='answer', owner='cd' * 32, accept=False)], f'{tag} : le refus part')

        # Côté titulaire encore connecté ailleurs : la demande en cours et l'annulation.
        STATE['backup'] = dict(mine=None, friends=[], hosting=[], share=None, pass_confirm=[], pass_reset=dict(at=1790000000, expires_at=1790001800, asked=['Léa'], confirmed=0, need=1))
        page.goto(f'http://127.0.0.1:{port}/#/'); page.reload(); page.wait_for_selector('.hm-news')
        check('carte de secours sert à demander un nouveau code PASS' in page.locator('.hm-news').inner_text(), f'{tag} : la demande en cours dans « Pour vous »')
        page.goto(f'http://127.0.0.1:{port}/#/backup'); page.wait_for_selector('section[role=alert]')
        mine = page.locator('section[role=alert]', has_text='nouveau code PASS est en cours')
        check('Léa' in mine.inner_text(), f'{tag} : à qui la confirmation est demandée')
        noscroll('titulaire'); page.screenshot(path=str(OUT / f'pass-owner-{tag}.png'), full_page=True)
        n = len(STATE['posts']); b = mine.locator('button', has_text='Ce n'); b.click(); page.wait_for_timeout(200)
        armed = mine.locator('button', has_text='Confirmer ?')
        check(armed.count() == 1 and not [1 for p, _ in STATE['posts'][n:] if p == '/api/v1/backup/pass-reset'], f'{tag} : « Ce n’est pas moi » demande une confirmation')
        armed.click(); page.wait_for_timeout(400)
        sent = [b for p, b in STATE['posts'][n:] if p == '/api/v1/backup/pass-reset']
        check(sent == [dict(op='cancel')], f'{tag} : l’annulation part après confirmation')
        ctx.close()
    br.close()

    # Caméra : un VRAI QR de la carte filmé par une caméra simulée, dans un navigateur SANS BarcodeDetector (comme Firefox,
    # Safari ou Chrome sous Linux) : le lecteur partagé (jsQR) lit la carte et la vérifie seul. Puis une page hors https :
    # le bouton reste là et dit pourquoi la caméra ne s'ouvre pas.
    tmp = Path(tempfile.mkdtemp())
    code = qrcode.make(PASS_CARD, border=4).get_image().convert('RGB').resize((420, 420), Image.NEAREST)
    frame = Image.new('RGB', (640, 480), 'white'); frame.paste(code, (110, 30)); frame.save(tmp / 'qr.png')
    subprocess.run(['ffmpeg', '-loglevel', 'error', '-y', '-loop', '1', '-i', str(tmp / 'qr.png'), '-t', '1', '-r', '10', '-pix_fmt', 'yuv420p', str(tmp / 'qr.y4m')], check=True)
    br = pw.chromium.launch(args=['--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream', f'--use-file-for-fake-video-capture={tmp / "qr.y4m"}'])
    for width, tag in [(400, 'mobile'), (1280, 'desktop')]:
        STATE['pass'] = STATE['pass_to'] = STATE['pass_done'] = None
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block', locale='fr-FR', permissions=['camera'])
        ctx.add_init_script('delete window.BarcodeDetector')
        page = ctx.new_page(); page.on('pageerror', lambda e: errors.append(str(e)))
        page.goto(f'http://127.0.0.1:{port}/pass'); page.wait_for_selector('#card')
        check(page.locator('#scan').is_visible(), f'{tag} : « Scanner le QR » proposé sans BarcodeDetector')
        page.click('#scan')
        page.wait_for_selector('#who:not([hidden])', timeout=10000)
        check(page.locator('#card').input_value() == PASS_CARD, f'{tag} : la carte filmée est lue (jsQR) et vérifiée seule')
        check(page.locator('#cam').is_hidden() and page.evaluate('!document.querySelector("#cam").srcObject'), f'{tag} : la caméra s\'éteint dès la carte lue')
        check(page.locator('#scan').inner_text() == 'Scanner le QR avec la caméra', f'{tag} : le bouton retrouve son libellé')
        page.screenshot(path=str(OUT / f'pass-cam-{tag}.png'), full_page=True)
        # Moi › Sauvegarde : la photo de la carte imprimée est lue elle aussi sans BarcodeDetector, et vérifiée.
        page.evaluate("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        STATE['backup'] = dict(mine=None, friends=[], hosting=[], share=None, pass_confirm=[], pass_reset=None)
        page.goto(f'http://127.0.0.1:{port}/#/backup'); page.wait_for_selector('#bk-rescue summary')
        page.locator('#bk-rescue summary', has_text='Ma carte de secours P1').click()
        photo = page.locator('#bk-rescue input[type=file]')
        check(photo.count() == 1, f'{tag} : « Lire le QR de la carte » proposé sans BarcodeDetector')
        n = len(STATE['posts']); photo.set_input_files(str(tmp / 'qr.png')); page.wait_for_timeout(1500)
        sent = [b for p, b in STATE['posts'][n:] if p == '/api/v1/backup/pass-reset']
        check(sent == [dict(op='card-seen', card=PASS_CARD)], f'{tag} : la photo de la carte est lue (jsQR) et vérifiée')
        # /restore (station détruite, autre Astroport) : la même carte filmée s'ajoute au champ et rouvre une demande aux gardiens.
        page.evaluate("localStorage.removeItem('basic')")
        page.goto(f'http://127.0.0.1:{port}/restore'); page.wait_for_selector('#card')
        check(page.locator('#scan').is_visible(), f'{tag} : /restore propose la caméra sans BarcodeDetector')
        n = len(STATE['posts']); page.click('#scan')
        page.wait_for_function('document.querySelector("#card").value.length > 0', timeout=10000)
        check(page.locator('#card').input_value() == PASS_CARD, f'{tag} : /restore lit la carte filmée (jsQR)')
        page.wait_for_timeout(500)
        check([b for p, b in STATE['posts'][n:] if p == '/api/v1/restore/ask'] == [dict(card=PASS_CARD, send=False)], f'{tag} : /restore relit l’état de la demande aux gardiens')
        check(page.locator('#scan').inner_text() == 'Arrêter la caméra', f'{tag} : une seule part lue, la caméra attend la suivante')
        page.click('#scan')
        check(page.locator('#cam').is_hidden() and page.locator('#scan').inner_text() == 'Scanner le QR avec la caméra', f'{tag} : « Arrêter la caméra » l’éteint')
        ctx.close()
    ctx = br.new_context(viewport=dict(width=400, height=900), service_workers='block', locale='fr-FR')
    ctx.add_init_script("Object.defineProperty(window, 'isSecureContext', { value: false })")
    page = ctx.new_page(); page.on('pageerror', lambda e: errors.append(str(e)))
    page.goto(f'http://127.0.0.1:{port}/pass'); page.wait_for_selector('#card'); page.click('#scan')
    check('https' in page.locator('#err').inner_text() and page.locator('#cam').is_hidden(), 'hors https : le bouton dit pourquoi la caméra ne s\'ouvre pas')
    ctx.close(); br.close()

srv.shutdown()
for e in errors: print('ERREUR console :', e)
print(f'{len(failures)} échec(s)'); sys.exit(1 if failures or errors else 0)
