# Laboratoire QEMU + swtpm : une constellation miniature

*Créé le 2026-12-15 (P0.4 de `COFFRE_STATION.md` § 15.2). Script : `lab/lab.sh` ; scénarios : `lab/tests/`.*

Le laboratoire fait tourner plusieurs stations astroportd dans des machines virtuelles, avec un TPM virtuel chacune, sur un
réseau isolé. Il sert à essayer ce qui serait risqué sur une vraie station : options de durcissement systemd, coupures de
courant, coffre TPM, Secure Boot, perte du disque, remplacement du TPM, restauration par les gardiens, rapprochement
comptable. À terme, chaque version pourra y être validée avant d'être proposée aux Capitaines.

## 1. Règles

- **Aucune station réelle n'est touchée.** Tout vit dans `$ASTRO_LAB_DIR` (défaut `~/.cache/astroport-lab`) : images,
  disques, états TPM, clé SSH du laboratoire. Aucun changement de BIOS, de Secure Boot ni d'éligibilité sur le parc.
- **Identités fictives.** Chaque VM reçoit un Capitaine `capitaine-<nom>@lab.invalid` (domaine réservé, RFC 2606), une
  position fictive et ses propres clés, créées dans la VM par `astroportd init`. Aucune clé de production n'y entre.
- **Réseau fermé par défaut.** Les VM se parlent entre elles et ne sortent pas (voir § 4). `--internet` ouvre la sortie
  pour une VM précise.
- **Ğ1 : comptes ORIGIN seulement** (accord de Fred du 2026-12-15). Pour les essais comptables (P0.3), une VM créée avec
  `--internet` peut utiliser de petites sommes Ğ1 / Ẑen sur des portefeuilles **UPlanet ORIGIN**, réseau ouvert et
  « attaquable » par conception. Jamais de portefeuille d'une constellation Ẑen, jamais la clé d'une station du parc.

## 2. Machine hôte

Mesuré le 2026-12-15 sur la machine de Fred : Linux Mint 22.3 (base Ubuntu 24.04, systemd 255), 12 processeurs logiques,
38 Gio de mémoire, 378 Go libres, `/dev/kvm` accessible. Cinq VM de 2 vCPU et 2 Gio prennent 10 Gio : c'est large. Les
traitements IA lourds (modèles de visages, embeddings, recherche) restent désactivés dans les VM (profil léger).

Outils, à installer une fois (le script ne demande jamais les droits administrateur) :

```bash
sudo apt install qemu-system-x86 qemu-utils swtpm swtpm-tools ovmf genisoimage
lab/lab.sh deps        # vérifie tout, y compris les fichiers UEFI et /dev/kvm
```

## 3. Mise en route

```bash
cargo build --release -p astroportd     # binaire essayé : celui de l'arbre de travail
lab/lab.sh base                          # Ubuntu 24.04 cloud (systemd 255), SHA-256 vérifié, en lecture seule
lab/lab.sh create a                      # une VM de référence, TPM virtuel
lab/lab.sh start a
lab/lab.sh install a                     # copie le binaire, `astroportd init --mode origin --systemd`
lab/lab.sh snap a installee              # (VM arrêtée) photo disque + TPM + variables UEFI
lab/lab.sh test a                        # tous les scénarios
```

Puis la constellation complète : `lab/lab.sh constellation` crée `a` (Capitaine Âstro), `b`, `c`, `d` (Capitaines amis,
gardiens possibles : le quorum 2 sur 3 de `a` se teste réellement) et `e` (ORIGIN sans TPM).

