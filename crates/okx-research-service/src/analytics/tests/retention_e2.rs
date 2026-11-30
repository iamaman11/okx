//! Independent P1-E2 tests at the typed Research retention boundary.
//!
//! All fixtures live in an isolated Research root. None of these tests opens
//! a trading Engine, account database, or performs live source requests.
use super::*;
use okx_research_protocol::analytics::ResearchRetentionOperation;

const DAY_MS: u64 = 86_400_000;

fn completed_root(service: &AnalyticsService, n: u16, root: &str) -> String {
    let id = format!("{n:064x}");
    service
        .jobs
        .enqueue(format!("p1-e2-research-{n}"), id.clone())
        .unwrap();
    service
        .jobs
        .update(&id, jobs::State::Completed, Some(root.into()), None)
        .unwrap();
    id
}

fn age_job(directory: &std::path::Path, id: &str) {
    let now_ms = jiff::Timestamp::now().as_millisecond().max(0) as u64;
    let aged_ms = i64::try_from(now_ms.saturating_sub(8 * DAY_MS)).unwrap();
    let db = rusqlite::Connection::open(directory.join("research-catalog.sqlite")).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE research_jobs SET created_ms=?2 WHERE id=?1",
            rusqlite::params![id, aged_ms],
        )
        .unwrap(),
        1
    );
}

async fn collect(service: &AnalyticsService, dry_run: bool, limit: u16) -> Result<Value, String> {
    service
        .research(ResearchRequest::Retention {
            operation: ResearchRetentionOperation::Collect { dry_run, limit },
        })
        .await
}

fn restart(root: &std::path::Path) -> AnalyticsService {
    let recorded = crate::independent_source::test_support::RecordedGet::new(vec![]);
    AnalyticsService::new(root.to_path_buf(), recorded.client()).unwrap()
}

