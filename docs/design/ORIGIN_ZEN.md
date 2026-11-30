# ORIGIN / ẐEN — rendre la gestion simple pour le membre et le Capitaine

Compte rendu de travail (session du 29-30 novembre 2026) : ce qui est livré, le problème qui reste, et les idées pour la suite.
Écrit pour les contributeurs d'astroportd ; la décision A/B de la section 5 est à trancher avant d'écrire la suite.

## 1. Livré dans la 2.5.0

| Sujet | Où |
|---|---|
| **Sous-adresses `+texte`** : une adresse déjà prise sur une autre station n'est plus reprise telle quelle ; la station propose `fred+nexus@…`, le titulaire choisit le texte | `astro-lifecycle/src/email_alias.rs`, `src/register.rs` (`EmailElsewhere`, `taken_elsewhere`, `suggest_email`) |
| **`multipass create --tag`** et question interactive en terminal | `src/main.rs` |
| **`captain set <email>`** et bouton **Nommer Capitaine** (*Membres*) ; la station redémarre seule | `Registrar::set_captain`, route `POST /station/accounts/{hex}/captain` |
| **Créer un compte** depuis *Membres* (même inscriptions fermées), avec la proposition `+texte` | `Registrar::register_for_captain`, `POST /station/accounts` |
| **Diagnostic** (`doctor` en lecture seule) et mesure du stockage à la demande dans *Détails techniques* | `doctor::collect`, `GET /station/diagnostic` |

Hors périmètre, volontairement : renommer l'email d'un compte existant ; `repo gc`, `replay`, `bridge-copy` dans l'interface.

## 2. Le problème

Aujourd'hui un membre ne sait pas **où ses données vivent, qui les facture, ni comment changer**. Ce que le code fait :

- Une personne a **une clé et un compte par UPlanet** (formule de clés isolée par constellation) et une **adresse par UPlanet**.
- Seul le **Capitaine** a le sélecteur de plan (`planeSwitch`, `app.js`). Un membre n'a aucun moyen de passer d'un plan à l'autre.
- Les comptes d'une même personne se relient par un lien signé des deux clés (`plane-link`, kind 31903), à demander à la main ; le seul bénéfice visible est le chat.
- Activer une UPlanet ẐEN (hôtel, gîte) est un enchaînement de morceaux : fonder le plan, un domaine par plan, le HTTPS, basculer l'unité systemd de `serve` vers `planes`, redémarrer, et créer le DNS de la seconde adresse.

Côté économie :

- **ORIGIN** : stockage et PAF payés en Ğ1 ; les portefeuilles de la coopérative sont exposés (« piratables »). 1 Ẑen = 0,1 Ğ1.
- **ẐEN** : les MULTIPASS reçoivent des Ẑen selon les euros versés sur OpenCollective, ou versés par un Capitaine qui a accès aux portefeuilles de la coopérative. 1 Ẑen = 1 €.

## 3. Principe proposé

**Chaque MULTIPASS a une UPlanet d'hébergement : la seule qui stocke ses données et les facture.**