| Commande | Effet |
|---|---|
| `create NOM [--no-tpm] [--secure-boot] [--internet] [--release jammy] [--mem 2048] [--cpus 2] [--disk 12]` | VM neuve |
| `start NOM…` / `stop NOM…` | démarrage (attend SSH) / arrêt propre (sinon coupure après 60 s) |
| `crash NOM` | **coupure de courant** : QEMU tué, caches disque de la VM perdus |
| `ssh NOM [commande]` | console du compte `capitaine` |
| `net NOM open\|closed` | ouvre ou ferme la sortie Internet (redémarre la VM) |
| `install NOM [BINAIRE]` | binaire local installé, station ORIGIN initialisée, service activé |
| `upgrade NOM [BINAIRE]` | nouveau binaire sur une station déjà installée (clés, comptes et réglages gardés), service redémarré |
| `snap NOM ÉTIQUETTE` / `revert NOM ÉTIQUETTE` | photo et retour (disque, TPM, UEFI ensemble) |
| `reset NOM` | disque et TPM neufs, même nom et mêmes ports |
| `replace-tpm NOM` | TPM neuf, même disque (carte mère changée) |
| `clone-disk SRC DST` | DST reçoit une copie autonome du disque de SRC et un TPM neuf (disque volé) |
| `destroy NOM…` / `list` | suppression / état et ports |
| `test NOM [SCÉNARIO…]` | `all`, ou un numéro (`30`), ou un nom (`plantage`) |

Les jammy (systemd 249, comme libra) demandent un binaire statique : `cargo build --release --target x86_64-unknown-linux-musl`
puis `lab/lab.sh install NOM target/x86_64-unknown-linux-musl/release/astroportd` (le binaire de Mint 22 exige glibc 2.39).

## 4. Disques, TPM et réseau

- **Disques différentiels.** Une image de base par version d'Ubuntu, en lecture seule ; chaque VM a un disque qcow2 qui ne
  garde que ses différences (12 Go au plus, quelques centaines de Mo en pratique). `cloud-init` (ISO `seed.iso`) crée le
  compte `capitaine` (clé SSH du laboratoire, `sudo` sans mot de passe), active le linger et nomme les cartes réseau.
- **TPM.** L'état `swtpm` de chaque VM est dans `vms/NOM/tpm/`, **hors du disque** : copier un disque ne copie jamais le
  TPM (scénario B), et `replace-tpm` change le TPM sans toucher au disque. `snap` photographie disque, TPM et variables
  UEFI ensemble, sinon un retour mélangerait un disque ancien et un TPM récent.
