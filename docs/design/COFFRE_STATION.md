# Coffre de la station : TPM, sauvegarde mutuelle, restauration et révocation

> Document de conception. Statut : **décidé le 2026-12-13, non implémenté, reporté**. On a commencé par le parcours
> « PASS oublié » (`docs/design/PASS_OUBLIE.md`, fait en v3.10.0), qui ne dépend pas du TPM.
> Pendant la transition, **alienware, libra et sagittarius** (ORIGIN + Â) gardent leur fonctionnement actuel. Les règles
> d'éligibilité matérielle seront codées et activées plus tard.
>
> Les noms de modules, de commandes et de champs **nouveaux** sont marqués *(proposé)* ; les autres existent dans le code
> (v3.12.0).

> **Règle d'or : le logiciel démarre toujours. Les secrets ne s'ouvrent que si leurs conditions de sécurité sont
> remplies.** Voir § 15.1 (quatre états de la station) et la liste des travaux au § 15.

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
| **Autorité personnelle A** | suspendre, et avec Q révoquer ou effacer (§ 9.3) | **hors station** : créée et gardée par le Capitaine, jamais découpée ; seule son empreinte est publiée | perte : à spécifier (§ 12) |
| **Quorum des gardiens Q** | validation collective des décisions irréversibles | 2 signatures sur 3 gardiens, **chacun avec sa propre clé** ; aucun ne détient de part de A | quand un gardien change |
| **Secret de succession S** | activer la clé suivante après un vol (§ 14.2) | **hors station**, chez son propriétaire seulement ; la station ne connaît que l'engagement | à chaque succession |
| Clé MULTIPASS du Capitaine | identité personnelle | coffre local + paquet | succession après un vol |
| Clé NODE | identité de la station | coffre local + paquet | succession après un vol |
| Identifiant d'installation + génération *(proposé)* | distinguer une machine d'une autre | en clair, publiés dans la balise 30850 | nouvel identifiant à chaque installation ; génération + 1 à chaque restauration |

La clé de récupération Âstro est **propre à la station**, distincte des secrets personnels du Capitaine. Les copies de P3 chez
plusieurs gardiens sont des copies d'**une même** part : réunies, elles ne reconstituent jamais le secret seules.

## 6. Le coffre local *(proposé : `vault.rs`, `tpm.rs`)*

- **Pas de LUKS.** LUKS demande root, un volume ou un fichier monté en boucle, et casse les installations en utilisateur. La
  clé maîtresse est scellée par `systemd-creds encrypt --with-key=tpm2` et remise au démon par `LoadCredentialEncrypted=`,
  dans un dossier en mémoire propre au service. Pas de dépendance TPM dans le code Rust pour le coffre local ; `tss-esapi`
  n'arrive qu'avec le bail expérimental (§ 14.1). Le chiffrement du disque entier
  reste un conseil à l'installation du système.
- **PCR 7 seulement** (état du Secure Boot), ou aucun PCR. Lier aux PCR 0 à 4 bloquerait le démarrage à chaque mise à jour du
  firmware ou du noyau : une station sans surveillance en Guadeloupe ne redémarrerait plus.
- La clé maîtresse chiffre les fichiers `.secret.*`, les graines du NODE, les `swarm.key`, et la colonne
  `ucloud_keyring.key_hex`.
- **Migration en deux temps.** Les secrets sont chiffrés, puis relus et comparés. Le fichier en clair n'est supprimé
  qu'après cette vérification, **jamais déplacé dans une corbeille** (une corbeille est une copie en clair de plus). Un ancien
  trousseau n'est jamais supprimé avant qu'une restauration complète ait été validée.
- **À vérifier sur systemd 255** (sagittarius et nexus, Ubuntu 24.04 ; alienware est en 252 et libra en 249, voir § 4) :
  `systemd-creds --user` n'existe qu'à partir de systemd 256, et astroportd tourne en **service utilisateur**. La remise de la clé scellée au service utilisateur (accès à
  `/dev/tpmrm0`, groupe `tss`, `LoadCredentialEncrypted=` côté utilisateur) doit être essayée sur le banc d'essai avant
  d'être retenue. Sinon : petite unité système qui descelle et remet la clé par un socket au service utilisateur.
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

