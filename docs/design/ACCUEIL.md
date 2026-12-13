# Accueil en direct : « 🙋 Un coup de main ? »

> État : **lots 0 à 5 livrés** (voir § 9) ; restent à essayer sur de vraies stations la visio derrière un NAT et le débordement entre deux stations réelles. Prolonge `src/cosurf.rs` (Naviguer ensemble, `SESSION_AGENT.md` § 11),
> `m-call.js` (visio) et `src/register.rs` (inscription).

## 1. Objectif

Un visiteur **sans compte**, sur une page de la station (`/register` d'abord, puis le site `/Public` d'un membre, puis tout site
qui intègre le module), peut demander de l'aide à un **membre volontaire** (un « accompagnant ») et être guidé en direct, sans
quitter sa page et sans jamais montrer ses secrets.

Aujourd'hui le cosurf suppose deux membres amis : la personne aidée ouvre un navigateur jetable **sur sa station** et invite.
Ça ne convient pas à l'inscription : le visiteur n'a pas de compte, il perdrait la page qu'il remplit, et l'accompagnant verrait
s'afficher ses clés, son PASS et sa carte de secours dans l'image du navigateur distant.

## 2. L'échelle : on ne monte d'un barreau qu'avec l'accord du visiteur

| Barreau | Ce qui se passe | Où |
|---|---|---|
| ① **Écrire** | messages texte, aucun compte | la page courante |
| ② **Guider** | même page publique des deux côtés : pointeur, surlignage, défilement suivi, étape du formulaire (jamais les valeurs) | la page courante |
| ③ **Montrer** | le visiteur partage **son** onglet (WebRTC `getDisplayMedia`) ; l'accompagnant pointe, le pointeur est dessiné chez le visiteur | la page courante |
| ④ **Naviguer ensemble** | le navigateur prêté de `cosurf.rs`, pour un site extérieur | panneau du module, ou l'application |
| 📹 Visio | en option à partir de ② | à côté |

**Règle d'or : le secret reste là où il est tapé.** ② et ③ gardent le visiteur dans son propre navigateur : ses mots de passe
ne quittent pas sa machine. ④ (où l'on tape dans le navigateur d'une station) reste entre amis réciproques.

**Moments privés** : un champ `type=password`, `autocomplete=*password|one-time-code`, ou tout élément sous
`[data-hello-private]` coupe ② et ③ ; le visiteur voit « Moment privé : votre accompagnant ne voit pas cet écran ».
L'écran de résultat de `/register` (PASS, clés, carte) est privé.

## 3. Nouvel onglet ou page courante

- Page qui porte le module : **page courante**. La salle survit aux changements de page (`sessionStorage` : salle + jeton).
- Autre site qui porte le module : passage par le fragment `#hello=<salle>.<jeton>` (jamais envoyé au serveur).
- Site sans module : ③, ou ④ entre amis.
- ④ s'ouvre dans le panneau du module (plein écran sur téléphone, « Revenir à ma page »), jamais dans un onglet ouvert sans geste.
- Invitation entre amis depuis le chat : inchangée (`#/cosurf?id=…`).

## 4. Qui a droit à quoi

| Relation | ① | ② | ③ | 📹 | ④ |
|---|---|---|---|---|---|
| Amis réciproques (N¹) | ✓ | ✓ | ✓ | ✓ + relais TURN | ✓ (prendre la main compris) |
| Membres de la station, pas amis | ✓ | ✓ | ✓ | ✓ | ✗ |
| Visiteur ↔ accompagnant volontaire | ✓ | ✓ | ✓ (à l'initiative du visiteur) | ✓ (TURN borné à la salle) | ✗ |
| Agent (MCP) | texte étiqueté « réponse automatique » | sur proposition | ✗ | ✗ | accord `agents` existant seulement |

Le contrôle « amis réciproques » est fait **par le serveur** (`crate::friends::mutual`), jamais par l'écran seul.

L'accompagnant se présente par le nom de son profil, **jamais par son e-mail** (`crate::friends::display_name`, sans repli sur
l'e-mail face à un visiteur). Aucun enregistrement : le journal `audit.hello` garde l'ouverture, la prise en charge et la fin,
jamais le texte des messages.

## 5. Le module `hello.js`

```html
<script src="https://<station>/ui/hello.js" defer
        data-topics="Que mettre comme e-mail ?|C'est quoi le PASS ?|Je n'ai pas d'e-mail"></script>
```

- Élément `<astro-hello>` en Shadow DOM, styles par `<link>` vers `/ui/hello.css` (aucun style en ligne : compatible avec la
  CSP `default-src 'none'` de la station). Aucune dépendance. Budget : **< 12 Ko gzip** (vérifié par `crates/astro-ui/src/web.rs`).
- La bulle n'apparaît **que si un accompagnant est disponible** ; sinon rien (station) ou « Laisser un mot » (site d'un membre
  qui a ouvert sa bulle). Jamais de bouton qui ne mène nulle part.
