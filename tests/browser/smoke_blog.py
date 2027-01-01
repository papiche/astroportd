"""Test de fumée navigateur de Mon blog : note et article publiés, partage du téléphone rangé en favori privé (fichier .url exact),
adresse Nostr (« Répondre » d'un blog ami) qui ouvre l'éditeur en mode réponse, lecture « Chez mes amis ». Aucune erreur de console.

    ~/.astro/bin/python tests/browser/smoke_blog.py [dossier-des-captures]

Hors de la CI (Playwright et Chromium requis) : à lancer avant de publier une modification de m-write.js ou m-favs.js.
"""
import sys, tempfile
from pathlib import Path
from mock_station import *  # noqa: F403 (données et gestionnaire simulés)

OUT = Path(sys.argv[1] if len(sys.argv) > 1 else tempfile.mkdtemp(prefix='astroportd-captures-'))
srv, port = start()
errors, failures = [], []
def check(cond, msg):
    print(('OK   ' if cond else 'FAIL ') + msg)
    if not cond: failures.append(msg)

SEED = """async () => { const c = await caches.open('astro-share'); await c.put('/ui/share/meta', new Response(JSON.stringify({ title: 'Recette du pain', text: '', url: 'https://exemple.org/pain', files: 0 }))); }"""
# nevent (NIP-19) d'une note : identifiant b9f5…, auteur 7e7e…, relai wss://r.example.
NEVENT = 'nevent1qqstna2yrezu5wghjvswqqculvvwxsrcvu7uc0f78gan4xqhvz49d9sppamhxue69uhhytn90psk6urvv5pzqln7n3p2jxl77x06j209lksmwtswhsdycy2pvulz09prfkr2mh6wpxk3mj'
with sync_playwright() as pw:
    b = pw.chromium.launch()
    for name, vp, scheme in [('desk', dict(width=1280, height=900), 'light'), ('m400', dict(width=400, height=860), 'dark')]:
        STATE['posts'].clear(); STATE['dav'] = {}
        c = b.new_context(viewport=vp, color_scheme=scheme); c.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        p = c.new_page()
        p.on('pageerror', lambda e: errors.append(str(e)))
        p.on('console', lambda m: m.type == 'error' and 'Service Worker' not in m.text and errors.append(m.text))
        # Note et article.
        p.goto(f'http://127.0.0.1:{port}/#/write'); p.wait_for_selector('textarea')
        # Aperçu de la note : retours à la ligne et liens cliquables, puis retour à l'écriture sans rien perdre.
        p.fill('.wr-note textarea', 'Ticket de caisse\nhttps://exemple.org/ticket.pdf'); p.click('.wr-note button:has-text("Aperçu")')
        check(p.is_visible('.wr-notepv') and not p.is_visible('.wr-note textarea'), f'{name} : l’aperçu de la note remplace le champ')
        check(p.locator('.wr-notepv p').count() == 2 and p.get_attribute('.wr-notepv a', 'href') == 'https://exemple.org/ticket.pdf', f'{name} : lignes et lien dans l’aperçu')
        p.click('.wr-note button:has-text("Écrire")')
        check(p.is_visible('.wr-note textarea') and not p.is_visible('.wr-notepv') and p.input_value('.wr-note textarea').startswith('Ticket'), f'{name} : retour à l’écriture, texte gardé')
        p.fill('textarea', 'Four allumé.'); p.click('button:text-is("Publier la note")'); p.wait_for_timeout(300)
        # Achat noté avec le quartier : texte lisible, tags comptables, et la coche repart décochée.
        p.click('.wr-buy summary'); p.fill('input[aria-label="Objet acheté"]', 'Gants'); p.fill('input[aria-label="Lieu d’achat"]', 'Marché')
        p.click('button:text-is("Publier la note")'); p.wait_for_timeout(200)
        check(len([1 for u, x in STATE['posts'] if u == '/api/v1/me/blog/publish']) == 1, f'{name} : achat sans montant, rien n’est publié')
        p.fill('input[aria-label="Montant"]', '4.9'); p.check('.wr-here input'); p.click('button:text-is("Publier la note")'); p.wait_for_timeout(400)
        buy = [x for u, x in STATE['posts'] if u == '/api/v1/me/blog/publish'][-1]
        check(buy['content'] == 'Gants\nMarché\n4.90 €' and buy['tags'] == [['t', 'achat'], ['price', '4.90', 'EUR']] and buy.get('here') is True, f'{name} : achat publié : {buy}')
        check(not p.is_checked('.wr-here input') and p.input_value('input[aria-label="Montant"]') == '', f'{name} : formulaire et quartier remis à zéro')
        p.goto(f'http://127.0.0.1:{port}/#/write?tab=article'); p.wait_for_selector('.wr-title')
        p.fill('.wr-title', 'Pourquoi une coopérative ?'); p.fill('.wr-md', '## Trois tiers\nTexte.'); p.wait_for_timeout(700)
        check(p.inner_text('.wr-preview').startswith('Trois tiers'), f'{name} : aperçu en direct')
        p.click('.au-modes button:has-text("Mes amis")')
        p.click('button:text-is("Publier")'); p.wait_for_timeout(500)
        sent = [x for u, x in STATE['posts'] if u == '/api/v1/me/blog/publish']
        check(sent[0] == dict(kind=1, content='Four allumé.', tags=[], audience='public'), f'{name} : note publiée (publique par défaut)')
        art = next((x for x in sent if x['kind'] == 30023), {})
        check(['d', 'pourquoi-une-cooperative'] in art.get('tags', []) and art.get('audience') == 'friends', f'{name} : article réservé aux amis, identifiant tiré du titre')
        # « À la carte » : la tour en miniature. On coche l'étage Ami, on écarte Marc, on publie : le serveur reçoit étages, noms, groupes, exceptions.
        p.goto(f'http://127.0.0.1:{port}/#/write?tab=article&new=2'); p.wait_for_selector('.wr-title')
        p.fill('.wr-title', 'Fête du village'); p.fill('.wr-md', 'Rendez-vous samedi.')
        p.click('.au-modes button:has-text("À la carte")'); p.wait_for_selector('.au-floor')
        check(p.locator('.au-floor').count() == 5 and 'Famille' in p.locator('.au-floor').first.inner_text(), f'{name} : cinq étages à cocher, Famille en haut')
        check('Personne n' in p.inner_text('.au-sum'), f'{name} : rien de coché : l\'écran le dit')
        p.click('.au-floor[data-l="3"]'); p.wait_for_function("document.querySelector('.au-sum').innerText.includes('2 personnes liront')")
        p.select_option('select[aria-label="Sauf…"]', label='Marc'); p.wait_for_function("document.querySelector('.au-sum').innerText.includes('1 personne lira')")
        p.locator('.wr-aud').screenshot(path=str(OUT / f'audience-{name}.png'))
        p.click('button:text-is("Publier")'); p.wait_for_timeout(500)
        art2 = [x for u, x in STATE['posts'] if u == '/api/v1/me/blog/publish' and x['kind'] == 30023][-1]
        check(art2.get('audience') == 'custom' and art2.get('audience_spec') == {'circles': [3], 'people': [], 'groups': [], 'except': ['cd' * 32]}, f'{name} : l\'article part avec ses étages cochés et son exception')
        # Une note réservée : même tour, dans l'éditeur de note.
        p.goto(f'http://127.0.0.1:{port}/#/write'); p.wait_for_selector('textarea'); p.fill('textarea', 'Entre nous.')
        p.click('.au-modes button:has-text("À la carte")'); p.wait_for_selector('.au-floor'); p.click('.au-floor[data-l="5"]'); p.click('.au-floor[data-l="3"]')
        p.click('button:text-is("Publier la note")'); p.wait_for_timeout(400)
        note2 = [x for u, x in STATE['posts'] if u == '/api/v1/me/blog/publish' and x['kind'] == 1][-1]
        check(note2.get('audience') == 'custom' and sorted(note2['audience_spec']['circles']) == [3, 5], f'{name} : une note peut elle aussi être réservée à des étages')
        # Partage du téléphone → favori privé, fichier .url exact (pas du JSON).
        p.goto(f'http://127.0.0.1:{port}/#/'); p.wait_for_timeout(300); p.evaluate(SEED)
        p.goto(f'http://127.0.0.1:{port}/#/write?shared=1'); p.wait_for_selector('.wr-choice')
        p.screenshot(path=str(OUT / f'blog-{name}-share.png'))
        p.click('button:has-text("Ranger") >> nth=-1'); p.wait_for_selector('.wr-favs li a')
        check(STATE['dav'].get('/Favoris/Recette du pain.url') == b'[InternetShortcut]\r\nURL=https://exemple.org/pain\r\n', f'{name} : favori rangé en raccourci .url')
        check('exemple.org' in p.inner_text('.wr-favs'), f'{name} : le favori est listé')
        # « Répondre » d'un blog ami : l'adresse Nostr ouvre l'éditeur de SA station en mode réponse.
        p.goto(f'http://127.0.0.1:{port}/#/write?nostr=web%2Bastro%3A{NEVENT}'); p.wait_for_timeout(600)
        check('Vous répondez à une note' in p.inner_text('main'), f'{name} : adresse Nostr → mode réponse')
        # Chez mes amis : un article réservé se lit ici.
        p.goto(f'http://127.0.0.1:{port}/#/write?tab=friends'); p.wait_for_selector('.wr-friend')
        p.click('.wr-friend >> nth=1'); p.wait_for_selector('.wr-reader h1')
        check('Réservé pour vous' in p.inner_text('.wr-reader'), f'{name} : article réservé lu chez mes amis')
        p.screenshot(path=str(OUT / f'blog-{name}-friends.png'), full_page=True)
        check(p.locator(f'.wr-reader a[href="#/chat?peer={"ef" * 32}"]').count() == 1, f'{name} : un article d’ami mène à la conversation avec son auteur')
        # Depuis la fiche d'une personne (« Ses articles ») : seulement les siens, et un geste pour revenir à tous.
        p.goto(f'http://127.0.0.1:{port}/#/'); p.goto(f'http://127.0.0.1:{port}/#/write?tab=friends&who=' + 'cd' * 32); p.wait_for_selector('.wr-friend')
        check(p.locator('.wr-friend').count() == 1 and 'Articles de Léa' in p.inner_text('main') and p.locator('a[href="#/write?tab=friends"]').count() >= 1, f'{name} : « Ses articles » ne montre que les siens')
        # La fiche contact est le pivot de la personne : écrire, appeler, payer, lire ses articles, la ranger dans un cercle.
        p.goto(f'http://127.0.0.1:{port}/#/people?c=/Contacts/Lea.vcf'); p.wait_for_selector('.ab-head a[href^="#/write?tab=friends&who="]')
        head = p.inner_text('.ab-head')
        check(all(x in head for x in ['Écrire', 'Appeler', 'Payer', 'Ses articles']), f'{name} : la fiche mène à tout ce qu’on fait avec la personne')
        p.wait_for_selector('.ab-circle select'); check(p.locator('.ab-circle select').count() == 1, f'{name} : son cercle se règle depuis la fiche')
        # Bêta : la carte de l'accueil, « Annuler » ferme même vide, un retour part avec les bons champs. Le titre de la carte est un
        # bouton de repli (m-fold.js) : on vise les boutons d'action.
        p.goto(f'http://127.0.0.1:{port}/#/'); p.wait_for_selector('.bt-card button')
        check('Astroport est en bêta' in p.inner_text('.bt-card'), f'{name} : la bêta est annoncée')
        p.click('.bt-card .bt-acts button >> nth=0'); p.wait_for_selector('dialog.bt-dialog[open]')
        p.click('dialog.bt-dialog button:text-is("Annuler")'); p.wait_for_timeout(200)
        check(p.locator('dialog.bt-dialog').count() == 0, f'{name} : « Annuler » ferme le formulaire vide')
        p.click('.bt-card .bt-acts button >> nth=0'); p.fill('dialog.bt-dialog input:not([type])', 'Photo à l’envers'); p.fill('dialog.bt-dialog textarea', 'Après le déménagement, une photo est tournée.')
        p.click('dialog.bt-dialog button:text-is("Envoyer")'); p.wait_for_timeout(400)
        fb = [x for u, x in STATE['posts'] if u == '/api/v1/feedback']
        check(fb and fb[-1]['source'] == 'astroportd' and fb[-1]['category'] == 'bug' and fb[-1]['share_identity'] is False, f'{name} : retour envoyé : {fb[-1:]}')
        p.screenshot(path=str(OUT / f'blog-{name}-beta.png'), full_page=True)
        c.close()

check(not errors, 'aucune erreur de console : ' + '; '.join(errors[:3]))
print('RESULT', 'FAIL' if failures else 'OK')
sys.exit(1 if failures else 0)