### 9.3 Autorité de révocation *(corrigé le 2026-12-14 après relecture)*

La première version découpait R en 2 parts sur 3 (carte du Capitaine + deux gardiens). **Défaut :** les deux gardiens
pouvaient reconstituer R ensemble **et** fournir eux-mêmes les deux attestations : le Capitaine perdait le contrôle de sa
propre station. Version corrigée : deux autorités **séparées**, qui doivent être réunies.

- **Autorité personnelle du Capitaine (A)** : une clé à lui, créée à l'initialisation du coffre **hors de la station**
  (dans son navigateur ou son téléphone), imprimée sur sa carte de secours. Seule son empreinte est sur la station. Elle n'est
  **jamais** découpée entre gardiens.
- **Quorum des gardiens (Q)** : chaque gardien signe avec **sa propre** clé. Il faut 2 gardiens sur 3, désignés avant les faits.
  Aucun gardien ne détient de part de A.
- Les clés publiques de A et des gardiens sont publiées **dès l'initialisation**, dans la balise signée par le NODE, tant que
  la station est de confiance, et conservées par des témoins (§ 14.2).

| Décision | Autorisation |
|---|---|
| PASS oublié d'un membre | P1 + P2 + Capitaine ou un gardien (fait, `PASS_OUBLIE.md`) |
| PASS oublié du Capitaine | P1 + P2 + deux gardiens |
| Suspension temporaire (réversible) | A seule |
| Succession (nouvelles clés) | engagement préalable vérifiable (§ 14.2), sans quorum |
| Révocation définitive | A **et** Q |
| Effacement cryptographique | A **et** Q, plus une confirmation explicite et une sauvegarde récupérable vérifiée |

Récupération, succession et révocation utilisent des autorisations **distinctes** : la clé de récupération (P1 + P3) ne
révoque rien, et A ne restaure rien. Perte de A : à spécifier (§ 12), sans jamais la remplacer par les seuls gardiens.
Toute décision vise un triplet précis (NODE, identifiant d'installation, génération).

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
   - un événement « X succède à Y », prouvé par l'engagement préalable (§ 14.2, qui remplace cette idée) ;
   - les clients et les stations des amis suivent cette succession.

   Le geste le plus urgent est de **vider les portefeuilles Ğ1 vers les nouvelles clés**, avant que le voleur ne le fasse.
2. **Le voleur a aussi les secrets des membres hébergés** (`.secret.*`, P2). La déclaration de vol doit prévenir chaque
   membre que sa clé est exposée et lui proposer de la renouveler.
3. **L'effacement à distance ne protège pas d'un voleur qui copie le disque avant de rallumer la machine.** Avec le même TPM,
   cette copie se déchiffre. L'effacement reste utile contre un vol ordinaire, mais la vraie protection est la succession des
   clés (points 1 et 2).
4. **La `swarm.key` est commune à toute une UPlanet** : son vol l'expose pour tous (voir § 14 pour les réponses retenues). Il faut un protocole collectif de
   changement de clé. C'est un chantier à part.

## 10. Ordre des travaux (première version, remplacée par le § 15)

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

Sur des machines virtuelles QEMU avec un TPM émulé (`swtpm`), mises en place **dès P0** : sans elles, rien de cela ne se teste. Le laboratoire est décrit dans `LAB_QEMU.md` ; ses commandes `clone-disk`, `replace-tpm`, `snap`/`revert` préparent B, A et C.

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
- Capitaine sans assez de gardiens pour Q : quelle « procédure de secours hors ligne préparée à l'avance » ?
- **Capitaine isolé qui oublie son PASS** : il faut deux gardiens, peut-être injoignables pendant une coupure d'Internet. À
  prévoir en P1.1 : une récupération personnelle hors ligne, préparée à l'installation **sans rien imposer** (carte de
  secours imprimable facultative), utilisable sur la station seule.
