#!/usr/bin/env python3
"""Perte totale : Léa perd sa station, son ordinateur et son téléphone, et se rétablit sur un autre Astroport.

Trois stations du laboratoire (`lab/lab.sh`), réseau fermé, seulement le LAN des VM :

- `ra` : la station de Léa, **coupée** au milieu du scénario, rallumée à la fin (phase `revenant`) ;
- `rb` : la station de Paul, l'ami qui garde sa sauvegarde et sa part de secours P3 ;
- `rc` : l'Astroport inconnu « en Dominique », où Léa arrive avec sa seule carte imprimée (part P1).

Phases (chacune reprend l'état laissé par la précédente, dans `$ASTRO_LAB_DIR/scenarios/perte-totale.json`, 0600 ; tous les
comptes sont fictifs, `@lab.invalid`) :

    setup     trois VM remises à neuf, stations installées, UPlanet Ẑen de labo zen1 et zen2 sur ra et rc
    prepare   comptes, amitié réciproque, profil, fichiers, photos, contacts, agenda, sauvegarde chez Paul, gardien confirmé
    zen       portefeuilles Ẑen de Léa dans zen1 et zen2 (offerts par le Capitaine de ra, dérivés de son MULTIPASS)
    night     la nuit de 20h12 de ra (envoi chez Paul), puis vérification de ce que rb détient
    destroy   ra est éteinte pour toujours ; relevé de ce qui n'a pas quitté ra
    recover   chronométré : carte P1 à rc → Paul confirme → compte rétabli → proches → données
    verify    bilan : identités ORIGIN et Ẑen, facturation, messages (test D), perdu ou reconstructible, carte P1
    revenant  ra est rallumée (même disque) alors que Léa vit sur rc : double hébergement, sessions, sauvegardes, domicile
    all       tout, dans l'ordre (setup compris : les trois VM sont REMISES À NEUF)

Usage : `~/.astro/bin/python lab/scenarios/perte_totale.py all` (stations installées : `lab/lab.sh install ra|rb|rc`).
"""
from __future__ import annotations

import base64
import hashlib
import io
import json
import os
import re
import socket
import subprocess
import sys
import time
from pathlib import Path

import requests
import websockets.sync.client as wsc

REPO = Path(__file__).resolve().parents[2]
LAB = Path(os.environ.get('ASTRO_LAB_DIR', Path.home() / '.cache/astroport-lab'))
LAB_SH = REPO / 'lab/lab.sh'
STATE = LAB / 'scenarios/perte-totale.json'
OLD, FRIEND, NEW = 'ra', 'rb', 'rc'
# Deux UPlanet Ẑen de labo, fondées par ra et rejointes par rc : un MULTIPASS y a deux comptes dérivés.
PLANES = ('zen1', 'zen2')
LEA, PAUL = 'lea@lab.invalid', 'paul@lab.invalid'
T0 = time.monotonic()


def say(msg: str) -> None:
    print(f'[{time.monotonic() - T0:7.1f} s] {msg}', flush=True)


def fail(msg: str) -> None:
    print(f'  ✘ {msg}', file=sys.stderr, flush=True)
    sys.exit(1)


def load() -> dict:
    return json.loads(STATE.read_text()) if STATE.exists() else {}


def save(st: dict) -> None:
    STATE.parent.mkdir(parents=True, exist_ok=True)
    tmp = STATE.with_suffix('.tmp')
    tmp.write_text(json.dumps(st, indent=1, ensure_ascii=False))
    tmp.chmod(0o600)
    tmp.replace(STATE)


# ─────────── Machines ───────────

def conf(vm: str, key: str) -> str:
    for line in (LAB / 'vms' / vm / 'conf').read_text().splitlines():
        if line.startswith(key + '='):
            return line.split('=', 1)[1]
    raise KeyError(key)


def ssh(vm: str, cmd: str, stdin: str | None = None, check: bool = True) -> str:
    r = subprocess.run([str(LAB_SH), 'ssh', vm, cmd], input=stdin, capture_output=True, text=True, timeout=600)
    if check and r.returncode != 0:
        fail(f'{vm} : {cmd[:80]}… → {r.returncode} {r.stderr.strip()[-400:]}')
    return r.stdout


def sql(vm: str, query: str) -> list[list[str]]:
    """Lecture seule dans la base de la station (module sqlite3 de Python : l'image n'a pas la commande sqlite3)."""
    out = ssh(vm, "python3 -c " + repr(SQL_RO), stdin=query)
    return [line.split('\x1f') for line in out.splitlines() if line]


SQL_RO = ("import sqlite3,sys,os;c=sqlite3.connect('file:'+os.path.expanduser('~/.zen/astroportd/uplanet.db')+'?mode=ro',uri=True);"
          "[print(chr(31).join('' if v is None else str(v) for v in r)) for r in c.execute(sys.stdin.read())]")
SQL_RW = ("import sqlite3,sys,os;c=sqlite3.connect(os.path.expanduser('~/.zen/astroportd/uplanet.db'));c.execute(sys.stdin.read());c.commit()")


def user(vm: str, cmd: str, check: bool = True) -> str:
    return ssh(vm, f'export XDG_RUNTIME_DIR=/run/user/$(id -u); {cmd}', check=check)


TUNNELS: dict[str, tuple[int, subprocess.Popen]] = {}


def base(vm: str) -> str:
    """Adresse locale de l'API de `vm` : tunnel SSH vers son 127.0.0.1:8090 (la station n'écoute qu'en local)."""
    if vm in TUNNELS and TUNNELS[vm][1].poll() is None:
        return f'http://127.0.0.1:{TUNNELS[vm][0]}'
    s = socket.socket(); s.bind(('127.0.0.1', 0)); port = s.getsockname()[1]; s.close()
    p = subprocess.Popen(['ssh', '-N', '-i', str(LAB / 'id_ed25519'), '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=/dev/null',
                          '-o', 'LogLevel=ERROR', '-o', 'ExitOnForwardFailure=yes', '-p', conf(vm, 'ssh'), '-L', f'{port}:127.0.0.1:8090', 'capitaine@127.0.0.1'])
    for _ in range(50):
        try:
            socket.create_connection(('127.0.0.1', port), timeout=0.5).close()
            break
        except OSError:
            time.sleep(0.2)
    TUNNELS[vm] = (port, p)
    return f'http://127.0.0.1:{port}'


