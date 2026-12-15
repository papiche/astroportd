//! Interface interne de signature NODE. Le processus reste dépositaire en P0.
//! Seul un rôle métier peut demander une opération, jamais une signature d'octets libres.
use astro_nostr_proto::{Event, UnsignedEvent, kind};

/// Chaque appelant est limité au type de publication qui le concerne.
#[derive(Clone, Copy)]
pub(crate) enum Purpose<'a> {
    Beacon,
    Ledger(&'a str),
}

pub(crate) trait KeyOps {
    fn publish(&self, event: UnsignedEvent) -> Result<Event, String>;
}

pub(crate) struct LocalNode<'a> {
    secret: &'a [u8; 32],
    purpose: Purpose<'a>,
}

impl<'a> LocalNode<'a> {
    pub(crate) fn new(secret: &'a [u8; 32], purpose: Purpose<'a>) -> Self {
        Self { secret, purpose }
    }
}

impl KeyOps for LocalNode<'_> {
    fn publish(&self, event: UnsignedEvent) -> Result<Event, String> {
        let allowed = match self.purpose {
            Purpose::Beacon => event.kind == kind::ECONOMIC_HEALTH,
            Purpose::Ledger(plan) => {
                let mut plans = event.tags.iter().filter(|t| t.first().is_some_and(|k| k == "swarm_id"));
                event.kind == kind::G1_INTENT && event.content.is_empty() && !plan.is_empty()
                    && plans.next().and_then(|t| t.get(1)).is_some_and(|p| p == plan)
                    && plans.next().is_none()
            }
        };
        if !allowed {
            return Err("signature NODE refusée pour cette opération ou ce plan".into());
        }
        event.sign(self.secret).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ledger_is_bound_to_one_plan_and_one_kind() {
        let ledger = LocalNode::new(&[7; 32], Purpose::Ledger("a"));
        let event = |plans: &[&str]| UnsignedEvent {
            created_at: 1, kind: kind::G1_INTENT, content: String::new(),
            tags: plans.iter().map(|p| vec!["swarm_id".to_owned(), (*p).to_owned()]).collect(),
        };
        assert!(ledger.publish(event(&["a"])).is_ok());
        assert!(ledger.publish(event(&["b"])).is_err());
        assert!(ledger.publish(event(&["a", "a"])).is_err());
        assert!(ledger.publish(event(&[])).is_err());
        assert!(LocalNode::new(&[7; 32], Purpose::Beacon).publish(event(&["a"])).is_err());
    }
}
