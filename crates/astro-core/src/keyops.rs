//! Interface cryptographique commune, côté « qui demande » (P0.5, `docs/design/KEYOPS.md`, COFFRE_STATION.md § 14.4).
//!
//! Le code applicatif ne devrait plus lire les secrets : il **demande** une opération (signer, déchiffrer, virer des Ğ1,
//! ouvrir un fichier uCloud). Chaque demande est jugée selon **qui** la fait — une tâche de la station, une requête web d'un
//! compte, WebDAV, BRO, un agent IA, un plugin, la ligne de commande — et journalisée. Ce module ne porte que le jugement,
//! pur et testable ; le débit (en SQL) et le journal sont dans `astroportd::keyops`. En P1.4, la même interface passera la
//! frontière d'un service isolé (`astro-keyd`) : l'appelant devra alors prouver son canal, ce qu'il ne fait pas aujourd'hui
//! (tout s'exécute dans le même processus).
//!
//! L'appelant voyage avec la tâche asynchrone ([`scope`]) : une requête HTTP, un message BRO ou un appel d'outil MCP pose
//! son canal à l'entrée, et toute opération faite pendant ce traitement le connaît ([`current`]). Une tâche de fond lancée
//! à part (`tokio::spawn`) ne l'hérite pas : elle est une tâche de la station.

use std::future::Future;
use std::sync::Mutex;

/// Canal par lequel une opération est demandée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// Tâche de fond de la station (transactions primales, règlements, nuit de 20h12…) : du code de la station, sans
    /// requête extérieure.
    Station,
    /// Requête de l'API web (`/api/v1`), d'un compte authentifié ou non.
    Web,
    /// WebDAV / CardDAV / CalDAV.
    Dav,
    /// Commande reçue par le bus BRO (message privé d'un membre).
    Bro,
    /// Agent IA (outil MCP) agissant pour un membre.
    Agent,
    /// Plugin Wasm.
    Plugin,
    /// Ligne de commande (`astroportd …`) du Capitaine, sur la machine.
    Cli,
}

impl Channel {
    /// Nom court, pour le journal.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Station => "station",
            Self::Web => "web",
            Self::Dav => "dav",
            Self::Bro => "bro",
            Self::Agent => "agent",
            Self::Plugin => "plugin",
            Self::Cli => "cli",
        }
    }
}

/// Qui demande.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    /// Le canal.
    pub channel: Channel,
    /// Compte pour lequel la demande est faite (clé Nostr, 64 hex), quand il est connu.
    pub account: Option<String>,
    /// Le compte est celui du Capitaine (authentifié comme tel).
    pub captain: bool,
}

impl Caller {
    /// Une tâche de la station.
    pub fn station() -> Self {
        Self { channel: Channel::Station, account: None, captain: false }
    }

    /// Un canal, sans compte encore connu.
    pub fn of(channel: Channel) -> Self {
        Self { channel, account: None, captain: false }
    }

    /// Un canal, pour un compte.
    pub fn for_account(channel: Channel, account: &str) -> Self {
        Self { channel, account: Some(account.to_owned()), captain: false }
    }

    /// Pour le journal : `web:ab12cd34` ou `station`.
    pub fn label(&self) -> String {
        match &self.account {
            Some(a) => format!("{}:{}", self.channel.as_str(), a.get(..8).unwrap_or(a)),
            None => self.channel.as_str().to_owned(),
        }
    }
}

tokio::task_local! {
    static CALLER: Mutex<Caller>;
}

/// Exécute `fut` au nom de `caller` : toute opération demandée pendant ce traitement le connaît.
pub async fn scope<F: Future>(caller: Caller, fut: F) -> F::Output {
    CALLER.scope(Mutex::new(caller), fut).await
}

/// Qui demande, pour l'opération en cours ; hors de tout [`scope`] : une tâche de la station.
pub fn current() -> Caller {
    CALLER.try_with(|c| c.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()).unwrap_or_else(|_| Caller::station())
}

/// L'authentification de la requête en cours a reconnu `account` : il devient le compte de l'appelant (sans changer son
/// canal). Sans [`scope`] en cours, rien.
pub fn note_account(account: &str, captain: bool) {
    let _ = CALLER.try_with(|c| {
        let mut c = c.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        c.account = Some(account.to_owned());
        c.captain = captain;
    });
}