def wait_http(vm: str, secs: int = 120) -> None:
    for _ in range(secs):
        try:
            if requests.get(base(vm) + '/health', timeout=3).status_code < 500:
                return
        except requests.RequestException:
            TUNNELS.pop(vm, None)
        time.sleep(1)
    fail(f'{vm} ne répond pas en HTTP')


def auth(acc: dict) -> dict:
    return {'Authorization': 'Basic ' + base64.b64encode(f"{acc['email']}:{acc['token']}".encode()).decode()}


def api(vm: str, method: str, path: str, acc: dict | None = None, body=None, ok=(200, 201, 204), **kw):
    r = requests.request(method, base(vm) + path, json=body, headers=auth(acc) if acc else {}, timeout=60, **kw)
    if r.status_code not in ok:
        fail(f'{vm} {method} {path} → {r.status_code} {r.text[:300]}')
    try:
        return r.json()
    except ValueError:
        return r.content


def dav(vm: str, method: str, path: str, acc: dict, data: bytes | None = None, headers: dict | None = None) -> requests.Response:
    h = auth(acc) | (headers or {})
    return requests.request(method, base(vm) + path, data=data, headers=h, timeout=120)


def publish(vm: str, acc: dict, kind: int, content: str = '', tags: list | None = None) -> dict:
    """Signe par la station (`/api/v1/account/sign`) et publie sur son relai, comme le fait l'interface."""
    ev = api(vm, 'POST', '/api/v1/account/sign', acc, {'kind': kind, 'content': content, 'tags': tags or []})
    url = base(vm).replace('http', 'ws', 1) + '/'
    with wsc.connect(url, open_timeout=10) as ws:
        ws.send(json.dumps(['EVENT', ev]))
        deadline = time.time() + 10
        while time.time() < deadline:
            msg = json.loads(ws.recv(timeout=10))
            if msg[0] == 'AUTH':
                a = api(vm, 'POST', '/api/v1/account/sign', acc, {'kind': 22242, 'content': '', 'tags': [['relay', url], ['challenge', msg[1]]]})
                ws.send(json.dumps(['AUTH', a]))
                ws.send(json.dumps(['EVENT', ev]))
            elif msg[0] == 'OK' and msg[1] == ev['id']:
                if not msg[2] and 'outside the social circle' in msg[3] and time.time() < deadline - 0.5:
                    # Compte créé il y a moins de 15 s : le relai ne le connaît pas encore (défaut relevé, voir LAB_QEMU.md).
                    say(f'  ⚠ {vm} : kind {kind} refusé ({msg[3]}) ; nouvel essai')
                    time.sleep(2)
                    ws.send(json.dumps(['EVENT', ev]))
                    deadline = time.time() + 20
                    continue
                if not msg[2] and 'newer version' in msg[3] and time.time() < deadline - 0.5:
                    # Même seconde que l'événement écrit à l'inscription : NIP-01 départage par l'identifiant.
                    time.sleep(1.1)
                    ev = api(vm, 'POST', '/api/v1/account/sign', acc, {'kind': kind, 'content': content, 'tags': tags or []})
                    ws.send(json.dumps(['EVENT', ev]))
                    continue
                if not msg[2]:
                    fail(f'{vm} : kind {kind} refusé par le relai : {msg[3]}')
                return ev
    fail(f'{vm} : kind {kind} sans réponse du relai')
    return ev


def chat_send(vm: str, acc: dict, peer: str, text: str) -> None:
    api(vm, 'POST', '/api/v1/chat/send', acc, {'peer': peer, 'text': text})


def chat_texts(vm: str, acc: dict, peer: str) -> list[str]:
    r = api(vm, 'GET', f'/api/v1/chat/messages?peer={peer}', acc)
    rows = r.get('messages') if isinstance(r, dict) else r
    return [m.get('text', '') for m in rows or [] if isinstance(m, dict)]


def chat_wait(vm: str, acc: dict, peer: str, text: str, secs: int) -> float | None:
    """Secondes avant que `text` apparaisse dans la conversation de `acc` avec `peer` sur `vm` (None : jamais arrivé)."""
    t = time.monotonic()
    while time.monotonic() - t < secs:
        if text in chat_texts(vm, acc, peer):
            return time.monotonic() - t
        time.sleep(2)
    return None


def token_of(vm: str, email: str) -> str:
    out = user(vm, f'~/.local/bin/astroportd token {email}')
    m = re.search(r'jeton\s*:\s*(\S+)', out)
    if not m:
        fail(f'{vm} : jeton de {email} introuvable')
    return m.group(1)


def captain(vm: str) -> dict:
    email = f'capitaine-{vm}@lab.invalid'
    return {'email': email, 'token': token_of(vm, email)}


# ─────────── Contenu de Léa ───────────

NOTE = 'Note publique de Léa, écrite avant la perte de sa station.'
MSG_BEFORE = ('Paul → Léa : message avant la perte', 'Léa → Paul : réponse avant la perte')
MSG_AFTER = ('Léa → Paul : je suis en Dominique, j’ai tout perdu', 'Paul → Léa : je te reconnais, bienvenue')


def photo(i: int) -> bytes:
    """Une vraie photo JPEG avec date et position EXIF (Pointe-à-Pitre, fictif)."""
    from PIL import Image
    img = Image.new('RGB', (640, 480), (40 + 50 * i, 120, 200 - 40 * i))
    for x in range(0, 640, 7):
        for y in range(i, 480, 11):
            img.putpixel((x, y), ((x * y + i) % 255, (x + 3 * y) % 255, (7 * i + y) % 255))
    exif = Image.Exif()
    exif[0x0132] = f'2026:0{i + 1}:1{i} 10:2{i}:00'
    exif[0x9003] = f'2026:0{i + 1}:1{i} 10:2{i}:00'
    gps = {1: 'N', 2: (16.0, 14.0, 24.0 + i), 3: 'W', 4: (61.0, 32.0, 10.0)}
    exif[0x8825] = gps
    buf = io.BytesIO()
    img.save(buf, 'JPEG', quality=88, exif=exif)
    return buf.getvalue()


