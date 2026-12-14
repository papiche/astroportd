# Coffre de la station : TPM, sauvegarde mutuelle, restauration et révocation

> Document de conception. Statut : **décidé le 2026-12-13, non implémenté, reporté**. On a commencé par le parcours
> « PASS oublié » (`docs/design/PASS_OUBLIE.md`, fait en v3.10.0), qui ne dépend pas du TPM.
> Pendant la transition, **alienware, libra et sagittarius** (ORIGIN + Â) gardent leur fonctionnement actuel. Les règles
> d'éligibilité matérielle seront codées et activées plus tard.
>
> Les noms de modules, de commandes et de champs **nouveaux** sont marqués *(proposé)* ; les autres existent dans le code
> (v3.12.0).

> **Mon ordinateur peut disparaître. Mon identité et mes relations me permettent de reconstruire mon Astroport.**
> La machine assure son autonomie, la constellation sa résilience, le Capitaine garde son identité.

---

## 1. Décisions de Fred

1. **Fin de la compatibilité Astroport.ONE.** Les secrets de `~/.zen/game` et `~/.zen/astroportd` peuvent quitter le clair. Les
   scripts bash qui les lisent directement cesseront de fonctionner.
2. **But** : simplifier l'administration des Capitaines, et résister à la panne, au vol du disque, au vol de la machine et à la
   compromission. Il faut pouvoir **effacer à distance l'ancienne machine, à son réveil**.
3. **Une machine sans TPM 2.0 reste sur ORIGIN.** Âstro et toute UPlanet Ẑen exigent le TPM. Le contrôle a lieu à `init`, au
   démarrage de `serve` et à l'ajout d'une UPlanet (y compris en mode `planes`). Une station privée n'est **jamais rétrogradée
   en silence** vers ORIGIN si son TPM devient indisponible : elle refuse de démarrer la couche et dit pourquoi.
4. **Démarrage sans mot de passe**, sans matériel externe (pas de YubiKey), sans Internet.
5. **Restaurer la station ailleurs**, et d'abord le MULTIPASS du Capitaine, pour qu'il puisse recontacter ses amis avant que
   tout soit revenu.
6. **La sauvegarde mutuelle est réservée aux Capitaines Âstro** (`coop_config::is_astro` + rôle de Capitaine). « En devenant
   Capitaine Âstro, vous protégez votre station et participez à la protection des autres » : Âstro devient une **mutuelle de
   résilience** (Guadeloupe, Dominique).
7. **Les membres hébergés restent souverains** : leurs secrets ne sont pas dans la sauvegarde du Capitaine (§ 7.3).

| Fonctionnalité | ORIGIN | Âstro | Autres UPlanet Ẑen |
|---|---|---|---|
| Machine sans TPM | ✅ | ❌ | ❌ |
| Machine avec TPM 2.0 | ✅ | ✅ | ✅ |
| Chiffrement local automatique | si TPM | obligatoire | obligatoire |
| Démarrage sans mot de passe | ✅ | ✅ | ✅ |
| Sauvegarde personnelle MULTIPASS (P1/P2/P3) | ✅ | ✅ | ✅ |
| Sauvegarde distribuée du Capitaine | ❌ | ✅ | par le Capitaine Âstro |
| Restauration sur une nouvelle machine | personnelle | complète | par le Capitaine |
| Révocation distante | si TPM | obligatoire | obligatoire |
| Compatibilité Astroport.ONE | ❌ | ❌ | ❌ |

## 2. Ce qu'il faut protéger (état actuel)

| Où | Quoi | État |
|---|---|---|
| `~/.zen/game` | `secret.june`, `secret.nostr`, `secret.NODE.dunikey` (NODE) | clair, `0600` |
| `~/.zen/game/nostr/<email>/` | `.secret.nostr`, `.secret.dunikey`, `.pass`, `.ssss/{1,2,3}` de chaque compte hébergé | clair, `0600` |
| `~/.zen/astroportd` | `swarm.key` (secret commun de toute une UPlanet), `station.conf` | clair, `0600` |
| `uplanet.db` | **`ucloud_keyring.key_hex`** : les clés des fichiers uCloud | **en clair dans la base** (`astro-dav::manifest`) |
| Environnement | `ASTRO_STATION_SECRET`, `ASTRO_P2P_SEED` (surcharges facultatives) | lisibles par tout processus du même utilisateur |

