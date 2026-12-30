"""Test de fumée navigateur de « Mon Ẑ circule » (m-ventilation.js) et du « Compte d'hébergement » (m-hosting.js) sur la station
simulée, à 400 px et sur ordinateur.

    ~/.astro/bin/python tests/browser/smoke_ventilation.py [dossier-des-captures]

Vérifie : le membre compose une règle phrase par phrase (jusqu'à 100 %, le total au-delà est refusé), lit l'aperçu en Ẑ, l'enregistre
(la demande porte les parts en points de base), ventile maintenant en deux clics avec un identifiant de geste, règle les parts en
attente, voit la bannière du réseau en différé ; un virement qui échoue mène au contrôle de l'Île. Le Capitaine voit le solde et les
niveaux du compte d'hébergement, en change un (« la semaine prochaine »), revient aux niveaux standard, et retrouve la règle du
compte technique. Premier écran guidé (exemple chiffré, préréglages en un clic), barre de répartition, conséquences dites avant
d'enregistrer, règle du compte technique repliée tant qu'elle est vide, UPlanet choisie au-dessus des sous-onglets (niveaux, règle
et monnaie du plan, rien ne se mélange). Aucune erreur de console, aucun « null », pas de défilement horizontal.
"""
import sys, tempfile
from pathlib import Path
from playwright.sync_api import sync_playwright
from mock_station import *  # noqa: F403 (données et gestionnaire simulés)

OUT = Path(sys.argv[1] if len(sys.argv) > 1 else tempfile.mkdtemp(prefix='astroportd-captures-'))
srv, port = start()
failures, errors = [], []
LEA, MARC = 'ab' * 32, 'cd' * 32
def check(cond, msg):
    print(('OK   ' if cond else 'FAIL ') + msg)
    if not cond: failures.append(msg)
def posted(path): return [b for (p, b) in STATE['posts'] if p == path]