- **UEFI.** OVMF pour toutes les VM ; `--secure-boot` charge le code Secure Boot et les clés Microsoft préchargées (le shim
  signé d'Ubuntu démarre). Les mesures de PCR et les UKI (`systemd-measure`, PCR 11) s'essaient sur ces VM.
- **Réseau.** Deux cartes par VM :
  - `wan` : réseau utilisateur de QEMU, **`restrict=on`** par défaut (aucune sortie ; seuls SSH `127.0.0.1:2220+N` et
    HTTP `127.0.0.1:18090+N` sont redirigés depuis l'hôte). `--internet` met `restrict=off`.
  - `lan` : réseau des stations, `10.77.0.0/24` (`10.77.0.(10+N)`), en multicast local de QEMU : sans root, sans pont, sans
    route vers l'extérieur. C'est par lui que les stations se découvrent (mDNS) et se parlent en P2P.

## 5. Scénarios

### 5.1 Écrits (`lab/tests/`)

| # | Scénario | Ce qui est vérifié |
|---|---|---|
| 10 | Démarrage autonome | après `reboot`, la station repart **sans session ouverte** (linger) et répond en HTTP |
| 20 | systemd et TPM | version de systemd ; `/dev/tpmrm0` présent si et seulement si la VM a un TPM ; scellement `systemd-creds --with-key=tpm2` ; `systemd-creds --user` (256 et plus) ; ce qu'en dit `doctor` ; état de Secure Boot |
| 30 | Plantage | le démon est **non copiable** ; un `SIGABRT` (qui produit normalement une copie ; Rust intercepte `SIGSEGV`) ne laisse **aucune** copie mémoire (`coredumpctl`, `/var/crash`) ; systemd le relance |
| 40 | Durcissement systemd | chaque option de bac à sable **seule** (`NoNewPrivileges`, `PrivateTmp`, `ProtectSystem=full`, `ProtectKernel*`, `RestrictNamespaces`, `MemoryDenyWriteExecute`, `PrivateDevices`…) : le service démarre-t-il, HTTP et WebDAV répondent-ils ; tableau des options qui cassent quelque chose, avec les dernières lignes du journal |
| 50 | Coupure de courant | coupure pendant une rafale de requêtes ; au retour, service actif, `doctor` sans échec sur la base, `PRAGMA integrity_check` de chaque base |
| 60 | Station isolée | VM au réseau fermé, sans TPM, sans gardien : `init` n'a rien demandé (installation sans entrée), service actif, `keyops_log` présent (colonne `plane`) et sans refus, `doctor` `cles/demandes` sans avertissement, redémarrage sans réseau |

### 5.2 Préparés (les commandes existent, les vérifications viendront avec le code qu'elles valident)

| Scénario | Commandes du laboratoire | Attend |
|---|---|---|
| PASS oublié interrompu au pire moment | `crash` | un point d'arrêt d'essai dans `pass_set` (entre la transaction et le `rename`), compilé seulement pour le laboratoire |
| B — Vol du disque | `clone-disk a voleur` | le coffre (P1.1) : sur `voleur`, aucun secret protégé ne s'ouvre |
| Remplacement du TPM | `replace-tpm a` | P1.1 : coffre illisible → 🟡 secours, puis récupération par la carte ou les gardiens |
| A — Panne matérielle | `lab/scenarios/perte_totale.py` | **passé** (§ 11) avec un gardien ; reste : plusieurs gardiens, P1.2 |
| C — Vol de la machine, ancienne station réveillée | `snap`, `revert`, réseau `lan` | P1.3 : révocation A + Q, quarantaine 🔴 |
| D — Continuité sociale | `lab/scenarios/perte_totale.py` | **passé** (§ 11) : message et réponse à 99 s, avant tout fichier |
| Gardien indisponible | `stop c` | P1.2 : quorum 2 sur 3 avec `b` et `d` |
| Navigateur des agents | `create --internet`, `install` | essai du scénario 40 avec un agent connecté |
| Rapprochement Ğ1 (P0.3) | `create --internet` | mouvement autorisé, mouvement inattendu, station déconnectée, doublon d'événement, divergence base / blockchain, reconstruction ; portefeuilles ORIGIN seulement |
| NVIDIA, CUDA, DKMS sous Secure Boot | — | **matériel réel** : non simulable en VM |

## 6. Premier résultat, mesuré sur la machine hôte : `LimitCORE=0` ne suffit pas

Sur Linux Mint 22.3 (systemd 255), `kernel.core_pattern` confie les plantages à `systemd-coredump` par un tube. Mesure du
2026-12-15 : un processus lancé avec `ulimit -c 0` puis tué par `SIGSEGV` laisse **quand même** une copie mémoire dans
`/var/lib/systemd/coredump/` ; le même processus déclaré non copiable (`prctl(PR_SET_DUMPABLE, 0)`) n'en laisse aucune.

Conséquences, dans le code :

- `astroportd serve` et `astroportd planes` se déclarent non copiables dès le démarrage
  (`secrets_audit::protect_daemon`). Cela empêche aussi un autre processus du même utilisateur de lire leur mémoire
  (`ptrace`, `/proc/<pid>/mem`). Les programmes lancés par la station (navigateur, ffmpeg…) ne l'héritent pas.
  `ASTRO_ALLOW_COREDUMP=1` lève la protection pour déboguer un plantage, **sur une machine d'essai seulement**. Un échec
  n'empêche pas la station de démarrer : il est écrit dans le journal.
- `doctor` dit qui reçoit les plantages (`core_pattern`) et si le démon en cours est non copiable : Linux rend alors
  `/proc/<pid>/environ` propriété de root (vérification `secrets/plantage`).
- `LimitCORE=0` reste dans l'unité : il couvre le cas où le noyau écrit lui-même le fichier `core`.

Le scénario 30 vérifie le tout dans une VM, avec un vrai plantage du démon.

## 7. Premier passage (2026-12-15, VM `a` : Ubuntu 24.04, systemd 255, TPM virtuel)

Démarrage de la VM en une minute ; installation et `init` ORIGIN en une autre. Photos gardées : `installee`, `active`,
`outillee` (avec `systemd-coredump` et les bibliothèques TPM).

| # | Résultat | Constat |
|---|---|---|
| 10 | ✔ | la station repart seule après `reboot`, sans session ouverte |
| 20 | ✔ | TPM visible ; **sans `libtss2-esys` le scellement échoue** (`systemd-creds has-tpm2` : `-libraries`) : l'image cloud ne l'a pas. Avec `libtss2-esys-3.0.2-0t64`, `libtss2-tcti-device0t64`, `libtss2-rc0t64` (et `tpm2-tools` pour examiner), le scellement système chiffre et déchiffre. Pas de `systemd-creds --user` en 255, comme prévu |
| 30 | ✔ | démon non copiable ; contre-épreuve faite : **sans** protection (`ASTRO_ALLOW_COREDUMP=1`), systemd-coredump garde la copie d'astroportd ; **avec**, aucune |
| 40 | ✔ | dans une unité **utilisateur**, `PrivateDevices=yes` et `ProtectKernelModules=yes` **empêchent le démarrage** (`218/CAPABILITIES` : le gestionnaire utilisateur ne peut pas retirer de capacités). Les onze autres options laissent HTTP et WebDAV fonctionner |
| 50 | ✔ | coupure de courant pendant une rafale de requêtes : station repartie, `integrity_check` correct |
| — | ✔ | VM `--secure-boot` : `SecureBoot=1`, le shim signé d'Ubuntu démarre, TPM présent |

Trois leçons pour la suite :

- **Apport ignore un binaire hors paquet** : dans l'image cloud (Apport par défaut), un plantage d'astroportd installé par
  `install.sh` ne laisse de toute façon aucune copie, et l'essai sans contre-épreuve n'aurait rien prouvé. Avec le paquet
  Debian, Apport la garderait : la protection compte. Le scénario 30 fait donc toujours sa contre-épreuve et se dit « non
  concluant » (code 2) quand elle échoue.
- **Rust intercepte `SIGSEGV`** (détection des débordements de pile) : un `kill -SEGV` ne tue pas le démon. Les essais de
  plantage utilisent `SIGABRT`.
- **Le dossier `/proc/<pid>` garde son propriétaire en cache** : seules ses entrées (`environ`, `mem`, `fd`) passent à root
  quand le processus est non copiable. `doctor` lit `environ`.

Pour le coffre (P1.1) : `install_sudo.sh` devra installer les bibliothèques `libtss2` ; `tss-esapi` en dépend aussi. Pour le
durcissement : les onze options qui passent sont candidates à l'unité, **après** l'essai du navigateur des agents (VM
`--internet`) ; `PrivateDevices` et `ProtectKernelModules` sont écartées pour une unité utilisateur.

## 8. Rapprochement Ğ1 avec de vrais Ğ1 (2026-12-15, VM `a`, P0.3a)

Seul essai du laboratoire qui touche la vraie chaîne Ğ1, avec l'accord de Fred, sur les portefeuilles **ORIGIN** (graine
publique : 64 zéros). La station reste en lecture seule ; seul `--no-primal-init` est retiré, le temps de l'essai.

```bash
lab/lab.sh net a open                       # redémarre la VM, station en lecture seule
# dans la VM : retirer « --no-primal-init » de ~/.config/systemd/user/astroportd.service.d/lab-lecture.conf,
# systemctl --user daemon-reload && systemctl --user restart astroportd
# → transaction primale : 1 Ğ1 du maître ORIGIN vers le HOSTING tout neuf de la VM (intention notée, puis « sent »)
cargo build -p astroportd --example virement_hors_station && strip -o /tmp/vhs target/debug/examples/virement_hors_station
scp /tmp/vhs capitaine@VM:                                     # (scp -P 2221, clé ~/.cache/astroport-lab/id_ed25519)
# dans la VM : virement « à la main », hors de la station (sans son pool, donc sans intention), vers le maître
~/vhs ~/.zen/game/nostr/<courriel>/.secret.dunikey <adresse du maître> 0 --hosting           # vérifier l'adresse
~/vhs ~/.zen/game/nostr/<courriel>/.secret.dunikey <adresse du maître> 100 --hosting --vider
# puis : remettre --no-primal-init, effacer ~/vhs, lab/lab.sh net a closed
```

Résultat, au premier passage de l'indexeur (moins de 4 min) :

| Sortie | Verdict | Ce que voit le Capitaine |
|---|---|---|
| maître → HOSTING, 1 Ğ1, `UPLANET:PRIMAL:HOSTING` | `matched` (intention de la station) | rien |
| HOSTING → maître, 1 Ğ1, hors de la station | `orphan` | alerte « virement SANS intention de la station depuis HOSTING… Clé peut-être compromise », `doctor` : ⚠ `compta/rapprochement` |

Le premier passage a signé avec `gcli` ; l'exemple `examples/virement_hors_station.rs` le remplace (même dérivation que la
station, `coop_wallets::hosting_seed` ; la clé est lue dans le fichier, jamais en argument). Coût : nul, le Ğ1 est revenu
au maître. Reste à essayer : station coupée pendant un virement (issue inconnue), indexeur
en retard, et les portefeuilles partagés entre deux stations (P0.3b).