- Perte de l'autorité personnelle A, ou du secret de succession (§ 9.3, § 14.2) : délai d'opposition, témoins.
- Que faire du drapeau `Safe` de l'horloge TPM après une coupure de courant (§ 14.1) ?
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
| Carte P1 perdue | P2 + P3 | gardien qui a confirmé son rôle — réimpression, ou redécoupage si carte volée (`PASS_OUBLIE.md` § 12.3) |
| Station du Capitaine détruite | clé de récupération P1 + P3 | Capitaines amis — **à faire** (§ 7, § 8) |
| Station volée | succession par engagement préalable ; révocation A + Q | **à faire** (§ 9.3, § 14.2) |

## 14. Dépasser les limites : décisions du 2026-12-14, corrigées après relecture

Réponse aux limites du § 9.5. Pour chaque piste : la décision de Fred, puis ce qu'elle change. Une relecture du même jour a
corrigé plusieurs hypothèses ; elles sont signalées. **La succession, le bail et la révocation demandent une spécification
complémentaire avant toute activation.**

### 14.1 Bail du coffre — *expérimental, `tss-esapi` autorisé*

Idée de départ : couper la clé maîtresse en deux moitiés (XOR), **A** scellée par le TPM et **B** confiée à 2 des 3
Capitaines Âstro amis ; une copie de B scellée avec `PolicyCounterTimer` permettrait de redémarrer hors ligne « pendant
14 jours ».

**Correction de la relecture : l'horloge du TPM n'est pas un calendrier.**

- `Clock` n'avance que **quand la machine est alimentée**. Une machine volée et éteinte trois mois retrouve presque tout son
  bail au redémarrage.
- Une coupure brutale peut créer une discontinuité, signalée par le drapeau `Safe` : il faut décider quoi en faire, sans
  bloquer une station solaire coupée chaque nuit.
- L'expiration d'une politique TPM ne retire **pas** une clé déjà descellée et chargée en mémoire.

Le bail reste donc une **hypothèse d'exploitation à expérimenter** (P2.1), pas une garantie en jours calendaires. On en
sépare les fonctions :

| Mécanisme | Fonction |
|---|---|
| Horloge du TPM | borner la durée d'**utilisation** (temps allumé), selon les garanties réelles du matériel |
| Bail signé par les Capitaines amis | autoriser les services privés pendant une période donnée |
| Vérification au retour du réseau | apprendre les suspensions et révocations (§ 9.4) |
| Renouvellement à 20h12 | prolonger l'autorisation de fonctionner |
| Expiration en marche | réévaluer les autorisations, fermer les accès sensibles, effacer de la mémoire ce qui peut l'être |
| Absence prolongée de réseau | passer en état 🟡 *secours* (§ 15.1) |

Les essais (`swtpm` puis matériel réel) mesureront : avancement de `Clock` en veille et éteint, effet des coupures sur
`Safe`, comportement après renouvellement. **Secure Boot obligatoire pour Âstro** reste l'objectif, voir § 15.3 pour ce qu'il
faut vérifier avant.

### 14.2 Pré-rotation des clés (façon KERI) — *retenue, conception corrigée*

Principe : chaque identité publie **à l'avance** l'empreinte de sa clé suivante. Après un vol, la nouvelle clé se prouve
par cet engagement antérieur, sans rien demander à l'ancienne clé compromise.

`K0 actuelle` → `engagement public vers K1` → *vol* → `activation de K1` → `vérification de l'engagement antérieur` →
`reconnaissance par les amis` → `nouvel engagement vers K2`.

**Correction 1 : P1 n'est pas absente de la station.** La station garde les trois parts dans `.ssss/{1,2,3}`
(`share::write_shares`) et sait réimprimer P1 ; c'est voulu (« Retrouver ses QR codes », `PASS_OUBLIE.md` § 12). Une clé
suivante dérivée de P1, ou de P1 + P3, serait donc connue d'un voleur de la station. **On ne dérive aucune clé suivante de
la clé de récupération.**

À la place, une **autorité de succession indépendante** :

