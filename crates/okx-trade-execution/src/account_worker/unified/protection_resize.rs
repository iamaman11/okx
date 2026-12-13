//! Stop resizing uses original billed-reduction proof and a coherent owner snapshot.
use super::{UnifiedFinanceHandle, require_verified_live_finance_authority};
use crate::{
    AccountStore, ProtectionReceipt, ProtectionResizeBatch, ProtectionResizeRequest,
    ProtectionResizeSource, ProtectionRetirementEvidence, StoreError, StoreResult,
};
use std::time::Instant;

fn resize_source(
    db: &rusqlite::Connection,
    scope: (&str, &str),
    request: &ProtectionResizeRequest,
) -> StoreResult<ProtectionResizeBatch> {
    AccountStore::protection_resize_source_sql(
        db,
        Some(scope),
        &request.reduction_id,
        &request.order_id,
        request.filled,
        request.venue_at,
        request.position_qty,
    )
}

fn matching_source(
    db: &rusqlite::Connection,
    scope: (&str, &str),
    request: &ProtectionResizeRequest,
    expected_hash: &str,
) -> StoreResult<ProtectionResizeSource> {
    for target in resize_source(db, scope, request)?.targets {
        if target.request_hash == expected_hash {
            return Ok(target);
        }
        // The SQL owner also enforces ordering. A caller cannot claim
        // another mutation merely by supplying a later target's hash.
        if !target.is_confirmed() {
            return Err(StoreError::Invalid(
                "PROTECTION_ADJUSTMENT_PREDECESSOR_PENDING",
            ));
        }
    }
    Err(StoreError::Invalid("PROTECTION_SHRINK_SOURCE_CHANGED"))
}