`key_hex` en clair dans la base a été relevé pendant la discussion : la proposition initiale ne le voyait pas. Une copie de
`uplanet.db` suffit aujourd'hui à déchiffrer tout uCloud.

## 3. Ce que le TPM protège, et ce qu'il ne protège pas

| Événement | Avec le coffre |
|---|---|
| Coupure électrique, perte d'Internet | redémarrage seul, sans mot de passe ni réseau |
| Disque retiré ou copié sur une autre machine | **illisible** (test B) |
| Sauvegarde distribuée qui fuit | illisible sans la clé de récupération |
| Carte mère ou TPM HS | récupération par P1 + P3, indépendante du matériel |
| Disque détruit | sauvegarde distribuée + P1 + P3 |
| **Machine entière volée** | elle démarre et ouvre son propre coffre : seuls la **révocation** et la **succession des clés** protègent (§ 8, § 9) |
| Processus compromis sous le même utilisateur | **non protégé** : il lit ce que le démon lit |

Il faut le dire honnêtement au Capitaine. Sans Secure Boot, un voleur peut démarrer un autre système sur le même TPM et
desceller le coffre. Lier le scellement à **PCR 7** n'a de sens qu'avec Secure Boot actif : `doctor` et l'écran le
**conseillent**, sans l'exiger.

## 4. Éligibilité : le parc actuel (diagnostics du 2026-12-13)

| Machine | TPM 2.0 | Secure Boot | systemd | Verdict |
|---|---|---|---|---|
| **sagittarius** | ✅ `/dev/tpmrm0` | désactivé | 255 | éligible ; manquent les bibliothèques TSS2 (`-libraries`) |
| **nexus** | ✅ `/dev/tpmrm0` | désactivé | 255 | éligible ; mêmes bibliothèques manquantes |
| **alienware** | ❌ (`-firmware`, « No TPM chip found ») | ? (`mokutil` absent) | 252 | ORIGIN seulement, **sauf** TPM du processeur à activer dans le BIOS |
| **libra** | ❌ | ? | 249, **sans `systemd-creds`** | ORIGIN seulement ; il faudrait un TPM (BIOS) **et** Ubuntu 24.04 (systemd ≥ 250) |

- `tpm2-tools` amène les bibliothèques `libtss2-*` que `systemd-creds` charge pour chiffrer.
- L'utilisateur du démon doit être dans le groupe `tss` pour utiliser `/dev/tpmrm0`.
- Les portables Alienware ont presque toujours un TPM intégré au processeur (Intel PTT, AMD fTPM), souvent désactivé dans le
  BIOS : à vérifier avant de classer alienware en ORIGIN.
- **Transition proposée** : une version où `doctor` et l'écran **avertissent**, puis le blocage. Avant de bloquer, il faut
  activer le TPM ou déplacer les couches Âstro/Ẑen d'alienware et de libra vers sagittarius ou nexus.

Ce que l'installation dit au Capitaine, sans parler de PCR, de HKDF ni de formats :

> 🟢 Votre machine dispose d'un TPM 2.0. Vos identités seront automatiquement protégées. Vous pouvez rejoindre la constellation
> Âstro et bénéficier de la sauvegarde mutuelle.

> 🟠 Cette machine ne dispose pas d'un TPM 2.0 opérationnel. Vous pouvez utiliser UPlanet ORIGIN. La participation aux
> constellations privées nécessite une protection matérielle compatible.

## 5. Des clés séparées dès le départ

C'est le point de conception le plus important. L'effacement de l'ancienne installation ne doit rendre inutilisable ni la
sauvegarde distribuée ni la nouvelle installation.

