"""Test de fumée navigateur de la fiche plante (#/plante) : API simulée, fichiers statiques RÉELS de l'interface.

Depuis la visionneuse, « 🌿 Fiche plante » ; la fiche dit toujours qu'une reconnaissance peut se tromper ; sans clé de la
coopérative, on écrit soi-même le nom ; avec clé, « Reconnaître la plante » propose des espèces (la plus probable retenue,
⚠ sur une plante toxique) et préremplit depuis Wikipédia, source citée ; tout reste modifiable et « Enregistrer » envoie ce que
le membre a écrit. Ordinateur et téléphone (400 px), aucun défilement horizontal, aucune erreur de console.

    ~/.astro/bin/python tests/browser/smoke_plant.py [dossier-des-captures]
"""
import io, sys
from pathlib import Path
from PIL import Image
from playwright.sync_api import sync_playwright
from mock_station import *  # noqa: F403

OUT = Path(sys.argv[1] if len(sys.argv) > 1 else '.')
srv, port = start()
errors, failures = [], []
def check(cond, msg):
    print(('OK   ' if cond else 'FAIL ') + msg)
    if not cond: failures.append(msg)

with sync_playwright() as pw:
    br = pw.chromium.launch()
    for width, tag in [(1280, 'desktop'), (400, 'mobile')]:
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block'); page = ctx.new_page()
        page.on('console', lambda m: errors.append(m.text) if m.type == 'error' and 'simulé' not in m.text else None); page.on('pageerror', lambda e: errors.append(str(e))); page.on('response', lambda r: errors.append(f'{r.status} {r.url}') if r.status >= 400 else None)
        ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        noscroll = lambda what: check(not page.evaluate('document.documentElement.scrollWidth > document.documentElement.clientWidth'), f'{tag} : pas de défilement horizontal ({what})')

        # La visionneuse mène à la fiche.
        READING.update(state='local', local=['ocr', 'vision'], photos=dict(seen=3, waiting=0, more=False))
        page.goto(f'http://127.0.0.1:{port}/#/find?q=electricite+lea'); page.wait_for_selector('.fd-best')
        page.locator('.tile[data-path="/Scans/scan001.jpg"]').first.click(); page.wait_for_selector('#view[open]'); page.wait_for_timeout(300)
        link = page.locator('#view a', has_text='Fiche plante')
        check(link.count() == 1, f'{tag} : la visionneuse propose « 🌿 Fiche plante »')
        link.click(); page.wait_for_selector('.pl-warn')
        check('#/plante?path=' in page.url and not page.locator('#view[open]').count(), f'{tag} : la fiche s’ouvre, la visionneuse se ferme')

        # Sans clé : on écrit le nom soi-même.
        PLANT.update(available=False, fiche=None)
        page.goto(f'http://127.0.0.1:{port}/#/plante?path=%2FPhotos%2Fail.jpg'); page.reload(); page.wait_for_selector('.pl-warn')
        check('ne consommez jamais' in page.inner_text('.pl-warn'), f'{tag} : l’avertissement est toujours là')
        check(page.locator('button', has_text='Reconnaître la plante').count() == 0 and 'n’est pas activée' in page.inner_text('main'), f'{tag} : sans clé, pas de bouton, on écrit le nom')
        page.fill('#pl-sci', 'Allium ursinum'); page.locator('button', has_text='Compléter depuis Wikipédia').click(); page.wait_for_selector('text=Prérempli depuis Wikipédia')
        check('pesto' in page.input_value('#pl-edible') and page.locator('a[href="https://fr.wikipedia.org/wiki/Ail_des_ours"]').count() == 1, f'{tag} : Wikipédia remplit les rubriques vides, source citée')

        # Avec clé : reconnaissance, propositions, choix, notes, enregistrement.
        PLANT.update(available=True, fiche=None)
        page.reload(); page.wait_for_selector('.pl-warn')
        page.locator('button', has_text='Reconnaître la plante').click(); page.wait_for_selector('.pl-prop')
        check(page.locator('.pl-prop').count() == 2 and page.locator('.pl-prop input').first.is_checked(), f'{tag} : propositions, la plus probable retenue')
        check(page.locator('.pl-prop .pl-bad').count() == 1, f'{tag} : ⚠ sur la plante toxique (muguet)')
        check(page.inner_text('h2').strip().endswith('Ail des ours'), f'{tag} : le titre prend le nom commun')
        page.fill('#pl-notes', 'Cueillie au bois de la Garenne'); page.fill('#pl-edible', 'Oui, les feuilles')
        page.locator('button', has_text='Enregistrer la fiche').click(); page.wait_for_timeout(400)
        sent = [b for p, b in STATE['posts'] if p == '/api/v1/ucloud/plant/fiche'][-1]['fiche']
        check(sent['notes'] == 'Cueillie au bois de la Garenne' and sent['edible'] == 'Oui, les feuilles' and sent['species']['scientific'] == 'Allium ursinum' and sent['wiki'] is False, f'{tag} : ce que le membre a écrit est envoyé')
        b = page.locator('.pl-grid textarea').first.bounding_box(); check(b and b['height'] >= 48, f'{tag} : champs au pouce')
        noscroll('fiche')
        page.screenshot(path=str(OUT / f'plant-{tag}.png'), full_page=True)

        # Visionneuse : une photo où l'on reconnaît quelqu'un n'offre pas « Fiche plante » ; « 👤 Visages » cadre et nomme.
        # Une vraie photo de 480 × 320 (la station simulée sert sinon un pixel) : les cadres se posent dans son repère.
        img = io.BytesIO(); Image.new('RGB', (480, 320), (120, 150, 110)).save(img, 'PNG'); STATE.setdefault('dav', {})['/Scans/scan001.jpg'] = img.getvalue()
        STATE['photo_faces'] = {'/Scans/scan001.jpg': [dict(id=7, name='Léa', suggest=None, contact=None, bbox=[60, 50, 170, 190]), dict(id=8, name=None, suggest='Paul', contact=None, bbox=[290, 70, 390, 200]), dict(id=9, name=None, suggest=None, contact=None, bbox=[200, 200, 260, 280])]}
        page.goto(f'http://127.0.0.1:{port}/#/find?q=electricite+lea'); page.reload(); page.wait_for_selector('.fd-best')
        page.locator('.tile[data-path="/Scans/scan001.jpg"]').first.click(); page.wait_for_selector('#view[open]'); page.wait_for_selector('#view button:has-text("Visages (3)")')
        check(not page.locator('#view a', has_text='Fiche plante').is_visible(), f'{tag} : visages trouvés → pas de « Fiche plante »')
        page.locator('#view button', has_text='Visages (3)').click(); page.wait_for_selector('.vf-panel')
        check(page.locator('.vf-panel a', has_text='Léa').count() == 1 and page.locator('.vf-panel button', has_text='Est-ce Paul ?').count() == 1, f'{tag} : le nom mène à la personne, la suggestion se confirme d’un geste')
        page.wait_for_timeout(300)
        check(page.locator('.vf-box').count() == 3, f'{tag} : les visages sont cadrés sur la photo')
        # « Qui est-ce ? » : une case pour le nommer sur place, sans quitter la photo.
        page.locator('.vf-panel button', has_text='Qui est-ce ?').click(); page.fill('.vf-name input', 'Marc'); page.locator('.vf-name button[type=submit]').click(); page.wait_for_timeout(400)
        check(any(p == '/api/v1/faces/assign' and b == {'ids': [9], 'name': 'Marc'} for p, b in STATE['posts']), f'{tag} : « Qui est-ce ? » nomme ce visage sur place')
        check(page.locator('.vf-panel a', has_text='Marc').count() == 1 and page.locator('.vf-name').count() == 0, f'{tag} : le nom donné s’affiche aussitôt')
        page.locator('.vf-panel button', has_text='Relancer').click(); page.wait_for_timeout(300)
        check(any(p == '/api/v1/faces/photo/scan' and b['path'] == '/Scans/scan001.jpg' for p, b in STATE['posts']), f'{tag} : « Relancer l’analyse » relance cette photo seule')
        noscroll('visionneuse et visages')
        page.screenshot(path=str(OUT / f'viewer-faces-{tag}.png'))
        STATE['photo_faces'] = {}; STATE['dav'].pop('/Scans/scan001.jpg', None)
        page.goto(f'http://127.0.0.1:{port}/#/find?q=electricite+lea'); page.reload(); page.wait_for_selector('.fd-best')
        page.locator('.tile[data-path="/Scans/scan001.jpg"]').first.click(); page.wait_for_selector('#view a:has-text("Fiche plante")', state='visible')
        check(page.locator('#view button', has_text='Visages').is_visible(), f'{tag} : sans visage, « Fiche plante » revient et « Visages » permet de chercher')
        page.keyboard.press('Escape')

        # Les plantes publiées ont leur onglet, plus la Médiathèque ; un ancien lien de la Médiathèque y mène.
        if not any(m.get('type') == 'plant' for m in MEDIA):
            MEDIA.append(dict(type='plant', title='Allium ursinum — Ail des ours', path='/Photos/ail.jpg', fiche='/Photos/ail.media.json', level='private',
                              plant=dict(scientific='Allium ursinum', common=['Ail des ours'], family='Amaryllidaceae', umap='43.6,1.4', edible='Oui, les feuilles', medicinal='', dangers='Confusion avec le muguet'), commons=dict(spdx='CC-BY-SA-4.0')))
        page.goto(f'http://127.0.0.1:{port}/#/plantes?m=pub'); page.reload(); page.wait_for_selector('.pl-card')
        check(page.locator('.pl-card', has_text='Ail des ours').count() == 1 and page.locator('button[data-m="pub"][aria-pressed="true"]').count() == 1, f'{tag} : « Publiées » montre la fiche publiée')
        page.locator('.pl-card', has_text='Ail des ours').click(); page.wait_for_selector('text=Amaryllidaceae')
        check('muguet' in page.inner_text('main') and page.locator('a', has_text='Ouvrir la fiche plante').count() == 1, f'{tag} : la fiche publiée dit ce qu’on en sait et rouvre la fiche plante')
        noscroll('plantes publiées')
        page.goto(f'http://127.0.0.1:{port}/#/media'); page.wait_for_selector('.mm-kinds')
        check(page.locator('.mm-kinds button', has_text='Plantes').count() == 0 and 'Ail des ours' not in page.inner_text('main'), f'{tag} : la Médiathèque ne mêle plus les plantes')
        page.goto(f'http://127.0.0.1:{port}/#/media?k=plant'); page.wait_for_selector('.pl-card')
        check('#/plantes?m=pub' in page.url, f'{tag} : l’ancien lien « Plantes » de la Médiathèque mène à l’onglet Plantes')
        ctx.close()
    br.close()
srv.shutdown()
errors = [e for e in errors if 'favicon' not in e]
check(not errors, 'aucune erreur de console ni réponse en échec : ' + '; '.join(errors[:5]))
sys.exit(1 if failures else 0)
