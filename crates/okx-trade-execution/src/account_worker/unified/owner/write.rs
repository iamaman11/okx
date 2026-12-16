//! Timing and outcome classification for one owner transaction. The domain
//! decides whether to commit (including partial progress and risk denials).
//! The clock never grants a send capability or retries a failed COMMIT.
use super::UnifiedFinanceHandle;
use crate::{
    StoreError, StoreResult,
    account_worker::{WriteDiagnostics, WriteSample},
};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(in crate::account_worker::unified) struct WritePhases {
    begin: Duration,
    permission: Duration,
    commit: Option<Duration>,
    commit_interval_us: Option<(u64, u64)>,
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
        // One monotonic origin for all SQLite owners in this process.
        // Capture the interval at the actual COMMIT boundary, not at logging.
        static ORIGIN: OnceLock<Instant> = OnceLock::new();
        let origin = *ORIGIN.get_or_init(Instant::now);
        let start = Instant::now();
        let result = tx.commit();
        let end = Instant::now();
        self.commit = Some(end.duration_since(start));
        self.commit_interval_us = Some((
            micros(start.duration_since(origin)),
            micros(end.duration_since(origin)),
        ));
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
            let interval = phases.commit_interval_us;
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
                let commit_interval = interval.map_or_else(|| "none".into(), |(start, end)| format!("{start}:{end}"));
                eprintln!(
                    "OKX_FINANCE_WRITE_PHASE_V2 operation={name} queue_us={} begin_us={} permission_us={} apply_us={} commit_us={} failed_at={} sqlite_code={} pid={} observed_unix_us={observed} wal_before={} wal_after={} wal_probe_us={probe_us} commit_interval_us={commit_interval}",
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

    struct WriterArm {
        samples: Vec<u64>,
        wall_us: u64,
    }

    // Equal write counts on the same four independent scratch files.
    // Two rounds reverse the 1/2/4-writer order to reduce drift.
    fn independent_writers(root: &std::path::Path) -> [WriterArm; 3] {
        use std::{sync::Barrier, thread};

        const OWNERS: usize = 4;
        const PER_ROUND: i64 = 8;
        fn batch(db: &mut Connection, base: i64) -> Vec<u64> {
            let before = wal_frontier(db).unwrap();
            let mut timings = Vec::with_capacity(PER_ROUND as usize);
            for offset in 1..=PER_ROUND {
                let tx = db.transaction().unwrap();
                tx.execute("UPDATE sample SET value=?1", [base + offset])
                    .unwrap();
                let started = Instant::now();
                tx.commit().unwrap();
                timings.push(micros(started.elapsed()));
            }
            let after = wal_frontier(db).unwrap();
            assert!(after.0 > before.0);
            assert_eq!(before.1, 0);
            assert_eq!(after.1, 0);
            let saved: i64 = db
                .query_row("SELECT value FROM sample", [], |row| row.get(0))
                .unwrap();
            assert_eq!(saved, base + PER_ROUND);
            timings
        }

        let mut databases: Vec<_> = (0..OWNERS)
            .map(|index| {
                let db =
                    Connection::open(root.join(format!("independent-{index}.sqlite"))).unwrap();
                db.execute_batch(
                    "PRAGMA journal_mode=WAL;
                     PRAGMA synchronous=FULL;
                     PRAGMA wal_autocheckpoint=0;
                     CREATE TABLE sample(value INTEGER NOT NULL);
                     INSERT INTO sample VALUES(0);",
                )
                .unwrap();
                db
            })
            .collect();
        let mut arms: [WriterArm; 3] = std::array::from_fn(|_| WriterArm {
            samples: Vec::with_capacity(64),
            wall_us: 0,
        });
        for round in 0..2 {
            let order = if round == 0 {
                [1_usize, 2, 4]
            } else {
                [4, 2, 1]
            };
            for (position, parallelism) in order.into_iter().enumerate() {
                let base = (round * 3 + position + 1) as i64 * PER_ROUND;
                let arm = &mut arms[parallelism.ilog2() as usize];
                let started = Instant::now();
                if parallelism == 1 {
                    for db in &mut databases {
                        arm.samples.extend(batch(db, base));
                    }
                } else {
                    for chunk in databases.chunks_mut(parallelism) {
                        let barrier = Barrier::new(chunk.len());
                        let results = thread::scope(|scope| {
                            let barrier = &barrier;
                            let handles: Vec<_> = chunk
                                .iter_mut()
                                .map(|db| {
                                    scope.spawn(move || {
                                        barrier.wait();
                                        batch(db, base)
                                    })
                                })
                                .collect();
                            handles
                                .into_iter()
                                .map(|handle| handle.join().unwrap())
                                .collect::<Vec<_>>()
                        });
                        for timings in results {
                            arm.samples.extend(timings);
                        }
                    }
                }
                arm.wall_us += micros(started.elapsed());
            }
        }
        for db in &databases {
            let full: i64 = db
                .pragma_query_value(None, "synchronous", |row| row.get(0))
                .unwrap();
            assert_eq!(full, 2);
        }
        arms
    }

    // Isolated measurement, not a financial acceptance witness or a time
    // assertion. All variants run on one native machine and one SQLite build.
    #[test]
    fn native_wal_commit_checkpoint_and_flush_diagnostic() {
        use std::fs::File;
        use std::io::{Seek, SeekFrom, Write};

        const SAMPLES: usize = 64;
        fn stats(mut samples: Vec<u64>) -> (u64, u64, u64) {
            assert_eq!(samples.len(), SAMPLES);
            samples.sort_unstable();
            let rank = |percent: usize| samples[(SAMPLES * percent).div_ceil(100) - 1];
            (rank(50), rank(95), rank(100))
        }

        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "okx-wal-measure-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        let mut db = Connection::open(root.join("finance.sqlite")).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=FULL;
             PRAGMA wal_autocheckpoint=0;
             CREATE TABLE sample(value INTEGER NOT NULL);
             INSERT INTO sample VALUES(0);",
        )
        .unwrap();
        let mut flush_file = File::create(root.join("flush-sample")).unwrap();
        flush_file.write_all(&[0_u8; 4096]).unwrap();
        flush_file.sync_all().unwrap();

        // The zero threshold is only for this scratch database; measure
        // normal durable commits separately from the explicit checkpoint.
        let mut commits = Vec::with_capacity(SAMPLES);
        let mut probed_commits = Vec::with_capacity(SAMPLES);
        let mut probes = Vec::with_capacity(SAMPLES);
        let mut flushes = Vec::with_capacity(SAMPLES);
        for value in 1..=SAMPLES as i64 {
            // Interleave variants on the same connection/volume, reversing
            // order each iteration rather than comparing different runners.
            for probe in [value % 2 == 0, value % 2 != 0] {
                if probe {
                    let started = Instant::now();
                    assert!(wal_frontier(&db).is_some());
                    probes.push(micros(started.elapsed()));
                }
                let tx = db.transaction().unwrap();
                let next_value = value * 2 + if probe { 1 } else { 0 };
                tx.execute("UPDATE sample SET value=?1", [next_value])
                    .unwrap();
                let started = Instant::now();
                tx.commit().unwrap();
                let elapsed = micros(started.elapsed());
                if probe {
                    probed_commits.push(elapsed);
                } else {
                    commits.push(elapsed);
                }
            }
            flush_file.seek(SeekFrom::Start(0)).unwrap();
            flush_file.write_all(&[value as u8; 4096]).unwrap();
            let started = Instant::now();
            flush_file.sync_all().unwrap();
            flushes.push(micros(started.elapsed()));
        }
        let pending = wal_frontier(&db).unwrap();
        assert!(pending.0 > pending.1);
        let started = Instant::now();
        let checkpoint: (i64, i64, i64) = db
            .query_row("PRAGMA main.wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        let checkpoint_us = micros(started.elapsed());
        assert_eq!(checkpoint, (0, 0, 0));

        // Use a small test-only threshold to observe genuine automatic
        // checkpoints without artificial sleeps or changing production.
        db.pragma_update(None, "wal_autocheckpoint", 8).unwrap();
        let mut auto_commits = Vec::with_capacity(SAMPLES);
        let mut auto_checkpoint_commits = 0;
        for value in 1..=SAMPLES as i64 {
            let tx = db.transaction().unwrap();
            tx.execute("UPDATE sample SET value=?1", [value]).unwrap();
            let started = Instant::now();
            tx.commit().unwrap();
            auto_commits.push(micros(started.elapsed()));
            let (log, done) = wal_frontier(&db).unwrap();
            if log > 0 && log == done {
                auto_checkpoint_commits += 1;
            }
        }
        assert!(auto_checkpoint_commits > 0);
        assert!(auto_checkpoint_commits < SAMPLES);
        let full: i64 = db
            .pragma_query_value(None, "synchronous", |row| row.get(0))
            .unwrap();
        assert_eq!(full, 2);
        let saved: i64 = db
            .query_row("SELECT value FROM sample", [], |row| row.get(0))
            .unwrap();
        assert_eq!(saved, SAMPLES as i64);
        let commit = stats(commits);
        let probed = stats(probed_commits);
        let probe = stats(probes);
        let auto = stats(auto_commits);
        let flush = stats(flushes);
        // Only fixed numeric evidence; no paths, SQL values or identities.
        println!(
            "OKX_SQLITE_WAL_DIAGNOSTIC_V1 samples={SAMPLES} commit_us={}:{}:{} probed_commit_us={}:{}:{} noop_us={}:{}:{} auto_commit_us={}:{}:{} file_sync_us={}:{}:{} checkpoint_us={checkpoint_us} pending_frames={} auto_checkpoint_commits={auto_checkpoint_commits}",
            commit.0,
            commit.1,
            commit.2,
            probed.0,
            probed.1,
            probed.2,
            probe.0,
            probe.1,
            probe.2,
            auto.0,
            auto.1,
            auto.2,
            flush.0,
            flush.1,
            flush.2,
            pending.0 - pending.1,
        );
        drop(flush_file);
        drop(db);
        let [serial, pair, concurrent] = independent_writers(&root);
        let (serial_wall, pair_wall, concurrent_wall) =
            (serial.wall_us, pair.wall_us, concurrent.wall_us);
        let serial = stats(serial.samples);
        let pair = stats(pair.samples);
        let concurrent = stats(concurrent.samples);
        println!(
            "OKX_SQLITE_WAL_CONTENTION_V2 samples=64 owners=4 serial_commit_us={}:{}:{} pair_commit_us={}:{}:{} concurrent_commit_us={}:{}:{} serial_wall_us={serial_wall} pair_wall_us={pair_wall} concurrent_wall_us={concurrent_wall}",
            serial.0,
            serial.1,
            serial.2,
            pair.0,
            pair.1,
            pair.2,
            concurrent.0,
            concurrent.1,
            concurrent.2
        );
        std::fs::remove_dir_all(root).unwrap();
    }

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
