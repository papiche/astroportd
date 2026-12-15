# Interface cryptographique commune (`keyops`) — P0.5

Mis en œuvre le 2026-12-15. Prépare `astro-keyd` (COFFRE_STATION.md § 14.4, P1.4) : le code applicatif ne lit plus les
secrets, il **demande** une opération. Une seule interface juge chaque demande sur quatre points à la fois :

- **qui** la fait (canal et compte de l'appelant, § 1) ;
- **quoi** : signer tel kind, déchiffrer, virer ou promettre des Ğ1 — et une signature ne sert qu'à **son but** (§ 3) ;
- **pour quel compte et quelle UPlanet** : la clé visée, et le plan servi par le processus (`astro_core::keyops::plane`,
  posé dès que le `swarm_id` est connu) ;
- **dans quelles limites** : débit par minute et montant engagé sur 24 h (§ 2).

Aujourd'hui l'interface s'exécute dans le processus de la station ; en P1.4 elle passera derrière un service isolé, sous un
autre utilisateur, et l'appelant devra alors prouver son canal.

## 1. Qui demande

L'appelant voyage avec la tâche asynchrone (`astro_core::keyops::scope`, `current`) : chaque entrée pose son canal, et
toute opération faite pendant ce traitement le connaît.

| Canal | Posé par | Compte |
|---|---|---|
| `station` | défaut : toute tâche de fond (primales, règlements, nuit de 20h12, rapprochement…) | — |
| `web` | `astro_ui::web::tag_caller`, sur le routeur complet de la station | ajouté à l'authentification (`Authed`, `who`) |
| `dav` | le même intergiciel, pour `/dav` et `/.well-known/{carddav,caldav}` | — |
| `bro` | `astro-bro` (`BroBus::handle`), autour de l'exécution d'une commande | l'expéditeur |
| `agent` | `src/agents.rs`, autour de chaque appel d'outil MCP | le membre propriétaire de l'agent |
| `plugin` | — (un plugin Wasm n'a aucune capacité : il ne peut rien demander) | — |
| `cli` | `main.rs`, toute commande sauf le démon (`serve`, `planes`) | — |

Une tâche lancée à part (`tokio::spawn`) n'hérite pas du canal : elle est une tâche de la station. C'est voulu : une
requête qui confie un travail à une tâche de fond ne lui transmet pas son droit.

## 2. Ce qui est permis

Une seule fonction, `astro_core::keyops::policy`, lue avec cette table (les deux doivent rester d'accord) :

| Opération | station, cli | web | dav | bro | agent | plugin |
|---|---|---|---|---|---|---|
| virement Ğ1, promesse d'île | oui, 120 / min | oui si compte authentifié, 10 / min par compte ; **1 000 Ğ1 / 24 h** par membre (pas pour le Capitaine) | **non** | **non** | **non** | **non** |
| signer avec la clé du NODE | oui | oui | oui | oui | **non** | **non** |
| déchiffrer pour le NODE | oui | oui | oui | oui | **non** | **non** |
| signer / déchiffrer pour un compte, ouvrir un uCloud | oui | oui | oui | oui | oui | **non** |

Les refus sont des principes, pas des réglages : un agent, BRO, un plugin et WebDAV peuvent être manipulés par un contenu
reçu (page lue, message, fichier déposé) et aucun n'a de raison de payer. Les débits sont des garde-fous contre une boucle,
très au-dessus d'un usage normal (un lot de virements compte pour une demande). Le plafond de 1 000 Ğ1 par 24 h borne ce
qu'une session web volée viderait ; virements et promesses d'île comptent ensemble. Le Capitaine (ventilation, dépenses
votées) et les tâches de la station n'ont pas de plafond de montant : la sécurité reste invisible au quotidien.

**Trois règles tenues** : rien de nouveau à l'installation (ni gardien, ni TPM, ni mot de passe) ; tout se juge sur la
station seule, sans réseau — une île autorise ses promesses et leur règlement (tâche de la station) comme d'habitude ;
aucune dérivation, aucun portefeuille, aucune identité ne change (l'interface juge, elle ne dérive rien).

## 3. Où l'interface est appliquée

- **Promesses d'île** (`island::Island::pay_once`) : demandent `G1Promise` avant de signer la promesse ; leur règlement en
  Ğ1, au retour de la chaîne, est un virement de la station.
- **Signatures par but** (`astroportd::keyops::LocalNode`, `Member`) : la clé du NODE ne signe que sa balise (`Beacon`) ou
  le registre des intentions **de son plan** (`Ledger(swarm_id)`, un seul `swarm_id`, égal à la UPlanet du processus) ; la
  clé d'un membre ne signe que ses publications web (ni paiement `+N`, ni message privé, ni événement de station), son
  profil, ou son DID rattaché à sa station. Chaque signature est aussi jugée selon l'appelant (un agent IA n'obtient jamais
  la signature du NODE) ; elle n'est pas journalisée (trop fréquente, sans argent), un refus revient à l'appelant.
- **Virements Ğ1 : tous.** Le journal des intentions (`g1_intents::DbIntents::before`) est le seul passage du pool RPC ; il
  demande `G1Transfer` avant de noter l'intention. Un refus arrête le virement **avant toute signature**, et chaque intention
  garde son demandeur (`g1_intents.caller` : `station`, `web:ab12cd34`…).
- **Décision en SQL** (`astroportd::keyops::authorize`) : dans une seule transaction, compter les demandes permises de la
  dernière minute pour ce canal, ce compte et cette opération, puis noter la nouvelle ; deux demandes simultanées ne passent
  pas toutes deux sous la limite.
- **Journal** `keyops_log` (état local, 30 jours) : heure, canal, compte, UPlanet, opération, cible, montant, décision,
  raison. Le plafond de montant s'y lit dans la même transaction.
- **`doctor`** : `cles/demandes` passe en ⚠ dès qu'une opération a été refusée ces 7 derniers jours.

Les autres signatures, le déchiffrement et l'ouverture d'uCloud ont leur jugement, mais **ne passent pas encore** par
l'interface : ils lisent leurs clés directement. C'est l'objet du recensement.

## 4. Recensement des lectures directes

`tests/keyops_census.rs` compte, fichier par fichier, les lignes de code de production qui lisent un secret directement
(`secret.NODE`, `.secret.dunikey`, `secret.nostr`, `secret.june`, `Dunikey::parse`, `read_secret`, `.ssss`) : **49 lectures
dans 20 fichiers** au 2026-12-15, dont 12 dans `astro-lifecycle/src/ylevel.rs` (rituel Y-Level de `init`) et 4 dans
`secrets_audit.rs` (inventaire, qui nomme les fichiers sans les ouvrir). C'est un **cliquet** : une lecture nouvelle, ou un
fichier qui en gagne une, fait échouer la CI ; une lecture retirée doit l'être aussi de la table.

## 5. Suite

- **P1.1** : le coffre local remplace la lecture des fichiers en clair ; chaque lecture recensée devient une demande
  (`SignNostr`, `Decrypt`, `OpenUcloud`), en commençant par la clé du NODE et les portefeuilles coopératifs.
- **P1.4** : `astro-keyd` sert la même interface par un socket Unix ; le canal n'est plus déclaré par l'appelant mais
  établi par le service (identifiant du processus, jeton par canal).
- Plafond journalier réglable par le Capitaine quand l'écran *Sécurité* le montrera (aujourd'hui une constante).
- **P1, secours hors ligne** : un Capitaine isolé qui oublie son PASS a besoin de 2 gardiens, peut-être injoignables
  pendant une coupure ; prévoir une récupération personnelle hors ligne (COFFRE_STATION.md).
