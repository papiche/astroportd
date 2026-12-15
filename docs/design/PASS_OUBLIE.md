# PASS oublié : « scannez votre carte et appelez un ami »

> Document de conception. Statut : **fait en v3.10.0** (`src/private_backup/pass_reset.rs`, page `web/pass.html` + `web/pass.js`,
> alertes de `web/m-backup.js` et `web/m-home.js`). Reste : l'essai réel entre deux stations (§ 9).
> Le chantier voisin, le **coffre de la station** (TPM, révocation à distance), est **reporté** : `docs/design/COFFRE_STATION.md`.

## 1. Le problème

Avant la 3.10.0, un membre qui avait oublié son code PASS dépendait du Capitaine. Le Capitaine devait lui donner un jeton de
secours (cockpit *Débloquer*, *Ma station › Membres › Jeton*). C'était lent, et un Capitaine absent bloquait tout. Surtout, le
Capitaine pouvait à lui seul ouvrir n'importe quel compte de sa station.

Ce qu'on veut :

- le membre renouvelle son PASS **sans attendre le Capitaine** ;
- **aucune clé ne change** : clés Nostr, portefeuilles Ğ1, IPNS, SALT/PEPPER, amis, fichiers, trousseau uCloud et comptes des
  UPlanet dérivées restent les mêmes ;
- un voleur qui n'a que la carte imprimée, ou seulement l'accès à la boîte mail, n'ouvre rien ;
- aucune part de secours ne voyage.

## 2. Ce qu'on réutilise

Le secret d'un MULTIPASS (SALT, PEPPER) est déjà découpé en trois parts de Shamir, dont deux suffisent
(`astro_lifecycle::share`, `astro-share:v1|email|hex|formula|uplanet|index|data|crc`) :

| Part | Où | Rôle ici |
|---|---|---|
| P1 | carte imprimée chez le membre | **ce que le membre a** |
| P2 | `<comptes>/<email>/.ssss/2`, sur la station | ce que la station a déjà |
| P3 | chez les gardiens (accord de sauvegarde `backup_pacts` accepté + `kv SHARE_SENT`) | **qui peut se porter garant** ; la part ne bouge pas |

P1 + P2 redonnent le secret : la station sait donc, **à coup sûr**, que la carte présentée est celle du compte. Il manque une
preuve que **la personne** qui tient la carte est bien le membre : c'est le rôle du gardien, qui reconnaît sa voix au téléphone.
On reprend la messagerie NIP-59 de la sauvegarde privée (`t=astro-backup`, étiquette `op`) et la liste des gardiens, sans
passer par le protocole de restauration complète (`/restore`), qui sert quand la station a disparu.

## 3. Le parcours

```
membre (/pass)              station du membre                       validateur (gardien ou Capitaine)
   │ carte P1  ───────────▶ P1 + P2 → secret → clé publique == compte ?
   │ ◀── liste des validateurs (nom public, rôle, en ligne)
   │ « Demander — Léa » ──▶ demande (id aléatoire, 30 min) ─────────▶ alerte Moi › Sauvegarde + « Pour vous »
   │   (appelle Léa)                                                  « J'ai parlé à Léa et je l'ai reconnu(e) » ☑
   │                       ◀── pass-reset-approved (id, sans part) ── « Confirmer que c'est Léa »
   │ nouveau code ×2 ─────▶ confirmation valable 10 min, une seule fois
   │                        → .pass réécrit, token_epoch + 1, verrou levé, journal audit.pass_reset
   │ ◀── « C'est fait »     → titulaire et Capitaine prévenus ; autres validateurs prévenus que c'est fini
```

1. **Carte** : `POST /api/v1/pass-reset {op:"check", card}`. P1 doit être la part 1 d'un compte hébergé ici (`multipass` ou
   `captain`) avec la même adresse. La station lit P2, combine, et vérifie que `multipass::card_hex(secret, UPLANETNAME)`
   redonne la clé publique du compte. Le calcul (scrypt) tourne hors de la boucle asynchrone et la station n'en fait pas plus de
   20 par minute, pour qu'on ne puisse pas se servir de la page publique pour faire tourner le processeur. Si la même carte
   revient pendant une demande en cours, elle est reconnue à son empreinte, sans refaire le calcul.