- ORIGIN : palier **gratuit et plafonné** (par défaut 10 Go), on fait toujours le prélèvement hébdomadaire, et on peut désactiver le controle de primo transaction (qui n'a de sens que sur une UPlanet Ẑen).
- Au-delà du palier : **passage en Ẑen**.
- Jamais de fichier compté dans deux quotas, ni facturé deux fois.

### Ce que le code porte déjà

- `hosting/default_quota` : quota par défaut des MULTIPASS sans quota propre (lu par `astro_dav::auth`). Fixé à 10 Go, c'est le captaine qui règle.
- `hosting/default_price` (1Ẑ/sem) et prix par compte (`hosting_price/<hex>`) ; la facturation ne coupe **jamais** le service (grâce, suspension : un statut affiché, rien n'est supprimé).
- `zen-credit` (versement par le Capitaine) et la synchro OpenCollective (`/station/oc`) alimentent déjà les comptes ẐEN.
- `bridge::adopt` : adoption **sans copie** de fichiers d'un plan dans un autre (même bassin de blobs). Le sens permis (ORIGIN → plan privé) est exactement celui du passage en Ẑen ; privé → ORIGIN reste refusé (`check_passage`).

### Ce qui manque

1. **Déménager n'est pas copier** : `adopt` ne supprime pas la source. Il faut une suppression côté ORIGIN après vérification, avec corbeille, sinon les fichiers restent comptés dans les deux quotas.
2. **Aucun parcours de paiement côté membre** : tout est aujourd'hui côté Capitaine.
3. **Aucune jauge** de stockage pour le membre, ni de message utile quand le quota est atteint.
4. **Pas d'assistant** d'activation d'une UPlanet ẐEN.
5. **Pas de vue « mes espaces »** pour une personne qui a un compte dans deux UPlanet.

## 4. Parcours cibles

### Le membre — une jauge, pas de « plans »

- **Gratuit** : « 3,2 Go sur 10 Go ». Alerte douce à 80 %. À 100 %, l'envoi est refusé avec la suite : « Pour plus de place, passer en Ẑen ».
- **En Ẑen** : « 12 Go · 1,40 Ẑ par semaine · solde 18 Ẑ ».
- **Un bouton « Passer en Ẑen »** : crée (ou rejoint) le compte Ẑen, propose de l'alimenter (OpenCollective, ou demander au Capitaine), puis déménage les fichiers.
- **« Mes espaces »** (dans *Moi*) : les UPlanet où la personne a un compte, avec le nom que chaque UPlanet s'est donné, un bouton *Ouvrir*, et rien d'affiché tant qu'on n'en a qu'un. Le lien entre les comptes est proposé automatiquement quand la station voit le même email dans deux plans (« C'est bien vous ? »).
- Une première connexion par QR ou PASS dans chaque espace, puis le navigateur s'en souvient. Un lien à usage unique (comme `/welcome`) éviterait de retaper le PASS.

### Le Capitaine — un assistant « Ouvrir un hôtel / un gîte »

Même esprit que `astroportd setup` (constat, cause, remède) : nommer le lieu → proposer l'adresse et **vérifier le DNS et les ports** en disant ce qu'il faut créer chez l'hébergeur de domaine → fonder le plan, régler domaine et HTTPS, basculer l'unité systemd → **un seul redémarrage** → test visible et carte (QR) à donner aux voyageurs. Tout réutilise des routes existantes (`/station/planes/*`).

## 5. Décision à trancher : où vit l'identité ?

Passer en Ẑen crée un **nouveau compte, avec sa propre clé** : le déménagement des données ne déplace pas l'identité. Les amis, contacts et discussions restent dans ORIGIN.

- **A. Migration complète (recommandé).** Le membre devient membre ẐEN ; le compte ORIGIN garde un pointeur « déménagé vers… » (le mécanisme de `locate` fait déjà ce rôle), et `plane-link` rapproche les contacts. Un seul endroit, une seule facture.
- **B. Deux comptes durables.** ORIGIN reste le visage social, ẐEN est le coffre. Plus souple, mais le membre gère deux identités. Cela risque de rendre compliqué l'adoption. 

## 6. Ordre de développement proposé

1. **Jauge et blocage à 100 %**, sur le quota existant, avec le message qui explique la suite. Ne dépend d'aucune décision d'architecture.
2. **Assistant d'activation d'une UPlanet ẐEN** (Capitaine) : c'est ce qui débloque tout le reste.
3. **Parcours d'accueil du voyageur** : le Capitaine crée le compte (déjà possible) et remet un QR ; décider si le compte est temporaire.
4. **« Passer en Ẑen »** : compte, alimentation, puis déménagement (adoption + suppression de la source avec corbeille). `bridge-copy` n'a pas d'écran à part : c'est un geste contextuel.
5. **« Mes espaces »** et liaison automatique des comptes.

## 7. Questions ouvertes

- Choix A ou B (section 5).
- Le voyageur d'un gîte est-il un compte **temporaire** (créé à l'arrivée, effacé après le séjour) ou un membre durable de la UPlanet ẐEN ?
- Qui fixe le palier gratuit : chaque Capitaine (`default_quota`), ou une valeur recommandée par la coopérative ? Comment limiter les comptes multiples pour contourner le plafond (`max_accounts` par station suffit-il) ?
- Le Capitaine peut-il autoriser le passage en Ẑen d'un membre, ou le membre le décide-t-il seul une fois son compte alimenté ?
- Les routes de `bridge::adopt` doivent-elles exiger le lien `plane-link` prouvé plutôt que `--same-person` saisi à la main ?
