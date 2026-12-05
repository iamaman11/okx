//! Read-only view of the Engine's sole verified account catalog. CONTROL never edits aliases or credentials.
use crate::{HostControlError, HostControlResult};
use okx_native_protocol::{
    account_catalog_proto,
    accounts::{AccountCatalog, VerifiedAccountConfig},
};
use serde::Serialize;
use std::path::PathBuf;

/// Operation-owned readback of the already verified Engine account catalog.
/// No account or credential mutation is performed by CONTROL.
#[derive(Serialize)]
pub(crate) struct AccountCatalogStatus {
    schema: String,
    installation_id: String,
    accounts: Vec<VerifiedAccountConfig>,
    as_of_ms: i64,
}

impl AccountCatalogStatus {
    fn new(catalog: AccountCatalog, as_of_ms: i64) -> Self {
        Self {
            schema: catalog.schema,
            installation_id: catalog.installation_id,
            accounts: catalog.accounts,
            as_of_ms,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct AccountCatalogSummary {
    schema: String,
    installation_id: String,
    accounts_total: usize,
}

impl AccountCatalogSummary {
    fn new(catalog: &AccountCatalog) -> Self {
        Self {
            schema: catalog.schema.clone(),
            installation_id: catalog.installation_id.clone(),
            accounts_total: catalog.accounts.len(),
        }
    }
}

pub struct AccountCatalogStore {
    root: PathBuf,
}
impl AccountCatalogStore {
    pub fn canonical() -> Self {
        Self {
            root: PathBuf::from(okx_host_launcher::RUNTIME_ROOT),
        }
    }
    pub fn load(&self) -> HostControlResult<AccountCatalog> {
        let bytes = std::fs::read(self.root.join(account_catalog_proto::CATALOG_FILE))?;
        Ok(account_catalog_proto::decode(&bytes)?)
    }
    pub(crate) fn status(&self) -> HostControlResult<AccountCatalogStatus> {
        Ok(AccountCatalogStatus::new(
            self.load()?,
            jiff::Timestamp::now().as_millisecond(),
        ))
    }
    pub(crate) fn status_summary(&self) -> HostControlResult<AccountCatalogSummary> {
        Ok(AccountCatalogSummary::new(&self.load()?))
    }
    pub fn require_account(
        &self,
        key: &str,
        installation: &str,
    ) -> HostControlResult<VerifiedAccountConfig> {
        let c = self.load()?;
        if c.installation_id != installation {
            return Err(HostControlError::AccountCatalogConflict);
        }
        c.accounts
            .into_iter()
            .find(|a| a.account_key.wire() == key)
            .ok_or(HostControlError::AccountCatalogInvalid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use okx_native_protocol::accounts::{AccountKey, Environment};
    use serde_json::json;

    #[test]
    fn account_catalog_readbacks_keep_existing_exact_json() {
        let catalog = AccountCatalog {
            schema: AccountCatalog::SCHEMA.into(),
            installation_id: "synthetic-installation".into(),
            accounts: vec![VerifiedAccountConfig {
                account_key: AccountKey {
                    venue: "okx".into(),
                    environment: Environment::Demo,
                    verified_uid: "a".repeat(64),
                },
                alias: "spot_demo".into(),
                credential_ref: "cred_test".into(),
                connect_operation_id: "connect_test_12345".into(),
                configuration_digest: "b".repeat(64),
            }],
        };
        assert!(catalog.valid());

        let status =
            serde_json::to_value(AccountCatalogStatus::new(catalog.clone(), 12345)).unwrap();
        assert_eq!(
            status,
            json!({
                "schema":"okx.verified-account-catalog/v1",
                "installation_id":"synthetic-installation",
                "accounts":[{
                    "account_key":{
                        "venue":"okx",
                        "environment":"demo",
                        "verified_uid":"a".repeat(64),
                    },
                    "alias":"spot_demo",
                    "credential_ref":"cred_test",
                    "connect_operation_id":"connect_test_12345",
                    "configuration_digest":"b".repeat(64),
                }],
                "as_of_ms":12345,
            })
        );
        assert_eq!(status.as_object().unwrap().len(), 4);

        let summary = serde_json::to_value(AccountCatalogSummary::new(&catalog)).unwrap();
        assert_eq!(
            summary,
            json!({
                "schema":"okx.verified-account-catalog/v1",
                "installation_id":"synthetic-installation",
                "accounts_total":1,
            })
        );
        assert_eq!(summary.as_object().unwrap().len(), 3);
    }

    #[test]
    fn empty_catalog_is_an_array_and_zero_count_not_a_missing_field() {
        let catalog = AccountCatalog {
            schema: AccountCatalog::SCHEMA.into(),
            installation_id: "synthetic-installation".into(),
            accounts: Vec::new(),
        };
        assert!(catalog.valid());

        let status = serde_json::to_value(AccountCatalogStatus::new(catalog.clone(), 0)).unwrap();
        assert_eq!(status["accounts"], json!([]));
        assert_eq!(status["as_of_ms"], 0);
        assert_eq!(status.as_object().unwrap().len(), 4);

        let summary = serde_json::to_value(AccountCatalogSummary::new(&catalog)).unwrap();
        assert_eq!(summary["accounts_total"], 0);
        assert_eq!(summary.as_object().unwrap().len(), 3);
    }
}