- Un **secret de succession** propre à chaque identité (membre, Capitaine, NODE), créé **hors de la station** : dans le
  navigateur ou le téléphone du membre au moment de l'impression de la carte, ou par la commande du Capitaine sur une autre
  machine. La station ne reçoit que l'**engagement** (empreinte de la clé K1 qui en découle).
- La carte de secours porte alors **deux QR codes distincts** : la part de récupération P1 (existante, réimprimable par la
  station) et le secret de succession (jamais réimprimable par la station, gardé seulement par son propriétaire).
- **Un outil indépendant de génération des cartes** *(à spécifier en P0.6)* : créer S dans une page servie par la station
  ne protège pas d'une station **déjà** compromise, qui fournirait un JavaScript capable de le lire pendant sa création. À
  terme, un outil hors connexion, dont l'intégrité se vérifie (empreinte publiée, construction reproductible), génère S et
  imprime la carte ; la station ne reçoit que l'engagement.
- **Perte du secret de succession** : la station, encore de confiance, publie un nouvel engagement, signé, **pas** une
  activation ; il ne prend effet qu'après un délai d'opposition, pendant lequel les témoins le diffusent. Une station volée
  qui tenterait la même chose serait vue pendant ce délai. À spécifier.

**Correction 2 : un engagement doit être daté par des témoins.** Une balise Nostr remplaçable ne prouve pas quel engagement
existait **avant** le vol : le voleur peut en publier un nouveau. Il faut :

- un **historique signé, chaîné** (chaque engagement cite le précédent), en événements **non remplaçables** ;
- conservé par **plusieurs témoins indépendants** (stations sœurs, Capitaines amis) qui contresignent la date à laquelle ils
  l'ont vu ;
- règle : en cas de conflit, l'engagement retenu est le plus ancien **vu par le quorum des témoins**.

Format à figer avant tout déploiement ; relire d'abord les propositions Nostr de migration de clé pour rester compatible.

### 14.3 Portefeuilles coopératifs : surveiller et rapprocher — *pas de portefeuille froid*

Décision de Fred : pas de séparation argent chaud / argent froid. Les portefeuilles opérationnels restent utilisables par
les stations. Les virements faits depuis une comptabilité Ẑen attaquée sont **visibles** sur la chaîne Ğ1 ; on doit pouvoir
réagir et identifier les acteurs malveillants. La priorité va à la **détection**.

**Compléments de la relecture : le rapprochement comptable permanent.** Tout mouvement observé sur Ğ1 doit correspondre à
une **intention préalable signée** par astroportd :

- identité NODE qui a demandé l'opération ;
- justification comptable et règle économique appliquée (3×1/3, PAF, ventilation…) ;
- montant et destination ;
- autorisation correspondante ;
- référence de la transaction Ğ1, une fois connue.

`mouvements observés sur Ğ1` + `intentions signées` → correspondance ? → **oui** : comptabilité validée ; **non** : alerte aux
Capitaines → examen collectif → décision coopérative.

Deux nuances retenues de la relecture :

- une adresse destinataire n'identifie pas à elle seule une personne malveillante : la liste noire porte sur des **clés**,
  après examen collectif ;
- le DU créé chaque jour par les membres Ğ1 n'est pas une réserve automatique pour couvrir des pertes : toute compensation
  est une **décision collective explicite et comptabilisée**.

### 14.4 `astro-keyd` : l'interface dès P0, le service isolé en P1

- **P0.5 — interface cryptographique commune** *(proposé : un module `keyops`)* : le code applicatif ne lit plus les secrets,
  il **demande** : signer un événement Nostr, déchiffrer un contenu autorisé, autoriser une opération Ğ1, ouvrir un fichier
  uCloud, vérifier une preuve. Au début, cette interface s'exécute dans le même processus ; elle sert à recenser et à réduire
  les lectures directes (`.secret.*`, `.ssss`, clés NODE et Ğ1).
- **Le modèle d'autorisation est conçu en même temps** : un service qui signerait tout ce qu'on lui demande ne protège rien.
  Chaque opération est contrôlée à part : qui demande (web, BRO, agent, plugin, WebDAV), pour quel compte, quel débit, quel
  plafond, et elle est journalisée. BRO, les agents IA, les plugins et les navigateurs pilotés rendent cette séparation
  nécessaire.
