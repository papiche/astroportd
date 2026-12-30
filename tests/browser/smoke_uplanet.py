"""Test de fumée navigateur : une seule interface, ORIGIN, pour toutes les UPlanet de la station.

Économie se règle UPlanet par UPlanet : le Capitaine en choisit une au-dessus des sous-onglets (Caisse, Coopérative, Île Ğ1),
qui la gardent (`?plane=`). Sa caisse (comptes et soldes, qui paie un hébergement d'ORIGIN, bilan de la semaine, Ğ1Billets dans
sa devise, charte à signer), sa coopérative et son île Ğ1 se pilotent ici, sans changer d'adresse ; ORIGIN garde le sous-onglet.
Sans la barre de cette UPlanet, la caisse refuse et renvoie aux constellations. Le membre voit, dans Mes Ẑen, son compte de
l'UPlanet voisine (sur cette station, « paie votre hébergement »), sans bouton pour le retirer. Ordinateur et 400 px.

    ~/.astro/bin/python tests/browser/smoke_uplanet.py [dossier-des-captures]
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

        # 1. Sans la barre de zen1 : pas de choix d'UPlanet dans Économie, et sa caisse refuse (l'ancienne adresse y mène).
        STATE.pop('forgotten', None); STATE.pop('zen1_captain', None); STATE.pop('zen1_charter', None); STATE.pop('zen1_oc', None); ISLAND_ZEN1['open'] = False
        page.goto(f'http://127.0.0.1:{port}/#/ile'); page.wait_for_selector('main h2')
        page.wait_for_timeout(400)
        check(page.locator('#plane').count() == 0, f'{tag} : pas de choix d’UPlanet tant qu’on n’en tient qu’une')
        page.goto(f'http://127.0.0.1:{port}/#/uplanet?p=zen1'); page.wait_for_selector('main .err')
        check('#/constellation?p=zen1' in page.url and 'ne tenez pas la barre' in page.inner_text('main .err') and page.locator('main a[href="#/planes"]').count() == 1, f'{tag} : caisse refusée, renvoi aux UPlanet')

        # 2. Avec la barre : Économie propose « ORIGIN » et « Â Monnaie libre » au-dessus de ses sous-onglets.
        STATE['zen1_captain'] = 'alice@example.org'
        page.goto(f'http://127.0.0.1:{port}/?r={tag}#/cockpit'); page.wait_for_selector('main h2'); page.wait_for_timeout(300)
        check(page.locator('#plane').count() == 0, f'{tag} : Santé vaut pour toute la station, sans choix d’UPlanet')
        page.goto(f'http://127.0.0.1:{port}/#/ile'); page.wait_for_selector('.pick #plane')
        opts = page.locator('#plane option').all_inner_texts()
        check(opts == ['Ẑ Ẑen · ORIGIN', 'Â Âstro · Monnaie libre'], f'{tag} : choix ORIGIN + l’UPlanet tenue, chaque monnaie nommée de la même façon ({opts})')
        page.select_option('#plane', 'zen1'); page.wait_for_selector('main h2:text-is("Île fermée"), main .big:text-is("Île fermée")'); page.wait_for_timeout(300)
        check(page.url.endswith('#/ile?plane=zen1') and page.input_value('#plane') == 'zen1', f'{tag} : changer d’UPlanet garde le sous-onglet ({page.url})')
        segs = page.locator('nav.segs a')
        check(segs.all_inner_texts() == ['Caisse', 'Coopérative', 'Ğ1Billets', 'Île Ğ1', 'Hébergement'] and all((segs.nth(i).get_attribute('href') or '').endswith('?plane=zen1') for i in range(5)), f'{tag} : les sous-onglets gardent l’UPlanet choisie ({segs.all_inner_texts()})')
        # L'île de zen1, pilotée d'ici : ouverte chez elle, pas chez ORIGIN.
        page.locator('main button', has_text='Ouvrir l').click(); page.locator('main button', has_text='Confirmer ?').click(); page.wait_for_timeout(500)
        check(any(p_ == '/api/v1/station/uplanet/zen1/island/open' for p_, _ in STATE['posts']) and ISLAND_ZEN1['open'] and 'Île ouverte' in page.inner_text('main'), f'{tag} : île de zen1 ouverte depuis ORIGIN')
        noscroll('île de zen1')
        page.click('nav.segs a:text-is("Caisse")'); page.wait_for_selector('main .up-head')
        text = page.inner_text('main')
        check('#/constellation?plane=zen1' in page.url and page.input_value('#plane') == 'zen1', f'{tag} : la Caisse de zen1')
        check('Monnaie libre' in text and 'Vous en tenez la barre (alice@example.org)' in text, f'{tag} : nom de l’UPlanet et barre tenue')
        check('120,00 Â' in text and '25,50 Â' in text and '145,50 Â' in text and '1 solde(s) pas encore lu(s)' in text, f'{tag} : soldes, total, solde non lu')
        check('paie un hébergement d’ORIGIN' in text and '⚓ Capitaine' in text, f'{tag} : qui paie un hébergement, le Capitaine marqué')
        check('Trésorerie' in text and '33.4 %' in text and 'Dons de temps et de matériel : 42,00 Â' in text, f'{tag} : bilan 3×1/3 de la semaine')
        check(page.locator('main a', has_text='Mes Ğ1Billets en Âstro').get_attribute('href') == '#/billets?plane=zen1', f'{tag} : lien vers les billets de cette devise')
        check(page.locator('main a', has_text='Offrir un portefeuille à un ami').get_attribute('href') == '#/members?offer=zen1', f'{tag} : ouvrir un compte mène à l’offre de portefeuille de cette UPlanet')
        give = page.locator('main .up-give a')
        check(give.count() == 2 and give.first.get_attribute('href') == 'https://opencollective.com/astro/contribute/membre-1' and give.first.get_attribute('target') == '_blank', f'{tag} : liens OpenCollective publiés, adhésion d’abord')
        # Le même écran que la caisse d'ORIGIN : l'économie en mouvement et les portefeuilles de la coopérative, par son guichet.
        check('L\'économie en mouvement' in text and 'Portefeuilles de la coopérative' in text and 'UPLANETNAME_TREASURY' in text, f'{tag} : carte animée et portefeuilles de zen1, comme pour ORIGIN')
        rc = page.inner_text('main #cs-recon')
        check('Rapprochement des virements' in rc and '4 rapprochée(s) · 1 en attente · 2 non jugeable(s)' in rc and 'clé peut-être compromise' in rc and '15,00 Ğ1' in rc and 'UPLANETNAME_TREASURY' in rc, f'{tag} : rapprochement : la sortie inexpliquée, nommée par son portefeuille')
        check('En attente des intentions d\'une station sœur' in rc and '60 min de retard' in rc and 'cs-alert' in (page.get_attribute('main #cs-recon', 'class') or ''), f'{tag} : rapprochement : attente d’une sœur, indexeur en retard, carte en alerte')
        page.click('main #cs-recon summary:has-text("Stations sœurs")')
        rc = page.inner_text('main #cs-recon')
        check('Stations sœurs : 2' in rc and 'intentions publiées jusqu' in rc and 'ancienne version' in rc, f'{tag} : rapprochement : les stations sœurs, dont une ancienne')
        check('PAF de cette machine' not in text and 'Régie coopérative' not in text, f'{tag} : la PAF et la Régie restent celles de la machine (ORIGIN)')
        ch = page.inner_text('main .cs-charter')
        check('Charte Âstro' in ch and 'partage' in ch and 'https://' not in ch and 'v2.0' in text and 'n\'a pas encore signé' in ch, f'{tag} : charte à signer, liens réduits à leur texte')
        page.locator('main button', has_text='Je signe cette charte').click(); page.wait_for_selector('main .cs-charter:has-text("a signé la version 2.0")')
        check(any(p_ == '/api/v1/station/uplanet/zen1/charter/accept' and b_ == {'sha256': 'ab' * 32} for p_, b_ in STATE['posts']), f'{tag} : signée sur l’empreinte affichée')
        noscroll('caisse')
        page.screenshot(path=str(OUT / f'uplanet-{tag}.png'), full_page=True)
        # Le salon de zen1 : tous ceux qui y ont un portefeuille ; un envoi à la fois (sablier) ; sourdine par personne.
        check(page.locator('main a', has_text='Ouvrir le salon').get_attribute('href') == '#/salon?plane=zen1', f'{tag} : la Caisse mène au salon de zen1')
        page.locator('main a', has_text='Ouvrir le salon').click(); page.wait_for_selector('.rm .ch-msg')
        room = page.inner_text('main')
        check('Monnaie libre' in room and 'Bonjour de chez moi' in room and 'Dan' in room and 'Salon tenu par cette station' in room, f'{tag} : le salon, ses messages et leurs auteurs')
        sends = lambda path: sum(1 for p_, _ in STATE['posts'] if p_ == path)
        n0 = sends('/api/v1/me/rooms/send')
        page.fill('.rm textarea', f'Réunion samedi ({tag})'); page.click('.rm form button[type=submit]'); page.wait_for_timeout(250)
        btn = page.locator('.rm form button[type=submit]')
        check(btn.inner_text() == '⏳' and btn.is_disabled(), f'{tag} : sablier pendant l’envoi ({btn.inner_text()!r})')
        page.keyboard.press('Enter'); page.wait_for_selector(f'.rm .ch-msg.mine:has-text("Réunion samedi ({tag})")'); page.wait_for_timeout(200)
        check(sends('/api/v1/me/rooms/send') == n0 + 1 and btn.inner_text() == 'Envoyer', f'{tag} : un seul envoi, le bouton revient')
        noscroll('salon')
        page.screenshot(path=str(OUT / f'salon-{tag}.png'), full_page=True)
        page.click('.rm-members summary'); page.locator('.rm-who li', has_text='Dan').locator('button').click(); page.wait_for_timeout(600)
        check('Bonjour de chez moi' not in page.inner_text('.rm .ch-thread') and 'message(s) masqué(s)' in page.inner_text('main') and page.locator('.rm-who li', has_text='Dan').locator('button').get_attribute('aria-pressed') == 'true', f'{tag} : Dan en sourdine : son message disparaît pour moi')
        check(page.locator('.rm-who li', has_text='Alice').locator('button').count() == 0, f'{tag} : pas de sourdine pour soi-même')
        page.locator('.rm-who li', has_text='Dan').locator('button').click(); page.wait_for_timeout(600)
        check('Bonjour de chez moi' in page.inner_text('.rm .ch-thread'), f'{tag} : Dan lu de nouveau')
        # Dan écrit pendant qu'on est ailleurs : la pastille des salons le compte, dans la liste et dans l'en-tête.
        ROOM['messages'].append(dict(n=ROOM['messages'][-1]['n'] + 1, id='%064x' % 99, author='d5' * 32, at=1790000900, text=f'Je viens samedi ({tag})'))
        page.goto(f'http://127.0.0.1:{port}/#/chat'); page.wait_for_selector('.ab-list a[href="#/salon"] .ch-badge')
        check(page.inner_text('.ab-list a[href="#/salon"] .ch-badge') == '1' and page.locator('#chat-in').count() == 1, f'{tag} : un non lu dans les salons, compté dans l’en-tête')
        check('Salons des UPlanet' in page.inner_text('.ab-list a[href="#/salon"]'), f'{tag} : les salons en tête des conversations')
        page.click('.ab-list a[href="#/salon"]'); page.wait_for_selector('.rm-list a')
        check(page.locator('.rm-list a').get_attribute('href') == '#/salon?plane=zen1' and page.inner_text('.rm-list .ch-badge') == '1', f'{tag} : la liste des salons, avec ses non lus')
        page.click('.rm-list a'); page.wait_for_selector(f'.rm .ch-msg:has-text("Je viens samedi ({tag})")'); page.wait_for_timeout(500)
        check(page.locator('#chat-in').count() == 0, f'{tag} : lu en ouvrant le salon, plus de pastille')
        page.goto(f'http://127.0.0.1:{port}/#/constellation?plane=zen1'); page.wait_for_selector('main .up-head')
        page.click('nav.segs a:text-is("Coopérative")'); page.wait_for_selector('form fieldset'); page.wait_for_timeout(300)
        coop_text = page.inner_text('main')
        check('#/coop?plane=zen1' in page.url and page.input_value('#plane') == 'zen1' and 'Monnaie libre' in coop_text and page.locator('button:has-text("Tester la connexion OVH")').count() == 0, f'{tag} : la Coopérative de zen1, sans les essais propres à cette station')
        page.fill('#cf-OCSLUG', 'monnaie-libre'); page.click('main form button:text-is("Publier")'); page.click('main form button:has-text("Confirmer la publication")'); page.wait_for_timeout(400)
        check(any(p_ == '/api/v1/station/uplanet/zen1/coop' and b_['values'].get('OCSLUG') == 'monnaie-libre' for p_, b_ in STATE['posts']), f'{tag} : publiée chez la coopérative voisine')

        # 3. Les billets s'ouvrent d'emblée dans la devise de cette UPlanet ; l'offre de portefeuille aussi.
        page.goto(f'http://127.0.0.1:{port}/#/constellation?plane=zen1'); page.wait_for_selector('main .up-head')
        page.locator('main a', has_text='Mes Ğ1Billets en Âstro').click(); page.wait_for_timeout(600)
        check(page.input_value('#bs-plane') == 'zen1', f'{tag} : Mes Ğ1Billets présélectionne zen1')

        # 4. Revenir à ORIGIN garde le sous-onglet, sans `?plane=`.
        page.goto(f'http://127.0.0.1:{port}/#/ile?plane=zen1'); page.wait_for_selector('.pick #plane')
        page.select_option('#plane', 'origin'); page.wait_for_timeout(500)
        check(page.url.endswith('#/ile') and 'Île ouverte' in page.inner_text('main') and page.input_value('#plane') == 'origin', f'{tag} : ORIGIN, sur le même sous-onglet')

        # 4 bis. Membres : chacun dit où il vit. Chloé (uCloud ici) a un portefeuille dans zen1 ; Dan n'a qu'un portefeuille, son
        # MULTIPASS est sur une autre station. Chacun peut recevoir un message.
        page.goto(f'http://127.0.0.1:{port}/#/members'); page.wait_for_selector('table.mb-list'); page.wait_for_selector('.mb-others'); page.wait_for_timeout(300)
        row = page.locator('table.mb-list tr', has_text='chloe@')
        check(row.locator('.mb-where a.pill').get_attribute('href') == '#/constellation?plane=zen1' and 'Monnaie libre' in row.locator('.mb-where').inner_text(), f'{tag} : la ligne d’un hébergé montre son portefeuille dans zen1')
        check(page.locator('table.mb-list a.mb-chat').count() == page.locator('table.mb-list tbody tr').count(), f'{tag} : « Écrire » sur chaque ligne')
        o = page.locator('.mb-others')
        check('Portefeuille seul' in o.inner_text() and 'Dan' in o.inner_text() and o.locator('a[href="https://station.dan.example"]').count() == 1 and o.locator('a[href="https://dan.example/blog"]').count() == 1, f'{tag} : Dan, portefeuille seul : sa station et son site')
        check(o.locator('li', has_text='Dan').locator('a.mb-chat').get_attribute('href') == '#/chat?peer=' + 'd5' * 32, f'{tag} : écrire à Dan, sur sa clé d’ORIGIN')
        noscroll('Membres')
        page.screenshot(path=str(OUT / f'members-people-{tag}.png'), full_page=True)
        # Virer des Ẑ à Dan dans zen1 : la caisse de zen1 paie ; deux clics de confirmation, puis un sablier, un seul versement.
        o.locator('li', has_text='Dan').locator('button.mb-pay').click(); page.wait_for_selector('#credit[open] #cr-to')
        check('Virer des Â dans Monnaie libre' in page.inner_text('#credit h2') and page.input_value('#cr-to') == 'd4' * 32, f'{tag} : le portefeuille de Dan dans zen1, déjà choisi')
        page.fill('#cr-amount', '7'); page.click('#credit form button[type=submit]'); page.wait_for_selector('#credit .cr-sum')
        check('caisse de l’UPlanet Monnaie libre' in page.inner_text('#credit'), f'{tag} : le récapitulatif dit d’où part le virement')
        c0 = sends('/api/v1/station/uplanet/zen1/credit/send')
        pay = page.locator('#credit button', has_text='Envoyer 7 Âstro')
        pay.click(); page.locator('#credit button', has_text='Confirmer ?').click(); page.wait_for_timeout(250)
        hg = page.locator('#credit button[aria-busy=true]')
        check(hg.count() == 1 and hg.inner_text() == '⏳' and hg.is_disabled(), f'{tag} : sablier après le second clic')
        hg.click(force=True); page.wait_for_selector('#credit .ok')
        check(sends('/api/v1/station/uplanet/zen1/credit/send') == c0 + 1 and '7 Âstro envoyés à dan@example.net' in page.inner_text('#credit'), f'{tag} : un seul virement, vers Dan')
        page.screenshot(path=str(OUT / f'credit-zen1-{tag}.png'), full_page=True)
        page.locator('#credit button', has_text='Fermer').last.click()

        # Règle des libellés (m-fmt.js) : le même solde s'écrit pareil partout, nombre + sigle, jamais le nom seul à côté du nombre.
        page.goto(f'http://127.0.0.1:{port}/#/money'); page.wait_for_selector('main .mz-wallets'); page.wait_for_timeout(300)
        head = page.inner_text('a.zen-in')
        card_big = page.locator('main .mz-wallets li').first.locator('.big').first.inner_text()
        check(head.split(' +')[0] == card_big.replace('\n', ' ').strip().replace('  ', ' ') and head.startswith('1200 Ẑ') and 'Ẑen' not in card_big, f'{tag} : le même solde, écrit pareil dans l’en-tête et la carte, avec le sigle ({head!r} / {card_big!r})')
        check('+1' in head and 'Ẑ' in page.get_attribute('a.zen-in', 'title') and 'Â' in page.get_attribute('a.zen-in', 'title'), f'{tag} : l’en-tête dit qu’il y a une autre monnaie, et laquelle')

        # 4 bis bis. Mes monnaies : sur un compte de cette station, les mêmes gestes qu'ORIGIN (Payer, Recevoir, Historique).
        page.goto(f'http://127.0.0.1:{port}/#/money'); page.wait_for_selector('main .mz-wallets .ck-btn'); page.wait_for_timeout(200)
        row = page.locator('main .mz-wallets li').nth(1)
        check(row.locator('.ck-btn').count() == 3, f'{tag} : le compte d’une autre UPlanet a Payer, Recevoir et Historique')
        row.locator('button', has_text='Historique').click(); page.wait_for_selector('#historique .zh-list li')
        h_ = page.inner_text('#historique')
        check('Monnaie libre' in h_ and 'Dan' in h_ and '+5,00 Â' in h_, f'{tag} : l’historique est celui de son compte là-bas, dans sa monnaie ({h_[:90]!r})')
        row.locator('button', has_text='Payer').click(); page.wait_for_selector('#credit[open] #cr-to')
        check('Envoyer depuis Monnaie libre' in page.inner_text('#credit h2') and 'dan@example.net' in page.inner_text('#credit #cr-to'), f'{tag} : Payer ouvre le versement depuis ce compte, vers ses proches de ce plan')
        page.fill('#cr-amount', '4'); page.click('#credit form button[type=submit]'); page.wait_for_selector('#credit .cr-sum')
        check(any(q == '/api/v1/me/zen/recipients?plane=zen1' for q, _ in STATE['posts']) and any(q == '/api/v1/me/zen/preview' and b_.get('plane') == 'zen1' for q, b_ in STATE['posts']), f'{tag} : les appels portent le nom du plan')
        check('4,00 Â' in page.inner_text('#credit .cr-sum') and 'Monnaie libre' in page.inner_text('#credit'), f'{tag} : le récapitulatif écrit le montant avec le sigle de la monnaie de ce plan')
        page.keyboard.press('Escape')
        row.locator('a', has_text='Recevoir').click(); page.wait_for_selector('.pay-qr img')
        check(page.input_value('#pay-plane') == 'zen1' and 'Âstro' in page.inner_text('main'), f'{tag} : Recevoir s’ouvre sur ce compte, en sa monnaie')

        # Un code « Recevoir » d'une autre UPlanet (`&p=`) : on paie depuis son compte de ce plan ; sans compte là-bas, il le dit.
        page.goto(f'http://127.0.0.1:{port}/#/payer?to={"f1" * 32}&p=zen1&a=3'); page.wait_for_selector('.pay-name')
        check('Payer dans Monnaie libre' in page.inner_text('main') and 'ne donne pas de nom' in page.inner_text('main'), f'{tag} : un code d’une autre UPlanet : payer dans ce plan, sans nom venu du code')
        page.click('main button.big-btn'); page.wait_for_selector('#credit[open] #cr-to')
        check('Envoyer depuis Monnaie libre' in page.inner_text('#credit h2') and page.input_value('#cr-to') == 'f1' * 32 and page.input_value('#cr-amount') == '3', f'{tag} : le versement est prêt : ce plan, ce destinataire, ce montant')
        page.keyboard.press('Escape')
        page.goto(f'http://127.0.0.1:{port}/#/payer?to={"f1" * 32}&p=zen9&a=3'); page.wait_for_selector('main .err')
        check('n’avez pas de compte sur cette station' in page.inner_text('main'), f'{tag} : sans compte dans ce plan, c’est dit')

        # 4 ter. Portefeuille seul : l'effacement n'est offert qu'à un portefeuille vide (Dan), pas à un garni (Eve) ; deux clics.
        page.goto(f'http://127.0.0.1:{port}/#/members'); page.wait_for_selector('.mb-others'); page.wait_for_timeout(300)
        o = page.locator('.mb-others'); dan, eve = o.locator('li', has_text='Dan'), o.locator('li', has_text='Eve')
        check(dan.locator('button.mb-forget').count() == 1 and 'vide' in dan.inner_text(), f'{tag} : un portefeuille vide peut s’effacer')
        check(eve.locator('button.mb-forget').count() == 0 and '50' in eve.inner_text(), f'{tag} : un portefeuille garni montre son solde et ne s’efface pas')
        n0 = sends('/api/v1/station/people/forget')
        dan.locator('button.mb-forget').click(); page.wait_for_timeout(200)
        check(sends('/api/v1/station/people/forget') == n0 and 'Confirmer' in dan.inner_text(), f'{tag} : premier clic : il demande confirmation, rien n’est effacé')
        dan.locator('button.mb-forget').click(); page.wait_for_function("!document.querySelector('.mb-others')?.innerText.includes('Dan')"); page.wait_for_timeout(200)
        check('Eve' in page.locator('.mb-others').inner_text(), f'{tag} : effacé au second clic, la liste suit')
        # 5. Mes Ẑen du membre : son compte dans l'UPlanet voisine, sur cette station, qui paie son hébergement.
        page.goto(f'http://127.0.0.1:{port}/#/money'); page.wait_for_selector('main .mz-wallets')
        w = page.inner_text('main .mz-wallets')
        check('120 Â' in w and 'Votre compte dans l’UPlanet Monnaie libre, ouvert ici' in w and 'paie votre hébergement' in w, f'{tag} : Mes autres monnaies montre le compte de la station ({w!r})')
        check(page.locator('main .mz-wallets button', has_text='Retirer').count() == 0, f'{tag} : rien à retirer pour un compte de cette station')
        # Le membre choisit lui-même la monnaie de son hébergement : Â, puis de nouveau le Ẑen d'ici.
        page.select_option('#mz-payer', 'zen1'); page.locator('main section', has_text='Régler mon hébergement').get_by_role('button', name='Enregistrer').click()
        page.wait_for_selector('main a[href="#/salon?plane=zen1"]')
        check(STATE.get('my_payer') == 'zen1', f'{tag} : hébergement réglé en Â par le membre lui-même')
        page.goto(f'http://127.0.0.1:{port}/#/money'); page.wait_for_selector('main .mz-wallets'); page.wait_for_timeout(300)
        due = page.locator('main section', has_text='Durée couverte').first.inner_text()
        check('Calculée sur votre compte Â' in due, f'{tag} : payé en Â, la durée couverte se calcule sur ce compte ({due!r})')
        page.select_option('#mz-payer', ''); page.locator('main section', has_text='Régler mon hébergement').get_by_role('button', name='Enregistrer').click()
        page.wait_for_function("!document.querySelector('main a[href=\"#/salon?plane=zen1\"]')")
        check(STATE.get('my_payer') is None, f'{tag} : de retour en Ẑen, ici')
        noscroll('Mes Ẑen')
        page.screenshot(path=str(OUT / f'uplanet-money-{tag}.png'), full_page=True)
        ctx.close()
    br.close()
srv.shutdown()
check(not errors, f'aucune erreur dans la console ({errors})')
sys.exit(1 if failures else 0)