CONTENT = {
    '/Documents/passeport-scan.txt': 'Copie de passeport fictive — n° LAB000000\n'.encode() * 40,
    '/Documents/Notes/recettes.md': '# Colombo de Léa\n\n- poulet\n- colombo\n- citron vert\n'.encode(),
    '/Documents/gros-fichier.bin': bytes((i * 7919) % 251 for i in range(3 * 1024 * 1024)),
    '/Photos/2026/plage-1.jpg': photo(0),
    '/Photos/2026/plage-2.jpg': photo(1),
    '/Photos/2026/marche.jpg': photo(2),
}
VCARD = 'BEGIN:VCARD\r\nVERSION:3.0\r\nUID:{uid}\r\nFN:{name}\r\nTEL;TYPE=cell:{tel}\r\nEND:VCARD\r\n'
CONTACTS = {'maman.vcf': ('Maman', '+590690000001'), 'docteur.vcf': ('Dr Fictif', '+590590000002'), 'paul.vcf': ('Paul', '+33600000003')}
ICS = 'BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//lab//FR\r\nBEGIN:VEVENT\r\nUID:vol-retour@lab\r\nDTSTAMP:20261216T100000Z\r\nDTSTART:20261224T150000Z\r\nSUMMARY:Vol retour\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n'
SHARED = '/Partages/Pour Paul/souvenir.txt'
PUBLIC = '/Public/index.html'


def sha(b: bytes) -> str:
    return hashlib.sha256(b).hexdigest()


def snapshot(vm: str, acc: dict) -> dict:
    """Tout ce que Léa voit d'elle-même sur `vm` : identité, portefeuilles, fichiers (empreinte du contenu en clair)."""
    me = api(vm, 'GET', '/api/v1/me', acc)
    account = api(vm, 'GET', '/api/v1/account', acc)
    files = {}
    for path in list(CONTENT) + [SHARED, PUBLIC] + [f'/_/Contacts/{n}' for n in CONTACTS]:
        r = dav(vm, 'GET', '/dav' + requests.utils.quote(path), acc)
        files[path] = sha(r.content) if r.status_code == 200 else f'absent ({r.status_code})'
    r = dav(vm, 'GET', f"/dav/calendars/{acc['email']}/default/vol-retour.ics", acc)
    files['agenda:vol-retour'] = sha(r.content) if r.status_code == 200 else f'absent ({r.status_code})'
    keys = {k: account.get(k) or me.get(k) for k in ('hex', 'npub', 'g1pub', 'email')}
    return {'keys': keys, 'files': files, 'friends': sorted(f.get('hex', '') for f in (api(vm, 'GET', '/api/v1/friends', acc).get('friends') or []))}


def lab(*args: str) -> None:
    subprocess.run([str(LAB_SH), *args], check=True)


def setup(st: dict) -> None:
    """Trois stations neuves (disque remis à zéro), le binaire de l'arbre de travail, et l'UPlanet Ẑen de labo zen1 fondée par
    ra et rejointe par rc (sa clé de réseau passe d'une VM à l'autre par un tube, jamais en argument)."""
    for vm in (OLD, FRIEND, NEW):
        if (LAB / 'vms' / vm / 'conf').exists():
            lab('reset', vm)
        else:
            lab('create', vm, '--no-tpm')
        lab('start', vm)
        lab('install', vm)
    for vm in (OLD, NEW):
        ssh(vm, 'cat > ~/q.py', stdin=Q_PY)
    for plane in PLANES:
        user(OLD, f'.local/bin/astroportd plane-setup add --name {plane} --found </dev/null >/dev/null')
        key = ssh(OLD, f'cat ~/.zen/game/{plane}/swarm.key')
        ssh(NEW, f'umask 077; cat > ~/{plane}.swarm.key', stdin=key)
        user(NEW, f'.local/bin/astroportd plane-setup add --name {plane} --swarm-key ~/{plane}.swarm.key </dev/null >/dev/null; rm ~/{plane}.swarm.key')
    for vm in (OLD, NEW):
        user(vm, 'systemctl --user restart astroportd')
    st.clear()
    save(st)
    say(f"trois stations neuves ; {', '.join(PLANES)} servies par ra et rc")


Q_PY = """import sqlite3,sys,os
c=sqlite3.connect('file:'+os.path.expanduser('~/.zen/astroportd/uplanet.db')+'?mode=ro',uri=True)
for q in sys.stdin.read().split(';;'):
    q=q.strip()
    if q:
        print('--',q[:90])
        for r in c.execute(q): print(' | '.join('' if v is None else str(v)[:120] for v in r))
"""


# ─────────── Phases ───────────

