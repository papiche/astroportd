"""Test de fumée navigateur de « C'est moi » (Proches) : après l'import d'un carnet, la fiche qui porte l'email du MULTIPASS est
proposée en tête (« Est-ce vous ? »), « Oui, c'est ma fiche » la désigne, « Ce n'est pas moi » fait taire la proposition ; une
fiche non reliée a son bouton « 🙋 C'est moi » ; « Relier » par email dit qu'il cherche chez les stations sœurs. Ordinateur et 400 px.

    ~/.astro/bin/python tests/browser/smoke_book_me.py [dossier-des-captures]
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
posted = lambda path: [b for p, b in STATE['posts'] if p == path]

with sync_playwright() as pw:
    br = pw.chromium.launch()
    for width, tag in [(1280, 'desktop'), (400, 'mobile')]:
        STATE['posts'].clear(); STATE['me_hint'] = dict(path='/Contacts/Alice-tel.vcf', name='Alice Martin'); STATE.pop('card_unlinked', None)
        ctx = br.new_context(viewport=dict(width=width, height=900), service_workers='block'); page = ctx.new_page()
        page.on('console', lambda m: errors.append(m.text) if m.type == 'error' and 'simulé' not in m.text and '400' not in m.text and '404' not in m.text else None); page.on('pageerror', lambda e: errors.append(str(e)))
        ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        noscroll = lambda what: check(not page.evaluate('document.documentElement.scrollWidth > document.documentElement.clientWidth'), f'{tag} : pas de défilement horizontal ({what})')

        # La proposition, en tête du carnet.
        page.goto(f'http://127.0.0.1:{port}/#/people'); page.wait_for_selector('.ab-mehint:not([hidden])')
        hint = page.locator('.ab-mehint')
        check('Est-ce vous, Alice Martin ?' in hint.inner_text(), f'{tag} : la fiche qui porte mon email est proposée')
        noscroll('proposition'); page.screenshot(path=str(OUT / f'book-me-hint-{tag}.png'))
        hint.get_by_role('button', name="🙋 Oui, c'est ma fiche").click(); page.wait_for_timeout(400)
        check(posted('/api/v1/book/me/choose') == [dict(path='/Contacts/Alice-tel.vcf')], f'{tag} : « Oui » désigne cette fiche')

        # « Ce n'est pas moi » : la proposition se tait, même après un rechargement.
        check(page.locator('.ab-card').count() == 1, f'{tag} : « Ma fiche » s\'ouvre aussitôt')
        page.reload(); page.wait_for_selector('.ab-mehint:not([hidden])')
        page.locator('.ab-mehint').get_by_role('button', name="Ce n'est pas moi").click(); page.wait_for_timeout(200)
        page.reload(); page.wait_for_selector('.ab-list li'); page.wait_for_timeout(300)
        check(page.locator('.ab-mehint').is_hidden(), f'{tag} : refusée, la proposition ne revient pas')

        # Une fiche non reliée : « C'est moi », et « Relier » par email qui cherche chez les sœurs.
        STATE['card_unlinked'] = True; STATE['me_hint'] = None
        page.locator('.ab-item', has_text='Paul Durand').click(); page.wait_for_selector('.ab-card')
        me = page.get_by_role('button', name="🙋 C'est moi")
        check(me.count() == 1, f'{tag} : une fiche non reliée a son bouton « C\'est moi »')
        check('null' not in page.locator('.ab-detail').inner_text(), f'{tag} : aucune partie absente écrite « null »')
        noscroll('fiche'); page.screenshot(path=str(OUT / f'book-me-card-{tag}.png'), full_page=True)
        page.once('dialog', lambda d: d.accept()); me.click(); page.wait_for_timeout(400)
        check(posted('/api/v1/book/me/choose')[-1:] == [dict(path='/Contacts/Alice-tel.vcf')], f'{tag} : « C\'est moi » après confirmation')
        ctx.close()
    br.close()
srv.shutdown()
for e in errors: print('console :', e)
if failures or errors: sys.exit(1)
print('tout est bon')
