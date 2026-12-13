//! Stop resizing uses original billed-reduction proof and a coherent owner snapshot.
use super::{UnifiedFinanceHandle, require_verified_live_finance_authority};
use crate::{
    AccountStore, ProtectionReceipt, ProtectionResizeRequest, ProtectionResizeSource, StoreError,
    StoreResult,
};
use std::time::Instant;

fn resize_source(
    db: &rusqlite::Connection,
    scope: (&str, &str),
    request: &ProtectionResizeRequest,
) -> StoreResult<ProtectionResizeSource> {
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
    let source = resize_source(db, scope, request)?;
    if source.request_hash != expected_hash {
        return Err(StoreError::Invalid("PROTECTION_SHRINK_SOURCE_CHANGED"));
    }
    Ok(source)
}

impl UnifiedFinanceHandle {
    pub async fn protection_resize_source(
        &self,
        deadline: Instant,
        account: String,
        request: ProtectionResizeRequest,
    ) -> StoreResult<ProtectionResizeSource> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let result = resize_source(&tx, (&installation, &account), &request)?;
            tx.commit()?;
            Ok(result)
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
    ) -> StoreResult<()> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            let scope = (&installation[..], &account[..]);
            let source = matching_source(&tx, scope, &request, &hash)?;
            let ack = source
                .prior
                .ok_or(StoreError::Invalid("PROTECTION_SHRINK_ACK_MISSING"))?;
            let now = super::opening_ingress::owner_now_ms()?;
            if ack.kind != "protection_shrink"
                || ack.request_hash != hash
                || ack.result_ref != "ACK_SOURCE_PENDING"
            {
                return Err(StoreError::Invalid("PROTECTION_SHRINK_ACK_CONFLICT"));
            }
            if new_protection.intent_id != source.opening.intent_id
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
                    || verified.result_ref != "VERIFIED"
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
                "VERIFIED",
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