- **P1.4 — service isolé** : `astro-keyd` sous un utilisateur système à part, socket Unix (modèle de `control.sock`).
  Installation par `install_sudo.sh --keyd` (`install.sh` n'utilise jamais `sudo`) : `useradd --system`, dossier `0700`, unité
  systemd **système** durcie (`ProtectSystem=strict`, `PrivateNetwork=yes`, `NoNewPrivileges=yes`), socket `0660` du groupe de
  l'utilisateur de la station. Sans `--keyd`, l'interface reste dans le processus, comme aujourd'hui.

### 14.5 Séparer les rôles de la `swarm.key` — *prioritaire*

Si `UPLANETNAME` fuit, l'attaquant prend le contrôle des **portefeuilles coopératifs** de cette UPlanet : il faut une
**migration complète de plan**. Il faut donc pouvoir **exclure une station compromise du réseau sans migration
économique**.

| Élément | Rôle | Renouvellement |
|---|---|---|
| `UPLANET_ID` *(proposé)* | identifiant public stable de l'UPlanet | jamais |
| `UPLANETNAME` | racine économique historique (portefeuilles coopératifs, comptes) | migration exceptionnelle |
| `SWARM_PSK` *(proposé)* | accès au réseau P2P privé | par vote des Capitaines |
| clé NODE | identité opérationnelle de la station | succession (§ 14.2) |
| clé de récupération | P1 + P2 + P3 | indépendante |
| autorité A + quorum Q | décisions exceptionnelles (§ 9.3) | indépendante |

**Transition :** une UPlanet existante garde sa `swarm.key` actuelle comme première `SWARM_PSK`. Les deux fonctions restent
donc **liées cryptographiquement jusqu'au premier renouvellement effectif** de la PSK, ce que l'écran *Sécurité* doit dire.

**Migration de plan** *(à concevoir)*, pour une fuite de `UPLANETNAME` : vote des Capitaines → nouveau `UPLANETNAME` →
nouveaux portefeuilles coopératifs → virement des soldes (course visible grâce au § 14.3) → comptes des membres redérivés,
par la succession → ancien plan publié comme compromis, avec renvoi vers le nouveau.

`UPLANETNAME` ne doit vivre que dans le coffre, puis derrière `astro-keyd` ; jamais en clair dans un fichier lisible par le
démon web.

### 14.6 Ce qui reste impossible

- Un voleur qui lit la mémoire d'une machine allumée.
- Le délai entre le vol et sa déclaration.

## 15. Liste des travaux pour sécuriser astroportd (révisée le 2026-12-14)

Cette liste remplace l'ordre des § 10 et de la première version de ce paragraphe. **Pendant toute la transition, alienware,
libra et sagittarius gardent leur fonctionnement actuel**, et aucune modification du démarrage (Secure Boot, UKI) n'est faite
sur une machine de production avant validation sur le banc d'essai.

### 15.1 Règle de démarrage : quatre états

Le logiciel démarre toujours ; un état dégradé ne rend **jamais** accessible un secret protégé.

| État | Quand | Services |
|---|---|---|
| 🟢 **Opérationnel** | conditions de la couche remplies | tous les services autorisés |
| 🟠 **ORIGIN standard** | pas de TPM, ou station sans coffre | services ORIGIN sans exigence TPM, avec les fichiers `0600` actuels |
| 🟡 **Secours** | un coffre existe mais ne s'ouvre pas (TPM changé, bail échu, amis injoignables) | diagnostic, récupération, contact des gardiens par une **identité temporaire** |
| 🔴 **Quarantaine** | décision de suspension ou de révocation reçue | interface de secours et traitement des décisions de sécurité autorisées |

En 🟡 et 🔴 : aucun nouveau NODE permanent créé automatiquement, aucun écrasement de données, aucune opération financière
automatique, aucune réinscription involontaire de compte, aucune exposition des secrets protégés. On garde ainsi la
possibilité de reprendre la main à distance sans contourner le coffre.

Et toujours :

1. `install.sh`, `init` et `serve` réussissent en ORIGIN, sans TPM, sans amis et sans réseau.
2. Un manque s'affiche en 🟠 dans `doctor` et *Ma station › Sécurité*, avec le geste qui le corrige.
3. Une exigence bloque seulement l'**ajout** d'une couche Âstro ou Ẑen ; une couche en place reçoit un avertissement daté,
   puis une échéance.
4. Ce qui dépend des amis attend qu'ils existent : la première station Âstro d'un réseau démarre en mode « seule », signalé.
5. Aucun appel réseau obligatoire au démarrage.
6. Un test de CI le vérifie (§ 15.3).

### 15.2 Ordre des travaux

| Priorité | Travail | Si la condition manque |
|---|---|---|
| **P0.1** | Corrections de « PASS oublié » (`PASS_OUBLIE.md` § 9) : générations des UPlanet dérivées invalidées ; nouveau PASS écrit avant la transaction, puis `rename` ; reprise persistante après interruption (`kv(pass_reset_apply)`) — **fait** | — |
| **P0.2** | Inventaire exhaustif des secrets et diagnostic dans `doctor` (lecture seule) ; réparations seulement avec `doctor --fix`, fichier par fichier, liens symboliques contrôlés avant tout changement de droits (`.pass` liés entre plans), **jamais** de réparation récursive aveugle ; nouveaux fichiers créés d'emblée en `0600`/`0700` ; service durci ; fin des fichiers d'Astroport.ONE ; diagnostic TPM et éligibilité (informatif). Aucun changement d'éligibilité ni migration de secret. **Fait le 2026-12-14** : inventaire (`src/secrets_audit.rs`), `doctor` (dossiers, liens `.pass`, secrets dans l'environnement, clés uCloud en clair, matériel du coffre : informatif), `doctor --fix`, nouveaux dossiers de secrets en `0700` (`create_private_dir`). Puis : `UMask=0077` était **déjà** dans l'unité utilisateur générée et dans celle du paquet Debian (les dossiers en `0775` des stations datent d'avant) ; `LimitCORE=0` ajouté aux deux ; `doctor` vérifie `UMask=0077` et `LimitCORE=0` (fichiers complémentaires de l'unité compris) et donne la commande d'un fichier `secrets.conf` complémentaire, sans jamais modifier l'unité. Le 2026-12-15 : `LimitCORE=0` **ne suffit pas** quand `core_pattern` confie les plantages à systemd-coredump ou Apport (mesuré : copie gardée malgré `ulimit -c 0`) ; `serve` et `planes` se déclarent non copiables (`PR_SET_DUMPABLE=0`, `secrets_audit::protect_daemon`, `ASTRO_ALLOW_COREDUMP=1` pour déboguer) et `doctor` le vérifie (`secrets/plantage`), voir `LAB_QEMU.md` § 6. **Reste** : options de bac à sable (`ProtectSystem`, `PrivateTmp`, `NoNewPrivileges`…) à essayer d'abord sur le banc : dans une unité **utilisateur** elles demandent des espaces de noms non privilégiés, restreints par AppArmor sur Ubuntu 24.04, et pourraient empêcher le démarrage ou le navigateur des agents ; fin des fichiers d'Astroport.ONE, après le relevé de leurs dépendances internes | avertissement, jamais de blocage |
| **P0.3** | Surveillance et rapprochement comptable Ğ1 (§ 14.3, `RAPPROCHEMENT.md`). **P0.3a fait le 2026-12-15** : intention notée par le pool avant toute signature (sinon pas de virement), rapprochement des sorties de `coop_ledger`, alertes (virement sans intention depuis HOSTING, virement voulu jamais vu), `doctor`. **P0.3b fait le 2026-12-15** : intentions publiées et signées par le NODE (kind 30859) pour les portefeuilles partagés, verdicts `waiting` / `silent` / `shared` réexaminés, indexeur en retard distingué, NODE surveillé sur ORIGIN, écran du Capitaine | sans cercle : alerte locale |
| **P0.4** | Banc d'essai QEMU + `swtpm` (§ 11) : constellation miniature isolée, identités fictives (`LAB_QEMU.md`). **Fait le 2026-12-15** (`lab/lab.sh`, scénarios 10 à 50 : démarrage autonome, systemd et TPM, plantage avec contre-épreuve, options de durcissement une par une, coupure de courant ; Secure Boot) ; premier passage réussi, constats dans `LAB_QEMU.md` § 7 (`libtss2` nécessaire au scellement ; `PrivateDevices` et `ProtectKernelModules` empêchent le démarrage d'une unité utilisateur) | — |
| **P0.5** | Interface cryptographique commune préparant `astro-keyd`, avec son modèle d'autorisation (§ 14.4). **Fait le 2026-12-15** (`KEYOPS.md`) : une seule interface juge **qui** (canal et compte voyagent avec la tâche : station, web, dav, bro, agent, plugin, cli), **quoi** (signature limitée à son but : balise, registre du plan, profil, publication web, DID ; virement ou promesse d'île), **pour quel compte et quelle UPlanet** (registre NODE lié au `swarm_id` du processus) et **dans quelles limites** (débit par minute, 1 000 Ğ1 / 24 h par membre web, en SQL avec le journal `keyops_log`) ; tous les virements Ğ1 et toutes les promesses d'île y passent (un agent, BRO, un plugin ou WebDAV ne paient jamais), jugés sur la station seule (île comprise) ; `doctor` `cles/demandes` ; recensement en cliquet des 49 lectures directes de secrets (`tests/keyops_census.rs`) | dans le processus, comme aujourd'hui |
| **P0.6** | Spécification de la succession et des engagements témoins (§ 14.2), de l'autorité A et du quorum Q (§ 9.3), et d'un outil hors connexion et vérifiable qui génère S et les cartes | spécification seulement |
| **P0.7** | Séparation `SWARM_PSK` / `UPLANETNAME` / `UPLANET_ID` (§ 14.5) | `swarm.key` actuelle reprise comme première PSK |
| **P0.8** | « Retrouver ses QR codes » (`PASS_OUBLIE.md` § 12) | sans gardien confirmé, le Capitaine reste proposé |
| **P1.1** | Coffre local et récupération hors ligne (§ 6), y compris celle du **Capitaine isolé** qui a oublié son PASS sans gardien joignable (§ 12), **puis** chiffrement de `ucloud_keyring.key_hex` avec la clé maîtresse | sans TPM : 🟠 ; coffre illisible : 🟡 |
| **P1.2** | Sauvegarde distribuée et restauration réelle (§ 7, § 8) | sans amis : mode « seule » |
| **P1.3** | Continuité sociale, suspension et révocation (A + Q, § 9) | sans réseau : vérification au retour du réseau |
| **P1.4** | Isolation `astro-keyd` (`install_sudo.sh --keyd`) | sans `--keyd` : interface dans le processus |
| **P2.1** | Expérimentation du bail TPM avec les amis (§ 14.1) | TPM seul, signalé |
| **P2.2** | Succession complète et migration de plan | — |
| **P2.3** | Effacement cryptographique distant | — |

