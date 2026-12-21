# L'IA de la station et de ses membres

Une station donne accès à des modèles d'IA de deux familles, montrées comme telles au membre :

- **Cloud** : un fournisseur joint par Internet avec une clé d'API (OpenRouter, Mistral, Gemini, Anthropic…). *Vos messages
  sortent de la constellation.*
- **uCloud** : un modèle qui tourne sur cette station ou chez un Capitaine ami, joint en boucle locale (Ollama, vLLM,
  directement ou par un tunnel DRAGON ; ComfyUI à part, pour les images). *Tout reste chez vous.*

Le Capitaine décide qui s'en sert, combien, et pour combien de Ẑen par semaine. Écran membre : *Moi › Appareils*, carte
« Intelligence artificielle » (`m-devices.js`) ; écran Capitaine : *Membres* (`m-members.js`).

## Point de départ (1.11)

- Le membre déclare un Ollama (URL) ou une clé Anthropic/Gemini (`src/member_ai.rs`, kind 31903 `d = ai` chiffré pour lui).
  **Rien ne s'en sert** : la déclaration ne fait qu'afficher BRO. BRO n'appelle aucun modèle de langage ; il parle à l'Ollama
  du Capitaine (`--ollama`, API native) pour sa mémoire et les résumés RÊVE.
- Le Capitaine n'a ni clé à partager, ni réglage d'IA par membre (sauf la lecture des documents, `index_members`).
- Aucun écran ne teste une IA ni ne dit ce qu'elle sait faire.

## Les décisions

1. **Par défaut, l'IA du Capitaine est partagée.** Le Capitaine est un membre hébergé : il déclare son IA comme tout membre
   (même stockage chiffré pour lui seul, même carte) et coche « la partager avec mes membres ». Aucune clé n'est jamais
   montrée à un membre ni envoyée hors de la station.
2. **Tout membre peut brancher sa propre clé chez un fournisseur**, à ses frais et hors quota (décision du 2026-12-20). Le droit
   que règle le Capitaine ne porte que sur ce que **la station prête** : son IA, et ses services d'IA locaux (droit `own`).
   Changer de fournisseur demande la clé du nouveau : une clé ne part jamais chez un autre fournisseur. La même fiche chiffrée
   porte la clé Pl@ntNet du membre (`plantnet_key`), qui passe avant celle de la coopérative.
3. **Une adresse uCloud est toujours en boucle locale** (`127.0.0.1`, `[::1]`, `localhost`). Le Capitaine peut donner tout port
   local ; un membre choisit seulement parmi les **offres** de la station : son Ollama (`--ollama`) et les accès ouverts vers
   le modèle de langage d'un ami (`forwards`, services `ollama`, `vllm`). Sans cette règle, un membre ferait parler la
   station à n'importe quel service local (API de Kubo sur 5001, administration…) : c'est une SSRF.
4. **Une adresse cloud est HTTPS et publique**, jointe par `src/fetch.rs` (résolution vérifiée, adresses privées refusées,
   redirections revérifiées). Préréglages : OpenRouter, Mistral, Gemini, Anthropic ; « autre » pour le Capitaine seulement.
5. **Un seul protocole pour les modèles de langage, celui d'OpenAI** (`/v1/models`, `/v1/chat/completions`, `/v1/embeddings`) :
   OpenRouter, vLLM, Ollama (`/v1`), Mistral, Gemini et Anthropic le parlent.