## 9. Deux stations sœurs d'une UPlanet Ẑen, sur la vraie chaîne (2026-12-15, VM `a` et `b`, P0.3b)

Une UPlanet Ẑen **de laboratoire** : `swarm.key` fictive (`astroportd swarm-key`), dont les portefeuilles ne valent que les
quelques Ğ1 qu'on y met depuis le maître ORIGIN. Les deux VM (`--internet`) gardent ORIGIN arrêté et font tourner la couche
Ẑen seule, relai ouvert sur le LAN du laboratoire, sans aucun relai public :

```bash
# sur chaque VM : ~/lab-zen/{swarm.key,station.conf} ; station.conf : « web = proxy » (écoute 0.0.0.0:8090)
systemd-run --user --unit=labzen -p UMask=0077 ~/.local/bin/astroportd serve --swarm-key ~/lab-zen/swarm.key \
  --db ~/lab-zen/uplanet.db --blobs ~/lab-zen/blobs --game-dir ~/.zen/game --no-planes --relay ws://<VM sœur>:8090 \
  --no-public-relays --no-p2p --no-mdns --no-nightly --no-register --no-zen-reactions --no-stun --no-turn [--no-primal-init]
# sur l'hôte : alimenter le maître de l'UPlanet de labo, puis les virements « à la main » (aucune intention)
virement_hors_station - <maître Ẑen> 1500 --coop G1                                   # maître ORIGIN → maître Ẑen
virement_hors_station - <TREASURY Ẑen> 100 --coop G1 --swarm-key ~/labzen/swarm.key   # le secret reste dans le fichier
```

