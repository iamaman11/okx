//! Existing protection state and incident rules on the single installation owner.
use super::{UnifiedFinanceHandle, require_verified_live_finance_authority};
use crate::{AccountStore, ProtectionReceipt, StoreError, StoreResult};
use std::time::Instant;
impl UnifiedFinanceHandle {
    /// Persist the original Close deadline before any protective cancellation.
    pub async fn bind_cash_close_request(
        &self,
        deadline: Instant,
        account: String,
        intent: String,
        key_hash: String,
        request_hash: String,
        expires_at_ms: i64,
    ) -> StoreResult<i64> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            let expires = AccountStore::bind_cash_close_request_sql(
                &tx,
                (&installation, &account),
                &intent,
                &key_hash,
                &request_hash,
                expires_at_ms,
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(expires)
        })
        .await
    }

    /// The single installation writer commits the stop claim before the
    /// caller receives it. An uncertain commit never authorizes a send.
    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the exact attempt and source scope explicit."
    )]
    pub async fn claim_cash_spot_stop(
        &self,
        deadline: Instant,
        account: String,
        intent: String,
        attempt: u32,
        input: crate::finance::CashSpotSellInput,
        limits: crate::finance::CashSpotStopLimits,
        sources: crate::CashSpotPlanSources,
    ) -> StoreResult<Option<crate::finance::CashSpotStopClaim>> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            let claim = AccountStore::claim_cash_spot_stop_sql(
                &tx,
                (&installation, &account),
                &intent,
                attempt,
                &input,
                &limits,
                &sources,
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(claim)
        })
        .await
    }

    /// Read the exact stop claim after a lost response or restart. This
    /// read-only transaction cannot create another send grant.
    pub async fn cash_spot_stop_claim(
        &self,
        deadline: Instant,
        account: String,
        intent: String,
    ) -> StoreResult<Option<crate::finance::CashSpotStopClaim>> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let claim =
                AccountStore::cash_spot_stop_claim_sql(&tx, (&installation, &account), &intent)?;
            tx.commit()?;
            Ok(claim)
        })
        .await
    }

    pub async fn bind_cash_spot_stop_triggers(
        &self,
        deadline: Instant,
        account: String,
        triggers: Vec<crate::finance::CashSpotStopTrigger>,
    ) -> StoreResult<Vec<crate::finance::CashSpotStopTrigger>> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            let bound = AccountStore::bind_cash_spot_stop_triggers_sql(
                &tx,
                (&installation, &account),
                &triggers,
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(bound)
        })
        .await
    }

    pub async fn record_cash_stop_no_child(
        &self,
        deadline: Instant,
        account: String,
        proof: crate::finance::CashSpotStopNoChild,
    ) -> StoreResult<crate::finance::CashSpotStopNoChild> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            let saved = AccountStore::record_cash_stop_no_child_sql(
                &tx,
                (&installation, &account),
                &proof,
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(saved)
        })
        .await
    }

    pub async fn settle_cash_stop(
        &self,
        deadline: Instant,
        account: String,
        terminals: Vec<crate::finance::CashSpotStopTerminal>,
    ) -> StoreResult<crate::finance::CashSpotStopSettlement> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            let proof = AccountStore::settle_cash_stop_sql(
                &tx,
                (&installation, &account),
                &terminals,
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(proof)
        })
        .await
    }

    pub async fn verify_protection(
        &self,
        deadline: Instant,
        account: String,
        receipt: ProtectionReceipt,
    ) -> StoreResult<()> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            AccountStore::verify_protection_sql(&tx, Some((&installation, &account)), &receipt)?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(())
        })
        .await
    }
    pub async fn protection_incident(
        &self,
        deadline: Instant,
        account: String,
        intent: String,
        reason: String,
    ) -> StoreResult<()> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            AccountStore::protection_incident_sql(
                &tx,
                Some((&installation, &account)),
                &intent,
                &reason,
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(())
        })
        .await
    }
    pub async fn resolve_protection_incident_after_flat(
        &self,
        deadline: Instant,
        account: String,
        intent: String,
        digest: String,
    ) -> StoreResult<bool> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            let result = AccountStore::resolve_protection_incident_after_flat_sql(
                &tx,
                Some((&installation, &account)),
                &intent,
                &digest,
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(result)
        })
        .await
    }
    pub async fn effective_protected_quantity(
        &self,
        deadline: Instant,
        account: String,
        intent: String,
        filled: rust_decimal::Decimal,
    ) -> StoreResult<Option<rust_decimal::Decimal>> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let result = AccountStore::effective_protected_quantity_sql(
                &tx,
                Some((&installation, &account)),
                &intent,
                filled,
            )?;
            tx.commit()?;
            Ok(result)
        })
        .await
    }
}
