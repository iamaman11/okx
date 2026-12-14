//! Original campaign history/readiness rules on the installation writer.
use super::{UnifiedFinanceHandle, finance_authority::require_preparation_authority};
use crate::{AccountStore, StoreError, StoreResult};
use std::time::Instant;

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
        self.write_campaign_cohort(
            deadline,
            accounts,
            "refresh_campaign_cohort_readiness",
            move |tx, installation, account| {
                AccountStore::refresh_campaign_entry_readiness_sql(
                    tx,
                    Some((installation, account)),
                    &campaign,
                    from,
                    through,
                )
            },
        )
        .await
        .map(|_| ())
    }

    /// The initial cohort uses the same bounded SQL owner and commit policy
    /// as a readiness refresh. Each returned proof retains its account scope.
    pub async fn seal_captured_campaign_cohort_baseline(
        &self,
        deadline: Instant,
        accounts: Vec<String>,
        campaign: String,
        from: i64,
        through: i64,
    ) -> StoreResult<Vec<(String, rust_decimal::Decimal, String)>> {
        self.write_campaign_cohort(
            deadline,
            accounts,
            "seal_captured_campaign_baseline",
            move |tx, installation, account| {
                let (spent, digest) = AccountStore::seal_captured_campaign_baseline_sql(
                    tx,
                    Some((installation, account)),
                    &campaign,
                    from,
                    through,
                )?;
                Ok((account.to_owned(), spent, digest))
            },
        )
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
        self.seal_captured_campaign_cohort_baseline(
            deadline,
            vec![account],
            campaign,
            from,
            through,
        )
        .await?
        .pop()
        .map(|(_, spent, digest)| (spent, digest))
        .ok_or(StoreError::Invalid("CAMPAIGN_OPENING_PROOF_MISSING"))
    }

    async fn write_campaign_cohort<T: Send + 'static>(
        &self,
        deadline: Instant,
        accounts: Vec<String>,
        operation: &'static str,
        apply: impl Fn(&rusqlite::Transaction<'_>, &str, &str) -> StoreResult<T> + Send + 'static,
    ) -> StoreResult<Vec<T>> {
        validate_cohort(&accounts)?;
        let installation = self.installation.clone();
        self.submit_write_before(deadline, operation, move |db, phases| {
            let tx = phases.begin(db)?;
            phases.authorize(|| require_preparation_authority(&tx, &installation))?;
            let mut values = Vec::with_capacity(accounts.len());
            let mut result = Ok(());
            let mut progress = false;
            for (index, account) in accounts.into_iter().enumerate() {
                if index > 0 && Instant::now() >= deadline {
                    result = Err(StoreError::Invalid("COMMAND_EXPIRED"));
                    break;
                }
                tx.execute_batch("SAVEPOINT okx_campaign_readiness")?;
                let applied = match apply(&tx, &installation, &account) {
                    Err(error @ (StoreError::Sql(_) | StoreError::Io(_))) => return Err(error),
                    other => other,
                };
                if commit_progress(&applied) {
                    tx.execute_batch("RELEASE SAVEPOINT okx_campaign_readiness")?;
                    progress = true;
                } else {
                    tx.execute_batch(
                        "ROLLBACK TO SAVEPOINT okx_campaign_readiness;
                         RELEASE SAVEPOINT okx_campaign_readiness",
                    )?;
                }
                match applied {
                    Ok(value) => values.push(value),
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                }
            }
            if progress {
                phases.commit(tx)?;
            }
            result.map(|()| values)
        })
        .await
    }
}
