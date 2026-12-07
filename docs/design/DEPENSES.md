# Dépenses de la coopérative : brûler des Ẑen avec justification et quorum

> État : **moteur, API et écran implémentés, pour chaque UPlanet** (`src/expenses.rs`, routes `/api/v1/expenses`, bloc « Dépenses de la coopérative » de la page Constellation ; 9 tests). **Reste** : lecture des dépenses « Approuvées » d'OpenCollective pour Âstro (à la main pour l'instant), renvoi de la note à un Capitaine arrivé après la demande.

## Principe

Payer avec `TREASURY`, `RND`, `ASSETS` ou `IMPOT`, c'est **brûler des Ẑen** : la somme **revient à `UPLANETNAME_G1`** (la coopérative règle la facture en euros par ailleurs ; pour Âstro, c'est la dépense « Approuvée » d'OpenCollective). Le brûlage n'est pas définitif : le maître reste sous la garde de la coopérative.

Rien n'est brûlé sans **justification**, sans **pièce justificative** et sans l'approbation d'un **quorum de Capitaines**. La demande (montant, motif), les votes et la preuve de brûlage sont **publics** ; la **pièce** (facture, ticket de caisse) n'est lue que par les **Capitaines** : elle contient des données personnelles et n'a rien à faire sur le site public.

## Événements (Nostr, publics, rejouables)

Tous en kind 31903 (paramètres d'application, remplaçables), marqués de la clé de la coopérative (`u`), comme l'acceptation de la charte :

| `d` | Signé par | Contenu |
|---|---|---|
| `expense:<id>` | l'auteur (membre ou Capitaine) | `wallet`, `cents` (centimes de Ẑen, multiple de 10), `a` = `30023:<auteur>:<d>` ou `note:<id>` (document réservé aux Capitaines), justification en contenu |
| `expense-vote:<id>` | un Capitaine | `vote` = `approve` \| `reject`, `x` = empreinte de la demande lue |
| `expense-paid:<id>` | la clé de la coopérative | `x`, `wallet`, `cents`, `block` |

- **Le document est réservé aux Capitaines** : une note (kind 1) ou un article du blog **réservé** (NIP-70 `["-"]` : le relai ne le livre qu'à ceux que l'auteur désigne, le site public ne le montre jamais). Le moteur **refuse un document public**. Depuis l'écran, le membre colle un lien `https://` vers la pièce : la station publie une note protégée, signée de lui et adressée (`p`) à chaque Capitaine. Aux autres membres, la liste dit seulement qu'une pièce existe (« pièce réservée aux Capitaines »). Limite connue : un Capitaine qui rejoint après la demande n'a pas reçu la note.
- **L'empreinte `x`** (portefeuille, montant, document, justification) lie chaque vote à ce qu'il a lu : si l'auteur modifie sa demande, les votes ne comptent plus.
- **La preuve `expense-paid`** est signée de la clé de la coopérative, que le crawl suit : toutes les stations la voient, ce qui empêche un second brûlage.

## Quorum

Sous trois Capitaines, un seul suffit. À partir de trois : la majorité, **trois approbations au moins**. Dès trois Capitaines, l'auteur de la demande ne vote pas la sienne ; sous trois, il le peut (sinon un Capitaine seul serait bloqué). Une demande est rejetée quand les refus rendent le quorum impossible. Seules comptent les signatures de Capitaines connus de la station ; le dernier vote d'un Capitaine fait foi.

## Brûlage

Par la station de tour du rôle `EXPENSES` ([`roles.rs`](../../src/roles.rs) : titulaire le lundi, suppléantes mardi et mercredi). Même garde-fous que les autres virements : jamais la réserve de 1 Ğ1, marque écrite **avant** la signature, issue inconnue jamais rejouée, solde insuffisant = la dépense reste approuvée et en attente (le Capitaine est prévenu). Mémo `UPLANET:EXPENSE>G1:<id>:<semaine>`. Si le virement est fait mais que la preuve n'a pas pu être publiée, elle est republiée sans second virement.

Un montant est un **entier de centimes de Ẑen**, multiple de 10 (1 Ẑ = 0,1 Ğ1 : un centime de Ğ1 vaut dix centimes de Ẑ).

## Interface

- **API** : `GET /api/v1/expenses` (tout membre : la liste est publique), `POST /api/v1/expenses` (tout membre : `{ wallet, zen_cents, motive, link }` ; `link` = lien `https://` vers la pièce, que la station range dans une **note réservée aux Capitaines**, signée du demandeur ; ou `doc` = un article du blog déjà réservé), `POST /api/v1/expenses/{id}/vote` (Capitaine : `{ approve }`).
- **Chaque UPlanet Ẑen** a ses dépenses (le service tourne dans le processus de chaque plan, branché à son guichet : `Desk.expenses`) : `?plane=<plan>` sur les trois routes. Lecture publique ; la demande se signe de la clé du membre dans ce plan (`member_in_plane`) ; le vote, de celle du Capitaine de ce plan (`neighbour_helm`).
- **Page Constellation** (sans nouveau module) : sous les quatre tuiles de santé, un volet « Dépenses de la coopérative » : journal (état, approbations sur quorum, lien vers la pièce **pour les Capitaines et l'auteur seulement**), boutons Approuver / Refuser pour les Capitaines, volet « Comment voter ? » (la règle avec le nombre actuel de Capitaines), formulaire de demande, et, sous trois Capitaines, le message « Cette UPlanet n'a que N Capitaine(s) : une approbation suffit. Il en manque M pour la règle complète » (`missing_captains` de l'API). Chaque tuile dit « n dépense(s) à approuver ».

## À faire

1. Âstro : lire les dépenses « Approuvées » d'OpenCollective (API GraphQL `expenses`, jeton de la configuration coopérative, `oc_emission.rs` lit déjà cette API) comme source d'approbation ; l'identifiant OpenCollective va dans le mémo.
2. Un Capitaine qui rejoint après une demande ne reçoit pas la note réservée : renvoyer la note (ou la sceller avec les clés d'étage, `floor_keys`, comme les textes « À la carte » du blog).
