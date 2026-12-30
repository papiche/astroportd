"""Test de fumée navigateur : le Capitaine tient la barre de toutes les UPlanet de sa station et émet dans chaque devise.

Constellations : une UPlanet Ẑen ajoutée (« Â Âstro ») attend son Capitaine ; « Prendre la barre » crée son compte là-bas, avec la
même adresse, et montre ses codes une seule fois. Mes Ğ1Billets : on choisit l'UPlanet, la planche part dans cette devise et chaque
billet l'affiche. Ordinateur et 400 px.

    ~/.astro/bin/python tests/browser/smoke_helm.py [dossier-des-captures]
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
STATE['billet_issuer'] = True

with sync_playwright() as pw:
    br = pw.chromium.launch()
    for width, tag in [(1280, 'desktop'), (400, 'mobile')]:
        STATE.pop('zen1_captain', None)
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block'); page = ctx.new_page()
        page.on('console', lambda m: errors.append(m.text) if m.type == 'error' and 'simulé' not in m.text else None); page.on('pageerror', lambda e: errors.append(str(e)))
        ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        noscroll = lambda what: check(not page.evaluate('document.documentElement.scrollWidth > document.documentElement.clientWidth'), f'{tag} : pas de défilement horizontal ({what})')

        # 1. Constellations : prendre la barre de zen1.
        page.goto(f'http://127.0.0.1:{port}/#/planes'); page.wait_for_selector('main table')
        check('Â Âstro' in page.inner_text('main table'), f'{tag} : la devise de l’UPlanet ajoutée est dite dans la liste')
        check(page.locator('main table img.pl-logo').count() == 1 and page.locator('main table a', has_text='site').get_attribute('href') == 'https://monnaie-libre.fr', f'{tag} : logo et site de l’UPlanet dans la liste')
        page.locator('main button', has_text='Prendre la barre').click(); page.wait_for_selector('main h3:has-text("Vous êtes aussi le Capitaine")')
        text = page.inner_text('main')
        check(posts('/api/v1/station/planes/captain')[-1]['name'] == 'zen1', f'{tag} : la barre de zen1 est demandée')
        check('Vous êtes aussi le Capitaine de « zen1 »' in text and 'Même code PASS et même clé de secours que sur ORIGIN' in text and '4821' not in text, f'{tag} : compte dérivé d’ORIGIN, aucun code à noter')
        check(page.locator('main a', has_text='Ouvrir la caisse').last.get_attribute('href') == '#/constellation?plane=zen1', f'{tag} : la caisse de zen1 s’ouvre ici, dans la même interface')
        check(not any(x in page.inner_text('main') for x in ('8091', '4102', 'Certificats HTTPS', 'Station d’accueil')), f'{tag} : ni port, ni domaine, ni certificat propre à une UPlanet')
        check(page.locator('main button', has_text='Prendre la barre').count() == 0 and page.locator('main table tr', has_text='Monnaie libre').locator('text=vous en êtes Capitaine').count() == 1, f'{tag} : la liste dit que vous êtes Capitaine de zen1')
        row = page.locator('main table tr', has_text='Monnaie libre')
        check(row.locator('a', has_text='Signer la charte').get_attribute('href') == '#/constellation?plane=zen1' and row.locator('a', has_text='Brancher OpenCollective').get_attribute('href') == '#/coop?plane=zen1', f'{tag} : À faire : signer la charte, brancher OpenCollective, chacun avec son lien')
        check(row.locator('a', has_text='Ouvrir la caisse').get_attribute('href') == '#/constellation?plane=zen1', f'{tag} : la caisse s’ouvre depuis sa ligne')
        page.screenshot(path=str(OUT / f'helm-planes-{tag}.png'), full_page=True)
        noscroll('Constellations')
        # Retirer une UPlanet : le rapport d'abord (soldes, hébergements, portefeuilles offerts, réserves) ; avec des Ẑ dedans, il faut
        # retaper le nom, et rien n'est envoyé avant.
        row.locator('summary').click(); box = row.locator('.pl-retire'); n_rm = len(posts('/api/v1/station/planes/remove'))
        box.locator('button', has_text='Retirer').click(); page.wait_for_selector('.pl-retire input')
        rep = box.inner_text()
        check('ont encore des Ẑ' in rep and 'bob@example.org' in rep and 'paient leur hébergement' in rep and 'offert(s) à des amis' in rep and 'swarm.key' in rep, f'{tag} : le rapport dit les soldes, l’hébergement, les portefeuilles offerts et les réserves')
        force = box.locator('button', has_text='Retirer malgré tout')
        check(force.is_disabled() and len(posts('/api/v1/station/planes/remove')) == n_rm, f'{tag} : rien ne part tant que le nom n’est pas retapé')
        box.locator('input').fill('zen'); check(force.is_disabled(), f'{tag} : un nom incomplet ne suffit pas')
        box.locator('input').fill('zen1'); check(force.is_enabled(), f'{tag} : le nom retapé débloque le retrait')
        force.click(); page.wait_for_timeout(400)
        check(posts('/api/v1/station/planes/remove')[-1] == {'name': 'zen1', 'force': True}, f'{tag} : le retrait part avec la confirmation explicite')

        # 2. Mes Ğ1Billets : choisir l'UPlanet, la planche porte sa devise.
        page.goto(f'http://127.0.0.1:{port}/#/billets'); page.wait_for_selector('#bs-plane')
        opts = page.locator('#bs-plane option').all_inner_texts()
        check(len(opts) == 2 and 'cette UPlanet' in opts[0] and opts[1].startswith('Â Âstro'), f'{tag} : choix entre cette UPlanet et Â Âstro ({opts})')
        page.select_option('#bs-plane', 'zen1'); page.wait_for_timeout(200)
        page.select_option('#bs-count', '2'); page.fill('#bs-amount', '20')
        # Adresse affichée : son texte se règle (texte seul), l'aperçu le montre ; le sigle et le nom de la monnaie sont deux zones.
        page.evaluate("document.querySelector('.bs-opts').open = true")  # l'aspect est dans « Options »
        page.fill('#bd-host', 'billets.exemple.org'); page.wait_for_timeout(100)
        check(page.locator('.bd-stage .bd-host').inner_text() == 'billets.exemple.org', f'{tag} : l’adresse affichée se règle dans l’aperçu')
        check(page.locator('.bd-stage [data-z="cur"]').count() == 1 and page.locator('.bd-stage [data-z="amt"]').count() == 1, f'{tag} : le sigle (montant) et le nom de la monnaie se placent séparément')
        page.locator('main button', has_text='Créer et activer').click(); page.wait_for_selector('.bs-sheet .bd-card')
        check(posts('/api/v1/billet/issue')[-1].get('plane') == 'zen1', f'{tag} : la planche est demandée dans zen1')
        amts, names = page.locator('.bs-sheet .bd-amt').all_inner_texts(), page.locator('.bs-sheet .bd-cur').all_inner_texts()
        check(amts == ['20 Â', '20 Â'] and names == ['Âstro', 'Âstro'], f'{tag} : chaque billet affiche le montant et le sigle, et le nom de la monnaie à part ({amts} {names})')
        check(page.locator('.bs-sheet .bd-host').first.inner_text() == 'billets.exemple.org', f'{tag} : la planche porte l’adresse réglée')
        # Le voile blanc est fondu dans l'image de la planche : une image opaque et éclaircie, rien de transparent à rendre pour l'imprimante.
        bgs = page.evaluate("[...document.querySelectorAll('.bs-sheet .bd-card')].map(e => e.style.backgroundImage.slice(0, 27))")
        light = page.evaluate("""async () => {
          const lum = async src => { const i = new Image(); i.src = src; await i.decode(); const c = document.createElement('canvas'); c.width = c.height = 16; const g = c.getContext('2d'); g.drawImage(i, 0, 0, 16, 16); const d = g.getImageData(0, 0, 16, 16).data; let t = 0; for (let k = 0; k < d.length; k += 4) t += d[k] + d[k + 1] + d[k + 2]; return t; };
          const card = document.querySelector('.bs-sheet .bd-card'); const flat = card.style.backgroundImage.slice(5, -2);
          return (await lum(flat)) > (await lum(card.dataset.bg));
        }""")
        check(bgs and all(b == 'url("data:image/jpeg;base64' for b in bgs) and light, f'{tag} : le fond de la planche est une image éclaircie d’avance ({bgs[:1]})')
        # À l'impression : rien de l'interface (barre de retour, bouton de l'assistant), un fond de page blanc.
        page.emulate_media(media='print')
        gone = page.evaluate("[...document.querySelectorAll('.strip, .fab, header')].every(e => getComputedStyle(e).display === 'none')")
        white = page.evaluate("getComputedStyle(document.body).backgroundImage === 'none' && getComputedStyle(document.body).backgroundColor === 'rgb(255, 255, 255)'")
        page.emulate_media(media='screen')
        check(gone and white, f'{tag} : à l’impression, ni barre, ni assistant, ni dégradé de fond')
        page.locator('main button', has_text='Financer').first.click(); page.wait_for_timeout(300)
        check(posts('/api/v1/billet/fund')[-1].get('plane') == 'zen1', f'{tag} : le financement part dans la même UPlanet')
        page.screenshot(path=str(OUT / f'helm-billets-{tag}.png'), full_page=True)
        noscroll('Mes Ğ1Billets')
        ctx.close()
    br.close()
srv.shutdown()
check(not errors, 'aucune erreur de console : ' + '; '.join(errors[:5]))
print(f'\n{len(failures)} échec(s)'); sys.exit(1 if failures else 0)
