//! Queue scheduling on the ORIGINAL fresh owner. Atomic markers witness job
//! execution only; financial COMMIT/lost-ACK witnesses live in domain tests.
use super::UnifiedFinanceHandle;
use crate::{AccountStore, NewFinanceInstallation, StoreError};
use std::{
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    task::{Context, Poll, Waker},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

async fn fresh() -> (PathBuf, UnifiedFinanceHandle) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "okx-fresh-owner-queue-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&root).unwrap();
    let owner = UnifiedFinanceHandle::initialize_new(
        root.clone(),
        NewFinanceInstallation {
            installation_id: "installation_queue".into(),
            initialize_request_id: "initialize_queue_001".into(),
            source_tree: "a".repeat(40),
        },
    )
    .await
    .unwrap();
    (root, owner)
}

fn enqueue<F: Future>(future: Pin<&mut F>) {
    assert!(matches!(
        future.poll(&mut Context::from_waker(Waker::noop())),
        Poll::Pending
    ));
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

async fn close(owner: UnifiedFinanceHandle) {
    let mut terminated = owner.termination_signal();
    drop(owner);
    if !*terminated.borrow() {
        tokio::time::timeout(Duration::from_secs(5), terminated.changed())
            .await
            .unwrap()
            .unwrap();
    }
    assert!(*terminated.borrow());
}

/// Original failed-job diagnostic property, now exercised on the real
/// finance.sqlite writer. No test-only per-account SQL owner is involved.
#[tokio::test]
async fn risk_book_contract_fresh_owner_failed_job_counts_and_preserves_installation() {
    let (root, owner) = fresh().await;
    let receipt = owner.installation_receipt(deadline()).await.unwrap();
    let before = owner.sql_timing().observed_jobs;
    let result = owner
        .submit::<()>(|_| Err(StoreError::Invalid("INJECTED_UNIFIED_SQL_FAILURE")))
        .await;
    assert!(matches!(
        result,
        Err(StoreError::Invalid("INJECTED_UNIFIED_SQL_FAILURE"))
    ));
    let after = owner.sql_timing();
    assert_eq!(after.observed_jobs, before + 1);
    assert!(after.last_sql_owner_ms < 5_000);
    assert_eq!(
        owner.installation_receipt(deadline()).await.unwrap(),
        receipt
    );
    close(owner).await;
    let reopened = UnifiedFinanceHandle::open_native(root, receipt.installation_id.clone())
        .await
        .unwrap();
    assert_eq!(
        reopened.installation_receipt(deadline()).await.unwrap(),
        receipt
    );
    close(reopened).await;
}

#[tokio::test]
async fn risk_book_contract_fresh_owner_queue_bounded_128_fifo_and_shutdown() {
    let (root, owner) = fresh().await;
    let initial = owner.installation_receipt(deadline()).await.unwrap();
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let mut blocker = Box::pin(owner.submit(move |_| {
        started_tx.send(()).unwrap();
        release_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| StoreError::Invalid("TEST_QUEUE_BARRIER_TIMEOUT"))?;
        Ok(())
    }));
    enqueue(blocker.as_mut());
    started_rx.await.unwrap();

    let observed = Arc::new(Mutex::new(Vec::new()));
    let mut queued = Vec::new();
    for index in 0..128 {
        let observed = observed.clone();
        let mut job = Box::pin(owner.submit(move |_| {
            observed.lock().unwrap().push(index);
            Ok(index)
        }));
        enqueue(job.as_mut());
        queued.push(job);
    }
    let saturated = owner.sql_timing();
    assert_eq!(saturated.queue_capacity, 128);
    assert_eq!(saturated.queue_depth, 128);
    let rejected_executions = Arc::new(AtomicUsize::new(0));
    let rejected = rejected_executions.clone();
    assert!(matches!(
        owner
            .submit(move |_| {
                rejected.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .await,
        Err(StoreError::Invalid("UNIFIED_FINANCE_QUEUE_FULL"))
    ));
    assert!(observed.lock().unwrap().is_empty());
    release_tx.send(()).unwrap();
    // Shutdown closes admission, then drains the accepted FIFO even though
    // every reply receiver has gone away.
    drop(blocker);
    drop(queued);
    close(owner).await;
    assert_eq!(*observed.lock().unwrap(), (0..128).collect::<Vec<_>>());
    assert_eq!(rejected_executions.load(Ordering::SeqCst), 0);
    let reopened = UnifiedFinanceHandle::open_native(root, initial.installation_id.clone())
        .await
        .unwrap();
    assert_eq!(
        reopened.installation_receipt(deadline()).await.unwrap(),
        initial
    );
    close(reopened).await;
}

#[tokio::test]
async fn risk_book_contract_fresh_owner_queue_deadlines_and_dropped_caller() {
    let (root, owner) = fresh().await;
    let initial = owner.installation_receipt(deadline()).await.unwrap();
    let expired_executions = Arc::new(AtomicUsize::new(0));
    let expired = expired_executions.clone();
    assert!(matches!(
        owner
            .submit_before(Some(Instant::now()), move |_| {
                expired.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .await,
        Err(StoreError::Invalid("UNIFIED_FINANCE_QUEUE_DEADLINE"))
    ));

    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = mpsc::channel::<Instant>();
    let mut blocker = Box::pin(owner.submit(move |_| {
        started_tx.send(()).unwrap();
        let expires = release_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| StoreError::Invalid("TEST_QUEUE_BARRIER_TIMEOUT"))?;
        // The dedicated SQL thread waits until the real deadline; no async
        // reactor is blocked, and every barrier has a bounded timeout.
        assert!(matches!(
            release_rx.recv_timeout(expires.saturating_duration_since(Instant::now())),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        assert!(Instant::now() >= expires);
        Ok(())
    }));
    enqueue(blocker.as_mut());
    started_rx.await.unwrap();
    let expires = Instant::now() + Duration::from_secs(1);
    let expired = expired_executions.clone();
    let mut queued_expired = Box::pin(owner.submit_before(Some(expires), move |_| {
        expired.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }));
    enqueue(queued_expired.as_mut());

    let completed = Arc::new(AtomicUsize::new(0));
    let completed_job = completed.clone();
    let identity = initial.installation_id.clone();
    let mut abandoned = Box::pin(owner.submit(move |db| {
        let receipt = AccountStore::inspect_finance_installation(db, &identity)?;
        completed_job.fetch_add(1, Ordering::SeqCst);
        Ok(receipt)
    }));
    enqueue(abandoned.as_mut());
    drop(abandoned);
    release_tx.send(expires).unwrap();
    blocker.await.unwrap();
    assert!(matches!(
        queued_expired.await,
        Err(StoreError::Invalid("UNIFIED_FINANCE_QUEUE_DEADLINE"))
    ));
    assert_eq!(
        owner.installation_receipt(deadline()).await.unwrap(),
        initial
    );
    assert_eq!(expired_executions.load(Ordering::SeqCst), 0);
    assert_eq!(completed.load(Ordering::SeqCst), 1);
    let timing = owner.sql_timing();
    assert_eq!(timing.expired_before_enqueue, 1);
    assert_eq!(timing.expired_in_queue, 1);
    close(owner).await;
    let reopened = UnifiedFinanceHandle::open_native(root, initial.installation_id.clone())
        .await
        .unwrap();
    assert_eq!(
        reopened.installation_receipt(deadline()).await.unwrap(),
        initial
    );
    close(reopened).await;
}

/// Deadline ownership is decided before SQL, independently of the preceding
/// COMMIT. A watchdog here is longer than the actual admission budget.
#[tokio::test]
async fn deadline_returns_while_writer_is_blocked_and_expired_job_never_runs() {
    let (_, owner) = fresh().await;
    let (started, ready) = tokio::sync::oneshot::channel();
    let (release, blocked) = mpsc::channel();
    let mut blocker = Box::pin(owner.submit(move |_| {
        started.send(()).unwrap();
        blocked.recv_timeout(Duration::from_secs(5)).unwrap();
        Ok(())
    }));
    enqueue(blocker.as_mut());
    ready.await.unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let inside = calls.clone();
    let expires = Instant::now() + Duration::from_millis(50);
    let mut pending = Box::pin(owner.submit_before(Some(expires), move |_| {
        inside.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }));
    enqueue(pending.as_mut());
    let result = tokio::time::timeout(Duration::from_secs(1), pending).await;
    release.send(()).unwrap();
    blocker.await.unwrap();
    owner.installation_receipt(deadline()).await.unwrap(); // FIFO drain barrier
    assert!(matches!(
        result,
        Ok(Err(StoreError::Invalid("UNIFIED_FINANCE_QUEUE_DEADLINE")))
    ));
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(owner.sql_timing().expired_in_queue, 1);
    close(owner).await;
}

#[tokio::test]
async fn deadline_does_not_cancel_an_already_started_write() {
    let (_, owner) = fresh().await;
    let (started, ready) = tokio::sync::oneshot::channel();
    let (release, blocked) = mpsc::channel();
    let expires = Instant::now() + Duration::from_millis(200);
    let mut writing = Box::pin(owner.submit_before(Some(expires), move |db| {
        let tx = db.transaction()?;
        tx.execute_batch("CREATE TEMP TABLE deadline_receipt(value INTEGER); INSERT INTO deadline_receipt VALUES (42)")?;
        started.send(()).unwrap();
        blocked.recv_timeout(Duration::from_secs(5)).unwrap();
        tx.commit()?;
        Ok(42)
    }));
    enqueue(writing.as_mut());
    ready.await.unwrap();
    assert!(
        tokio::time::timeout_at((expires + Duration::from_millis(20)).into(), &mut writing)
            .await
            .is_err()
    );
    release.send(()).unwrap();
    assert_eq!(writing.await.unwrap(), 42);
    assert_eq!(
        owner
            .submit(
                |db| Ok(db.query_row("SELECT value FROM deadline_receipt", [], |r| r
                    .get::<_, i64>(0))?)
            )
            .await
            .unwrap(),
        42
    );
    assert_eq!(owner.sql_timing().expired_in_queue, 0);
    close(owner).await;
}

#[tokio::test]
async fn commit_failure_is_unknown_and_records_only_numeric_sqlite_evidence() {
    let (_, owner) = fresh().await;
    let before = owner.sql_timing().writes;
    let error = owner
        .submit_write_before(deadline(), "write.Prepare", |db, phases| {
            let tx = phases.begin(db)?;
            tx.execute_batch(
                "CREATE TEMP TABLE parent(id INTEGER PRIMARY KEY);
            CREATE TEMP TABLE child(id INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED);
            INSERT INTO child VALUES(42)",
            )?;
            phases.commit(tx)
        })
        .await
        .unwrap_err();
    assert_eq!(
        error.invalid_reason(),
        Some("UNIFIED_FINANCE_OUTCOME_UNKNOWN_DO_NOT_REPLAY")
    );
    let timing = owner.sql_timing();
    assert_eq!(timing.queue_depth, 0);
    assert_eq!(
        timing.recent_us.commit.count,
        (before.commits + before.commit_errors + 1) as usize
    );
    let after = timing.writes;
    assert_eq!(after.commits, before.commits);
    assert_eq!(after.commit_errors, before.commit_errors + 1);
    let sample = after.last_error.unwrap();
    assert_eq!(sample.failed_at, Some("commit"));
    assert!(sample.commit_us.is_some());
    assert_eq!(
        sample.sqlite_code,
        Some(rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY)
    );
    owner.installation_receipt(deadline()).await.unwrap();
    close(owner).await;
}

#[tokio::test]
async fn expired_risk_readbacks_and_unsent_release_do_not_enter_owner() {
    let (root, owner) = fresh().await;
    let before = owner.sql_timing();
    let until = Instant::now();
    let campaign = "campaign".to_owned();
    let account = "okx:real:account".to_owned();
    let summary = owner.campaign_summary_until(until, campaign.clone()).await;
    assert_eq!(
        summary.err().unwrap().invalid_reason(),
        Some("UNIFIED_FINANCE_QUEUE_DEADLINE")
    );
    let scoped = owner
        .stopped_account_summary_until(until, campaign.clone(), account.clone())
        .await;
    assert_eq!(
        scoped.err().unwrap().invalid_reason(),
        Some("UNIFIED_FINANCE_QUEUE_DEADLINE")
    );
    let released = owner
        .release_bound_unsent_until(
            until,
            super::UnifiedFinanceBoundUnsent {
                campaign,
                reservation_key: "reservation".into(),
                plan_sha256: "a".repeat(64),
                expected_sequence: 1,
                account_key: account,
                intent_id: "intent".into(),
                request_hash: "b".repeat(64),
                reason: "COMMAND_EXPIRED".into(),
                record_digest: "c".repeat(64),
            },
        )
        .await;
    assert_eq!(
        released.err().unwrap().invalid_reason(),
        Some("UNIFIED_FINANCE_QUEUE_DEADLINE")
    );
    let after = owner.sql_timing();
    assert_eq!(after.observed_jobs, before.observed_jobs);
    assert_eq!(
        after.expired_before_enqueue,
        before.expired_before_enqueue + 3
    );
    close(owner).await;
    std::fs::remove_dir_all(root).unwrap();
}
