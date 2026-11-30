//! Independent retention witnesses against the public Research request boundary.
//!
//! These tests manipulate only the Research-owned test catalog clock. They do
//! not instantiate an Engine, trading sender, account or financial SQLite.
use super::*;
use okx_research_protocol::analytics::ResearchRetentionOperation;

const DAY_MS: u64 = 86_400_000;

fn completed_root(service: &AnalyticsService, n: u8, root: &str) -> String {
    let id = format!("{n:064x}");
    service
        .jobs
        .enqueue(format!("retention-oracle-{n}"), id.clone())
        .unwrap();
    service
        .jobs
        .update(&id, jobs::State::Completed, Some(root.into()), None)
        .unwrap();
    id
}

fn age_job(root: &std::path::Path, id: &str, days: u64) {
    let timestamp = jiff::Timestamp::now().as_millisecond().max(0) as u64;
    let aged_ms = i64::try_from(timestamp.saturating_sub(days * DAY_MS)).unwrap();
    let db = rusqlite::Connection::open(root.join("research-catalog.sqlite")).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE research_jobs SET created_ms=?2 WHERE id=?1",
            rusqlite::params![id, aged_ms],
        )
        .unwrap(),
        1
    );
}

async fn retention(
    service: &AnalyticsService,
    operation: ResearchRetentionOperation,
) -> Result<Value, String> {
    service
        .research(ResearchRequest::Retention { operation })
        .await
}

async fn collect(service: &AnalyticsService, dry_run: bool, limit: u16) -> Result<Value, String> {
    retention(
        service,
        ResearchRetentionOperation::Collect { dry_run, limit },
    )
    .await
}

#[test]
fn retention_storage_dto_preserves_available_and_unavailable_wire_variants() {
    use super::retention_dto::RetentionStorageStats;

    let completed = StartupOrphanSweep::Completed { removed_files: 3 };
    let available = RetentionStorageStats::available(
        okx_research::ArtifactStorageStats {
            used_bytes: 57,
            max_bytes: 1024,
            evidence_files: 2,
            source_files: 1,
        },
        &completed,
    );
    let available = serde_json::to_value(available).unwrap();
    assert_eq!(
        available,
        json!({
            "schema":"okx.research.sha-payload-storage/v1",
            "available":true,
            "used_bytes":57,
            "max_bytes":1024,
            "evidence_files":2,
            "source_files":1,
            "scope":"research_evidence_and_source_cache_regular_file_lengths_only",
            "orphan_sweep":{
                "schema":"okx.research.startup-orphan-sweep/v1",
                "status":"COMPLETED",
                "removed_files":3,
                "reason_code":null,
                "scope":"research_evidence_json_only",
            },
        })
    );
    assert!(available["orphan_sweep"].get("reason_code").is_some());
    assert!(available["orphan_sweep"]["reason_code"].is_null());

    let deferred = StartupOrphanSweep::Deferred {
        reason_code: "RESEARCH_ORPHAN_READ_BUDGET",
    };
    let unavailable = serde_json::to_value(RetentionStorageStats::unavailable(&deferred)).unwrap();
    assert_eq!(
        unavailable,
        json!({
            "schema":"okx.research.sha-payload-storage/v1",
            "available":false,
            "reason_code":"RESEARCH_STORAGE_STATS_UNAVAILABLE",
            "orphan_sweep":{
                "schema":"okx.research.startup-orphan-sweep/v1",
                "status":"DEFERRED",
                "removed_files":0,
                "reason_code":"RESEARCH_ORPHAN_READ_BUDGET",
                "scope":"research_evidence_json_only",
            },
        })
    );
    for key in [
        "scope",
        "used_bytes",
        "max_bytes",
        "evidence_files",
        "source_files",
    ] {
        assert!(
            unavailable.get(key).is_none(),
            "{key} must be absent on error"
        );
    }
}