| Clé | Rôle | Où elle vit | Quand elle change |
|---|---|---|---|
| Clé maîtresse locale (32 octets) | chiffre les secrets de **cette** installation | scellée par le TPM (`systemd-creds`, PCR 7) | à chaque installation |
| Copie de secours de la clé maîtresse | rattraper une panne du TPM sans revenir au clair | sur le disque, chiffrée par la clé de récupération | à chaque installation |
| Clé de sauvegarde | chiffre le paquet distribué | dérivée de la clé de récupération | avec elle |
| Clé de récupération | restaurer sans le TPM | Shamir 2 sur 3 : P1 carte / P2 scellée par le TPM / P3 chez les Capitaines amis | après un vol |
| **Autorité de révocation R** | signer les décisions exceptionnelles | **jamais sur la station** : P1 + deux parts chez deux gardiens distincts | après usage |
| Clé MULTIPASS du Capitaine | identité personnelle | coffre local + paquet | succession après un vol |
| Clé NODE | identité de la station | coffre local + paquet | succession après un vol |
| Identifiant d'installation + génération *(proposé)* | distinguer une machine d'une autre | en clair, publiés dans la balise 30850 | nouvel identifiant à chaque installation ; génération + 1 à chaque restauration |

La clé de récupération Âstro est **propre à la station**, distincte des secrets personnels du Capitaine. Les copies de P3 chez
plusieurs gardiens sont des copies d'**une même** part : réunies, elles ne reconstituent jamais le secret seules.

## 6. Le coffre local *(proposé : `vault.rs`, `tpm.rs`)*

- **Pas de LUKS.** LUKS demande root, un volume ou un fichier monté en boucle, et casse les installations en utilisateur. La
  clé maîtresse est scellée par `systemd-creds encrypt --with-key=tpm2` et remise au démon par `LoadCredentialEncrypted=`,
  dans un dossier en mémoire propre au service. **Aucune dépendance TPM dans le code Rust.** Le chiffrement du disque entier
  reste un conseil à l'installation du système.
- **PCR 7 seulement** (état du Secure Boot), ou aucun PCR. Lier aux PCR 0 à 4 bloquerait le démarrage à chaque mise à jour du
  firmware ou du noyau : une station sans surveillance en Guadeloupe ne redémarrerait plus.
- La clé maîtresse chiffre les fichiers `.secret.*`, les graines du NODE, les `swarm.key`, et la colonne
  `ucloud_keyring.key_hex`.
- **Migration en deux temps.** Les secrets sont chiffrés, puis relus et comparés. Le fichier en clair ne part à la corbeille
  qu'après cette vérification. Un ancien trousseau n'est jamais effacé avant qu'une restauration complète ait été validée.
- **Jamais d'identité neuve en silence** : `init` refuse de créer une nouvelle identité si un coffre existe mais ne s'ouvre pas.
- **Pas de retour au clair** si le TPM tombe en panne : la copie de secours (P1 + P3) prend le relais.
- **Hygiène (P0, pour toutes les stations)** :
  - `doctor` dresse la liste exhaustive des secrets et vérifie `0600`/`0700` et leur propriétaire ;
  - service systemd durci (`LimitCORE=0`, `NoNewPrivileges`, `ProtectSystem`) ;
  - plus aucun secret dans l'environnement ;
  - secrets effacés de la mémoire après usage (`zeroize`) ;
  - suppression de ce qui n'existait que pour Astroport.ONE, fichier par fichier.

Commandes *(proposé)* : `astroportd vault init | status | backup | verify | guardians | restore | migrate`.

## 7. Sauvegarde distribuée (Capitaines Âstro)

### 7.1 Une sauvegarde petite, pas une archive

Presque tout se recalcule à partir de quelques graines :
- les MULTIPASS depuis SALT/PEPPER ;
- `node_secret` est la clé Nostr ; la Ğ1 du NODE vient de `p2p_seed` ;
- les clés uCloud reviennent par `replay --secrets`.

Le paquet *(proposé)* ne contient donc que les graines : `secret.june`, les graines du NODE, les `swarm.key`, `station.conf`,
le MULTIPASS du Capitaine, les paramètres de dérivation et le manifeste des sauvegardes. Il pèse quelques kilo-octets.

