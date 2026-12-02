//! Bounded observations of the existing catalog owner, never a second job store.
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, VecDeque},
    sync::{
        RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

const LIMIT: usize = 128;
// Do not even copy raw error payloads/cancellation keys into the projection.
// Keep SQL output bounded; only Rust safe_reason() classifies the transient
// error text. Untrusted error payloads never enter Snapshot or public JSON.
const COLUMNS: &str = "substr(id,1,129),state,progress,
    CASE WHEN state='completed' AND (length(artifact)=64
        OR (length(artifact)=71 AND substr(artifact,1,7)='sha256:'))
      THEN artifact ELSE NULL END,
    substr(error,1,256),pinned,
    CASE WHEN length(candidate_progress)<=512 THEN candidate_progress ELSE NULL END,
    CASE WHEN length(origin_invocation)<=256 THEN origin_invocation ELSE NULL END,
    CASE WHEN length(producer)<=512 THEN producer ELSE NULL END,
    CASE WHEN length(diagnostic_evidence) BETWEEN 2 AND 4096
      THEN diagnostic_evidence ELSE NULL END";

/// Bounded measurements on the existing Research job, never another store.
/// An absent field is unknown, not an observed zero.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Evidence {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) queue_wait_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) source: Option<crate::source_io::JobSourceObservation>,
}

impl Evidence {
    pub(super) fn valid(&self) -> bool {
        self.source.as_ref().is_none_or(|source| source.valid())
    }
}