Seule `b` fait les transactions primales (virements de la station, intentions publiées en 30859). Résultats :

| Scénario | Station `a` | Station `b` |
|---|---|---|
| primales de `b` (maître → UPLANETNAME, SOCIETY…) | `matched` par les intentions de `b` | `matched` (ses intentions) |
| primale que le repère de `b` ne couvre pas encore | `waiting` (« en attente de : b »), puis `matched` au crawl suivant | `matched` |
| maître → TREASURY hors station, les deux en marche | `orphan`, une alerte | `orphan`, une alerte |
| même chose, `b` arrêtée | `waiting` (« en attente de : b »), sans alerte | — |
| retour de `b` (repère avancé, sans intention) | `waiting → orphan`, une alerte | `waiting → orphan`, une alerte |

Une anomalie n'alerte qu'une fois par station, malgré les passages suivants et les redémarrages. Délai : jusqu'à deux
passages de l'indexeur (15 min chacun), le crawl qui rapporte les intentions des sœurs étant lui aussi au quart d'heure.

Ce que le laboratoire a trouvé, que les tests unitaires ne voyaient pas :

- **Les intentions ne voyageaient pas** : le crawl demandait aux NODE des sœurs (clés du maillage) les seuls kinds
  `[0, 3, 10002, 30800, 30857]`. Le 30859 y est ajouté, et un test garde les kinds du crawl alignés sur ceux que le relai livre
  sans authentification.
