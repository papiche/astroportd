# Modèles de site : le guide du codeur

Chaque membre d'une station Astroport a un site web : son dossier `/Public`, servi à `https://<station>/site/<nom>/`. Sans rien
faire, ce site est un **blog** que la station fabrique à partir de ses articles, de ses notes et de ses fichiers publics.

Un **modèle de site** remplace cette page par défaut. C'est un dossier de fichiers statiques (HTML, CSS, JavaScript, images) qui
lit le blog du membre dans **`blog.json`**. Le même modèle sert donc à tous les membres sans rien à remplir. Le membre l'installe
en un geste depuis *Moi › Compte › Ce que je publie › Un modèle pour mon site*, et peut revenir au blog quand il veut.

Ce guide dit ce qu'il faut livrer, comment l'essayer, et comment le proposer.

## Ce qu'un modèle contient

```
mon-modele/
  modele.json     ← obligatoire : nom, licence, aperçu
  index.html      ← obligatoire : la page d'accueil du site
  apercu.svg      ← l'image montrée dans la galerie (svg, png, jpg, webp)
  style.css       ← le reste est libre : sous-dossiers, scripts, polices…
  app.js
```

`modele.json` :

```json
{
  "name": "Carnet",
  "description": "Un blog clair et lisible sur téléphone.",
  "license": "AGPL-3.0",
  "version": "1.0",
  "author": "Votre nom ou pseudo",
  "preview": "apercu.svg"
}
```

| Champ | Obligatoire | Limite |
|---|---|---|
| `name` | oui | 60 caractères |
| `license` | oui | 40 caractères (`AGPL-3.0`, `MIT`, `CC-BY-SA-4.0`…) |
| `description` | non | 300 caractères |
| `version` | non | 20 caractères |
| `author` | non | 80 caractères |
| `preview` | non (recommandé) | chemin d'une image du modèle |

**Limites** (la station refuse au-delà, en nommant le fichier) :

- **256 Kio par fichier**, 60 fichiers, 6 Mio en tout ;
- 4 niveaux de dossiers ; noms en lettres sans accent, chiffres, `-`, `_`, `.` ; pas de fichier caché ;
- extensions : `html htm css js mjs json txt md svg png jpg jpeg webp gif ico woff2 woff`.

