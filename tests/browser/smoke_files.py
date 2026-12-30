"""Test de fumée navigateur de Fichiers (m-files.js) : barre qui suit la sélection, grille et tri retenus, « Qui voit ce fichier ? »,
corbeille avec « Annuler » (et écran Corbeille : restaurer, vider), raccourcis clavier, visionneuse (texte, musique, PDF), « Partager… »
en une porte, déplacement par glisser-déposer, dossier vide accueillant, jauge d'espace. Ordinateur et 400 px, en français et en anglais.

    ~/.astro/bin/python tests/browser/smoke_files.py [dossier-des-captures]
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
C0, T0 = copy.deepcopy(CLOUD), copy.deepcopy(TRASH)  # chaque passage part du même uCloud
row = lambda n: f'ul.files li[data-path="/{n}"]'

with sync_playwright() as pw:
    br = pw.chromium.launch()
    for width, tag in [(1280, 'desktop'), (400, 'mobile')]:
        CLOUD[:] = copy.deepcopy(C0); TRASH[:] = copy.deepcopy(T0)
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block'); page = ctx.new_page()
        page.on('console', lambda m: errors.append(m.text) if m.type == 'error' and 'simulé' not in m.text and '404' not in m.text else None); page.on('pageerror', lambda e: errors.append(str(e)))
        ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        noscroll = lambda what: check(not page.evaluate('document.documentElement.scrollWidth > document.documentElement.clientWidth'), f'{tag} : pas de défilement horizontal ({what})')
        url = f'http://127.0.0.1:{port}/#/cloud'

        # Racine : ce qui est privé, récents, jauge, corbeille ; dossiers gérés par la station présentés par ce qu'ils contiennent.
        page.goto(url); page.wait_for_selector(row('notes.txt')); page.wait_for_selector('.fm-recent .fm-rc')
        txt = page.inner_text('main')
        check('Tout ici est chiffré et privé' in txt, f'{tag} : la racine dit que tout est privé sauf ce qu\'on partage')
        check('utilisés sur' in txt and 'Corbeille (1)' in txt, f'{tag} : jauge d\'espace et corbeille au bas de la page')
        check('reçus de vos proches' in page.inner_text(row('Partages')) and page.locator(row('Partages') + ' .fm-lock').count() == 1, f'{tag} : Partages expliqué et verrouillé')
        check(page.locator('.fbar:visible button:has-text("＋ Ajouter")').count() == 1 and page.locator('.fm-selbar:visible').count() == 0, f'{tag} : sans sélection, la barre ne propose qu\'Ajouter')
        noscroll('racine'); page.screenshot(path=str(OUT / f'files-root-{tag}.png'), full_page=True)

        # Qui voit ce fichier ?
        seen = page.locator(row('notes.txt') + ' .fm-seen')
        check(seen.count() == 1 and '🔗' in seen.inner_text() and '👥' in seen.inner_text(), f'{tag} : notes.txt montre lien et proches')
        check(page.locator(row('rapport.pdf') + ' .fm-seen').count() == 0, f'{tag} : un fichier privé n\'a pas de pastille')
        seen.click(); page.wait_for_selector('.fm-who li:has-text("Léa")')
        w = page.inner_text('.fm-who')
        check('lien sécurisé privé' in w and 'Envoyé à Léa' in w and 'Vous, chiffré' in w, f'{tag} : « Qui voit » dit le lien, les proches et vous')
        page.screenshot(path=str(OUT / f'files-who-{tag}.png')); page.keyboard.press('Escape')

        # Sélection : la barre devient barre de sélection ; Échap la vide.
        page.check(f'input[aria-label="Sélectionner notes.txt"]')
        check(page.locator('.fm-selbar:visible').count() == 1 and '1 sélectionné(s)' in page.inner_text('.fm-selbar'), f'{tag} : la sélection a sa barre, avec le compte')
        check(page.locator('.fbar:visible').count() == 0, f'{tag} : la barre du haut laisse la place')
        noscroll('sélection'); page.screenshot(path=str(OUT / f'files-select-{tag}.png'))
        page.click('.fm-selbar button:has-text("Partager…")'); page.wait_for_selector('.fm-share')
        opts = page.locator('.fm-share .fm-opt strong').all_inner_texts()
        check(opts == ['Lien sécurisé privé', 'Envoyer à des proches', 'Publier', 'Publier en commun'], f'{tag} : « Partager… » propose les façons de partager : {opts}')
        page.click('.fm-share button:has-text("Lien sécurisé privé")'); page.wait_for_selector('#share-b input')
        page.keyboard.press('Escape'); page.wait_for_timeout(150)
        page.keyboard.press('Escape'); page.wait_for_timeout(150)
        check(page.locator('.fm-selbar:visible').count() == 0, f'{tag} : Échap vide la sélection')

        # Corbeille avec « Annuler », sans recharger l'écran.
        page.check('input[aria-label="Sélectionner rapport.pdf"]'); page.click('.fm-selbar button:has-text("Supprimer")')
        page.wait_for_selector('.toast:has-text("mis à la corbeille") button:has-text("Annuler")')
        check(page.locator(row('rapport.pdf')).count() == 0 and 'Corbeille (2)' in page.inner_text('main'), f'{tag} : l\'élément quitte la liste, la corbeille le compte')
        page.click('.toast button:has-text("Annuler")'); page.wait_for_selector(row('rapport.pdf'))
        check('Corbeille (1)' in page.inner_text('main'), f'{tag} : « Annuler » remet l\'élément à sa place')

        # Clavier : Suppr range la sélection dans la corbeille.
        if tag == 'desktop':
            page.check('input[aria-label="Sélectionner chanson.mp3"]'); page.keyboard.press('Delete')
            page.wait_for_selector('.toast:has-text("mis à la corbeille")'); page.wait_for_timeout(200)
            check(page.locator(row('chanson.mp3')).count() == 0, 'desktop : Suppr met la sélection à la corbeille')
        else:
            page.locator(row('chanson.mp3') + ' .fm-more').click(); page.click('.fm-act button:has-text("Supprimer")')
            page.wait_for_selector('.toast:has-text("mis à la corbeille")'); page.wait_for_timeout(200)
            check(page.locator(row('chanson.mp3')).count() == 0, 'mobile : ⋯ › Supprimer met à la corbeille')

        # Écran Corbeille : restaurer, vider (en deux gestes).
        page.goto(url + '?m=trash'); page.wait_for_selector('li:has-text("chanson.mp3")')
        t = page.inner_text('main')
        check('ancien-devis.pdf' in t and 'effacé dans' in t and '30 jours' in t, f'{tag} : la corbeille dit quand chaque élément sera effacé')
        noscroll('corbeille'); page.screenshot(path=str(OUT / f'files-trash-{tag}.png'))
        page.click('li:has-text("chanson.mp3") button:has-text("Restaurer")'); page.wait_for_selector('.toast:has-text("restauré")')
        page.wait_for_timeout(200)
        check(page.locator('li:has-text("chanson.mp3")').count() == 0, f'{tag} : un élément restauré quitte la corbeille')
        page.click('button:has-text("Vider la corbeille")'); page.click('button:has-text("Confirmer ?")'); page.wait_for_selector('text=La corbeille est vide.')
        check(True, f'{tag} : vider la corbeille demande une confirmation, puis la corbeille est vide')

        # Grille et tri retenus.
        page.goto(url); page.wait_for_selector(row('notes.txt'))
        page.click('.fm-view'); page.wait_for_selector('.fm-grid .fm-tile')
        page.select_option('.fm-sort', 'big'); page.reload(); page.wait_for_selector('.fm-grid .fm-tile')
        names = page.locator('.fm-grid .fm-tile .fm-cap').all_inner_texts()
        check(names[:3] == ['Documents', 'Partages', 'Public'] and names[3] == 'chanson.mp3', f'{tag} : grille et tri « Plus gros » retenus, dossiers d\'abord : {names[:5]}')
        noscroll('grille'); page.screenshot(path=str(OUT / f'files-grid-{tag}.png'), full_page=True)
        page.click('.fm-view'); page.select_option('.fm-sort', 'name'); page.wait_for_selector('ul.files')

        # Visionneuse : texte, musique, PDF.
        page.click(row('notes.txt') + ' .fm-name button'); page.wait_for_selector('#view-b pre.view-txt')
        page.click('#view-n'); page.wait_for_selector('#view-b a:has-text("Ouvrir le PDF")')
        page.click('#view-x')
        page.click(row('chanson.mp3') + ' .fm-name button'); page.wait_for_selector('#view-b audio')
        check(True, f'{tag} : la visionneuse montre un texte, un PDF (à ouvrir) et une musique')
        page.click('#view-x')

        # Dossier vide : on y propose de déposer.
        page.goto(url + '?p=%2FVide'); page.wait_for_selector('.fm-empty')
        check('Ce dossier est vide' in page.inner_text('.fm-empty') and page.locator('.fm-empty button:has-text("Téléverser des fichiers")').count() == 1, f'{tag} : un dossier vide invite à déposer')

        # Dossier Public : il dit qu'il est public.
        page.goto(url + '?p=%2FPublic'); page.wait_for_selector(row('Public/affiche.png'))
        check('Ce dossier est public' in page.inner_text('main'), f'{tag} : le dossier Public dit qu\'il est lisible par tous')
        ctx.close()

    # Glisser-déposer d'un fichier sur un dossier (ordinateur).
    ctx = br.new_context(viewport=dict(width=1280, height=900), service_workers='block'); page = ctx.new_page()
    ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
    page.goto(f'http://127.0.0.1:{port}/#/cloud'); page.wait_for_selector(row('notes.txt'))
    page.drag_and_drop(row('notes.txt'), row('Documents')); page.wait_for_timeout(500)
    check(('MOVE', '/notes.txt') in STATE.get('dav_ops', []), 'glisser un fichier sur un dossier le déplace (MOVE)')
    ctx.close()

    # En anglais : rien ne reste en français.
    ctx = br.new_context(viewport=dict(width=1280, height=900), service_workers='block'); page = ctx.new_page()
    ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton')); localStorage.setItem('lang', 'en')")
    page.goto(f'http://127.0.0.1:{port}/#/cloud'); page.wait_for_selector(row('notes.txt')); page.wait_for_selector('.fm-recent .fm-rc')
    t = page.inner_text('main')
    check('Everything here is encrypted' in t and 'Recent' in t and 'Trash' in t and 'Corbeille' not in t and 'Récents' not in t, 'en : l\'écran est traduit : ' + t[:160].replace('\n', ' '))
    page.check('input[aria-label="Select notes.txt"]')
    check('1 selected' in page.inner_text('.fm-selbar') and 'Share…' in page.inner_text('.fm-selbar'), 'en : la barre de sélection est traduite')
    page.goto(f'http://127.0.0.1:{port}/#/cloud?m=trash'); page.wait_for_selector('main h2:has-text("Trash")')
    br.close()

check(not errors, 'aucune erreur de console : ' + str(errors[:3]))
srv.shutdown()
sys.exit(1 if failures else 0)