def prepare(st: dict) -> None:
    for vm in (OLD, FRIEND, NEW):
        wait_http(vm)
    say('inscription de Léa sur ra et de Paul sur rb (porte publique, comme un visiteur)')
    for vm, email, key in ((OLD, LEA, 'lea'), (FRIEND, PAUL, 'paul')):
        if key not in st:
            r = api(vm, 'POST', '/api/v1/register', None, {'email': email, 'lang': 'fr'})
            st[key] = {k: r[k] for k in ('email', 'token', 'pass', 'hex', 'g1pub', 'npub', 'card')}
            save(st)
    lea, paul = st['lea'], st['paul']
    if not lea['card'].startswith('astro-share:'):
        fail('la carte imprimée (P1) attendue commence par astro-share:')

    say('profils publics et amitié réciproque (kind 0 et kind 3)')
    publish(OLD, lea, 0, json.dumps({'name': 'Léa', 'about': 'compte de laboratoire'}))
    publish(FRIEND, paul, 0, json.dumps({'name': 'Paul', 'about': 'compte de laboratoire'}))
    publish(OLD, lea, 3, '', [['p', paul['hex']]])
    publish(FRIEND, paul, 3, '', [['p', lea['hex']]])

    publish(OLD, lea, 1, NOTE)

    say('fichiers, photos, contacts et agenda de Léa sur ra')
    for path, data in CONTENT.items():
        parts = path.strip('/').split('/')[:-1]
        for i in range(1, len(parts) + 1):
            dav(OLD, 'MKCOL', '/dav/' + '/'.join(requests.utils.quote(p) for p in parts[:i]) + '/', lea)
        r = dav(OLD, 'PUT', '/dav' + requests.utils.quote(path), lea, data)
        if r.status_code not in (200, 201, 204):
            fail(f'PUT {path} → {r.status_code} {r.text[:200]}')
    for name, (fn, tel) in CONTACTS.items():
        r = dav(OLD, 'PUT', f"/dav/addressbooks/{LEA}/contacts/{name}", lea, VCARD.format(uid=name, name=fn, tel=tel).encode(), {'content-type': 'text/vcard'})
        if r.status_code not in (201, 204):
            fail(f'contact {name} → {r.status_code} {r.text[:200]}')
    r = dav(OLD, 'PUT', f'/dav/calendars/{LEA}/default/vol-retour.ics', lea, ICS.encode(), {'content-type': 'text/calendar'})
    if r.status_code not in (201, 204):
        fail(f'agenda → {r.status_code} {r.text[:200]}')
    for i in (1, 2):
        dav(OLD, 'MKCOL', '/dav/' + '/'.join(requests.utils.quote(p) for p in SHARED.strip('/').split('/')[:i]) + '/', lea)
    dav(OLD, 'PUT', '/dav' + requests.utils.quote(SHARED), lea, 'un souvenir partagé avec Paul\n'.encode())
    dav(OLD, 'MKCOL', '/dav/Public/', lea)
    dav(OLD, 'PUT', '/dav' + PUBLIC, lea, '<!doctype html><title>Léa</title><p>Mon blog de laboratoire</p>\n'.encode())

    say('attente : chaque station voit l’autre compte (crawl entre stations du LAN)')
    t = time.monotonic()
    while time.monotonic() - t < 1800:
        a = sql(OLD, f"SELECT COUNT(*) FROM nostr_events WHERE pubkey = '{paul['hex']}' AND kind = 3")
        b = sql(FRIEND, f"SELECT COUNT(*) FROM nostr_events WHERE pubkey = '{lea['hex']}' AND kind = 3")
        if a[0][0] != '0' and b[0][0] != '0':
            break
        time.sleep(10)
    else:
        fail('les deux stations ne se voient pas après 30 min (mDNS, P2P, crawl)')
    st['times'] = st.get('times', {}) | {'crawl_entre_stations_s': round(time.monotonic() - t)}
    say(f"ra et rb se voient ({st['times']['crawl_entre_stations_s']} s)")

    say('messages privés avant la perte : Paul écrit à Léa, elle répond')
    chat_send(FRIEND, paul, lea['hex'], MSG_BEFORE[0])
    if chat_wait(OLD, lea, paul['hex'], MSG_BEFORE[0], 600) is None:
        fail('le message de Paul n’arrive pas chez Léa en 10 min')
    chat_send(OLD, lea, paul['hex'], MSG_BEFORE[1])
    if chat_wait(FRIEND, paul, lea['hex'], MSG_BEFORE[1], 600) is None:
        fail('la réponse de Léa n’arrive pas chez Paul en 10 min')

    say('Léa choisit Paul pour sa sauvegarde ; Paul accepte (5 Gio) puis confirme son rôle de gardien')
    api(OLD, 'POST', '/api/v1/backup', lea, {'enabled': True, 'host': paul['hex']})
    t = time.monotonic()
    while time.monotonic() - t < 900:
        bk = api(FRIEND, 'GET', '/api/v1/backup', paul)
        if any(r.get('owner') == lea['hex'] for r in bk.get('requests') or []) or any(h.get('owner') == lea['hex'] for h in bk.get('hosting') or []):
            break
        time.sleep(5)
    else:
        fail('la demande de sauvegarde de Léa n’arrive pas chez Paul')
    api(FRIEND, 'POST', '/api/v1/backup/respond', paul, {'owner': lea['hex'], 'accept': True, 'quota_bytes': 5 << 30})
    t = time.monotonic()
    while time.monotonic() - t < 900:
        bk = api(FRIEND, 'GET', '/api/v1/backup', paul)
        row = next((h for h in bk.get('hosting') or [] if h.get('owner') == lea['hex']), {})
        if row.get('share_fp'):
            api(FRIEND, 'POST', '/api/v1/backup/pass-reset', paul, {'op': 'guardian', 'owner': lea['hex'], 'fp': row['share_fp']})
            break
        time.sleep(5)
    else:
        fail('la part P3 de Léa n’arrive pas chez Paul (pas de share_fp)')
    st['before'] = snapshot(OLD, lea)
    st['before_g1'] = {r[0]: r[1] for r in sql(OLD, f"SELECT key, value FROM kv WHERE scope LIKE '%wallet%' AND key LIKE '%{lea['hex'][:16]}%'")}
    save(st)
    say('préparation faite')


