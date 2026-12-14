//! Installation FIFO admission. Only the winner of the start gate can
//! execute SQL or return a definite pre-start expiry. Losing a reply after
//! admission is never a reason to run a financial operation again.
use super::{FinanceJob, UnifiedFinanceHandle};
use crate::{
    StoreError, StoreResult,
    account_worker::{AccountSqlTimingV1, SqlTimingCounters},
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc::error::TrySendError, oneshot};

const EXPIRED: &str = "UNIFIED_FINANCE_QUEUE_DEADLINE";
const UNKNOWN: &str = "UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY";
const SLOW: Duration = Duration::from_millis(250);

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

impl SqlTimingCounters {
    fn expired(&self, name: &'static str, wait: Duration) -> StoreError {
        self.expired_in_queue.fetch_add(1, Relaxed);
        eprintln!(
            "OKX_FINANCE_QUEUE_V1 operation={name} phase=DEQUEUED outcome={EXPIRED} queue_ms={} previous_owner_ms={} max_owner_ms={}",
            wait.as_millis(),
            self.last_sql_owner_us.load(Relaxed) / 1000,
            self.max_sql_owner_us.load(Relaxed) / 1000
        );
        StoreError::Invalid(EXPIRED)
    }

    fn completed(&self, wait: Duration, owner: Duration) {
        let (wait, owner) = (micros(wait), micros(owner));
        self.history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record_job(wait, owner);
        self.jobs.fetch_add(1, Relaxed);
        self.last_queue_wait_us.store(wait, Relaxed);
        self.last_sql_owner_us.store(owner, Relaxed);
        self.max_queue_wait_us.fetch_max(wait, Relaxed);
        self.max_sql_owner_us.fetch_max(owner, Relaxed);
    }
}

impl UnifiedFinanceHandle {
    pub fn sql_timing(&self) -> AccountSqlTimingV1 {
        let t = &self.owner.timings;
        let last_queue_wait_us = t.last_queue_wait_us.load(Relaxed);
        let last_sql_owner_us = t.last_sql_owner_us.load(Relaxed);
        let max_queue_wait_us = t.max_queue_wait_us.load(Relaxed);
        let max_sql_owner_us = t.max_sql_owner_us.load(Relaxed);
        let queue_capacity = self.owner.sender.max_capacity();
        let queue_depth = queue_capacity - self.owner.sender.capacity();
        let (writes, recent_us) = t.recent_timings();
        AccountSqlTimingV1 {
            queue_capacity,
            queue_depth,
            recent_us,
            schema: "okx.account-sql-timing/v1",
            observed_jobs: t.jobs.load(Relaxed),
            last_queue_wait_ms: last_queue_wait_us / 1000,
            last_sql_owner_ms: last_sql_owner_us / 1000,
            max_queue_wait_ms: max_queue_wait_us / 1000,
            max_sql_owner_ms: max_sql_owner_us / 1000,
            last_queue_wait_us,
            last_sql_owner_us,
            max_queue_wait_us,
            max_sql_owner_us,
            expired_before_enqueue: t.expired_before_enqueue.load(Relaxed),
            expired_in_queue: t.expired_in_queue.load(Relaxed),
            writes,
            full: t.full.load(Relaxed),
            lost_replies: t.lost_replies.load(Relaxed),
        }
    }

    pub(in crate::account_worker::unified) async fn submit<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut rusqlite::Connection) -> StoreResult<T> + Send + 'static,
    ) -> StoreResult<T> {
        self.submit_before(None, operation).await
    }

    pub(in crate::account_worker::unified) async fn submit_before<T: Send + 'static>(
        &self,
        deadline: Option<Instant>,
        operation: impl FnOnce(&mut rusqlite::Connection) -> StoreResult<T> + Send + 'static,
    ) -> StoreResult<T> {
        self.submit_named_before(
            deadline,
            std::any::type_name_of_val(&operation),
            move |db, _, _| operation(db),
        )
        .await
    }

    pub(super) async fn submit_named_before<T: Send + 'static>(
        &self,
        deadline: Option<Instant>,
        name: &'static str,
        operation: impl FnOnce(
            &mut rusqlite::Connection,
            &SqlTimingCounters,
            Duration,
        ) -> StoreResult<T>
        + Send
        + 'static,
    ) -> StoreResult<T> {
        let enqueued = Instant::now();
        let counters = &self.owner.timings;
        if deadline.is_some_and(|end| enqueued >= end) {
            counters.expired_before_enqueue.fetch_add(1, Relaxed);
            eprintln!(
                "OKX_FINANCE_QUEUE_V1 operation={name} phase=BEFORE_ENQUEUE outcome={EXPIRED}"
            );
            return Err(StoreError::Invalid(EXPIRED));
        }
        // Only mutual exclusion is needed here. Data travel over the FIFO
        // and oneshot. Dropping the future does not claim the gate.
        let gate = deadline.map(|end| (end, Arc::new(AtomicBool::new(false))));
        let writer_gate = gate.clone();
        let timings = counters.clone();
        let (tx, mut rx) = oneshot::channel();
        let job: FinanceJob = Box::new(move |db| {
            if let Some((_, claimed)) = writer_gate
                && claimed.swap(true, Relaxed)
            {
                return; // the timer already rejected this exact job
            }
            let started = Instant::now();
            let wait = started.duration_since(enqueued);
            if deadline.is_some_and(|end| started >= end) {
                let _ = tx.send(Err(timings.expired(name, wait)));
                return;
            }
            let result = operation(db, &timings, wait);
            let owner = started.elapsed();
            timings.completed(wait, owner);
            if wait >= SLOW || owner >= SLOW {
                eprintln!(
                    "OKX_FINANCE_QUEUE_V1 operation={name} phase=COMPLETED queue_ms={} owner_ms={} success={}",
                    wait.as_millis(),
                    owner.as_millis(),
                    result.is_ok()
                );
            }
            if tx.send(result).is_err() {
                timings.lost_replies.fetch_add(1, Relaxed);
            }
        });
        self.owner
            .sender
            .try_send(job)
            .map_err(|error| match error {
                TrySendError::Full(_) => {
                    counters.full.fetch_add(1, Relaxed);
                    StoreError::Invalid("UNIFIED_FINANCE_QUEUE_FULL")
                }
                TrySendError::Closed(_) => StoreError::Invalid("UNIFIED_FINANCE_WORKER_STOPPED"),
            })?;

        // Time out only admission, never an in-flight transaction. Tokio
        // time may advance independently in tests, so confirm on the same
        // monotonic clock that the SQL thread uses.
        if let Some((end, claimed)) = gate {
            match tokio::time::timeout_at(end.into(), &mut rx).await {
                Ok(reply) => return reply.map_err(|_| StoreError::Invalid(UNKNOWN))?,
                Err(_) if Instant::now() >= end && !claimed.swap(true, Relaxed) => {
                    counters.expired_in_queue.fetch_add(1, Relaxed);
                    eprintln!(
                        "OKX_FINANCE_QUEUE_V1 operation={name} phase=WAIT_EXPIRED outcome={EXPIRED} queue_ms={}",
                        enqueued.elapsed().as_millis()
                    );
                    return Err(StoreError::Invalid(EXPIRED));
                }
                Err(_) => {}
            }
        }
        rx.await.map_err(|_| StoreError::Invalid(UNKNOWN))?
    }
}
