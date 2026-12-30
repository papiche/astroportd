"""Test de fumée navigateur de « Inviter » (m-invite.js) et de la suite d'une rencontre, à 400 px et sur ordinateur.

    ~/.astro/bin/python tests/browser/smoke_invite.py [dossier-des-captures]

Vérifie : l'application s'appelle MULTIPASS ; Proches propose « Inviter » ; l'écran montre les personnes reconnues sans MULTIPASS,
crée le lien de leurs photos d'un geste (SMS et WhatsApp au numéro de la fiche), rouvre un lien qui attend au lieu d'en créer un
second, retire un lien ; la fiche d'une personne y mène ; « Se rencontrer » accueille quelqu'un sans MULTIPASS et ouvre sa fiche dès
qu'il a rejoint ; ✨ mène à la personne, jamais à « Mon code » ; la page du lien propose une autre station, qui garde l'invitation
jusqu'à l'acceptation. Aucune erreur de console, pas de défilement horizontal.
"""
import sys, tempfile
from pathlib import Path
from playwright.sync_api import sync_playwright
from mock_station import *  # noqa: F403

OUT = Path(sys.argv[1] if len(sys.argv) > 1 else tempfile.mkdtemp(prefix='astroportd-captures-'))
srv, port = start()
failures, errors = [], []
def check(cond, msg):
    print(('OK   ' if cond else 'FAIL ') + msg)
    if not cond: failures.append(msg)
posts = lambda path: [b for p_, b in STATE['posts'] if p_ == path]
U = f'http://127.0.0.1:{port}'
row = lambda **k: dict(dict(token=TOKEN, label='Paul', email=None, contact_path='/Contacts/Paul.vcf', count=3, state='pending', created_at=1790000000, expires_at=1791000000, opened_at=None, claimed_at=None, claimed_by=None, url='https://s.example/i/' + TOKEN), **k)