2. **Validateurs** : les gardiens dont l'accord et la part P3 datent d'**avant** la demande, puis le Capitaine de la station
   (sauf s'il est lui-même le demandeur). La page ne montre que le nom public, le rôle et « vu récemment » (`guardian_presence`)
   ; chaque validateur y est désigné par un identifiant opaque `sha256("pass-validator", compte, clé)[..16]`, jamais par sa clé.
3. **Demande** : `{op:"ask", card, to}`. Ouvrir une demande consomme une des 3 demandes du jour. Si le validateur est sur la
   même station, la demande est rangée en base (`kv pass_reset_in`, `<validateur>:<compte>`) ; sinon, la clé NODE envoie un
   message `pass-reset-request` (étiquettes `owner`, `id`, `station`). Le titulaire est prévenu (« annulez : Moi › Sauvegarde »)
   et le Capitaine voit passer la demande dans son fil d'activité.
4. **Réponse** : le validateur répond par `POST /api/v1/backup/pass-reset {op:"answer", owner, accept}`, en session. Si la
   demande vient d'une autre station, sa clé envoie `pass-reset-approved` ou `pass-reset-denied` (étiquettes `owner`, `id`,
   contenu vide). La station du membre n'accepte la réponse que si elle porte le même `id`, si la demande n'a pas expiré, si
   l'expéditeur a bien été sollicité et s'il n'a pas déjà répondu.
5. **Nouveau code** : `{op:"set", card, pass}`. Le code fait 4 à 6 chiffres, sans chiffres tous identiques ni suite de +1 ou
   −1. Les écritures se font une à la fois (verrou `pass_gate`). Une même transaction :
   supprime la demande (si rien n'est supprimé, la confirmation a déjà servi), fait monter `token_epoch`, lève `pass_guard` et
   écrit `audit.pass_reset` (`hex`, validateurs, `id`). Puis `.pass` est réécrit (fichier temporaire 0600, `fsync`, `rename` sur
   la cible canonique : le lien des UPlanet dérivées, `hosting_payer::share_pass`, suit).

## 4. Qui peut confirmer

| Validateur | Admis |
|---|---|
| Capitaine de la station du membre | ✅ |
| Gardien qui détenait P3 **avant** la demande | ✅ |
| Ami réciproque sans accord de sauvegarde | ❌ |
| Ami ou gardien ajouté pendant la procédure | ❌ (`COALESCE(decided_at, asked_at) <= ouverture`) |
| Capitaine d'une autre station | ❌ |
| Le demandeur lui-même | ❌ |

**Capitaine titulaire** : il faut **deux gardiens distincts**, et il ne peut pas se confirmer lui-même. Un membre sans gardien
et sur une station sans Capitaine voit « Personne ne peut encore confirmer pour vous » ; il doit alors passer par la personne
qui l'a inscrit.

Côté gardien distant, la demande n'est acceptée que s'il détient bien la part de ce compte (`kv SHARE_HELD <moi>:<compte>`), et
au plus 3 fois par jour pour un même compte. Un gardien ne peut donc pas être harcelé de demandes.

## 5. Bornes

| Quoi | Valeur |
|---|---|
| Demande | 30 min (`PASS_REQUEST_SECS`) |
| Confirmation | 10 min, une seule fois (`PASS_APPROVAL_SECS`) |
| Demandes par compte | 3 par jour |
| Demandes reçues par un gardien pour un compte | 3 par jour |
| Vérifications complètes de carte | 20 par minute, toute la station |
| Corps de `/api/v1/pass-reset` | 2 Ko |
| Ménage | `kv` des quatre portées après 2 jours (`pass_gc`, boucle de la sauvegarde) |

Il n'y a **pas de délai de 24 h** : c'est la confirmation humaine qui protège, et le titulaire est prévenu tout de suite.

## 6. Menaces

| Attaque | Réponse |
|---|---|
| Carte P1 volée, seule | Il faut encore la confirmation d'un validateur qui **appelle** le membre. Le refus prévient le Capitaine (« usurpation ») et le titulaire. |
| Boîte mail volée | Ne sert à rien : ni lien, ni code par mail. |
| Gardien malveillant | Il ne reçoit aucune part et ne voit jamais le nouveau code. Il peut confirmer, mais sans la carte du membre, il ne peut pas demander. |
| Faux gardien ajouté par le voleur | Refusé : les gardiens doivent dater d'avant la demande. |
| Rejeu d'une confirmation | `id` aléatoire par demande ; confirmation consommée dans la transaction, donc une seule fois. |
| Réponse tardive ou d'une autre demande | Ignorée (date d'expiration, `id`, expéditeur sollicité, déjà répondu). |
| Faire tourner le processeur par la page publique | 20 vérifications complètes par minute ; corps borné à 2 Ko. |
| Fuite de la carte dans les journaux | P1 n'est jamais gardée ni journalisée : seule son empreinte `sha256("pass-card", P1)[..16]` sert. |
| Vol de session pendant la procédure | `token_epoch` monte : tous les anciens jetons du compte tombent. |

