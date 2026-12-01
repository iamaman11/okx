//! Strict, operation-specific Native stopped-storage receipts.
//!
//! These are the existing process-boundary JSON shapes, not a second storage
//! authority. A caller must bind each decoded receipt to its own installed
//! identity and requested operation before reporting an observed outcome.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageReceiptStatus {
    Completed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinanceSnapshotScope {
    WholeInstallation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FinanceSourceReadiness {
    #[serde(rename = "NOT_INFERRED")]
    NotInferred,
}

fn valid_operation_id(value: &str) -> bool {
    (8..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn valid_account_snapshot_id(value: &str) -> bool {
    (9..=100).contains(&value.len())
        && value.starts_with("account-")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn valid_finance_snapshot_id(value: &str) -> bool {
    value.strip_prefix("finance-").is_some_and(|suffix| {
        suffix.len() == 32
            && suffix
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn bound_identity(
    status: StorageReceiptStatus,
    installation_id: &str,
    release: &str,
    expected_installation: &str,
    expected_release: &str,
) -> bool {
    status == StorageReceiptStatus::Completed
        && !expected_installation.is_empty()
        && !expected_release.is_empty()
        && expected_release != "UNVERIFIED_LOCAL_BUILD"
        && installation_id == expected_installation
        && release == expected_release
}

/// A stopped account backup returns the new snapshot as its operation ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountBackupReceipt {
    pub status: StorageReceiptStatus,
    pub installation_id: String,
    pub operation_id: String,
    pub release: String,
    pub account_key: String,
    pub snapshot_id: String,
}

impl AccountBackupReceipt {
    pub fn new(
        installation_id: impl Into<String>,
        release: impl Into<String>,
        account_key: impl Into<String>,
        snapshot_id: impl Into<String>,
    ) -> Self {
        let snapshot_id = snapshot_id.into();
        Self {
            status: StorageReceiptStatus::Completed,
            installation_id: installation_id.into(),
            operation_id: snapshot_id.clone(),
            release: release.into(),
            account_key: account_key.into(),
            snapshot_id,
        }
    }

    pub fn valid_for(&self, installation_id: &str, release: &str, account_key: &str) -> bool {
        bound_identity(
            self.status,
            &self.installation_id,
            &self.release,
            installation_id,
            release,
        ) && !account_key.is_empty()
            && self.account_key == account_key
            && self.operation_id == self.snapshot_id
            && valid_account_snapshot_id(&self.snapshot_id)
    }
}

/// Restore has no snapshot_id field in the established process wire; the
/// actual snapshot is checked by the stopped SQL owner before this receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountRestoreReceipt {
    pub status: StorageReceiptStatus,
    pub installation_id: String,
    pub operation_id: String,
    pub release: String,
    pub account_key: String,
    pub reconcile_required: bool,
}

impl AccountRestoreReceipt {
    pub fn new(
        installation_id: impl Into<String>,
        release: impl Into<String>,
        account_key: impl Into<String>,
        operation_id: impl Into<String>,
    ) -> Self {
        Self {
            status: StorageReceiptStatus::Completed,
            installation_id: installation_id.into(),
            operation_id: operation_id.into(),
            release: release.into(),
            account_key: account_key.into(),
            reconcile_required: true,
        }
    }

    pub fn valid_for(
        &self,
        installation_id: &str,
        release: &str,
        account_key: &str,
        operation_id: &str,
    ) -> bool {
        bound_identity(
            self.status,
            &self.installation_id,
            &self.release,
            installation_id,
            release,
        ) && !account_key.is_empty()
            && self.account_key == account_key
            && valid_operation_id(operation_id)
            && self.operation_id == operation_id
            && self.reconcile_required
    }
}

/// Whole-finance backup records the authenticated snapshot roster and hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinanceBackupReceipt {
    pub status: StorageReceiptStatus,
    pub installation_id: String,
    pub operation_id: String,
    pub release: String,
    pub snapshot_id: String,
    pub scope: FinanceSnapshotScope,
    pub accounts: Vec<String>,
    pub campaigns: Vec<String>,
    pub sha256: String,
}

impl FinanceBackupReceipt {
    pub fn new(
        installation_id: impl Into<String>,
        release: impl Into<String>,
        snapshot_id: impl Into<String>,
        accounts: Vec<String>,
        campaigns: Vec<String>,
        sha256: impl Into<String>,
    ) -> Self {
        let snapshot_id = snapshot_id.into();
        Self {
            status: StorageReceiptStatus::Completed,
            installation_id: installation_id.into(),
            operation_id: snapshot_id.clone(),
            release: release.into(),
            snapshot_id,
            scope: FinanceSnapshotScope::WholeInstallation,
            accounts,
            campaigns,
            sha256: sha256.into(),
        }
    }

    pub fn valid_for(&self, installation_id: &str, release: &str) -> bool {
        bound_identity(
            self.status,
            &self.installation_id,
            &self.release,
            installation_id,
            release,
        ) && self.scope == FinanceSnapshotScope::WholeInstallation
            && self.operation_id == self.snapshot_id
            && valid_finance_snapshot_id(&self.snapshot_id)
            && valid_sha256(&self.sha256)
    }
}

/// Whole-finance restore deliberately cannot attest settled account readiness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinanceRestoreReceipt {
    pub status: StorageReceiptStatus,
    pub installation_id: String,
    pub operation_id: String,
    pub release: String,
    pub snapshot_id: String,
    pub scope: FinanceSnapshotScope,
    pub accounts: Vec<String>,
    pub campaigns: Vec<String>,
    pub reconcile_required: bool,
    pub source_readiness: FinanceSourceReadiness,
}

impl FinanceRestoreReceipt {
    pub fn new(
        installation_id: impl Into<String>,
        release: impl Into<String>,
        operation_id: impl Into<String>,
        snapshot_id: impl Into<String>,
        accounts: Vec<String>,
        campaigns: Vec<String>,
    ) -> Self {
        Self {
            status: StorageReceiptStatus::Completed,
            installation_id: installation_id.into(),
            operation_id: operation_id.into(),
            release: release.into(),
            snapshot_id: snapshot_id.into(),
            scope: FinanceSnapshotScope::WholeInstallation,
            accounts,
            campaigns,
            reconcile_required: true,
            source_readiness: FinanceSourceReadiness::NotInferred,
        }
    }

    pub fn valid_for(
        &self,
        installation_id: &str,
        release: &str,
        operation_id: &str,
        snapshot_id: &str,
    ) -> bool {
        bound_identity(
            self.status,
            &self.installation_id,
            &self.release,
            installation_id,
            release,
        ) && self.scope == FinanceSnapshotScope::WholeInstallation
            && valid_operation_id(operation_id)
            && valid_finance_snapshot_id(snapshot_id)
            && self.operation_id == operation_id
            && self.snapshot_id == snapshot_id
            && self.reconcile_required
            && self.source_readiness == FinanceSourceReadiness::NotInferred
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const INSTALL: &str = "install-1234";
    const RELEASE: &str = "source-1234";
    const ACCOUNT: &str = "okx:real:account-1";
    const ACCOUNT_SNAPSHOT: &str = "account-1733012000000";
    const FINANCE_SNAPSHOT: &str = "finance-0123456789abcdef0123456789abcdef";

    #[test]
    fn account_backup_and_restore_preserve_existing_wire_exactly() {
        let backup = AccountBackupReceipt::new(INSTALL, RELEASE, ACCOUNT, ACCOUNT_SNAPSHOT);
        let wire = serde_json::to_value(&backup).unwrap();
        assert_eq!(
            wire,
            json!({
                "status":"completed", "installation_id":INSTALL,
                "operation_id":ACCOUNT_SNAPSHOT, "release":RELEASE,
                "account_key":ACCOUNT, "snapshot_id":ACCOUNT_SNAPSHOT
            })
        );
        assert!(backup.valid_for(INSTALL, RELEASE, ACCOUNT));

        let restore = AccountRestoreReceipt::new(INSTALL, RELEASE, ACCOUNT, "restore-1234");
        assert_eq!(
            serde_json::to_value(&restore).unwrap(),
            json!({
                "status":"completed", "installation_id":INSTALL,
                "operation_id":"restore-1234", "release":RELEASE,
                "account_key":ACCOUNT, "reconcile_required":true
            })
        );
        assert!(restore.valid_for(INSTALL, RELEASE, ACCOUNT, "restore-1234"));
        assert!(!restore.valid_for(INSTALL, RELEASE, ACCOUNT, "restore-other"));
    }

    #[test]
    fn finance_backup_and_restore_preserve_scope_roster_and_readiness_wire() {
        let backup = FinanceBackupReceipt::new(
            INSTALL,
            RELEASE,
            FINANCE_SNAPSHOT,
            vec![ACCOUNT.into()],
            vec!["campaign-1".into()],
            "a".repeat(64),
        );
        assert_eq!(
            serde_json::to_value(&backup).unwrap(),
            json!({
                "status":"completed", "installation_id":INSTALL,
                "operation_id":FINANCE_SNAPSHOT, "release":RELEASE,
                "snapshot_id":FINANCE_SNAPSHOT, "scope":"whole_installation",
                "accounts":[ACCOUNT], "campaigns":["campaign-1"], "sha256":"a".repeat(64)
            })
        );
        assert!(backup.valid_for(INSTALL, RELEASE));
        assert!(!backup.valid_for("other-install", RELEASE));
        assert!(!backup.valid_for(INSTALL, "other-release"));

        let restore = FinanceRestoreReceipt::new(
            INSTALL,
            RELEASE,
            "restore-1234",
            FINANCE_SNAPSHOT,
            vec![ACCOUNT.into()],
            Vec::new(),
        );
        assert_eq!(
            serde_json::to_value(&restore).unwrap(),
            json!({
                "status":"completed", "installation_id":INSTALL,
                "operation_id":"restore-1234", "release":RELEASE,
                "snapshot_id":FINANCE_SNAPSHOT, "scope":"whole_installation",
                "accounts":[ACCOUNT], "campaigns":[], "reconcile_required":true,
                "source_readiness":"NOT_INFERRED"
            })
        );
        assert!(restore.valid_for(INSTALL, RELEASE, "restore-1234", FINANCE_SNAPSHOT));
        assert!(!restore.valid_for("other-install", RELEASE, "restore-1234", FINANCE_SNAPSHOT));
        assert!(!restore.valid_for(INSTALL, "other-release", "restore-1234", FINANCE_SNAPSHOT));
        assert!(!restore.valid_for(INSTALL, RELEASE, "other-operation", FINANCE_SNAPSHOT));
        assert!(!restore.valid_for(
            INSTALL,
            RELEASE,
            "restore-1234",
            "finance-ffffffffffffffffffffffffffffffff"
        ));
    }

    #[test]
    fn account_receipts_reject_missing_extra_misbound_and_nonterminal_fields() {
        let backup = serde_json::to_value(AccountBackupReceipt::new(
            INSTALL,
            RELEASE,
            ACCOUNT,
            ACCOUNT_SNAPSHOT,
        ))
        .unwrap();
        for (field, replacement) in [
            ("status", json!("pending")),
            ("installation_id", json!("different-install")),
            ("release", json!("other-release")),
            ("account_key", json!("different-account")),
            ("operation_id", json!("account-another")),
            ("snapshot_id", json!("unknown-snapshot")),
        ] {
            let mut mutated = backup.clone();
            mutated[field] = replacement;
            match serde_json::from_value::<AccountBackupReceipt>(mutated) {
                Ok(receipt) => assert!(!receipt.valid_for(INSTALL, RELEASE, ACCOUNT), "{field}"),
                Err(_) => {}
            }
        }
        for field in ["installation_id", "snapshot_id", "operation_id"] {
            let mut missing = backup.clone();
            missing.as_object_mut().unwrap().remove(field);
            assert!(serde_json::from_value::<AccountBackupReceipt>(missing).is_err());
        }
        let mut extra = backup.clone();
        extra["unexpected"] = json!("accepted");
        assert!(serde_json::from_value::<AccountBackupReceipt>(extra).is_err());

        let restore = serde_json::to_value(AccountRestoreReceipt::new(
            INSTALL,
            RELEASE,
            ACCOUNT,
            "restore-1234",
        ))
        .unwrap();
        let mut incomplete = restore.clone();
        incomplete["reconcile_required"] = json!(false);
        assert!(
            !serde_json::from_value::<AccountRestoreReceipt>(incomplete)
                .unwrap()
                .valid_for(INSTALL, RELEASE, ACCOUNT, "restore-1234")
        );
        let mut false_snapshot = restore.clone();
        false_snapshot["snapshot_id"] = json!(ACCOUNT_SNAPSHOT);
        assert!(serde_json::from_value::<AccountRestoreReceipt>(false_snapshot).is_err());
        let mut missing = restore;
        missing
            .as_object_mut()
            .unwrap()
            .remove("reconcile_required");
        assert!(serde_json::from_value::<AccountRestoreReceipt>(missing).is_err());
    }

    #[test]
    fn finance_receipts_reject_unknown_state_invalid_digest_and_replay_claims() {
        let backup = serde_json::to_value(FinanceBackupReceipt::new(
            INSTALL,
            RELEASE,
            FINANCE_SNAPSHOT,
            Vec::new(),
            Vec::new(),
            "a".repeat(64),
        ))
        .unwrap();
        let mut tampered = backup.clone();
        tampered["sha256"] = json!("not-a-digest");
        assert!(
            !serde_json::from_value::<FinanceBackupReceipt>(tampered)
                .unwrap()
                .valid_for(INSTALL, RELEASE)
        );
        let mut tampered = backup.clone();
        tampered["scope"] = json!("account");
        assert!(serde_json::from_value::<FinanceBackupReceipt>(tampered).is_err());
        let mut tampered = backup;
        tampered["snapshot_id"] = json!("finance-invalid");
        assert!(
            !serde_json::from_value::<FinanceBackupReceipt>(tampered)
                .unwrap()
                .valid_for(INSTALL, RELEASE)
        );

        let restore = serde_json::to_value(FinanceRestoreReceipt::new(
            INSTALL,
            RELEASE,
            "restore-1234",
            FINANCE_SNAPSHOT,
            Vec::new(),
            Vec::new(),
        ))
        .unwrap();
        let mut tampered = restore.clone();
        tampered["source_readiness"] = json!("READY");
        assert!(serde_json::from_value::<FinanceRestoreReceipt>(tampered).is_err());
        let mut tampered = restore.clone();
        tampered["reconcile_required"] = json!(false);
        assert!(
            !serde_json::from_value::<FinanceRestoreReceipt>(tampered)
                .unwrap()
                .valid_for(INSTALL, RELEASE, "restore-1234", FINANCE_SNAPSHOT)
        );
        let mut unexpected = restore;
        unexpected["live_trading_enabled"] = Value::Bool(true);
        assert!(serde_json::from_value::<FinanceRestoreReceipt>(unexpected).is_err());
    }
}
