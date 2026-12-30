"""Test de fumée navigateur des portefeuilles offerts par une UPlanet Ẑen de la station.

Le Capitaine offre un portefeuille (Membres › Offrir un portefeuille à un ami : QR, lien, envoi par message à quelqu'un de la
constellation) ; la page publique du lien (/wallet/<jeton>) dit qui l'offre et mène à la station du membre ; l'acceptation
(/claim, `kind=wallet`) dit l'adresse qui sera donnée, puis rend les codes une seule fois ; le portefeuille apparaît dans
Mes Ẑen, d'où on peut le retirer ; un lien de portefeuille reçu dans la discussion devient un bouton. Ordinateur et 400 px.

    ~/.astro/bin/python tests/browser/smoke_wallets.py [dossier-des-captures]
"""
import copy, sys, tempfile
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
first = copy.deepcopy(WALLETS)

with sync_playwright() as pw:
    br = pw.chromium.launch()
    for width, tag in [(1280, 'desktop'), (400, 'mobile')]:
        WALLETS.clear(); WALLETS.update(copy.deepcopy(first))
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block'); page = ctx.new_page()
        # Sur `localhost` (seule origine http que claim.js admet), le sélecteur de plan de l'application cherche zen1.localhost :
        # artefact du banc, sans rapport avec les portefeuilles.
        page.on('console', lambda m: errors.append(m.text) if m.type == 'error' and 'simulé' not in m.text and 'zen1.localhost' not in m.text and m.text != 'Failed to load resource: net::ERR_FAILED' else None); page.on('pageerror', lambda e: errors.append(str(e)))
        page.on('response', lambda r: errors.append(f'{r.status} {r.url}') if r.status >= 400 and '/wallet-offer/' not in r.url else None)
        ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        noscroll = lambda what: check(not page.evaluate('document.documentElement.scrollWidth > document.documentElement.clientWidth'), f'{tag} : pas de défilement horizontal ({what})')

        # 1. Le Capitaine offre un portefeuille Âstro, puis l'envoie par message à Léa.
        page.goto(f'http://127.0.0.1:{port}/#/members'); page.wait_for_selector('table.mb-list')
        page.locator('summary', has_text='Offrir un portefeuille à un ami').click(); page.wait_for_selector('#mo-plane')
        check(page.locator('#mo-plane option').all_inner_texts() == ['Â Âstro · astroport.one'], f'{tag} : l’UPlanet Ẑen de la station est proposée')
        page.fill('#mo-label', 'Bienvenue au marché'); page.locator('button', has_text='Créer l’offre').click(); page.wait_for_selector('img.mo-qr')
        check(posts('/api/v1/station/wallet-offers')[-1] == {'plane': 'zen1', 'label': 'Bienvenue au marché'}, f'{tag} : offre créée pour zen1, avec le mot')
        link = page.locator('.mo-card input[readonly]').input_value()
        check(link.endswith(f'/wallet/{WTOKEN}') and page.locator('img.mo-qr').evaluate('i => i.complete && i.naturalWidth > 0'), f'{tag} : QR et lien du portefeuille offert')
        page.fill('.mo-send input', 'Lé'); page.wait_for_selector('.mo-found button'); page.locator('.mo-found button').first.click(); page.wait_for_timeout(300)
        sent = posts('/api/v1/chat/send')
        check(bool(sent) and link in sent[-1]['text'] and 'Âstro' in sent[-1]['text'], f'{tag} : lien envoyé par message à quelqu’un de la constellation')
        page.screenshot(path=str(OUT / f'wallet-offer-{tag}.png'), full_page=True)
        noscroll('offre')

        # 2. Page publique du lien → acceptation sur la station du membre.
        page.goto(link.replace('127.0.0.1', 'localhost')); page.wait_for_selector('#choose:not([hidden])')  # claim.js : https, ou localhost pour les essais
        check('vous offre un portefeuille Âstro (astroport.one)' in page.inner_text('#lead') and page.inner_text('#title') == 'Bienvenue au marché', f'{tag} : la page du lien dit qui offre quoi')
        page.screenshot(path=str(OUT / f'wallet-landing-{tag}.png'))
        page.locator('#here').click(); page.wait_for_selector('#ask:not([hidden])')
        lead = page.inner_text('#lead')
        check('Âstro' in lead and 'alice@example.org' in lead and 'connaîtra' in lead and page.inner_text('#yes') == 'Ouvrir ce portefeuille', f'{tag} : avant l’accord, l’adresse qui sera donnée est dite')
        check(WTOKEN not in page.url, f'{tag} : le jeton est retiré de l’adresse')
        page.locator('#yes').click(); page.wait_for_selector('#done:not([hidden])')
        check(posts('/api/v1/me/wallets')[-1].get('confirm') is True and 'Portefeuille Âstro ajouté' in page.inner_text('#done-t') and '2468' in page.inner_text('#codes'), f'{tag} : ouvert ; ses codes, une seule fois')
        page.screenshot(path=str(OUT / f'wallet-claim-{tag}.png'), full_page=True)
        noscroll('acceptation')

        # 3. Mes Ẑen : le portefeuille, son solde ; on le retire de sa liste.
        page.locator('#open').click(); page.wait_for_timeout(300)
        check(page.url.endswith('/#/money'), f'{tag} : « Ouvrir Mes Ẑen » mène à Mes Ẑen')
        page.goto(f'http://127.0.0.1:{port}/#/money'); page.wait_for_selector('.mz-wallets li')
        card = page.locator('.mz-wallets li').nth(1).inner_text()  # la ligne 1 est le portefeuille d'ici
        check('12,50 Â' in card and 'Âstro' in card and 'marche.example.org' in card, f'{tag} : Mes portefeuilles : solde, monnaie, station')
        page.screenshot(path=str(OUT / f'wallet-money-{tag}.png'), full_page=True)
        noscroll('Mes Ẑen')
        # Un portefeuille tenu par une autre station : Payer et Historique, sans Recevoir ; la station signe et relaie.
        row = page.locator('.mz-wallets li').nth(1)
        check(row.locator('.ck-btn').count() == 2 and row.locator('a', has_text='Recevoir').count() == 0, f'{tag} : sur un portefeuille d’une autre station : Payer et Historique')
        row.locator('button', has_text='Historique').click(); page.wait_for_selector('#historique .zh-list li')
        check('Marc' in page.inner_text('#historique') and 'marche.example.org' in page.inner_text('#historique h2'), f'{tag} : l’historique est celui du portefeuille, tenu là-bas')
        row.locator('button', has_text='Payer').click(); page.wait_for_selector('#credit[open] #cr-to')
        check('marche.example.org' in page.inner_text('#credit h2') and 'clara@example.net' in page.inner_text('#credit #cr-to'), f'{tag} : Payer ouvre le versement depuis ce portefeuille, vers ses proches de là-bas')
        page.fill('#cr-amount', '2'); page.click('#credit form button[type=submit]'); page.wait_for_selector('#credit .cr-sum')
        sent = posts('/api/v1/me/wallets/remote')
        check({x.get('op') for x in sent} >= {'history', 'recipients', 'preview'} and all(x.get('g1pub') == WALLETS['mine'][0]['g1pub'] for x in sent), f'{tag} : chaque appel désigne ce portefeuille (history, recipients, preview)')
        page.keyboard.press('Escape')
        page.locator('.mz-wallets button', has_text='Retirer de ma liste').click(); page.wait_for_timeout(400)
        check(posts('/api/v1/me/wallets/forget')[-1]['g1pub'].startswith('5') and page.locator('.mz-wallets li').count() == 1, f'{tag} : retiré de la liste')

        # 4. Lien de portefeuille reçu dans la discussion : un bouton qui l'ouvre depuis cette station.
        STATE['chat'].append(dict(id='w1', mine=False, at=1790000900, text=f'Je vous offre un portefeuille Âstro. https://marche.example.org/wallet/{WTOKEN}', state='ok', seen=True, reply=None, quote=None, files=[]))
        page.goto(f'http://127.0.0.1:{port}/#/chat?peer=' + 'ab' * 32); page.wait_for_selector('.ch-msg a.btn:has-text("Ouvrir ce portefeuille")')
        btn = page.locator('#m-w1 a.btn', has_text='Ouvrir ce portefeuille')
        check(page.locator('#m-w1 .ch-prev').count() == 0, f'{tag} : pas d’aperçu demandé pour un lien de portefeuille')
        check(btn.count() >= 1 and btn.first.get_attribute('href') == f'/claim#origin=https%3A%2F%2Fmarche.example.org&token={WTOKEN}&kind=wallet', f'{tag} : dans la discussion, un bouton qui accepte depuis cette station')
        STATE['chat'].pop()
        ctx.close()
    br.close()
srv.shutdown()
check(not errors, 'aucune erreur de console : ' + '; '.join(errors[:5]))
print(f'\n{len(failures)} échec(s)'); sys.exit(1 if failures else 0)
