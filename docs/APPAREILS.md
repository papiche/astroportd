# Brancher mes appareils

Trois gestes, une seule fois, et votre station travaille pour vous : vos **contacts** nourrissent la reconnaissance des visages, vos **photos** arrivent toutes seules, vos **fichiers** s'ouvrent comme un disque.

## Le plus simple · l'assistant « 📲 Connecter mon appareil »

Ouvrez votre MULTIPASS **sur l'appareil à brancher** (téléphone ou ordinateur), puis **Moi › Appareils**. L'assistant reconnaît l'appareil (Android, iPhone, Linux, Windows, Mac ; un bouton permet d'en choisir un autre) et le guide en trois étapes, en deux minutes environ :

1. **Un jeton pour cet appareil** : un bouton le crée. Il ouvre vos fichiers, vos contacts et votre agenda, **jamais votre coffre** de mots de passe. Copiez-le : il n'est montré qu'une fois.
2. **L'application et les réglages** : l'application libre à installer, et ce qu'il faut taper (adresse, identifiant, jeton), avec un bouton « Copier » pour chacun.
3. **Vérifier** : l'étape se coche toute seule quand l'appareil joint la station pour la première fois.

Chaque appareil a **son propre jeton** : un téléphone perdu se révoque dans la liste des appareils, sans toucher aux autres ni au jeton principal. L'assistant se masque (« Masquer l'assistant ») et revient par le bouton **📲 Connecter mon appareil** de la carte *Appareils*.

| Appareil | 📁 Fichiers | 👥 Contacts | 📅 Agenda |
|---|---|---|---|
| **Android** | DAVx⁵ (montage WebDAV) | DAVx⁵ | DAVx⁵ |
| **iPhone / iPad** | Documents (Readdle) ou FE File Explorer | Réglages (CardDAV) | Réglages (CalDAV) |
| **Linux** (Mint, Ubuntu, KDE) | Nemo, Nautilus, Dolphin | Thunderbird (ou Evolution, Kontact) | Thunderbird |
| **Windows** | Explorateur ou Cyberduck | Thunderbird | Thunderbird |
| **Mac** | Finder | Contacts | Calendrier |
| **Partout** | l'interface web de la station | l'interface web | l'interface web |

DAVx⁵, Thunderbird, Cyberduck et rclone sont des logiciels libres. Les applications d'Apple et les explorateurs de fichiers de l'iPhone ne le sont pas : ils fonctionnent parce que la station parle les protocoles ouverts.

## À la main

Tout se trouve dans **Moi › Appareils** :

| Ce qu'on vous demande | Où le trouver |
|---|---|
| **Adresse** du serveur | `https://<votre station>/dav` (bouton « Copier ») |
| **Identifiant** | votre adresse (ex. `lea@qo-op.com`) |
| **Mot de passe** | un **jeton d'appareil** (« Ajouter un appareil ») ou le **jeton principal** (replié sous « Avancé : le jeton principal », bouton « Afficher ») |

Le sens des échanges est montré par trois signes :

| Signe | Sens | Pour quoi faire |
|---|---|---|
| ⬆ **Envoi** | l'appareil envoie à la station | sauvegarde automatique des photos d'un téléphone |
| ⬇ **Lecture** | la station donne à l'appareil | une tablette ou un cadre photo qui affiche un album |
| ⇅ **Les deux** | synchronisation | un dossier de travail partagé avec un ordinateur |
| 📱 **Compte complet** | tout, sauf le coffre et le tiroir système `_` | votre téléphone ou votre ordinateur : fichiers, contacts, agenda |

> **Quel jeton ?** Pour **votre** téléphone ou **votre** ordinateur : un appareil **📱 Compte complet** (c'est ce que crée l'assistant). Il voit tout votre uCloud, vos contacts et votre agenda, mais jamais le coffre ni le reste du tiroir système `_` (index de la recherche, mémoire), et se révoque seul. Pour un appareil prêté ou un cadre photo : un jeton confiné à **un dossier** (⬆, ⬇ ou ⇅). Le **jeton principal** ouvre tout, coffre compris, et ne se révoque qu'en le remplaçant partout : gardez-le pour les cas où rien d'autre ne marche.

---

## Avant tout · Je viens de Google ou d'Apple 🚚