| Élément | Dans le paquet |
|---|---|
| Identité NODE, identité Nostr de la station | ✅ |
| MULTIPASS du Capitaine | ✅ |
| Secrets des UPlanet (`swarm.key`), paramètres de dérivation | ✅ |
| Configuration de la station, manifeste des sauvegardes | ✅ |
| Références aux membres hébergés (§ 7.3) | ✅ (chiffrées) |
| **Secrets des membres hébergés** | ❌ |
| Modèles d'IA, caches reconstructibles | ❌ |
| Blobs déjà sauvegardés par `private_backup` | références seulement |
| P1 du Capitaine, P2 locale, secrets internes du TPM | ❌ |

### 7.2 Envoi

- À **20h12** (horloge solaire), seulement si l'empreinte du paquet a changé, plus après chaque modification importante du
  trousseau.
- Étapes :
  1. chiffrer le paquet avec la clé de sauvegarde ;
  2. le signer ;
  3. l'envoyer aux Capitaines amis par le transport de `private_backup` (NIP-59, `t=astro-backup`) ;
  4. recueillir les accusés ;
  5. vérifier la redondance (`guardians.rs`) ;
  6. alerter le Capitaine si elle devient insuffisante.
- Aucune dépendance circulaire : la récupération ne doit jamais avoir besoin d'un secret contenu dans le coffre pour joindre le
  réseau de secours.

### 7.3 Les membres hébergés

Le paquet permet de **retrouver** les anciens membres sans contenir leurs secrets :
- clés publiques ;
- relations d'hébergement ;
- références de récupération autorisées ;
- dernière génération de station connue.

Chaque membre garde ses propres P1/P2/P3 et reste maître de sa restauration. Il peut revenir chez son ancien Capitaine, rester
sur une autre station, ou devenir Capitaine. La restauration de l'infrastructure ne transfère **jamais** automatiquement
l'autorité sur les comptes personnels. Les regrouper chez un tiers concentrerait le risque.

## 8. Restauration sur une machine neuve, et continuité sociale

```
nouvelle machine → installer astroportd → restaurer le MULTIPASS du Capitaine (P1 + P3, /restore existant)
   → retrouver ses amis et gardiens → leur écrire          (avant même la suite)
   → restaurer le trousseau Âstro (vault restore) → sceller dans le nouveau TPM → reprendre les services
   → inviter les anciens membres ;  et, si besoin : signaler le vol de l'ancienne station
```

- On réutilise l'existant :
  - le secours par les gardiens (`private_backup` : `rescue_ask`, `rescue_answer`) ;
  - la restauration du MULTIPASS (`register::recover`) ;
  - l'annonce de la nouvelle Home et le déménagement (`moved_away`).

  Il faut les étendre au **retour d'un Capitaine**.
- La règle actuelle est conservée : un message de déménagement ne démet jamais automatiquement un Capitaine de son rôle.
- La restauration donne une **génération + 1** et un **nouvel identifiant d'installation**. Une décision visant l'ancienne
  machine ne peut donc pas toucher la nouvelle.
- `vault verify` *(proposé)* : restauration à blanc dans un dossier temporaire, puis comparaison des clés publiques. Une
  restauration à blanc ne déclenche jamais de révocation.

Écran après récupération *(proposé)* :

> 🟢 **Bonjour Fred, vous êtes de retour !** Votre MULTIPASS a été restauré. Vous pouvez désormais contacter vos amis et
> reprendre possession de votre Astroport.
> Retrouver mes amis · Prévenir mes contacts · Restaurer mon Astroport · Signaler le vol de mon ancienne station · Vérifier
> mes sauvegardes

Message proposé aux amis : modifiable, envoyé après confirmation du Capitaine par la messagerie chiffrée. En cas de vol, il
précise aussi de ne plus faire confiance aux anciennes coordonnées de la station.

## 9. Perte, vol, compromission

### 9.1 Cinq situations

| Situation | Réponse |
|---|---|
| Disque défaillant | restauration depuis les sauvegardes |
| Carte mère ou TPM défaillant | récupération indépendante du matériel (P1 + P3) |
| Disque volé | secrets illisibles sans le TPM d'origine |
| Machine entière volée | révocation, quarantaine, effacement cryptographique, **et succession des clés** |
| Station compromise | révocation, rotation des secrets exposés, reconstruction propre |