Le chiffrement de `ucloud_keyring.key_hex` passe de P0 à P1.1 : il faut d'abord une clé maîtresse correctement protégée.

### 15.3 À vérifier en parallèle, sur environnement de test

- **Banc QEMU + `swtpm`** dès P0, scénarios A à D (§ 11) : `LAB_QEMU.md`.
- **Test « démarrage jamais bloqué »** en CI : `init` puis `serve` sans TPM, sans réseau et sans amis réussissent ; un coffre
  illisible donne 🟡 sans exposer de secret ; `doctor` liste les 🟠 attendus.
- **systemd 255** (sagittarius et nexus ; 252 sur alienware, 249 sur libra, § 4) : remise de la clé scellée à un service **utilisateur** sans
  `systemd-creds --user` (systemd 256) — voir § 6.
- **Secure Boot et politiques signées** : `systemd-measure` signe les valeurs attendues de **PCR 11** pour des images noyau
  unifiées (UKI, `systemd-stub`). Activer Secure Boot dans le BIOS ne suffit pas : il faut une chaîne UKI, et vérifier les
  pilotes NVIDIA, les modules DKMS, CUDA (Ollama sur sagittarius et nexus) et les mises à jour automatiques du noyau.
- **Horloge TPM** : mesures du § 14.1.
- **Essais réels** : « PASS oublié » entre alienware et libra ou sagittarius ; TPM d'alienware au BIOS ; libra en 24.04.