6. **ComfyUI est à part** : il ne discute pas, il crée des images par sa propre API (graphes de travail). Il a son propre
   emplacement, « Créer des images », avec ses offres (ComfyUI de la station ou d'un ami), son test et ses droits ; il n'est
   jamais proposé comme IA de BRO.

## Ce que le test mesure (capacités)

`Tester` interroge le fournisseur et range le résultat (cache, relu à l'ouverture de la carte) :

| Capacité | Comment on le sait |
|---|---|
| joignable, clé valide | `GET /models` (OpenRouter : aussi le crédit restant, `GET /key`) |
| discuter | une réponse courte à `POST /chat/completions`, avec sa latence |
| outils (agir) | `supported_parameters` contient `tools` (OpenRouter), sinon un essai d'appel d'outil |
| voir les images | `architecture.input_modalities` contient `image` (OpenRouter), sinon inconnu |
| vecteurs (mémoire) | un essai de `POST /embeddings` |
| créer des images | ComfyUI joignable, ou `output_modalities` contient `image` |
| contexte, prix | `context_length`, `pricing` (OpenRouter) |

Le membre choisit ensuite un modèle **par rôle** (discuter, voir, vecteurs) dans la liste, au lieu de le taper.

## Ce que l'IA permet (liste montrée au membre)

| Fonction | Il faut |
|---|---|
| Discuter avec BRO | discuter |
| BRO agit pour vous (chercher dans vos fichiers, votre agenda, vos proches) | outils |
| Décrire une photo, lire un document difficile | voir les images |
| Résumer un PDF, une conversation ; la nuit RÊVE | discuter (long contexte) |
| Traduire un message | discuter |
| Créer une image | créer des images |

Sans IA, la station fait déjà en local : recherche par l'image (SigLIP 2), lecture du texte (PP-OCRv6), visages, mémoire
(bge-m3), recherche par le sens (E5).

## Droits par membre (écran Membres)

Pour chaque membre, et une valeur par défaut pour tous :

- **IA prêtée** : `off` (rien de la station), `station` (l'IA partagée du Capitaine, défaut), `own` (en plus, les services
  d'IA de la station en boucle locale) ; sa propre clé chez un fournisseur reste toujours permise ;
- **quota** : jetons par semaine (0 = sans limite) ; au-delà, BRO répond « quota de la semaine atteint » ;
- **prix** : Ẑen par semaine pour l'IA, prélevé avec l'hébergement (`hosting_fee`, journal `ai_fee`, compté par `rents` donc
  par la clôture 3×1/3).

Stockage : `kv` `ai_rights/<hex>` et `ai_rights/default` (état local, comme `hosting_price`). Consommation : table `ai_usage`
(état local : membre, semaine, requêtes, jetons envoyés et reçus, coût annoncé par le fournisseur).

## Routage hybride : la confidentialité d'abord, la puissance ensuite

Quand BRO discute, chaque demande est **classée par ce qu'elle transporte, pas par ce qu'un modèle en devine** :

- **privée** dès qu'elle contient une donnée du membre : contenu ou texte lu du uCloud, messages (chat, Nostr chiffrés),
  carnet, agenda, mémoire de BRO, visages, résultat d'un outil de lecture. Chaque outil marque son résultat ; une
  conversation qui en a reçu un reste privée jusqu'à la fin ;
- **ouverte** sinon (question générale, code, texte collé que le membre déclare publiable).

Règle de bascule :

| Demande | Où elle va |
|---|---|
| privée | uCloud seulement (Ollama ou vLLM de la station, ou d'un ami de la constellation) |
| privée, sans uCloud disponible | refus expliqué, ou accord explicite du membre pour cette fois (« envoyer à MixRoute ? ») |
| ouverte, simple | uCloud s'il répond, sinon cloud |
| ouverte, lourde (résumé long, code, contexte au-delà de celui du modèle local) | cloud |
| image | ComfyUI (uCloud) d'abord, puis un modèle cloud qui crée des images |

Le membre peut durcir la règle (« jamais de cloud ») ; le Capitaine ne peut pas l'assouplir pour lui. L'IA prêtée par le
Capitaine en cloud compte comme du cloud : ses messages partent chez le fournisseur du Capitaine. Chaque réponse dit où elle a
été calculée (🏠 / 🌐).

## Lots

*Faits : 1 (`e765be1`), 2 (`8a58aa5`), 3 (`61ea03f`, puis réponse en flux) et 4 (`61049cb`). Débit : 50 requêtes par minute chez MixRoute pour une clé partagée.*

1. **Moteur et test** : client au format OpenAI (cloud par `fetch.rs`, uCloud en boucle locale seulement), préréglages,
   `Tester` et capacités sur la carte du membre, choix du modèle dans la liste ; tests hostiles (adresse privée, port local
   hors offres, réponse géante, délai).
2. **Partage et droits** : « partager mon IA avec mes membres » (Capitaine), droits `off/station/own` dans *Membres*,
   résolution « quelle IA pour ce membre ».
3. **BRO parle** : discussion par l'IA résolue (puis en flux), **routage hybride** ci-dessus, décompte dans `ai_usage`, quota.
4. **Ẑen par semaine** : prix IA prélevé avec l'hébergement et compté dans la clôture.
5. **uCloud de la constellation et fonctions** : service `vllm` (tunnel DRAGON, `modules.list`), offres des amis proposées,
   outils de BRO, vision, images (ComfyUI).
6. **BRO programmable** (à venir) : des tâches que le membre crée, voit, met en pause ou supprime (« chaque lundi, résume
   mes nouveaux partages ») ; rien d'automatique sans lui ; même routage (en local dès qu'elles lisent ses données).

## Abandonné : un modèle de discussion en ONNX

Écarté (novembre 2026) : la génération demanderait une boucle de décodage que `ort` ne fournit pas, et resterait nettement
plus lente sur processeur que llama.cpp (Ollama). Une station sans IA locale passe par l'Ollama d'un Capitaine ami (tunnel
DRAGON) ou par le cloud, avec le routage hybride ci-dessus.

## Limites connues (2.0)

- Les **outils** (`chercher`, `solde`, `souvenirs`, `noter`) demandent un modèle qui sait les appeler : essais réels, `qwen3:14b`
  réussit (« retiens que mon vélo est bleu » → `noter`, puis « de quelle couleur est mon vélo ? » → `souvenirs` → « bleu ») ;
  `llama3.2` (3B) écrit parfois l'appel en texte (rattrapé quand le JSON est correct) ou le rate. Conseil : 8B et plus,
  famille qwen3 (le choix par défaut la préfère).
- `chercher` cherche aussi dans ce que montrent les photos (vecteurs SigLIP, comme l'écran Fichiers) seulement sur une station
  qui a le modèle de vision.
- La mémoire (`souvenirs`, `noter`) demande le moteur de vecteurs de BRO (Ollama ou bge-m3 local) : sans lui, ces outils ne
  sont pas proposés.
- Le quota est vérifié avant chaque question : celle qui le franchit passe, la suivante est refusée.
- Le drapeau « privée » est tenu par l'écran du membre : un client modifié ne nuit qu'à lui-même.
- Les capacités d'un modèle que le fournisseur ne décrit pas (MixRoute, Ollama) restent « ❔ » jusqu'à l'usage.