with sync_playwright() as pw:
    b = pw.chromium.launch()
    for name, vp in [('mobile', dict(width=400, height=860)), ('desktop', dict(width=1280, height=900))]:
        c = b.new_context(viewport=vp, timezone_id='Europe/Paris')
        c.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        p = c.new_page()
        p.on('pageerror', lambda e: errors.append(str(e)))
        p.on('console', lambda m: m.type == 'error' and 'Service Worker' not in m.text and 'status of 502' not in m.text and 'status of 403' not in m.text and errors.append(m.text))  # 502 : échec simulé du virement ; 403 : plan dont on ne tient pas la barre
        vent_reset(); STATE['posts'].clear()
        url = f'http://127.0.0.1:{port}/'

        # ── Membre : Mon Ẑ circule ──
        p.goto(url + '#/circule'); p.wait_for_selector('#vt-status')
        txt = p.inner_text('main')
        check('Aucune règle' in txt and 'Quand je reçois, je donne' in txt, f'{name} : sans règle, l\'écran le dit et pose la phrase')
        check(p.is_disabled('#vt-save'), f'{name} : rien à enregistrer tant que rien ne change')
        check('Exemple : vous recevez 10 Ẑ' in txt and p.is_visible('#vt-p-station') and p.is_visible('#vt-p-friend'), f'{name} : sans règle, un exemple chiffré et deux préréglages en un clic')
        p.click('#vt-p-station')
        check(p.locator('.vt-leg').count() == 1 and p.input_value('.vt-leg .vt-how input >> nth=0') == '10', f'{name} : « Donner 10 % à ma station » pose la part toute faite')
        check(p.locator('.vt-bar .vt-seg').count() == 2 and 'Chez vous : 9 Ẑ' in p.inner_text('#vt-out'), f'{name} : la barre montre la part et ce qui reste chez soi, l\'aperçu le dit en Ẑ')
        check('Rien n\'est touché aujourd\'hui' in p.inner_text('#vt-conseq') and 'démarre le' in p.inner_text('#vt-conseq'), f'{name} : la conséquence (date de démarrage, rien n\'est touché aujourd\'hui) est dite avant d\'enregistrer')
        p.click('.vt-x'); check(p.locator('.vt-leg').count() == 0, f'{name} : on retire la part, on revient au premier écran')
        p.click('#vt-add'); p.click('#vt-add')
        check(p.evaluate("document.activeElement && document.activeElement.tagName") == 'SELECT', f'{name} : le focus va au choix du destinataire de la nouvelle part')
        legs = p.locator('.vt-leg')
        check(legs.count() == 2, f'{name} : deux parts ajoutées')
        legs.nth(0).locator('select').select_option(LEA); legs.nth(0).locator('input').nth(0).fill('60')
        legs.nth(1).locator('select').select_option('station'); legs.nth(1).locator('input').nth(0).fill('40')
        check('100 %' in p.inner_text('#vt-total') and 'il vous reste 0 %' in p.inner_text('#vt-total'), f'{name} : le total peut aller à 100 %')
        out = p.inner_text('#vt-out')
        check('Léa : 6 Ẑ' in out and 'Ma station : 4 Ẑ' in out and 'Chez vous : 0 Ẑ' in out, f'{name} : l\'aperçu sur 10 Ẑ répartit tout, sans reste')
        p.fill('#vt-example', '10,50')
        check('Léa : 6,30 Ẑ' in p.inner_text('#vt-out'), f'{name} : l\'aperçu suit le montant d\'exemple')
        p.fill('#vt-example', '10')
        # Au-delà de 100 % : refusé, le bouton reste éteint.
        check(p.is_disabled('#vt-add'), f'{name} : à 100 %, plus de part à ajouter')
        legs.nth(1).locator('input').nth(0).fill('45')
        check('100 %' in p.inner_text('#vt-problem') and p.is_disabled('#vt-save'), f'{name} : 105 % refusé, avec le message')
        legs.nth(1).locator('input').nth(0).fill('40')
        check(p.inner_text('#vt-problem') == '' and not p.is_disabled('#vt-save'), f'{name} : revenu à 100 %, on peut enregistrer')
        p.screenshot(path=str(OUT / f'ventilation-edit-{name}.png'), full_page=True)
        p.click('#vt-save'); p.wait_for_selector('#vt-now')
        sent = posted('/api/v1/me/ventilation')
        check(sent and sent[-1] == dict(legs=[dict(to_hex=LEA, bps=6000, min_zen_cents=0), dict(to='station', bps=4000, min_zen_cents=0)], manual=False), f'{name} : la règle part en points de base')
        check('La règle démarre le' in p.inner_text('#vt-status'), f'{name} : la règle dit quand elle démarre')
        check('Rien n\'a changé' in p.inner_text('#vt-hint') and p.is_disabled('#vt-save'), f'{name} : le bouton éteint dit pourquoi')

        # Ventiler maintenant : deux clics, un identifiant de geste, confirmation explicite.
        p.fill('#vt-amount', '20'); p.click('#vt-now'); p.click('#vt-now')
        p.wait_for_selector('.files li')
        trig = posted('/api/v1/me/ventilation/trigger')
        check(len(trig) == 1 and trig[0]['zen_cents'] == 2000 and trig[0]['confirm'] is True and len(trig[0]['nonce']) >= 8, f'{name} : « Ventiler maintenant » confirme et porte un identifiant de geste')
        check('12 Ẑ' in p.inner_text('main'), f'{name} : le reçu montre la part de Léa (12 Ẑ)')

        # Parts en attente, puis réseau en différé, puis virement qui échoue.
        VENT['member']['carry'] = 250; p.reload(); p.wait_for_selector('#vt-carry')
        check('2,50 Ẑ en attente' in p.inner_text('#vt-carry'), f'{name} : les parts en attente sont dites en Ẑ')
        p.click('#vt-flush'); p.click('#vt-flush'); p.wait_for_selector('#vt-carry', state='detached')
        check(posted('/api/v1/me/ventilation/trigger')[-1]['zen_cents'] == 0, f'{name} : « Régler les parts en attente » demande 0 (seulement l\'attente)')
        VENT['member']['island'] = True; p.reload(); p.wait_for_selector('#vt-status')
        check('Le réseau est en différé' in p.inner_text('main'), f'{name} : bannière du réseau en différé')
        VENT['member']['island'] = False; VENT['fail'] = 'le nœud Duniter ne répond pas'; p.reload(); p.wait_for_selector('#vt-now')
        p.fill('#vt-amount', '5'); p.click('#vt-now'); p.click('#vt-now'); p.wait_for_selector('#vt-failed')
        check('Duniter' in p.inner_text('#vt-failed'), f'{name} : l\'échec est dit clairement')
        check(p.get_attribute('#vt-island', 'href') == '#/ile', f'{name} : le Capitaine est mené au contrôle de l\'Île pour forcer le mode Île')
        VENT['fail'] = None
        p.screenshot(path=str(OUT / f'ventilation-member-{name}.png'), full_page=True)
        check('null' not in p.inner_text('main') and 'undefined' not in p.inner_text('main'), f'{name} : aucun « null » ni « undefined »')
        check(not p.evaluate('document.documentElement.scrollWidth > window.innerWidth'), f'{name} : Mon Ẑ circule ne défile pas à l\'horizontale')
        # Un lien depuis Mes Ẑen.
        p.goto(url + '#/money'); p.wait_for_selector('#money-circule')
        check(p.is_visible('#money-circule') and p.evaluate("document.querySelector('#money-circule').getBoundingClientRect().top < window.innerHeight"), f'{name} : Mes Ẑen mène à Mon Ẑ circule sans défiler')

        # ── Capitaine : Compte d'hébergement ──
        p.goto(url + '#/hebergement'); p.wait_for_selector('#hs-now')
        txt = p.inner_text('main')
        check('42,5' in p.inner_text('#hs-balance'), f'{name} : solde du compte technique')
        check('Armateur 3 Ẑ, Capitaine 6 Ẑ' in p.inner_text('#hs-now'), f'{name} : niveaux en vigueur, en montants fixes')
        check(p.locator('.hs .vt-bar .vt-seg').count() == 2, f'{name} : la barre Armateur / Capitaine se lit d\'un coup d\'œil')
        check(not p.locator('details.hs-rule').evaluate('e => e.open'), f'{name} : la règle du compte technique est repliée tant qu\'elle est vide')
        p.click('details.hs-rule > summary')
        check('Base : la part Armateur' in p.inner_text('main') and '33,33 %' in p.inner_text('main'), f'{name} : la règle du compte technique dit sa base (part Armateur)')
        p.fill('#hs-armateur', '4'); p.click('#hs-add')
        rows = p.locator('.hs-row')
        check(rows.count() == 2, f'{name} : une jambe ajoutée au programme du Capitaine')
        rows.nth(1).locator('select').select_option(LEA); rows.nth(1).locator('input').fill('1')
        check('Charge hebdomadaire : 11 Ẑ' in p.inner_text('#hs-total'), f'{name} : la charge totale suit les montants')
        p.screenshot(path=str(OUT / f'hosting-edit-{name}.png'), full_page=True)
        p.click('#hs-save'); p.wait_for_selector('#hs-pending')
        lv = posted('/api/v1/station/hosting/levels')
        check(lv and lv[-1] == dict(armateur_zen_cents=400, legs=[dict(to='captain', zen_cents=600), dict(to_hex=LEA, zen_cents=100)]), f'{name} : niveaux envoyés en centimes de Ẑ, « moi » par mot-clé')
        check('semaine prochaine' in p.inner_text('#hs-pending'), f'{name} : « en vigueur la semaine prochaine »')
        p.click('#hs-standard'); p.click('#hs-standard'); p.wait_for_timeout(400)
        check(posted('/api/v1/station/hosting/levels')[-1]['armateur_zen_cents'] == 300, f'{name} : retour aux niveaux standard (PAF)')
        # Parts en attente côté compte technique, réseau sans île : le chemin vers l'Île est là.
        VENT['hosting']['carry'] = 100; p.reload(); p.wait_for_selector('#vt-carry')
        check(p.locator('details.hs-rule').evaluate('e => e.open'), f'{name} : des parts en attente ouvrent seules la règle du compte technique')
        check(p.get_attribute('#vt-island', 'href') == '#/ile', f'{name} : parts en attente sans île : lien pour forcer le mode Île')
        p.screenshot(path=str(OUT / f'hosting-{name}.png'), full_page=True)
        check('null' not in p.inner_text('main') and 'undefined' not in p.inner_text('main'), f'{name} : aucun « null » ni « undefined » côté Capitaine')
        check(not p.evaluate('document.documentElement.scrollWidth > window.innerWidth'), f'{name} : le Compte d\'hébergement ne défile pas à l\'horizontale')
        # Zones de clic d'au moins 48 px.
        small = p.evaluate("[...document.querySelectorAll('main button, main select, main input[type=text]')].filter(e => e.offsetParent && e.getBoundingClientRect().height < 47).map(e => e.id || e.tagName)")
        check(not small, f'{name} : boutons et champs d\'au moins 48 px ({small})')
        # ── Capitaine : prix des loyers de ce plan (Ẑ entiers, facturé la semaine suivante) ──
        p.goto(url + '#/hebergement'); p.reload(); p.wait_for_selector('#hs-price-in')
        check('Prix actuel : 3 Ẑ par semaine' in p.inner_text('#hs-pnow'), f'{name} : le prix des loyers de ce plan est dit')
        check('Concerne 4 compte(s)' in p.inner_text('#hs-pwho') and 'propre prix (1)' in p.inner_text('#hs-pwho'), f'{name} : combien de comptes sont concernés, et ceux qui ont leur prix ne changent pas')
        check(p.is_disabled('#hs-price-save'), f'{name} : rien à enregistrer tant que le prix ne change pas')
        p.fill('#hs-price-in', '3,5')
        check('entiers' in p.inner_text('#hs-pproblem') and p.is_disabled('#hs-price-save'), f'{name} : un prix avec des centimes est refusé avant l\'envoi, en disant pourquoi')
        p.fill('#hs-price-in', '')
        check('Saisissez un prix' in p.inner_text('#hs-pproblem') and p.is_disabled('#hs-price-save'), f'{name} : un prix vide demande d\'en saisir un')
        p.fill('#hs-price-in', '20000')
        check('trop haut' in p.inner_text('#hs-pproblem') and p.is_disabled('#hs-price-save'), f'{name} : au-dessus du plafond de la station, refusé')
        p.fill('#hs-price-in', '2')
        check('Rien n\'est prélevé aujourd\'hui' in p.inner_text('#hs-pconseq') and 'facturé à partir du' in p.inner_text('#hs-pconseq'), f'{name} : la date de facturation est dite avant d\'enregistrer')
        n0 = len(posted('/api/v1/station/hosting/price'))
        p.click('#hs-price-save'); p.wait_for_selector('#hs-pbilling')
        check(len(posted('/api/v1/station/hosting/price')) == n0 + 1 and posted('/api/v1/station/hosting/price')[-1] == dict(price_zen_cents=200), f'{name} : une baisse s\'enregistre en un clic, en centimes de Ẑ entiers')
        check('Facturation à partir du' in p.inner_text('#hs-pbilling') and 'Prix actuel : 2 Ẑ' in p.inner_text('#hs-pnow'), f'{name} : après l\'enregistrement, le prix et la date de facturation sont relus de la station')
        p.fill('#hs-price-in', '5'); p.click('#hs-price-save')
        check(len(posted('/api/v1/station/hosting/price')) == n0 + 1 and 'Le prix monte' in p.inner_text('#hs-price'), f'{name} : une hausse demande une confirmation avant de partir')
        p.click('#hs-price-save'); p.wait_for_function("document.querySelector('#hs-pnow').innerText.includes('5 Ẑ')")
        check(posted('/api/v1/station/hosting/price')[-1] == dict(price_zen_cents=500), f'{name} : la hausse part au second clic')
        p.fill('#hs-price-in', '0')
        check('gratuits' in p.inner_text('#hs-pconseq'), f'{name} : passer à 0 dit que les loyers deviennent gratuits')
        p.fill('#hs-price-in', '5')
        p.screenshot(path=str(OUT / f'hosting-price-{name}.png'), full_page=True)
        check(not p.evaluate('document.documentElement.scrollWidth > window.innerWidth'), f'{name} : la carte des prix ne défile pas à l\'horizontale')
        # ── Capitaine : une autre UPlanet de la station (sélecteur d'Économie, `?plane=`) ──
        STATE['zen1_captain'] = 'alice@example.org'
        p.goto(url + '#/hebergement'); p.reload(); p.wait_for_selector('#hs-now'); p.wait_for_selector('#plane')  # la liste des UPlanet est relue au rechargement
        check(p.locator('#plane option').count() == 2, f'{name} : le sélecteur d\'UPlanet du shell propose ORIGIN et la monnaie du plan')
        origin_pending = VENT['by']['origin']['levels']['pending']
        p.select_option('#plane', 'zen1'); p.wait_for_function("document.querySelector('#hs-now') && document.querySelector('#hs-now').innerText.includes('6 Â')")
        check('Armateur 6 Â, Capitaine 12 Â' in p.inner_text('#hs-now'), f'{name} : les niveaux suivent le plan choisi, dans sa monnaie')
        check('UPlanet zen1' in p.inner_text('.hs-who') and 'Âstro' in p.inner_text('.hs-who'), f'{name} : le plan et sa monnaie sont dits en tête')
        check('10 Â' in p.inner_text('.hs-wallet') or '10,00 Â' in p.inner_text('.hs-wallet') or '10 ' in p.inner_text('#hs-balance'), f'{name} : le solde du plan est celui du plan')
        p.fill('#hs-armateur', '7'); p.click('#hs-save'); p.wait_for_selector('#hs-pending')
        lvz = posted('/api/v1/station/hosting/levels')[-1]
        check(lvz.get('plane') == 'zen1' and lvz['armateur_zen_cents'] == 700, f'{name} : l\'enregistrement part avec le plan')
        check(VENT['by']['zen1']['levels']['pending'] and VENT['by']['origin']['levels']['pending'] == origin_pending, f'{name} : ORIGIN n\'a pas bougé')
        # Le prix des loyers suit le plan, dans sa monnaie ; chaque plan garde le sien.
        check('Gratuit tant que rien n\'est fixé' in p.inner_text('#hs-pnow') and 'Concerne 3 compte(s)' in p.inner_text('#hs-pwho') and 'propre prix' not in p.inner_text('#hs-pwho'), f'{name} : le plan choisi a son propre prix (ici rien de fixé) et ses propres comptes')
        check('Â par semaine' in p.inner_text('#hs-price'), f'{name} : le prix se règle dans la monnaie du plan')
        p.fill('#hs-price-in', '2'); p.click('#hs-price-save'); p.click('#hs-price-save'); p.wait_for_selector('#hs-pbilling')
        pz = posted('/api/v1/station/hosting/price')[-1]
        check(pz == dict(price_zen_cents=200, plane='zen1') and VENT['by']['zen1']['price']['zen'] == 2 and VENT['by']['origin']['price']['zen'] == 5, f'{name} : le prix part avec le plan et ne touche pas ORIGIN')
        p.evaluate("document.querySelector('details.hs-rule').open = true"); p.wait_for_selector('#vt-p-friend')
        p.click('#vt-p-friend'); p.locator('.vt .vt-leg select').select_option(LEA); p.click('#vt-save'); p.wait_for_selector('#vt-now')
        check(posted('/api/v1/station/hosting/ventilation')[-1].get('plane') == 'zen1' and VENT['by']['zen1']['hosting']['rule'] and not VENT['by']['origin']['hosting']['rule'], f'{name} : la règle du compte technique est celle du plan, séparée des autres')
        check('Â' in p.inner_text('#vt-out'), f'{name} : l\'aperçu parle la monnaie du plan')
        STATE['zen1_captain'] = None
        p.goto(url + '#/hebergement?plane=zen1'); p.reload(); p.wait_for_selector('.err', timeout=5000)
        check('barre' in p.inner_text('main'), f'{name} : un plan dont on ne tient pas la barre le dit clairement')
        STATE['zen1_captain'] = 'alice@example.org'
        VENT['by']['zen1']['levels']['pending'] = None; VENT['by']['zen1']['hosting']['rule'] = None
        c.close()
    b.close()
srv.shutdown()
check(not errors, 'aucune erreur de console : ' + '; '.join(errors[:3]))
print(f'{len(failures)} échec(s)')
sys.exit(1 if failures else 0)
