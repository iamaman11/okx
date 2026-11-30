//! Operation-specific Research retention receipts. SQLite and SHA ownership
//! remain in `jobs` and `AnalyticsService`; only the existing transport
//! boundary converts these strictly typed receipts into JSON values.

use serde::Serialize;

use super::{StartupOrphanSweep, jobs};

const RETENTION_DAYS: u8 = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum RetentionOperation {
    Inspect,
    Pin,
    Unpin,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct RetentionReceipt {
    schema: &'static str,
    operation: RetentionOperation,
    job_id: String,
    state: jobs::State,
    created_ms: u64,
    // Unlike the durable Job DTO, these three absent fields are intentionally
    // JSON null, not omitted, in the established retention wire contract.
    result_id: Option<String>,
    decision_id: Option<String>,
    pub(super) pinned: bool,
    expires_at_ms: Option<u64>,
    retention_days: u8,
    pin_quota: i64,
    decision_protected: bool,
    trading_authority: bool,
}

impl RetentionReceipt {
    pub(super) fn from_job(job: &jobs::Job, operation: RetentionOperation) -> Self {
        Self {
            schema: "okx.research.retention/v1",
            operation,
            job_id: job.id.clone(),
            state: job.state.clone(),
            created_ms: job.created_ms,
            result_id: job.artifact.clone(),
            decision_id: job.decision_artifact.clone(),
            pinned: job.pinned,
            expires_at_ms: job.expires_at_ms,
            retention_days: RETENTION_DAYS,
            pin_quota: jobs::MAX_PINNED_JOBS,
            decision_protected: job.decision_artifact.is_some(),
            trading_authority: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct RetentionCatalogStats {
    schema: &'static str,
    pub(super) pinned_jobs: i64,
    retained_result_jobs: i64,
    pin_quota: i64,
    retention_days: u8,
    trading_authority: bool,
}

impl RetentionCatalogStats {
    pub(super) fn new(pinned_jobs: i64, retained_result_jobs: i64) -> Self {
        Self {
            schema: "okx.research.retention-stats/v1",
            pinned_jobs,
            retained_result_jobs,
            pin_quota: jobs::MAX_PINNED_JOBS,
            retention_days: RETENTION_DAYS,
            trading_authority: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum StartupOrphanSweepStatus {
    Completed,
    Deferred,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct StartupOrphanSweepReceipt {
    schema: &'static str,
    status: StartupOrphanSweepStatus,
    removed_files: usize,
    // Completed historically emits explicit null; Deferred emits a finite,
    // sanitized startup reason code selected by the existing owner.
    reason_code: Option<&'static str>,
    scope: &'static str,
}

impl From<&StartupOrphanSweep> for StartupOrphanSweepReceipt {
    fn from(value: &StartupOrphanSweep) -> Self {
        let (status, removed_files, reason_code) = match value {
            StartupOrphanSweep::Completed { removed_files } => {
                (StartupOrphanSweepStatus::Completed, *removed_files, None)
            }
            StartupOrphanSweep::Deferred { reason_code } => {
                (StartupOrphanSweepStatus::Deferred, 0, Some(*reason_code))
            }
        };
        Self {
            schema: "okx.research.startup-orphan-sweep/v1",
            status,
            removed_files,
            reason_code,
            scope: "research_evidence_json_only",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub(super) enum RetentionStorageStats {
    Available(AvailableStorageStats),
    Unavailable(UnavailableStorageStats),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct AvailableStorageStats {
    schema: &'static str,
    available: bool,
    used_bytes: u64,
    max_bytes: u64,
    evidence_files: u64,
    source_files: u64,
    orphan_sweep: StartupOrphanSweepReceipt,
    scope: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct UnavailableStorageStats {
    schema: &'static str,
    available: bool,
    reason_code: &'static str,
    orphan_sweep: StartupOrphanSweepReceipt,
}

impl RetentionStorageStats {
    pub(super) fn available(
        stats: okx_research::ArtifactStorageStats,
        sweep: &StartupOrphanSweep,
    ) -> Self {
        Self::Available(AvailableStorageStats {
            schema: "okx.research.sha-payload-storage/v1",
            available: true,
            used_bytes: stats.used_bytes,
            max_bytes: stats.max_bytes,
            evidence_files: stats.evidence_files,
            source_files: stats.source_files,
            orphan_sweep: sweep.into(),
            scope: "research_evidence_and_source_cache_regular_file_lengths_only",
        })
    }

    pub(super) fn unavailable(sweep: &StartupOrphanSweep) -> Self {
        Self::Unavailable(UnavailableStorageStats {
            schema: "okx.research.sha-payload-storage/v1",
            available: false,
            reason_code: "RESEARCH_STORAGE_STATS_UNAVAILABLE",
            orphan_sweep: sweep.into(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum RetentionSideEffects {
    None,
    ResearchCatalogAndImmutableEvidenceOnly,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct RetentionCollectionCounts {
    pub expired_jobs: usize,
    pub collected_jobs: usize,
    pub planned_artifacts: usize,
    pub removed_artifacts: usize,
    pub examined_catalog_roots: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct RetentionCollectionReceipt {
    schema: &'static str,
    dry_run: bool,
    limit: usize,
    retention_days: u8,
    expired_jobs: usize,
    pub(super) collected_jobs: usize,
    planned_artifacts: usize,
    removed_artifacts: usize,
    examined_catalog_roots: usize,
    catalog: RetentionCatalogStats,
    storage: RetentionStorageStats,
    side_effects: RetentionSideEffects,
    trading_authority: bool,
}

impl RetentionCollectionReceipt {
    pub(super) fn new(
        dry_run: bool,
        limit: usize,
        counts: RetentionCollectionCounts,
        catalog: RetentionCatalogStats,
        storage: RetentionStorageStats,
    ) -> Self {
        let side_effects = if counts.collected_jobs == 0 {
            RetentionSideEffects::None
        } else {
            RetentionSideEffects::ResearchCatalogAndImmutableEvidenceOnly
        };
        Self {
            schema: "okx.research.retention-collection/v1",
            dry_run,
            limit,
            retention_days: RETENTION_DAYS,
            expired_jobs: counts.expired_jobs,
            collected_jobs: counts.collected_jobs,
            planned_artifacts: counts.planned_artifacts,
            removed_artifacts: counts.removed_artifacts,
            examined_catalog_roots: counts.examined_catalog_roots,
            catalog,
            storage,
            side_effects,
            trading_authority: false,
        }
    }
}