/// Safe bounded event labels only; never emit raw source or request errors.
///
/// The single reason-code authority for both live errors and SQL readback.
/// Stored legacy error forms are mapped here, never serialized verbatim.
pub(in crate::analytics) fn safe_reason(error: &str) -> &'static str {
    match error {
        "RESULT_EXPIRED_BY_7_DAY_RETENTION" => "RESULT_EXPIRED_BY_7_DAY_RETENTION",
        "JOB_CANCELLED" => "JOB_CANCELLED",
        "CANCELLED" => "CANCELLED",
        "SOURCE_INVALID" => "SOURCE_INVALID",
        "NONFINITE_SOURCE" => "NONFINITE_SOURCE",
        "CANDLE_RANGE_UNAVAILABLE" => "CANDLE_RANGE_UNAVAILABLE",
        "CANDLE_RANGE_INCOMPLETE" => "CANDLE_RANGE_INCOMPLETE",
        "CANDLE_INTERIOR_GAP" => "CANDLE_INTERIOR_GAP",
        "CANDLE_SOURCE_PAGE_CONFLICT" => "CANDLE_SOURCE_PAGE_CONFLICT",
        "INVALID_FUNDING" => "INVALID_FUNDING",
        "FUNDING_RANGE_UNAVAILABLE" => "FUNDING_RANGE_UNAVAILABLE",
        "FUNDING_RANGE_INCOMPLETE" => "FUNDING_RANGE_INCOMPLETE",
        "GLOBAL_RANK_SOURCE_INCOMPLETE" => "GLOBAL_RANK_SOURCE_INCOMPLETE",
        "RESEARCH_MEMORY_LIMIT" => "RESEARCH_MEMORY_LIMIT",
        "CPU_QUEUE_FULL" => "CPU_QUEUE_FULL",
        "LIVE_SOURCE_DEADLINE" => "LIVE_SOURCE_DEADLINE",
        "RESEARCH_BATCH_ALL_INSTRUMENTS_FAILED" => "RESEARCH_BATCH_ALL_INSTRUMENTS_FAILED",
        "RESEARCH_BATCH_SOURCE_RETRYABLE" => "RESEARCH_BATCH_SOURCE_RETRYABLE",
        "RESEARCH_PUBLIC_TRANSPORT_FAILED" => "RESEARCH_PUBLIC_TRANSPORT_FAILED",
        "RESEARCH_PUBLIC_HTTP_FAILED" => "RESEARCH_PUBLIC_HTTP_FAILED",
        "RESEARCH_PUBLIC_BODY_TOO_LARGE" => "RESEARCH_PUBLIC_BODY_TOO_LARGE",
        "FUNDING_REALIZED_RATE_UNAVAILABLE" => "FUNDING_REALIZED_RATE_UNAVAILABLE",
        "FUNDING_REALIZED_RATE_INVALID" => "FUNDING_REALIZED_RATE_INVALID",
        "FUNDING_CONFLICTING_EVENT_TIMESTAMP" => "FUNDING_CONFLICTING_EVENT_TIMESTAMP",
        "CACHE_MEMORY_LIMIT" => "CACHE_MEMORY_LIMIT",
        "PINNED_DATASET_INVALID" => "PINNED_DATASET_INVALID",
        "NAMED_JOB_KIND_MISMATCH" => "NAMED_JOB_KIND_MISMATCH",
        "PINNED_GRAPH_BARS_LIMIT" => "PINNED_GRAPH_BARS_LIMIT",
        "PINNED_NAMED_GRAPH_FUNDING_SOURCE_UNAVAILABLE" => {
            "PINNED_NAMED_GRAPH_FUNDING_SOURCE_UNAVAILABLE"
        }
        "PINNED_NAMED_GRAPH_BACKTEST_REPLAY_MISMATCH" => {
            "PINNED_NAMED_GRAPH_BACKTEST_REPLAY_MISMATCH"
        }
        "PINNED_NAMED_GRAPH_BACKTEST_SCHEMA_UNSUPPORTED" => {
            "PINNED_NAMED_GRAPH_BACKTEST_SCHEMA_UNSUPPORTED"
        }
        "NAMED_GRAPH_BACKTEST_FINGERPRINT_FAILED" => "NAMED_GRAPH_BACKTEST_FINGERPRINT_FAILED",
        "NAMED_GRAPH_BACKTEST_REPLAY_MISMATCH" => "NAMED_GRAPH_BACKTEST_REPLAY_MISMATCH",
        "NAMED_GRAPH_BACKTEST_COUNTERFACTUAL_REQUIRED" => {
            "NAMED_GRAPH_BACKTEST_COUNTERFACTUAL_REQUIRED"
        }
        "NAMED_GRAPH_BACKTEST_BAR_LIMIT" => "NAMED_GRAPH_BACKTEST_BAR_LIMIT",
        "NAMED_GRID_OVERRIDE_NOT_AUTHORED_STEP" => "NAMED_GRID_OVERRIDE_NOT_AUTHORED_STEP",
        "NAMED_GRID_VARIANTS_LIMIT" => "NAMED_GRID_VARIANTS_LIMIT",
        "NAMED_GRID_VARIANT_INVALID" => "NAMED_GRID_VARIANT_INVALID",
        "NAMED_GRID_EXPANSION_MISMATCH" => "NAMED_GRID_EXPANSION_MISMATCH",
        "NAMED_GRID_VARIANT_MISSING" => "NAMED_GRID_VARIANT_MISSING",
        "NAMED_GRID_LINEAGE_MISMATCH" => "NAMED_GRID_LINEAGE_MISMATCH",
        "NAMED_PORTFOLIO_LINEAGE_MISMATCH" => "NAMED_PORTFOLIO_LINEAGE_MISMATCH",
        "NAMED_PORTFOLIO_BOOLEAN_PROJECTION_REQUIRED" => {
            "NAMED_PORTFOLIO_BOOLEAN_PROJECTION_REQUIRED"
        }
        "NAMED_PORTFOLIO_TARGET_HASH_FAILED" => "NAMED_PORTFOLIO_TARGET_HASH_FAILED",
        "NAMED_PORTFOLIO_RECIPE_HASH_FAILED" => "NAMED_PORTFOLIO_RECIPE_HASH_FAILED",
        "NAMED_PORTFOLIO_RESULT_HASH_FAILED" => "NAMED_PORTFOLIO_RESULT_HASH_FAILED",
        "NAMED_PORTFOLIO_TARGET_PROOF_MISSING" => "NAMED_PORTFOLIO_TARGET_PROOF_MISSING",
        "NAMED_PORTFOLIO_TARGET_REPLAY_MISMATCH" => "NAMED_PORTFOLIO_TARGET_REPLAY_MISMATCH",
        "NAMED_HISTORICAL_IDEMPOTENCY_KEY_INVALID" => "NAMED_HISTORICAL_IDEMPOTENCY_KEY_INVALID",
        "PINNED_DATASET_MISMATCH" => "PINNED_DATASET_MISMATCH",
        "PINNED_DATASET_EXPIRED" => "PINNED_DATASET_EXPIRED",
        "PINNED_DATASET_UNVERIFIED" => "PINNED_DATASET_UNVERIFIED",
        "PIN_DATASET_INCOMPLETE_GRID" => "PIN_DATASET_INCOMPLETE_GRID",
        "PIN_DATASET_INVALID_OHLCV" => "PIN_DATASET_INVALID_OHLCV",
        "PIN_DATASET_VERIFICATION_FAILED" => "PIN_DATASET_VERIFICATION_FAILED",
        "PIN_DATASET_RESULT_INVALID" => "PIN_DATASET_RESULT_INVALID",
        "PIN_DATASET_RESULT_VIEW_UNSUPPORTED" => "PIN_DATASET_RESULT_VIEW_UNSUPPORTED",
        "JOINT_REQUEST_KIND_MISMATCH" => "JOINT_REQUEST_KIND_MISMATCH",
        "JOINT_HISTORICAL_PUBLICATION_UNVERIFIED" => "JOINT_HISTORICAL_PUBLICATION_UNVERIFIED",
        "JOINT_PRIMARY_RANGE_INVALID" => "JOINT_PRIMARY_RANGE_INVALID",
        "JOINT_SECONDARY_RANGE_INVALID" => "JOINT_SECONDARY_RANGE_INVALID",
        "JOINT_DATASET_RANGE_MISMATCH" => "JOINT_DATASET_RANGE_MISMATCH",
        "JOINT_ECONOMIC_BASIS_MISMATCH" => "JOINT_ECONOMIC_BASIS_MISMATCH",
        "JOINT_QUOTE_CURRENCY_MISMATCH" => "JOINT_QUOTE_CURRENCY_MISMATCH",
        "JOINT_INVALID_MAX_AGE" => "JOINT_INVALID_MAX_AGE",
        "JOINT_SERIES_INVALID_RANGE" => "JOINT_SERIES_INVALID_RANGE",
        "JOINT_SERIES_BAR_LIMIT" => "JOINT_SERIES_BAR_LIMIT",
        "JOINT_SERIES_SOURCE_LENGTH_MISMATCH" => "JOINT_SERIES_SOURCE_LENGTH_MISMATCH",
        "JOINT_SERIES_NONFINITE_VALUE" => "JOINT_SERIES_NONFINITE_VALUE",
        "JOINT_PEARSON_LENGTH_MISMATCH" => "JOINT_PEARSON_LENGTH_MISMATCH",
        "JOINT_PEARSON_INVALID_CLOSE" => "JOINT_PEARSON_INVALID_CLOSE",
        "JOINT_PEARSON_RETURN_OVERFLOW" => "JOINT_PEARSON_RETURN_OVERFLOW",
        "JOINT_PEARSON_STATISTICS_OVERFLOW" => "JOINT_PEARSON_STATISTICS_OVERFLOW",
        "JOINT_PEARSON_NUMERIC_INCONSISTENCY" => "JOINT_PEARSON_NUMERIC_INCONSISTENCY",
        "JOINT_GRAPH_REQUEST_KIND_MISMATCH" => "JOINT_GRAPH_REQUEST_KIND_MISMATCH",
        "JOINT_GRAPH_HISTORICAL_PUBLICATION_UNVERIFIED" => {
            "JOINT_GRAPH_HISTORICAL_PUBLICATION_UNVERIFIED"
        }
        "JOINT_GRAPH_PRIMARY_RANGE_INVALID" => "JOINT_GRAPH_PRIMARY_RANGE_INVALID",
        "JOINT_GRAPH_SECONDARY_RANGE_INVALID" => "JOINT_GRAPH_SECONDARY_RANGE_INVALID",
        "JOINT_GRAPH_DATASET_RANGE_MISMATCH" => "JOINT_GRAPH_DATASET_RANGE_MISMATCH",
        "JOINT_GRAPH_ECONOMIC_BASIS_MISMATCH" => "JOINT_GRAPH_ECONOMIC_BASIS_MISMATCH",
        "JOINT_GRAPH_INVALID_MAX_AGE" => "JOINT_GRAPH_INVALID_MAX_AGE",
        "JOINT_GRAPH_TIMESTAMP_OVERFLOW" => "JOINT_GRAPH_TIMESTAMP_OVERFLOW",
        "JOINT_GRAPH_INVALID_BOOLEAN_SIGNAL" => "JOINT_GRAPH_INVALID_BOOLEAN_SIGNAL",
        "JOINT_GRAPH_RESULT_MANIFEST_INVALID" => "JOINT_GRAPH_RESULT_MANIFEST_INVALID",
        "JOINT_GRAPH_RESULT_SAMPLE_INVALID" => "JOINT_GRAPH_RESULT_SAMPLE_INVALID",
        "JOINT_GRAPH_RESULT_VIEW_UNSUPPORTED" => "JOINT_GRAPH_RESULT_VIEW_UNSUPPORTED",
        "JOINT_GRAPH_RANGE_INVALID" => "JOINT_GRAPH_RANGE_INVALID",
        "JOINT_GRAPH_NATIVE_GRID_MISMATCH" => "JOINT_GRAPH_NATIVE_GRID_MISMATCH",
        "JOINT_GRAPH_BOOLEAN_PROJECTION_REQUIRED" => "JOINT_GRAPH_BOOLEAN_PROJECTION_REQUIRED",
        "JOINT_GRAPH_GATE_UNSUPPORTED" => "JOINT_GRAPH_GATE_UNSUPPORTED",
        "JOINT_GRAPH_BOOLEAN_INVALID" => "JOINT_GRAPH_BOOLEAN_INVALID",
        "JOINT_GRAPH_TOTAL_BARS_LIMIT" => "JOINT_GRAPH_TOTAL_BARS_LIMIT",
        "JOINT_GRAPH_CELLS_LIMIT" => "JOINT_GRAPH_CELLS_LIMIT",
        "JOINT_GATE_PORTFOLIO_REQUEST_KIND_MISMATCH" => {
            "JOINT_GATE_PORTFOLIO_REQUEST_KIND_MISMATCH"
        }
        "JOINT_GATE_PORTFOLIO_EXACT_GRID_REQUIRED" => "JOINT_GATE_PORTFOLIO_EXACT_GRID_REQUIRED",
        "JOINT_GATE_PORTFOLIO_DATASET_COUNT_MISMATCH" => {
            "JOINT_GATE_PORTFOLIO_DATASET_COUNT_MISMATCH"
        }
        "JOINT_GATE_PORTFOLIO_GRAPH_DECISION_COUNT_MISMATCH" => {
            "JOINT_GATE_PORTFOLIO_GRAPH_DECISION_COUNT_MISMATCH"
        }
        "JOINT_GATE_PORTFOLIO_RESULT_MANIFEST_INVALID" => {
            "JOINT_GATE_PORTFOLIO_RESULT_MANIFEST_INVALID"
        }
        "JOINT_GATE_PORTFOLIO_RESULT_ECONOMIC_MISMATCH" => {
            "JOINT_GATE_PORTFOLIO_RESULT_ECONOMIC_MISMATCH"
        }
        "JOINT_GATE_PORTFOLIO_RESULT_SEMANTIC_REEXECUTION_MISMATCH" => {
            "JOINT_GATE_PORTFOLIO_RESULT_SEMANTIC_REEXECUTION_MISMATCH"
        }
        "JOINT_GATE_PORTFOLIO_RESULT_VIEW_UNSUPPORTED" => {
            "JOINT_GATE_PORTFOLIO_RESULT_VIEW_UNSUPPORTED"
        }
        "PORTFOLIO_REQUEST_KIND_MISMATCH" => "PORTFOLIO_REQUEST_KIND_MISMATCH",
        "PORTFOLIO_RANGE_INVALID" => "PORTFOLIO_RANGE_INVALID",
        "PORTFOLIO_TIMESTAMP_OVERFLOW" => "PORTFOLIO_TIMESTAMP_OVERFLOW",
        "PORTFOLIO_EXACT_GRID_REQUIRED" => "PORTFOLIO_EXACT_GRID_REQUIRED",
        "PORTFOLIO_DATASET_COUNT_MISMATCH" => "PORTFOLIO_DATASET_COUNT_MISMATCH",
        "PORTFOLIO_BARS_LIMIT" | "PORTFOLIO_BARS_LIMIT:8192" => "PORTFOLIO_BARS_LIMIT",
        "PORTFOLIO_GRAPH_CELLS_LIMIT" => "PORTFOLIO_GRAPH_CELLS_LIMIT",
        "PORTFOLIO_GRAPH_DECISION_COUNT_MISMATCH" => "PORTFOLIO_GRAPH_DECISION_COUNT_MISMATCH",
        "PORTFOLIO_INVALID_GRAPH_SIGNAL" => "PORTFOLIO_INVALID_GRAPH_SIGNAL",
        "PORTFOLIO_NAV_INVALID" => "PORTFOLIO_NAV_INVALID",
        "PORTFOLIO_ACHIEVED_WEIGHTS_MISMATCH" => "PORTFOLIO_ACHIEVED_WEIGHTS_MISMATCH",
        "PORTFOLIO_EXACT_SUMMARY_INVALID" => "PORTFOLIO_EXACT_SUMMARY_INVALID",
        "PORTFOLIO_EXACT_SUMMARY_MISSING" => "PORTFOLIO_EXACT_SUMMARY_MISSING",
        "PORTFOLIO_RESULT_MANIFEST_INVALID" => "PORTFOLIO_RESULT_MANIFEST_INVALID",
        "PORTFOLIO_RESULT_ECONOMIC_MISMATCH" => "PORTFOLIO_RESULT_ECONOMIC_MISMATCH",
        "PORTFOLIO_RESULT_SEMANTIC_REEXECUTION_MISMATCH" => {
            "PORTFOLIO_RESULT_SEMANTIC_REEXECUTION_MISMATCH"
        }
        "PORTFOLIO_RESULT_VIEW_UNSUPPORTED" => "PORTFOLIO_RESULT_VIEW_UNSUPPORTED",
        "PORTFOLIO_RESULT_ROWS_LIMIT" => "PORTFOLIO_RESULT_ROWS_LIMIT",
        "PORTFOLIO_RESULT_SERIALIZATION_FAILED" => "PORTFOLIO_RESULT_SERIALIZATION_FAILED",
        "PORTFOLIO_BASELINE_SERIALIZATION_FAILED" => "PORTFOLIO_BASELINE_SERIALIZATION_FAILED",
        "PORTFOLIO_VALIDATION_REQUEST_KIND_MISMATCH" => {
            "PORTFOLIO_VALIDATION_REQUEST_KIND_MISMATCH"
        }
        "PORTFOLIO_VALIDATION_RANGE_INVALID" => "PORTFOLIO_VALIDATION_RANGE_INVALID",
        "PORTFOLIO_VALIDATION_EXACT_GRID_REQUIRED" => "PORTFOLIO_VALIDATION_EXACT_GRID_REQUIRED",
        "PORTFOLIO_VALIDATION_SOURCE_COUNT_MISMATCH" => {
            "PORTFOLIO_VALIDATION_SOURCE_COUNT_MISMATCH"
        }
        "PORTFOLIO_VALIDATION_GRAPH_COUNT_MISMATCH" => "PORTFOLIO_VALIDATION_GRAPH_COUNT_MISMATCH",
        "PORTFOLIO_VALIDATION_QUOTE_CURRENCY_INVALID" => {
            "PORTFOLIO_VALIDATION_QUOTE_CURRENCY_INVALID"
        }
        "PORTFOLIO_VALIDATION_EXACT_FIELD_INVALID" => "PORTFOLIO_VALIDATION_EXACT_FIELD_INVALID",
        "PORTFOLIO_VALIDATION_INSUFFICIENT_TRAIN" => "PORTFOLIO_VALIDATION_INSUFFICIENT_TRAIN",
        "PORTFOLIO_VALIDATION_BARS_LIMIT" => "PORTFOLIO_VALIDATION_BARS_LIMIT",
        "PORTFOLIO_VALIDATION_CELLS_LIMIT" => "PORTFOLIO_VALIDATION_CELLS_LIMIT",
        "PORTFOLIO_VALIDATION_RESULT_MANIFEST_INVALID" => {
            "PORTFOLIO_VALIDATION_RESULT_MANIFEST_INVALID"
        }
        "PORTFOLIO_VALIDATION_RESULT_ECONOMIC_MISMATCH" => {
            "PORTFOLIO_VALIDATION_RESULT_ECONOMIC_MISMATCH"
        }
        "PORTFOLIO_VALIDATION_RESULT_SEMANTIC_REEXECUTION_MISMATCH" => {
            "PORTFOLIO_VALIDATION_RESULT_SEMANTIC_REEXECUTION_MISMATCH"
        }
        "PORTFOLIO_VALIDATION_RESULT_VIEW_UNSUPPORTED" => {
            "PORTFOLIO_VALIDATION_RESULT_VIEW_UNSUPPORTED"
        }
        "PORTFOLIO_VALIDATION_RESULT_ROWS_LIMIT" => "PORTFOLIO_VALIDATION_RESULT_ROWS_LIMIT",
        "PORTFOLIO_VALIDATION_RESULT_RESPONSE_LIMIT" => {
            "PORTFOLIO_VALIDATION_RESULT_RESPONSE_LIMIT"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_REQUEST_KIND_MISMATCH" => {
            "PORTFOLIO_ANCHOR_TRANSFER_REQUEST_KIND_MISMATCH"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_ECONOMIC_BASIS_MISMATCH" => {
            "PORTFOLIO_ANCHOR_TRANSFER_ECONOMIC_BASIS_MISMATCH"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_INVALID" => "PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_INVALID",
        "PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_JOB_MISMATCH" => {
            "PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_JOB_MISMATCH"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_SOURCE_MISMATCH" => {
            "PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_SOURCE_MISMATCH"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_SEMANTIC_MISMATCH" => {
            "PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_SEMANTIC_MISMATCH"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_CHRONOLOGY_OR_BASIS_MISMATCH" => {
            "PORTFOLIO_ANCHOR_TRANSFER_CHRONOLOGY_OR_BASIS_MISMATCH"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_EXACT_GRID_REQUIRED" => {
            "PORTFOLIO_ANCHOR_TRANSFER_EXACT_GRID_REQUIRED"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_EXACT_PNL_INVALID" => {
            "PORTFOLIO_ANCHOR_TRANSFER_EXACT_PNL_INVALID"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_GRAPH_CELLS_LIMIT" => {
            "PORTFOLIO_ANCHOR_TRANSFER_GRAPH_CELLS_LIMIT"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_GRAPH_COUNT_MISMATCH" => {
            "PORTFOLIO_ANCHOR_TRANSFER_GRAPH_COUNT_MISMATCH"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_INSUFFICIENT_SCORED_BARS" => {
            "PORTFOLIO_ANCHOR_TRANSFER_INSUFFICIENT_SCORED_BARS"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_QUOTE_INVALID" => "PORTFOLIO_ANCHOR_TRANSFER_QUOTE_INVALID",
        "PORTFOLIO_ANCHOR_TRANSFER_TARGET_BARS_LIMIT" => {
            "PORTFOLIO_ANCHOR_TRANSFER_TARGET_BARS_LIMIT"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_TARGET_BARS_MISMATCH" => {
            "PORTFOLIO_ANCHOR_TRANSFER_TARGET_BARS_MISMATCH"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_TARGET_INVALID" => "PORTFOLIO_ANCHOR_TRANSFER_TARGET_INVALID",
        "PORTFOLIO_ANCHOR_TRANSFER_TRAIN_SELECTION_MISMATCH" => {
            "PORTFOLIO_ANCHOR_TRANSFER_TRAIN_SELECTION_MISMATCH"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_WORK_LIMIT" => "PORTFOLIO_ANCHOR_TRANSFER_WORK_LIMIT",
        "PORTFOLIO_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID" => {
            "PORTFOLIO_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_RESULT_ECONOMIC_MISMATCH" => {
            "PORTFOLIO_ANCHOR_TRANSFER_RESULT_ECONOMIC_MISMATCH"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_RESULT_SEMANTIC_REEXECUTION_MISMATCH" => {
            "PORTFOLIO_ANCHOR_TRANSFER_RESULT_SEMANTIC_REEXECUTION_MISMATCH"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_RESULT_VIEW_UNSUPPORTED" => {
            "PORTFOLIO_ANCHOR_TRANSFER_RESULT_VIEW_UNSUPPORTED"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_RESULT_ROWS_LIMIT" => {
            "PORTFOLIO_ANCHOR_TRANSFER_RESULT_ROWS_LIMIT"
        }
        "PORTFOLIO_ANCHOR_TRANSFER_RESULT_RESPONSE_LIMIT" => {
            "PORTFOLIO_ANCHOR_TRANSFER_RESULT_RESPONSE_LIMIT"
        }
        "PAIR_RESIDUAL_REQUEST_KIND_MISMATCH" => "PAIR_RESIDUAL_REQUEST_KIND_MISMATCH",
        "PAIR_RESIDUAL_HISTORICAL_PUBLICATION_UNVERIFIED" => {
            "PAIR_RESIDUAL_HISTORICAL_PUBLICATION_UNVERIFIED"
        }
        "PAIR_RESIDUAL_PRIMARY_RANGE_INVALID" => "PAIR_RESIDUAL_PRIMARY_RANGE_INVALID",
        "PAIR_RESIDUAL_SECONDARY_RANGE_INVALID" => "PAIR_RESIDUAL_SECONDARY_RANGE_INVALID",
        "PAIR_RESIDUAL_DATASET_RANGE_MISMATCH" => "PAIR_RESIDUAL_DATASET_RANGE_MISMATCH",
        "PAIR_RESIDUAL_ECONOMIC_BASIS_MISMATCH" => "PAIR_RESIDUAL_ECONOMIC_BASIS_MISMATCH",
        "PAIR_RESIDUAL_RESULT_MANIFEST_INVALID" => "PAIR_RESIDUAL_RESULT_MANIFEST_INVALID",
        "PAIR_RESIDUAL_RESULT_SAMPLE_INVALID" => "PAIR_RESIDUAL_RESULT_SAMPLE_INVALID",
        "PAIR_RESIDUAL_RESULT_VIEW_UNSUPPORTED" => "PAIR_RESIDUAL_RESULT_VIEW_UNSUPPORTED",
        "PAIR_RESIDUAL_INVALID_FIXED_BETA" => "PAIR_RESIDUAL_INVALID_FIXED_BETA",
        "PAIR_RESIDUAL_TIMEFRAME_MISMATCH" => "PAIR_RESIDUAL_TIMEFRAME_MISMATCH",
        "PAIR_RESIDUAL_TOTAL_BARS_LIMIT" => "PAIR_RESIDUAL_TOTAL_BARS_LIMIT",
        "PAIR_RESIDUAL_PRIMARY_LENGTH_MISMATCH" => "PAIR_RESIDUAL_PRIMARY_LENGTH_MISMATCH",
        "PAIR_RESIDUAL_INVALID_CLOSE" => "PAIR_RESIDUAL_INVALID_CLOSE",
        "PAIR_RESIDUAL_INTERNAL_GAP" => "PAIR_RESIDUAL_INTERNAL_GAP",
        "PAIR_RESIDUAL_RETURN_OVERFLOW" => "PAIR_RESIDUAL_RETURN_OVERFLOW",
        "PAIR_RESIDUAL_NUMERIC_OVERFLOW" => "PAIR_RESIDUAL_NUMERIC_OVERFLOW",
        "PAIR_RESIDUAL_STATISTICS_OVERFLOW" => "PAIR_RESIDUAL_STATISTICS_OVERFLOW",
        "PAIR_RESIDUAL_TRAIN_INVALID_FRACTION" => "PAIR_RESIDUAL_TRAIN_INVALID_FRACTION",
        "PAIR_RESIDUAL_TRAIN_SPLIT_INVALID" => "PAIR_RESIDUAL_TRAIN_SPLIT_INVALID",
        "PAIR_RESIDUAL_TRAIN_STATISTICS_OVERFLOW" => "PAIR_RESIDUAL_TRAIN_STATISTICS_OVERFLOW",
        "PAIR_RESIDUAL_TRAIN_FIT_NUMERIC_OVERFLOW" => "PAIR_RESIDUAL_TRAIN_FIT_NUMERIC_OVERFLOW",
        "PAIR_RESIDUAL_HOLDOUT_SCORE_NUMERIC_OVERFLOW" => {
            "PAIR_RESIDUAL_HOLDOUT_SCORE_NUMERIC_OVERFLOW"
        }
        "PAIR_RESIDUAL_HOLDOUT_STATISTICS_OVERFLOW" => "PAIR_RESIDUAL_HOLDOUT_STATISTICS_OVERFLOW",
        "PAIR_RESIDUAL_APPLICABILITY_NUMERIC_OVERFLOW" => {
            "PAIR_RESIDUAL_APPLICABILITY_NUMERIC_OVERFLOW"
        }
        "PAIR_RESIDUAL_WALK_FORWARD_INVALID_FOLDS" => "PAIR_RESIDUAL_WALK_FORWARD_INVALID_FOLDS",
        "PAIR_RESIDUAL_WALK_FORWARD_INSUFFICIENT_GRID" => {
            "PAIR_RESIDUAL_WALK_FORWARD_INSUFFICIENT_GRID"
        }
        "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID" => "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID",
        "PAIR_WALK_FORWARD_RESULT_SAMPLE_INVALID" => "PAIR_WALK_FORWARD_RESULT_SAMPLE_INVALID",
        "PAIR_WALK_FORWARD_RESULT_VIEW_UNSUPPORTED" => "PAIR_WALK_FORWARD_RESULT_VIEW_UNSUPPORTED",
        "PAIR_SENSITIVITY_REQUEST_KIND_MISMATCH" => "PAIR_SENSITIVITY_REQUEST_KIND_MISMATCH",
        "PAIR_SENSITIVITY_RESOURCE_LIMIT" => "PAIR_SENSITIVITY_RESOURCE_LIMIT",
        "PAIR_SENSITIVITY_RESULT_MANIFEST_INVALID" => "PAIR_SENSITIVITY_RESULT_MANIFEST_INVALID",
        "PAIR_SENSITIVITY_RESULT_VIEW_UNSUPPORTED" => "PAIR_SENSITIVITY_RESULT_VIEW_UNSUPPORTED",
        "PAIR_LAGGED_REQUEST_KIND_MISMATCH" => "PAIR_LAGGED_REQUEST_KIND_MISMATCH",
        "PAIR_LAGGED_RESULT_MANIFEST_INVALID" => "PAIR_LAGGED_RESULT_MANIFEST_INVALID",
        "PAIR_LAGGED_RESULT_SAMPLE_INVALID" => "PAIR_LAGGED_RESULT_SAMPLE_INVALID",
        "PAIR_LAGGED_RESULT_VIEW_UNSUPPORTED" => "PAIR_LAGGED_RESULT_VIEW_UNSUPPORTED",
        "PAIR_RESIDUAL_TRAIN_FITTED_BETA_LIMIT" => "PAIR_RESIDUAL_TRAIN_FITTED_BETA_LIMIT",
        "PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS" => "PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS",
        "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE" => {
            "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE"
        }
        "SOURCE_ADMISSION_QUEUE_FULL" => "SOURCE_ADMISSION_QUEUE_FULL",
        "SOURCE_ADMISSION_TIMEOUT" => "SOURCE_ADMISSION_TIMEOUT",
        "SOURCE_ADMISSION_CLOSED" => "SOURCE_ADMISSION_CLOSED",
        "RESEARCH_PUBLIC_ADMISSION_QUEUE_FULL" => "RESEARCH_PUBLIC_ADMISSION_QUEUE_FULL",
        "RESEARCH_PUBLIC_ADMISSION_TIMEOUT" => "RESEARCH_PUBLIC_ADMISSION_TIMEOUT",
        "RESEARCH_PUBLIC_ADMISSION_CLOSED" => "RESEARCH_PUBLIC_ADMISSION_CLOSED",
        "UNSUPPORTED_STRATEGY" => "UNSUPPORTED_STRATEGY",
        "UNSUPPORTED_INVERSE_CONTRACT" => "UNSUPPORTED_INVERSE_CONTRACT",
        "UNSUPPORTED_INSTRUMENT_TYPE" => "UNSUPPORTED_INSTRUMENT_TYPE",
        "CONTRACT_MULTIPLIER_MISSING" => "CONTRACT_MULTIPLIER_MISSING",
        "EMPTY_VARIANTS" => "EMPTY_VARIANTS",
        "RANGE_NOT_CLOSED" => "RANGE_NOT_CLOSED",
        "process restarted before completion" => "RESEARCH_INTERRUPTED",
        _ if error.starts_with("OKX rate/backpressure defer:")
            || error.starts_with("public OKX market API error: OKX rate/backpressure defer:") =>
        {
            "MARKET_SOURCE_RETRYABLE"
        }
        _ if error.starts_with("RESOURCE_BUSY:") => "RESOURCE_BUSY",
        _ if error.starts_with("RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED:") => {
            "RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED"
        }
        _ if error.starts_with("LIMIT_TOTAL_BARS:") => "LIMIT_TOTAL_BARS",
        _ if error.starts_with("LIMIT_BARS:") => "LIMIT_BARS",
        _ if error.starts_with("LIMIT_EXCEEDED:") => "LIMIT_EXCEEDED",
        _ => "UNCLASSIFIED_RESEARCH_ERROR",
    }
}

/// A bounded, non-authoritative explanation of an already sanitized reason.
/// Never infer a source, financial effect, or retry permission from an error
/// payload. These values describe only the observed Research job snapshot.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum FailureClass {
    Source,
    Resource,
    Contract,
    Batch,
    Lifecycle,
    Unclassified,
}

fn failure_class(code: &str) -> FailureClass {
    match code {
        "SOURCE_INVALID"
        | "NONFINITE_SOURCE"
        | "CANDLE_RANGE_UNAVAILABLE"
        | "CANDLE_RANGE_INCOMPLETE"
        | "CANDLE_INTERIOR_GAP"
        | "CANDLE_SOURCE_PAGE_CONFLICT"
        | "INVALID_FUNDING"
        | "FUNDING_RANGE_UNAVAILABLE"
        | "FUNDING_RANGE_INCOMPLETE"
        | "GLOBAL_RANK_SOURCE_INCOMPLETE"
        | "LIVE_SOURCE_DEADLINE"
        | "MARKET_SOURCE_RETRYABLE" => FailureClass::Source,
        "PINNED_DATASET_UNVERIFIED"
        | "PIN_DATASET_VERIFICATION_FAILED"
        | "PIN_DATASET_INCOMPLETE_GRID"
        | "JOINT_HISTORICAL_PUBLICATION_UNVERIFIED"
        | "JOINT_GRAPH_HISTORICAL_PUBLICATION_UNVERIFIED"
        | "PAIR_RESIDUAL_HISTORICAL_PUBLICATION_UNVERIFIED"
        | "SOURCE_ADMISSION_QUEUE_FULL"
        | "SOURCE_ADMISSION_TIMEOUT"
        | "SOURCE_ADMISSION_CLOSED"
        | "RESEARCH_PUBLIC_ADMISSION_QUEUE_FULL"
        | "RESEARCH_PUBLIC_ADMISSION_TIMEOUT"
        | "RESEARCH_PUBLIC_ADMISSION_CLOSED" => FailureClass::Source,
        "RESEARCH_PUBLIC_TRANSPORT_FAILED"
        | "RESEARCH_PUBLIC_HTTP_FAILED"
        | "RESEARCH_PUBLIC_BODY_TOO_LARGE"
        | "FUNDING_REALIZED_RATE_UNAVAILABLE"
        | "FUNDING_REALIZED_RATE_INVALID"
        | "FUNDING_CONFLICTING_EVENT_TIMESTAMP" => FailureClass::Source,
        "RESEARCH_MEMORY_LIMIT"
        | "CPU_QUEUE_FULL"
        | "LIMIT_EXCEEDED"
        | "LIMIT_TOTAL_BARS"
        | "LIMIT_BARS"
        | "RESOURCE_BUSY"
        | "RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED"
        | "CACHE_MEMORY_LIMIT"
        | "JOINT_SERIES_BAR_LIMIT" => FailureClass::Resource,
        "JOINT_GRAPH_TOTAL_BARS_LIMIT"
        | "JOINT_GRAPH_CELLS_LIMIT"
        | "PAIR_RESIDUAL_TOTAL_BARS_LIMIT"
        | "PORTFOLIO_BARS_LIMIT"
        | "PORTFOLIO_GRAPH_CELLS_LIMIT"
        | "PORTFOLIO_VALIDATION_BARS_LIMIT"
        | "PORTFOLIO_VALIDATION_CELLS_LIMIT"
        | "PORTFOLIO_VALIDATION_RESULT_RESPONSE_LIMIT"
        | "PORTFOLIO_VALIDATION_RESULT_ROWS_LIMIT"
        | "PORTFOLIO_RESULT_ROWS_LIMIT"
        | "PORTFOLIO_ANCHOR_TRANSFER_TARGET_BARS_LIMIT"
        | "PORTFOLIO_ANCHOR_TRANSFER_GRAPH_CELLS_LIMIT"
        | "PORTFOLIO_ANCHOR_TRANSFER_WORK_LIMIT"
        | "PORTFOLIO_ANCHOR_TRANSFER_RESULT_RESPONSE_LIMIT"
        | "PORTFOLIO_ANCHOR_TRANSFER_RESULT_ROWS_LIMIT" => FailureClass::Resource,
        "UNSUPPORTED_STRATEGY"
        | "UNSUPPORTED_INVERSE_CONTRACT"
        | "UNSUPPORTED_INSTRUMENT_TYPE"
        | "CONTRACT_MULTIPLIER_MISSING"
        | "EMPTY_VARIANTS"
        | "RANGE_NOT_CLOSED" => FailureClass::Contract,
        "PINNED_DATASET_INVALID"
        | "PINNED_DATASET_MISMATCH"
        | "PIN_DATASET_INVALID_OHLCV"
        | "PIN_DATASET_RESULT_INVALID"
        | "PIN_DATASET_RESULT_VIEW_UNSUPPORTED" => FailureClass::Contract,
        "JOINT_REQUEST_KIND_MISMATCH"
        | "JOINT_PRIMARY_RANGE_INVALID"
        | "JOINT_SECONDARY_RANGE_INVALID"
        | "JOINT_DATASET_RANGE_MISMATCH"
        | "JOINT_ECONOMIC_BASIS_MISMATCH"
        | "JOINT_QUOTE_CURRENCY_MISMATCH"
        | "JOINT_INVALID_MAX_AGE"
        | "JOINT_SERIES_INVALID_RANGE"
        | "JOINT_SERIES_SOURCE_LENGTH_MISMATCH"
        | "JOINT_SERIES_NONFINITE_VALUE"
        | "JOINT_PEARSON_LENGTH_MISMATCH"
        | "JOINT_PEARSON_INVALID_CLOSE"
        | "JOINT_PEARSON_RETURN_OVERFLOW"
        | "JOINT_PEARSON_STATISTICS_OVERFLOW"
        | "JOINT_PEARSON_NUMERIC_INCONSISTENCY"
        | "JOINT_GRAPH_REQUEST_KIND_MISMATCH"
        | "JOINT_GRAPH_PRIMARY_RANGE_INVALID"
        | "JOINT_GRAPH_SECONDARY_RANGE_INVALID"
        | "JOINT_GRAPH_DATASET_RANGE_MISMATCH"
        | "JOINT_GRAPH_ECONOMIC_BASIS_MISMATCH"
        | "JOINT_GRAPH_INVALID_MAX_AGE"
        | "JOINT_GRAPH_TIMESTAMP_OVERFLOW"
        | "JOINT_GRAPH_INVALID_BOOLEAN_SIGNAL"
        | "JOINT_GRAPH_RESULT_MANIFEST_INVALID"
        | "JOINT_GRAPH_RESULT_SAMPLE_INVALID"
        | "JOINT_GRAPH_RESULT_VIEW_UNSUPPORTED"
        | "JOINT_GRAPH_RANGE_INVALID"
        | "JOINT_GRAPH_NATIVE_GRID_MISMATCH"
        | "JOINT_GRAPH_BOOLEAN_PROJECTION_REQUIRED"
        | "JOINT_GRAPH_GATE_UNSUPPORTED"
        | "JOINT_GRAPH_BOOLEAN_INVALID"
        | "JOINT_GATE_PORTFOLIO_REQUEST_KIND_MISMATCH"
        | "JOINT_GATE_PORTFOLIO_EXACT_GRID_REQUIRED"
        | "JOINT_GATE_PORTFOLIO_DATASET_COUNT_MISMATCH"
        | "JOINT_GATE_PORTFOLIO_GRAPH_DECISION_COUNT_MISMATCH"
        | "JOINT_GATE_PORTFOLIO_RESULT_MANIFEST_INVALID"
        | "JOINT_GATE_PORTFOLIO_RESULT_ECONOMIC_MISMATCH"
        | "JOINT_GATE_PORTFOLIO_RESULT_SEMANTIC_REEXECUTION_MISMATCH"
        | "JOINT_GATE_PORTFOLIO_RESULT_VIEW_UNSUPPORTED"
        | "PORTFOLIO_REQUEST_KIND_MISMATCH"
        | "PORTFOLIO_RANGE_INVALID"
        | "PORTFOLIO_TIMESTAMP_OVERFLOW"
        | "PORTFOLIO_EXACT_GRID_REQUIRED"
        | "PORTFOLIO_DATASET_COUNT_MISMATCH"
        | "PORTFOLIO_GRAPH_DECISION_COUNT_MISMATCH"
        | "PORTFOLIO_INVALID_GRAPH_SIGNAL"
        | "PORTFOLIO_NAV_INVALID"
        | "PORTFOLIO_ACHIEVED_WEIGHTS_MISMATCH"
        | "PORTFOLIO_EXACT_SUMMARY_INVALID"
        | "PORTFOLIO_EXACT_SUMMARY_MISSING"
        | "PORTFOLIO_RESULT_MANIFEST_INVALID"
        | "PORTFOLIO_RESULT_ECONOMIC_MISMATCH"
        | "PORTFOLIO_RESULT_SEMANTIC_REEXECUTION_MISMATCH"
        | "PORTFOLIO_RESULT_VIEW_UNSUPPORTED"
        | "PORTFOLIO_RESULT_SERIALIZATION_FAILED"
        | "PORTFOLIO_BASELINE_SERIALIZATION_FAILED"
        | "PORTFOLIO_VALIDATION_REQUEST_KIND_MISMATCH"
        | "PORTFOLIO_VALIDATION_RANGE_INVALID"
        | "PORTFOLIO_VALIDATION_EXACT_GRID_REQUIRED"
        | "PORTFOLIO_VALIDATION_SOURCE_COUNT_MISMATCH"
        | "PORTFOLIO_VALIDATION_GRAPH_COUNT_MISMATCH"
        | "PORTFOLIO_VALIDATION_QUOTE_CURRENCY_INVALID"
        | "PORTFOLIO_VALIDATION_EXACT_FIELD_INVALID"
        | "PORTFOLIO_VALIDATION_INSUFFICIENT_TRAIN"
        | "PORTFOLIO_VALIDATION_RESULT_MANIFEST_INVALID"
        | "PORTFOLIO_VALIDATION_RESULT_ECONOMIC_MISMATCH"
        | "PORTFOLIO_VALIDATION_RESULT_SEMANTIC_REEXECUTION_MISMATCH"
        | "PORTFOLIO_VALIDATION_RESULT_VIEW_UNSUPPORTED"
        | "PORTFOLIO_ANCHOR_TRANSFER_REQUEST_KIND_MISMATCH"
        | "PORTFOLIO_ANCHOR_TRANSFER_ECONOMIC_BASIS_MISMATCH"
        | "PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_INVALID"
        | "PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_JOB_MISMATCH"
        | "PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_SOURCE_MISMATCH"
        | "PORTFOLIO_ANCHOR_TRANSFER_ANCHOR_SEMANTIC_MISMATCH"
        | "PORTFOLIO_ANCHOR_TRANSFER_CHRONOLOGY_OR_BASIS_MISMATCH"
        | "PORTFOLIO_ANCHOR_TRANSFER_EXACT_GRID_REQUIRED"
        | "PORTFOLIO_ANCHOR_TRANSFER_EXACT_PNL_INVALID"
        | "PORTFOLIO_ANCHOR_TRANSFER_GRAPH_COUNT_MISMATCH"
        | "PORTFOLIO_ANCHOR_TRANSFER_INSUFFICIENT_SCORED_BARS"
        | "PORTFOLIO_ANCHOR_TRANSFER_QUOTE_INVALID"
        | "PORTFOLIO_ANCHOR_TRANSFER_TARGET_BARS_MISMATCH"
        | "PORTFOLIO_ANCHOR_TRANSFER_TARGET_INVALID"
        | "PORTFOLIO_ANCHOR_TRANSFER_TRAIN_SELECTION_MISMATCH"
        | "PORTFOLIO_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID"
        | "PORTFOLIO_ANCHOR_TRANSFER_RESULT_ECONOMIC_MISMATCH"
        | "PORTFOLIO_ANCHOR_TRANSFER_RESULT_SEMANTIC_REEXECUTION_MISMATCH"
        | "PORTFOLIO_ANCHOR_TRANSFER_RESULT_VIEW_UNSUPPORTED"
        | "PAIR_RESIDUAL_REQUEST_KIND_MISMATCH"
        | "PAIR_RESIDUAL_PRIMARY_RANGE_INVALID"
        | "PAIR_RESIDUAL_SECONDARY_RANGE_INVALID"
        | "PAIR_RESIDUAL_DATASET_RANGE_MISMATCH"
        | "PAIR_RESIDUAL_ECONOMIC_BASIS_MISMATCH"
        | "PAIR_RESIDUAL_RESULT_MANIFEST_INVALID"
        | "PAIR_RESIDUAL_RESULT_SAMPLE_INVALID"
        | "PAIR_RESIDUAL_RESULT_VIEW_UNSUPPORTED"
        | "PAIR_RESIDUAL_INVALID_FIXED_BETA"
        | "PAIR_RESIDUAL_TIMEFRAME_MISMATCH"
        | "PAIR_RESIDUAL_PRIMARY_LENGTH_MISMATCH"
        | "PAIR_RESIDUAL_INVALID_CLOSE"
        | "PAIR_RESIDUAL_INTERNAL_GAP"
        | "PAIR_RESIDUAL_RETURN_OVERFLOW"
        | "PAIR_RESIDUAL_NUMERIC_OVERFLOW"
        | "PAIR_RESIDUAL_STATISTICS_OVERFLOW"
        | "PAIR_RESIDUAL_TRAIN_INVALID_FRACTION"
        | "PAIR_RESIDUAL_TRAIN_SPLIT_INVALID"
        | "PAIR_RESIDUAL_TRAIN_STATISTICS_OVERFLOW"
        | "PAIR_RESIDUAL_TRAIN_FIT_NUMERIC_OVERFLOW"
        | "PAIR_RESIDUAL_HOLDOUT_SCORE_NUMERIC_OVERFLOW"
        | "PAIR_RESIDUAL_HOLDOUT_STATISTICS_OVERFLOW"
        | "PAIR_RESIDUAL_APPLICABILITY_NUMERIC_OVERFLOW"
        | "PAIR_RESIDUAL_WALK_FORWARD_INVALID_FOLDS"
        | "PAIR_RESIDUAL_WALK_FORWARD_INSUFFICIENT_GRID"
        | "PAIR_WALK_FORWARD_RESULT_MANIFEST_INVALID"
        | "PAIR_WALK_FORWARD_RESULT_SAMPLE_INVALID"
        | "PAIR_WALK_FORWARD_RESULT_VIEW_UNSUPPORTED"
        | "PAIR_SENSITIVITY_REQUEST_KIND_MISMATCH"
        | "PAIR_SENSITIVITY_RESOURCE_LIMIT"
        | "PAIR_SENSITIVITY_RESULT_MANIFEST_INVALID"
        | "PAIR_SENSITIVITY_RESULT_VIEW_UNSUPPORTED"
        | "PAIR_LAGGED_REQUEST_KIND_MISMATCH"
        | "PAIR_LAGGED_RESULT_MANIFEST_INVALID"
        | "PAIR_LAGGED_RESULT_SAMPLE_INVALID"
        | "PAIR_LAGGED_RESULT_VIEW_UNSUPPORTED"
        | "PAIR_RESIDUAL_TRAIN_FITTED_BETA_LIMIT"
        | "PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS"
        | "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE" => FailureClass::Contract,
        "RESEARCH_BATCH_ALL_INSTRUMENTS_FAILED" | "RESEARCH_BATCH_SOURCE_RETRYABLE" => {
            FailureClass::Batch
        }
        "RESULT_EXPIRED_BY_7_DAY_RETENTION"
        | "JOB_CANCELLED"
        | "CANCELLED"
        | "RESEARCH_INTERRUPTED"
        | "PINNED_DATASET_EXPIRED" => FailureClass::Lifecycle,
        _ => FailureClass::Unclassified,
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum ObservedStage {
    Admission,
    Execution,
    Terminal,
    Unknown,
}

fn observed_stage(state: &str) -> ObservedStage {
    match state {
        "queued" => ObservedStage::Admission,
        "running" => ObservedStage::Execution,
        "completed" | "failed" | "cancelled" | "interrupted" => ObservedStage::Terminal,
        _ => ObservedStage::Unknown,
    }
}

#[derive(Clone, Serialize)]
struct Snapshot {
    id: String,
    state: String,
    observed_stage: ObservedStage,
    progress: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    candidate_progress: Option<super::super::candidate_progress::CandidateProgress>,
    origin_invocation: Option<okx_research_protocol::research_ipc::InvocationId>,
    // Only bounded, validated retry identities participate in lookup. Do not
    // disclose the alias roster in the public snapshot.
    #[serde(skip)]
    retry_invocations: Vec<okx_research_protocol::research_ipc::InvocationId>,
    producer: Option<crate::producer::Producer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostic_evidence: Option<Evidence>,
    result_ref: Option<String>,
    error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure_class: Option<FailureClass>,
    pinned: bool,
    observed_at_ms: i64,
    generation: u64,
    origin: &'static str,
}

fn valid_result_reference(value: &str) -> bool {
    // Existing catalog rows may contain a bare SHA-256. New persisted results
    // use the explicit sha256: form; require its canonical lowercase digest.
    // A malformed or oversized reference must never escape the projection.
    let hex = if let Some(hex) = value.strip_prefix("sha256:") {
        if !hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return false;
        }
        hex
    } else {
        value
    };
    hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Snapshot> {
    // SQL bounds the transient value before transfer. Only the reviewed code
    // survives this stack frame; no source error enters the projection.
    let error = row
        .get::<_, Option<String>>(4)?
        .map(|raw| safe_reason(&raw).to_owned());
    let artifact: Option<String> = row.get(3)?;
    let state: String = row.get(1)?;
    Ok(Snapshot {
        id: row.get(0)?,
        observed_stage: observed_stage(&state),
        state,
        progress: row.get(2)?,
        candidate_progress: row
            .get::<_, Option<String>>(6)?
            .map(|value| {
                serde_json::from_str::<super::super::candidate_progress::CandidateProgress>(&value)
                    .map_err(|_| rusqlite::Error::InvalidQuery)
                    .and_then(|value| {
                        if value.valid() {
                            Ok(value)
                        } else {
                            Err(rusqlite::Error::InvalidQuery)
                        }
                    })
            })
            .transpose()?,
        origin_invocation: row
            .get::<_, Option<String>>(7)?
            .and_then(|v| serde_json::from_str(&v).ok()),
        retry_invocations: Vec::new(),
        producer: row
            .get::<_, Option<String>>(8)?
            .and_then(|v| serde_json::from_str(&v).ok()),
        diagnostic_evidence: row
            .get::<_, Option<String>>(9)?
            .and_then(|value| serde_json::from_str::<Evidence>(&value).ok())
            .filter(Evidence::valid),
        result_ref: artifact.filter(|v| valid_result_reference(v)),
        // safe_reason emits only the reviewed Rust vocabulary.
        failure_class: error.as_deref().map(failure_class),
        error_code: error,
        pinned: row.get(5)?,
        observed_at_ms: 0,
        generation: 0,
        origin: "catalog_commit",
    })
}

fn read_retry_invocations(
    db: &Connection,
    id: &str,
) -> rusqlite::Result<Vec<okx_research_protocol::research_ipc::InvocationId>> {
    let mut stmt = db.prepare(
        "SELECT invocation FROM research_invocation_links WHERE job_id=?1
         ORDER BY rowid DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(
        rusqlite::params![id, super::MAX_ORIGIN_ALIASES_PER_JOB],
        |row| row.get::<_, String>(0),
    )?;
    rows.filter_map(|row| match row {
        Ok(value) => okx_research_protocol::research_ipc::InvocationId::new(value)
            .ok()
            .map(Ok),
        Err(error) => Some(Err(error)),
    })
    .collect()
}

enum CatalogRequestMatch {
    Missing,
    Unique(Box<Snapshot>),
    Ambiguous,
}

// Both probes use Research's existing catalog, with at most two rows each.
// Distinct jobs claiming one invocation are ambiguous even if only one was
// recently observed by the 128-entry in-memory projection.
fn lookup_catalog_request(
    db: &Connection,
    invocation: &okx_research_protocol::research_ipc::InvocationId,
) -> rusqlite::Result<CatalogRequestMatch> {
    let stored_origin =
        serde_json::to_string(invocation).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let mut job_ids = BTreeSet::new();
    {
        let mut query =
            db.prepare("SELECT id FROM research_jobs WHERE origin_invocation=?1 LIMIT 2")?;
        let ids = query.query_map([stored_origin], |row| row.get::<_, String>(0))?;
        for id in ids {
            job_ids.insert(id?);
        }
    }
    {
        let mut query =
            db.prepare("SELECT job_id FROM research_invocation_links WHERE invocation=?1 LIMIT 2")?;
        let ids = query.query_map([invocation.as_str()], |row| row.get::<_, String>(0))?;
        for id in ids {
            job_ids.insert(id?);
        }
    }
    if job_ids.len() > 1 {
        return Ok(CatalogRequestMatch::Ambiguous);
    }
    let Some(id) = job_ids.into_iter().next() else {
        return Ok(CatalogRequestMatch::Missing);
    };
    // A corrupt catalog row is not a verified request-to-job relationship.
    okx_research_protocol::research_ipc::JobId::new(id.clone())
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
    let mut snapshot = db.query_row(
        &format!("SELECT {COLUMNS} FROM research_jobs WHERE id=?1"),
        [id],
        row,
    )?;
    snapshot.observed_at_ms = jiff::Timestamp::now().as_millisecond();
    // Reading an old catalog row is not an observed publication event.
    snapshot.origin = "durable_catalog_lookup";
    Ok(CatalogRequestMatch::Unique(Box::new(snapshot)))
}

#[derive(Default)]
struct State {
    entries: VecDeque<Snapshot>,
    evicted: u64,
}
#[derive(Default)]
pub(super) struct Projection {
    state: RwLock<State>,
    generation: AtomicU64,
    dropped: AtomicU64,
    restore_partial: AtomicBool,
    restore_failed: AtomicBool,
}
impl Projection {
    fn unavailable(&self, reason: &'static str) -> Value {
        json!({"schema":"okx.research-job-diagnostics/v1","state":"NOT_EVALUATED",
            "reason_code":reason,"quality":"partial","history":"UNKNOWN",
            "dropped_events":self.dropped.load(Ordering::Relaxed),"read_only":true})
    }

    pub(super) fn catalog_unavailable(&self, reason: &'static str) -> Value {
        self.unavailable(reason)
    }

    pub(super) fn read_catalog_invocation(
        &self,
        db: &Connection,
        verified: &okx_research_protocol::research_ipc::InvocationId,
    ) -> Value {
        let outcome = match lookup_catalog_request(db, verified) {
            Ok(outcome) => outcome,
            Err(_) => return self.unavailable("JOB_TRACE_UNAVAILABLE"),
        };
        let state = match self.state.try_read() {
            Ok(state) => state,
            Err(std::sync::TryLockError::WouldBlock) => {
                return self.unavailable("JOB_TRACE_BUSY");
            }
            Err(std::sync::TryLockError::Poisoned(_)) => {
                return self.unavailable("JOB_TRACE_UNAVAILABLE");
            }
        };
        match outcome {
            CatalogRequestMatch::Missing => self.render(&state, None, false, true, Some(verified)),
            CatalogRequestMatch::Unique(mut snapshot) => {
                // Preserve the established observation origin/generation for
                // recently published jobs. Only older evicted jobs acquire
                // the explicit durable_catalog_lookup origin.
                if let Some(recent) = state.entries.iter().find(|old| old.id == snapshot.id) {
                    snapshot.origin = recent.origin;
                    snapshot.generation = recent.generation;
                    snapshot.observed_at_ms = recent.observed_at_ms;
                }
                self.render(&state, Some(snapshot.as_ref()), false, true, Some(verified))
            }
            CatalogRequestMatch::Ambiguous => self.render(&state, None, true, true, Some(verified)),
        }
    }

    fn publish(&self, mut snapshot: Snapshot) {
        if snapshot.id.len() > 128 {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let Ok(mut state) = self.state.try_write() else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        };
        snapshot.generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        snapshot.observed_at_ms = jiff::Timestamp::now().as_millisecond();
        state.entries.retain(|old| old.id != snapshot.id);
        if state.entries.len() == LIMIT {
            state.entries.pop_front();
            state.evicted += 1;
        }
        state.entries.push_back(snapshot);
    }
    pub(super) fn publish_id(&self, db: &Connection, id: &str) {
        // Publication failure cannot alter the already committed SQL outcome.
        match db
            .query_row(
                &format!("SELECT {COLUMNS} FROM research_jobs WHERE id=?1"),
                [id],
                row,
            )
            .optional()
        {
            Ok(Some(mut snapshot)) => {
                match read_retry_invocations(db, id) {
                    Ok(aliases) => snapshot.retry_invocations = aliases,
                    Err(_) => {
                        self.dropped.fetch_add(1, Ordering::Relaxed);
                    }
                }
                self.publish(snapshot);
            }
            _ => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    pub(super) fn restore(&self, db: &Connection) {
        // Most recent committed rows, bounded by the research-owned SQLite
        // index. A lexical hash-ID prefix is not a useful recovery window:
        // after restart it can hide every job submitted most recently.
        // LIMIT 129 exposes truncation without scanning the remaining catalog.
        let restored = (|| -> rusqlite::Result<Vec<Snapshot>> {
            let mut statement = db.prepare(&format!(
                "SELECT {COLUMNS} FROM research_jobs ORDER BY created_ms DESC,id DESC LIMIT 129"
            ))?;
            let mut rows: Vec<Snapshot> = statement
                .query_map([], row)?
                .collect::<rusqlite::Result<_>>()?;
            for snapshot in &mut rows {
                match read_retry_invocations(db, &snapshot.id) {
                    Ok(aliases) => snapshot.retry_invocations = aliases,
                    Err(_) => {
                        // A damaged alias record must not hide the durable job
                        // itself or prevent all other snapshots from restoring.
                        self.dropped.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            Ok(rows)
        })();
        match restored {
            Ok(rows) => {
                self.restore_partial
                    .store(rows.len() > LIMIT, Ordering::Relaxed);
                // The projection's deque is oldest-to-newest. Reverse the
                // selected bounded window so the newest readback remains last.
                for mut snapshot in rows.into_iter().take(LIMIT).rev() {
                    snapshot.origin = "durable_startup_subset";
                    self.publish(snapshot);
                }
            }
            Err(_) => {
                self.restore_failed.store(true, Ordering::Relaxed);
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    pub(super) fn read(&self, id: &str) -> Value {
        self.read_matching(|snapshot| snapshot.id == id, false, None)
    }
    /// Search only the same bounded, read-only projection as read(job_id).
    /// A miss cannot prove that the Edge invocation never created a job.
    pub(super) fn read_by_invocation(&self, invocation: &str) -> Value {
        // Echo the exact queried identity only after a unique, observed match.
        // The Edge can then distinguish a proven retry alias from a foreign
        // original invocation without exposing the persisted alias roster.
        let verified_invocation =
            okx_research_protocol::research_ipc::InvocationId::new(invocation.to_owned()).ok();
        self.read_matching(
            |snapshot| {
                snapshot
                    .origin_invocation
                    .as_ref()
                    .is_some_and(|origin| origin.as_str() == invocation)
                    || snapshot
                        .retry_invocations
                        .iter()
                        .any(|origin| origin.as_str() == invocation)
            },
            true,
            verified_invocation.as_ref(),
        )
    }
    fn read_matching(
        &self,
        matches: impl Fn(&Snapshot) -> bool,
        by_invocation: bool,
        verified_invocation: Option<&okx_research_protocol::research_ipc::InvocationId>,
    ) -> Value {
        let lock = self.state.try_read();
        let reason = match &lock {
            Err(std::sync::TryLockError::WouldBlock) => Some("JOB_TRACE_BUSY"),
            Err(std::sync::TryLockError::Poisoned(_)) => Some("JOB_TRACE_UNAVAILABLE"),
            Ok(_) => None,
        };
        if let Some(reason) = reason {
            return self.unavailable(reason);
        }
        let state = lock.expect("projection read lock checked above");
        let mut matching = state.entries.iter().filter(|snapshot| matches(snapshot));
        let first = matching.next();
        // Multiple jobs may share one invocation. Never select a winner.
        let ambiguous = by_invocation && matching.next().is_some();
        let snapshot = if ambiguous { None } else { first };
        self.render(
            &state,
            snapshot,
            ambiguous,
            by_invocation,
            verified_invocation,
        )
    }

    fn render(
        &self,
        state: &State,
        snapshot: Option<&Snapshot>,
        ambiguous: bool,
        by_invocation: bool,
        verified_invocation: Option<&okx_research_protocol::research_ipc::InvocationId>,
    ) -> Value {
        let observed = snapshot.is_some();
        let dropped = self.dropped.load(Ordering::Relaxed);
        let partial = self.restore_partial.load(Ordering::Relaxed);
        let mut result = json!({"schema":"okx.research-job-diagnostics/v1","owner":"research_job_catalog",
            "state":if ambiguous {"NOT_EVALUATED"}else if observed {"OBSERVED"}else{"NOT_OBSERVED"},
            "reason_code":if ambiguous {"AMBIGUOUS_REQUEST_ORIGIN"}else if observed {"JOB_SNAPSHOT"}else{"UNKNOWN_NOT_RETAINED"},
            "quality":"partial","history":"UNKNOWN","job":snapshot,
            "age_ms":snapshot.map(|s|jiff::Timestamp::now().as_millisecond().saturating_sub(s.observed_at_ms).max(0)),
            "retained":state.entries.len(),"retention_limit":LIMIT,"evicted":state.evicted,
            "dropped_events":dropped,"startup_subset_truncated":partial,
            "startup_subset_selection":"latest_created_ms_then_id",
            "startup_restore_failed":self.restore_failed.load(Ordering::Relaxed),"read_only":true,
            "reference_kind":if by_invocation {"request_id"}else{"job_id"},
            "next_action":if ambiguous {"supply_exact_job_id"}else if observed {"inspect_job_snapshot"}else{"retry_read_only_diagnostic"}});
        if by_invocation
            && observed
            && let Some(invocation) = verified_invocation
        {
            result["matched_request_id"] = json!(invocation.as_str());
        }
        result
    }
}

#[cfg(test)]
#[path = "tests/job_diagnostics.rs"]
mod tests;