impl UnifiedFinanceHandle {
    pub async fn protection_resize_source(
        &self,
        deadline: Instant,
        account: String,
        request: ProtectionResizeRequest,
    ) -> StoreResult<ProtectionResizeBatch> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let result = resize_source(&tx, (&installation, &account), &request)?;
            tx.commit()?;
            Ok(result)
        })
        .await
    }

    /// Read the immutable local terminal receipt in one owner snapshot.
    pub async fn verified_reduce_terminal_receipt(
        &self,
        deadline: Instant,
        account: String,
        reduction_id: String,
        order_id: String,
        filled: rust_decimal::Decimal,
        venue_at: i64,
    ) -> StoreResult<Option<String>> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let result = AccountStore::verified_reduce_terminal_receipt_sql(
                &tx,
                (&installation, &account),
                &reduction_id,
                &order_id,
                filled,
                venue_at,
            )?;
            tx.commit()?;
            Ok(result)
        })
        .await
    }

    /// A local reducing order has no central grant. Retire its marker
    /// only after the original owner confirms every allocated stop.
    pub async fn acknowledge_verified_partial_reduce(
        &self,
        deadline: Instant,
        account: String,
        request: ProtectionResizeRequest,
    ) -> StoreResult<()> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            AccountStore::acknowledge_verified_partial_reduce_sql(
                &tx,
                (&installation, &account),
                &request,
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(())
        })
        .await
    }

    /// The original allocation/lot/stop proof must still match when the
    /// owner commits the single-send fence, not just at an earlier GET.
    pub async fn begin_protection_resize(
        &self,
        deadline: Instant,
        account: String,
        request: ProtectionResizeRequest,
        expected_hash: String,
    ) -> StoreResult<bool> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            let scope = (&installation[..], &account[..]);
            let source = matching_source(&tx, scope, &request, &expected_hash)?;
            if source.verified.is_some() {
                return Ok(false);
            }
            let fresh = AccountStore::begin_operation_sql(
                &tx,
                Some(scope),
                &source.operation_key,
                &expected_hash,
                "protection_shrink",
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(fresh)
        })
        .await
    }

    /// The adapter has independently checked the original ACK. Preserve it
    /// even if a later source read is unavailable; never create a new BEGIN.
    pub async fn acknowledge_protection_resize(
        &self,
        deadline: Instant,
        account: String,
        operation_key: String,
        hash: String,
    ) -> StoreResult<()> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            let scope = Some((&installation[..], &account[..]));
            let prior = AccountStore::operation_sql(&tx, scope, &operation_key)?
                .ok_or(StoreError::Invalid("PROTECTION_SHRINK_BEGIN_MISSING"))?;
            if !operation_key.starts_with("protection-shrink:")
                || prior.kind != "protection_shrink"
                || prior.request_hash != hash
                || !matches!(prior.result_ref.as_str(), "POSTING" | "ACK_SOURCE_PENDING")
            {
                return Err(StoreError::Invalid("PROTECTION_SHRINK_ACK_CONFLICT"));
            }
            if prior.result_ref == "POSTING" {
                // A delayed ACK must not rewrite a completed source-only
                // confirmation or its original BEGIN timestamp.
                if let Some(done) =
                    AccountStore::operation_sql(&tx, scope, &format!("{operation_key}:verified"))?
                    && done.kind == "protection_shrink_verified"
                    && done.request_hash == hash
                    && done.result_ref == "VERIFIED_FROM_SOURCE"
                {
                    return Ok(());
                }
                AccountStore::operation_receipt_sql(
                    &tx,
                    scope,
                    &operation_key,
                    &hash,
                    "protection_shrink",
                    "ACK_SOURCE_PENDING",
                    super::opening_ingress::owner_now_ms()?,
                )?;
            }
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(())
        })
        .await
    }

    pub async fn confirm_protection_resize(
        &self,
        deadline: Instant,
        account: String,
        request: ProtectionResizeRequest,
        new_protection: ProtectionReceipt,
        hash: String,
        recovered_venue_at: Option<i64>,
    ) -> StoreResult<()> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            let scope = (&installation[..], &account[..]);
            let source = matching_source(&tx, scope, &request, &hash)?;
            let ack = source
                .prior
                .ok_or(StoreError::Invalid(if recovered_venue_at.is_some() {
                    "PROTECTION_SHRINK_BEGIN_MISSING"
                } else {
                    "PROTECTION_SHRINK_ACK_MISSING"
                }))?;
            let now = super::opening_ingress::owner_now_ms()?;
            if ack.kind != "protection_shrink" || ack.request_hash != hash || ack.committed_at <= 0
            {
                return Err(StoreError::Invalid("PROTECTION_SHRINK_ACK_CONFLICT"));
            }
            let confirmation = match (ack.result_ref.as_str(), recovered_venue_at) {
                ("ACK_SOURCE_PENDING", None) => "VERIFIED",
                ("POSTING", Some(at))
                    if at >= ack.committed_at
                        && at >= request.venue_at
                        && at <= new_protection.verified_at =>
                {
                    "VERIFIED_FROM_SOURCE"
                }
                _ => return Err(StoreError::Invalid("PROTECTION_SHRINK_ACK_CONFLICT")),
            };
            if source.remaining_quantity <= rust_decimal::Decimal::ZERO
                || new_protection.intent_id != source.opening.intent_id
                || new_protection.algo_id != source.old_stop.algo_id
                || new_protection.quantity != source.remaining_quantity
                || new_protection.verified_at < ack.committed_at
                || new_protection.verified_at > now
                || new_protection.source_digest.len() != 64
                || !new_protection
                    .source_digest
                    .bytes()
                    .all(|v| v.is_ascii_hexdigit())
            {
                return Err(StoreError::Invalid(
                    "PROTECTION_SHRINK_CONFIRMATION_MISMATCH",
                ));
            }
            if let Some(verified) = source.verified {
                if verified.kind != "protection_shrink_verified"
                    || verified.request_hash != hash
                    || verified.result_ref != confirmation
                    || source.old_stop.quantity != source.remaining_quantity
                {
                    return Err(StoreError::Invalid(
                        "PROTECTION_SHRINK_VERIFIED_RECEIPT_MISMATCH",
                    ));
                }
                return Ok(());
            }
            AccountStore::verify_protection_sql(&tx, Some(scope), &new_protection)?;
            AccountStore::operation_receipt_sql(
                &tx,
                Some(scope),
                &format!("{}:verified", source.operation_key),
                &hash,
                "protection_shrink_verified",
                confirmation,
                now,
            )?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(())
        })
        .await
    }

    /// Retire the exact exhausted origin, preserving the historical positive
    /// protection receipt. Cancellation is not a zero-size live stop or a
    /// central risk release. A lost ACK can be resolved by fresh independent
    /// terminal detail plus complete inventory and position observation.
    pub async fn confirm_protection_retirement(
        &self,
        deadline: Instant,
        account: String,
        request: ProtectionResizeRequest,
        evidence: ProtectionRetirementEvidence,
        hash: String,
    ) -> StoreResult<()> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            let scope = (&installation[..], &account[..]);
            let source = matching_source(&tx, scope, &request, &hash)?;
            let begin = source
                .prior
                .ok_or(StoreError::Invalid("PROTECTION_SHRINK_BEGIN_MISSING"))?;
            let now = super::opening_ingress::owner_now_ms()?;
            if begin.kind != "protection_shrink"
                || begin.request_hash != hash
                || !matches!(begin.result_ref.as_str(), "POSTING" | "ACK_SOURCE_PENDING")
                || begin.committed_at <= 0
            {
                return Err(StoreError::Invalid("PROTECTION_RETIREMENT_BEGIN_CONFLICT"));
            }
            if source.remaining_quantity != rust_decimal::Decimal::ZERO
                || evidence.original_intent_id != source.opening.intent_id
                || evidence.algo_id != source.old_stop.algo_id
                || evidence.venue_updated_at_ms < request.venue_at
                || [
                    evidence.detail_observed_at_ms,
                    evidence.inventory_observed_at_ms,
                    evidence.position_observed_at_ms,
                ]
                .into_iter()
                .any(|at| at < begin.committed_at || at > now)
                || evidence.inventory_observed_at_ms < evidence.detail_observed_at_ms
                || evidence.position_observed_at_ms < evidence.inventory_observed_at_ms
                || evidence.source_digest.len() != 64
                || !evidence
                    .source_digest
                    .bytes()
                    .all(|v| v.is_ascii_hexdigit())
            {
                return Err(StoreError::Invalid("PROTECTION_RETIREMENT_SOURCE_MISMATCH"));
            }
            if let Some(verified) = source.verified {
                let saved: ProtectionRetirementEvidence =
                    serde_json::from_str(&verified.result_ref).map_err(|_| {
                        StoreError::Invalid("PROTECTION_RETIREMENT_RECEIPT_CORRUPT")
                    })?;
                if verified.kind != "protection_shrink_verified"
                    || verified.request_hash != hash
                    || saved.original_intent_id != evidence.original_intent_id
                    || saved.algo_id != evidence.algo_id
                    || saved.venue_updated_at_ms != evidence.venue_updated_at_ms
                {
                    return Err(StoreError::Invalid(
                        "PROTECTION_RETIREMENT_RECEIPT_CONFLICT",
                    ));
                }
                return Ok(());
            }
            let proof = serde_json::to_string(&evidence)
                .map_err(|_| StoreError::Invalid("PROTECTION_RETIREMENT_PROOF_ENCODING"))?;
            AccountStore::operation_receipt_sql(
                &tx,
                Some(scope),
                &format!("{}:verified", source.operation_key),
                &hash,
                "protection_shrink_verified",
                &proof,
                now,
            )?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(())
        })
        .await
    }
}
