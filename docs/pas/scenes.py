"""Scènes des modes d'emploi : ce que la station simulée répond pour raconter chaque procédure, et les procédures elles-mêmes
(une liste de gestes par mode d'emploi, voir `capture.py`)."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'tests' / 'browser'))
import mock_station as M  # noqa: E402

SCENE = dict(who='alice', ask='none')
ALICE = dict(hex='aa' * 32, email='alice@exemple.org', captain=False, ai=False)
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


def _share_dialog(pg):
    _select_file(pg); pg.click('button:has-text("Partager la sélection")'); pg.wait_for_selector('#share input')


def _open_add(pg):
    pg.wait_for_selector('button:has-text("＋ Ajouter")'); pg.click('button:has-text("＋ Ajouter")')


def _open_add_device(pg):
    pg.wait_for_selector('#dv-label', state='attached'); pg.evaluate("document.querySelector('#dv-label').closest('details').open = true")
    pg.wait_for_selector('#dv-label')


def _open_folds(pg):
    pg.wait_for_selector('details', state='attached'); pg.evaluate("document.querySelectorAll('main details').forEach(d => d.open = true)")


def _new_chat(pg):
    pg.wait_for_selector('button:has-text("✏️")'); pg.click('button:has-text("✏️")'); pg.wait_for_selector('input[placeholder^="Nom ou email"]')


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
    ],
    'retrouver-fichier': [
        dict(url='/#/cloud', wait='input[placeholder^="Nom, description"]', marks=['input[placeholder^="Nom, description"]', 'button:has-text("🔍")']),
    ],
    'ecrire-ami': [
        dict(url='/#/chat', wait='button:has-text("✏️")', marks=['button:has-text("✏️")']),
        dict(url='/#/chat', prep=_new_chat, marks=['input[placeholder^="Nom ou email"]', 'button:has-text("Léa")']),
    ],
    'brancher-appareil': [
        dict(url='/#/devices', prep=_open_add_device, hold=500, marks=['#dv-label', '#dv-mode', 'button:has-text("Ajouter cet appareil")']),
    ],
    'etre-a-labri': [
        dict(url='/#/backup', wait='h2:has-text("Suis-je à l’abri")', marks=['button:has-text("Mon compte")', 'button:has-text("Ma carte de secours")']),
    ],
    'membres': [
        dict(url='/#/members', server='capitaine', wide=430, height=900, wait='h2:has-text("Membres")', marks=['button:has-text("Actifs")', '#mb-find']),
        dict(url='/#/members', server='capitaine', wide=430, height=900, wait='h2:has-text("Membres")', region='text=dormeur@example.org >> xpath=ancestor::*[.//button[contains(.,"Retirer le compte")]][1]',
             marks=['button:visible:has-text("Retirer le compte")', 'button:visible:has-text("Supprimer…") >> nth=1']),
    ],
    'payer-recevoir': [
        dict(url='/#/recevoir', wait='#pay-amount', marks=['#pay-amount', 'button:has-text("Demander")']),
        dict(url='/#/payer', wait='button:has-text("Choisir dans mes proches")', marks=['button:has-text("Choisir dans mes proches")']),
    ],
    'partager-lien': [
        dict(url='/#/cloud', prep=_select_file, marks=['input[aria-label="Sélectionner notes.txt"]', 'button:has-text("Partager la sélection")']),
        dict(url='/#/cloud', prep=_share_dialog, region='#share', marks=['#share input']),
    ],
    'blog': [
        dict(url='/#/write', wait='button:has-text("Publier la note")', marks=['button:has-text("Publier la note")']),
        dict(url='/#/write', wait='text=Mes articles', marks=['text=📰 Article', 'text=🗂 Mes articles', 'text=🤝 Chez mes amis']),
    ],
    'choisir-gardien': [
        dict(url='/#/backup', nohost=True, wait='h2:has-text("Mes gardiens")', region='section.card:has(h2:has-text("Mes gardiens"))', marks=['button:has-text("Lui demander")']),
    ],
    'plantes': [
        dict(url='/#/plantes', wait='.pl-card', marks=['.pl-card >> nth=0']),
        dict(url='/#/plante?path=%2FPhotos%2Fail.jpg', wait='button:has-text("Reconnaître la plante")', hold=900, marks=['button:has-text("Reconnaître la plante")']),
    ],
}
