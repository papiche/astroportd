'use strict';
// Table des routes : l'unique source de vérité de la navigation (onglet actif, sous-onglets, retour, titre).
// Deux espaces : « me » (tout membre) et « station » (Capitaine). Une route « both » prend l'espace où l'on se trouvait.
// Chaque écran est un module chargé à la demande (`file`).

// Barre principale de chaque espace : [id, icône, libellé, route d'entrée].
export const TABS = {
  me: [['home', '🏠', 'Accueil', '/'], ['files', '🗂️', 'Fichiers', '/cloud'], ['people', '👥', 'Proches', '/people'], ['me', '⚙️', 'Moi', '/account']],
  station: [['health', '🛰️', 'Santé', '/cockpit'], ['members', '👥', 'Membres', '/members'], ['net', '🌐', 'Réseau', '/mesh'], ['eco', '🪙', 'Économie', '/constellation']],
};

// [chemin, fichier, espace, onglet, sous-onglet (ou null : pas de sous-onglet), parent, titre]
const R = [
  ['/', 'm-home.js', 'me', 'home', null, null, 'Accueil'],
  ['/bro', 'm-bro.js', 'me', 'home', null, '/', 'Assistant'],
  // Ce qu'est Astroport, ses crédits et comment contribuer : ouvert par le titre de l'en-tête.
  ['/about', 'm-about.js', 'me', 'home', null, '/', 'À propos'],
  ['/cloud', 'm-files.js', 'me', 'files', 'Dossiers', null, 'Fichiers'],
  ['/library', 'm-library.js', 'me', 'files', 'Photos', null, 'Photos'],
  ['/media', 'm-media.js', 'me', 'files', 'Médiathèque', null, 'Médiathèque'],
  // Plantes : seulement si la coopérative a une clé Pl@ntNet ou si le membre a déjà des fiches (`me.plants`).
  ['/plantes', 'm-plant.js', 'me', 'files', 'Plantes', null, 'Mes plantes', 'plants'],
  ['/favoris', 'm-favs.js', 'me', 'files', 'Favoris', null, 'Favoris'],
  ['/move', 'm-move.js', 'me', 'files', null, '/cloud', 'Déménager'],
  ['/find', 'm-find.js', 'me', 'files', null, null, 'Recherche'],
  ['/person', 'm-person.js', 'me', 'people', null, '/people', 'Personne'],
  ['/plante', 'm-plant.js', 'me', 'files', null, '/plantes', 'Fiche plante'],
  ['/people', 'm-contacts.js', 'me', 'people', 'Carnet', null, 'Proches'],
  ['/chat', 'c-chat.js', 'me', 'people', 'Conversations', null, 'Conversations'],
  ['/cercles', 'm-circles.js', 'me', 'people', 'Cercles', null, 'Mes cercles'],
  ['/people/tri', 'm-people.js', 'me', 'people', null, '/people', 'Trier les visages'],
  ['/rencontre', 'm-pay.js', 'me', 'people', null, '/people', 'Se rencontrer'],
  // Envoyer ses photos à quelqu'un qui n'a pas encore de MULTIPASS : le lien lui ouvre le sien, ici ou sur une autre station.
  ['/inviter', 'm-invite.js', 'me', 'people', null, '/people', 'Inviter'],
  // Après la rencontre : dossier commun et photo de vous deux, visages nommés d'un geste (src/together.rs).
  ['/ensemble', 'm-together.js', 'me', 'people', null, '/rencontre', 'Ensemble'],
  // Le parcours d'un nouveau membre, ouvert par ✨ (s'installer, se rencontrer, aller plus loin).
  ['/parcours', 'm-journey.js', 'me', 'home', null, '/', 'Mon parcours'],
  ['/cosurf', 'm-cosurf.js', 'me', 'people', null, '/chat', 'Naviguer ensemble'],
  // Accueillir les visiteurs de la station (« 🙋 Un coup de main ? », docs/design/ACCUEIL.md).
  ['/accueil', 'm-hello.js', 'me', 'people', 'Accueillir', null, 'Accueillir'],
  ['/salon', 'c-room.js', 'me', 'people', null, '/chat', 'Salons des UPlanet'],
  // Moi : une seule rangée de sous-onglets, une page par question (qui suis-je, mon argent, ce que j'écris, ce que je branche,
  // ce qui me protège). Pas d'onglets dans les onglets.
  ['/account', 'm-account.js', 'me', 'me', 'Compte', null, 'Mon compte'],
  ['/money', 'm-money.js', 'me', 'me', 'Mes Ẑen', null, 'Mes Ẑen'],
  ['/write', 'm-write.js', 'me', 'me', 'Mon blog', null, 'Mon blog'],
  ['/devices', 'm-devices.js', 'me', 'me', 'Appareils', null, 'Mes appareils'],
  // Tout ce qui protège : gardiens, ami hébergeur, carte de secours, copies chez les autres stations, clés.
  ['/backup', 'm-backup.js', 'me', 'me', 'Sauvegarde', null, 'Sauvegarde'],
  ['/billets', 'm-billets.js', 'me', 'me', null, '/money', 'Billets'],
  ['/island', 'm-island.js', 'me', 'me', null, '/money', 'Ğ1 en différé'],
  // Une règle qui répartit ce que je reçois vers mes proches ou ma station (docs/design/VENTILATION.md).
  ['/circule', 'm-ventilation.js', 'me', 'me', null, '/money', 'Mon Ẑ circule'],
  ['/payer', 'm-pay.js', 'me', 'me', null, '/money', 'Payer'],
  ['/recevoir', 'm-pay.js', 'me', 'me', null, '/money', 'Recevoir'],
  // Mes agents s'ouvre depuis Moi › Appareils › Assistants et services : le retour y ramène (audit C20).
  ['/agents', 'm-agents.js', 'me', 'me', null, '/devices', 'Mes agents'],
  ['/constellation', 'm-constellation.js', 'both', null, null, null, 'Constellation'],
  ['/cockpit', 'm-cockpit.js', 'station', 'health', 'État', null, 'Santé'],
  ['/alerts', 'm-alerts.js', 'station', 'health', null, '/cockpit', 'Alertes'],
  ['/machine', 'm-machine.js', 'station', 'health', null, '/cockpit', 'Détails techniques'],
  // Réglages de la machine (moteur des visages, file de tâches) : avec la santé, pas avec le réseau.
  ['/options', 'm-options.js', 'station', 'health', 'Réglages', null, 'Réglages'],
  ['/members', 'm-members.js', 'station', 'members', null, null, 'Membres'],
  ['/mesh', 'm-mesh.js', 'station', 'net', 'Essaim', null, 'Essaim et pairs'],
  // Tous les services entre stations, dans les deux sens, et l'entraide : un seul écran, « Services réseau » (le mot
  // « Partages » désigne les fichiers partagés). Sans l'UPlanet Â (`me.astro`), il ne
  // garde que le SSH d'inspection et l'entraide, et s'appelle « Inspection » (voir `ALT`).
  ['/services', 'm-services.js', 'station', 'net', 'Services réseau', null, 'Services réseau'],
  ['/planes', 'm-planes.js', 'station', 'net', 'UPlanet', null, 'Mes UPlanet'],
  // Économie : Caisse (`/constellation`), Coopérative et Île Ğ1 de l'UPlanet choisie au-dessus des sous-onglets (`?plane=`,
  // une UPlanet Ẑen de la station dont le Capitaine tient la barre ; sans lui, ORIGIN).
  ['/coop', 'm-coop.js', 'station', 'eco', 'Coopérative', null, 'Coopérative'],
  ['/billets-stats', 'm-billets-stats.js', 'station', 'eco', 'Ğ1Billets', null, 'Ğ1Billets'],
  ['/ile', 'm-island.js', 'station', 'eco', 'Île Ğ1', null, 'Île Ğ1'],
  // Niveaux ARMATEUR / CAPITAINE par UPlanet, solde du compte technique et sa règle de ventilation.
  ['/hebergement', 'm-hosting.js', 'station', 'eco', 'Hébergement', null, 'Compte d\'hébergement'],
];
// `need` : drapeau de `/api/v1/me` sans lequel le sous-onglet n'est pas montré (l'adresse, elle, reste ouverte).
// Nom d'un sous-onglet selon un drapeau de `/api/v1/me` : [drapeau, nom sans lui].
const ALT = { '/services': ['astro', 'Inspection'] };
const segOf = (r, me) => (ALT[r.path] && !me?.[ALT[r.path][0]] ? ALT[r.path][1] : r.seg);
export const ROUTES = R.map(([path, file, space, tab, seg, parent, title, need]) => ({ path, file, space, tab, seg, parent, title, need }));
// Les adresses d'avant la refonte continuent de marcher.
export const ALIASES = { '/chiffres': '/money', '/station': '/cockpit', '/contacts': '/people', '/sort': '/people/tri', '/tunnels': '/services', '/replication': '/backup', '/uplanet': '/constellation' };
// Une route « both » vit dans l'espace Station pour le Capitaine qui y était, sinon dans « Mes Ẑen ».
const BOTH = { station: { tab: 'eco', seg: 'Caisse', parent: null }, me: { tab: 'me', seg: null, parent: '/money' } };

