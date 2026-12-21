"""Scènes des modes d'emploi : ce que la station simulée répond pour raconter chaque procédure, et les procédures elles-mêmes
(une liste de gestes par mode d'emploi, voir `capture.py`)."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'tests' / 'browser'))
import mock_station as M  # noqa: E402

SCENE = dict(who='alice', ask='none')
ALICE = dict(hex='aa' * 32, email='alice@exemple.org', captain=False, ai=False, plants=True)  # plants : la coopérative a une clé Pl@ntNet (sous-onglet Fichiers › Plantes)
LEA = dict(hex='ab' * 32, email='lea@exemple.org', captain=False, ai=False)

# Ce que la station simulée répond en plus (ou autrement) pour les besoins du récit.
def extra_get(p):
    who = SCENE['who']
    if p == '/health': return dict(status='ok')
    if p == '/api/v1/me': return ALICE if who == 'alice' else LEA
    if p == '/api/v1/dashboard': return dict(sovereignty=dict(encrypted_files=SCENE.get('files', 128)))
    if p == '/api/v1/me/footprint': return dict(disk=dict(used_bytes=3 << 30, quota_bytes=20 << 30), privacy=dict(gps=0, sensitive=0))
    if p == '/api/v1/faces': return dict(enabled=True, unknown=0 if SCENE.get('calm') else 6, suggestions=[] if SCENE.get('calm') else [dict(name='Léa', score=0.74)], people=[dict(name='Léa')])
    if p == '/api/v1/friends': return dict(friends=[dict(hex='ab' * 32, label='Léa', hosted=False)])
    if p == '/api/v1/devices': return dict(devices=[], max=16)
    # Une fiche plante publiée dans le commun (onglet Plantes › Publiées).
    if p == '/api/v1/ucloud/media': return dict(items=[*M.MEDIA, PLANT_PUB], pending=0)
    if p == '/api/v1/faces/pending-shares': return dict(pending=[] if SCENE.get('calm') else [dict(name='Léa', count=2)], auto_share=True)
    if p == '/api/v1/backup' and SCENE.get('nohost'):
        return dict(mine=None, friends=[dict(hex='ab' * 32, label='Léa')], share=None, hosting=[], guardians=[], safety={}, rescue=None)
    if p == '/api/v1/backup':
        if who == 'lea': return dict(mine=None, friends=[], share=None, hosting=[dict(owner='aa' * 32, label='Alice', status='accepted', used_bytes=2 << 30, quota_bytes=5 << 30, rescue=dict(station='lyon.coop'))])
        return dict(mine=dict(enabled=True, status='accepted', label='Léa', host='ab' * 32, files=128, backed_up_bytes=2 << 30, quota_bytes=5 << 30), friends=[dict(hex='ab' * 32, label='Léa')], hosting=[], share=None, rescue_friends=1)
    return None


class H(M.H):
    def do_GET(self):
        r = extra_get(self.path.split('?')[0])
        return self.send(200, r) if r is not None else super().do_GET()

    def do_POST(self):
        p = self.path
        if p == '/api/v1/register':
            n = int(self.headers.get('Content-Length', 0)); self.rfile.read(n)
            return self.send(200, dict(email='alice@exemple.org', token='JT', hex='aa' * 32, g1pub='G1', npub='npub1alice', nsec='nsec1…', nostrns='/ipns/k51', constellation='ORIGIN', lang='fr', card=M.CARD, card_svg=M.QR, **{'pass': '482913'}))
        if p == '/api/v1/ucloud/share':
            n = int(self.headers.get('Content-Length', 0)); self.rfile.read(n)
            return self.send(200, dict(url='https://station.exemple.org/s/k3x9f#cle-de-dechiffrement', items=1, expires_at=int(__import__('time').time()) + 72 * 3600, qr_svg=M.qr_svg('https://station.exemple.org/s/k3x9f#cle-de-dechiffrement')))
        if p == '/api/v1/restore/ask':
            n = int(self.headers.get('Content-Length', 0)); self.rfile.read(n)
            return self.send(200, dict(status=SCENE['ask'], sent=2, by='Léa'))
        return super().do_POST()


def _restore_ask(pg):
    SCENE['ask'] = 'waiting'; pg.wait_for_selector('#f:not([hidden])'); pg.fill('#card', M.CARD); pg.wait_for_timeout(300)


def _restore_done(pg):
    SCENE['ask'] = 'ready'; pg.wait_for_selector('#f:not([hidden])'); pg.fill('#card', M.CARD); pg.wait_for_selector('#done:not([hidden])')


def _register(pg):
    pg.wait_for_selector('#f:not([hidden])'); pg.fill('#email', 'alice@exemple.org')


def _registered(pg):
    _register(pg); pg.click('#go'); pg.wait_for_selector('#done:not([hidden])')


def _lea_alert(pg):
    pg.wait_for_selector('text=dit avoir perdu sa station'); pg.locator('label:has-text("je l\'ai reconnu")').click()


def _visio_run(pg):
    pg.wait_for_selector('details.fold', state='attached'); pg.evaluate("document.querySelectorAll('details.fold').forEach(d => d.open = true)")
    pg.check('#vi-pub'); pg.click('button:has-text("Diagnostiquer la station")'); pg.wait_for_selector('.vi-steps li')


def _select_file(pg):
    pg.wait_for_selector('input[aria-label="Sélectionner notes.txt"]'); pg.check('input[aria-label="Sélectionner notes.txt"]')


def _share_menu(pg):
    _select_file(pg); pg.click('.fm-selbar button:has-text("Partager…")'); pg.wait_for_selector('.fm-share')


def _share_dialog(pg):
    _share_menu(pg); pg.click('.fm-share button:has-text("Lien sécurisé privé")'); pg.wait_for_selector('#share input')


def _open_add(pg):
    pg.wait_for_selector('button:has-text("＋ Ajouter")'); pg.click('button:has-text("＋ Ajouter")')


PLANT_PUB = dict(type='plant', title='Allium ursinum — Ail des ours', path='/Photos/ail.jpg', fiche='/Photos/ail.media.json', level='circle',
                 plant=dict(scientific='Allium ursinum', common=['Ail des ours'], family='Amaryllidaceae', umap='43.6,1.4', edible='Oui, les feuilles', medicinal='', dangers='Confusion avec le muguet'),
                 commons=dict(spdx='CC-BY-SA-4.0'))


def _starter(chip):
    """Assistant « 📲 Connecter mon appareil » sur la plateforme `chip` (aucun appareil branché : il s'ouvre de lui-même)."""
    def prep(pg):
        pg.wait_for_selector('.dv-start'); pg.locator('.dv-start button', has_text=chip).click()
    return prep


def _starter_token(pg):
    _starter('Android')(pg)
    pg.locator('.dv-start button', has_text='Créer le jeton de cet appareil').click(); pg.wait_for_selector('.dv-start input.ac-token')
    pg.locator('.dv-start button', has_text='Android').click()
    pg.evaluate("document.querySelectorAll('#toasts .toast').forEach(t => t.remove())")


def _open_folds(pg):
    pg.wait_for_selector('details', state='attached'); pg.evaluate("document.querySelectorAll('main details').forEach(d => d.open = true)")


def _new_chat(pg):
    pg.wait_for_selector('button:has-text("✏️")'); pg.click('button:has-text("✏️")'); pg.wait_for_selector('input[placeholder^="Nom ou email"]')


# Ẑen, portefeuilles et billets (station du Capitaine, avec une UPlanet Âstro ajoutée).
M.STATE['billet_issuer'] = True
CARD_OF = lambda title: f'text={title} >> xpath=ancestor::*[contains(concat(" ", @class, " "), " card ")][1]'


def _join_token(pg):
    pg.wait_for_selector('#pl-key')
    pg.fill('#pl-key', 'astro-join:v1|…'); pg.fill('input[aria-label="Nom de l’UPlanet sur cette station"]', 'astro')


def _helm_auto(pg):
    M.STATE['zen1_captain'] = 'alice@example.org'
    pg.reload(); pg.wait_for_selector('main table tr:has-text("Monnaie libre") >> text=vous en êtes Capitaine')


def _desk(pg):
    M.STATE['zen1_captain'] = 'alice@example.org'
    pg.reload(); pg.wait_for_selector('#plane'); pg.wait_for_selector('main .up-head')


def _offer_open(pg):
    pg.wait_for_selector('table.mb-list'); pg.locator('summary', has_text='Offrir un portefeuille à un ami').click(); pg.wait_for_selector('#mo-plane')
    pg.fill('#mo-label', 'Bienvenue au marché')


def _offer_made(pg):
    _offer_open(pg); pg.click('button:has-text("Créer l’offre")'); pg.wait_for_selector('img.mo-qr'); pg.fill('.mo-send input', 'Lé'); pg.wait_for_selector('.mo-found button')


def _claim_ask(pg):
    M.WALLETS['taken'] = False
    pg.wait_for_selector('#choose:not([hidden])'); pg.click('#here'); pg.wait_for_selector('#ask:not([hidden])')


def _wallet_money(pg):
    look = M.PAYERS[0]['look']
    M.WALLETS['mine'] = [dict(origin='http://127.0.0.1', host='marche.example.org', plane='zen1', hex='a7' * 32, g1pub='5' + 'Ab' * 22, email='alice@example.org', name=look['name'], currency=look['currency'], symbol=look['symbol'], label='Bienvenue au marché', added_at=1790000000, zen_cents=1250)]
    pg.reload(); pg.wait_for_selector('.mz-wallets li')


def _billet_form(pg):
    pg.wait_for_selector('#bs-new', state='attached')
    if not pg.eval_on_selector('#bs-new', 'd => d.open'): pg.click('#bs-new > summary')
    pg.wait_for_selector('#bs-plane option[value=zen1]', state='attached'); pg.select_option('#bs-plane', 'zen1'); pg.wait_for_timeout(200)
    pg.select_option('#bs-count', '2'); pg.fill('#bs-amount', '20'); pg.dispatch_event('#bs-amount', 'input')


def _billet_made(pg):
    _billet_form(pg); pg.click('button:has-text("Créer et activer")'); pg.wait_for_selector('.bs-bill')


def _billet_place(pg):
    """Le choix « à destination » : la liste de suivi et ses coordonnées apparaissent."""
    _billet_form(pg); pg.click('.bs-opts > summary'); pg.select_option('#bs-place', 'require'); pg.fill('#bs-lat', '45.7640'); pg.fill('#bs-lon', '4.8357'); pg.wait_for_timeout(200)


def _billet_list(pg):
    """Mes billets créés : un billet financé en attente, un traceur avec son carnet (position exacte visible de l'émetteur seul), un encaissé."""
    place = dict(mode='ask', radius_m=0)
    M.STATE['billets_list'] = [
        dict(g1pub='g1' + 'A' * 42, status='ready', amount_zen=20, expires_at=None, return_to_issuer=False, place=dict(mode='require', radius_m=500), steps=[]),
        dict(g1pub='g1' + 'B' * 42, status='ready', amount_zen=10, expires_at=None, return_to_issuer=False, place=place, steps=[
            dict(id=1, at=1790000000, lat=45.76, lon=4.83, note='Passé de main en main au marché de Lyon.', blog='https://exemple.org/billet-voyageur', has_photo=False, exact=dict(lat=45.76412, lon=4.83571)),
            dict(id=2, at=1790400000, lat=43.3, lon=5.37, note='Arrivé à Marseille, merci Nadia !', has_photo=True, exact=dict(lat=43.29651, lon=5.36978))]),
        dict(g1pub='g1' + 'C' * 42, status='redeemed', amount_zen=10, expires_at=None, return_to_issuer=False, place=place, steps=[], scan=dict(lat=48.8566, lon=2.3522)),
    ]
    pg.reload(); pg.wait_for_selector('#bs-plane option[value=zen1]', state='attached'); pg.select_option('#bs-plane', 'zen1')
    pg.wait_for_selector('.bs-steps-d'); pg.evaluate("document.querySelectorAll('.bs-steps-d').forEach(d => d.open = true)")


def _circule_friend(pg):
    """Mon Ẑ circule : préréglage « un proche », Léa choisie, 10 %."""
    M.vent_reset(); pg.reload(); pg.wait_for_selector('#vt-p-friend'); pg.click('#vt-p-friend')
    pg.locator('.vt-leg select').select_option('ab' * 32); pg.wait_for_selector('#vt-out li')


def _circule_saved(pg):
    _circule_friend(pg); pg.click('#vt-save'); pg.wait_for_selector('#vt-now'); pg.fill('#vt-amount', '20')


def _hebergement_open(pg):
    """Hébergement d'ORIGIN, avec le sélecteur d'UPlanet (une UPlanet Ẑen dont on tient la barre)."""
    M.STATE['zen1_captain'] = 'alice@example.org'; M.vent_reset()
    pg.reload(); pg.wait_for_selector('#plane'); pg.wait_for_selector('#hs-now')


def _hebergement_levels(pg):
    _hebergement_open(pg); pg.fill('#hs-armateur', '4'); pg.click('#hs-add')
    pg.locator('.hs-row select').nth(1).select_option('ab' * 32); pg.locator('.hs-row .vt-num').nth(1).fill('1'); pg.wait_for_timeout(200)


def _hebergement_pending(pg):
    _hebergement_levels(pg); pg.click('#hs-save'); pg.wait_for_selector('#hs-pending')


def _hebergement_price(pg):
    _hebergement_open(pg); pg.fill('#hs-price-in', '2'); pg.wait_for_timeout(200)


def _hebergement_island(pg):
    M.vent_reset(); M.VENT['hosting']['carry'] = 100; pg.reload(); pg.wait_for_selector('#vt-island')


# Un mode d'emploi = des gestes, dans l'ordre. `marks` : ce qu'on entoure et numérote ; `region` : la carte photographiée.
PROCEDURES = {
    'creer-compte': [
        dict(url='/stations#nouveau', login=False, wait='#door-new', marks=['#door-new']),
        dict(url='/stations#nouveau', login=False, wait='#best-go', marks=['#best-go']),
        dict(url='/register', login=False, prep=_register, marks=['#email', '#go']),
        dict(url='/register', login=False, prep=_registered, marks=['#done']),
    ],
    'nommer-visages': [
        dict(url='/#/people/tri', wait='.pe-maybe, button:has-text("Oui, c\'est Marie")', hold=900, marks=['button:has-text("Oui, c\'est Marie")']),
        dict(url='/#/people/tri', wait='button:has-text("Nouvelle personne")', hold=900, marks=['button:has-text("Nouvelle personne")']),
        dict(url='/#/people/tri', wait='button:has-text("Partager avec Léa en 1 clic")', hold=900, marks=['button:has-text("Partager avec Léa en 1 clic")']),
    ],
    'recevoir-invitation': [
        dict(url=f'/i/{M.TOKEN}', login=False, wait='#f:not([hidden])', marks=['#email', '#go']),
    ],
    'retrouver-compte': [
        dict(url='/restore', login=False, prep=_restore_ask, marks=['#card', '#ask']),
        dict(url='/#/backup', who='lea', prep=_lea_alert, wait='[role=alert]', marks=['label:has-text("je l\'ai reconnu")'], region='[role=alert]'),
        dict(url='/restore', login=False, prep=_restore_done, marks=['#done']),
    ],
    'position': [
        dict(url='/#/mesh', server='capitaine', wide=430, height=900, wait='h2:has-text("Position de la station")',
             region='section.card:has(h2:has-text("Position de la station"))', marks=['input[type=search]', 'select#po-present', 'section.card:has(h2:has-text("Position de la station")) button:has-text("Enregistrer")']),
    ],
    'visio': [
        dict(url='/#/options', server='capitaine', wide=430, height=900, prep=_visio_run, region='.vi-steps >> xpath=ancestor::*[self::details or self::section][1]', marks=['button:has-text("Diagnostiquer la station")', 'label:has(#vi-pub)']),
    ],
    'deposer-fichiers': [
        dict(url='/#/cloud', prep=_open_add, hold=500, marks=['button:has-text("＋ Ajouter")', 'button:has-text("Téléverser des fichiers")']),
        dict(url='/#/cloud', wait='button:has-text("＋ Ajouter")', marks=['button:has-text("⋯") >> nth=0']),
        dict(url='/#/cloud?m=trash', wait='li:has-text("ancien-devis.pdf")', marks=['li:has-text("ancien-devis.pdf") button:has-text("Restaurer")']),
    ],
    'retrouver-fichier': [
        dict(url='/#/cloud', wait='input[placeholder^="Nom, description"]', marks=['input[placeholder^="Nom, description"]', 'button:has-text("🔍")']),
    ],
    'ecrire-ami': [
        dict(url='/#/chat', wait='button:has-text("✏️")', marks=['button:has-text("✏️")']),
        dict(url='/#/chat', prep=_new_chat, marks=['input[placeholder^="Nom ou email"]', 'button:has-text("Léa")']),
    ],
    'brancher-appareil': [
        dict(url='/#/devices', prep=_starter('Android'), hold=500, region='.dv-start', marks=['.dv-start button[aria-pressed="true"]', 'button:has-text("Créer le jeton de cet appareil")']),
        dict(url='/#/devices', prep=_starter_token, hold=500, region='.dv-start', marks=['.dv-start input.ac-token', '.dv-start a:has-text("F-Droid")', '.dv-start a:has-text("Ouvrir dans DAVx⁵")']),
        dict(url='/#/devices', prep=_starter('iPhone'), hold=500, region='.dv-start', marks=['.dv-start a:has-text("Installer le profil")']),
    ],
    'etre-a-labri': [
        dict(url='/#/backup', wait='h2:has-text("Suis-je à l’abri")', marks=['button:has-text("Mon compte")', 'button:has-text("Ma carte de secours")']),
    ],
    'membres': [
        dict(url='/#/members', server='capitaine', wide=430, height=900, wait='h2:has-text("Membres")', marks=['button:has-text("Actifs")', '#mb-find']),
        dict(url='/#/members?m=' + 'dd' * 32, server='capitaine', wide=430, height=1500, wait='.mb-sec .acts', region='main',
             marks=['h3:has-text("Espace et hébergement")', 'h3:has-text("Ce que la station lui prête")']),
        dict(url='/#/members?m=' + 'dd' * 32, server='capitaine', wide=430, height=1500, wait='.mb-sec .acts', region='.mb-sec:has(.acts)',
             marks=['button:visible:has-text("Retirer le compte")', 'button:visible:has-text("Supprimer…")']),
    ],
    'payer-recevoir': [
        dict(url='/#/recevoir', wait='#pay-amount', marks=['#pay-amount', 'button:has-text("Demander")']),
        dict(url='/#/payer', wait='button:has-text("Choisir dans mes proches")', marks=['button:has-text("Choisir dans mes proches")']),
    ],
    'partager-lien': [
        dict(url='/#/cloud', prep=_select_file, marks=['input[aria-label="Sélectionner notes.txt"]', '.fm-selbar button:has-text("Partager…")']),
        dict(url='/#/cloud', prep=_share_menu, region='.fm-share', marks=['.fm-share button:has-text("Lien sécurisé privé")']),
        dict(url='/#/cloud', prep=_share_dialog, region='#share', marks=['#share input']),
    ],
    'blog': [
        dict(url='/#/write', wait='button:has-text("Publier la note")', marks=['button:has-text("Publier la note")']),
        dict(url='/#/write', wait='text=Mes articles', marks=['text=📰 Article', 'text=🗂 Mes articles', 'text=🤝 Chez mes amis']),
    ],
    'choisir-gardien': [
        dict(url='/#/backup', nohost=True, wait='h2:has-text("Mes gardiens")', region='section.card:has(h2:has-text("Mes gardiens"))', marks=['button:has-text("Lui demander")']),
    ],
    'uplanet-barre': [
        dict(url='/#/planes', server='capitaine', wide=430, height=900, prep=_join_token, region=CARD_OF('Rejoindre une UPlanet'),
             marks=['#pl-key', 'input[aria-label="Nom de l’UPlanet sur cette station"]', 'main button:text-is("Rejoindre")']),
        # Après le redémarrage, le Capitaine d'ORIGIN a pris la barre tout seul ; la colonne « À faire » dit ce qui reste.
        dict(url='/#/planes', server='capitaine', wide=430, height=900, prep=_helm_auto, region='main table >> nth=0',
             marks=['main table tr:has-text("Monnaie libre") >> text=vous en êtes Capitaine', 'main table tr:has-text("Monnaie libre") a:has-text("Signer la charte")']),
        # Économie : l'UPlanet choisie au-dessus des sous-onglets ; Caisse, Coopérative et Île Ğ1 de zen1, dans l'interface d'ORIGIN.
        dict(url='/#/constellation?plane=zen1', server='capitaine', wide=430, height=900, prep=_desk, marks=['#plane', 'nav.segs', 'main .up-head']),
    ],
    'offrir-portefeuille': [
        dict(url='/#/members', server='capitaine', wide=430, height=900, prep=_offer_open, region='details:has(summary:has-text("Offrir un portefeuille à un ami"))',
             marks=['#mo-plane', '#mo-label', 'button:has-text("Créer l’offre")']),
        dict(url='/#/members', server='capitaine', wide=430, height=1100, prep=_offer_made, region='details:has(summary:has-text("Offrir un portefeuille à un ami"))',
             marks=['img.mo-qr', '.mo-card input[readonly]', '.mo-found button']),
    ],
    'accepter-portefeuille': [
        dict(url=f'/wallet/{M.WTOKEN}', server='capitaine', localhost=True, prep=lambda pg: (M.WALLETS.update(taken=False), pg.reload(), pg.wait_for_selector('#choose:not([hidden])')), marks=['#here']),
        dict(url=f'/wallet/{M.WTOKEN}', server='capitaine', localhost=True, prep=_claim_ask, marks=['#lead', '#yes']),
        dict(url='/#/money', server='capitaine', prep=_wallet_money, region='section.card:has(.mz-wallets)', marks=['.mz-wallets li']),
    ],
    'imprimer-billets': [
        dict(url='/#/billets', server='capitaine', wide=430, height=1100, prep=_billet_form, region='#bs-new',
             marks=['.bs-planes', '#bs-amount', 'button:has-text("Créer et activer")']),
        dict(url='/#/billets', server='capitaine', wide=430, height=1100, prep=_billet_made, region='section.card:has(h2:has-text("Planche créée"))',
             marks=['button:has-text("Imprimer la planche")', 'button:has-text("Tout financer")']),
        dict(url='/#/billets', server='capitaine', wide=430, height=1100, prep=_billet_place, region='#bs-new',
             marks=['#bs-place', '#bs-lat', '#bs-radius']),
        dict(url='/#/billets', server='capitaine', wide=430, height=1100, prep=_billet_list, region='section.card:has(h2:has-text("Mes billets créés"))',
             marks=['.bs-steps-d summary', '.bs-steps-d a >> nth=0', 'button:has-text("Retirer") >> nth=0']),
    ],
    'encaisser-billet': [
        dict(url='/scan', login=False, wait='#cam-on', open=['details.sc-manual'], marks=['#cam-on', '#manual']),
        dict(url='/scan?g1pub=g1' + 'Z' * 42, login=False, wait='#carnet:not([hidden])', hold=700, region='main', marks=['.sc-place', '#carnet-list']),
    ],
    'payeur': [
        dict(url='/#/members?m=' + 'cc' * 32, server='capitaine', wide=430, height=900, wait='#mb-p-' + 'cc' * 6, region='.mb-sec:has(#mb-p-' + 'cc' * 6 + ')', marks=['#mb-p-' + 'cc' * 6]),
    ],
    'faire-circuler': [
        dict(url='/#/circule', wait='#vt-p-friend', marks=['#vt-p-friend']),
        dict(url='/#/circule', prep=_circule_friend, marks=['.vt-leg select', '.vt-leg .vt-num >> nth=0']),
        dict(url='/#/circule', prep=_circule_saved, marks=['#vt-status', '#vt-amount', '#vt-now']),
    ],
    'niveaux-hebergement': [
        dict(url='/#/hebergement', server='capitaine', wide=430, height=900, prep=_hebergement_open, marks=['#plane', '#hs-armateur']),
        dict(url='/#/hebergement', server='capitaine', wide=430, height=900, prep=_hebergement_levels, marks=['#hs-add', '.hs-row select >> nth=1', '#hs-save']),
        dict(url='/#/hebergement', server='capitaine', wide=430, height=900, prep=_hebergement_pending, marks=['#hs-pending']),
        dict(url='/#/hebergement', server='capitaine', wide=430, height=900, prep=_hebergement_price, region='#hs-price', marks=['#hs-price-in', '#hs-price-save']),
        dict(url='/#/hebergement', server='capitaine', wide=430, height=900, prep=_hebergement_island, marks=['#vt-island']),
    ],
    'plantes': [
        dict(url='/#/plantes', wait='.pl-card', marks=['.pl-card >> nth=0']),
        dict(url='/#/plante?path=%2FPhotos%2Fail.jpg', wait='button:has-text("Reconnaître la plante")', hold=900, marks=['button:has-text("Reconnaître la plante")']),

        dict(url='/#/plantes?m=pub', wait='.pl-card', hold=600, marks=['button[data-m="pub"]', '.pl-card >> nth=0']),
    ],
}