BILLING_PY = """import sqlite3,os,json,sys
hexes,g1s=json.loads(sys.stdin.read())
out={}
for name in ['origin']+%r:
    path=os.path.expanduser('~/.zen/astroportd/'+('' if name=='origin' else name+'/')+'uplanet.db')
    if not os.path.exists(path): continue
    c=sqlite3.connect('file:'+path+'?mode=ro',uri=True)
    q=lambda sql,args: c.execute(sql,args).fetchone()[0]
    hx=','.join('?'*len(hexes)); gx=','.join('?'*len(g1s))
    out[name]={
      'heberge': q(f"SELECT COUNT(*) FROM identities WHERE hosted=1 AND hex IN ({hx})",hexes),
      'naissance': q(f"SELECT COUNT(*) FROM kv WHERE scope='member_born' AND key IN ({hx})",hexes),
      'primale_preuve': q(f"SELECT COUNT(*) FROM kv WHERE scope IN ('member_proof','member_primo') AND key IN ({hx})",hexes),
      'frais_hebergement': q(f"SELECT COUNT(*) FROM kv WHERE scope='hosting_fee' AND substr(key,1,64) IN ({hx})",hexes),
      'virements_g1': q(f"SELECT COUNT(*) FROM g1_intents WHERE from_id IN ({gx}) OR to_id IN ({gx})",g1s+g1s),
      'ops_cle_g1': q(f"SELECT COUNT(*) FROM keyops_log WHERE op IN ('g1_transfer','g1_promise') AND (account IN ({hx}) OR target IN ({gx}))",hexes+g1s),
      'evenements_publies': q(f"SELECT COUNT(*) FROM nostr_events WHERE pubkey IN ({hx})",hexes),
    }
print(json.dumps(out))
""" % list(PLANES)


def zen_billing(vm: str, st: dict) -> dict:
    """Ce que `vm` a fait pour Léa et ses comptes Ẑen dérivés : hébergement, naissance, primale, frais, virements Ğ1."""
    lea = st['lea']
    wallets = (st.get('zen_before') or {}).get('wallets', [])
    hexes = [lea['hex']] + [w['hex'] for w in wallets if w.get('hex')]
    g1s = [lea['g1pub']] + [w['g1pub'] for w in wallets if w.get('g1pub')]
    ssh(vm, 'cat > ~/billing.py', stdin=BILLING_PY)
    return json.loads(ssh(vm, 'python3 ~/billing.py', stdin=json.dumps([hexes, g1s])))


def zen_wallet(vm: str, acc: dict, plane: str) -> dict:
    """Le Capitaine de `vm` offre un portefeuille de `plane` ; `acc` (hébergé sur `vm`) l'accepte. Rend ce que la station répond."""
    cap = captain(vm)
    offer = api(vm, 'POST', '/api/v1/station/wallet-offers', cap, {'plane': plane, 'label': 'labo perte totale'})
    url = offer.get('url') or offer.get('path') or ''
    if not url:
        fail(f'{vm} : offre sans lien ({offer})')
    r = requests.post(base(vm) + '/api/v1/me/wallets', json={'url': url, 'confirm': True}, headers=auth(acc), timeout=120)
    return {'status': r.status_code, 'body': r.json() if r.headers.get('content-type', '').startswith('application/json') else r.text[:300], 'url': url}


def zen(st: dict) -> None:
    """Portefeuilles Ẑen de Léa dans les UPlanet de labo (servies par ra et par rc) : dérivés de son MULTIPASS ORIGIN."""
    lea = st['lea']
    for plane in PLANES:
        say(f'UPlanet Ẑen de labo {plane} : le Capitaine de ra offre un portefeuille à Léa, elle l’accepte')
        r = zen_wallet(OLD, lea, plane)
        say(f"  réponse : {r['status']} {json.dumps(r['body'], ensure_ascii=False)[:300]}")
        if r['status'] != 200:
            fail(f'portefeuille {plane} non ouvert sur ra')
    st['zen_before'] = api(OLD, 'GET', '/api/v1/me/wallets', lea)
    st['zen_billing_before'] = zen_billing(OLD, st)
    save(st)
    say(f"  portefeuilles de Léa : {json.dumps(st['zen_before'], ensure_ascii=False)[:400]}")


def night_now(vm: str) -> None:
    """Joue la nuit de 20h12 de `vm` maintenant : longitude où il est 20h30 solaires, repère de la nuit effacé, redémarrage."""
    utc = time.gmtime()
    lon = ((20.5 - (utc.tm_hour + utc.tm_min / 60)) * 15 + 540) % 360 - 180
    say(f'nuit de {vm} : longitude {lon:.2f}° (20h30 solaires maintenant), repère effacé, redémarrage')
    conf_path = '~/.zen/astroportd/station.conf'
    ssh(vm, f"cp {conf_path} ~/station.conf.avant-nuit 2>/dev/null; sed -i 's/^lon = .*/lon = {lon:.2f}/' {conf_path}")
    user(vm, 'systemctl --user stop astroportd')
    ssh(vm, "python3 -c " + repr(SQL_RW), stdin="DELETE FROM done WHERE key LIKE 'nightly:%'")
    user(vm, 'systemctl --user start astroportd')
    TUNNELS.pop(vm, None)
    wait_http(vm)


def night(st: dict) -> None:
    """Joue la nuit de 20h12 de ra maintenant : longitude où il est 20h30 solaires, repère de la nuit effacé, redémarrage."""
    lea, paul = st['lea'], st['paul']
    night_now(OLD)
    t = time.monotonic()
    while time.monotonic() - t < 1800:
        held = sql(FRIEND, "SELECT COUNT(*), COALESCE(SUM(size), 0) FROM ucloud_entries WHERE type = 'file' AND path LIKE '/Sauvegardes/De_%'")[0]
        done = sql(OLD, "SELECT COUNT(*) FROM done WHERE key LIKE 'nightly:%'")[0][0]
        if done != '0' and held[0] != '0':
            # Plus rien n'arrive pendant 60 s, et chaque copie entière annoncée (dont le manifeste) est rangée chez Paul.
            time.sleep(60)
            again = sql(FRIEND, "SELECT COUNT(*), COALESCE(SUM(size), 0) FROM ucloud_entries WHERE type = 'file' AND path LIKE '/Sauvegardes/De_%'")[0]
            announced = {r[0] for r in sql(OLD, f"SELECT cid FROM backup_items WHERE owner_hex = '{lea['hex']}'")}
            there = {r[0] for r in sql(FRIEND, "SELECT cid FROM ucloud_entries WHERE path LIKE '/Sauvegardes/De_%'")}
            if again == held and announced <= there:
                break
        time.sleep(10)
    else:
        fail('rien n’est arrivé chez Paul 30 min après la nuit de ra')
    st['times'] = st.get('times', {}) | {'nuit_envoi_s': round(time.monotonic() - t)}
    st['held_by_paul'] = {'blobs_chez_paul': int(held[0]), 'octets': int(held[1]),
                          'fichiers_dans_les_paquets_de_lea': int(sql(OLD, f"SELECT COUNT(*) FROM backup_blobs WHERE owner_hex = '{lea['hex']}'")[0][0])}
    st['p3_held'] = sql(FRIEND, f"SELECT COUNT(*) FROM kv WHERE scope = 'backup_share_held' AND key LIKE '%:{lea['hex']}'")[0][0]
    save(st)
    say(f"chez Paul : {held[0]} blob(s) chiffré(s) de Léa, {int(held[1]) // 1024} Kio, {st['held_by_paul']['fichiers_dans_les_paquets_de_lea']} fichier(s) dans ses paquets ; part P3 tenue : {st['p3_held']}")


