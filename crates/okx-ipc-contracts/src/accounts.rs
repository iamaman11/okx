//! Engine account access contract. The native identity and catalog have one canonical definition.
use serde::{Deserialize, Serialize};

pub use okx_native_protocol::accounts::{
    AccountCatalog, AccountKey, Environment, VerifiedAccountConfig, valid_installation,
    valid_reference,
};

pub const PRODUCT_CONTRACT: &str = "okx.product/v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TradingAccess<L> {
    pub account_key: AccountKey,
    pub enabled: bool,
    pub policy_revision: u64,
    pub limits: L,
    pub explicit_pause: bool,
}

impl<L> TradingAccess<L> {
    /// Access is persistent user intent; this is never a POST admission decision.
    pub fn permits_new_risk(&self) -> bool {
        self.account_key.valid() && self.policy_revision > 0 && self.enabled && !self.explicit_pause
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Readiness {
    NotEvaluated,
    Ready,
    Waiting,
    Blocked,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn access_survives_restart() {
        let access = TradingAccess {
            account_key: AccountKey {
                venue: "okx".into(),
                environment: Environment::Real,
                verified_uid: "a".repeat(64),
            },
            enabled: true,
            policy_revision: 1,
            limits: (),
            explicit_pause: false,
        };
        let restored: TradingAccess<()> =
            serde_json::from_slice(&serde_json::to_vec(&access).unwrap()).unwrap();
        assert_eq!(access, restored);
        assert!(restored.permits_new_risk());
    }
}