## 16. Relecture du 2026-12-14

Une relecture du document confronté au code v3.12.0 a validé l'orientation (démarrage toujours possible, transition
progressive, sauvegarde minimale, récupération sociale, séparation PSK / `UPLANETNAME`, pré-rotation) et demandé des
corrections, toutes reportées ici :

| # | Correction | Où |
|---|---|---|
| 1 | Le bail `PolicyCounterTimer` ne garantit pas des jours calendaires ; partie expérimentale | § 14.1 |
| 2 | P1 est sur la station (`.ssss/1`) : autorité de succession indépendante | § 14.2 |
| 3 | Engagements de clés futures dans un historique signé, conservé par des témoins | § 14.2 |
| 4 | Deux gardiens ne peuvent plus s'approprier l'autorité du Capitaine : A + Q | § 9.3 |
| 5 | ORIGIN standard distinct du mode secours ; aucun secret par un mode dégradé | § 15.1 |
| 6 | Interface de `astro-keyd` dès P0, avec son modèle d'autorisation | § 14.4 |
| 7 | Séparation PSK / `UPLANETNAME` prioritaire | § 14.5, P0.7 |
| 8 | Rapprochement permanent entre transactions Ğ1 et intentions signées | § 14.3 |
| 9 | `ucloud_keyring.key_hex` chiffré seulement avec le coffre | § 15.2, P1.1 |
| 10 | Vérifier systemd 255, Secure Boot, UKI, PCR 11, NVIDIA et mises à jour sur banc d'essai | § 15.3 |
| 11 | Aucune corbeille pour les anciens secrets en clair | § 6 |
| 12 | alienware, libra et sagittarius inchangés pendant toute la transition | § 15 |