### 9.2 Trois gestes *(proposé : Moi › Ma station › Signaler une perte ou un vol)*

- 🟡 **Suspendre ma station.** Réversible. Les pairs informés suspendent les services sensibles, les opérations financières
  automatiques et les nouvelles inscriptions. Les sauvegardes sont gardées.
- 🔴 **Déclarer ma station volée.** Le Capitaine publie une déclaration authentifiée qui révoque l'autorité de l'ancienne
  machine. Les Capitaines et les membres concernés sont prévenus, les nouvelles autorisations sont bloquées, et le
  remplacement des secrets exposés est lancé.
- ⚫ **Demander l'effacement cryptographique.** Le Capitaine confirme explicitement, et l'autorité de récupération est
  vérifiée à part. On vérifie aussi qu'une sauvegarde récupérable existe. L'ordre vise **une** installation précise : quand
  elle le reçoit et le valide, elle supprime ses moyens d'accès au coffre. L'effacement ne touche **que** les données
  cryptographiques d'astroportd, jamais les fichiers personnels ni le système. La liste est finie et testable : clé scellée,
  copie de secours, puis secrets chiffrés.

### 9.3 Autorité de révocation R

- R est créée à l'initialisation du coffre et découpée en 2 parts sur 3 : la carte P1 et **deux parts chez deux gardiens
  différents**. Aucune part n'est sur la station.
- La clé publique de R est publiée **dès l'initialisation**, dans la balise de la station signée par le NODE. À ce moment-là,
  cette clé est encore de confiance.