#[test]
fn retention_collection_dto_preserves_empty_dry_and_live_wire_without_authority() {
    use super::retention_dto::{
        RetentionCatalogStats, RetentionCollectionCounts, RetentionCollectionReceipt,
        RetentionStorageStats,
    };

    let catalog = RetentionCatalogStats::new(1, 2);
    let storage = RetentionStorageStats::available(
        okx_research::ArtifactStorageStats {
            used_bytes: 20,
            max_bytes: 100,
            evidence_files: 2,
            source_files: 0,
        },
        &StartupOrphanSweep::Completed { removed_files: 0 },
    );
    let expected_catalog = json!({
        "schema":"okx.research.retention-stats/v1",
        "pinned_jobs":1,
        "retained_result_jobs":2,
        "pin_quota":1024,
        "retention_days":7,
        "trading_authority":false,
    });
    let expected_storage = json!({
        "schema":"okx.research.sha-payload-storage/v1",
        "available":true,
        "used_bytes":20,
        "max_bytes":100,
        "evidence_files":2,
        "source_files":0,
        "scope":"research_evidence_and_source_cache_regular_file_lengths_only",
        "orphan_sweep":{
            "schema":"okx.research.startup-orphan-sweep/v1",
            "status":"COMPLETED",
            "removed_files":0,
            "reason_code":null,
            "scope":"research_evidence_json_only",
        },
    });
    for dry_run in [true, false] {
        let receipt = RetentionCollectionReceipt::new(
            dry_run,
            8,
            RetentionCollectionCounts::default(),
            catalog.clone(),
            storage.clone(),
        );
        let wire = serde_json::to_value(receipt).unwrap();
        assert_eq!(
            wire,
            json!({
                "schema":"okx.research.retention-collection/v1",
                "dry_run":dry_run,
                "limit":8,
                "retention_days":7,
                "expired_jobs":0,
                "collected_jobs":0,
                "planned_artifacts":0,
                "removed_artifacts":0,
                "examined_catalog_roots":0,
                "catalog":expected_catalog,
                "storage":expected_storage,
                "side_effects":"none",
                "trading_authority":false,
            })
        );
        assert!(wire.get("operation").is_none());
    }
}

#[test]
fn retention_collection_dto_preserves_nonempty_preview_and_live_side_effect_contract() {
    use super::retention_dto::{
        RetentionCatalogStats, RetentionCollectionCounts, RetentionCollectionReceipt,
        RetentionStorageStats,
    };

    let catalog = RetentionCatalogStats::new(0, 2);
    let storage = RetentionStorageStats::unavailable(&StartupOrphanSweep::Deferred {
        reason_code: "RESEARCH_ORPHAN_GRAPH_NODE_LIMIT",
    });
    for dry_run in [true, false] {
        let counts = RetentionCollectionCounts {
            expired_jobs: 1,
            collected_jobs: if dry_run { 0 } else { 1 },
            planned_artifacts: 2,
            removed_artifacts: if dry_run { 0 } else { 2 },
            examined_catalog_roots: 3,
        };
        let wire = serde_json::to_value(RetentionCollectionReceipt::new(
            dry_run,
            16,
            counts,
            catalog.clone(),
            storage.clone(),
        ))
        .unwrap();
        let side_effects = if dry_run {
            "none"
        } else {
            "research_catalog_and_immutable_evidence_only"
        };
        assert_eq!(
            wire,
            json!({
                "schema":"okx.research.retention-collection/v1",
                "dry_run":dry_run,
                "limit":16,
                "retention_days":7,
                "expired_jobs":1,
                "collected_jobs":if dry_run {0} else {1},
                "planned_artifacts":2,
                "removed_artifacts":if dry_run {0} else {2},
                "examined_catalog_roots":3,
                "catalog":{
                    "schema":"okx.research.retention-stats/v1",
                    "pinned_jobs":0,
                    "retained_result_jobs":2,
                    "pin_quota":1024,
                    "retention_days":7,
                    "trading_authority":false,
                },
                "storage":{
                    "schema":"okx.research.sha-payload-storage/v1",
                    "available":false,
                    "reason_code":"RESEARCH_STORAGE_STATS_UNAVAILABLE",
                    "orphan_sweep":{
                        "schema":"okx.research.startup-orphan-sweep/v1",
                        "status":"DEFERRED",
                        "removed_files":0,
                        "reason_code":"RESEARCH_ORPHAN_GRAPH_NODE_LIMIT",
                        "scope":"research_evidence_json_only",
                    },
                },
                "side_effects":side_effects,
                "trading_authority":false,
            })
        );
        assert!(wire.get("operation").is_none());
        assert_eq!(wire["trading_authority"], false);
    }
}

