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

// SQLite's NOOP checkpoint reports the logical WAL frontier without
// copying frames or running a checkpoint. Unknown/busy is diagnostic only.
fn wal_frontier(db: &Connection) -> Option<(u64, u64)> {
    let (busy, log, checkpointed): (i64, i64, i64) = db
        .query_row("PRAGMA main.wal_checkpoint(NOOP)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .ok()?;
    (busy == 0 && log >= 0 && checkpointed >= 0 && checkpointed <= log)
        .then_some((log as u64, checkpointed as u64))
}

fn frontier_text(frontier: Option<(u64, u64)>) -> String {
    frontier.map_or_else(|| "none".into(), |(log, done)| format!("{log}:{done}"))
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
            let probe_started = Instant::now();
            let wal_before = wal_frontier(db);
            let before_probe_us = micros(probe_started.elapsed());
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
                let probe_started = Instant::now();
                let wal_after = if sample.commit_us.is_some() && sample.failed_at != Some("commit") {
                    wal_frontier(db)
                } else {
                    None
                };
                let probe_us = before_probe_us.saturating_add(micros(probe_started.elapsed()));
                eprintln!(
                    "OKX_FINANCE_WRITE_PHASE_V2 operation={name} queue_us={} begin_us={} permission_us={} apply_us={} commit_us={} failed_at={} sqlite_code={} pid={} observed_unix_us={observed} wal_before={} wal_after={} wal_probe_us={probe_us}",
                    sample.queue_us, sample.begin_us, sample.permission_us, sample.apply_us,
                    sample.commit_us.map_or_else(|| "none".into(), |v| v.to_string()),
                    sample.failed_at.unwrap_or("none"), sample.sqlite_code.unwrap_or(0), std::process::id(),
                    frontier_text(wal_before), frontier_text(wal_after)
                );
            }
            result
        }).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn noop_wal_frontier_does_not_checkpoint_or_change_durability() {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "okx-wal-frontier-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        let db = Connection::open(root.join("finance.sqlite")).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=FULL;
             PRAGMA wal_autocheckpoint=0;
             CREATE TABLE sample(value INTEGER);
             INSERT INTO sample VALUES(1);",
        )
        .unwrap();
        let before = wal_frontier(&db).unwrap();
        assert!(before.0 > before.1);
        assert_eq!(wal_frontier(&db), Some(before));
        db.execute("UPDATE sample SET value=1", []).unwrap();
        assert_eq!(wal_frontier(&db), Some(before));
        db.execute("UPDATE sample SET value=2", []).unwrap();
        let updated = wal_frontier(&db).unwrap();
        assert!(updated.0 > before.0);
        assert_eq!(updated.1, before.1);
        let _: (i64, i64, i64) = db
            .query_row("PRAGMA main.wal_checkpoint(PASSIVE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        assert_eq!(wal_frontier(&db), Some((updated.0, updated.0)));
        let full: i64 = db
            .pragma_query_value(None, "synchronous", |row| row.get(0))
            .unwrap();
        assert_eq!(full, 2);
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}