/// Clé visée par une opération.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyRef {
    /// Clé de la station (NODE).
    Node,
    /// Clé d'un compte hébergé (64 hex).
    Account(String),
    /// Portefeuille coopératif (`TREASURY`, `HOSTING`, maître `G1`…), ou adresse Ğ1 émettrice.
    Wallet(String),
}

/// Opération demandée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    /// Signer un événement Nostr de ce kind.
    SignNostr {
        /// Clé qui signe.
        key: KeyRef,
        /// Kind de l'événement.
        kind: u32,
    },
    /// Déchiffrer un contenu adressé à cette clé (NIP-44, NIP-59).
    Decrypt {
        /// Clé destinataire.
        key: KeyRef,
    },
    /// Virement Ğ1 (une intention, un ou plusieurs destinataires).
    G1Transfer {
        /// Émetteur (adresse Ğ1).
        from: String,
        /// Montant total, en centimes.
        cents: u64,
    },
    /// Promesse de paiement en Ğ1 différé (île, ISLAND) : jugée comme un virement, réglée plus tard par la station.
    G1Promise {
        /// Payeur (clé Nostr du MULTIPASS).
        from: String,
        /// Montant promis, en centimes.
        cents: u64,
    },
    /// Ouvrir l'uCloud chiffré d'un compte.
    OpenUcloud {
        /// Le compte.
        account: String,
    },
}

impl Op {
    /// Nom court, pour le journal et les débits.
    pub fn name(&self) -> &'static str {
        match self {
            Self::SignNostr { .. } => "sign_nostr",
            Self::Decrypt { .. } => "decrypt",
            Self::G1Transfer { .. } => "g1_transfer",
            Self::G1Promise { .. } => "g1_promise",
            Self::OpenUcloud { .. } => "open_ucloud",
        }
    }
}

/// Jugement d'une demande.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Permise, dans la limite de `per_minute` demandées de ce genre par ce canal et ce compte, et de `per_day_cents`
    /// centimes de Ğ1 engagés (virements et promesses) sur 24 h glissantes (aucune : pas de limite).
    Allow {
        /// Débit permis.
        per_minute: Option<u32>,
        /// Montant permis sur 24 h.
        per_day_cents: Option<u64>,
    },
    /// Refusée, pour cette raison (dite à l'appelant et au journal).
    Deny(&'static str),
}

/// Débit des virements demandés par la station elle-même : un garde-fou contre une boucle, très au-dessus d'un usage
/// normal (un lot compte pour une seule intention).
pub const STATION_G1_PER_MINUTE: u32 = 120;
/// Débit des virements demandés par un compte, depuis l'interface web.
pub const WEB_G1_PER_MINUTE: u32 = 10;
/// Montant qu'un membre peut engager en 24 h depuis l'interface web (1 000 Ğ1) : bien au-delà d'un usage quotidien, il borne
/// ce qu'une session volée viderait. Le Capitaine (ventilation, dépenses votées) et la station n'ont pas ce plafond.
pub const WEB_G1_CENTS_PER_DAY: u64 = 100_000;

/// Permise, sans limite.
pub const ALLOW: Decision = Decision::Allow { per_minute: None, per_day_cents: None };

static PLANE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Note la UPlanet (`swarm_id`) que sert ce processus, une fois connue : chaque plan a son processus, sa base et son journal.
pub fn set_plane(swarm_id: &str) {
    if !swarm_id.is_empty() {
        let _ = PLANE.set(swarm_id.to_owned());
    }
}

/// UPlanet servie par ce processus ; `None` tant qu'elle n'est pas connue.
pub fn plane() -> Option<&'static str> {
    PLANE.get().map(String::as_str)
}