`token_epoch` ne revient **jamais** à 0, sinon un très ancien jeton pourrait redevenir valable.
`astro_dav::auth::bump_token_epoch` est la seule façon de le changer. Le même défaut existait dans la restauration
(`register::recover`) et y a été corrigé en même temps.

## 7. Messages entre stations

Tous partent en NIP-59 (`kind 1059`), étiquette `t=astro-backup`, dispatchés par `PrivateBackup::handle` :

| `op` | De → vers | Étiquettes | Contenu |
|---|---|---|---|
| `pass-reset-request` | NODE du membre → validateur | `owner`, `id`, `station` | vide |
| `pass-reset-cancelled` | NODE du membre → validateur | `owner`, `id` | vide |
| `pass-reset-approved` | validateur → NODE du membre | `owner`, `id` | vide |
| `pass-reset-denied` | validateur → NODE du membre | `owner`, `id` | vide |

« Terminé » (`completed`) ne voyage pas : la station du membre envoie `pass-reset-cancelled` aux validateurs qui n'ont pas
répondu, et prévient le titulaire et le Capitaine localement.

## 8. État local (`kv`)

| Portée | Clé | Valeur |
|---|---|---|
| `pass_reset` | compte | demande en cours (`id`, `at`, empreinte de carte, `need`, sollicités, confirmations, refus) |
| `pass_reset_in` | `<validateur>:<compte>` | demande à confirmer (`from`, `id`, `at`, `station`, `captain`) |
| `pass_reset_asks` | compte | dates des demandes ouvertes (débit sur 24 h) |
| `pass_reset_asked` | compte | dates des demandes reçues par un gardien (débit sur 24 h) |
| `pass_reset_apply` | compte | changement consommé mais pas terminé (`tmp`, `target`, identité `fid` du fichier préparé, `lost` si le code est perdu ; **jamais le PASS** ni son empreinte) : repris par `pass_gc`, trace d'un code perdu gardée 30 jours |

C'est de l'état local, sans projection Nostr : une demande perdue avec la base se refait.

## 9. Limites connues et corrections prévues

- **Comptes des UPlanet dérivées** — *corrigé (P0.1)* : après le changement, `pass_set` cherche dans les autres plans du
  processus (`hosting_payer::others`) les comptes dont le `.pass` est un lien vers le même fichier (`HEX` du dossier), et y fait
  monter la génération du jeton et lever le verrouillage (`close_sessions`). Un échec alerte le Capitaine.
- **Écriture de `.pass`** — *corrigé (P0.1)* : le nouveau code est écrit et synchronisé (`stage_pass`, `0600`) **avant** la
  transaction qui consomme la confirmation ; après, il ne reste qu'un `rename`. Si la confirmation a déjà servi, le fichier
  préparé est supprimé.
- **Reprise après interruption** — *corrigé (P0.1)* : SQLite et le système de fichiers n'ont pas de transaction commune. La
  transaction écrit donc aussi `kv(pass_reset_apply)` (chemins seulement). `pass_finish` met le code en place puis coupe les
  connexions dérivées, et n'efface l'entrée qu'une fois tout réussi ; sinon `pass_gc` réessaie à chaque passage, dès le
  démarrage. Un code préparé sans entrée (confirmation jamais consommée) est supprimé après 10 minutes. Un renommage qui
  échoue n'annonce jamais de succès.

  Tests : disque en lecture seule (ancien PASS gardé, confirmation intacte), deux demandes simultanées (une seule passe),
  reprise d'un changement interrompu, renommage impossible (entrée gardée), orphelins.