const find = p => ROUTES.filter(r => p === r.path || (r.path !== '/' && p.startsWith(r.path + '/'))).sort((a, b) => b.path.length - a.path.length)[0];

// → { route, space, tab, parent, redirect? } ; une route inconnue ou interdite retombe sur l'accueil.
export function resolve(path, me, last = 'me') {
  path = (path || '/').replace(/\/+$/, '') || '/';
  const al = Object.keys(ALIASES).find(a => path === a || path.startsWith(a + '/'));
  if (al) return { redirect: ALIASES[al] + path.slice(al.length) };
  let r = find(path);
  if (!r || (r.space === 'station' && !me?.captain)) r = find('/');
  const space = r.space === 'both' ? (me?.captain && last === 'station' ? 'station' : 'me') : r.space;
  const x = r.space === 'both' ? BOTH[space] : r;
  return { route: r, space, tab: x.tab, parent: x.parent, seg: x.seg, alt: !!ALT[r.path] && !me?.[ALT[r.path][0]] };
}

// Icône de certains sous-onglets (affichée devant le libellé).
export const SEG_ICONS = { '/people': '📒', '/chat': '💬', '/cercles': '⭕', '/accueil': '🙋' };

// Sous-onglets de l'onglet courant (au moins deux, sinon rien).
export function segments(res, me) {
  const entry = TABS[res.space].find(t => t[0] === res.tab)?.[3];
  const all = ROUTES.filter(r => r.space === res.space && r.tab === res.tab && r.seg && (!r.need || me?.[r.need])).map(r => ({ path: r.path, label: segOf(r, me) }));
  // Les routes « both » rangées sous cet onglet de la Station y restent visibles depuis ses autres sous-onglets.
  if (res.space === 'station' && BOTH.station.tab === res.tab) all.push(...ROUTES.filter(r => r.space === 'both').map(r => ({ path: r.path, label: BOTH.station.seg })));
  all.sort((a, b) => (b.path === entry) - (a.path === entry));
  return all.length > 1 ? all : [];
}

// Où ramène « ← retour » : le parent déclaré, sinon rien.
export const parentOf = res => (res.parent ? { path: res.parent, title: find(res.parent).title } : null);
export const titleOf = res => (res.route.space === 'both' && res.space === 'station' ? 'Caisse' : res.alt ? ALT[res.route.path][1] : res.route.title);
