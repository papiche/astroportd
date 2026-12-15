# Rapprochement comptable Ğ1 : chaque mouvement a une intention

*P0.3 de `COFFRE_STATION.md` (§ 14.3, § 15.2). Écrit le 2026-12-15.*

Décision de Fred : pas de portefeuille froid, la priorité va à la **détection**. Un virement fait avec une clé volée doit
être vu vite, expliqué ou dénoncé. Ce document dit comment astroportd rapproche ce qu'il voit sur la chaîne Ğ1 de ce qu'il a
lui-même décidé d'envoyer.

## 1. Ce qui existe (relevé du code, 2026-12-15)

- **Un seul passage pour tous les virements** : `RpcPool::transfer` et `transfer_batch` (`crates/astro-duniter/src/pool.rs`).
  Une quinzaine de modules y passent : loyers (`hosting_fee`), clôture hebdomadaire (`settlement`), primo-versements
  (`primal_init`, `member_primo`), renvois d'intrusion (`intrusion_guard`, `intrusion_sweep`, `node_sweep`), dépenses
  (`expenses`), ventilation, `+N` des réactions (`zen_react`), crédits Ẑen (`zen_credit`), règlements ISLAND, billets,
  remboursement à l'éjection.
- Chacun note son étape dans `kv` puis une ligne `journal` ; la plupart gardent le hash du bloc, pas tous (`zen_credit`,
  `billet`, `eject_cashback` n'en gardent pas). Le pool, lui, ne note rien.
- **Ce qui est observé** : les virements **entrants** (flux d'événements RPC, `funds.rs`, avec renvoi des intrus) ; les
  virements des portefeuilles coopératifs, entrants **et sortants**, copiés depuis l'indexeur dans `coop_ledger` toutes les
  15 minutes (`constellation.rs`). **Rien ne compare les sorties observées à ce que la station a voulu envoyer.**
- Seules les dépenses (`expense-paid`) et les règlements ISLAND laissent une pièce Nostr signée.

## 2. Principe

```
intention notée  ──►  virement  ──►  chaîne Ğ1  ──►  indexeur  ──►  coop_ledger
       │                                                              │
       └──────────────────────  rapprochement  ◄──────────────────────┘
                                     │
               correspond : validé   │   ne correspond pas : alerte aux Capitaines
```

1. **Intention avant tout virement.** Le pool écrit une intention (émetteur, destinataires et montants, mémo, origine) dans
   la base **avant** de signer. Si l'écriture échoue, **le virement n'a pas lieu** (créer la trace réversible avant l'acte
   irréversible). Après l'envoi : `envoyé` + hash du bloc, `refusé`, ou `incertain` (`UnknownOutcome`).
2. **Rapprochement périodique**, après chaque copie de l'indexeur : chaque sortie d'un portefeuille surveillé cherche son
   intention (même émetteur, même destinataire, même montant ; même bloc quand il est connu, sinon une fenêtre de temps).
3. **Verdict par sortie** : `rapprochée`, `orpheline` (aucune intention : alerte), ou `à confirmer` (portefeuille partagé
   avec d'autres stations, § 3). Une intention `envoyée` jamais vue sur la chaîne au bout d'un jour est aussi signalée.

Les verdicts sont gardés : chaque sortie n'est examinée qu'une fois, et l'écran du Capitaine montre la liste des orphelines.

## 3. Portefeuilles partagés : pourquoi deux étapes

Les portefeuilles dérivés de `UPLANETNAME` (TREASURY, RND, ASSETS, IMPOT, INTRUSION, maître…) sont signés par **toutes les
stations de la constellation**. Une station ne connaît que ses propres intentions : une sortie faite par une station sœur
lui paraîtrait orpheline. D'où :

- **P0.3a (maintenant)** : intentions locales, rapprochement local. Alerte franche pour les portefeuilles que la station
  est seule à signer (HOSTING, dérivé du MULTIPASS du Capitaine) ; « à confirmer » pour les portefeuilles partagés.
- **P0.3b** : chaque station publie ses intentions sur les portefeuilles partagés, **signées par son NODE**, aux stations
  du cercle (comme `expense-paid`). Une sortie sans intention d'**aucune** station devient orpheline : alerte à tous les
  Capitaines, examen collectif, décision coopérative.

## 4. Ce qui n'est pas décidé ici

- **Liste noire** : elle porte sur des **clés**, après examen collectif (§ 14.3) ; une adresse destinataire seule
  n'identifie personne.
- **Compensation** : jamais automatique, toujours une décision collective comptabilisée.
- Les portefeuilles MULTIPASS des membres ne sont pas surveillés en sortie : leur titulaire peut les utiliser depuis son
  propre portefeuille (zelkova, Cesium), une sortie sans intention y est normale.

## 5. Essais

- Tests unitaires : intention écrite avant l'envoi, virement refusé si la base refuse, états après envoi, rapprochement
  (correspondance par bloc, par fenêtre, montant différent, double événement, sortie orpheline, intention jamais vue).
- Laboratoire (`LAB_QEMU.md`) : VM `--internet` sur des portefeuilles **ORIGIN**, petites sommes ; virement voulu, virement
  fait « à la main » avec la même clé (doit être orphelin), station déconnectée puis revenue, indexeur en retard.

## 6. Fait (P0.3a, 2026-12-15)

- **`astro_duniter::IntentLog`** : le pool RPC appelle `before` avant de signer (une erreur annule le virement, sans même
  ouvrir de connexion) et `after` après la tentative. Branché par `serve` sur la base de chaque plan
  (`g1_intents::DbIntents`). Tous les modules qui paient passent par là sans changement.
- **Tables** `g1_intents` (une ligne par destinataire : émetteur, destinataire, centimes, mémo, état `pending` / `sent` /
  `failed` / `unknown` / `unseen`, hash du bloc, sortie rapprochée) et `g1_reconcile` (verdict de chaque sortie).
- **Rapprochement** (`g1_intents::reconcile`), après chaque lecture de l'indexeur (`Constellation::reconcile_once`, toutes
  les 15 min) : même émetteur, même destinataire, même montant, intention notée entre 1 h avant et 10 min après le bloc, la
  plus proche ; une intention ne sert qu'une fois (un doublon devient orphelin) ; une intention refusée par la chaîne ne
  justifie rien ; une issue inconnue confirmée par la chaîne passe à `sent`. Les sorties antérieures au branchement
  (`kv(g1_intents, since)`) sont ignorées.
- **Alertes** au Capitaine (fil d'activité, `alert` / `compta`) et au journal : virement sans intention depuis HOSTING ;
  virement voulu jamais vu après un jour (signalé une fois). `doctor` résume (`compta/rapprochement`).
- **Tests** : correspondance, fenêtre de temps, montant différent, doublon, intention refusée, issue inconnue confirmée,
  sortie antérieure ignorée, rejeu sans nouvelle alerte, intention jamais vue signalée une fois, portefeuille de membre non
  surveillé, lot noté une ligne par destinataire ; dans le pool : note avant et après malgré la bascule de nœud, issue
  inconnue notée, aucun virement ni connexion sans intention notée.

**Essai réel** (laboratoire, 2026-12-15, `LAB_QEMU.md` § 8) : une transaction primale de 1 Ğ1 du maître ORIGIN vers le
HOSTING de la VM est rapprochée ; le même Ğ1 renvoyé « à la main » avec la clé HOSTING, hors de la station
(`examples/virement_hors_station.rs`), sort orphelin, alerte
au Capitaine et `doctor` en ⚠, au premier passage de l'indexeur.

## 7. Fait (P0.3b, 2026-12-15)

**Intentions publiées entre stations sœurs.** Chaque station publie ses intentions sur les portefeuilles qu'elle partage
avec ses sœurs (ceux de `UPLANETNAME`, pas HOSTING) en **kind 30859 `G1_INTENT`**, signé par son NODE, sur son propre
relai ; le crawl des autres stations les rapatrie (leurs NODE sont lus dans les balises 30850 de la même UPlanet et
ajoutés aux clés suivies, `mesh_kinds` du crawl). Rien n'est écrit sur le relai d'une autre station.

| Événement | `d` | Étiquettes |
|---|---|---|
| intention | identifiant de l'intention | `swarm_id`, `from`, `at`, `state`, `expiration` (+30 jours), un `["to", ss58, centimes]` par destinataire, `memo` et `block` s'ils sont connus |
| repère | `upto:<swarm_id>` | `upto` : tout ce qui a été noté avant cet instant est publié |

Le kind 30859 est lisible par tous (`public_kinds`) : il ne contient que ce que la chaîne rendra public. Le repère avance à
`maintenant − 60 s` ; si une publication échoue, il reste juste avant la première intention non publiée. Chaque intention
est republiée quand son état change (`pending` → `sent`).

**Verdicts** (`g1_intents::judge`) :

| Verdict | Quand | Alerte | Écran |
|---|---|---|---|
| `matched` | une intention, d'ici ou d'une station sœur | non | compté |
| `waiting` | une sœur vivante (balise de moins de 12 h avant le bloc) n'a pas publié jusqu'au bloc + 10 min | non | ⏳ |
| `silent` | la même attente depuis plus d'un jour : station muette ou déconnectée | une fois | 📵 |
| `shared` | non jugeable : clés publiques d'ORIGIN, ou sœur d'ancienne version (sans repère) | non | compté |
| `orphan` | aucune station ne l'a voulue alors que toutes sont à jour, ou portefeuille que seule cette station signe | oui | 🚨 |
| `unseen` (intention) | voulue ici, jamais vue sur la chaîne un jour après, **et l'indexeur a lu au-delà** | oui | ❓ |

Les verdicts `waiting`, `silent` et `shared` sont **réexaminés pendant 7 jours** : une intention reçue tard fait passer la
sortie à `matched` ; une sœur revenue sans l'intention la fait passer à `orphan`. Seuls les changements sont signalés.

**Trois causes distinguées** : une station déconnectée donne `waiting` puis `silent` (nommée) ; un indexeur en retard (son
dernier bloc, lu à chaque copie et gardé dans `kv(coop_ledger, head_at)`, a plus de 15 min) suspend les `unseen` et
s'affiche comme tel ; seule une vraie anomalie donne `orphan` ou `unseen`.

**ORIGIN** : les clés des portefeuilles partagés sont publiques (`UPLANETNAME` = 64 zéros) ; leurs sorties restent `shared`,
sans alerte. Seuls HOSTING et le **NODE** y sont jugés : le NODE est surveillé sur ORIGIN, où `node_sweep` le vide
(sur une UPlanet Ẑen, le NODE n'émet rien).

**Écran** : Économie › Caisse, carte « Rapprochement des virements » (Capitaine seulement, `m-reconcile.js`) : compteurs,
mouvements inexpliqués avec leur portefeuille et la raison, retard de l'indexeur, stations sœurs et jusqu'où elles ont
publié. Rien n'est bloqué. `doctor` passe en ⚠ dès qu'une sortie est `orphan` ou `silent`, ou qu'une intention est `unseen`.

**Laboratoire** : `--no-public-relays` (dans les drapeaux de `lab.sh`) coupe toute publication vers les relais publics
d'ORIGIN, pour qu'une VM ne s'annonce jamais aux vraies stations.

**Tests** : jugement par les sœurs ; publication unique et repère retenu sur refus ; attente puis intention tardive
(`matched`), autre virement (`orphan`) ; station muette signalée une fois ; sœurs d'une autre UPlanet et station elle-même
ignorées ; le crawl demande bien le 30859 aux NODE des sœurs, et seulement des kinds que leur relai livre sans
authentification ; test navigateur de l'écran (`smoke_uplanet.py`, ordinateur et 400 px).

