"""Test de fumée navigateur de « Payer / Recevoir » par QR (m-pay.js) sur la station simulée, à 400 px et sur ordinateur.

    ~/.astro/bin/python tests/browser/smoke_pay.py [dossier-des-captures]

Vérifie : Mes Ẑen propose Payer et Recevoir ; Recevoir montre un QR, un montant demandé, et dit quand l'argent arrive ;
Payer lit un VRAI QR filmé par une caméra simulée (code « Recevoir » d'une autre station), ouvre l'envoi habituel avec
destinataire et montant remplis, avertit que la personne n'est pas un proche, montre le nom connu de la station (jamais un nom
venu du QR), envoie après deux clics ; un lien ouvert par l'appareil photo mène droit au paiement et reconnaît un proche ;
les QR étrangers sont refusés. Aucune erreur de console, pas de défilement horizontal.
"""
import io, subprocess, sys, tempfile
from pathlib import Path
import qrcode
from PIL import Image
from playwright.sync_api import sync_playwright
from mock_station import *  # noqa: F403 (données et gestionnaire simulés)

OUT = Path(sys.argv[1] if len(sys.argv) > 1 else tempfile.mkdtemp(prefix='astroportd-captures-'))
EF, AB, AA, Z = 'ef' * 32, 'ab' * 32, 'aa' * 32, '12' * 32
srv, port = start()
failures, errors = [], []
def check(cond, msg):
    print(('OK   ' if cond else 'FAIL ') + msg)
    if not cond: failures.append(msg)

# Caméra simulée : une vidéo qui filme le code « Recevoir » d'un membre d'une AUTRE station (seuls clé et montant comptent).
tmp = Path(tempfile.mkdtemp())
code = qrcode.make(f'https://autre.station.example/#/payer?to={EF}&a=7', border=4).get_image().convert('RGB').resize((330, 330), Image.NEAREST)
frame = Image.new('RGB', (640, 480), 'white'); frame.paste(code, (155, 75)); frame.save(tmp / 'qr.png')
subprocess.run(['ffmpeg', '-loglevel', 'error', '-y', '-loop', '1', '-i', str(tmp / 'qr.png'), '-t', '1', '-r', '10', '-pix_fmt', 'yuv420p', str(tmp / 'qr.y4m')], check=True)

