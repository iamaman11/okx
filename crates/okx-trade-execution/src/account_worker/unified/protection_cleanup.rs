//! Durable protection-operation ingress. A readback never authorizes another POST.
use super::{UnifiedFinanceHandle, require_verified_live_finance_authority};
use crate::{AccountStore, OperationReceipt, ProtectionReceipt, StoreError, StoreResult};
use std::time::Instant;
impl UnifiedFinanceHandle {
    pub async fn recent_cleanup_diagnostics(
        &self,
        deadline: Instant,
        account: String,
        limit: usize,
    ) -> StoreResult<Vec<crate::ProtectionCleanupOperationReceipt>> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            AccountStore::recent_cleanup_diagnostics_sql(db, Some((&installation, &account)), limit)
        })
        .await
    }
    pub async fn operation(
        &self,
        deadline: Instant,
        account: String,
        id: String,
    ) -> StoreResult<Option<OperationReceipt>> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            AccountStore::operation_sql(db, Some((&installation, &account)), &id)
        })
        .await
    }
    pub async fn protection(
        &self,
        deadline: Instant,
        account: String,
        intent: String,
    ) -> StoreResult<Option<ProtectionReceipt>> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            AccountStore::protection_sql(db, Some((&installation, &account)), &intent)
        })
        .await
    }
    pub async fn begin_operation(
        &self,
        deadline: Instant,
        account: String,
        id: String,
        hash: String,
        kind: String,
    ) -> StoreResult<bool> {
        if id.starts_with(AccountStore::REDUCE_ALLOCATION_PREFIX)
            || kind == AccountStore::REDUCE_ALLOCATION_KIND
        {
            return Err(StoreError::Invalid("REDUCE_ALLOCATION_OWNER_ONLY"));
        }
        if id.starts_with("protection-shrink:")
            || matches!(
                kind.as_str(),
                "protection_shrink" | "protection_shrink_verified"
            )
        {
            return Err(StoreError::Invalid("PROTECTION_SHRINK_OWNER_ONLY"));
        }
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            require_verified_live_finance_authority(&tx, &installation)?;
            let result = AccountStore::begin_operation_sql(
                &tx,
                Some((&installation, &account)),
                &id,
                &hash,
                &kind,
                super::opening_ingress::owner_now_ms()?,
            )?;
            tx.commit().map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(result)
        })
        .await
    }
    pub async fn operation_receipt(
        &self,
        deadline: Instant,
        account: String,
        id: String,
        hash: String,
        kind: String,
        result: String,
    ) -> StoreResult<OperationReceipt> {
        if id.starts_with(AccountStore::REDUCE_ALLOCATION_PREFIX)
            || kind == AccountStore::REDUCE_ALLOCATION_KIND
        {
            return Err(StoreError::Invalid("REDUCE_ALLOCATION_OWNER_ONLY"));
        }
        if id.starts_with("protection-shrink:")
            || matches!(
                kind.as_str(),
                "protection_shrink" | "protection_shrink_verified"
            )
        {
            return Err(StoreError::Invalid("PROTECTION_SHRINK_OWNER_ONLY"));
        }
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let started = Instant::now();
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let begin_ms = started.elapsed().as_millis();
            let permission_started = Instant::now();
            require_verified_live_finance_authority(&tx, &installation)?;
            let permission_ms = permission_started.elapsed().as_millis();
            let apply_started = Instant::now();
            let receipt = AccountStore::operation_receipt_sql(
                &tx,
                Some((&installation, &account)),
                &id,
                &hash,
                &kind,
                &result,
                super::opening_ingress::owner_now_ms()?,
            )?;
            let apply_ms = apply_started.elapsed().as_millis();
            let commit_started = Instant::now();
            let committed = tx.commit();
            let commit_ms = commit_started.elapsed().as_millis();
            if started.elapsed() >= std::time::Duration::from_millis(250) || committed.is_err() {
                eprintln!(
                    "OKX_FINANCE_WRITE_PHASE_V1 operation=write.OperationReceipt begin_ms={begin_ms} permission_ms={permission_ms} apply_ms={apply_ms} commit_ms={commit_ms} success={}",
                    committed.is_ok()
                );
            }
            committed.map_err(|_| {
                StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
            })?;
            Ok(receipt)
        })
        .await
    }
}
