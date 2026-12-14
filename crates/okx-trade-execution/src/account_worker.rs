//! One installation financial owner.
use crate::{AccountStorageSnapshot, WalMaintenanceObservation};
use std::sync::atomic::AtomicU64;
mod latency;
pub use latency::{LatencyDistribution, SqlLatencyWindow};

#[derive(Default)]
struct SqlTimingCounters {
    jobs: AtomicU64,
    full: AtomicU64,
    lost_replies: AtomicU64,
    history: std::sync::Mutex<latency::History>,
    last_queue_wait_us: AtomicU64,
    last_sql_owner_us: AtomicU64,
    max_queue_wait_us: AtomicU64,
    max_sql_owner_us: AtomicU64,
    expired_before_enqueue: AtomicU64,
    expired_in_queue: AtomicU64,
}

/// Authenticated pages from a single account capture turn.
pub struct CapturedHistoryBatch {
    pub fills: Vec<(crate::CapturedFillPage, crate::UsdConversionEvidence)>,
    pub bills: Option<(crate::CapturedBillPage, crate::UsdConversionEvidence)>,
}

impl CapturedHistoryBatch {
    /// Only six completed cursor updates with no economic rows can share
    /// the NAV commit. The original binders still validate every page.
    pub fn can_join_nav(&self, as_of: i64, generation: i64) -> bool {
        let current = |cursor: &crate::SourceCursor| {
            cursor.watermark == as_of
                && cursor.generation == generation
                && cursor.cursor.is_empty()
                && cursor.coverage_gaps.is_empty()
        };
        self.fills.len() == 5
            && self
                .fills
                .iter()
                .all(|(page, _)| page.rows.is_empty() && current(&page.cursor))
            && self
                .bills
                .as_ref()
                .is_some_and(|(page, _)| page.rows.is_empty() && current(&page.cursor))
    }
}

/// Observational shutdown phase of the sole installation writer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinanceShutdownPhase {
    ReceivingJobs,
    CheckpointingWal,
    ConfiguringSqliteClose,
    ClosingSqlite,
    ReleasingWriterLease,
    ReleasingAuthorityLease,
    Terminated,
}

/// Bounded, payload-free samples from instrumented write paths.
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct WriteDiagnostics {
    pub commits: u64,
    pub commit_errors: u64,
    pub total_queue_us: u64,
    pub total_begin_us: u64,
    pub total_permission_us: u64,
    pub total_apply_us: u64,
    pub total_commit_us: u64,
    pub last: Option<WriteSample>,
    pub slowest_commit: Option<WriteSample>,
    pub last_error: Option<WriteSample>,
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct WriteSample {
    pub operation: &'static str,
    pub queue_us: u64,
    pub begin_us: u64,
    pub permission_us: u64,
    pub apply_us: u64,
    pub commit_us: Option<u64>,
    pub failed_at: Option<&'static str>,
    pub sqlite_code: Option<i32>,
}

/// Installation-wide observations. A failed operation may still have
/// committed a refusal or a verified prefix. No field grants permission.
#[derive(Clone, Debug, serde::Serialize)]
pub struct AccountSqlTimingV1 {
    pub schema: &'static str,
    pub observed_jobs: u64,
    pub queue_depth: usize,
    pub queue_capacity: usize,
    pub recent_us: SqlLatencyWindow,
    pub last_queue_wait_us: u64,
    pub last_sql_owner_us: u64,
    pub max_queue_wait_us: u64,
    pub max_sql_owner_us: u64,
    pub full: u64,
    pub lost_replies: u64,
    pub writes: WriteDiagnostics,
    pub last_queue_wait_ms: u64,
    pub last_sql_owner_ms: u64,
    pub max_queue_wait_ms: u64,
    pub max_sql_owner_ms: u64,
    pub expired_before_enqueue: u64,
    pub expired_in_queue: u64,
}
#[derive(Clone, Debug, serde::Serialize)]
pub struct MaintenanceEvent {
    pub id: u64,
    pub kind: &'static str,
    pub started_ms: i64,
    pub finished_ms: Option<i64>,
    pub elapsed_us: Option<u64>,
    pub outcome: &'static str,
    pub wal: Option<WalMaintenanceObservation>,
}
#[derive(serde::Serialize)]
pub struct AccountMaintenanceTimingV1 {
    pub schema: &'static str,
    pub state: &'static str,
    pub events: Vec<MaintenanceEvent>,
    pub evicted: u64,
}
#[derive(Clone, Debug, serde::Serialize)]
pub struct AccountStorageReadback {
    pub schema: &'static str,
    pub state: &'static str,
    pub snapshot: Option<AccountStorageSnapshot>,
    pub last_attempt_ms: Option<i64>,
    pub reason_code: Option<String>,
    pub refresh_pending: bool,
    pub refresh_attempts: u64,
    pub publication_skipped: u64,
    pub owner_terminated: bool,
}

mod unified;
pub use crate::risk::{NativeOpeningAccount, NativeOpeningSource};
pub use unified::{
    AdmissionContext, AdmissionIntentId, AdmissionReservationKey, AdmissionRunId,
    CensusObservedAtMs, CensusReadFloorMs, EntrySettlementSources, NativeAccountDiagnosticSnapshot,
    NativeBudgetDenial, NativeCampaignAccountPolicy, NativeCampaignPolicy,
    NativeCampaignPolicyReceipt, NativeCampaignStrategyPolicy, NativeCashReserveRequest,
    NativeEntrySourceFailure, NativeEntrySourceKind, NativeIntentDiagnosticSnapshot,
    NativePostDecision, NativePostRequest, NativeRecoveryProof, NativeReserveDecision,
    NativeReserveRequest, NativeRiskStopDiagnostic, ReportedOpeningCensus, ReportedOpeningReceipt,
    ReportedRiskCensus, StrategyCloseOrigin, StrategyDecisionClaimCommand,
    StrategyDecisionCompletion, StrategyDecisionCompletionCommand, StrategyMutationCommand,
    StrategyOpenOrigin, UnifiedFinanceAccountPolicyReadback, UnifiedFinanceAccountReadback,
    UnifiedFinanceBoundSettlement, UnifiedFinanceBoundSettlementReceipt, UnifiedFinanceBoundUnsent,
    UnifiedFinanceBoundUnsentReceipt, UnifiedFinanceCampaignSummary, UnifiedFinanceHandle,
    UnifiedFinanceInventory, UnifiedFinancePolicy, UnifiedFinancePolicyAccount,
    UnifiedFinanceReservationReadback,
};
#[cfg(test)]
pub(crate) use unified::{
    UnifiedFinanceWrite, UnifiedFinanceWriteReceipt, apply_original_unified_finance_transaction,
    install_reported_opening_sql, native_reservation_receipt_sql, original_bound_entry_source_sql,
    original_bound_unsent_source_sql,
};
#[cfg(test)]
pub(crate) use unified::{test_bind_native_census, test_reserve_reported_sql};