- **Une seule transaction primale par passage** (9 portefeuilles : 54 h) : subxt lit le nonce au dernier bloc **finalisé** ;
  le virement suivant, signé avant la finalité du précédent, reprenait le même nonce et le nœud le refusait (« Priority is
  too low (1014) »), rejoué 6 h plus tard. Le nonce compte désormais la file d'attente du nœud (`system_accountNextIndex`) :
  deux virements de suite sur la vraie chaîne, 1 sur 2 avant, 3 sur 3 après ; puis `b` ouvre ses 5 derniers
  portefeuilles **en un seul passage**. Tous les modules qui enchaînent des virements d'un même compte en profitent.

**Coût : nul.** 15 Ğ1 prêtés par le maître ORIGIN (1117,23 Ğ1 avant l'essai), plus 5 centimes d'essai du nonce ; tout est
revenu au maître (`--vider` depuis chaque portefeuille de l'UPlanet de labo, et le HOSTING de `b` depuis la VM, où vit la clé
du Capitaine) : 1117,23 Ğ1 après, les 10 portefeuilles de l'UPlanet de labo à 0.

Restent couverts par les seuls tests unitaires : `silent` (un jour d'attente) et l'indexeur en retard (on ne retarde pas le
vrai squid).

## 10. Station isolée et interface des clés (2026-12-15, VM `e` : Ubuntu 24.04, sans TPM, réseau fermé, P0.5)

Branche `p0-station-b486422` fusionnée (KeyOps par but + appelant, débit, plafond, journal), binaire release installé par
`lab/lab.sh install e` : `init` sans aucune entrée, ni gardien, ni TPM, ni mot de passe de plus. Scénarios 10, 20, 50 et 60
réussis : démarrage autonome, pas de TPM (`doctor` : information seulement), coupure de courant (`integrity_check` ok), station
isolée (journal des clés présent et sans refus, redémarrage sans réseau en 1 s). Scénario 30 non concluant, comme au § 7
(systemd-coredump absent, Internet fermé). Les promesses d'île sous l'interface des clés (membre web accepté, agent IA refusé,
règlement par la station au retour de la chaîne) sont vérifiées par `island::tests::an_isolated_station_judges_promises_locally_and_settles_them_itself` :
une promesse réelle demande un instantané Ğ1 pris avant la coupure.

**Essai réel de l'île, sur la vraie chaîne** (VM `e`, binaire de 3.13.0, accord de Fred : Ğ1 du maître ORIGIN) :

| Étape | Résultat |
|---|---|
| deux membres fictifs (`alice`, `bob`) ; 3 Ğ1 du maître vers `alice`, VM fermée | — |
| réseau ouvert (lecture seule du labo) | instantané au premier passage : `alice` 2,00 Ğ1 dépensables (réserve de 1 Ğ1 déduite) |
| réseau fermé, île ouverte par le Capitaine | `open` sans réseau |
| `alice` promet 1,50 Ğ1 à `bob` (`POST /api/v1/island/pay`) | acceptée, visible chez `bob` ; `keyops_log` : `web`, compte d'`alice`, UPlanet ORIGIN, `g1_promise`, 150, permise |
| `alice` promet encore 1,00 Ğ1 | refusée (« disponible insuffisant : 0.50 Ğ1 »), rien de signé ni de noté |
| réseau rouvert | règlement en 15 s : intention `station` (`UPLANET:ISLAND:…`), `sending` dans `.island-settle.log` **avant** l'envoi, puis `paid` avec le bloc ; sur la chaîne, `bob` a 1,50 Ğ1 |
| coupure de courant (scénario 50), redémarrage sans réseau (60) | un seul règlement, une seule intention : rien n'est repayé |

Coût nul : les 3 Ğ1 sont revenus au maître (1117,23 Ğ1 avant et après). Le même jour, le binaire de 3.13.0 posé sur `a`
et `b` (installées avant l'interface des clés) n'a changé **aucune identité** : Y-Level vérifié, MULTIPASS, empreintes des
fichiers de clés, HOSTING épinglé, et la balise 30850 re-signée par le nouveau binaire porte les mêmes clés (station,
HOSTING, coopérative).

## 11. Perte totale d'une station (2026-12-16, VM `ra`, `rb`, `rc`, v3.13.2)

Scénario `lab/scenarios/perte_totale.py all` (≈ 30 min, trois stations neuves sur le LAN du labo, sans Internet ; `a`, `b`
et `e` intactes). Léa vit sur `ra`, Paul sur `rb` ; ils sont amis, Paul est le gardien de Léa (5 Gio, rôle confirmé). Léa a
13 éléments dans son uCloud (documents, photos, un gros fichier, un fichier rangé sous `/Partages/Pour Paul/`, une page
`/Public`, trois contacts, un rendez-vous), une note publique, 8 messages reçus, et un portefeuille dans chacune des
UPlanet Ẑen de labo `zen1` et `zen2` (dérivés de son MULTIPASS, servis par `ra` et `rc`). La nuit de `ra` est jouée
(longitude déplacée à 20h30 solaires), puis **`ra` est coupée net** (disque gardé pour la phase « revenant »). Léa présente sa
carte P1 à `rc` ; Paul est prévenu, l'appelle, confirme.

Quatre passages le même jour : chacun a trouvé ce que le précédent cachait (D10 à D15 ci-dessous). Chiffres du passage
final, tous les correctifs en place :

| Temps depuis la carte présentée à `rc` | Mesuré |
|---|---|
| contacts trouvés et prévenus | 39 s |
| alerte vue chez Paul | 48 s |
| **identité** rétablie (même clé, même email, même Ğ1) | **98 s** |
| **test D** : Léa écrit à Paul depuis `rc`, lit sa réponse (aucun fichier encore revenu) | **99 s** |
| la station de Paul écrit désormais à `rc` (nouvelle station découverte) | 653 s |
| **Paul dans les amis de Léa** sur `rc` (crawl) | 964 s |
| **données** : arborescence, trousseau, 12 éléments sur 12 identiques | **1 058 s** |
| portefeuilles `zen1` et `zen2` rouverts | 1 059 s |

L'étape lente est la découverte de la nouvelle station par le crawl (≈ 11 min puis ≈ 5 min) : les fichiers n'attendent
qu'elle, le décodage lui-même prend moins de 2 min.

**Continuité (vérifié clé par clé).** ORIGIN, `zen1`, `zen2` : mêmes clés Nostr, mêmes adresses Ğ1, même email. Les
portefeuilles Ẑen sont dans la liste rétablie avec le compte, avant toute réouverture. Sur `rc` : **aucune naissance**,
aucune transaction primale, aucun frais, aucun virement Ğ1 (ORIGIN, `zen1`, `zen2`). La carte P1 rendue est identique.

**Retrouvé ou perdu.**

| Donnée | Après restauration |
|---|---|
| clés, email, adresses Ğ1 (ORIGIN et Ẑen) | ✔ identiques (dérivées de la carte) |
| contacts sociaux, profil, note publique | ✔ relus des relais |
| documents, photos, gros fichier, `/Public`, contacts, agenda | ✔ 12/12 identiques (empreintes) |
| fichier rangé par Léa sous `/Partages/` | ✔ (perdu avant D14) |
| liste des portefeuilles Ẑen | ✔ (perdue avant D10) |
| **messages privés reçus avant la perte** (8) | ✘ **perdus** : ni crawlés ni sauvegardés ; Paul garde sa conversation de son côté. À faire en P1.2 (renvoi par les amis). |
| **liens de partage** que Léa avait donnés | ✘ à recréer (état local de la station brûlée) |
| modifications faites après la dernière nuit | ✘ perdues par construction (la sauvegarde part à 20h12) |
| visages nommés (FaceCloud) | non mesuré : le labo n'a pas le modèle |

**Ancienne station rallumée avant d'apprendre la restauration** (cas le plus dur : sa nuit est rejouée dès le réveil, avant
son premier crawl). `ra` envoie son index et son pointeur à t+0, n'apprend le déménagement qu'à t+118 s, lâche le compte
en 126 s (ancienne session : 401, dossier mis de côté). **Chez Paul, rien ne recule** : l'index et le pointeur de `ra` sont
écartés (Paul connaît le nouveau domicile par le DID signé de Léa). Les couches `zen1` et `zen2` de `ra` cessent aussi
d'héberger Léa : pas de double facture. Paul et `rc` désignent `rc` comme domicile.

**Défauts trouvés et corrigés.** Premiers passages : la caméra de `/restore` (D1) ; un compte tout juste restauré refusé
par son propre relai (D2) ; mDNS n'appelait que la première adresse d'une station (D3) puis ne rappelait jamais une
voisine perdue (D7) ; un lien de portefeuille offert sans adresse complète refusé (D5) ; contacts non relus après la reprise
(D6) ; message `moved` envoyé à soi-même (D8) ; station rallumée qui continuait d'héberger le compte (D9). Puis :

| # | Constat au labo | Correctif |
|---|---|---|
| D10 | les blobs revenaient, illisibles : le pointeur du manifeste (sa clé) et la liste des portefeuilles (30078 privés, jamais crawlés) n'existaient que sur `ra` | confiés au gardien à chaque changement (`op = keep`), rendus à la restauration (`kept`) |
| D11 | réouverture d'un portefeuille Ẑen = nouvelle naissance (primale) quand aucune station sœur ne s'en souvient | la liste rétablie fait foi : réouverture sans naissance ; ligne d'identité remplie depuis le compte (sinon 501, adresse Ğ1 absente) |
| D12 | le manifeste confié la nuit était effacé 4 s plus tard par la republication suivante : pointeur sans blob | la génération qu'un gardien tient reste (au plus 8) jusqu'à son retrait |
| D13 | les couches Ẑen de l'ancienne station gardaient les comptes dérivés : double facture possible | elles suivent le départ décidé par ORIGIN (toutes les 5 min ; première facture 15 min après le démarrage) |
| D14 | un fichier rangé par le membre sous `/Partages/` ne partait pas en sauvegarde | seuls les partages reçus (`/Partages/De_<ami>/`) sont exclus |
| D15 | l'ancienne station rallumée remplaçait chez le gardien l'index par le sien | étiquette `home` ; le gardien écarte une station qui n'est plus le domicile du DID |

Le gardien garde aussi plusieurs **générations** d'index (3) et de manifeste, sans changer le format des paquets ni de
l'index.

## 12. Suite

- Constellation complète (`constellation`), puis les scénarios A à D au fil de P1.
- Renvoi par les amis des messages reçus avant la perte ; liens de partage rétablis ; scénario « gardien indisponible »
  (quorum avec plusieurs gardiens).
