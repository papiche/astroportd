# Ventilation : HOSTING, part Armateur et versements automatiques

> État : **conception validée par Fred (2026-12-04). Lots 1, 2 (moteur), 3 et 4 (moteur) implémentés** : clé du HOSTING dérivée du MULTIPASS du Capitaine (`coop_wallets.rs`), adresse figée en `kv('hosting_wallet')`, étiquette `hosting:g1pub` de la balise 30850. Lots 2 à 5 à faire. Point de départ : l'analyse des portefeuilles de la page `/#/constellation` (HOSTING « reçue du Ğ1 maître ✓ », NODE « ✗ venue d'ailleurs »). Il n'y a **pas de données legacy en production** : on construit sans se soucier des anciens formats (`NODEG1PUB`, `HOSTING.<PeerID>`, `CAPTAIN_DEDICATED`).

## 1. Constat (code au 2026-12-04)

| Sujet | Aujourd'hui | Problème |
|---|---|---|
| 1×PAF | `settlement.rs` l'envoie du HOSTING au g1pub du NODE (étape `node`) | le NODE est la clé Y-level de la machine : **la même adresse dans toutes les UPlanet** de la station |
| Primale du NODE | `primal_init.rs` saute tout portefeuille déjà à ≥ 1 Ğ1 ; la clé du NODE existe avant l'UPlanet | une seule primale possible pour N UPlanet : « ✗ venue d'ailleurs » est structurel |
| Comptabilité | les Ẑen de plusieurs UPlanet se mélangent sur le NODE ; le mémo ne dit pas le plan | pas de bilan par monnaie ; PAF potentiellement versée N fois (une par plan) |
| Clé du HOSTING | `derive(UPLANETNAME, "HOSTING.<PeerID>")` (`coop_wallets.rs`) | seule `UPLANETNAME` est secrète : en ẐEN, tout Capitaine qui a la `swarm.key` peut recalculer la clé de n'importe quel HOSTING (PeerID publics). Un PeerID qui change orpheline le compte, sans alerte |
| Redistribution | aucune ventilation programmable (la cascade n'existe que pour les partages de médias) | |

## 2. Décisions

1. **Le NODE ne reçoit plus aucun Ẑen** : il sert au maillage P2P. **Tout ce qu'il reçoit au-delà de la réserve de 1 Ğ1 est renvoyé au portefeuille `INTRUSION` d'ORIGIN**, sans distinguer ni l'émetteur ni l'UPlanet (décision du 2026-12-04 : distinguer les sources était ingérable). Voir §6.
2. **La part Armateur reste dans le HOSTING de l'UPlanet qui l'a encaissée** : une comptabilité par UPlanet, aucun mélange de monnaies.
8. **Plus de 1×PAF / 2×PAF figés : des niveaux.** Le Capitaine fixe, **par UPlanet** servie par sa station, le niveau **ARMATEUR** (reste dans le HOSTING) et le niveau **CAPITAINE** (un **programme de ventilation absolu** : toute la part du Capitaine est un programme, dont il est lui-même une jambe). Voir §4.
9. **Détection des intrusions** : active dans **chaque UPlanet, ORIGIN compris** ; chacune renvoie vers **sa propre** `INTRUSION`. (Révisé le 2026-12-18 : la coupure d'ORIGIN décidée le 2026-12-04 est abandonnée, même règle partout.) Voir §6.
3. **La clé du HOSTING dérive du secret du MULTIPASS du Capitaine** (et non plus du PeerID).
4. **Ventilation sur réception** : une règle ne s'applique qu'aux fonds qui arrivent *après* son démarrage, jamais aux fonds déjà présents.
5. **Une ventilation peut être associée à tout portefeuille dont la station tient la clé** : HOSTING, MULTIPASS des membres, MULTIPASS du Capitaine.
6. **La ventilation du HOSTING porte sur la part Armateur (1×PAF) de chaque loyer**, jamais sur le brut : le 2×PAF et le surplus restent toujours payables.
7. **On peut programmer la ventilation (automatique à la réception) ou la déclencher à la main** (sur le solde présent, avec confirmation).

## 3. Portefeuilles après changement

| Portefeuille | Rôle | Dérivation | Reçoit des Ẑen ? |
|---|---|---|---|
| `UPLANETNAME_G1` | maître : finance les primales et les Ğ1 du Ẑen | `<UPLANETNAME>.G1` | oui (recharges) |
| **HOSTING** | compte technique d'hébergement : loyers, part Armateur | **KDF(secret du MULTIPASS du Capitaine, domaine `HOSTING`, `UPLANETNAME`)** | oui |
| MULTIPASS du Capitaine | 2×PAF et prime de gestion | inchangé | oui |
| IMPOT, TREASURY, RND, ASSETS… | coopérative | inchangé | oui |
| **NODE** | identité de la machine, maillage P2P | clé Y-level | **non** (tout est renvoyé à `INTRUSION` d'ORIGIN) ; **retiré de la liste des portefeuilles d'une UPlanet** : plus de transaction primale ni de test de primale |
| `INTRUSION` | puits des virements indus (un par UPlanet) | `<UPLANETNAME>.INTRUSION` | oui (par renvoi) |

Conséquences :
- Le HOSTING est signé par la station avec le secret du MULTIPASS du Capitaine, que `hosting_fee::signer_of` lit déjà pour les comptes hébergés. Un Capitaine ne peut plus signer pour le HOSTING d'un autre.
- Il se restaure avec la récupération Shamir 2-sur-3 du Capitaine : aucune sauvegarde supplémentaire.
- Il est isolé par constellation (le MULTIPASS l'est déjà) et ne dépend plus de la machine : le Capitaine qui change de machine garde son HOSTING.
- Un Capitaine avec deux machines partage un seul HOSTING par UPlanet. Chaque règlement reste borné par les loyers (`rents`) de **sa** station.
- L'adresse n'est plus recalculable par le réseau : elle est **publiée** dans la balise 30850 (étiquette `hosting:g1pub`, relayée dans les cartes de stations sous `hosting`), et c'est ce que lisent les stations qui paient un service.
- La primale du HOSTING reste celle du maître (`primal_init`) : ✓ sur la page Constellation.

## 4. Niveaux par UPlanet et règlement hebdomadaire (`settlement.rs`)

### 4.1 Les niveaux

Quand la station sert plusieurs UPlanet (ORIGIN + des UPlanet Ẑen, `planes.json`), un MULTIPASS hébergé a un compte dans chaque plan économique, chacun dans sa monnaie. Le Capitaine choisit **pour chaque plan** (`kv('hosting_levels', '<plan>')`, donc par monnaie) :

| Niveau | Contenu | Destination |
|---|---|---|
| **ARMATEUR** | la part qui rémunère la machine | **reste dans le HOSTING** du plan (ventilable, §5) |
| **CAPITAINE** | la part qui rémunère le travail | un **programme de ventilation absolu** : toute la part est répartie par un programme dont le Capitaine est lui-même une jambe (par défaut : 100 % vers son MULTIPASS) |

- Le programme du niveau CAPITAINE est **la même règle** qu'au §5 (jambes, `Bps`, 8 jambes au plus, reste au Capitaine). Il n'y a donc plus de chiffre « 2×PAF » : le Capitaine peut aussi y financer un parrain, une équipe, un autre HOSTING.
- Les niveaux se fixent **par plan** : on peut prélever 3 Ẑ/semaine sur ORIGIN et 5 Ẑ sur une UPlanet Ẑen, avec des répartitions différentes. Ils remplacent « une PAF identique sur tous les plans ».
- **Valeurs par défaut** = comportement actuel : ARMATEUR = 1×PAF, CAPITAINE = 2×PAF (la PAF vient de `station.conf` / `paf.rs`). Une station qui ne touche à rien se comporte comme avant.
- Le prix hebdomadaire d'un MULTIPASS (`hosting_price`) devient un prix **par plan** ; `hosting_payer` (un plan règle la facture d'un compte d'un plan voisin) reste valable, il est simplement indexé par plan.
- **Destinataires (demande de Fred, à porter par l'écran)** : le sélecteur propose **tout le cercle N¹ ∪ N² du Capitaine**, pas seulement les comptes hébergés ici. Le moteur du Lot 2 ne reconnaît encore que le Capitaine, la coopérative et les comptes hébergés (`levels::is_known_destination`) : il reste à résoudre l'adresse Ğ1 d'un pair N¹/N² et à vérifier sa primale (`funds::primal_consensus`) avant de l'accepter, avec la même règle pour la ventilation du §5.
- Garde-fous : la somme ARMATEUR + CAPITAINE ne dépasse jamais les recettes du plan ; plafond de niveau (comme `MAX_PAF_CENTS`) ; un niveau fixé aujourd'hui ne s'applique que la semaine suivante (comme `hosting_price`).

### 4.2 Le règlement du dimanche

1. **ARMATEUR** : réservé dans le HOSTING. Aucun virement, mais une ligne `armateur` (montant, plan, semaine) dans le journal `settlement`, pour que le bilan reste traçable.
2. **CAPITAINE** : exécuté comme une ventilation (une marque par jambe, avant l'envoi).
3. **Surplus** → règle 3×1/3 : IMPOT, prime de gestion, TREASURY, RND, ASSETS (inchangé ; voir §8 pour la prime de 1 %).
4. La part Armateur déjà réservée n'est **jamais** une ressource du règlement : une semaine déficitaire ne peut pas y puiser pour payer le Capitaine ou la coopérative. Soit le journal l'exclut, soit `settlement` la compte comme réserve non dépensable.

Chaque plan garde sa part Armateur dans son propre HOSTING : plus aucune adresse commune. Le problème « PAF versée N fois » disparaît, puisque chaque plan a ses propres niveaux.

## 5. La ventilation

### 5.1 La règle

Une règle est attachée à **un portefeuille source** (`owner`) :

```json
{
  "wallet": "<hex du propriétaire>",
  "legs": [ { "to": "<destinataire>", "bps": 1000, "min_g1_cents": 100 } ],
  "base": "arrival",        // HOSTING : "armateur_third" (le tiers 1×PAF de chaque loyer)
  "mode": "on_receipt",     // ou "manual" : jamais automatique
  "from_at": 1796700000     // démarrage : création + 1 semaine
}
```

- **Montants entiers** : `Bps` (`10_000 = 100 %`) et `DeciZen` (`0,10 Ẑen = 0,01 Ğ1 = Amount(1)`). Aucun flottant. Mêmes types que `astro_economy::cascade` ; la règle est aplatie comme `PayoutShare { pubkey, bps }`.
- **Reste d'arrondi** (poussière) : il reste chez le propriétaire, jamais perdu.
- **Destinataires** : un MULTIPASS connu (cercles N¹/N², carnet d'adresses), le HOSTING d'une station amie (adresse lue dans sa balise 30850), ou un portefeuille coopératif. Au plus **8 jambes**, somme ≤ 10 000 bps.
- **Consentement** : la règle est un **événement Nostr signé par la clé du propriétaire** (replaceable, chiffré à soi-même comme `proximity.rs`, kind à fixer). La station n'exécute que des règles signées et ne peut rien inventer. Le membre la révoque depuis son téléphone. `kv` n'en est que le cache (rejouable par `astroportd replay`).
- **Un seul moteur** pour les œuvres (cascade des médias) et les portefeuilles : même modèle `(destinataire, bps)`, même arrondi.

### 5.2 Exécution sur réception

- **Déclencheur** : chaque virement entrant, identifié par `bloc:index`. La station connaît ses propres envois (loyers, règlement) ; elle relit les arrivées extérieures par les indexeurs, comme `funds`.
- **Pas de rétroactivité** : seuls les virements postérieurs à `from_at` sont ventilés.
- **Idempotence** : marque `kv('ventilation', '<bloc>:<index>:<règle>')` écrite **avant** la signature ; une issue inconnue n'est jamais rejouée, le propriétaire est prévenu. Une coupure de Duniter retarde simplement les arrivées manquées (retrouvées par leur identifiant).
- **Finalité** : on attend la finalisation du bloc.
- **Anti-boucle** : un virement de ventilation porte le mémo `UPLANET:VENT:<portée>:<bloc>:<jambe>` et **ne se ventile pas de nouveau**. Les arrivées ne portent pas leur mémo dans le flux de la chaîne : la station note, **avant l'envoi**, `(émetteur, destinataire, montant)` dans `kv('ventilation_expect')` (valable 10 minutes, consommée à la première arrivée qui correspond). Entre stations, ce repère n'existe pas : la règle peut aller **jusqu'à 100 %** (décision du 2026-12-04) et un **plafond horaire** (`RATE_PER_HOUR` = 60 versements par propriétaire) borne tout cycle ; au-delà, les parts s'accumulent et le Capitaine est prévenu.
- **Dépôt d'existence** : un destinataire sous 1 Ğ1 refuse un virement inférieur à 1 Ğ1. La jambe accumule (`kv('ventilation_carry', …)`) jusqu'à `min_g1_cents`, ou la règle est refusée à la création si le destinataire n'est pas initialisé.
- **Entre plans** : privé → ORIGIN refusé, privé → privé seulement avec `--cross-swarm` (`bridge::check_passage`). Une jambe qui franchit un plan interdit est refusée à la création.
- **Pendant une coupure Duniter (ISLAND-1)** : aucune ventilation n'est inventée ; elle rattrape au retour, car elle est indexée par transaction.
- **Mode Île forcé** : si un virement ne passe pas correctement, le Capitaine force l'île (`/api/v1/station/island/open`). Tant qu'elle est ouverte, la jambe d'un MULTIPASS vers un proche dont la clé est connue (`Leg.hex`) devient une **promesse** (`island::Deferred::promise`), réglée en vraie Ğ1 au retour de la chaîne. Le compte technique n'a pas de crédit d'île : ses parts restent en attente (`kv('ventilation_carry')`) et « Régler les parts en attente » (`trigger` à 0) les envoie une fois la chaîne revenue.
- **Plafond d'abus** : plafond quotidien par règle (réutiliser `zen_react::ZenLimits`) ; au plus une règle active par portefeuille.

### 5.3 Déclenchement manuel

- Bouton **Ventiler maintenant** : l'utilisateur choisit un montant ≤ solde libre (au-dessus de la réserve), voit l'aperçu par jambe, confirme.
- Clé d'idempotence `manual:<règle>:<nonce>` ; mémo `UPLANET:VENT:MANUAL:…` ; il ne se ventile pas de nouveau (§5.2).
- Il ne rend jamais la règle rétroactive : c'est une action de l'utilisateur, tracée, jamais un effet de bord.
- Une règle en mode `manual` ne se déclenche jamais seule ; c'est le moyen de préparer une répartition sans automatisme.

## 6. NODE et intrusions

### 6.1 NODE : tout part à `INTRUSION` d'ORIGIN

- **Règle unique, fondée sur le destinataire** : tout virement reçu par le NODE, au-delà de la réserve de 1 Ğ1, est renvoyé à `INTRUSION` d'ORIGIN. On n'examine ni l'émetteur, ni sa primale, ni son UPlanet : c'est ce qui rend la règle simple et sûre.
- Comme `intrusion_guard.rs` : plafond = ce qui dépasse 1 Ğ1 (`KeepAlive`, jamais de vidage), une marque datée **écrite avant la signature**, une issue inconnue jamais rejouée (rien n'est renvoyé pendant une heure, le Capitaine est prévenu). Le montant est celui du **solde du moment** : le renvoi n'identifie pas l'émetteur, son mémo est `UPLANET:NODE>INTRUSION:<date>` et une ligne `node_sweep` du journal garde montant et bloc.
- Elle ne tourne que dans le processus d'**ORIGIN** (le NODE appartient à la couche station) : pas de course entre plans. La marque par transaction garantit de toute façon l'unicité.
- À ajouter : NODE dans les signataires connus de `Wallets::signer_of` (clé Y-level de la station).
- Ce **renvoi du NODE n'est pas une détection d'intrusion** : il ne dépend d'aucune analyse et s'ajoute à la détection d'ORIGIN (§6.2).
- Page Constellation : la ligne NODE n'affiche plus de test de primale ; elle montre **« Identité de la machine — ne reçoit pas de Ẑen »**. Le NODE sort de la liste des portefeuilles à marquer (`PrimalInit::targets`). Les mots « primale » et « venue d'ailleurs » disparaissent des écrans des membres (ils restent dans l'espace Capitaine).

### 6.2 Détection des intrusions

- **Toujours active** sur les portefeuilles de **chaque UPlanet, ORIGIN compris** : tout virement reçu dont l'émetteur a une primale **prouvée** étrangère (deux indexeurs d'accord) est renvoyé à **l'`INTRUSION` de cette UPlanet**. Aucun mélange entre plans.
- **ORIGIN suit la même règle** (révision du 2026-12-18) : la coupure décidée le 2026-12-04 (« bac à sable, les virements venus d'ailleurs y sont normaux ») est abandonnée. Un Ẑen d'ORIGIN ne doit venir que du maître d'ORIGIN, comme ailleurs ; `INTRUSION` d'ORIGIN reçoit donc à la fois le NODE (§6.1) et les intrusions détectées, puis est vidé chaque semaine vers `UPLANETNAME_G1` d'ORIGIN.
- Reste identique : jamais sur une primale non prouvée, jamais la réserve, une fois par virement.

### 6.3 Portefeuilles partagés : quelle station agit (`roles.rs`)

Les clés de `TREASURY`, `RND`, `ASSETS`, `IMPOT`, `INTRUSION`… se dérivent de `UPLANETNAME` : **toute station de l'UPlanet peut signer**. Les marques anti-doublon (`kv`) sont locales : sans règle commune, chaque station qui voit le même virement le renvoie à son tour (et, avec un plafond « ce qui dépasse 1 Ğ1 », une seconde station pouvait renvoyer de l'argent légitime). Même principe que le bail géographique : aucun vote ni verrou, un **calcul déterministe** que chaque station refait avec l'annuaire des balises (`beacon::Stations`).

- **Rang** par rôle et par semaine ISO : `SHA-256(UPLANETNAME ‖ rôle ‖ semaine ‖ PeerID)` ; le plus petit est le **titulaire**, les suivants les **suppléants** (*rendezvous hashing* : le titulaire tourne, et l'arrivée d'une station ne déplace qu'une part des rôles). Une station muette depuis 12 h sort de l'annuaire. **Une station seule est toujours titulaire** : sous trois stations, une suffit.
- **`COOPERATIVE`** : seule la titulaire de la semaine corrige les intrusions reçues par un portefeuille coopératif partagé (`coop_wallets::is_shared`). Les comptes d'un membre et le `HOSTING` (clés que la station est seule à tenir) ne sont pas concernés. Si la titulaire est éteinte, le virement n'est pas corrigé : c'est visible dans la vigilance de l'écran Économie, comme tout virement reçu pendant un arrêt.
- **`INTRUSION`** → **`UPLANETNAME_G1`** de la même UPlanet (`intrusion_sweep.rs`) : ce que le portefeuille détient au-dessus de 1 Ğ1. La titulaire balaie le **lundi**, la suivante le **mardi** si le portefeuille n'est pas vide, la troisième le **mercredi** : deux stations n'ont jamais leur tour le même jour et le montant est le solde du moment. Des fonds arrivés après le lundi peuvent donc partir dès le mardi (*au plus tard sous trois jours, au moins chaque semaine*). Mémo `UPLANET:INTRUSION>G1:<semaine>`, journal `intrusion_sweep`, marque avant signature, issue inconnue jamais rejouée (une heure de repos). La clé d'`INTRUSION` n'est donnée qu'à ce balayage (`Wallets::intrusion_signer`) : `signer_of` la refuse toujours, pour que la correction des intrusions ne puisse jamais signer depuis le puits.
- Renvoyer vers le maître n'est pas définitif : `UPLANETNAME_G1` reste sous la garde de la coopérative.

## 7. Interface

**Ma station › Économie › Compte d'hébergement** (Capitaine ; le choix d'un destinataire puise dans tout son cercle N¹ ∪ N²) :
1. En haut, le solde en Ẑ et trois chiffres : reçu cette semaine, part Armateur réservée, déjà ventilé.
2. La barre de la semaine : NODE n'y figure plus ; « Part Armateur : 3 Ẑ ». **Partager une part** ouvre le choix d'un ami ou d'une station, un curseur en %, un aperçu « 1,20 Ẑ pour Léa chaque dimanche ».
3. Pause, seuil d'envoi, **Ventiler maintenant** (confirmation). Historique et reçus ; le destinataire voit « reçu de la station X ».
4. Une ligne par UPlanet servie (`?plane=`), sans jamais mélanger les monnaies.

**Mes Ẑen › Mon Ẑ circule** (membre, sans jargon, y compris Capitaine) :
- Une phrase à compléter : « Quand je reçois, je donne **10 %** à **Léa** (dès **5 Ẑ**) ».
- Aperçu sur la dernière arrivée réelle, interrupteur, **Ventiler maintenant**, reçus des deux côtés.
- Préréglage « Je soutiens ma station ».
- Aucun mot de la liste interdite (CID, kind, SS58, Opex/Capex…).

Critères d'ergonomie : guidage (aperçu en Ẑ), contrôle explicite (confirmation, pause, aucun effet rétroactif), gestion des erreurs (destinataire non initialisé dit en clair), homogénéité (même écran que la cascade des médias). À vérifier dans un vrai navigateur, à 400 px, avec un test dans `tests/browser/` sur la station simulée.

## 8. Questions ouvertes

Tranchées le 2026-12-04 : la PAF par machine ou par UPlanet (désormais des niveaux **par plan**, §4), le plan d'arrivée du NODE (`INTRUSION` d'ORIGIN, §6).

Tranchées le 2026-12-04 (Fred) : (a) **« absolu »** = des **montants fixes en Ẑ par jambe** pour le niveau CAPITAINE (le programme du §4.1 est donc en montants, pas en `Bps`; les `Bps` restent ceux de la ventilation sur réception du §5) ; (b) le **coût de la machine reste fixe** (montant en Ẑ par semaine, modifiable par le Capitaine) ; (c) le **surplus reste ventilé en 3×1/3** (IMPOT, TREASURY, RND, ASSETS) avec la **prime de 1 %** comme jambe vers le MULTIPASS du Capitaine.

1. ~~Un taux minimum conservé~~ : tranché par Fred le 2026-12-04, **la ventilation peut aller jusqu'à 100 %** (`MAX_TOTAL_BPS` = 10 000) ; un cycle entre stations est borné par le plafond horaire `RATE_PER_HOUR`.
5. Le HOSTING d'un plan de bassin partagé qui change de Capitaine : transfert explicite signé par l'ancien et le nouveau Capitaine.

## 9. Lots proposés

1. **Lot 1, socle (fait)** : dérivation du HOSTING depuis le MULTIPASS du Capitaine (HKDF-SHA256, domaine `HOSTING`) ; adresse figée en `kv`, une autre adresse est refusée ; étiquette `hosting:g1pub` dans 30850. La ligne `armateur` du journal appartient au Lot 2 (elle n'a de sens qu'avec le nouveau règlement).
2. **Lot 2, règlement et niveaux (fait côté moteur)** : `src/levels.rs` (niveaux par plan, en vigueur la semaine suivante, destinataires reconnus), `settlement.rs` (part Armateur gardée, jambes du Capitaine en montants fixes, plan dans le mémo, part Armateur des semaines passées non dépensable), clôture 3×1/3, santé et balise lisant les mêmes niveaux. Lot 5 : API `levels_get`/`levels_set` (destinataires N¹ ∪ N² vérifiés par primale à l'enregistrement, `levels::save_with`). **Pas fait** : `hosting_price` par plan (le prix des loyers reste réglé par compte et par défaut de station, `hosting_payer` inchangé). Plan initial : niveaux ARMATEUR / CAPITAINE par plan (`kv('hosting_levels')`), `settlement.rs` garde la part Armateur dans le HOSTING ; réserve non dépensable ; plan dans le mémo ; prix `hosting_price` par plan.
3. **Lot 3, NODE et intrusions (fait)** : `src/node_sweep.rs` (ORIGIN seulement), NODE sorti de `Wallets::targets()`, `FundsWatch::without_trigger()` pour ORIGIN (retiré le 2026-12-18 : même règle partout), ligne NODE « Identité de la machine » de la page Constellation. Plan initial : renvoi de tout virement du NODE vers `INTRUSION` d'ORIGIN ; NODE sorti de `PrimalInit::targets` ; détection d'intrusion coupée pour ORIGIN seulement (abandonné le 2026-12-18) ; écran Constellation (« Identité de la machine »).
4. **Lot 4, moteur de ventilation (fait)** : `src/ventilation.rs` (règle = événement 30078 chiffré à soi et signé, `D_MEMBER` / `D_HOSTING`), branché sur `FundsWatch::with_ventilation` (seuls les virements crédités en Ẑen sont ventilés), déclenchement manuel `Ventilation::trigger`, anti-boucle, poussière, seuils, destinataires vérifiés par primale ou connus. Complété au Lot 5 : 100 % possible, plafond horaire, promesses en mode Île, `src/ventilation_api.rs` (API, §10) avec résolution N¹/N² des destinataires. Plan initial : règle signée, exécution sur réception, déclenchement manuel, anti-boucle, poussière, seuils.
5. **Lot 5, API et écrans (fait côté API ; écrans par l'interface, voir le compte rendu)** : §10, `src/ventilation_api.rs`, routes `CoopApi::ventilation`, écrans « Mon Ẑ circule » et « Compte d'hébergement », tests navigateur.

Tests exigés en plus : le NODE renvoie tout (réserve de 1 Ğ1 gardée, une marque par virement, pas de renvoi pour un autre portefeuille) ; la détection reste active pour une UPlanet Ẑen et ne se déclenche pas pour ORIGIN ; des niveaux différents sur deux plans ne se mélangent pas.

Tests exigés : montants entiers (∑ jambes + reste == arrivée), idempotence au redémarrage, pas de ventilation d'une ventilation, règle non rétroactive, destinataire non initialisé, entre plans interdits, coupure Duniter, test hostile (règle forgée par une base voisine altérée).

## 10. API du Lot 5 (contrat entre l'interface et la station)

Décisions du 2026-12-04 (Fred) : **la ventilation peut aller jusqu'à 100 %** (le plafond de 90 % du Lot 4 est levé ; un cycle entre stations est borné par un plafond horaire, `RATE_PER_HOUR`) ; si un virement ne passe pas correctement sur la chaîne, **le Capitaine peut forcer le mode Île** (`POST /api/v1/station/island/open`, déjà en place) : tant qu'elle est ouverte, une jambe vers un proche dont on connaît la clé devient une **promesse** réglée au retour de la chaîne (MULTIPASS seulement ; le compte technique n'a pas de crédit d'île : ses parts restent en attente).

Montants en **centimes de Ẑ** (100 = 1 Ẑ), parts en points de base (0 à 10 000), dates en secondes Unix. Réponses `no-store`, erreurs `{ "error": "message en français" }`.

**Membre (tout compte, Capitaine compris)**

- `GET /api/v1/me/ventilation` →
  `{ scope: "member", rule: null | { legs: [{ to_hex: string|null, to: ss58, label, circle: "N1"|"N2"|"station"|"captain"|"coop"|null, bps, min_zen_cents }], manual: bool, from_at, in_force: bool }, carry_zen_cents, island_open: bool, recent: [{ at, label, zen_cents, promised: bool }] (10 au plus), max_bps: 10000, max_legs: 8 }`
- `POST /api/v1/me/ventilation` corps `{ legs: [{ to_hex?: string, to?: "station", bps, min_zen_cents? }], manual?: bool }` : crée ou remplace la règle (signée par la clé du compte) ; `legs` vide : supprime. Rend la même forme que `GET`. `to: "station"` = le compte technique d'hébergement de la station.
- `POST /api/v1/me/ventilation/trigger` corps `{ zen_cents, nonce, confirm: true }` → `{ sent_zen_cents, promised: bool }` ; `zen_cents = 0` règle seulement les parts en attente.
- `GET /api/v1/me/ventilation/people` → `{ people: [{ hex, label, circle: "N1"|"N2" }], station: bool }` : le cercle N¹ ∪ N² dont la station connaît le portefeuille.

**Capitaine**

- `GET|POST /api/v1/station/hosting/ventilation` et `POST …/trigger` : mêmes formes que ci-dessus avec `scope: "hosting"` ; la réponse ajoute `armateur_share_bps` (part Armateur de chaque loyer, base de la règle).
- `GET /api/v1/station/hosting/levels` → `{ levels: L, pending: null | { since, levels: L }, standard: L, plane: string|null, wallet: { address: ss58|null, zen_cents: int|null } }` où `L = { armateur_zen_cents, legs: [{ to: "captain"|ss58, to_hex: string|null, label, zen_cents }], total_zen_cents }`.
- `GET /api/v1/station/hosting/price` → `{ plane, price_zen_cents, set: bool, since, billing_from: int|null, max_zen_cents, hosted_members, members_with_own_price }` ; `POST` corps `{ price_zen_cents, plane? }` (Ẑ **entiers**, `0` = gratuit) : le prix hebdomadaire par défaut des MULTIPASS hébergés **dans ce plan, dans sa monnaie** (le même réglage que `hosting_fee` lit), facturé à partir de la semaine suivante.
- **Autre UPlanet de la station** : toutes les routes `…/hosting/*` du Capitaine acceptent `?plane=<nom>` (GET) ou `plane` dans le corps (POST) ; l'appel passe par le guichet de ce plan, sous la clé du Capitaine de là-bas ; 404 si le plan est inconnu, 403 si l'on n'en tient pas la barre.
- `POST /api/v1/station/hosting/levels` corps `{ armateur_zen_cents, legs: [{ to: "captain" } | { to_hex }, zen_cents] }` : fixe les niveaux (en vigueur la semaine suivante) ; rend la même forme que `GET`. Les destinataires hors Capitaine, coopérative et comptes hébergés doivent être du cercle N¹ ∪ N² **et** de l'UPlanet (primale du maître vérifiée à l'enregistrement).