- **Code préparé disparu** — *corrigé* : il n'est plus pris pour « déjà en place ». L'entrée garde l'identité du fichier préparé
  (`périphérique:inode:date de modification:taille`, qu'un `rename` conserve ; ni le PASS ni une empreinte, qu'un code de 4 à
  6 chiffres rendrait inutile). Seul un `.pass` qui porte cette identité prouve l'installation. Sinon (préparé disparu ou
  remplacé, ancienne entrée sans identité) le code est **perdu** : l'ancien PASS reste valable, rien n'est annoncé à tort,
  l'entrée est gardée marquée `lost` (plus de nouvel essai), le Capitaine et le titulaire sont prévenus, et il faut une
  nouvelle confirmation. Limite : l'identité repose sur la date du noyau (quelques millisecondes) ; un fichier recréé dans le
  même instant avec le même inode et la même taille ne serait pas distingué. Solution transitoire, gardée ; à terme (relecture
  du 2026-12-15) : un identifiant de génération aléatoire associé au fichier PASS, indépendant du système de fichiers. Le
  pire moment d'interruption (entre la transaction et le `rename`) s'essaiera au laboratoire (`LAB_QEMU.md` § 5.2).
- **Recherche des comptes dérivés** — *corrigé* : `linked_accounts` rend une erreur dès que la recherche est incomplète (dossier
  ou entrée illisible, compte lié sans `HEX` valable, tâche interrompue) ; seul un plan sans dossier de comptes donne une
  liste vide légitime. `finish_derived` distingue *aucun compte* (`Ok(0)`), *coupés* (`Ok(n)`), *recherche incomplète* et
  *connexions non coupées* ; dans les deux derniers cas l'entrée reste et `pass_gc` réessaie. Les connexions dérivées sont
  coupées même quand le code est perdu. Test par injection : dossier illisible, `HEX` absent, base dérivée qui refuse
  d'écrire.
- **Carte perdue** : voir § 12.3.
- **Essai réel à faire** : membre sur alienware, gardien sur libra ou sagittarius. Essayer un refus, puis une confirmation,
  puis une annulation depuis une session encore ouverte.

## 10. Reporté : le coffre de la station

Le coffre (TPM, sauvegarde mutuelle des Capitaines Âstro, restauration sur une machine neuve, révocation et effacement à
distance) a été décidé le 2026-12-13 puis reporté : **`docs/design/COFFRE_STATION.md`**. Pendant la transition, alienware,
libra et sagittarius gardent leur fonctionnement actuel.

## 11. Tests

- Rust (`src/private_backup/pass_reset.rs`) : forme du code PASS ; parcours complet avec `.pass` lié d'une UPlanet dérivée
  (mode 0600, epoch + 1, verrou levé, rejeu refusé) ; seuls un gardien antérieur ou le Capitaine peuvent confirmer ; Capitaine
  titulaire = deux gardiens, jamais lui-même ; expiration, réponse tardive ou étrangère, annulation ; gardien sur une autre
  station, sans qu'aucune part ne voyage, et refus qui prévient le Capitaine.
- API : `crates/astro-ui/src/api/mod.rs` (opérations permises par route) ; instantané des niveaux d'accès
  `tests/fixtures/route_access.txt`.
- Navigateur : `tests/browser/smoke_pass.py` (ordinateur et 400 px) : page `/pass`, alertes du gardien et du titulaire.

## 12. Retrouver ses QR codes : chacun connaît son rôle *(demandé par Fred le 2026-12-14, à faire)*

« PASS oublié » repose sur des personnes : le membre avec sa carte, et le gardien qui confirme. Le jour où le membre a
besoin d'eux, chacun doit **savoir** quel est son rôle et **avoir** son QR code. On rend donc les QR codes faciles à
retrouver, et on demande à chacun de confirmer son rôle avant d'en avoir besoin.

### 12.1 Ce que la station a déjà

La station garde les trois parts dans `<compte>/.ssss/{1,2,3}`, en `0600` (`share::write_shares`).
`astroportd multipass card --part N` les réimprime. On peut donc réafficher un QR code sans aucun nouveau calcul, et sans
changer les parts : la carte déjà imprimée reste valable.

### 12.2 Qui revoit quoi