def destroy(st: dict) -> None:
    lea = st['lea']
    say('relevé de ce que ra est seule à détenir, puis destruction')
    st['only_on_old'] = {
        'fichiers_du_uCloud': sql(OLD, f"SELECT COUNT(*) FROM ucloud_entries WHERE owner_hex = '{lea['hex']}' AND type = 'file'")[0][0],
        'evenements_de_lea': sql(OLD, f"SELECT kind, COUNT(*) FROM nostr_events WHERE pubkey = '{lea['hex']}' GROUP BY kind"),
        'messages_recus': sql(OLD, f"SELECT COUNT(*) FROM nostr_tags t JOIN nostr_events e ON e.seq = t.event_id WHERE t.name = 'p' AND t.value = '{lea['hex']}' AND e.kind = 1059")[0][0],
        'cles_station_tables': sql(OLD, "SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE '%keyring%'"),
    }
    save(st)
    subprocess.run([str(LAB_SH), 'crash', OLD], check=True)
    TUNNELS.pop(OLD, None)
    say('ra est éteinte (coupure de courant) ; elle ne revient qu’à la phase revenant')


def recover(st: dict) -> None:
    lea, paul = st['lea'], st['paul']
    card = lea['card']
    wait_http(NEW)
    times = {}
    t0 = time.monotonic()
    say('[Dominique] Léa présente sa carte P1 à rc et prévient ses gardiens')
    v = api(NEW, 'POST', '/api/v1/restore/ask', None, {'card': card, 'send': True})
    say(f"  état : {v.get('status')}")
    asked_at = None
    while time.monotonic() - t0 < 1800:
        v = api(NEW, 'POST', '/api/v1/restore/ask', None, {'card': card, 'send': False})
        if v.get('status') in ('waiting', 'ready') and asked_at is None:
            asked_at = time.monotonic()
            times['contacts_trouves_s'] = round(asked_at - t0)
            say(f"  contacts trouvés et prévenus en {times['contacts_trouves_s']} s : {v.get('contacts')}")
        bk = api(FRIEND, 'GET', '/api/v1/backup', paul)
        row = next((h for h in bk.get('hosting') or [] if h.get('owner') == lea['hex'] and h.get('rescue')), None)
        if row:
            times['alerte_chez_paul_s'] = round(time.monotonic() - t0)
            say(f"  Paul voit l'alerte en {times['alerte_chez_paul_s']} s ({row['rescue']}) ; il appelle Léa et confirme")
            api(FRIEND, 'POST', '/api/v1/backup/rescue', paul, {'owner': lea['hex'], 'accept': True})
            break
        if v.get('status') == 'nobody':
            fail('rc ne trouve aucun contact de Léa')
        time.sleep(3)
    else:
        fail('aucune alerte chez Paul en 30 min')
    while time.monotonic() - t0 < 1800:
        v = api(NEW, 'POST', '/api/v1/restore/ask', None, {'card': card, 'send': False})
        if v.get('status') == 'ready':
            break
        time.sleep(2)
    else:
        fail('la part de Paul n’arrive pas à rc')
    r = api(NEW, 'POST', '/api/v1/restore', None, {'card': card, 'lang': 'fr'})
    times['identite_s'] = round(time.monotonic() - t0)
    new = {'email': r['email'], 'token': r['token'], 'pass': r['pass'], 'hex': r.get('hex')}
    st['p1_after'] = {'carte_rendue': bool(r.get('card')), 'meme_carte': r.get('card') == card,
                      'ancienne_carte_encore_acceptee_ailleurs': api(FRIEND, 'POST', '/api/v1/restore/ask', None, {'card': card, 'send': False}).get('status')}
    st['lea_new'] = new
    save(st)
    say(f"IDENTITÉ retrouvée en {times['identite_s']} s : {r['email']} (nouvelle clé ? {r.get('hex') != lea['hex']})")
    if r.get('hex') and r['hex'] != lea['hex']:
        fail('la clé rétablie diffère de celle de Léa')

    say('PROCHES (test D) : Léa écrit à Paul depuis rc et lit sa réponse, sans attendre ses fichiers')
    chat_send(NEW, new, paul['hex'], MSG_AFTER[0])
    d = chat_wait(FRIEND, paul, lea['hex'], MSG_AFTER[0], 1800)
    if d is None:
        say('  ✘ le message de Léa (depuis rc) n’arrive pas chez Paul en 30 min')
    else:
        times['message_lea_vers_paul_s'] = round(time.monotonic() - t0)
        say(f"  Paul lit le message de Léa à {times['message_lea_vers_paul_s']} s")
        chat_send(FRIEND, paul, lea['hex'], MSG_AFTER[1])
        if chat_wait(NEW, new, paul['hex'], MSG_AFTER[1], 1800) is None:
            say('  ✘ la réponse de Paul n’arrive pas à Léa sur rc en 30 min')
        else:
            times['reponse_paul_vers_lea_s'] = round(time.monotonic() - t0)
            say(f"  Léa lit la réponse de Paul sur rc à {times['reponse_paul_vers_lea_s']} s")
    st['files_at_reply'] = sql(NEW, f"SELECT COUNT(*) FROM ucloud_entries WHERE owner_hex = '{lea['hex']}' AND type = 'file'")[0][0]

    say('PROCHES : Paul dans ses amis, la station de Paul écrit désormais à rc')
    while time.monotonic() - t0 < 3600:
        fr = api(NEW, 'GET', '/api/v1/friends', new).get('friends') or []
        home = sql(FRIEND, f"SELECT COALESCE(home_station, '') FROM identities WHERE hex = '{lea['hex']}'")
        rc_peer = conf(NEW, 'lan')
        if any(f.get('hex') == paul['hex'] for f in fr) and 'proches_amis_s' not in times:
            times['proches_amis_s'] = round(time.monotonic() - t0)
            say(f"  Paul est dans les amis de Léa à {times['proches_amis_s']} s")
        if home and home[0][0] and 'proches_accueil_s' not in times and home[0][0] != st.get('old_home'):
            times['proches_accueil_s'] = round(time.monotonic() - t0)
            say(f"  la station de Paul connaît la nouvelle station de Léa à {times['proches_accueil_s']} s ({home[0][0][:40]}…, LAN {rc_peer})")
        if 'proches_amis_s' in times and 'proches_accueil_s' in times:
            break
        time.sleep(5)
    else:
        say('  ⚠ proches incomplets après 1 h')

    say('DONNÉES : retour des fichiers depuis la station de Paul')
    expected = len(CONTENT) + len(CONTACTS) + 1
    while time.monotonic() - t0 < 4 * 3600:
        state = sql(NEW, f"SELECT value FROM kv WHERE scope = 'restore' AND key = '{lea['hex']}'")
        files = sql(NEW, f"SELECT COUNT(*) FROM ucloud_entries WHERE owner_hex = '{lea['hex']}' AND type = 'file'")[0][0]
        if state and state[0][0] == 'done' and 'donnees_manifeste_s' not in times:
            times['donnees_manifeste_s'] = round(time.monotonic() - t0)
            say(f'  arborescence et trousseau rétablis à {times["donnees_manifeste_s"]} s ({files} fichier(s))')
        if 'donnees_manifeste_s' in times:
            snap = snapshot(NEW, new | {'email': new['email']})
            same = sum(1 for k, h in st['before']['files'].items() if snap['files'].get(k) == h)
            if same >= expected or time.monotonic() - t0 > 3 * 3600:
                times['donnees_completes_s'] = round(time.monotonic() - t0)
                st['after'] = snap
                say(f'  {same}/{len(st["before"]["files"])} élément(s) identiques à {times["donnees_completes_s"]} s')
                break
        time.sleep(15)
    say('PORTEFEUILLES Ẑen : liste rétablie, puis le Capitaine de rc (sœur des UPlanet de labo) rouvre les mêmes portefeuilles')
    st['zen_after_list'] = api(NEW, 'GET', '/api/v1/me/wallets', new)
    st['zen_after_open'] = {}
    for plane in PLANES:
        r = zen_wallet(NEW, new, plane)
        st['zen_after_open'][plane] = r
        say(f"  {plane} : {r['status']} {json.dumps(r['body'], ensure_ascii=False)[:300]}")
    st['zen_after'] = api(NEW, 'GET', '/api/v1/me/wallets', new)
    st['zen_billing_after'] = zen_billing(NEW, st)
    times['portefeuille_zen_s'] = round(time.monotonic() - t0)
    st['times'] = st.get('times', {}) | times
    save(st)