#[tokio::test]
async fn retention_dry_run_never_mutates_catalog_or_sha_evidence() {
    let (directory, service) = artifact_job_fixtures::service();
    let (leaf, _) = service
        .artifacts
        .publish_evidence(&json!([1, 2, 3]))
        .unwrap();
    let (root, _) = service
        .artifacts
        .publish_evidence(&json!({"chunks":[leaf]}))
        .unwrap();
    let id = completed_root(&service, 101, &root);
    age_job(&directory, &id, 8);
    let before = service.jobs.get(&id).unwrap();
    assert_eq!(before.artifact.as_deref(), Some(root.as_str()));

    let preview = collect(&service, true, 10).await.unwrap();
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["schema"], "okx.research.retention-collection/v1");
    assert_eq!(preview["side_effects"], "none");
    assert_eq!(preview["trading_authority"], false);
    assert!(preview.get("operation").is_none());
    let after = service.jobs.get(&id).unwrap();
    assert_eq!(after.artifact, before.artifact);
    assert!(service.artifacts.read_evidence(&root).is_ok());
    assert!(service.artifacts.read_evidence(&leaf).is_ok());

    let retired = collect(&service, false, 10).await.unwrap();
    assert_eq!(retired["dry_run"], false);
    assert_eq!(
        retired["side_effects"],
        "research_catalog_and_immutable_evidence_only"
    );
    assert_eq!(retired["trading_authority"], false);
    assert!(retired.get("operation").is_none());
    assert!(service.jobs.get(&id).unwrap().artifact.is_none());
    assert!(service.artifacts.read_evidence(&root).is_err());
    assert!(service.artifacts.read_evidence(&leaf).is_err());
    // Idempotent re-run cannot revisit a tombstoned job.
    collect(&service, false, 10).await.unwrap();
    drop(service);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn retention_preserves_shared_source_until_last_pin_is_removed() {
    let (directory, service) = artifact_job_fixtures::service();
    let (shared, _) = service
        .artifacts
        .publish_evidence(&json!({"source":"sha-pinned-public-candles"}))
        .unwrap();
    let (protected_root, _) = service
        .artifacts
        .publish_evidence(&json!({"dataset_artifact":shared}))
        .unwrap();
    let (expired_root, _) = service
        .artifacts
        .publish_evidence(&json!({"dataset_artifact":shared,"case":"obsolete"}))
        .unwrap();
    let pinned = completed_root(&service, 102, &protected_root);
    let abandoned = completed_root(&service, 103, &expired_root);

    retention(
        &service,
        ResearchRetentionOperation::Pin {
            job_id: pinned.clone(),
        },
    )
    .await
    .unwrap();
    age_job(&directory, &pinned, 8);
    age_job(&directory, &abandoned, 8);
    collect(&service, false, 10).await.unwrap();
    assert!(service.jobs.get(&pinned).unwrap().pinned);
    assert!(service.artifacts.read_evidence(&protected_root).is_ok());
    assert!(service.artifacts.read_evidence(&shared).is_ok());
    assert!(service.artifacts.read_evidence(&expired_root).is_err());

    retention(
        &service,
        ResearchRetentionOperation::Unpin {
            job_id: pinned.clone(),
        },
    )
    .await
    .unwrap();
    collect(&service, false, 10).await.unwrap();
    assert!(service.artifacts.read_evidence(&protected_root).is_err());
    assert!(service.artifacts.read_evidence(&shared).is_err());
    drop(service);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn retention_explicit_unpin_refuses_accepted_decision() {
    let (directory, service) = artifact_job_fixtures::service();
    let (root, _) = service
        .artifacts
        .publish_evidence(&json!({"kind":"test"}))
        .unwrap();
    let (decision, _) = service
        .artifacts
        .publish_evidence(&json!({"accepted":"immutable-annotation"}))
        .unwrap();
    let id = completed_root(&service, 104, &root);
    let db = rusqlite::Connection::open(directory.join("research-catalog.sqlite")).unwrap();
    db.execute(
        "UPDATE research_jobs SET decision_artifact=?2,pinned=1 WHERE id=?1",
        rusqlite::params![id, decision],
    )
    .unwrap();
    drop(db);
    let error = retention(
        &service,
        ResearchRetentionOperation::Unpin { job_id: id.clone() },
    )
    .await
    .unwrap_err();
    assert_eq!(error, "RESEARCH_DECISION_PIN_PROTECTED");
    assert!(service.jobs.get(&id).unwrap().pinned);
    assert!(service.artifacts.read_evidence(&root).is_ok());
    drop(service);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn retention_corrupt_child_fails_closed_before_deleting_any_root() {
    let (directory, service) = artifact_job_fixtures::service();
    let missing = format!("sha256:{}", "f".repeat(64));
    let (root, _) = service
        .artifacts
        .publish_evidence(&json!({"chunks":[missing]}))
        .unwrap();
    let id = completed_root(&service, 105, &root);
    age_job(&directory, &id, 8);
    assert!(collect(&service, false, 8).await.is_err());
    assert_eq!(
        service.jobs.get(&id).unwrap().artifact.as_deref(),
        Some(root.as_str())
    );
    assert!(service.artifacts.read_evidence(&root).is_ok());
    drop(service);
    // Startup also fails closed; no second process may implicitly retire a
    // root whose references cannot be verified.
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn retention_deep_sha_chain_fails_closed_before_any_retirement() {
    let (directory, service) = artifact_job_fixtures::service();
    let (mut nested, _) = service.artifacts.publish_evidence(&json!([])).unwrap();
    for _ in 0..100 {
        nested = service
            .artifacts
            .publish_evidence(&json!({"chunks":[nested]}))
            .unwrap()
            .0;
    }
    let id = completed_root(&service, 113, &nested);
    age_job(&directory, &id, 8);
    assert_eq!(
        collect(&service, false, 1).await.unwrap_err(),
        "RESEARCH_RETENTION_GRAPH_DEPTH_LIMIT"
    );
    assert_eq!(
        service.jobs.get(&id).unwrap().artifact.as_deref(),
        Some(nested.as_str())
    );
    assert!(service.artifacts.read_evidence(&nested).is_ok());
    drop(service);
    // Resource-budget refusal may never make Research fail to start. The
    // old immutable job stays present and can be inspected after restart.
    let transport = crate::independent_source::test_support::RecordedGet::new(vec![]);
    let restarted = AnalyticsService::new(directory.clone(), transport.client()).unwrap();
    assert_eq!(
        restarted.jobs.get(&id).unwrap().artifact.as_deref(),
        Some(nested.as_str())
    );
    drop(restarted);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn retention_pin_is_durable_across_research_restart() {
    let (directory, service) = artifact_job_fixtures::service();
    let (root, _) = service
        .artifacts
        .publish_evidence(&json!({"kind":"source"}))
        .unwrap();
    let id = completed_root(&service, 106, &root);
    retention(
        &service,
        ResearchRetentionOperation::Pin { job_id: id.clone() },
    )
    .await
    .unwrap();
    age_job(&directory, &id, 8);
    drop(service);

    let transport = crate::independent_source::test_support::RecordedGet::new(vec![]);
    let restarted = AnalyticsService::new(directory.clone(), transport.client()).unwrap();
    let observed = retention(
        &restarted,
        ResearchRetentionOperation::Inspect { job_id: id.clone() },
    )
    .await
    .unwrap();
    assert_eq!(observed["job_id"], id);
    assert_eq!(observed["pinned"], true);
    assert!(restarted.artifacts.read_evidence(&root).is_ok());
    // A duplicate pin request is stable; the persisted pin is the owner.
    retention(
        &restarted,
        ResearchRetentionOperation::Pin { job_id: id.clone() },
    )
    .await
    .unwrap();
    assert!(restarted.jobs.get(&id).unwrap().pinned);
    drop(restarted);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn retention_batch_limit_bounds_actual_retirement() {
    let (directory, service) = artifact_job_fixtures::service();
    for n in [107, 108, 109] {
        let (root, _) = service
            .artifacts
            .publish_evidence(&json!({"case":n}))
            .unwrap();
        let id = completed_root(&service, n, &root);
        age_job(&directory, &id, 8);
    }
    collect(&service, false, 1).await.unwrap();
    assert_eq!(
        [107, 108, 109]
            .into_iter()
            .filter(|n| {
                service
                    .jobs
                    .get(&format!("{n:064x}"))
                    .unwrap()
                    .artifact
                    .is_none()
            })
            .count(),
        1
    );
    collect(&service, false, 2).await.unwrap();
    assert!([107, 108, 109].into_iter().all(|n| {
        service
            .jobs
            .get(&format!("{n:064x}"))
            .unwrap()
            .artifact
            .is_none()
    }));
    drop(service);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn retention_does_not_collect_while_another_job_is_in_flight() {
    let (directory, service) = artifact_job_fixtures::service();
    let (root, _) = service
        .artifacts
        .publish_evidence(&json!({"kind":"expired-but-not-yet-safe"}))
        .unwrap();
    let expired = completed_root(&service, 110, &root);
    age_job(&directory, &expired, 8);
    let active_id = format!("{:064x}", 111);
    service
        .jobs
        .enqueue("retention-active-writer".into(), active_id.clone())
        .unwrap();

    // Active computation can still publish a SHA-identical dependency. Both
    // a typed busy rejection and a zero-work receipt are fail-closed.
    let _ = collect(&service, false, 8).await;
    assert_eq!(
        service.jobs.get(&expired).unwrap().artifact,
        Some(root.clone())
    );
    assert!(service.artifacts.read_evidence(&root).is_ok());

    service
        .jobs
        .update(&active_id, jobs::State::Cancelled, None, None)
        .unwrap();
    collect(&service, false, 8).await.unwrap();
    assert!(service.jobs.get(&expired).unwrap().artifact.is_none());
    drop(service);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn retention_late_pin_cannot_resurrect_an_already_expired_job() {
    let (directory, service) = artifact_job_fixtures::service();
    let (root, _) = service
        .artifacts
        .publish_evidence(&json!({"kind":"obsolete-research-evidence"}))
        .unwrap();
    let id = completed_root(&service, 112, &root);
    age_job(&directory, &id, 8);
    assert_eq!(
        retention(
            &service,
            ResearchRetentionOperation::Pin { job_id: id.clone() }
        )
        .await
        .unwrap_err(),
        "RESULT_EXPIRED"
    );
    assert!(!service.jobs.get(&id).unwrap().pinned);
    collect(&service, false, 1).await.unwrap();
    assert_eq!(
        retention(&service, ResearchRetentionOperation::Pin { job_id: id })
            .await
            .unwrap_err(),
        "RESULT_NOT_READY"
    );
    assert!(service.artifacts.read_evidence(&root).is_err());
    drop(service);
    std::fs::remove_dir_all(directory).unwrap();
}