**Fichiers › Déménager** (ou « Bien démarrer » dans **Moi**) : choisissez toutes les parties de votre archive Google Takeout (takeout.google.com : Google Photos, Contacts, Agenda, Drive, en « .zip ») ou de votre export iCloud (privacy.apple.com). Photos avec leurs dates, lieux et albums, contacts, agenda et documents arrivent chiffrés ; ce que vous avez déjà n'est pas renvoyé. Faites-le de préférence sur un ordinateur, page ouverte : vous pouvez interrompre et reprendre.

## Étape 1 · Mes contacts ⇅

Vos fiches de contact servent de base à la reconnaissance : quand la station reconnaît un visage, elle le range dans la fiche de la personne.

### Le plus simple : importer un fichier une fois

1. **Exportez** vos contacts en un fichier `.vcf` :
   - **Android** : application *Contacts* › menu ☰ › *Gérer les contacts* › *Exporter* › *Exporter vers un fichier .vcf*.
   - **iPhone** (iOS 16 ou plus) : application *Contacts* › *Listes* › appui long sur *Tous les contacts* › *Exporter*.
   - **Google** : contacts.google.com › *Exporter* › *vCard (pour les contacts iOS)*.
   - **Ordinateur** : Thunderbird, Outlook ou Contacts (macOS) savent tous exporter en vCard.
2. Dans la station : **Proches › Importer un .vcf**. Les doublons sont ignorés.

### Mieux : synchroniser en continu