Pourquoi 256 Kio : c'est la taille d'**un bloc IPFS** (voir « L'empreinte », plus bas). Compressez vos images (WebP) ; une police
`woff2` d'un seul jeu de caractères tient largement.

## Lire le blog du membre : `blog.json`

Votre page charge `blog.json` à la racine du site. L'adresse est relative : elle marche aussi bien sous `/site/<nom>/` que sous
le nom d'hôte du membre.

```js
const blog = await fetch('blog.json').then(r => r.json());
```

Réponse (format `astroport-blog/1` ; un champ peut s'ajouter un jour, aucun ne disparaîtra) :

```json
{
  "format": "astroport-blog/1",
  "profile": { "name": "Alice", "about": "Boulangère", "picture": "https://…", "banner": "https://…", "website": null },
  "links": { "site": "/site/alice/", "feed": "/site/alice/feed.xml", "files": "/site/alice/files/",
             "app": "https://station/", "register": "https://station/register" },
  "articles": [
    { "slug": "le-levain", "title": "Le levain", "summary": "…", "image": "https://…",
      "published": 1790000000, "updated": 1790000000, "tags": ["pain"], "minutes": 3,
      "url": "/site/alice/blog/le-levain", "json": "/site/alice/blog/le-levain.json" }
  ],
  "notes": [ { "id": "…", "created": 1792000000, "text": "Four allumé", "html": "<p>Four allumé</p>", "tags": [["t", "achat"], ["price", "4.90", "EUR"]] } ],
  "files": [ { "name": "tarifs.pdf", "dir": false, "size": 1234, "mime": "application/pdf", "url": "/site/alice/tarifs.pdf" } ],
  "hello": { "src": "https://station/ui/hello.js", "for": "<clé du membre>" }
}
```

- **Le texte d'un article** est dans `articles[].json` (`blog/<slug>.json`) : les mêmes champs, plus `markdown` et `html`.
- **`tags`** d'une note : seulement `t` (thèmes, dont `achat` et les cases `UMAP_…`), `g` (geohash du quartier, présent
  seulement si le membre l'a ajouté) et `price` (`["price", "4.90", "EUR"]`, monnaies `EUR`, `XCD`, `G1`).
- **`html`** (articles et notes) est déjà **nettoyé par la station** : aucun script, aucun HTML brut écrit par le membre.
  Insérez-le tel quel.
- **Rien de réservé** : un article ou une note réservé à des amis n'apparaît jamais dans `blog.json`, comme sur le blog.
- **`hello`** vaut `null` tant que le membre n'a pas ouvert la bulle « 🙋 Un coup de main ? ». Quand il l'a ouverte, ajoutez-la :

```js
if (blog.hello) {
  const s = document.createElement('script');
  s.src = blog.hello.src; s.defer = true; s.dataset.for = blog.hello.for;
  document.body.append(s);
}
```

- Les pages du blog restent à leur adresse (`/blog/<slug>`, `/notes/`, `/files/`, `/feed.xml`) : vous pouvez y renvoyer pour
  « Lire et répondre » au lieu de tout refaire.

## Ce que votre code peut et ne peut pas faire

Les pages de `/Public` sont servies dans un **bac à sable** (`Content-Security-Policy: sandbox allow-scripts allow-forms …`) :
vos scripts tournent dans une origine opaque. Ils lisent `blog.json` et n'importe quelle ressource publique, mais n'atteignent ni la
session du membre ni l'API de sa station. Pas de cookies, pas de `localStorage` durable : écrivez un site qui s'en passe.

Ce que nous attendons d'un modèle :

- **lisible sur téléphone d'abord** (400 px), cibles d'au moins 48 px ;
- **sombre automatique** (`prefers-color-scheme`) ;
- **aucun pisteur**, aucune police ni script chargé d'un service tiers ;
- un blog vide doit rester beau : « Pas encore d'article », pas une page cassée ;
- en français d'abord (les textes du membre sont dans sa langue).

Le modèle « Carnet » (`site-templates/carnet/`) est un exemple complet, court et commenté.

## L'essayer

1. Copiez votre dossier dans `/Public/modeles/<nom>/` de votre uCloud (glisser-déposer dans *Fichiers*, ou WebDAV).
2. Ouvrez `https://<station>/site/<votre nom>/modeles/<nom>/` : si votre page cherche `blog.json` en remontant les dossiers
   (`blog.json`, puis `../blog.json`…, comme le fait Carnet), elle affiche **votre** blog. C'est aussi la démonstration que les
   membres verront avec « Voir en vrai ».
3. Corrigez, rechargez.

## Le proposer

**Par Nostr, à toute la constellation.** Dans *Un modèle pour mon site › Proposer mon modèle*, choisissez le dossier
(`/Public/modeles/<nom>`) et confirmez. La station calcule l'empreinte, vérifie les limites et publie pour vous un événement
**kind 30857** :

| Tag | Valeur |
|---|---|
| `d` | nom du dossier (une nouvelle proposition du même dossier remplace la précédente) |
| `cid` | l'empreinte du modèle |
| `title`, `summary`, `license` | repris de `modele.json` |
| `url` | adresse publique du dossier, où les stations lisent les fichiers |
| `folder` | chemin du dossier dans votre uCloud (lecture directe si l'installation se fait sur votre station) |
| `t` | `site-template` |

`content` est le **manifeste** lui-même. Les stations de la constellation le recopient, et leurs membres le voient dans leur galerie,
classé par « J'aime » (kind 7, contenu `❤`, tag `a` = `30857:<votre clé>:<d>`). Les « J'aime » comptés sont ceux que la
station connaît.

**Par le dépôt, pour être livré avec astroportd.** Ouvrez une pull request qui ajoute `site-templates/<nom>/`. Les modèles retenus
sont embarqués dans le binaire et proposés sur toutes les stations, même sans réseau. `cargo test site_templates` vérifie qu'ils
respectent les limites.

## L'empreinte : un modèle est un CID IPFS

La station lit votre dossier et écrit un **manifeste** : le nom, la licence… et, pour chaque fichier, son chemin, sa taille et son
**CID**. Le CID d'un fichier est son empreinte IPFS (CID v1, `raw`, sha2-256) : celle que donne
`ipfs add --cid-version=1 --raw-leaves` pour un fichier d'un seul bloc, d'où la limite de 256 Kio. Le **CID du manifeste** désigne
le modèle tout entier : changer un octet d'un fichier change le CID du fichier, donc le manifeste, donc le CID du modèle.

À l'installation, la station télécharge chaque fichier (sur votre station, ou sur toute passerelle IPFS si l'`url` contient
`{cid}`) et **le compare à son CID**. Un fichier qui ne correspond pas fait échouer l'installation : un modèle publié ne peut pas
être modifié en douce, ni par vous ni par un intermédiaire. Pour publier une nouvelle version, modifiez votre dossier et
proposez-le à nouveau : il aura un nouveau CID.

Pour retrouver le CID d'un fichier à la main : `ipfs add -n -Q --cid-version=1 --raw-leaves fichier`.

## À l'installation, chez le membre

Les fichiers du modèle sont copiés dans `/Public`. Ce qui occupait les mêmes chemins, et les fichiers du modèle précédent, sont
**déplacés** dans `/Retirés de Public/modèle remplacé le …/`, jamais effacés. « Revenir à mon blog » range le modèle de la même façon.
