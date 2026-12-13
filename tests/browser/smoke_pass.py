"""Test de fumée navigateur du parcours « PASS oublié » (page publique /pass, alertes de Moi › Sauvegarde et de « Pour vous »).

Côté titulaire : carte refusée, carte reconnue, choix de la personne qui confirme, attente, confirmation, nouveau code (deux fois),
codes différents refusés, fin du parcours. Côté gardien : la demande à confirmer (case « je l'ai reconnu » avant de confirmer),
le refus ; côté titulaire connecté : la demande en cours et « Ce n'est pas moi : annuler ». Ordinateur et 400 px.

    ~/.astro/bin/python tests/browser/smoke_pass.py [dossier-des-captures]
"""
import sys
from pathlib import Path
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
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block', locale='fr-FR'); page = ctx.new_page()
        page.on('console', lambda m: errors.append(m.text) if m.type == 'error' and '400' not in m.text and '401' not in m.text and '403' not in m.text and '404' not in m.text else None); page.on('pageerror', lambda e: errors.append(str(e)))
        noscroll = lambda what: check(not page.evaluate('document.documentElement.scrollWidth > document.documentElement.clientWidth'), f'{tag} : pas de défilement horizontal ({what})')
        STATE['pass'] = STATE['pass_to'] = STATE['pass_done'] = None

        # Le lien sous la fenêtre de connexion mène à /pass.
        page.goto(f'http://127.0.0.1:{port}/'); page.wait_for_load_state('networkidle')
        check(page.locator('#login-2 a[href="/pass"]').count() == 1, f'{tag} : lien « PASS oublié ? » sous la connexion')

        page.goto(f'http://127.0.0.1:{port}/pass'); page.wait_for_selector('#card')
        check(page.locator('#who').is_hidden() and page.locator('#np').is_hidden(), f'{tag} : au départ, seule la carte est demandée')
        noscroll('départ'); page.screenshot(path=str(OUT / f'pass-0-{tag}.png'), full_page=True)

        # Une carte inconnue : l'erreur est dite, rien d'autre ne s'ouvre.
        page.fill('#card', 'astro-share:v1|bob@example.org|xx'); page.click('#check')
        page.wait_for_function("document.querySelector('#err').textContent.length > 0")
        check('aucun compte' in page.locator('#err').inner_text() and page.locator('#who').is_hidden(), f'{tag} : carte inconnue refusée')

        # La carte d'Alice : Léa (gardienne, en ligne) et le Capitaine sans nom public.
        page.fill('#card', PASS_CARD); page.click('#check'); page.wait_for_selector('#who:not([hidden])')
        items = page.locator('#list li').all_inner_texts()
        check(len(items) == 2 and '🟢' in items[0] and 'Léa' in items[0] and 'gardien' in items[0], f'{tag} : Léa, gardienne en ligne')
        check('Capitaine de votre station' in items[1] and '⚪' in items[1], f'{tag} : le Capitaine sans nom public est nommé par son rôle')
        check('3 demande' in page.locator('#rs').inner_text() and page.locator('#err').inner_text() == '', f'{tag} : demandes restantes dites, erreur effacée')
        check(page.locator('#need2').is_hidden() and page.locator('#nobody').is_hidden(), f'{tag} : pas de règle des deux gardiens pour un membre')
        noscroll('qui confirme'); page.screenshot(path=str(OUT / f'pass-1-{tag}.png'), full_page=True)

        # Demander à Léa : en attente, plus de bouton pour elle, l'autre reste possible.
        page.click('#list li:first-child button'); page.wait_for_function("document.querySelector('#rs').textContent.includes('En attente')")
        items = page.locator('#list li').all_inner_texts()
        check('alerte envoyée' in items[0] and page.locator('#list li:first-child button').count() == 0 and page.locator('#list li:nth-child(2) button').count() == 1, f'{tag} : Léa prévenue, le Capitaine reste possible')
        check(page.locator('#np').is_hidden(), f'{tag} : pas de nouveau code avant confirmation')
        noscroll('en attente'); page.screenshot(path=str(OUT / f'pass-2-{tag}.png'), full_page=True)

        # Léa confirme : la page le voit seule (relecture toutes les 5 s) et ouvre le choix du code.
        STATE['pass'] = 'approved'
        page.wait_for_selector('#np:not([hidden])', timeout=8000)
        check('Confirmé' in page.locator('#rs').inner_text() and 'a confirmé' in page.locator('#list li:first-child').inner_text(), f'{tag} : confirmation vue sans recharger')
        check(page.evaluate("document.activeElement.id") == 'np-t', f'{tag} : le regard est porté sur le choix du code')
        check(page.locator('#list button').count() == 0, f'{tag} : plus personne à demander une fois confirmé')
        noscroll('confirmé'); page.screenshot(path=str(OUT / f'pass-3-{tag}.png'), full_page=True)

        # Deux codes différents, puis un code trop simple, puis le bon.
        page.fill('#p1', '4826'); page.fill('#p2', '4827'); page.click('#save')
        check('différents' in page.locator('#err').inner_text() and STATE['pass_done'] is None, f'{tag} : deux codes différents refusés')
        page.fill('#p1', '1111'); page.fill('#p2', '1111'); page.click('#save')
        page.wait_for_function("document.querySelector('#err').textContent.includes('simple')")
        check(STATE['pass_done'] is None, f'{tag} : code trop simple refusé par la station')
        page.fill('#p1', '4826'); page.fill('#p2', '4826'); page.click('#save'); page.wait_for_selector('#done:not([hidden])')
        check(STATE['pass_done'] == '4826' and page.locator('#f').is_hidden() and page.locator('#np').is_hidden() and page.locator('#who').is_hidden(), f'{tag} : nouveau code enregistré, le reste se referme')
        check(page.input_value('#card') == '' and page.locator('#done a[href="/"]').count() == 1, f'{tag} : la carte est effacée de la page, lien pour se connecter')
        noscroll('fait'); page.screenshot(path=str(OUT / f'pass-4-{tag}.png'), full_page=True)
        ctx.close()

        # Côté gardienne (connectée) : la demande d'Alice, dans « Pour vous » et dans Moi › Sauvegarde.
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block', locale='fr-FR'); page = ctx.new_page()
        page.on('pageerror', lambda e: errors.append(str(e)))
        ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        STATE['backup'] = dict(mine=None, friends=[], hosting=[], share=None, pass_confirm=[dict(owner='cd' * 32, label='Alice', station='ici', at=1790000000, captain=False)], pass_reset=None)
        page.goto(f'http://127.0.0.1:{port}/#/'); page.wait_for_selector('.hm-news')
        check('Alice a oublié son code PASS' in page.locator('.hm-news').inner_text(), f'{tag} : la demande d’Alice dans « Pour vous »')
        page.goto(f'http://127.0.0.1:{port}/#/backup'); page.wait_for_selector('section[role=alert]')
        alert = page.locator('section[role=alert]', has_text='a oublié son code PASS')
        yes = alert.locator('button', has_text='Confirmer que c')
        check(yes.is_disabled(), f'{tag} : « Confirmer » attend la case « je l’ai reconnu(e) »')
        noscroll('gardienne'); page.screenshot(path=str(OUT / f'pass-guardian-{tag}.png'), full_page=True)
        alert.locator('input[type=checkbox]').check()
        check(yes.is_enabled(), f'{tag} : la case cochée ouvre « Confirmer »')
        n = len(STATE['posts']); yes.click(); page.wait_for_timeout(400)
        sent = [b for p, b in STATE['posts'][n:] if p == '/api/v1/backup/pass-reset']
        check(sent == [dict(op='answer', owner='cd' * 32, accept=True)], f'{tag} : la confirmation part, sans rien d’autre')
        n = len(STATE['posts']); alert.locator('button', has_text='Ce n').click(); page.wait_for_timeout(400)
        sent = [b for p, b in STATE['posts'][n:] if p == '/api/v1/backup/pass-reset']
        check(sent == [dict(op='answer', owner='cd' * 32, accept=False)], f'{tag} : le refus part')

        # Côté titulaire encore connecté ailleurs : la demande en cours et l'annulation.
        STATE['backup'] = dict(mine=None, friends=[], hosting=[], share=None, pass_confirm=[], pass_reset=dict(at=1790000000, expires_at=1790001800, asked=['Léa'], confirmed=0, need=1))
        page.goto(f'http://127.0.0.1:{port}/#/'); page.reload(); page.wait_for_selector('.hm-news')
        check('carte de secours sert à demander un nouveau code PASS' in page.locator('.hm-news').inner_text(), f'{tag} : la demande en cours dans « Pour vous »')
        page.goto(f'http://127.0.0.1:{port}/#/backup'); page.wait_for_selector('section[role=alert]')
        mine = page.locator('section[role=alert]', has_text='nouveau code PASS est en cours')
        check('Léa' in mine.inner_text(), f'{tag} : à qui la confirmation est demandée')
        noscroll('titulaire'); page.screenshot(path=str(OUT / f'pass-owner-{tag}.png'), full_page=True)
        n = len(STATE['posts']); b = mine.locator('button', has_text='Ce n'); b.click(); page.wait_for_timeout(200)
        armed = mine.locator('button', has_text='Confirmer ?')
        check(armed.count() == 1 and not [1 for p, _ in STATE['posts'][n:] if p == '/api/v1/backup/pass-reset'], f'{tag} : « Ce n’est pas moi » demande une confirmation')
        armed.click(); page.wait_for_timeout(400)
        sent = [b for p, b in STATE['posts'][n:] if p == '/api/v1/backup/pass-reset']
        check(sent == [dict(op='cancel')], f'{tag} : l’annulation part après confirmation')
        ctx.close()
    br.close()

srv.shutdown()
for e in errors: print('ERREUR console :', e)
print(f'{len(failures)} échec(s)'); sys.exit(1 if failures or errors else 0)