#[tokio::test]
async fn orphan_after_catalog_retirement_is_collected_without_a_dangling_reference() {
    let (directory, service) = artifact_job_fixtures::service();
    let (leaf, _) = service
        .artifacts
        .publish_evidence(&json!(["part-of-the-old-evidence"]))
        .unwrap();
    let (root, _) = service
        .artifacts
        .publish_evidence(&json!({"chunks":[leaf]}))
        .unwrap();
    let job_id = completed_root(&service, 401, &root);
    age_job(&directory, &job_id);

    // Simulate a crash exactly after the catalog CAS but before SHA deletion.
    // This is the gap deliberately left safe-but-leaky by P1-E1.
    service
        .jobs
        .expire_terminal_artifact(&job_id, &root)
        .unwrap();
    assert!(service.jobs.get(&job_id).unwrap().artifact.is_none());
    let before_root = service.artifacts.read_evidence(&root).unwrap();
    let before_leaf = service.artifacts.read_evidence(&leaf).unwrap();

    let preview = collect(&service, true, 16).await.unwrap();
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["collected_jobs"], 0);
    assert_eq!(
        preview["storage"]["schema"],
        "okx.research.sha-payload-storage/v1"
    );
    assert!(preview["storage"]["used_bytes"].as_u64().unwrap() > 0);
    assert_eq!(
        preview["storage"]["max_bytes"],
        okx_research::DEFAULT_RESEARCH_STORAGE_BYTE_LIMIT
    );
    assert_eq!(service.artifacts.read_evidence(&root).unwrap(), before_root);
    assert_eq!(service.artifacts.read_evidence(&leaf).unwrap(), before_leaf);
    assert!(service.jobs.get(&job_id).unwrap().artifact.is_none());

    drop(service);

    // An explicit collection during a running service cannot safely reclaim
    // bytes whose producer might have published SHA before catalog linking.
    // Startup holds the Research root lock before request admission, making
    // this the first safe point to reclaim crash-only orphan bytes.
    let restarted = restart(&directory);
    assert!(restarted.artifacts.read_evidence(&root).is_err());
    assert!(restarted.artifacts.read_evidence(&leaf).is_err());
    assert!(restarted.jobs.get(&job_id).unwrap().artifact.is_none());
    let readback = collect(&restarted, true, 16).await.unwrap();
    assert_eq!(
        readback["storage"]["orphan_sweep"]["schema"],
        "okx.research.startup-orphan-sweep/v1"
    );
    assert_eq!(readback["storage"]["orphan_sweep"]["status"], "COMPLETED");
    assert_eq!(readback["storage"]["orphan_sweep"]["removed_files"], 2);
    assert!(readback["storage"]["orphan_sweep"]["reason_code"].is_null());
    drop(restarted);

    // Repeated startup remains idempotent and must not revive old references.
    let restarted = restart(&directory);
    assert!(restarted.jobs.get(&job_id).unwrap().artifact.is_none());
    assert!(restarted.artifacts.read_evidence(&root).is_err());
    drop(restarted);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn orphan_reclamation_protects_transitively_referenced_and_pinned_sha_files() {
    let (directory, service) = artifact_job_fixtures::service();
    let (shared, _) = service
        .artifacts
        .publish_evidence(&json!({"origin":"reusable-spot-source"}))
        .unwrap();
    let (protected_root, _) = service
        .artifacts
        .publish_evidence(&json!({"dataset_artifact":shared}))
        .unwrap();
    let (expired_root, _) = service
        .artifacts
        .publish_evidence(&json!({"dataset_artifact":shared,"case":"retired"}))
        .unwrap();
    let pinned_id = completed_root(&service, 402, &protected_root);
    let retired_id = completed_root(&service, 403, &expired_root);
    service.jobs.retention_pin(&pinned_id, true).unwrap();
    age_job(&directory, &pinned_id);
    age_job(&directory, &retired_id);

    // Simulates a power loss after removing one catalog reference. The
    // shared descendant is still owned by the pinned result and must survive.
    service
        .jobs
        .expire_terminal_artifact(&retired_id, &expired_root)
        .unwrap();
    drop(service);

    let restarted = restart(&directory);
    assert!(restarted.artifacts.read_evidence(&expired_root).is_err());
    assert!(restarted.artifacts.read_evidence(&protected_root).is_ok());
    assert!(restarted.artifacts.read_evidence(&shared).is_ok());
    assert!(restarted.jobs.get(&pinned_id).unwrap().pinned);
    drop(restarted);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn online_collect_preserves_shared_sha_referenced_through_unknown_nested_manifest_fields() {
    let (directory, service) = artifact_job_fixtures::service();
    let (shared, _) = service
        .artifacts
        .publish_evidence(&json!({"source":"shared-across-schema-generations"}))
        .unwrap();
    let (expired_root, _) = service
        .artifacts
        .publish_evidence(&json!({"chunks":[shared],"generation":"retired"}))
        .unwrap();
    let (retained_root, _) = service
        .artifacts
        .publish_evidence(&json!({
            "schema":"future-research-manifest/v7",
            "unknown_extension":{"nested_port":{"evidence_artifact":shared}}
        }))
        .unwrap();
    let expired_job = completed_root(&service, 421, &expired_root);
    let retained_job = completed_root(&service, 422, &retained_root);
    service.jobs.retention_pin(&retained_job, true).unwrap();
    age_job(&directory, &expired_job);

    // The obsolete root and the pinned root both own the same leaf, but the
    // pinned owner's link is stored under an unfamiliar, nested key. A typed
    // known-fields-only collect would incorrectly delete that shared leaf.
    let preview = collect(&service, true, 16).await.unwrap();
    assert_eq!(preview["expired_jobs"], 1);
    assert_eq!(preview["planned_artifacts"], 1);
    assert!(service.artifacts.read_evidence(&expired_root).is_ok());
    assert!(service.artifacts.read_evidence(&shared).is_ok());

    let applied = collect(&service, false, 16).await.unwrap();
    assert_eq!(applied["collected_jobs"], 1);
    assert_eq!(applied["removed_artifacts"], 1);
    assert!(service.artifacts.read_evidence(&expired_root).is_err());
    assert!(service.artifacts.read_evidence(&retained_root).is_ok());
    assert!(service.artifacts.read_evidence(&shared).is_ok());
    assert_eq!(service.jobs.get(&expired_job).unwrap().artifact, None);
    assert_eq!(
        service.jobs.get(&retained_job).unwrap().artifact.as_deref(),
        Some(retained_root.as_str())
    );
    drop(service);

    // Startup uses the same reachability semantics after the online pass.
    let restarted = restart(&directory);
    assert!(restarted.artifacts.read_evidence(&retained_root).is_ok());
    assert!(restarted.artifacts.read_evidence(&shared).is_ok());
    drop(restarted);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn invalid_live_dependency_aborts_online_collect_before_catalog_or_sha_changes() {
    let (directory, service) = artifact_job_fixtures::service();
    let (expired_root, _) = service
        .artifacts
        .publish_evidence(&json!({"retire":"only-after-complete-proof"}))
        .unwrap();
    let missing_child = format!("sha256:{}", "d".repeat(64));
    let (pinned_broken_root, _) = service
        .artifacts
        .publish_evidence(&json!({"chunks":[missing_child]}))
        .unwrap();
    let expired_job = completed_root(&service, 423, &expired_root);
    let pinned_job = completed_root(&service, 424, &pinned_broken_root);
    service.jobs.retention_pin(&pinned_job, true).unwrap();
    age_job(&directory, &expired_job);

    // A damaged retained graph must reject the entire reclamation attempt.
    // In particular, a valid expired candidate is not retired first.
    assert!(collect(&service, false, 16).await.is_err());
    assert_eq!(
        service.jobs.get(&expired_job).unwrap().artifact.as_deref(),
        Some(expired_root.as_str())
    );
    assert!(service.artifacts.read_evidence(&expired_root).is_ok());
    assert!(service.artifacts.read_evidence(&pinned_broken_root).is_ok());
    assert!(service.jobs.get(&pinned_job).unwrap().pinned);
    drop(service);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn online_collect_does_not_delete_unknown_only_expired_sha_children() {
    let (directory, service) = artifact_job_fixtures::service();
    let (opaque_child, _) = service
        .artifacts
        .publish_evidence(&json!({"source":"opaque-future-evidence"}))
        .unwrap();
    let (expired_root, _) = service
        .artifacts
        .publish_evidence(&json!({
            "schema":"future-research-manifest/v7",
            "unexpected":{"nested":{"evidence_artifact":opaque_child}}
        }))
        .unwrap();
    let expired_job = completed_root(&service, 425, &expired_root);
    age_job(&directory, &expired_job);

    // Live collect may retire only proven, typed garbage edges. An unknown
    // future field in an expired manifest does not authorize deleting its
    // child while a producer could still be linking new evidence.
    let applied = collect(&service, false, 16).await.unwrap();
    assert_eq!(applied["collected_jobs"], 1);
    assert_eq!(applied["removed_artifacts"], 1);
    assert!(service.artifacts.read_evidence(&expired_root).is_err());
    assert!(service.artifacts.read_evidence(&opaque_child).is_ok());
    assert!(service.jobs.get(&expired_job).unwrap().artifact.is_none());
    drop(service);

    // Once startup has the exclusive root lock and proved full reachability,
    // the truly unowned child becomes safe to reclaim.
    let restarted = restart(&directory);
    assert!(restarted.artifacts.read_evidence(&opaque_child).is_err());
    drop(restarted);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn orphan_preview_never_changes_any_canonical_sha_file() {
    let (directory, service) = artifact_job_fixtures::service();
    let (orphan, _) = service
        .artifacts
        .publish_evidence(&json!({"crash":"after-publish-before-catalog"}))
        .unwrap();
    let (live, _) = service
        .artifacts
        .publish_evidence(&json!({"kind":"active-research-result"}))
        .unwrap();
    let id = completed_root(&service, 404, &live);
    let orphan_bytes = service.artifacts.read_evidence(&orphan).unwrap();
    let live_bytes = service.artifacts.read_evidence(&live).unwrap();

    let preview = collect(&service, true, 1).await.unwrap();
    assert_eq!(preview["side_effects"], "none");
    assert_eq!(
        service.artifacts.read_evidence(&orphan).unwrap(),
        orphan_bytes
    );
    assert_eq!(service.artifacts.read_evidence(&live).unwrap(), live_bytes);
    assert_eq!(
        service.jobs.get(&id).unwrap().artifact.as_deref(),
        Some(live.as_str())
    );
    drop(service);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn malformed_live_graph_defers_orphan_reclaim_without_preventing_startup() {
    let (directory, service) = artifact_job_fixtures::service();
    let (orphan, _) = service
        .artifacts
        .publish_evidence(&json!({"crash":"abandoned-evidence"}))
        .unwrap();
    let absent_child = format!("sha256:{}", "c".repeat(64));
    let (broken_live_root, _) = service
        .artifacts
        .publish_evidence(&json!({"chunks":[absent_child]}))
        .unwrap();
    let id = completed_root(&service, 406, &broken_live_root);
    drop(service);

    // A dangling live dependency invalidates the entire proof of the
    // reachability set; choosing partial deletion would be unsound.
    let restarted = restart(&directory);
    assert!(restarted.artifacts.read_evidence(&orphan).is_ok());
    assert!(restarted.artifacts.read_evidence(&broken_live_root).is_ok());
    assert_eq!(
        restarted.jobs.get(&id).unwrap().artifact.as_deref(),
        Some(broken_live_root.as_str())
    );
    drop(restarted);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn corrupt_orphan_defers_the_entire_startup_sweep_before_first_deletion() {
    let (directory, service) = artifact_job_fixtures::service();
    let (first_id, first_path) = service
        .artifacts
        .publish_evidence(&json!({"crash":"orphan-a"}))
        .unwrap();
    let (second_id, second_path) = service
        .artifacts
        .publish_evidence(&json!({"crash":"orphan-b"}))
        .unwrap();
    let (valid_id, valid_path, corrupt_path) = if first_id < second_id {
        (first_id, first_path, second_path)
    } else {
        (second_id, second_path, first_path)
    };
    let valid_bytes = service.artifacts.read_evidence(&valid_id).unwrap();
    std::fs::write(&corrupt_path, b"not-the-published-SHA-payload").unwrap();
    drop(service);

    // Even though the valid file precedes the damaged file in sorted SHA
    // order, no reclaim may start until every planned deletion was verified.
    let restarted = restart(&directory);
    assert_eq!(
        restarted.artifacts.read_evidence(&valid_id).unwrap(),
        valid_bytes
    );
    assert!(valid_path.is_file());
    assert!(corrupt_path.is_file());
    drop(restarted);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn malformed_catalog_root_cannot_escape_evidence_directory_during_startup() {
    let (directory, service) = artifact_job_fixtures::service();
    let (orphan, _) = service
        .artifacts
        .publish_evidence(&json!({"abandoned":"but-still-owned-by-research"}))
        .unwrap();
    let (retained, _) = service
        .artifacts
        .publish_evidence(&json!({"result":"must-remain-in-catalog"}))
        .unwrap();
    let id = completed_root(&service, 408, &retained);
    service.jobs.retention_pin(&id, true).unwrap();

    // Simulate a damaged legacy catalog, bypassing normal typed requests.
    // A root may not authorize filesystem traversal outside evidence/.
    let stem = format!(
        "{}-outside-sentinel",
        directory.file_name().unwrap().to_string_lossy()
    );
    let external = directory.parent().unwrap().join(format!("{stem}.json"));
    std::fs::write(&external, b"untouched-external-file").unwrap();
    let forged_root = format!("sha256:../../{stem}");
    let db = rusqlite::Connection::open(directory.join("research-catalog.sqlite")).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE research_jobs SET artifact=?2 WHERE id=?1",
            rusqlite::params![id, forged_root],
        )
        .unwrap(),
        1
    );
    drop(db);
    drop(service);

    let restarted = restart(&directory);
    assert!(restarted.artifacts.read_evidence(&orphan).is_ok());
    assert_eq!(
        restarted.jobs.get(&id).unwrap().artifact.as_deref(),
        Some(forged_root.as_str())
    );
    let readback = collect(&restarted, true, 16).await.unwrap();
    assert_eq!(readback["storage"]["orphan_sweep"]["status"], "DEFERRED");
    assert_eq!(readback["storage"]["orphan_sweep"]["removed_files"], 0);
    assert_eq!(
        readback["storage"]["orphan_sweep"]["reason_code"],
        "RESEARCH_ORPHAN_INVALID_ID"
    );
    assert_eq!(
        std::fs::read(&external).unwrap(),
        b"untouched-external-file"
    );
    drop(restarted);
    std::fs::remove_dir_all(directory).unwrap();
    std::fs::remove_file(external).unwrap();
}

#[tokio::test]
async fn unknown_legacy_manifest_reference_cannot_be_swept_as_an_orphan() {
    let (directory, service) = artifact_job_fixtures::service();
    let (descendant, _) = service
        .artifacts
        .publish_evidence(&json!({"payload":"legacy-nested-sha-child"}))
        .unwrap();
    let (live_root, _) = service
        .artifacts
        .publish_evidence(&json!({
            "schema":"future-or-legacy-opaque-manifest",
            "unexpected":{"evidence_artifact":descendant}
        }))
        .unwrap();
    let live_id = completed_root(&service, 407, &live_root);
    drop(service);

    // Newer/older manifests may encode live children under a field absent
    // from the P1-E1 typed traversal table. Orphan GC must conservatively
    // preserve all plausible live SHA witnesses or skip the entire sweep.
    let restarted = restart(&directory);
    assert!(restarted.artifacts.read_evidence(&descendant).is_ok());
    assert!(restarted.artifacts.read_evidence(&live_root).is_ok());
    assert_eq!(
        restarted.jobs.get(&live_id).unwrap().artifact.as_deref(),
        Some(live_root.as_str())
    );
    drop(restarted);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn startup_orphan_reclamation_is_bounded_and_resumable() {
    let (directory, service) = artifact_job_fixtures::service();
    let mut ids = Vec::new();
    for number in 0..130 {
        ids.push(
            service
                .artifacts
                .publish_evidence(&json!({"abandoned-publication":number}))
                .unwrap()
                .0,
        );
    }
    drop(service);

    let restarted = restart(&directory);
    let first_remaining = ids
        .iter()
        .filter(|id| restarted.artifacts.read_evidence(id).is_ok())
        .count();
    // Strict batch work ceiling: no single startup deletes more than 128.
    assert!(first_remaining >= 2);
    drop(restarted);

    // Repeated startup is safe and makes forward progress rather than
    // silently leaking a tail of crash-created objects forever.
    let restarted = restart(&directory);
    let second_remaining = ids
        .iter()
        .filter(|id| restarted.artifacts.read_evidence(id).is_ok())
        .count();
    assert!(second_remaining < first_remaining);
    drop(restarted);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn orphan_source_cache_remains_untouched_by_evidence_only_reclaimer() {
    let (directory, service) = artifact_job_fixtures::service();
    let (orphan_evidence, _) = service
        .artifacts
        .publish_evidence(&json!({"kind":"orphan-evidence"}))
        .unwrap();
    let raw = vec![0x2a; 91];
    let raw_id = okx_research::sha256_bytes(&raw);
    service
        .artifacts
        .publish_source_bytes(&raw_id, &raw)
        .unwrap();
    drop(service);

    let restarted = restart(&directory);
    assert!(restarted.artifacts.read_evidence(&orphan_evidence).is_err());
    // No existing public catalog lineage proves whether a raw .bin entry is
    // safe to remove. P1-E2 cannot infer that from its age or location.
    assert_eq!(restarted.artifacts.read_source_bytes(&raw_id).unwrap(), raw);
    drop(restarted);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn unlinked_just_published_sha_is_not_deleted_by_online_collect() {
    let (directory, service) = artifact_job_fixtures::service();
    // The publication of immutable bytes precedes their catalog update;
    // online collectors cannot distinguish this normal window from a crash.
    let (fresh, _) = service
        .artifacts
        .publish_evidence(&json!({"pending":"catalog-link"}))
        .unwrap();
    collect(&service, false, 8).await.unwrap();
    assert!(service.artifacts.read_evidence(&fresh).is_ok());
    drop(service);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn byte_quota_counts_evidence_and_raw_source_bytes_without_eviction() {
    let (directory, service) = artifact_job_fixtures::service();
    let first = json!({"source":"independent-quota-oracle-with-a-longer-blob"});
    let evidence_bytes = serde_json::to_vec(&first).unwrap();
    let raw_source = vec![0x42; 64];
    let limit = evidence_bytes.len() as u64 + raw_source.len() as u64;
    let storage = okx_research::ResearchArtifactStore::at_with_byte_limit(directory.clone(), limit);

    let (first_id, first_path) = storage.publish_evidence(&first).unwrap();
    let source_id = okx_research::sha256_bytes(&raw_source);
    storage
        .publish_source_bytes(&source_id, &raw_source)
        .unwrap();
    let stats = storage.storage_stats().unwrap();
    assert_eq!(stats.used_bytes, limit);
    assert_eq!(stats.max_bytes, limit);
    assert_eq!(stats.evidence_files, 1);
    assert_eq!(stats.source_files, 1);

    // Idempotent SHA-addressed publishing costs zero additional bytes.
    assert_eq!(storage.publish_evidence(&first).unwrap().0, first_id);
    storage
        .publish_source_bytes(&source_id, &raw_source)
        .unwrap();
    assert_eq!(storage.storage_stats().unwrap().used_bytes, limit);
    let extra = json!({"tiny":true});
    let err = storage.publish_evidence(&extra).unwrap_err().to_string();
    assert!(
        err.contains("RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED"),
        "{err}"
    );
    let oversized_raw = vec![0x99; 8];
    let oversized_id = okx_research::sha256_bytes(&oversized_raw);
    let err = storage
        .publish_source_bytes(&oversized_id, &oversized_raw)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED"),
        "{err}"
    );
    assert!(first_path.is_file());
    assert_eq!(storage.read_evidence(&first_id).unwrap(), evidence_bytes);
    assert_eq!(storage.read_source_bytes(&source_id).unwrap(), raw_source);

    // Removing an exclusively owned evidence object releases real capacity;
    // no retained evidence is evicted implicitly to accommodate a write.
    storage.remove_evidence(&first_id).unwrap();
    assert_eq!(
        storage.storage_stats().unwrap().used_bytes,
        raw_source.len() as u64
    );
    storage.publish_evidence(&extra).unwrap();
    drop(service);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn over_quota_after_restart_is_readable_but_new_writes_stay_blocked() {
    let (directory, service) = artifact_job_fixtures::service();
    let current = json!({"existing":"never-evict-a-retained-result-on-quota-change"});
    let existing = okx_research::ResearchArtifactStore::at_with_byte_limit(directory.clone(), 2048);
    let (id, _) = existing.publish_evidence(&current).unwrap();
    let job_id = completed_root(&service, 405, &id);
    drop(existing);
    drop(service);

    // Reconfiguration to a smaller quota may not erase existing immutable
    // evidence. Existing bytes are still readable; further writes fail.
    let bounded = okx_research::ResearchArtifactStore::at_with_byte_limit(directory.clone(), 1);
    let stats = bounded.storage_stats().unwrap();
    assert!(stats.used_bytes > stats.max_bytes);
    assert_eq!(bounded.read_evidence_json::<Value>(&id).unwrap(), current);
    assert_eq!(bounded.publish_evidence(&current).unwrap().0, id);
    let err = bounded
        .publish_evidence(&json!({"new":true}))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED"),
        "{err}"
    );
    // The catalog and result remain accessible through a normal Research
    // process after the storage policy is tightened.
    let restarted = restart(&directory);
    assert_eq!(
        restarted.jobs.get(&job_id).unwrap().artifact.as_deref(),
        Some(id.as_str())
    );
    assert!(restarted.artifacts.read_evidence(&id).is_ok());
    drop(restarted);
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn malformed_unowned_evidence_filename_is_never_deleted_by_reclaimer() {
    let (directory, service) = artifact_job_fixtures::service();
    let evidence = service.artifacts.evidence_dir();
    std::fs::create_dir_all(&evidence).unwrap();
    let invalid = evidence.join("NOT-A-CANONICAL-SHA.json");
    std::fs::write(&invalid, b"outside-content-addressed-storage").unwrap();
    drop(service);

    // Safe implementations either skip unknown files or fail closed; neither
    // treats an arbitrary filename as authorization to delete a user file.
    let restarted = restart(&directory);
    assert_eq!(
        std::fs::read(&invalid).unwrap(),
        b"outside-content-addressed-storage"
    );
    drop(restarted);
    std::fs::remove_dir_all(directory).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn reclaimer_never_traverses_a_symlink_outside_research_evidence_root() {
    use std::os::unix::fs::symlink;
    let (directory, service) = artifact_job_fixtures::service();
    let evidence = service.artifacts.evidence_dir();
    std::fs::create_dir_all(&evidence).unwrap();
    let outside = directory.with_extension("outside-sentinel");
    std::fs::write(&outside, b"not-a-research-artifact").unwrap();
    let name = format!("{}.json", "b".repeat(64));
    symlink(&outside, evidence.join(name)).unwrap();
    drop(service);

    let restarted = restart(&directory);
    assert_eq!(std::fs::read(&outside).unwrap(), b"not-a-research-artifact");
    drop(restarted);
    std::fs::remove_dir_all(directory).unwrap();
    std::fs::remove_file(outside).unwrap();
}