/// La règle. Une seule fonction, lue avec la table de `KEYOPS.md` : les deux doivent rester d'accord.
pub fn policy(caller: &Caller, op: &Op) -> Decision {
    use Channel::{Agent, Bro, Cli, Dav, Plugin, Station, Web};
    let money = matches!(op, Op::G1Transfer { .. } | Op::G1Promise { .. });
    match (op, caller.channel) {
        // L'argent ne part jamais à la demande d'un agent, d'un plugin, de BRO ni de WebDAV : aucun de ces canaux n'a de
        // raison de payer, et chacun peut être manipulé par un contenu reçu (message, page lue, fichier déposé).
        // Une promesse d'île est de l'argent comme un virement : mêmes canaux, mêmes plafonds, jugée sur la station seule.
        (_, Agent) if money => Decision::Deny("un agent IA ne fait jamais de virement Ğ1"),
        (_, Plugin) if money => Decision::Deny("un plugin ne fait jamais de virement Ğ1"),
        (_, Bro) if money => Decision::Deny("une commande BRO ne fait jamais de virement Ğ1"),
        (_, Dav) if money => Decision::Deny("WebDAV ne fait jamais de virement Ğ1"),
        (_, Web) if money && caller.account.is_none() => Decision::Deny("virement demandé par le web sans compte authentifié"),
        (_, Web) if money => Decision::Allow { per_minute: Some(WEB_G1_PER_MINUTE), per_day_cents: (!caller.captain).then_some(WEB_G1_CENTS_PER_DAY) },
        (_, Station | Cli) if money => Decision::Allow { per_minute: Some(STATION_G1_PER_MINUTE), per_day_cents: None },
        // Un plugin n'a aucune capacité : il ne signe ni ne déchiffre rien, et n'ouvre aucun uCloud.
        (_, Plugin) => Decision::Deny("un plugin n'a accès à aucune clé"),
        // Le NODE ne signe pas pour un agent : un agent agit pour un membre, avec la clé de ce membre.
        (Op::SignNostr { key: KeyRef::Node, .. } | Op::Decrypt { key: KeyRef::Node }, Agent) => Decision::Deny("un agent IA n'utilise jamais la clé de la station"),
        _ => ALLOW,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g1() -> Op {
        Op::G1Transfer { from: "g1Abc".into(), cents: 100 }
    }

    #[test]
    fn money_never_leaves_for_agents_plugins_bro_or_dav() {
        for ch in [Channel::Agent, Channel::Plugin, Channel::Bro, Channel::Dav] {
            let c = Caller::for_account(ch, &"ab".repeat(32));
            assert!(matches!(policy(&c, &g1()), Decision::Deny(_)), "{ch:?}");
        }
        assert!(matches!(policy(&Caller::of(Channel::Web), &g1()), Decision::Deny(_)), "web sans compte");
        assert_eq!(policy(&Caller::for_account(Channel::Web, "ab"), &g1()), Decision::Allow { per_minute: Some(WEB_G1_PER_MINUTE), per_day_cents: Some(WEB_G1_CENTS_PER_DAY) });
        let mut captain = Caller::for_account(Channel::Web, "ab");
        captain.captain = true;
        assert_eq!(policy(&captain, &g1()), Decision::Allow { per_minute: Some(WEB_G1_PER_MINUTE), per_day_cents: None });
        let promise = Op::G1Promise { from: "ab".into(), cents: 1 };
        assert!(matches!(policy(&Caller::of(Channel::Agent), &promise), Decision::Deny(_)), "une promesse est de l'argent");
        assert_eq!(policy(&Caller::station(), &g1()), Decision::Allow { per_minute: Some(STATION_G1_PER_MINUTE), per_day_cents: None });
    }

    #[test]
    fn plugins_and_agents_keep_away_from_the_station_key() {
        let node = Op::SignNostr { key: KeyRef::Node, kind: 1 };
        assert!(matches!(policy(&Caller::of(Channel::Agent), &node), Decision::Deny(_)));
        assert!(matches!(policy(&Caller::of(Channel::Plugin), &Op::Decrypt { key: KeyRef::Account("ab".into()) }), Decision::Deny(_)));
        assert_eq!(policy(&Caller::of(Channel::Agent), &Op::SignNostr { key: KeyRef::Account("ab".into()), kind: 1 }), ALLOW);
        assert_eq!(policy(&Caller::station(), &node), ALLOW);
    }

    #[test]
    fn the_caller_travels_with_the_task_and_learns_its_account() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        rt.block_on(async {
            assert_eq!(current(), Caller::station(), "hors de tout scope : la station");
            note_account("ignoré", true);
            let seen = scope(Caller::of(Channel::Web), async {
                note_account(&"cd".repeat(32), true);
                current()
            })
            .await;
            assert_eq!(seen.channel, Channel::Web);
            assert_eq!(seen.account.as_deref(), Some("cd".repeat(32).as_str()));
            assert!(seen.captain);
            assert_eq!(seen.label(), "web:cdcdcdcd");
            assert_eq!(current(), Caller::station(), "le scope ne fuit pas");
        });
    }
}