Peuvent commencer tout de suite : P0.1 (corrections PASS oublié), P0.2 (hygiène et diagnostics non bloquants), P0.3
(surveillance financière), P0.4 (banc d'essai). Succession, bail et révocation attendent leur spécification (P0.6).

## Suivi des essais P0 sur la branche de développement

- P0.1 et P0.8 sont détaillés dans [PASS_OUBLIE.md](PASS_OUBLIE.md#13-état-de-la-transition-p0). Vérifier la réimpression sur écran étroit et la confirmation entre stations avant migration des gardiens.
- P0.2 inclut dans doctor les fichiers .multipass.json et .pass.nouveau-*. La création de comptes écrit encore le PASS initial et nsec dans .multipass.json. La récupération utilise les graines de ce fichier. Ne pas supprimer ce fichier, .pass ni les parts lors du nettoyage. Le scénario LAB_BROWSER_TEST=1 lab/lab.sh test a 41 vérifie le rendu de Chromium sous les onze options ensemble, HTTP et WebDAV. Compléter par une vraie session agent avant activation.
- P0.5 couvre les balises, les intentions, les signatures web de compte, le profil et le DID restauré (but de chaque signature), ainsi que **tous les virements Ğ1 et promesses d'île** (appelant, compte, UPlanet, débit, plafond sur 24 h, journal `keyops_log`), voir [KEYOPS.md](KEYOPS.md). Restent les accès directs aux clés recensés par `tests/keyops_census.rs`, le déchiffrement et uCloud (P1.1). Le contrôle dans le processus ne constitue pas un isolement.
- P0.6 est décrit dans [SUCCESSION.md](SUCCESSION.md). P0.7 est une option expérimentale décrite dans [TRANSPORT.md](TRANSPORT.md). Aucun changement automatique des installations existantes.