| Rôle | QR code | Où | Condition |
|---|---|---|---|
| Membre | sa carte **P1** | *Moi › Sauvegarde › Ma carte* | session ouverte **et** PASS retapé (`pass_guard`) |
| Gardien | la part **P3** de chaque ami qu'il garde | *Moi › Sauvegarde › Je garde* | session ouverte ; P3 reçue par NIP-59 (`SHARE_HELD`), jamais sur la station du membre |
| Capitaine | sa carte P1 ; liste des membres sans carte confirmée | *Ma station › Sauvegardes* | ne voit jamais la P1 d'un membre à l'écran ; réimpression papier seulement, comme aujourd'hui |

Afficher P1 ne suffit pas à changer le PASS. Il faut aussi P2, qui reste sur la station, et la confirmation d'un gardien.
Quelqu'un qui a volé une session ouverte gagne donc peu à voir P1, et le PASS retapé lui ferme cette porte.

### 12.3 Confirmer son rôle

- **Membre, « J'ai ma carte » :** il scanne sa carte imprimée. La station vérifie qu'elle correspond à `.ssss/1`, sans
  journaliser P1, et note la date (`card_seen` dans `kv`, *proposé*). Le rappel revient tous les 6 mois. Sans carte confirmée,
  la page `/pass` prévient : « Vous n'avez jamais confirmé votre carte : votre Capitaine peut la réimprimer. »
- **Gardien, « Je sais que je garde la part de X » :** il voit le QR code P3 et la consigne : « Si X vous appelle pour son
  PASS, vérifiez sa voix avant de confirmer. » Il coche, et un accusé `share-ack` (*proposé*, NIP-59, `t=astro-backup`)
  part vers la station du membre.
- **Seuls les gardiens qui ont confirmé** apparaissent dans la liste des validateurs de `/pass`. Le Capitaine reste toujours
  proposé, sauf pour lui-même.
- **Carte perdue :** P2 (station) + P3 (gardien qui a confirmé) suffisent à reconstituer le secret. Deux cas :
  - *carte abîmée ou égarée chez soi* : réimprimer la même P1 depuis `.ssss/1`, après confirmation d'un gardien, avec la
    même règle que le PASS (§ 4) ;
  - *carte volée* : redécouper le secret en **trois nouvelles parts** (`share::split_card`). L'ancienne carte et l'ancienne
    P3 ne valent plus rien. Le gardien reçoit la nouvelle P3, et doit confirmer de nouveau son rôle.

### 12.4 Tests à écrire

- Rust :
  - le scan d'une carte d'un autre compte est refusé ;
  - P1 n'apparaît jamais dans le journal ;
  - un gardien sans `share-ack` n'est pas proposé ;
  - après un redécoupage, l'ancienne P1 est refusée par `/pass`.
- Navigateur (ordinateur et 400 px) :
  - *Ma carte* demande le PASS avant d'afficher le QR code ;
  - *Je garde* liste les amis et envoie l'accusé ;
  - `/pass` n'affiche que les gardiens qui ont confirmé.


## 13. État de la transition P0

Sur Linux, la génération aléatoire du fichier PASS est un attribut étendu de 16 octets. Un volume incompatible refuse la préparation avant consommation de la demande. Les transactions antérieures sans attribut conservent leur contrôle historique. Le test pass_set_interrupted_after_real_commit_recovers_once interrompt la fonction après la transaction SQLite et vérifie deux reprises. La coupure physique reste à tester.

Le titulaire connecté redemande sa P1 avec son PASS. Le QR disparaît au bout d'une minute. Le contrôle de la carte papier accepte une ligne ou une photo décodée sur place. La page `/pass` filme la carte. Toutes deux passent par le lecteur partagé `scan-cam.js` (BarcodeDetector, sinon jsQR) : Firefox, Safari et Chrome sous Linux lisent aussi la carte. Hors https, le bouton dit pourquoi la caméra ne s'ouvre pas (`smoke_pass.py`, caméra simulée sans BarcodeDetector). Seule la date de confirmation est utile au rappel. L'API du titulaire ne reçoit aucun identifiant de compte à choisir.

Avant déploiement, inviter les gardiens à ouvrir la part P3 et confirmer leur rôle. Un accusé automatique ne suffit plus. Le rôle est lié à l'empreinte de la part envoyée et à la date du pacte. Un Capitaine doit disposer de deux gardiens confirmés pour son propre secours. Les anciennes stations doivent être mises à jour pour transmettre ce choix. Le remplacement des parts en cas de vol et la réimpression déléguée restent à valider séparément.