- **Android** : installez **DAVx⁵** ([F-Droid](https://f-droid.org/packages/at.bitfire.davdroid/) ou Play Store) › *＋* › *Connexion avec une URL et un nom d'utilisateur* › adresse, identifiant, **jeton de l'appareil** (📱 Compte complet). Cochez le carnet *contacts* (et l'agenda). Vos contacts vont et viennent entre le téléphone et la station. Depuis l'assistant, le bouton « Ouvrir dans DAVx⁵ » préremplit l'adresse et l'identifiant ; le jeton, lui, se colle (il ne passe jamais dans une adresse).
- **iPhone** (le plus simple) : dans l'assistant, choisissez *🍎 iPhone / iPad* puis **⬇ Installer le profil** : Safari télécharge un profil de la station (contacts et agenda d'un coup). *Réglages › Profil téléchargé › Installer* ; quand le mot de passe est demandé, collez le jeton de l'appareil. Le profil ne contient aucun mot de passe. Il marche aussi sur Mac (*Réglages Système › Profils*).
- **iPhone** (à la main) : *Réglages › Contacts › Comptes › Ajouter un compte › Autre › Ajouter un compte CardDAV*. Serveur : le nom de la station seul (ex. `qo-op.com`) ; utilisateur : votre identifiant ; mot de passe : le jeton de l'appareil. Pour l'agenda, même chemin avec *Ajouter un compte CalDAV*.
- **Ordinateur** : [Thunderbird](https://www.thunderbird.net/) › *Nouveau carnet d'adresses › CardDAV* › adresse de la station ; *Nouvel agenda › Sur le réseau* pour l'agenda. Sur Mac : *Réglages Système › Comptes Internet › Ajouter un autre compte › CardDAV* (puis *CalDAV*), type *Manuel*.

## Étape 2 · Mes photos ⬆

Créez d'abord un **jeton d'appareil** dans **Moi › Appareils** : nom « Téléphone de Léa », dossier `/Photos/Téléphone de Léa`, droits **⬆ Envoi seul**. Copiez-le : il n'est montré qu'une fois.

- **Android** : **FolderSync** ou **PhotoSync** › nouveau compte *WebDAV* (adresse, identifiant, jeton d'appareil) › synchronisation *vers le serveur* du dossier `DCIM/Camera`, programmée chaque nuit ou à chaque photo.
- **iPhone** : **PhotoSync** › *Réglages › Configurer › WebDAV* (mêmes informations) › *Transfert automatique* : chaque nouvelle photo part vers la station.
- Les photos arrivent chiffrées. La station y cherche les visages et, si la recherche est activée, le texte et le contenu de l'image.

## Étape 3 · Mes fichiers comme un disque ⇅

- **Windows** : *Explorateur › Ce PC › Ajouter un emplacement réseau* › adresse `https://<votre station>/dav` › identifiant et jeton de l'appareil. Ou [Cyberduck](https://cyberduck.io/), libre : nouvelle connexion *WebDAV (HTTPS)*.
- **macOS** : *Finder › Aller › Se connecter au serveur* (⌘K) › `https://<votre station>/dav`. Voir aussi [le guide macOS](MACOS.md).
- **Linux** : gestionnaire de fichiers (Nemo, Nautilus) › `Ctrl + L` › `davs://<votre station>/dav/` › identifiant et jeton ; `Ctrl + D` le garde en favori. Dolphin (KDE) : `webdavs://<votre station>/dav/`.
- **Android** : DAVx⁵ ajoute aussi le uCloud dans l'application *Fichiers* (onglet *Montages WebDAV*).
- **iPhone** : l'application *Fichiers* ne sait pas monter WebDAV ; utilisez **Documents** (Readdle) ou **FE File Explorer**, qui s'y ajoutent ensuite comme emplacement.

Le dossier **Public** est votre site : ce que vous y déposez est lisible par tous.

<a id="hors-connexion"></a>
## Hors connexion · une copie locale avec rclone 🔄

Un montage WebDAV lit les fichiers **à distance** : sans réseau, plus rien. Là où la connexion va et vient, gardez sur l'ordinateur une **copie synchronisée** des dossiers importants avec [rclone](https://rclone.org/) (libre ; Linux, Windows, Mac).

1. Créez un appareil **📱 Compte complet** (ou ⇅ confiné au dossier à synchroniser) dans **Moi › Appareils**.
2. `rclone config` › *n* (nouveau) › nom `ucloud` › type `webdav` › url `https://<votre station>/dav/` › vendor `other` › user : votre identifiant › mot de passe : le jeton (rclone le range chiffré dans sa configuration ; ne le tapez jamais dans une ligne de commande).
3. Première fois : `rclone bisync ucloud:Documents ~/uCloud/Documents --resync`.
4. Ensuite, à la main ou programmé (cron, Planificateur de tâches) : `rclone bisync ucloud:Documents ~/uCloud/Documents`.

Un fichier modifié des deux côtés entre deux passages n'est pas écrasé : rclone garde les deux versions (suffixes `.conflict1`, `.conflict2`) et vous choisissez. Une suppression se propage : commencez par `--dry-run` pour voir ce qui va bouger. La corbeille de la station garde 30 jours ce qui est supprimé côté uCloud.

## Bonus · Publier depuis « Partager » ✍️

Ajoutez la station à l'écran d'accueil (menu du navigateur › *Ajouter à l'écran d'accueil* ou *Installer l'application*). Ensuite, depuis la galerie, le navigateur ou n'importe quelle application : **Partager › Astroport**. Vous choisissez alors : **🔒 Ranger en privé** (un lien devient un favori de **Fichiers › Favoris**, les photos et textes vont dans le dossier de votre choix, chiffrés) ou **📰 Publier sur mon blog** (une note). Rien ne part sans votre geste.

- **Android** (Chrome, Edge, Samsung Internet) : fonctionne dès l'installation.
- **iPhone** : Safari ne propose pas encore les applications web dans « Partager » ; copiez le lien ou ajoutez la photo depuis **Mon blog › 📷 Images**.

## Si ça ne marche pas

- **« Identifiant ou mot de passe refusé »** : recopiez le jeton avec le bouton « Copier » ; s'il a été remplacé, l'ancien ne marche plus.
- **Le jeton d'appareil ne voit pas mes contacts** : un jeton confiné à un dossier ne voit que ce dossier. Créez un appareil **📱 Compte complet** (l'assistant le fait pour vous).
- **L'étape « Vérifier » ne se coche pas** : l'appareil n'a pas encore joint la station. Vérifiez l'adresse (avec `/dav` à la fin), recopiez le jeton avec « Copier », puis lancez une synchronisation dans l'application.
- **Le coffre n'apparaît pas** : voulu. Le coffre de mots de passe ne s'ouvre qu'avec le jeton principal.
- **Rien n'arrive** : regardez dans **Moi › Appareils** la date du « dernier envoi » de l'appareil.
- Toujours bloqué ? Votre Capitaine est là pour ça.
