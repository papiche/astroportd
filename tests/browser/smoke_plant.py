"""Test de fumée navigateur de la fiche plante (#/plante) : API simulée, fichiers statiques RÉELS de l'interface.

Depuis la visionneuse, « 🌿 Fiche plante » ; la fiche dit toujours qu'une reconnaissance peut se tromper ; sans clé de la
coopérative, on écrit soi-même le nom ; avec clé, « Reconnaître la plante » propose des espèces (la plus probable retenue,
⚠ sur une plante toxique) et préremplit depuis Wikipédia, source citée ; tout reste modifiable et « Enregistrer » envoie ce que
le membre a écrit. Ordinateur et téléphone (400 px), aucun défilement horizontal, aucune erreur de console.

    ~/.astro/bin/python tests/browser/smoke_plant.py [dossier-des-captures]
"""
import io, sys, tempfile
from pathlib import Path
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
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block'); page = ctx.new_page()
        page.on('console', lambda m: errors.append(m.text) if m.type == 'error' and 'simulé' not in m.text else None); page.on('pageerror', lambda e: errors.append(str(e))); page.on('response', lambda r: errors.append(f'{r.status} {r.url}') if r.status >= 400 else None)
        ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        noscroll = lambda what: check(not page.evaluate('document.documentElement.scrollWidth > document.documentElement.clientWidth'), f'{tag} : pas de défilement horizontal ({what})')

        # La visionneuse mène à la fiche.
        READING.update(state='local', local=['ocr', 'vision'], photos=dict(seen=3, waiting=0, more=False))
        page.goto(f'http://127.0.0.1:{port}/#/find?q=electricite+lea'); page.wait_for_selector('.fd-best')
        page.locator('.tile[data-path="/Scans/scan001.jpg"]').first.click(); page.wait_for_selector('#view[open]'); page.wait_for_timeout(300)
        check(page.locator('#view-t > button', has_text='Partager').count() == 1 and page.locator('#view-t > .vt-more').count() == 1, f'{tag} : la barre montre Partager et « Plus »')
        page.click('#view .vt-more > summary')
        link = page.locator('#view .vt-menu a', has_text='Fiche plante')
        check(link.count() == 1 and link.is_visible(), f'{tag} : « Plus » propose « 🌿 Fiche plante »')
        check(page.locator('#view .vt-menu button.danger', has_text='corbeille, 30 jours').count() == 1, f'{tag} : la suppression est à part et dit sa portée')
        link.click(); page.wait_for_selector('.pl-warn')
        check('#/plante?path=' in page.url and not page.locator('#view[open]').count(), f'{tag} : la fiche s’ouvre, la visionneuse se ferme')

        # « Publier dans les communs » (audit A05) : rien ne part sans voir ce qui part ; Annuler ne publie rien ; deux clics, une publication.
        page.goto(f'http://127.0.0.1:{port}/#/find?q=electricite+lea'); page.reload(); page.wait_for_selector('.fd-best')
        page.locator('.tile[data-path="/Scans/scan001.jpg"]').first.click(); page.wait_for_selector('#view[open]')
        pubs = lambda: [b for p_, b in STATE['posts'] if p_ == '/api/v1/ucloud/media/remix']
        n0 = len(pubs())
        page.click('#view .vt-more > summary'); page.locator('#view .vt-menu button', has_text='Publier dans les communs').click(); page.wait_for_selector('dialog.pc-dlg[open]')
        check('CC BY-SA 4.0' in page.inner_text('dialog.pc-dlg') and 'Partager' in page.inner_text('dialog.pc-dlg'), f'{tag} : la publication dit sa licence et la distingue d’un lien privé')
        page.locator('dialog.pc-dlg button', has_text='Annuler').click(); page.wait_for_selector('dialog.pc-dlg', state='detached', timeout=3000)
        check(len(pubs()) == n0 and page.locator('dialog.pc-dlg').count() == 0, f'{tag} : Annuler ne publie rien ({len(pubs()) - n0} publication(s), {page.locator("dialog.pc-dlg").count()} dialogue(s))')
        page.click('#view .vt-more > summary'); page.locator('#view .vt-menu button', has_text='Publier dans les communs').click(); page.wait_for_selector('dialog.pc-dlg[open]')
        page.fill('#pc-title', 'Ail au jardin'); page.evaluate("() => { const f = document.querySelector('dialog.pc-dlg form'); f.requestSubmit(); f.requestSubmit(); }"); page.wait_for_timeout(500)
        check(len(pubs()) == n0 + 1 and pubs()[-1]['title'] == 'Ail au jardin', f'{tag} : deux clics, une seule publication, avec le titre choisi')
        page.keyboard.press('Escape'); page.wait_for_timeout(200)

        # Sans clé : on écrit le nom soi-même.
        PLANT.update(available=False, fiche=None)
        page.goto(f'http://127.0.0.1:{port}/#/plante?path=%2FPhotos%2Fail.jpg'); page.reload(); page.wait_for_selector('.pl-warn')
        check('ne consommez jamais' in page.inner_text('.pl-warn'), f'{tag} : l’avertissement est toujours là')
        check(page.locator('button', has_text='Reconnaître la plante').count() == 0 and 'ajoutez votre clé Pl@ntNet' in page.inner_text('main') and page.locator('main a[href="#/devices"]').count() >= 1, f'{tag} : sans clé, pas de bouton, on écrit le nom')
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
        check('visage=1' in page.locator('#view .vt-menu a', has_text='Fiche plante').get_attribute('href'), f'{tag} : visages trouvés → la fiche plante demandera d’entourer la plante')
        page.locator('#view button', has_text='Visages (3)').click(); page.wait_for_selector('.vf-panel'); page.wait_for_timeout(300)
        check(page.locator('button.vf-box').count() == 3 and page.locator('.vf-panel button', has_text='Qui est-ce').count() == 0, f'{tag} : un cadre-bouton par visage, pas une rangée de « Qui est-ce ? »')
        check('3 visage(s)' in page.inner_text('.vf-panel'), f'{tag} : le résumé invite à toucher un cadre')
        boxes = page.locator('button.vf-box')
        boxes.nth(0).click(); page.wait_for_timeout(200)
        check(page.locator('.vf-panel a', has_text='Léa').count() == 1 and page.locator('.vf-panel button', has_text='Ce n’est pas Léa').count() == 1, f'{tag} : un visage nommé mène à sa fiche, et se corrige')
        boxes.nth(1).click(); page.wait_for_timeout(200)
        check(page.locator('.vf-panel button', has_text='Oui, c’est Paul').count() == 1 and page.locator('.vf-panel button', has_text='Quelqu’un d’autre').count() == 1, f'{tag} : une ressemblance se confirme ou se corrige')
        boxes.nth(2).click(); page.wait_for_selector('.vf-panel .fp input')
        n0 = len(STATE['posts'])
        page.keyboard.type('s'); page.keyboard.press('ArrowRight'); page.wait_for_timeout(400)
        check(not any(p.startswith('/api/v1/ucloud/share') or p.startswith('/api/v1/share') for p, _ in STATE['posts'][n0:]) and page.locator('#share[open]').count() == 0 and page.locator('#view .vf-panel .fp').count() == 1, f'{tag} : taper « s » ou → dans la case ne partage rien et ne change pas de photo')
        page.fill('.vf-panel .fp input', 'lea'); page.wait_for_selector('.fp-list li:has-text("Léa Martin")')
        check(page.locator('.fp-list li[aria-selected=true]', has_text='Léa Martin').count() == 1 and page.locator('.fp-list li', has_text='Nouvelle fiche').count() == 1, f'{tag} : « lea » propose Léa Martin du carnet (sans accent), et une nouvelle fiche à part')
        page.screenshot(path=str(OUT / f'viewer-name-{tag}.png'))
        page.keyboard.press('Enter'); page.wait_for_timeout(500)
        check(any(p == '/api/v1/faces/assign' and b == {'ids': [9], 'name': 'Léa Martin', 'contact': 'lea-1'} for p, b in STATE['posts']), f'{tag} : Entrée range ce visage dans la fiche choisie (son UID)')
        boxes = page.locator('button.vf-box'); boxes.nth(1).click(); page.wait_for_timeout(200); page.keyboard.press('Escape'); page.wait_for_timeout(200)
        check(page.locator('#view[open]').count() == 1 and page.locator('.vf-panel .vf-head').count() == 0, f'{tag} : Échap revient au résumé sans fermer la photo')
        b = page.locator('button.vf-box').nth(0).bounding_box(); check(b and b['width'] > 0, f'{tag} : les cadres sont posés sur la photo')
        page.locator('.vf-panel button', has_text='Relancer').click(); page.wait_for_timeout(300)
        check(any(p == '/api/v1/faces/photo/scan' and b['path'] == '/Scans/scan001.jpg' for p, b in STATE['posts']), f'{tag} : « Relancer l’analyse » relance cette photo seule')
        noscroll('visionneuse et visages')
        page.screenshot(path=str(OUT / f'viewer-faces-{tag}.png'))
        STATE['photo_faces'] = {}; STATE['dav'].pop('/Scans/scan001.jpg', None)
        page.goto(f'http://127.0.0.1:{port}/#/find?q=electricite+lea'); page.reload(); page.wait_for_selector('.fd-best')
        page.locator('.tile[data-path="/Scans/scan001.jpg"]').first.click(); page.wait_for_selector('#view button:has-text("Visages")', state='visible')
        check('visage=1' not in page.locator('#view .vt-menu a', has_text='Fiche plante').get_attribute('href'), f'{tag} : sans visage, la fiche plante s’ouvre sans détour')
        page.keyboard.press('Escape')

        # Une personne visible (audit B13) : rien ne part tant que la plante n'est pas entourée, puis seule la zone part.
        img = io.BytesIO(); Image.new('RGB', (480, 320), (90, 160, 80)).save(img, 'PNG'); STATE.setdefault('dav', {})['/Photos/ail.jpg'] = img.getvalue()
        PLANT.update(available=True, fiche=None)
        page.goto(f'http://127.0.0.1:{port}/#/plante?path=%2FPhotos%2Fail.jpg&visage=1'); page.reload(); page.wait_for_selector('.pl-crop[open] .pl-cw img')
        page.wait_for_function("document.querySelector('.pl-cw img').naturalWidth > 1")
        rec = page.locator('button[data-label]')
        check(rec.is_disabled() and 'entourez seulement la plante' in page.inner_text('.pl-crop'), f'{tag} : une personne visible → rien ne part avant la zone')
        b = page.locator('.pl-cw img').bounding_box()
        page.mouse.move(b['x'] + b['width'] * .5, b['y'] + b['height'] * .25); page.mouse.down()
        page.mouse.move(b['x'] + b['width'] * .9, b['y'] + b['height'] * .75, steps=5); page.mouse.up()
        check(not rec.is_disabled() and 'zone entourée' in rec.inner_text(), f'{tag} : la zone entourée débloque la reconnaissance')
        page.screenshot(path=str(OUT / f'plant-crop-{tag}.png'))
        rec.click(); page.wait_for_selector('.pl-prop')
        crop = [b for p_, b in STATE['posts'] if p_ == '/api/v1/ucloud/plant'][-1].get('crop')
        check(crop and len(crop) == 4 and 450 <= crop[0] <= 550 and crop[2] >= 300 and all(isinstance(v, int) for v in crop), f'{tag} : seule la zone part, en millièmes entiers : {crop}')
        STATE['dav'].pop('/Photos/ail.jpg', None)

        # uPl@ntNet, sans clé Pl@ntNet : « Déjà vu ? » propose d'après les fiches déjà vues (ici et dans le cercle), ⚠ sur le
        # muguet, rien n'est choisi à la place du membre ; la zone entourée part avec la question et avec la fiche enregistrée.
        img = io.BytesIO(); Image.new('RGB', (480, 320), (90, 160, 80)).save(img, 'PNG'); STATE.setdefault('dav', {})['/Photos/ail.jpg'] = img.getvalue()
        PLANT.update(available=False, fiche=None); UPLANT.update(available=True, share=False, last=None)
        page.goto(f'http://127.0.0.1:{port}/#/plante?path=%2FPhotos%2Fail.jpg'); page.reload(); page.wait_for_selector('.pl-warn')
        seen = page.locator('button', has_text='Déjà vu ?')
        check(seen.count() == 1 and page.locator('button[data-label]').count() == 0, f'{tag} : sans clé Pl@ntNet, uPl@ntNet propose « Déjà vu ? »')
        page.locator('.pl-crop > summary').click(); page.wait_for_function("document.querySelector('.pl-cw img').naturalWidth > 1")
        check('uPl@ntNet' in page.inner_text('.pl-crop') and 'Pl@ntNet, sans' not in page.inner_text('.pl-crop'), f'{tag} : sans clé, la zone sert à uPl@ntNet, rien ne « part »')
        page.locator('.pl-cw img').scroll_into_view_if_needed(); b = page.locator('.pl-cw img').bounding_box()
        page.mouse.move(b['x'] + b['width'] * .1, b['y'] + b['height'] * .1); page.mouse.down()
        page.mouse.move(b['x'] + b['width'] * .6, b['y'] + b['height'] * .7, steps=5); page.mouse.up()
        seen.click(); page.wait_for_selector('.pl-guess .pl-prop')
        q = UPLANT['last']
        check(q and q['path'] == '/Photos/ail.jpg' and len(q.get('crop') or []) == 4 and set(q) == {'path', 'crop'}, f'{tag} : la question ne porte qu’un chemin et la zone : {q}')
        check(page.locator('.pl-guess .pl-prop').count() == 2 and not any(page.locator('.pl-guess .pl-prop input').nth(i).is_checked() for i in range(2)), f'{tag} : deux propositions, aucune choisie d’office')
        g = page.inner_text('.pl-guess')
        check('D’après 42 fiche(s)' in g and '82 %' in g and 'avec le cercle' in g and page.locator('.pl-guess .pl-bad').count() == 1, f'{tag} : d’où vient la proposition, sa part des votes, ⚠ sur le muguet')
        page.locator('.pl-guess .pl-prop input').first.check()
        check(page.input_value('#pl-sci') == 'Allium ursinum' and page.input_value('#pl-common') == 'Ail des ours', f'{tag} : choisir remplit le nom, rien de plus')
        noscroll('uPl@ntNet')
        page.screenshot(path=str(OUT / f'uplantnet-{tag}.png'), full_page=True)
        page.locator('button', has_text='Enregistrer la fiche').click(); page.wait_for_timeout(400)
        e = UPLANT['last']['fiche']
        check(e['species']['scientific'] == 'Allium ursinum' and set(e.get('crop') or {}) == {'x', 'y', 'w', 'h'} and e['crop']['w'] >= 300, f'{tag} : la fiche enregistrée garde la zone, uPl@ntNet en apprendra')
        UPLANT['guesses'], keep = [], UPLANT['guesses']
        page.locator('button', has_text='Déjà vu ?').click(); page.wait_for_selector('.pl-guess p[role=status]:has-text("rien vu de semblable")')
        check(True, f'{tag} : rien de semblable → uPl@ntNet le dit et invite à nommer la plante')
        UPLANT['guesses'] = keep
        STATE['dav'].pop('/Photos/ail.jpg', None)

        # Mes plantes : ce qu'uPl@ntNet a appris, combien de fois il a vu juste, et le choix d'apprendre avec le cercle.
        page.goto(f'http://127.0.0.1:{port}/#/plantes'); page.reload(); page.wait_for_selector('.pl-learn #pl-share')
        l = page.inner_text('.pl-learn')
        check('12 fiche(s) apprises, 30 venues du cercle, 9 espèce(s)' in l and 'a vu juste 5 fois sur 7' in l, f'{tag} : Mes plantes dit ce qu’uPl@ntNet a appris et ses essais')
        check(not page.locator('#pl-share').is_checked(), f'{tag} : le partage avec le cercle n’est pas choisi d’office')
        page.locator('label[for=pl-share]').click(); page.wait_for_timeout(300)
        check(UPLANT['share'] is True and page.locator('#pl-share').is_checked(), f'{tag} : cocher partage avec le cercle')
        page.locator('label[for=pl-share]').click(); page.wait_for_timeout(300)
        check(UPLANT['share'] is False, f'{tag} : décocher retire tout')
        noscroll('Mes plantes, uPl@ntNet')
        page.screenshot(path=str(OUT / f'uplantnet-list-{tag}.png'))
        UPLANT['available'] = False; page.reload(); page.wait_for_selector('.pl-card')
        check(page.locator('.pl-learn').inner_text().strip() == '', f'{tag} : station sans modèle de vision → rien d’uPl@ntNet')
        UPLANT['available'] = True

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