def verify(st: dict) -> None:
    before, after = st['before'], st.get('after') or snapshot(NEW, st['lea_new'])
    lea, paul, new = st['lea'], st['paul'], st['lea_new']
    ok = lambda b: '✔' if b else '✘'  # noqa: E731
    print('\n══ Bilan ══')
    print('1. Continuité du MULTIPASS')
    for k, v in before['keys'].items():
        print(f"  {ok(after['keys'].get(k) == v)} {k} : {v} → {after['keys'].get(k)}")
    zb = {w.get('plane'): w for w in (st.get('zen_before') or {}).get('wallets', [])}
    za = {w.get('plane'): w for w in (st.get('zen_after') or {}).get('wallets', [])}
    listed = [w.get('g1pub') for w in (st.get('zen_after_list') or {}).get('wallets', [])]
    for plane in PLANES:
        b, a = zb.get(plane, {}), za.get(plane, {})
        print(f"  {plane} :")
        for k in ('hex', 'g1pub', 'email'):
            print(f"    {ok(b.get(k) and a.get(k) == b.get(k))} {k} : {b.get(k)} → {a.get(k)}")
        print(f"    {ok(b.get('g1pub') in listed)} dans la liste rétablie avec le compte, avant toute réouverture")
    print('  Facturation (avant, sur ra → après, sur rc) :')
    fb, fa = st.get('zen_billing_before') or {}, st.get('zen_billing_after') or {}
    for name in sorted(set(fb) | set(fa)):
        print(f"    {name} : {json.dumps(fb.get(name), ensure_ascii=False)} → {json.dumps(fa.get(name), ensure_ascii=False)}")
    print('2. Continuité sociale (test D)')
    t = st.get('times', {})
    print(f"  {ok('reponse_paul_vers_lea_s' in t)} message Léa → Paul à {t.get('message_lea_vers_paul_s')} s, réponse lue à {t.get('reponse_paul_vers_lea_s')} s"
          f" ; fichiers de Léa déjà revenus à ce moment : {st.get('files_at_reply')} ; données complètes à {t.get('donnees_completes_s')} s")
    hist = chat_texts(NEW, new, paul['hex'])
    print(f"  {ok(all(m in hist for m in MSG_BEFORE))} messages d'avant la perte relus sur rc : {[m for m in MSG_BEFORE if m in hist]}")
    print('3. Perdu ou reconstructible')
    for k, v in before['files'].items():
        print(f"  {ok(after['files'].get(k) == v)} {k}{'' if after['files'].get(k) == v else ' : ' + str(after['files'].get(k))}")
    note = sql(NEW, f"SELECT COUNT(*) FROM nostr_events WHERE pubkey = '{lea['hex']}' AND kind = 1 AND content = '{NOTE}'")[0][0]
    print(f"  {ok(note != '0')} note publique relue depuis les relais")
    for path in (PUBLIC, SHARED):
        n = sql(NEW, f"SELECT COUNT(*) FROM ucloud_entries WHERE owner_hex = '{lea['hex']}' AND path = '{path}'")[0][0]
        print(f"  {ok(n != '0')} {path} présent sur rc")
    rights = sql(NEW, f"SELECT COUNT(*) FROM ucloud_sharing WHERE owner_hex = '{lea['hex']}'")[0][0] if sql(NEW, "SELECT COUNT(*) FROM sqlite_master WHERE name = 'ucloud_sharing'")[0][0] != '0' else 'table absente'
    print(f"  droits de partage de Léa sur rc : {rights}")
    faces = sql(NEW, f"SELECT COUNT(*) FROM ucloud_entries WHERE owner_hex = '{lea['hex']}' AND path = '/_/Visages/faces.astroidx'")[0][0]
    print(f"  paquet des visages nommés revenu : {faces} (le laboratoire n'a pas le modèle FaceCloud : rien de nommé à comparer)")
    p1 = st.get('p1_after') or {}
    print(f"  carte P1 : nouvelle carte rendue {p1.get('carte_rendue')}, identique {p1.get('meme_carte')}, ancienne encore acceptée ailleurs : {p1.get('ancienne_carte_encore_acceptee_ailleurs')}")
    print('Temps :', json.dumps(t, ensure_ascii=False))
    print('Seulement sur ra :', json.dumps(st.get('only_on_old', {}), ensure_ascii=False))
    st['after'] = after
    save(st)