- Une décision n'est acceptée que si elle est **signée par R et attestée par au moins deux gardiens désignés avant les faits**.
  Elle vise un triplet précis (NODE, identifiant d'installation, génération).

Règles contre l'abus :
- aucun Capitaine tiers ne peut effacer seul une station ;
- la `swarm.key` ne donne aucune autorité de révocation ;
- une signature NODE seule ne suffit pas, ni une signature MULTIPASS, peut-être volée elle aussi ;
- une absence de connexion ne déclenche **jamais** d'effacement ;
- une décision ancienne ne s'applique jamais à une installation plus récente.

### 9.4 Réveil de l'ancienne station

Au démarrage, à la sortie de veille et au retour du réseau, la station vérifie son statut auprès de la constellation. Si une
décision authentifiée la vise, elle la vérifie, entre en quarantaine, applique l'effacement autorisé, et envoie un accusé si
elle le peut. L'écran montre l'état honnêtement :

`révocation publiée` → `confirmée par les pairs` → `effacement demandé` → `ancienne station injoignable` →
`effacement déclaré exécuté` | `effacement non vérifiable`.

Un accusé venant d'une machine compromise n'est pas une preuve d'effacement.

### 9.5 Limites, relevées pendant la discussion

1. **Après un vol, le MULTIPASS restauré est déjà connu du voleur.** Il avait aussi la clé NODE, la `swarm.key` et les
   portefeuilles Ğ1. Pour une panne, on restaure la même identité. Pour un vol, il faut une **succession** :
   - nouvelles clés MULTIPASS et NODE ;
   - un événement « X succède à Y », attesté par R et par les gardiens ;
   - les clients et les stations des amis suivent cette succession.

   Le geste le plus urgent est de **vider les portefeuilles Ğ1 vers les nouvelles clés**, avant que le voleur ne le fasse.
2. **Le voleur a aussi les secrets des membres hébergés** (`.secret.*`, P2). La déclaration de vol doit prévenir chaque
   membre que sa clé est exposée et lui proposer de la renouveler.
3. **L'effacement à distance ne protège pas d'un voleur qui copie le disque avant de rallumer la machine.** Avec le même TPM,
   cette copie se déchiffre. L'effacement reste utile contre un vol ordinaire, mais la vraie protection est la succession des
   clés (points 1 et 2).
4. **La `swarm.key` est commune à toute une UPlanet** : son vol l'expose pour tous. Il faut un protocole collectif de
   changement de clé. C'est un chantier à part.

## 10. Ordre des travaux

| Priorité | Chantier |
|---|---|
| **P0.1** | Détection TPM et éligibilité *(proposé : `tpm.rs`, `systemd-creds has-tpm2`, état du Secure Boot)* : tableau du § 1 appliqué à `init`, `serve`, ajout d'UPlanet ; messages 🟢/🟠 ; tableau du § 4 dans `doctor` |
| **P0.2** | Inventaire et durcissement (§ 6, hygiène), fin des fichiers propres à Astroport.ONE |
| **P0.3** | Identifiant d'installation et génération dans la balise : préalable à toute révocation |
| **P0.4** | Coffre local, migration réversible, redémarrage autonome (montré à Fred avant activation sur une vraie station) |
| **P1** | Paquet de graines + Shamir + envoi à 20h12 → `vault restore` sur machine vierge → écran « vous êtes de retour » et message aux amis → suspension et révocation (R + gardiens) vérifiées au démarrage, à la sortie de veille et au retour du réseau |
| **P2** | Effacement sur ordre ; succession des identités et des portefeuilles ; renouvellement des clés des membres ; rotation collective de la `swarm.key` ; exercices automatiques de restauration ; écran *Sécurité* |

Écran *(proposé : Moi › Ma station › Sécurité)* : TPM, démarrage sécurisé, coffre local, carte P1 confirmée, Capitaines
dépositaires, copies chez les gardiens, dernière sauvegarde, dernier test de restauration, disponibilité estimée. Trois
boutons : *Sauvegarder maintenant*, *Vérifier ma capacité de restauration*, *Restaurer ma station*.

## 11. Démonstrations attendues avant validation

Sur des machines virtuelles QEMU avec un TPM émulé (`swtpm`), mises en place **dès P0** : sans elles, rien de cela ne se teste.

- **A — Panne matérielle** : détruire l'environnement d'origine et restaurer l'Astroport sur une autre machine grâce aux
  gardiens.
- **B — Vol du disque** : copier le disque sur une autre machine ; les secrets protégés restent illisibles.
- **C — Vol de la machine** : déclarer l'ancienne station volée depuis une nouvelle installation, faire confirmer la
  révocation, réveiller l'ancienne dans un réseau isolé, vérifier la quarantaine et l'effacement.
- **D — Continuité sociale** : restaurer le MULTIPASS du Capitaine sur une machine vierge, retrouver ses contacts et écrire à
  un ami **avant** la restauration complète des services. Pour une panne, avec la même identité ; pour un vol, avec la
  nouvelle identité issue de la succession.

## 12. Questions ouvertes

- alienware : y a-t-il un TPM du processeur à activer dans le BIOS ?
- libra : TPM disponible dans le BIOS, et passage à Ubuntu 24.04 ?
- Durée de la période d'avertissement avant le blocage des couches Âstro/Ẑen sans TPM.
- Capitaine sans assez de gardiens pour R : quelle « procédure de secours hors ligne préparée à l'avance » ?
- Forme exacte de l'événement de succession, et comment les clients des amis le suivent.

## 13. Lien avec « PASS oublié »

« PASS oublié » (v3.10.0) a introduit la **récupération sociale** : P1 + P2 sur la station, plus la confirmation d'un gardien
désigné ou du Capitaine, sans qu'aucune part voyage. Le coffre n'y change rien : P2 sera chiffrée sur le disque, mais la
station la déchiffre seule. Les mêmes principes serviront à R : des validateurs désignés avant les faits, des décisions liées
à un identifiant, une durée limitée et un usage unique.

| Opération | Parts | Confirmation |
|---|---|---|
| PASS oublié | P1 + P2 | gardien ou Capitaine (deux gardiens pour un Capitaine) — **fait** |
| Station détruite, déménagement | P1 + P3 | gardien — **fait** (`/restore`) |
| Carte P1 perdue | procédure renforcée | Capitaine (réimpression), à préciser |
| Station du Capitaine détruite | clé de récupération P1 + P3 | Capitaines amis — **à faire** (§ 7, § 8) |
| Station volée | succession | R + gardiens — **à faire** (§ 9) |
