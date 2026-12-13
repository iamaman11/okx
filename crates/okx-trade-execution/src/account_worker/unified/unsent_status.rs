//! Native Status no-send settlement from original SQL under one writer/COMMIT.
use super::{
    UnifiedFinanceBoundUnsent, UnifiedFinanceHandle, UnifiedFinanceWrite,
    UnifiedFinanceWriteReceipt, apply_original_unified_finance_transaction,
    require_verified_live_finance_authority,
};
use crate::{AccountStore, StoreError, StoreResult};
use sha2::{Digest, Sha256};
use std::time::Instant;

impl UnifiedFinanceHandle {
    /// An unconsumed claim is the only authority for a known-unsent failure
    /// after BEGIN_POST. A lost claim or a durable readback cannot call this.
    /// Contract reductions release locally in the same original transaction;
    /// central entry reservations retain their existing reconciliation fence.
    pub async fn abandon_contract_preflight(
        &self,
        deadline: Instant,
        account: String,
        intent: String,
        plan: String,
        claim: crate::CommittedVenueSend,
    ) -> StoreResult<()> {
        let installation = self.installation.clone();
        if !claim.matches(&installation, &account, &intent, &plan) {
            return Err(StoreError::Invalid("POST_CLAIM_IDENTITY_MISMATCH"));
        }
        drop(claim);
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            let original = AccountStore::lookup_trade_intent_sql(
                &tx,
                Some((&installation, &account)),
                &crate::TradeIntentLookup::IntentId(intent.clone()),
            )?
            .ok_or(StoreError::Invalid("INTENT_MISSING"))?;
            if original.plan_hash != plan {
                return Err(StoreError::Invalid("POST_CLAIM_IDENTITY_MISMATCH"));
            }
            let now = super::opening_ingress::owner_now_ms()?;
            if original.risk_increase {
                AccountStore::record_outcome_sql_transaction(
                    &tx,
                    Some((&installation, &account)),
                    &intent,
                    crate::IntentState::Rejected,
                    None,
                    "owner-confirmed-unsent:POST_PREFLIGHT_FAILED",
                    now,
                )?;
            } else {
                AccountStore::reject_claimed_local_contract_unsent_sql(
                    &tx,
                    (&installation, &account),
                    &intent,
                    &plan,
                    now,
                )?;
                AccountStore::acknowledge_local_unsent_release_sql(
                    &tx,
                    Some((&installation, &account)),
                    &intent,
                    &account,
                    now,
                )?;
            }
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(())
        })
        .await
    }

    /// Resolve a failed pre-send attempt using the original durable state.
    /// Rejection, its no-send receipt, RiskBook release and acknowledgement
    /// commit together. A committed BeginPost is an unconditional refusal,
    /// including when its reply/send capability was lost by the caller.
    pub async fn reject_and_release_unsent(
        &self,
        deadline: Instant,
        account: String,
        intent: String,
        plan: String,
        reason: String,
    ) -> StoreResult<()> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            AccountStore::reject_unsent_sql(
                &tx,
                Some((&installation, &account)),
                &intent,
                &reason,
                super::opening_ingress::owner_now_ms()?,
                false,
            )?;
            release_original_unsent_status_sql(&tx, &installation, &account, &intent, &plan)?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(())
        })
        .await
    }

    /// `true` means a local reduce-only reservation; `false` means the
    /// original RiskBook also atomically acknowledged this no-send release.
    /// This operation never calls the venue or manufactures a source proof.
    pub async fn release_unsent_status(
        &self,
        deadline: Instant,
        account: String,
        intent: String,
        plan: String,
    ) -> StoreResult<bool> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            let outcome =
                release_original_unsent_status_sql(&tx, &installation, &account, &intent, &plan)?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(outcome)
        })
        .await
    }
}

fn release_original_unsent_status_sql(
    tx: &rusqlite::Transaction<'_>,
    installation: &str,
    account: &str,
    intent: &str,
    plan: &str,
) -> StoreResult<bool> {
    AccountStore::verify_source_account_sql(tx, installation, account)?;
    let original =
        AccountStore::unsent_release_receipt_sql(tx, Some(installation), account, intent)?
            .ok_or(StoreError::Invalid("DURABLE_UNSENT_SQL_PROOF_MISSING"))?;
    if original.plan_hash != plan {
        return Err(StoreError::Invalid("UNIFIED_UNSENT_STATUS_PLAN_MISMATCH"));
    }
    if original.reservation_key.starts_with("local:") {
        AccountStore::acknowledge_local_unsent_release_sql(
            tx,
            Some((installation, account)),
            intent,
            account,
            super::opening_ingress::owner_now_ms()?,
        )?;
        return Ok(true);
    }
    let campaign = AccountStore::account_policy_sql(tx, Some((installation, account)))?.campaign_id;
    let sequence: i64 = tx.query_row(
        "SELECT book_sequence FROM risk_meta WHERE installation_id=?1 AND campaign_id=?2 AND singleton=1",
        rusqlite::params![installation,campaign], |r|r.get(0),
    )?;
    let expected_sequence = u64::try_from(sequence)
        .map_err(|_| StoreError::Invalid("UNIFIED_UNSENT_STATUS_SEQUENCE_INVALID"))?;
    let record_digest = format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(&original)
                .map_err(|_| StoreError::Invalid("UNIFIED_UNSENT_ORIGINAL_DIGEST_INVALID"))?
        )
    );
    let request = UnifiedFinanceBoundUnsent {
        campaign,
        reservation_key: original.reservation_key,
        plan_sha256: original.plan_hash,
        expected_sequence,
        account_key: original.account_key,
        intent_id: original.intent_id,
        request_hash: original.request_hash,
        reason: original.reason,
        record_digest,
    };
    match apply_original_unified_finance_transaction(
        tx,
        installation,
        UnifiedFinanceWrite::ReleaseBoundUnsent { request },
    )? {
        UnifiedFinanceWriteReceipt::BoundUnsentReleased(_) => Ok(false),
        _ => Err(StoreError::Invalid(
            "UNIFIED_UNSENT_STATUS_RECEIPT_UNEXPECTED",
        )),
    }
}