with sync_playwright() as pw:
    b = pw.chromium.launch(args=['--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream', f'--use-file-for-fake-video-capture={tmp / "qr.y4m"}'])
    for name, vp in [('mobile', dict(width=400, height=860)), ('desktop', dict(width=1280, height=900))]:
        c = b.new_context(viewport=vp, timezone_id='Europe/Paris', permissions=['camera'])
        c.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        p = c.new_page()
        p.on('pageerror', lambda e: errors.append(str(e)))
        p.on('console', lambda m: m.type == 'error' and 'Service Worker' not in m.text and '400 (Bad Request)' not in m.text and errors.append(m.text))  # 400 : le code expiré, refusé exprès
        STATE['island'] = dict(open=False, promises=[]); STATE['posts'].clear()  # réseau Ğ1 joignable (smoke_island.py couvre l'île)
        STATE['dashboard'] = dict(balance=dict(zen_cents=10000, g1_cents=1000), energy=dict(weeks=3, max_weeks=8, weekly_rent_cents=100), sovereignty=dict(encrypted_files=12))

        # Mes Ẑen : les deux gestes, en évidence.
        p.goto(f'http://127.0.0.1:{port}/#/money'); p.wait_for_selector('main a[href="#/payer"]')
        check(p.is_visible('main a[href="#/recevoir"]'), f'{name} : Mes Ẑen propose Payer et Recevoir')

        # Recevoir : mon QR, un montant, et l'arrivée de l'argent.
        p.click('main a[href="#/recevoir"]'); p.wait_for_selector('.pay-qr img')
        check(p.is_visible('text=Montant au choix de la personne'), f'{name} : sans montant, la personne choisit')
        check('alice@example.org' in p.inner_text('.pay-qr'), f'{name} : mon nom sous le QR')
        p.fill('#pay-amount', '12'); p.click('.pay-form button'); p.wait_for_selector('text=12 Ẑen demandés')
        src = p.get_attribute('.pay-qr img', 'src')
        check(src.startswith('data:image/svg+xml;base64,'), f'{name} : QR affiché en image (aucun script dans le SVG)')
        box = p.locator('.pay-qr img').bounding_box()
        check(box['width'] >= 240, f'{name} : QR assez grand pour être visé ({box["width"]:.0f} px)')
        p.screenshot(path=str(OUT / f'pay-receive-{name}.png'), full_page=True)
        STATE['dashboard']['balance'] = dict(zen_cents=10500, g1_cents=1050)
        p.wait_for_selector('text=Paiement reçu : +5 Ẑen', timeout=12000)
        check(True, f'{name} : « Paiement reçu : +5 Ẑen » quand le solde monte')

        # QR reconnus et refusés (règles de lecture, dans le navigateur).
        got = p.evaluate("""async () => { const { parse } = await import('/ui/m-pay.js'); return [
            parse('https://x.example/#/payer?to=' + 'EF'.repeat(32) + '&a=7'), parse('https://x.example/#/payer?to=' + 'ef'.repeat(32) + '&a=-2'),
            parse('https://x.example/#/cloud?to=' + 'ef'.repeat(32)), parse('https://x.example/#/payer?to=abc'), parse('g1LsRGbH5st3WZfdF2SpknxM12'),
            parse('nostr:npub180cvv07tjdrrgpa0j7j7tmnyl2yr6yr7l8j4s3evf6u64th6gkwsyjh6w6'), parse('npub1abc'),
            parse('https://x.example/#/payer?to=' + 'ef'.repeat(32) + '&p=zen1&a=3'), parse('https://x.example/#/payer?to=' + 'ef'.repeat(32) + '&p=a/b'), parse('https://x.example/#/rencontre?to=' + 'ef'.repeat(32) + '&p=zen1')]; }""")
        check(got[0] == dict(to=EF, a=7, m=None, p=None) and got[1] == dict(to=EF, a=None, m=None, p=None), f'{name} : code « Recevoir » lu (clé en minuscules, montant invalide ignoré)')
        check(got[2] is None and got[3] is None and got[4] is None and got[6] is None, f'{name} : autre page, clé tronquée, adresse Ğ1 seule, npub abîmé : refusés')
        check(got[5] == dict(to='3bf0c63fcb93463407af97a5e5ee64fa883d107ef9e558472c4eb9aaaefa459d', a=None, m=None, p=None), f'{name} : un npub d\'une autre application est accepté')

        check(got[7] == dict(to=EF, a=3, m=None, p='zen1') and got[8]['p'] is None and got[9]['p'] is None, f'{name} : le nom de l’UPlanet d’un code « Recevoir » est lu, mais jamais s’il est mal écrit ni dans un code « rencontre »')

        # Payer en filmant le QR (une seule fois : la caméra simulée est la même pour tout le navigateur).
        if name == 'mobile':
            p.goto(f'http://127.0.0.1:{port}/#/payer'); p.wait_for_selector('.pay-name', timeout=15000)
            check(p.inner_text('.pay-name') == 'efefefef' and p.is_visible('text=Pas encore dans vos proches'), f'{name} : QR filmé → fiche de la personne, nom connu de la station, pas encore proche')
            check(p.evaluate('!document.querySelector(".pay-cam video")?.srcObject'), f'{name} : la caméra s\'éteint dès le code lu')
            p.click('main button:has-text("Payer 7 Ẑen")'); p.wait_for_selector('#credit .cr-form')
            check(p.input_value('#cr-to') == EF and p.input_value('#cr-amount') == '7', f'{name} : QR filmé → destinataire et montant remplis')
            check(p.is_visible('#credit >> text=n\'est pas dans vos proches'), f'{name} : avertit que la personne n\'est pas un proche')
            p.click('#credit button[type=submit]'); p.wait_for_selector('#credit h3')
            check('efefefef' in p.inner_text('#credit .cr-sum'), f'{name} : le récapitulatif montre le nom connu de la station')
            p.screenshot(path=str(OUT / f'pay-scan-{name}.png'), full_page=True)
            p.click('#credit button:has-text("Envoyer 7 Ẑen")'); p.click('#credit button:has-text("Confirmer")')
            p.wait_for_selector('#credit >> text=7 Ẑen envoyés')
            check(any(x[0] == '/api/v1/me/zen/send' and x[1].get('to') == EF and x[1].get('amount_zen') == 7 and x[1].get('confirm') and x[1].get('credit_id') for x in STATE['posts']), f'{name} : envoyé après deux clics, avec identifiant rejouable')
            p.keyboard.press('Escape')
            check(p.is_visible('main button:has-text("Scanner un autre code")'), f'{name} : « Scanner un autre code » pour payer quelqu\'un d\'autre')
            # /scan (Ğ1Billets) partage le lecteur : il filme, lit, et ne prend pas un code « Recevoir » pour un billet.
            p.goto(f'http://127.0.0.1:{port}/scan'); p.click('#cam-on'); p.wait_for_selector('#cam:not([hidden])')
            p.wait_for_selector('#hint:has-text("n’est pas celui d’un billet")', timeout=15000)
            check(True, f'{name} : /scan filme avec le lecteur partagé et refuse un code qui n\'est pas un billet')

        # Lien ouvert par l'appareil photo du téléphone : droit au paiement ; un proche est reconnu.
        p.goto(f'http://127.0.0.1:{port}/#/payer?to={AB}&a=3'); p.wait_for_selector('.pay-name')
        check(p.is_visible('main >> text=Votre proche') and not p.is_visible('main button:has-text("Devenir proches")'), f'{name} : lien direct, fiche d\'un proche (rien à demander)')
        # Se rencontrer avec un proche (même station) : les premières fois ensemble (notre photo et notre dossier, message, visio,
        # fiche du carnet), cochées une fois faites.
        p.goto(f'http://127.0.0.1:{port}/#/rencontre?to={AB}'); p.wait_for_selector('.pay-firsts')
        firsts = p.locator('.pay-first')
        check(firsts.count() == 4 and p.get_attribute('.pay-first[href^="#/ensemble"]', 'href') == f'#/ensemble?peer={AB}', f'{name} : « Et maintenant, ensemble » : quatre gestes, la photo ouvre notre dossier')
        check(p.get_attribute('.pay-first[href^="#/people?c="]', 'href') == '#/people?c=' + '%2F_%2FContacts%2FL%C3%A9a.vcf', f'{name} : sa fiche du carnet s\'ouvre d\'un geste')
        check(not p.is_visible('.pay-first:has-text("Gardiens")'), f'{name} : même station : pas de gardiens proposés (ils tomberaient avec elle)')
        check(all(b['height'] >= 48 for b in [firsts.nth(i).bounding_box() for i in range(4)]), f'{name} : gestes au pouce (≥ 48 px)')
        p.screenshot(path=str(OUT / f'meet-firsts-{name}.png'), full_page=True)
        # Ensemble : dossier commun, photo de vous deux (vraie image envoyée par WebDAV), puis un toucher nomme les visages.
        STATE['dav'] = {k: v for k, v in STATE.setdefault('dav', {}).items() if not k.startswith('/Ensemble/')}; STATE['together_named'] = {}
        p.click('.pay-first[href^="#/ensemble"]'); p.wait_for_selector('text=Avec Léa')
        check(p.get_attribute('a.ck-btn[href^="#/cloud"]', 'href') == '#/cloud?p=%2FEnsemble%2FL%C3%A9a', f'{name} : Ensemble ouvre le dossier commun /Ensemble/Léa')
        img = io.BytesIO(); Image.new('RGB', (64, 48), 'orange').save(img, 'JPEG')
        p.set_input_files('main input[type=file]', files=[dict(name='x.jpg', mimeType='image/jpeg', buffer=img.getvalue())])
        p.wait_for_selector('text=envoyée à Léa')
        put = [k for k in STATE['dav'] if k.startswith('/Ensemble/Léa/')]
        check(len(put) == 1 and put[0].endswith('.jpg'), f'{name} : la photo est déposée dans le dossier commun ({put})')
        p.wait_for_selector('.tg-face', timeout=15000)
        check(p.locator('.tg-face').count() == 2 and p.is_visible('text=Touchez le visage de Léa'), f'{name} : deux visages, « Touchez le visage de Léa »')
        p.screenshot(path=str(OUT / f'together-{name}.png'), full_page=True)
        p.locator('.tg-face').first.click(); p.wait_for_selector('text=Visages reconnus')
        named = sorted((v['name'], v['pubkey']) for v in STATE['together_named'].values())
        check(len(named) == 2 and ('Léa', AB) in named and ('alice', 'aa' * 32) in named, f'{name} : un toucher nomme Léa, et l\'autre visage, c\'est moi ({named})')
        p.go_back(); p.wait_for_selector('.pay-first.done')
        check(p.locator('.pay-first.done').count() >= 1, f'{name} : « notre photo » est cochée au retour')
        # Un proche sur un autre Astroport : devenir gardiens l'un de l'autre, d'un geste.
        p.goto(f'http://127.0.0.1:{port}/#/rencontre?to={"cd" * 32}'); p.wait_for_selector('.pay-firsts')
        p.click('.pay-first:has-text("Gardiens")'); p.wait_for_selector('text=accepte sur son téléphone')
        check(('/api/v1/backup', dict(enabled=True, host='cd' * 32)) in STATE['posts'], f'{name} : autre Astroport : « Gardiens l\'un de l\'autre » demande à Marc d\'être gardien')
        p.goto(f'http://127.0.0.1:{port}/#/payer?to={AB}&a=3'); p.wait_for_selector('.pay-name')
        p.click('main button:has-text("Payer 3 Ẑen")'); p.wait_for_selector('#credit .cr-form')
        check(p.is_visible('#credit >> text=Léa, votre proche') and p.input_value('#cr-amount') == '3', f'{name} : lien direct, proche reconnu, montant rempli')
        p.keyboard.press('Escape')

        # Se rencontrer : depuis Proches ; mon code ; une demande reçue ; chercher dans la constellation ; code scanné.
        MEET.update(mine={AB, 'cd' * 32}, back={AB, 'cd' * 32}, met={}, asks=['34' * 32]); STATE['posts'].clear()
        p.goto(f'http://127.0.0.1:{port}/#/people'); p.wait_for_selector('main a[href="#/rencontre"]')
        p.click('main a[href="#/rencontre"]'); p.wait_for_selector('.pay-qr img')
        check(p.get_attribute('.pay-tabs button[data-v=code]', 'aria-pressed') == 'true', f'{name} : Se rencontrer s\'ouvre sur mon code')
        check(not p.is_visible('text=une photo envoyée au loin ne vaut pas rencontre'), f'{name} : le mode d\'emploi reste replié')
        p.click('main .pay-firsts-h .tip summary')
        check(p.is_visible('text=une photo envoyée au loin ne vaut pas rencontre'), f'{name} : le « ? » dit que le code change (anti-photo)')
        check(p.is_visible('text=au cercle « Ami »'), f'{name} : le « ? » dit qu\'on devient amis, fiche au carnet')
        p.click('main .pay-firsts-h .tip summary')
        p.wait_for_selector('text=Hugo vient de vous ajouter')
        p.screenshot(path=str(OUT / f'meet-code-{name}.png'), full_page=True)
        p.click('main li:has-text("Hugo") button:has-text("Accepter")'); p.wait_for_selector('text=Hugo vient de vous ajouter', state='detached')
        check((f'/api/v1/me/meet/{"34" * 32}', {}) in STATE['posts'], f'{name} : demande acceptée d\'un geste (nomination, sans preuve)')
        p.click('.pay-tabs button[data-v=find]'); p.fill('#meet-q', 'zo'); p.wait_for_selector('.pay-pick')
        check('Zoé' in p.inner_text('.pay-found') and 'autre station' in p.inner_text('.pay-found'), f'{name} : recherche dans la constellation (autre station signalée)')
        p.click('section.card .pay-firsts-h .tip summary')
        check(p.is_visible('text=sans rencontre vérifiée'), f'{name} : la liste dit qu\'elle ne vaut pas rencontre (« ? »)')
        p.click('section.card .pay-firsts-h .tip summary')
        p.click('.pay-pick'); p.wait_for_selector('.pay-name:has-text("Zoé")')
        p.click('main button:has-text("Devenir proches")'); p.wait_for_selector('text=Demande faite'); p.wait_for_selector('.pay-qr img')
        check(MEET['met'][Z] == dict(how='named', verified=False) and p.is_visible('.pay-qr img'), f'{name} : choisie dans la liste → nomination ; mon code s\'affiche pour qu\'elle le scanne')
        p.screenshot(path=str(OUT / f'meet-wait-{name}.png'), full_page=True)
        MEET['back'].add(Z); p.wait_for_selector('main >> text=Votre proche', timeout=10000)
        check(True, f'{name} : « Votre proche » dès que Zoé accepte, sans recharger')
        slot = int(__import__('time').time()) // 120
        p.goto(f'http://127.0.0.1:{port}/#/rencontre?to={EF}&m={slot}.{"cd" * 64}'); p.wait_for_selector('.pay-name')
        check(p.is_visible('text=votre rencontre sera vérifiée'), f'{name} : code « rencontre » scanné : la rencontre sera vérifiée')
        p.click('main button:has-text("Devenir proches")'); p.wait_for_selector('text=Demande faite')
        check((f'/api/v1/me/meet/{EF}', {'proof': f'{slot}.' + 'cd' * 64}) in STATE['posts'] and MEET['met'][EF]['how'] == 'qr', f'{name} : la preuve de présence part avec l\'ajout')
        p.goto(f'http://127.0.0.1:{port}/#/rencontre?to={"56" * 32}&m=1.{"cd" * 64}'); p.wait_for_selector('.pay-name')
        p.click('main button:has-text("Devenir proches")'); p.wait_for_selector('text=ce code a expiré')
        check('56' * 32 not in MEET['mine'], f'{name} : code expiré : dit clairement, rien n\'est ajouté')
        # Mes cercles : défauts (ami réciproque = Ami, suivi sans retour = Contact), ranger d'un geste, effet sur le paiement.
        MEET.update(mine={AB, 'cd' * 32, Z}, back={AB, 'cd' * 32}, ranks={}, met={AB: dict(how='qr', verified=True)})
        MEET['rights'] = {}
        p.goto(f'http://127.0.0.1:{port}/#/people')
        # « Cercles » est un sous-onglet visible de Proches (pas caché dans un menu) : on le trouve sans chercher.
        # Le menu se redessine après la navigation : on lui laisse le temps (machine chargée).
        try: p.wait_for_selector('a[href="#/cercles"]:visible', timeout=10000)
        except Exception: pass
        check(p.is_visible('nav a[href="#/cercles"], .seg a[href="#/cercles"], a[href="#/cercles"]:has-text("Cercles")'), f'{name} : « Cercles » est un onglet visible de Proches')
        p.click('a[href="#/cercles"]:has-text("Cercles")'); p.wait_for_selector('.ci-tower')
        floor = lambda l: p.locator(f'.ci-floor[data-l="{l}"]')
        check(p.locator('.ci-floor').count() == 5 and 'Famille' in floor(5).inner_text() and 'Contact' in floor(1).inner_text(), f'{name} : cinq étages, Famille en haut, Contact en bas')
        check('Léa' in floor(3).locator('.ci-face').first.get_attribute('title') + floor(3).locator('.ci-face').nth(1).get_attribute('title') and floor(1).locator('.ci-face').first.get_attribute('title') == 'Zoé', f'{name} : amis réciproques à l\'étage Ami, suivi sans retour à Contact')
        check(floor(1).locator('.ci-face.pending').count() == 1, f'{name} : lien non réciproque signalé sur le visage')
        check(p.is_visible('text=pas même eux'), f'{name} : l\'écran dit que c\'est privé')
        # Les portes : écrire dès Contact, sonner dès Connaissance, fichiers dès Ami (comportement d'avant les cercles).
        lane = lambda l, i: floor(l).locator('.ci-lane').nth(i)
        check(lane(1, 0).get_attribute('aria-pressed') == 'true' and lane(1, 1).get_attribute('aria-pressed') == 'false' and lane(2, 1).get_attribute('aria-pressed') == 'true' and lane(2, 2).get_attribute('aria-pressed') == 'false' and lane(3, 2).get_attribute('aria-pressed') == 'true', f'{name} : portes par défaut : écrire dès Contact, sonner dès Connaissance, fichiers dès Ami')
        lane(4, 1).click(); p.wait_for_function("document.querySelectorAll('.ci-floor[data-l=\"3\"] .ci-lane')[1] && document.querySelectorAll('.ci-floor[data-l=\"3\"] .ci-lane')[1].getAttribute('aria-pressed') === 'false'")
        check(MEET['rights'] == {'call': 4}, f'{name} : un clic sur un étage règle la porte « sonner » dès Proche')
        lane(2, 1).click(); p.wait_for_function("document.querySelectorAll('.ci-floor[data-l=\"2\"] .ci-lane')[1].getAttribute('aria-pressed') === 'true'")
        check(MEET['rights'] == {}, f'{name} : retour à Connaissance = valeur par défaut, rien de gardé')
        # Un étage se touche : ce qui lui est relié (personnes, échanges, articles réservés, portes).
        floor(3).locator('.ci-name').click(); p.wait_for_selector('.ci-detail:has-text("2 personnes")')
        fc = p.inner_text('.ci-detail')
        check('12 messages envoyés · 6 reçus' in fc and '1 rencontrées en personne' in fc and 'articles réservés' in fc and '✓' in fc, f'{name} : un étage dit ses personnes, ses échanges, ses articles réservés et ses portes')
        # Réglage rapide : « Prudent » règle les trois portes d'un clic, « Équilibré » revient aux valeurs par défaut.
        p.click('.ci-presets button:has-text("Prudent")'); p.wait_for_function("document.querySelector('.ci-presets button[aria-pressed=\"true\"]')?.innerText === 'Prudent'")
        check(MEET['rights'] == {'chat': 3, 'call': 4, 'files': 4}, f'{name} : « Prudent » règle les trois portes')
        p.click('.ci-presets button:has-text("Équilibré")'); p.wait_for_function("document.querySelector('.ci-presets button[aria-pressed=\"true\"]')?.innerText === 'Équilibré'")
        check(MEET['rights'] == {}, f'{name} : « Équilibré » = les valeurs par défaut')
        # Toucher un visage : ce qu'il peut faire ; ▲ ▼ ; glisser vers un autre étage ; flèches du clavier.
        floor(1).locator('.ci-face').first.click(); p.wait_for_selector('.ci-detail .ci-can')
        det = p.inner_text('.ci-detail')
        check('Zoé' in det and '✓' in det and '✗' in det, f'{name} : la fiche dit ce que Zoé peut faire chez moi')
        p.click('.ci-detail button:has-text("Monter")'); p.wait_for_function("document.querySelector('.ci-floor[data-l=\"2\"] .ci-face')")
        check(MEET['ranks'].get(Z) == 2, f'{name} : « Monter » range Zoé en Connaissance')
        src = floor(2).locator('.ci-face').first.bounding_box(); dst = floor(5).bounding_box()
        p.mouse.move(src['x'] + src['width'] / 2, src['y'] + src['height'] / 2); p.mouse.down(); p.mouse.move(dst['x'] + dst['width'] / 2, dst['y'] + dst['height'] / 2, steps=8); p.mouse.up()
        p.wait_for_function("document.querySelector('.ci-floor[data-l=\"5\"] .ci-face')")
        check(MEET['ranks'].get(Z) == 5, f'{name} : glisser un visage vers l\'étage Famille le range en Famille')
        floor(5).locator('.ci-face').first.focus(); p.keyboard.press('ArrowDown'); p.wait_for_function("document.querySelector('.ci-floor[data-l=\"4\"] .ci-face')")
        check(MEET['ranks'].get(Z) == 4, f'{name} : flèche bas au clavier : un étage plus bas')
        p.click('#ci-wot summary')  # la toile de confiance est repliée en bas de Mes cercles
        wot = p.locator('#ci-wot').inner_text()
        check('3 sur 5' in wot and 'Montrez votre code' in wot and 'Léa, Marc, Ana' in wot and 'pas encore actif' in wot, f'{name} : toile de confiance : où j\'en suis, qui me tient, dividende pas encore actif')
        MEET['ranks'].pop(Z, None); MEET['ranks'][AB] = 5  # la suite attend Léa en Famille
        p.screenshot(path=str(OUT / f'circles-{name}.png'), full_page=True)
        STATE['wot'] = dict(member=True, root=False, certs=6, needed=5, reached_pct=90, mutual=4, certifiers=['Léa'], web=dict(members=43, referees=30, roots=4))
        p.reload(); p.wait_for_selector('#ci-wot')
        # Le pli se souvient d'avoir été ouvert (m-fold.js) : on ne l'ouvre que s'il est fermé, sinon le clic le refermerait.
        if not p.locator('#ci-wot').evaluate('d => d.open'): p.click('#ci-wot summary')
        check(p.locator('#ci-wot').evaluate('d => d.open'), f'{name} : le pli de la toile reste ouvert après rechargement')
        check('Vous êtes dans la toile : 6 rencontres' in p.locator('#ci-wot').inner_text(), f'{name} : membre de la toile')
        p.locator('#ci-wot').screenshot(path=str(OUT / f'wot-{name}.png')); STATE.pop('wot')
        p.goto(f'http://127.0.0.1:{port}/#/payer?to={AB}&a=2'); p.wait_for_selector('.pay-level select')
        check(p.input_value('.pay-level select') == '5', f'{name} : la fiche montre son cercle (Famille)')
        p.click('main button:has-text("Payer 2 Ẑen")'); p.wait_for_selector('#credit .cr-form')
        check(p.is_visible('#credit >> text=Léa, votre proche (Famille)'), f'{name} : au paiement, le cercle rassure')
        p.keyboard.press('Escape')
        p.goto(f'http://127.0.0.1:{port}/#/payer?to={"cd" * 32}'); p.wait_for_selector('.pay-level select')
        p.select_option('.pay-level select', '2'); p.wait_for_function("document.querySelector('.pay-level select')?.value === '2'")
        p.click('main button:has-text("Payer")'); p.wait_for_selector('#credit .cr-form')
        check(p.is_visible('#credit >> text=une connaissance'), f'{name} : une connaissance : on prévient de vérifier')
        p.keyboard.press('Escape')
        overflow = p.evaluate('document.documentElement.scrollWidth > window.innerWidth')
        check(not overflow, f'{name} : pas de défilement horizontal')
        c.close()
    b.close()
srv.shutdown()
check(not errors, 'aucune erreur de console : ' + '; '.join(errors[:3]))
print(f'{len(failures)} échec(s)')
sys.exit(1 if failures else 0)