def revenant(st: dict) -> None:
    """4. L'ancienne station revient : ra rallumée (son disque d'avant la coupure), la nuit rejouée, Léa étant rétablie sur rc."""
    lea, paul = st['lea'], st['paul']
    held = lambda: sql(FRIEND, f"SELECT scope, key, value FROM kv WHERE scope IN ('backup_index_held', 'backup_index_gen') AND key LIKE '%:{lea['hex']}%' ORDER BY scope, key")  # noqa: E731
    st['revenant'] = {'index_chez_paul_avant': held()}
    say('ra revient (même disque) alors que Léa vit sur rc')
    lab('start', OLD)
    TUNNELS.pop(OLD, None)
    wait_http(OLD)
    t = time.monotonic()
    # Cas le plus dur : la nuit de ra part dès son réveil, avant que son premier crawl (60 s) ne lui apprenne le nouveau DID.
    say('nuit de ra rejouée dès son réveil, avant qu’elle apprenne le déménagement : renvoie-t-elle une sauvegarde plus ancienne ?')
    night_now(OLD)
    while time.monotonic() - t < 1800:
        row = sql(OLD, f"SELECT hosted, COALESCE(home_station, '') FROM identities WHERE hex = '{lea['hex']}'")
        if row and row[0][0] == '0':
            break
        time.sleep(10)
    rv = st['revenant']
    rv['ra_heberge_encore'] = row[0][0] == '1' if row else None
    rv['ra_lache_le_compte_s'] = None if rv['ra_heberge_encore'] else round(time.monotonic() - t)
    rv['ra_kv_moved'] = sql(OLD, f"SELECT value FROM kv WHERE scope = 'moved' AND key = '{lea['hex']}'")
    r = requests.get(base(OLD) + '/api/v1/backup', headers=auth(lea), timeout=30)
    rv['ancienne_session_sur_ra'] = r.status_code
    rv['domicile_vu_par_paul'] = sql(FRIEND, f"SELECT home_station FROM identities WHERE hex = '{lea['hex']}'")
    rv['domicile_rc'] = sql(NEW, f"SELECT home_station FROM identities WHERE hex = '{lea['hex']}'")
    rv['moved_envoye_par_rc'] = sql(NEW, f"SELECT value FROM kv WHERE scope = 'restore_moved' AND key = '{lea['hex']}'")
    say(f"  ra héberge encore Léa : {rv['ra_heberge_encore']} ({rv['ra_lache_le_compte_s']} s) ; ancienne session : {rv['ancienne_session_sur_ra']}")
    time.sleep(360)  # fin de l’envoi de nuit éventuel, et suivi du départ par les couches Ẑen (toutes les 5 min)
    rv['ra_ordre'] = sql(OLD, f"SELECT scope, updated_at FROM kv WHERE key LIKE '{lea['hex']}%' AND scope IN ('backup_index_sent', 'moved', 'backup_kept_sent') ORDER BY updated_at")
    rv['index_chez_paul_apres'] = held()
    sent = lambda vm: sql(vm, f"SELECT value FROM kv WHERE scope = 'backup_index_sent' AND key LIKE '{lea['hex']}:%'")  # noqa: E731
    rv['index_envoye_par_ra'], rv['index_envoye_par_rc'] = sent(OLD), sent(NEW)
    current = [v for s_, _, v in rv['index_chez_paul_apres'] if s_ == 'backup_index_held']
    # Recul : l'index courant chez Paul est celui de l'ancienne station, pas celui de la nouvelle.
    rv['index_recule'] = bool(current) and [current[0]] == [r[0] for r in rv['index_envoye_par_ra']] != [r[0] for r in rv['index_envoye_par_rc']]
    rv['facturation_ra'] = zen_billing(OLD, st)
    st['revenant'] = rv
    save(st)
    print('\n══ 4. Retour de l’ancienne station ══')
    for k, v in rv.items():
        print(f'  {k} : {json.dumps(v, ensure_ascii=False)}')


PHASES = {'setup': setup, 'prepare': prepare, 'zen': zen, 'night': night, 'destroy': destroy, 'recover': recover, 'verify': verify, 'revenant': revenant}

if __name__ == '__main__':
    want = sys.argv[1:] or ['all']
    st = load()
    if want != ['all'] and any(w not in PHASES for w in want):
        fail(f"phases : {', '.join(PHASES)} ou all")
    try:
        for ph in (list(PHASES) if want == ['all'] else want):
            PHASES[ph](st)
    finally:
        for _, p in TUNNELS.values():
            p.terminate()