with sync_playwright() as pw:
    br = pw.chromium.launch()
    for name, vp in [('mobile', dict(width=400, height=860)), ('desktop', dict(width=1280, height=900))]:
        c = br.new_context(viewport=vp, locale='fr-FR', service_workers='block')
        c.add_init_script("if (!sessionStorage.getItem('nouveau')) localStorage.setItem('basic', btoa('alice@example.org:jeton'))")
        p = c.new_page()
        p.on('pageerror', lambda e: errors.append(str(e)))
        p.on('console', lambda m: m.type == 'error' and errors.append(m.text))
        STATE['posts'].clear(); STATE['deleted'].clear(); STATE['invites'] = None

        p.goto(U + '/#/people'); p.wait_for_selector('main a[href="#/inviter"]')
        check(p.text_content('.brand span') == 'MULTIPASS' and p.is_visible('.brand span') == (name == 'desktop') and p.title().endswith('· MULTIPASS'), f'{name} : l’application s’appelle MULTIPASS ({p.title()})')
        p.click('main a[href="#/inviter"]'); p.wait_for_selector('.iv-list li')
        txt = p.inner_text('main')
        check('Paul' in txt and 'Nina' in txt and 'Léa Martin' not in txt, f'{name} : reconnus sans MULTIPASS seulement (Léa a déjà le sien)')
        check('a rejoint' in txt and 'ouverte' in txt, f'{name} : l’état des invitations est montré')
        p.screenshot(path=str(OUT / f'invite-list-{name}.png'), full_page=True)
        p.click('.iv-list li:has-text("Paul") button'); p.wait_for_selector('.iv-qr')
        check(posts('/api/v1/invites')[-1:] == [dict(person='Paul', label='Paul', contact_path='/Contacts/Paul.vcf')], f'{name} : le lien part de la personne et de sa fiche ({posts("/api/v1/invites")[-1:]})')
        hrefs = dict(p.evaluate("[...document.querySelectorAll('main .ck-acts a.btn[target], main .ck-acts a.btn[href^=sms], main .ck-acts a.btn[href^=mailto]')].map(a => [a.textContent, a.getAttribute('href')])"))
        q = 'https%3A%2F%2Fs.example%2Fi%2F' + TOKEN
        check(hrefs.get('SMS', '').startswith('sms:+33612345678?&body=') and hrefs.get('WhatsApp', '').startswith('https://wa.me/33612345678?text=') and hrefs.get('Email', '').startswith('mailto:') and all(q in x for x in hrefs.values()), f'{name} : SMS et WhatsApp au numéro de la fiche ({hrefs})')
        check('photos de groupe comprises' in p.inner_text('main'), f'{name} : dit que les photos de groupe partent aussi')
        p.screenshot(path=str(OUT / f'invite-link-{name}.png'), full_page=True)
        p.click('.iv-list li:has-text("Nina") button'); p.wait_for_timeout(400)
        check(posts('/api/v1/contacts/from-person')[-1:] == [dict(name='Nina')], f'{name} : sans fiche, la sienne est créée d’abord')
        p.click('.iv-sent li:has-text("Zoé") button'); p.wait_for_timeout(300)
        check(STATE['deleted'] == ['/api/v1/invites/' + '2' * 32], f'{name} : retirer supprime le lien')

        # Un lien qui attend déjà n'est pas doublé.
        STATE['invites'] = dict(invites=[row()]); n = len(posts('/api/v1/invites'))
        p.goto(U + '/#/people?c=%2FContacts%2FPaul.vcf'); p.wait_for_selector('main a[href^="#/inviter?c="]')
        check(p.inner_text('main a[href^="#/inviter?c="]').strip() == '💌 Envoyer ses photos', f'{name} : la fiche propose « Envoyer ses photos »')
        p.click('main a[href^="#/inviter?c="]'); p.wait_for_selector('main input[readonly]')
        check(len(posts('/api/v1/invites')) == n and p.input_value('main input[readonly]').endswith(TOKEN), f'{name} : le lien en attente est rouvert, pas doublé')

        # Un ancien lien sans photo ne tient pas lieu d'envoi : la personne reconnue depuis reçoit un nouveau lien, avec ses photos.
        STATE['invites'] = dict(invites=[row(count=0)])
        p.goto(U + '/#/people'); p.wait_for_selector('main a[href="#/inviter"]'); p.click('main a[href="#/inviter"]')
        p.wait_for_selector('.iv-list li:has-text("Paul") button:has-text("Envoyer ses photos")'); p.click('.iv-list li:has-text("Paul") button:has-text("Envoyer ses photos")'); p.wait_for_selector('.iv-qr')
        check(len(posts('/api/v1/invites')) == n + 1 and posts('/api/v1/invites')[-1].get('person') == 'Paul', f'{name} : un lien vide en attente n’empêche pas d’envoyer les photos')

        # Face à face, quelqu'un sans MULTIPASS : son lien, puis sa fiche dès qu'il a rejoint.
        p.goto(U + '/#/rencontre'); p.wait_for_selector('.pay-qr img'); p.click('main button:has-text("Pas encore de MULTIPASS")')
        p.fill('#iv-name', 'Léa'); p.click('main button:has-text("Créer son lien")'); p.wait_for_selector('.iv-qr')
        check(posts('/api/v1/invites')[-1] == dict(bare=True, label='Léa', days=1), f'{name} : invitation sans photo, un jour')
        p.screenshot(path=str(OUT / f'invite-newcomer-{name}.png'), full_page=True)
        STATE['invites'] = dict(invites=[row(label='Léa', state='claimed', claimed_at=1790000200, claimed_by='ab' * 32)])
        p.wait_for_selector('.pay-firsts', timeout=9000)
        check(p.inner_text('.pay-name') == 'Léa', f'{name} : il a rejoint, sa fiche s’ouvre avec la suite')

        # ✨ : plusieurs proches → « Avec qui ? » → la personne ; jamais « Mon code ».
        p.goto(U + '/#/parcours'); p.click('main a[href="#/rencontre?avec=1"] >> nth=0'); p.wait_for_selector('.pay-pick')
        check(not p.is_visible('.pay-qr img'), f'{name} : ✨ ne renvoie plus à « Mon code »')
        p.click('.pay-pick:has-text("Léa")'); p.wait_for_selector('.pay-firsts')
        check(True, f'{name} : ✨ → Léa → la suite ensemble')
        check(not p.evaluate('document.documentElement.scrollWidth > window.innerWidth'), f'{name} : pas de défilement horizontal')
        c.close()

        # Le nouveau venu : une autre station depuis la page du lien, puis /claim → inscription → acceptation.
        c = br.new_context(viewport=vp, locale='fr-FR', service_workers='block'); p = c.new_page()
        p.on('pageerror', lambda e: errors.append(str(e)))
        p.goto(f'{U}/i/{TOKEN}'); p.wait_for_selector('#f:not([hidden])'); p.click('#pick'); p.wait_for_selector('#list li')
        check(p.url.endswith('/stations#invite=' + TOKEN) and p.is_visible('#new'), f'{name} : l’annuaire garde l’invitation')
        links = p.evaluate("[...document.querySelectorAll('#list a')].map(a => a.getAttribute('href'))")
        check('/i/' + TOKEN in links and all(x.startswith('/i/') or '/claim#origin=' in x for x in links) and any('toulouse' in x for x in links) and not any('ancienne' in x for x in links), f'{name} : chaque station (assez récente) mène à l’invitation ({links})')
        p.goto(f'http://localhost:{port}/claim#origin=http%3A%2F%2Flocalhost%3A9&token={TOKEN}'); p.wait_for_selector('#signup')
        p.screenshot(path=str(OUT / f'invite-claim-{name}.png'), full_page=True)
        p.click('#signup'); p.wait_for_selector('#f:not([hidden])'); p.fill('#email', 'lea@example.org'); p.click('#go'); p.wait_for_selector('#done:not([hidden])')
        check(p.inner_text('#open') == 'Accepter l’invitation', f'{name} : une fois inscrit, l’invitation est proposée')
        p.click('#open'); p.wait_for_selector('#ask:not([hidden])'); p.click('#yes'); p.wait_for_selector('#done:not([hidden])')
        check(posts('/api/v1/invites/remote-accept')[-1:] == [dict(origin='http://localhost:9', token=TOKEN)], f'{name} : acceptée depuis sa nouvelle station')
        c.close()
    # Un invité étranger garde sa langue jusqu'au bout de l'inscription.
    for loc, title, ready in [('en-GB', 'Create my MULTIPASS', 'Your MULTIPASS is ready'), ('es-ES', 'Crear mi MULTIPASS', 'Su MULTIPASS está listo')]:
        c = br.new_context(viewport=dict(width=400, height=860), locale=loc, service_workers='block'); p = c.new_page()
        p.on('pageerror', lambda e: errors.append(str(e))); p.on('console', lambda m: m.type == 'error' and errors.append(m.text))
        p.goto(U + '/register'); p.wait_for_selector('#f:not([hidden])')
        check(p.inner_text('h1') == title and p.title() == title and p.input_value('#lang') == loc[:2], f'{loc} : la page d’inscription est traduite')
        p.screenshot(path=str(OUT / f'register-{loc[:2]}.png'), full_page=True)
        p.fill('#email', 'lea@example.org'); p.click('#go'); p.wait_for_selector('#done:not([hidden])')
        check(p.inner_text('#done-t') == ready and 'Votre' not in p.inner_text('#main') and posts('/api/v1/register')[-1]['lang'] == loc[:2], f'{loc} : jusqu’à la carte de secours')
        check(not p.evaluate('document.documentElement.scrollWidth > window.innerWidth'), f'{loc} : pas de défilement horizontal')
        c.close()
    br.close()
srv.shutdown()
check(not errors, 'aucune erreur de console : ' + '; '.join(errors[:3]))
print(f'{len(failures)} échec(s)')
sys.exit(1 if failures else 0)
