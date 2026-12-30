"""Test de fumée navigateur de l'accueil en direct (« 🙋 Un coup de main ? », docs/design/ACCUEIL.md) : sur /register, la bulle
n'apparaît que si un membre est disponible ; le visiteur choisit un sujet, attend, reçoit la réponse d'Alice (écran Proches ›
Accueillir), répond, retrouve sa conversation après un rechargement. Alice le guide sur la page (avec son accord : où il en est,
jamais ce qu'il tape ; moment privé ; fenêtre de guide et pointeur), lui demande son écran, il garde le contact, puis termine.
Enfin le blog d'Alice, sous sa CSP sandbox : on lui laisse un mot en son absence, on lui écrit en direct quand elle est là.
Téléphone (400 px) et ordinateur, sombre, anglais pour l'écran du membre.

    ~/.astro/bin/python tests/browser/smoke_hello.py [dossier-des-captures]
"""
import json, sys, tempfile
from pathlib import Path
from playwright.sync_api import sync_playwright
from mock_station import *  # noqa: F403

OUT = Path(sys.argv[1] if len(sys.argv) > 1 else tempfile.mkdtemp(prefix='astroportd-captures-'))
srv, port = start()
errors, failures = [], []
def check(cond, msg):
    print(('OK   ' if cond else 'FAIL ') + msg)
    if not cond: failures.append(msg)
posts = lambda path: [b for p_, b in STATE['posts'] if p_ == path]
base = f'http://127.0.0.1:{port}'

