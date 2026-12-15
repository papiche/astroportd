# Rotation du transport d'un plan privé

P0.7 conserve trois rôles distincts.

- UPLANETNAME reste la racine historique lue dans le fichier de --swarm-key. Conserver ce fichier à l'identique pour retrouver les mêmes comptes, formules et portefeuilles.
- UPLANET_ID est l'empreinte publique stable déjà calculée par coop_config::fingerprint. Le champ historique swarm_id des événements reste l'adresse du maître pour préserver les échanges existants.
- SWARM_PSK sert uniquement à libp2p. Pour une station privée autonome, ajouter à la commande serve l'option --swarm-psk /chemin/absolu/swarm.psk. Même format que swarm.key, autre secret aléatoire, permissions 0600. Un chemin explicite illisible, vide ou nul doit échouer sans réutiliser la racine. Sans option, l'ancienne configuration demeure inchangée. Ne jamais retirer l'option après rotation.

Les couches économiques de planes avec --no-p2p partagent le transport ORIGIN et ne prennent pas cette option. Elle ne modifie ni les invitations ni le fichier historique et ne distribue pas automatiquement de clé. Après accord des Capitaines, fournir la même PSK à chaque station autorisée par un canal confidentiel indépendant et maintenir l'option dans les unités personnalisées, y compris après réinitialisation. Vérifier la connexion entre deux VM et le refus d'une troisième restée sur l'ancienne PSK. Comparer les empreintes, adresses et identités avant et après. Une fuite ancienne de la racine reste un incident économique.