- `data-for="<clé>"` : le site d'un membre. Lui seul répond (`kv` `hello_site`), sa ligne à coller est donnée par l'écran
  *Accueillir* (« Sur mon site ») ; le blog `/Public` la porte de lui-même.
- Guidage, écran partagé et visio : `hello-live.js` (avec `call-core.js`, cœur WebRTC partagé avec `m-call.js`), chargé
  **seulement** quand le visiteur les accepte. Ces deux modules sont servis avec `Access-Control-Allow-Origin: *` (importés
  depuis d'autres sites).
- Fenêtre de guide de l'accompagnant : la même page avec `#hello-guide=<salle>` ; elle parle à l'écran *Accueillir* qui l'a
  ouverte par `postMessage` (même origine), sans connexion propre. Un toucher **montre** (rien n'est cliqué, aucun champ ne
  garde le focus).
- À 400 px, si la page ne peut pas défiler assez pour dégager l'endroit montré, le panneau se réduit en bulle.
- Sujets en un toucher (`data-topics`), une ligne libre, puis l'attente annoncée honnêtement.
- Témoin « en direct » permanent et bouton **Arrêter**.

## 6. Le serveur : `src/hello.rs`

État **local et éphémère** (rien de rejouable : des salles en mémoire, plus le journal d'audit).

| Route | Qui | Rôle |
|---|---|---|
| `GET /api/v1/hello/status` | public | `{ open, helpers, names }` : y a-t-il quelqu'un ? (3 prénoms au plus) |
| `POST /api/v1/hello/knock` | public, borné par adresse | `{ topic, text, page, lang }` → `{ room, token, until }` ; sonne les accompagnants |
| `GET /api/v1/hello/events` | jeton (`Authorization: Bearer`) | flux SSE : `state`, `msg` |
| `POST /api/v1/hello/say` | jeton | message du visiteur |
| `POST /api/v1/hello/leave` | jeton | le visiteur s'en va |
| `GET /api/v1/hello` | membre | disponibilité, file d'attente, salles prises |
| `POST /api/v1/hello/available` | membre | `{ on }` : « Je suis disponible pour accueillir » |
| `POST /api/v1/hello/take` | membre disponible | prendre une demande (le premier qui la prend l'a) |
| `POST /api/v1/hello/reply`, `/end` | l'accompagnant de la salle | répondre, terminer |
| `GET /api/v1/hello/watch?room=` | l'accompagnant de la salle | flux SSE : `state`, `msg`, `guide`, `view`, `rtc` |
| `POST /api/v1/hello/guide` | l'accompagnant | `{ room, on }` : propose (ou arrête) le guidage → `asked` |
| `POST /api/v1/hello/consent` | jeton | `{ on }` : le visiteur accorde (ou retire) le guidage → `on` |
| `POST /api/v1/hello/view` | jeton, guidage accordé | où en est le visiteur : `{ path, el, label, scroll, filled, valid, step }` ou `{ private }` |
| `POST /api/v1/hello/point` | l'accompagnant, guidage accordé | `{ room, el }` ou `{ room, x, y }` (écran partagé) |
| `POST /api/v1/hello/signal`, `/helper-signal` | jeton / l'accompagnant | WebRTC : `offer`, `answer`, `hangup`, `ask`, `refuse` ; `media` : `visio` ou `screen` |
| `GET /api/v1/hello/ice` | jeton, salle prise | STUN de la station, identifiants TURN `hello-<salle>` valables jusqu'à l'échéance |
| `POST /api/v1/hello/befriend` | compte (Basic) + `{ token }` | « Garder le contact » : amitié réciproque avec l'accompagnant (salle en cours ou finie depuis < 30 min, une fois) |
| `POST /api/v1/hello/site` | membre | `{ on }` : la bulle de son site |
| `POST /api/v1/hello/note` | public, borné par adresse | `{ for, text, contact?, page }` : mot laissé (50 au plus par membre) |
| `POST /api/v1/hello/notes/delete` | membre | `{ id }` |
| `POST /api/v1/hello/bot` | Capitaine | `{ on }` : BRO répond aux visiteurs qui attendent (coupé par défaut) |

Le flux du visiteur porte aussi `guide`, `point` et `rtc`. Le guidage passe par trois états : `off` → `asked` (proposé par
l'accompagnant) → `on` (accordé par le visiteur, qui peut le retirer à tout instant). La station réduit tout état de guidage
à ses champs permis : une valeur tapée ne passe jamais, même si un module modifié l'envoyait. 30 signaux en direct par seconde
et par salle au plus.

Le jeton du visiteur (256 bits) n'est gardé que sous forme d'empreinte SHA-256 ; il passe en en-tête, jamais dans l'adresse
(le module lit le flux SSE par `fetch`, pas par `EventSource`).

Bornes (constantes de `hello.rs`) : 3 demandes par adresse et par 10 min, 20 visiteurs en attente, salle d'une heure au plus et
fermée après 10 min sans personne à l'écoute, 1 000 caractères par message, 300 messages par salle, 3 salles par accompagnant.

L'accompagnant reçoit les demandes et les messages par le **flux d'activité** de l'application (`ActivityBus::publish_to`,
genre `hello`) : pas de second canal. Est disponible celui qui l'a choisi **et** dont l'application est ouverte
(`ActivityBus::is_listening`).

Origines : les routes du visiteur répondent à toute origine (sans cookie : le jeton est en en-tête). Une demande **sans** `for`
(visiteurs de la station) n'est acceptée que depuis une page de la station (`Origin` absent ou de même hôte) ; depuis un autre
site, la demande ne va qu'au membre désigné par `for`, s'il a ouvert sa bulle. Le blog `/Public` garde son bac à sable (origine
opaque, aucun accès aux cookies de la station) ; sa CSP n'autorise que le script et les appels de l'application
(`public_blog::csp_with_bubble`). La preuve de travail n'a pas été nécessaire : la limite par adresse suffit pour l'instant.

## 6 bis. Lot 5 : stations sœurs, BRO, agents

**Débordement vers les stations sœurs** (`src/hello_p2p.rs`, service P2P `hello`, `/x/hello-<PeerID>`). La salle reste
toujours sur la station du visiteur (A) : rien de lui ne s'écrit ailleurs. Une **sœur de confiance** est une station de la même
UPlanet (balise 30850 au même `swarm_id`, vue depuis moins de 7 jours) **signée par une clé du cercle social** de A
(`social_graph` N1/N2), décidé en SQL ; la station qui parle est celle du flux libp2p, jamais une déclaration.

- Toutes les 30 s, A demande à ses sœurs `status` (leurs accompagnants **d'ici seulement**) et `waiting` (leurs demandes
  offertes). La bulle de A s'ouvre si une sœur a quelqu'un (relevé de moins de 90 s).
- Une demande de A est **offerte** (`ring` immédiat, puis `waiting`) si personne n'accueille sur A, ou si personne n'a répondu
  en 90 s (`OVERFLOW_SECS`). Jamais une demande du site d'un membre (elle est à lui seul).
- Un volontaire de B la voit dans **Ils attendent** (« station voisine ») et la prend : B envoie `take` à A, qui inscrit
  comme accompagnant `"<PeerID de B>/<clé>"` (une clé d'ici n'a jamais de `/`) et dit `taken` aux autres sœurs. Ensuite chaque
  geste de B (`say`, `end`, `guide`, `point`, `signal`, `summary`, flux `watch`) passe à A par le maillage, où il est vérifié
  contre cet accompagnant composé : une autre station ne peut pas parler à sa place.
- **Anti-cascade** : une station ne montre à ses sœurs que **ses** visiteurs et ne compte que **ses** accompagnants.
- « Garder le contact » avec un accompagnant de B : A envoie `friend` à B, qui fait l'amitié chez lui (`Invites::befriend`),
  une seule fois et seulement pour la salle que son membre a prise.
- Bornes : 16 sœurs, 32 demandes et 16 flux en même temps, 15 s par demande, lignes de 192 Kio.

**BRO premier répondant** (Capitaine, `POST /api/v1/hello/bot`, coupé par défaut). Un visiteur attend depuis 20 s sans
réponse : BRO répond en quelques phrases avec l'IA que le Capitaine a réglée pour lui-même (`MemberAi::routes`), au plus 3 fois
par salle et seulement après un nouveau message du visiteur. Il se tait dès qu'un membre prend la salle. Son message porte
`from: "bot"`, `auto: true` : le visiteur lit « BRO · réponse automatique ». Consigne (`hello::bot_messages`) : ne jamais
demander de mot de passe, de code, de PASS ni de carte de secours, ne rien inventer, dire qu'un membre arrive.

**Agents** (MCP, `src/agents.rs`) : `accueil_liste`, `accueil_prendre`, `accueil_repondre`, `accueil_terminer`. L'agent agit
pour un membre **déclaré disponible pour accueillir** ; ses réponses portent `auto: true` (« réponse automatique » chez le
visiteur, « Votre agent » chez le membre). Ni guidage, ni écran, ni visio, ni navigation ensemble. Journal `audit.agent`, sans
le texte.

## 7. La boucle

À la fin d'une inscription accompagnée : « Marie vous a aidé. **Garder le contact ?** » → amitié réciproque (kind 3 des deux
côtés, `Invites::befriend`). Le nouveau membre a son premier ami N¹ : le pare-feu social ne le laisse plus seul. Ce n'est
**pas** une rencontre prouvée (30855) : c'est une amitié, sans preuve de présence.

## 8. Sécurité : un test hostile par surface

- `cosurf` : un invité qui n'est pas ami réciproque (suivi sans retour, clé inconnue) est refusé par le serveur.
- `hello` : jeton faux ou d'une autre salle refusé ; débordement de la file et de la limite par adresse refusé ; un membre non
  disponible ne prend rien ; une salle déjà prise ne se reprend pas ; message trop long refusé ; texte de contrôle nettoyé.
- `hello_p2p` : une station hors du cercle social ou d'une autre UPlanet n'est pas une sœur ; une sœur ne parle pas au nom de
  l'accompagnant d'une autre, ne prend pas une demande non offerte, n'obtient l'amitié qu'une fois.
- Le module n'utilise jamais `innerHTML` (règles de `crates/astro-ui/tests/`).

## 9. Lots

| Lot | Contenu | Vérification | État |
|---|---|---|---|
| 0 | Amitié réciproque vérifiée par le serveur dans `CoSurf::create`, nom du profil plutôt que l'e-mail, règle unique `src/friends.rs` | une clé inconnue est refusée | fait |
| 1 | `hello.rs`, module texte (①), écran *Accueillir* de l'accompagnant, intégration à `/register` | un visiteur sans compte parle à un accompagnant, à 400 px (`tests/browser/smoke_hello.py`, `ui_e2e` `a_visitor_without_account_gets_a_hand_from_a_volunteer`) | fait |
| 2 | Guider (②), moments privés, « Garder le contact » | le PASS n'apparaît jamais chez l'accompagnant (`hello.rs` `guiding_needs_the_visitors_consent_and_never_carries_values`, `ui_e2e` `guiding_a_visitor_and_keeping_in_touch_over_http`, `smoke_hello.py`) | fait |
| 3 | `call-core.js` partagé avec `m-call.js`, visio et partage d'onglet (③), TURN borné à la salle | signalisation et TURN testés (`webrtc_signals_cross_the_room_and_turn_is_scoped_to_it`) ; **appel réel derrière un NAT : à essayer sur une vraie station** | fait |
| 4 | Bulle du site d'un membre (blog `/Public` d'office, autres sites par une ligne à coller), « Laisser un mot » | un inconnu laisse un mot depuis le blog sous sa vraie CSP (`smoke_hello.py`) | fait |
| 5 | Débordement vers les stations sœurs (service P2P `hello`), BRO premier répondant, outils MCP `accueil_*` | deux stations reliées par un maillage simulé (`nobody_here_a_sister_station_helps_and_the_visitor_keeps_in_touch`, `a_request_with_someone_here_is_not_offered_too_early`), sœurs de confiance seulement (`hello_p2p` `only_beacons_of_the_same_uplanet_signed_by_the_social_circle_are_sisters`), BRO (`bro_answers_a_waiting_visitor_only_when_the_captain_allows_it`), agent (`an_agent_welcomes_visitors_only_for_a_volunteer_and_says_it_is_automatic`), écrans (`smoke_hello.py`) ; **entre deux vraies stations : à essayer** | fait |
