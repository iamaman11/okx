//! Original campaign history/readiness rules on the installation writer.
use super::{UnifiedFinanceHandle, finance_authority::require_preparation_authority};
use crate::{AccountStore, StoreError, StoreResult};
use std::time::{Duration, Instant};

fn commit_progress(result: &StoreResult<impl Sized>) -> bool {
    result.is_ok()
        || matches!(
            result,
            Err(StoreError::Invalid(
                "CAMPAIGN_DELTA_BATCH_PENDING" | "CAMPAIGN_RECEIPT_BATCH_PENDING"
            ))
        )
}
fn validate_cohort(accounts: &[String]) -> StoreResult<()> {
    if accounts.is_empty()
        || accounts.len() > 32
        || accounts
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != accounts.len()
    {
        return Err(StoreError::Invalid("ENTRY_OPENING_COHORT_INVALID"));
    }
    Ok(())
}

impl UnifiedFinanceHandle {
    /// Check every requested cohort member on one original read-only
    /// SQLite snapshot. No readiness receipt or trading grant is created.
    pub async fn verify_campaign_cohort_readiness(
        &self,
        deadline: Instant,
        accounts: Vec<String>,
        campaign: String,
        from: i64,
        through: i64,
    ) -> StoreResult<()> {
        validate_cohort(&accounts)?;
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            for account in accounts {
                AccountStore::verify_campaign_entry_readiness_sql(
                    &tx,
                    Some((&installation, &account)),
                    &campaign,
                    from,
                    through,
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }
    pub async fn refresh_campaign_entry_readiness(
        &self,
        deadline: Instant,
        account: String,
        campaign: String,
        from: i64,
        through: i64,
    ) -> StoreResult<()> {
        self.refresh_campaign_cohort_readiness(deadline, vec![account], campaign, from, through)
            .await
    }

    /// The maintenance cohort has one installation writer and one cutoff.
    /// Keep each original account validation and bounded-progress receipt,
    /// but pay for at most one durable COMMIT instead of one per account.
    /// A refusal stops at that account, preserving prior successful progress.
    /// A storage error aborts the transaction; no unconfirmed progress is READY.
    pub async fn refresh_campaign_cohort_readiness(
        &self,
        deadline: Instant,
        accounts: Vec<String>,
        campaign: String,
        from: i64,
        through: i64,
    ) -> StoreResult<()> {
        validate_cohort(&accounts)?;
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let started = Instant::now();
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let begin_ms = started.elapsed().as_millis();
            let permission_started = Instant::now();
            require_preparation_authority(&tx, &installation)?;
            let permission_ms = permission_started.elapsed().as_millis();
            let apply_started = Instant::now();
            let mut result = Ok(());
            let mut progress = false;
            for (index, account) in accounts.into_iter().enumerate() {
                if index > 0 && Instant::now() >= deadline {
                    result = Err(StoreError::Invalid("COMMAND_EXPIRED"));
                    break;
                }
                tx.execute_batch("SAVEPOINT okx_campaign_readiness")?;
                let refreshed = AccountStore::refresh_campaign_entry_readiness_sql(
                    &tx,
                    Some((&installation, &account)),
                    &campaign,
                    from,
                    through,
                );
                if commit_progress(&refreshed) {
                    tx.execute_batch("RELEASE SAVEPOINT okx_campaign_readiness")?;
                    progress = true;
                } else {
                    if matches!(&refreshed, Err(StoreError::Sql(_) | StoreError::Io(_))) {
                        return refreshed;
                    }
                    tx.execute_batch(
                        "ROLLBACK TO SAVEPOINT okx_campaign_readiness;
                         RELEASE SAVEPOINT okx_campaign_readiness",
                    )?;
                }
                if refreshed.is_err() {
                    result = refreshed;
                    break;
                }
            }
            let apply_ms = apply_started.elapsed().as_millis();
            if progress {
                let commit_started = Instant::now();
                let committed = tx.commit();
                let commit_ms = commit_started.elapsed().as_millis();
                if started.elapsed() >= Duration::from_millis(250) || committed.is_err() {
                    eprintln!(
                        "OKX_FINANCE_WRITE_PHASE_V1 operation=refresh_campaign_cohort_readiness begin_ms={begin_ms} permission_ms={permission_ms} apply_ms={apply_ms} commit_ms={commit_ms} success={}",
                        committed.is_ok()
                    );
                }
                committed.map_err(|_| {
                    StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
                })?;
            }
            result
        })
        .await
    }

    pub async fn seal_captured_campaign_baseline(
        &self,
        deadline: Instant,
        account: String,
        campaign: String,
        from: i64,
        through: i64,
    ) -> StoreResult<(rust_decimal::Decimal, String)> {
        let installation = self.installation.clone();
        self.submit_before(Some(deadline), move |db| {
            let started = Instant::now();
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let begin_ms = started.elapsed().as_millis();
            let permission_started = Instant::now();
            require_preparation_authority(&tx, &installation)?;
            let permission_ms = permission_started.elapsed().as_millis();
            let apply_started = Instant::now();
            let result = AccountStore::seal_captured_campaign_baseline_sql(
                &tx,
                Some((&installation, &account)),
                &campaign,
                from,
                through,
            );
            let apply_ms = apply_started.elapsed().as_millis();
            if commit_progress(&result) {
                let commit_started = Instant::now();
                let committed = tx.commit();
                let commit_ms = commit_started.elapsed().as_millis();
                if started.elapsed() >= Duration::from_millis(250) || committed.is_err() {
                    eprintln!(
                        "OKX_FINANCE_WRITE_PHASE_V1 operation=seal_captured_campaign_baseline begin_ms={begin_ms} permission_ms={permission_ms} apply_ms={apply_ms} commit_ms={commit_ms} success={}",
                        committed.is_ok()
                    );
                }
                committed.map_err(|_| {
                    StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
                })?;
            }
            result
        })
        .await
    }
}
