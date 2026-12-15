# Succession et révocation des stations (P0.6)

Spécification v1 à éprouver sur le banc. Aucun effet sur les installations en service.
Le § 9.3 de COFFRE_STATION.md fait autorité pour les seuils. Une panne restaure le compte. Un vol fait considérer les clés locales comme exposées.

## Préparation hors ligne

Le titulaire vérifie sur un autre appareil la signature de la distribution de l'outil avec une clé de publication connue par un canal indépendant. Hors réseau, sans page servie par la station, l'outil génère par CSPRNG des secrets indépendants de 32 octets pour A (Capitaine) et S (un par identité). Aucun dérivé de P1, du PASS, du NODE ou de la récupération de station. A signe les décisions. S sert exclusivement à la succession.

L'outil imprime chaque secret sur un support séparé de P1 avec rôle, identifiant public, version et somme de contrôle. Ne jamais scanner ces codes dans la PWA. Vérifier la relecture hors ligne avant enrôlement et conserver une seconde copie physique en lieu sûr. Aucun secret dans les arguments, fichiers temporaires ou journaux. Seuls les clés publiques, engagements et attestations sortent de l'outil. La réimpression de P1 ne reproduit ni A ni S.

## Chaîne de confiance

- Enrôlement en présence du titulaire. Épingler le premier événement signé par NODE et contresigné par A pour la station, par le membre pour son identité. Vérifier l'empreinte hors bande. L'événement contient version, identifiant public du plan, identité logique, clés publiques actuelles, identifiant d'installation aléatoire de 128 bits, génération, engagement suivant, témoins, clé publique A et trois gardiens distincts pour une station. Aucun secret de plan.
- Pour chaque rôle et génération suivante, l'outil tire de S une graine via HKDF-SHA256 avec contexte séparé par version, plan, identité, rôle et génération. Appliquer la dérivation de clés du rôle, puis engager le jeu complet des clés publiques par SHA-256. Employer une sérialisation canonique RFC 8785, champs binaires hex minuscules, générations décimales en chaînes, séparation de domaine par type. Pour un membre, conserver la dérivation des plans depuis la nouvelle racine ORIGIN. Ne jamais communiquer S pour installer une génération.
- Historique append-only. Chaque décision référence le hash du prédécesseur, l'installation visée, la génération, l'action, un identifiant unique aléatoire, l'émission et l'échéance. Tous signent exactement le même contenu canonique, sans les signatures. Les témoins conservent le contenu et signent le hash et leur date de réception. Exiger deux reçus antérieurs de témoins indépendants préenregistrés. Une balise 30850 annonce la tête, elle ne remplace pas l'historique.
- Après panne, rétablir les clés existantes et changer d'installation. Incrémenter la génération d'installation, conserver l'indice de succession tant que les clés ne changent pas. Après vol, révéler uniquement les clés publiques engagées, prouver la possession des nouvelles clés de signature en signant le lien de succession et engager le jeu suivant. Vérifier les reçus, le prédécesseur et l'indice exact avant adoption. La succession seule ne donne aucun droit d'effacement, ni de paiement automatique.
- Deux successeurs incompatibles, historique incomplet ou témoin manquant impliquent un examen humain. Ne jamais départager par le seul horodatage. Informer les amis du conflit sans migrer leurs autorisations. Après validation, conserver le lien historique et demander de renouveler les délégations sensibles.

## Pouvoirs et reprise

Suspension réversible par A. Levée par A sur une décision plus récente visant la suspension. Révocation définitive, modification de A ou du collège et effacement exigent A et deux signatures distinctes sur trois du collège précédent. La révocation est terminale pour l'installation. L'effacement exige une décision distincte, une confirmation explicite et une restauration vérifiée. Aucune action sur le système hôte. Une décision appliquée reste mémorisée après son échéance. Refuser les rejeux, signatures étrangères, mauvais plan, ancienne installation et décisions expirées non appliquées.

Sans quorum, garder les décisions irréversibles indisponibles. Perte de A ou S sans copie de secours : nouvelle identité et nouvelle vérification humaine, aucune succession automatique. P1 + P3 reste la reprise personnelle. En secours, joindre les témoins via une identité temporaire sans accès au coffre. Après vol, prévenir les membres exposés et les aider à renouveler leurs clés individuellement.

## Recette avant activation

Vérifier sur deux implémentations les mêmes vecteurs canoniques et engagements. Tester panne puis vol, deux branches concurrentes, changement du collège, témoin hors ligne, double vote, délai expiré, rediffusion après redémarrage, substitution du plan et réimpression de P1. Une simulation ne publie rien. Le test D doit permettre au Capitaine de contacter un ami avec la nouvelle identité avant la restauration des fichiers.
