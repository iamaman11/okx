//! Timing and outcome classification for one owner transaction. The domain
//! decides whether to commit (including partial progress and risk denials).
//! The clock never grants a send capability or retries a failed COMMIT.
use super::UnifiedFinanceHandle;
use crate::{
    StoreError, StoreResult,
    account_worker::{WriteDiagnostics, WriteSample},
};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(in crate::account_worker::unified) struct WritePhases {
    begin: Duration,
    permission: Duration,
    commit: Option<Duration>,
    failure: Option<&'static str>,
    sqlite_code: Option<i32>,
}

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

impl WritePhases {
    pub(in crate::account_worker::unified) fn begin<'db>(
        &mut self,
        db: &'db mut Connection,
    ) -> StoreResult<Transaction<'db>> {
        let start = Instant::now();
        let result = db.transaction_with_behavior(TransactionBehavior::Immediate);
        self.begin = start.elapsed();
        if result.is_err() {
            self.failure = Some("begin");
        }
        Ok(result?)
    }

    pub(in crate::account_worker::unified) fn authorize(
        &mut self,
        check: impl FnOnce() -> StoreResult<()>,
    ) -> StoreResult<()> {
        let start = Instant::now();
        let result = check();
        self.permission += start.elapsed();
        if result.is_err() {
            self.failure = Some("permission");
        }
        result
    }

    pub(in crate::account_worker::unified) fn commit(
        &mut self,
        tx: Transaction<'_>,
    ) -> StoreResult<()> {
        let start = Instant::now();
        let result = tx.commit();
        self.commit = Some(start.elapsed());
        result.map_err(|error| {
            self.failure = Some("commit");
            self.sqlite_code = error.sqlite_error().map(|e| e.extended_code);
            StoreError::Invalid("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
        })
    }

    fn sample(
        self,
        name: &'static str,
        elapsed: Duration,
        wait: Duration,
        error: Option<&StoreError>,
    ) -> WriteSample {
        // Includes rollback on early return and the local receipt construction.
        let apply =
            elapsed.saturating_sub(self.begin + self.permission + self.commit.unwrap_or_default());
        let sqlite_code = match error {
            Some(StoreError::Sql(e)) => e.sqlite_error().map(|e| e.extended_code),
            _ => self.sqlite_code,
        };
        WriteSample {
            operation: name,
            queue_us: micros(wait),
            begin_us: micros(self.begin),
            permission_us: micros(self.permission),
            apply_us: micros(apply),
            commit_us: self.commit.map(micros),
            failed_at: self.failure.or_else(|| error.map(|_| "apply")),
            sqlite_code,
        }
    }
}

impl WriteDiagnostics {
    pub(in crate::account_worker) fn record(&mut self, sample: WriteSample) {
        self.last = Some(sample);
        self.total_queue_us += sample.queue_us;
        self.total_begin_us += sample.begin_us;
        self.total_permission_us += sample.permission_us;
        self.total_apply_us += sample.apply_us;
        self.total_commit_us += sample.commit_us.unwrap_or_default();
        if sample.failed_at.is_some() {
            self.last_error = Some(sample);
        }
        if sample.failed_at == Some("commit") {
            self.commit_errors += 1;
        } else if sample.commit_us.is_some() {
            self.commits += 1;
        }
        if sample.commit_us > self.slowest_commit.and_then(|s| s.commit_us) {
            self.slowest_commit = Some(sample);
        }
    }
}

impl UnifiedFinanceHandle {
    pub(in crate::account_worker::unified) async fn submit_write_before<T: Send + 'static>(
        &self,
        deadline: Instant,
        name: &'static str,
        operation: impl FnOnce(&mut Connection, &mut WritePhases) -> StoreResult<T> + Send + 'static,
    ) -> StoreResult<T> {
        self.submit_named_before(Some(deadline), name, move |db, timings, wait| {
            let started = Instant::now();
            let mut phases = WritePhases::default();
            let result = operation(db, &mut phases);
            let elapsed = started.elapsed();
            let sample = phases.sample(name, elapsed, wait, result.as_ref().err());
            // Copy-only critical section, after transaction release. No SQL,
            // logging, serialization or async suspension while locked.
            timings.history.lock().unwrap_or_else(|e| e.into_inner()).record_write(sample);
            if elapsed >= Duration::from_millis(250) || sample.failed_at == Some("commit") {
                // Correlate with OS file flush and scheduling traces only.
                // All durations and admission checks use monotonic clocks.
                let observed = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH).map(micros).unwrap_or_default();
                eprintln!(
                    "OKX_FINANCE_WRITE_PHASE_V2 operation={name} queue_us={} begin_us={} permission_us={} apply_us={} commit_us={} failed_at={} sqlite_code={} pid={} observed_unix_us={observed}",
                    sample.queue_us, sample.begin_us, sample.permission_us, sample.apply_us,
                    sample.commit_us.map_or_else(|| "none".into(), |v| v.to_string()),
                    sample.failed_at.unwrap_or("none"), sample.sqlite_code.unwrap_or(0), std::process::id()
                );
            }
            result
        }).await
    }
}