with sync_playwright() as pw:
    br = pw.chromium.launch()
    def open_page(width, height, member=False, lang=None, dark=False, sandboxed=False, locale='fr-FR'):
        # Page en bac à sable (blog) : Playwright ne peut pas y bloquer les service workers (il lirait navigator.serviceWorker, interdit).
        ctx = br.new_context(viewport=dict(width=width, height=height), locale=locale, service_workers='allow' if sandboxed else 'block', color_scheme='dark' if dark else 'light')
        if member: ctx.add_init_script("localStorage.setItem('basic', btoa('alice@example.org:jeton'))" + (f";localStorage.setItem('lang', '{lang}')" if lang else ''))
        page = ctx.new_page()
        # 503 « personne n'est disponible » est une réponse voulue, pas une erreur de la page.
        page.on('console', lambda m: errors.append(m.text) if m.type == 'error' and '503' not in m.text else None); page.on('pageerror', lambda e: errors.append(str(e)))
        return page

    # Personne de disponible : pas de bulle (jamais de bouton qui ne mène nulle part).
    HELLO['open'] = False
    v = open_page(400, 860)
    v.goto(base + '/register'); v.wait_for_selector('#f:not([hidden])'); v.wait_for_timeout(600)
    check(v.locator('astro-hello .bubble').count() == 1 and not v.locator('astro-hello .bubble').is_visible(), 'sans membre disponible, la bulle reste cachée')

    # Marie est disponible : la bulle le dit, en un toucher le visiteur choisit un sujet.
    HELLO['open'] = True
    v.reload(); v.wait_for_selector('astro-hello .bubble:not([hidden])', timeout=5000)
    bubble = v.locator('astro-hello .bubble')
    check('Marie peut vous aider' in bubble.inner_text(), 'la bulle nomme qui peut aider : ' + bubble.inner_text().replace('\n', ' '))
    bb = bubble.bounding_box()
    check(bb['height'] >= 48 and bb['x'] + bb['width'] <= 400, f'bulle au pouce, dans l\'écran ({bb})')
    v.screenshot(path=str(OUT / 'hello-bulle-telephone.png'))
    bubble.click()
    chips = v.locator('astro-hello .chip')
    check(chips.count() == 4 and 'Marie, membre de cette station' in v.locator('astro-hello .panel').inner_text(), 'les sujets de la page sont proposés, avec qui répondra')
    v.locator('astro-hello .go').click(); v.wait_for_timeout(200)
    check('Choisissez un sujet' in v.locator('astro-hello .err').inner_text(), 'sans sujet ni texte : on le dit')
    v.screenshot(path=str(OUT / 'hello-demander-telephone.png'))
    chips.nth(2).click()
    v.wait_for_selector('astro-hello .wait:not([hidden])', timeout=5000)
    knock = posts('/api/v1/hello/knock')[-1]
    check(knock['topic'] == 'C’est quoi le code PASS ?' and knock['page'] == '/register', 'la demande part avec le sujet et la page : ' + str(knock))
    check('Quelqu’un arrive' in v.locator('astro-hello .wait').inner_text(), 'l\'attente est annoncée honnêtement')
    w = v.evaluate('document.scrollingElement.scrollWidth')
    pb = v.locator('astro-hello .panel').bounding_box()
    check(w <= 400 and pb['x'] >= 0 and pb['x'] + pb['width'] <= 400 and pb['y'] >= 0, f'à 400 px, le panneau tient dans l\'écran ({pb}, largeur {w})')
    v.screenshot(path=str(OUT / 'hello-attente-telephone.png'))

    # Alice, sur ordinateur : elle voit la demande, la prend et répond.
    a = open_page(1280, 900, member=True)
    a.goto(base + '/#/accueil'); a.wait_for_selector('#av-visitors')
    a.wait_for_selector('#av-visitors:not([disabled])'); check(a.is_checked('#av-visitors') and 'C’est quoi le code PASS ?' in a.inner_text('main'), 'Alice, disponible, voit qui attend et pourquoi')
    a.get_by_role('button', name='💬 Répondre').click(); a.wait_for_selector('.hl-say textarea')
    R1 = '0000000000000001'
    check(posts('/api/v1/hello/take')[-1] == dict(room=R1), 'Alice prend la demande')
    a.fill('.hl-say textarea', 'Le PASS est votre code de connexion : notez-le bien.'); a.keyboard.press('Enter'); a.wait_for_timeout(400)
    check(posts('/api/v1/hello/reply')[-1] == dict(room=R1, text='Le PASS est votre code de connexion : notez-le bien.'), 'Entrée envoie la réponse')
    check('Le PASS est votre code de connexion' in a.inner_text('.hl-log'), 'la réponse s\'affiche chez Alice')
    a.screenshot(path=str(OUT / 'hello-accueillir-ordinateur.png'), full_page=True)

    # Le visiteur reçoit la réponse en direct, répond ; la conversation survit à un rechargement de la page.
    v.wait_for_selector('astro-hello .log .them', timeout=5000)
    check('Le PASS est votre code de connexion' in v.locator('astro-hello .log').inner_text() and v.locator('astro-hello h2').inner_text() == 'Marie', 'le visiteur voit la réponse de Marie')
    check(v.locator('astro-hello .live.on').inner_text() == 'En direct', 'témoin « En direct »')
    v.locator('astro-hello .say textarea').fill('Merci !'); v.keyboard.press('Enter'); v.wait_for_timeout(400)
    check(posts('/api/v1/hello/say')[-1] == dict(text='Merci !'), 'le visiteur répond')
    v.wait_for_selector('astro-hello .log .me', timeout=5000)
    v.screenshot(path=str(OUT / 'hello-conversation-telephone.png'))
    v.reload(); v.wait_for_selector('astro-hello .log .me', timeout=5000)
    check(v.locator('astro-hello .log li').count() == 2, 'après rechargement, la conversation reprend sans doublon')

    # ② Guider : Alice propose, le visiteur accepte ; Alice voit où il en est, jamais ce qu'il tape.
    a.get_by_role('button', name='👉 Guider sur la page').click()
    v.wait_for_selector('astro-hello .consent:not([hidden])', timeout=5000)
    check('jamais ce que vous tapez' in v.locator('astro-hello .consent').inner_text(), 'le visiteur sait ce que le guidage montre, et ne montre pas')
    v.screenshot(path=str(OUT / 'hello-guider-accord-telephone.png'))
    v.locator('astro-hello .consent .go').click()
    a.wait_for_function("/Guidage accepté|📍/.test(document.querySelector('.hl-where')?.textContent || '')", timeout=5000)  # l'accord, puis aussitôt « où »
    v.fill('#email', 'secret@exemple.org'); v.wait_for_timeout(900)
    views = posts('/api/v1/hello/view')
    check(bool(views) and views[-1].get('el') == '#email' and views[-1].get('filled') is True, 'Alice reçoit le champ où en est le visiteur : ' + json.dumps(views[-1:]))
    check(all('secret@' not in json.dumps(x) for x in views), 'aucune valeur tapée ne quitte la page du visiteur')
    a.wait_for_function("document.querySelector('.hl-where')?.textContent.includes('rempli')", timeout=5000)
    check('/register' in a.inner_text('.hl-where'), 'Alice lit « où » en une ligne : ' + a.inner_text('.hl-where'))
    # Moment privé : l'écran de résultat (PASS, clés) apparaît, le guidage ne dit plus que « privé ».
    v.evaluate("document.querySelector('#done').hidden = false"); v.wait_for_timeout(900)
    check(posts('/api/v1/hello/view')[-1] == dict(private=True, path='/register'), 'moment privé : rien d\'autre ne part')
    check(v.locator('astro-hello .priv').is_visible(), 'le visiteur voit « Moment privé »')
    a.wait_for_function("document.querySelector('.hl-where')?.textContent.includes('Moment privé')", timeout=5000)
    v.evaluate("document.querySelector('#done').hidden = true"); v.wait_for_timeout(600)
    # Fenêtre de guide : la page du visiteur chez Alice ; un toucher montre l'endroit, rien n'est cliqué.
    with a.expect_popup() as pop: a.get_by_role('button', name='👉 Ouvrir sa page pour guider').click()
    g = pop.value; g.set_viewport_size(dict(width=1100, height=800)); g.wait_for_selector('astro-hello .guidebar', state='attached', timeout=5000)
    check('Mode guide' in g.locator('astro-hello .guidebar').inner_text() and not g.locator('astro-hello .bubble').is_visible(), 'fenêtre de guide : bandeau, pas de bulle')
    v.focus('#email'); v.fill('#email', 'x'); v.wait_for_timeout(700)
    g.wait_for_selector('astro-hello .ring.them:not([hidden])', timeout=5000)
    g.click('#email'); g.wait_for_timeout(500)
    check(posts('/api/v1/hello/point')[-1] == dict(room=R1, el='#email'), 'le toucher d\'Alice désigne le champ : ' + str(posts('/api/v1/hello/point')[-1:]))
    check(g.input_value('#email') == '' and g.evaluate('document.activeElement.id') != 'email', 'dans la fenêtre de guide, rien n\'est saisi ni activé : ' + repr((g.input_value('#email'), g.evaluate('document.activeElement.id'))))
    g.screenshot(path=str(OUT / 'hello-fenetre-guide-ordinateur.png'))
    v.wait_for_selector('astro-hello .ring:not(.them):not([hidden])', timeout=5000)
    check('Marie montre ici' in v.locator('astro-hello .ring-name').first.inner_text(), 'le visiteur voit le pointeur de Marie')
    v.screenshot(path=str(OUT / 'hello-pointeur-telephone.png'))
    g.close()
    a.screenshot(path=str(OUT / 'hello-guider-ordinateur.png'), full_page=True)
    # À 400 px, le panneau s'est réduit pour laisser voir le champ montré ; un toucher sur la bulle le rouvre, conversation intacte.
    check(not v.locator('astro-hello .panel').is_visible() and v.locator('astro-hello .bubble').is_visible(), 'à 400 px, le panneau se réduit pour ne pas cacher l\'endroit montré')
    v.locator('astro-hello .bubble').click()
    check(v.locator('astro-hello .log li').count() == 2, 'la bulle rouvre la conversation intacte')
    # ③ Alice demande à voir l'écran : rien ne démarre sans un geste du visiteur ; il peut dire non.
    a.get_by_role('button', name='🖥 Demander à voir son écran').click()
    v.wait_for_function("document.querySelector('astro-hello').shadowRoot.querySelector('.consent').textContent.includes('voir votre écran')", timeout=5000)
    check(v.locator('astro-hello .tools button').count() == 2, 'le visiteur a « Montrer mon écran » et « Visio » à portée')
    v.locator('astro-hello .consent .ghost').click(); v.wait_for_timeout(300)
    check(posts('/api/v1/hello/signal')[-1] == dict(type='refuse', media='screen'), '« Non merci » répond à Alice')
    # La boucle : le compte est créé, « Garder le contact » fait du visiteur l'ami de Marie.
    v.evaluate("document.dispatchEvent(new CustomEvent('astro:registered', { detail: { email: 'lea@exemple.org', token: 'jeton-web' } }))")
    v.wait_for_selector('astro-hello .keep', timeout=5000)
    check('Marie vous a aidé' in v.locator('astro-hello .keep').inner_text(), 'Garder le contact est proposé')
    v.screenshot(path=str(OUT / 'hello-garder-contact-telephone.png'))
    v.locator('astro-hello .keep .go').click(); v.wait_for_timeout(400)
    check(posts('/api/v1/hello/befriend')[-1] == dict(token=f'{1:064d}') and 'amis avec Marie' in v.locator('astro-hello .keep').inner_text(), 'amitié créée avec le jeton de la salle et le compte neuf')
    # Chez Alice, la conversation d'accueil mène à la personne : conversation privée et fiche du carnet.
    a.wait_for_selector('.hl-friend a', timeout=5000)
    check(a.locator('.hl-friend a').count() == 2 and a.locator('.hl-friend a').first.get_attribute('href') == '#/chat?peer=' + 'cd' * 32, 'le visiteur a gardé le contact : « Continuer en privé » et « Sa fiche »')
    # À 400 px, la conversation d'accueil tient dans l'écran, saisie comprise.
    p4 = open_page(400, 860, member=True); p4.goto(base + '/#/chat?hello=' + R1); p4.wait_for_selector('.hl-say textarea')
    check(p4.evaluate('document.scrollingElement.scrollWidth') <= 400 and p4.locator('.hl-say textarea').is_visible() and p4.locator('.hl-friend a').count() == 2, 'à 400 px : conversation, outils et saisie dans l\'écran')
    p4.screenshot(path=str(OUT / 'hello-conversation-chat-telephone.png'))
    p4.locator('.hl-friend a', has_text='Sa fiche').click(); p4.wait_for_selector('.ab-card', timeout=5000)
    check(posts('/api/v1/book/for-key')[-1:] == [dict(hex='cd' * 32)], '📇 ouvre sa fiche du carnet (créée si elle manque)')
    p4.close()
    v.locator('astro-hello .x').click()
    check(v.locator('astro-hello .bubble').is_visible() and not v.locator('astro-hello .panel').is_visible(), 'réduire garde la conversation dans la bulle')
    v.locator('astro-hello .bubble').click()
    v.locator('astro-hello .bar .ghost').click(); v.wait_for_function("document.querySelector('astro-hello').shadowRoot.querySelector('h2').textContent === 'Conversation terminée'", timeout=5000)
    check('Conversation terminée' in v.locator('astro-hello h2').inner_text() and HELLO['rooms'][R1]['ended'] == 'left', 'Terminer ferme la conversation')
    check(v.evaluate("sessionStorage.getItem('astro-hello')") is None, 'le jeton est oublié à la fin')

    # L'écran du membre, sur téléphone, sombre, en anglais.
    m = open_page(400, 860, member=True, lang='en', dark=True)
    m.goto(base + '/#/accueil'); m.wait_for_selector('#av-visitors')
    w = m.evaluate('document.scrollingElement.scrollWidth')
    check(w <= 400, f'à 400 px, rien ne déborde ({w} px)')
    check('Welcome visitors' in m.inner_text('main') and "Welcome the station's visitors" in m.inner_text('main') and 'My availability' in m.inner_text('main'), 'écran traduit en anglais')
    m.wait_for_selector('#av-visitors:not([disabled])'); m.uncheck('#av-visitors'); m.wait_for_timeout(300)
    check(posts('/api/v1/hello/available')[-1] == dict(on=False) and 'welcome closed' in m.inner_text('.av-sum'), 'se retirer en un geste')
    m.screenshot(path=str(OUT / 'hello-accueillir-telephone-sombre-en.png'), full_page=True)
    # Moi › Compte : le même panneau « Ma disponibilité », trois choix indépendants.
    m.goto(base + '/#/account'); m.wait_for_selector('.av #av-friends:not([disabled])')
    check(m.is_checked('#av-friends') and not m.is_checked('#av-visitors') and m.locator('.av #av-site').count() == 1, 'Moi › Compte : visio, accueil et bulle du site, au même endroit')
    m.uncheck('#av-friends'); m.wait_for_timeout(300)
    check(posts('/api/v1/presence')[-1] == dict(reachable=False) and posts('/api/v1/hello/available')[-1] == dict(on=False), 'couper la visio ne touche pas à l’accueil')

    # « Sur mon site » : Alice ouvre la bulle de son site et trouve la ligne à coller ailleurs.
    a.goto(base + '/#/accueil'); a.wait_for_selector('#av-site')
    a.wait_for_selector('#av-site:not([disabled])'); a.check('#av-site'); a.wait_for_selector('.hl-snippet:visible', timeout=5000)
    snip = a.inner_text('.hl-snippet')
    check(posts('/api/v1/hello/site')[-1] == dict(on=True) and '/ui/hello.js' in snip and 'data-for=' in snip, 'la ligne à coller : ' + snip)
    # Son blog (CSP sandbox, origine opaque) : absente, on lui laisse un mot.
    s1 = open_page(400, 860, sandboxed=True)
    s1.goto(base + '/site/alice/'); s1.wait_for_selector('astro-hello .bubble:not([hidden])', timeout=5000)
    check('Laisser un mot' in s1.locator('astro-hello .bubble').inner_text(), 'Alice absente : « Laisser un mot »')
    s1.locator('astro-hello .bubble').click()
    s1.locator('astro-hello textarea').fill('Très bel article !'); s1.locator('astro-hello input').fill('lea@exemple.org')
    s1.screenshot(path=str(OUT / 'hello-mot-telephone.png'))
    s1.locator('astro-hello .go').click(); s1.wait_for_timeout(400)
    check(posts('/api/v1/hello/note')[-1] == dict(**{'for': 'aa' * 32}, text='Très bel article !', contact='lea@exemple.org', page='/site/alice/') and 'Merci' in s1.locator('astro-hello .panel').inner_text(), 'le mot part, adressé à Alice seule')
    a.reload(); a.wait_for_selector('.hl-note', timeout=5000)
    check('Très bel article' in a.inner_text('main') and 'lea@exemple.org' in a.inner_text('main'), 'Alice lit le mot et sait comment répondre')
    a.screenshot(path=str(OUT / 'hello-sur-mon-site-ordinateur.png'), full_page=True)
    # Présente : on lui écrit en direct, à elle seule.
    HELLO['owner_here'] = True
    s2 = open_page(1280, 800, sandboxed=True)
    s2.goto(base + '/site/alice/'); s2.wait_for_selector('astro-hello .bubble:not([hidden])', timeout=5000)
    check('Alice peut vous aider' in s2.locator('astro-hello .bubble').inner_text(), 'Alice présente : la bulle la nomme')
    s2.locator('astro-hello .bubble').click(); s2.locator('astro-hello textarea').fill('Bonjour Alice !'); s2.locator('astro-hello .go').click()
    s2.wait_for_selector('astro-hello .wait:not([hidden])', timeout=5000)
    check(posts('/api/v1/hello/knock')[-1].get('for') == 'aa' * 32, 'la demande va à l\'autrice du site')
    s2.screenshot(path=str(OUT / 'hello-site-ordinateur.png'))

    # Lot 5 : le Capitaine active BRO pendant l'attente ; un visiteur d'une station voisine attend, BRO lui a répondu.
    a.goto(base + '/#/accueil'); a.wait_for_selector('#hl-bot')
    check('BRO pendant l’attente' in a.inner_text('main') and not a.is_checked('#hl-bot'), 'le Capitaine voit la réponse automatique de BRO, coupée par défaut')
    bb = a.locator('label[for=hl-bot]').bounding_box()
    check(bb['height'] >= 48, f'interrupteur au pouce ({bb["height"]:.0f} px)')
    a.check('#hl-bot'); a.wait_for_timeout(300)
    check(posts('/api/v1/hello/bot')[-1] == dict(on=True) and HELLO['bot'], 'BRO activé en un geste')
    import time as _t
    HELLO['available'] = True
    R5 = 'ee' * 8
    HELLO['rooms'][R5] = dict(room=R5, token='5' * 64, topic='Mon compte', page='/register', since=int(_t.time()), owner=None, guide='off', live=[], watch=[], elsewhere=True,
                              msgs=[{'from': 'visitor', 'text': 'Je bloque', 'at': 1}, {'from': 'bot', 'name': 'BRO', 'auto': True, 'text': 'Un membre arrive.', 'at': 2}], helper=None, ended=None, here=True)
    a.reload(); a.wait_for_selector('#hl-bot')
    check('station voisine' in a.inner_text('.ag-list'), 'la demande d\'une station voisine est dite comme telle')
    a.locator('.ag-list li', has_text='station voisine').get_by_role('button').click(); a.wait_for_selector('.hl-auto', timeout=5000)
    check('BRO (réponse automatique)' in a.inner_text('.hl-log') and 'Visiteur d’une station voisine' in a.inner_text('main'), 'Alice voit ce que BRO a déjà dit, et d\'où vient le visiteur')
    a.screenshot(path=str(OUT / 'hello-bro-station-voisine-ordinateur.png'), full_page=True)
    # Côté visiteur : une réponse automatique est toujours dite.
    HELLO['open'] = True
    v5 = open_page(400, 860)
    v5.goto(base + '/register'); v5.wait_for_selector('#f:not([hidden])')
    v5.evaluate(f"sessionStorage.setItem('astro-hello', JSON.stringify({{ room: '{R5}', token: '{'5' * 64}' }}))"); v5.reload()
    v5.wait_for_function("document.querySelector('astro-hello')?.shadowRoot?.querySelector('.log .auto')", timeout=8000)
    check('BRO · réponse automatique' in v5.locator('astro-hello .log').inner_text(), 'le visiteur voit « réponse automatique »')
    v5.screenshot(path=str(OUT / 'hello-bro-visiteur-telephone.png'))
    # Un visiteur étranger lit la bulle dans sa langue, sujets compris ; sa langue part avec la demande.
    for loc, help_, topic, coming in [('en-GB', 'Marie can help you', 'What is the PASS code?', 'Someone is coming'), ('es-ES', 'Marie puede ayudarle', '¿Qué es el código PASS?', 'Alguien viene')]:
        f = open_page(400, 860, locale=loc)
        f.goto(base + '/register'); f.wait_for_selector('astro-hello .bubble:not([hidden])', timeout=5000)
        check(help_ in f.locator('astro-hello .bubble').inner_text(), f'{loc} : la bulle est traduite')
        f.locator('astro-hello .bubble').click()
        f.screenshot(path=str(OUT / f'hello-demander-{loc[:2]}.png'))
        check('Envoyer' not in f.locator('astro-hello .panel').inner_text(), f'{loc} : rien n\'est resté en français')
        f.locator('astro-hello .chip', has_text=topic).click(); f.wait_for_selector('astro-hello .wait:not([hidden])', timeout=5000)
        check(coming in f.locator('astro-hello .wait').inner_text() and posts('/api/v1/hello/knock')[-1]['lang'] == loc[:2], f'{loc} : attente traduite, langue transmise')
        f.context.close()
    br.close()

srv.shutdown()
check(not errors, 'aucune erreur de console : ' + '; '.join(errors[:5]))
print(f"\n{'ÉCHEC' if failures else 'RÉUSSI'} : {len(failures)} échec(s)")
sys.exit(1 if failures else 0)
