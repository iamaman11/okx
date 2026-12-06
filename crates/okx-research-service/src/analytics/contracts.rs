//! Central operation contracts for Research validation and replay publication.
//! Business data remains typed through the owner; no dependency on Engine.
use super::economic_basis::EconomicBasis;
use okx_research::{ArtifactId, economic_audit::ReplayEconomicAudit, strategy_registry as replay};
use okx_research_protocol::analytics::{GraphBacktestInput, RangeMode};
use okx_strategy_core::query_plan::CompositionRevisions;

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ValidationStatus {
    Validated,
    Blocked,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ValidationQuality {
    Complete,
    Partial,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CoverageState {
    Complete,
    Partial,
    Unavailable,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct NamedGridEvidence {
    pub(super) selected: okx_analysis::operators::StrategyParameters,
    pub(super) split_index: usize,
    pub(super) train_dataset_hash: String,
    pub(super) train_range: EvidenceRange,
    pub(super) warmup_bars: usize,
    pub(super) seed: u64,
    pub(super) strategy_id: String,
    pub(super) test_range: EvidenceRange,
    pub(super) train: replay::Summary,
    pub(super) variants: Vec<replay::GridCandidate>,
    pub(super) selection_warning: String,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct OosTrainEvidence {
    pub(super) summary: replay::Summary,
    pub(super) result_hash: String,
    pub(super) dataset_hash: String,
    pub(super) economic_audit: ReplayEconomicAudit,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct OosHoldoutEvidence {
    pub(super) summary: replay::Summary,
    pub(super) result_hash: String,
    pub(super) dataset_hash: String,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct GraphOosEvidence {
    pub(super) schema: String,
    pub(super) policy: replay::GraphOosPolicy,
    pub(super) train: OosTrainEvidence,
    pub(super) holdout: OosHoldoutEvidence,
    pub(super) train_range: EvidenceRange,
    pub(super) holdout_range: EvidenceRange,
    pub(super) selection: String,
    pub(super) historical_observed: bool,
}

#[derive(serde::Serialize)]
pub(super) struct ValidationBlocked {
    pub(super) schema: &'static str,
    pub(super) status: ValidationStatus,
    pub(super) reason_code: &'static str,
    pub(super) side_effects: &'static str,
    pub(super) job_created: bool,
    pub(super) quality: ValidationQuality,
}

#[derive(serde::Serialize)]
#[serde(untagged)]
pub(super) enum ValidationCoverage {
    Observed {
        instrument: String,
        source: &'static str,
        first_candle_ms: Option<u64>,
        last_candle_ms: Option<u64>,
        observed_bars: usize,
        expected_bars: u64,
        coverage: CoverageState,
        reason_code: Option<&'static str>,
        time_evidence: okx_analysis::time_series::BarCoverage,
    },
    Unavailable {
        instrument: String,
        coverage: CoverageState,
        reason_code: String,
    },
}

#[derive(Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct EvidenceRange {
    pub(super) start_ms: u64,
    pub(super) end_ms: u64,
}

#[derive(serde::Serialize)]
pub(super) struct ValidationReadback {
    pub(super) schema: &'static str,
    pub(super) status: ValidationStatus,
    pub(super) quality: ValidationQuality,
    pub(super) data_mode: &'static str,
    pub(super) historical_rules_and_fees: &'static str,
    pub(super) source_coverage: Vec<ValidationCoverage>,
    pub(super) timeframe_ms: u64,
    pub(super) start_ms: u64,
    pub(super) end_ms: u64,
    pub(super) requested_range: EvidenceRange,
    pub(super) range_mode: RangeMode,
    pub(super) range_adjusted: bool,
    pub(super) expected_bars: u64,
    pub(super) side_effects: &'static str,
    pub(super) job_created: bool,
}

/// Immutable replay inputs shared by ordinary replay and each GraphGrid leaf.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ExperimentInputs {
    pub(super) schema: ExperimentSchema,
    pub(super) dataset_artifact: ArtifactId,
    pub(super) instrument: String,
    pub(super) requested_range: EvidenceRange,
    pub(super) effective_range: EvidenceRange,
    pub(super) bar_count: usize,
    pub(super) timeframe_ms: u64,
    pub(super) code_version: String,
    pub(super) producer: Option<crate::producer::Producer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) spec: Option<replay::ReplaySpec>,
    pub(super) variants: Vec<okx_analysis::operators::StrategyParameters>,
    pub(super) selection_policy: Option<replay::GridPolicy>,
    pub(super) economic_basis: EconomicBasis,
    pub(super) result_role: ExperimentRole,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) graph_input: Option<GraphBacktestInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) graph_spec: Option<replay::GraphReplaySpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) operation_revisions: Option<CompositionRevisions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) graph_warmup_bars: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) graph_oos_policy: Option<replay::GraphOosPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) named_graph_evidence: Option<super::named_graph::PinnedNamedGraphBacktestEvidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) graph_grid_input: Option<ArtifactId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) variant_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) variant_graph_hash: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) enum ExperimentSchema {
    #[serde(rename = "okx.research.experiment-inputs/v1")]
    V1,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ExperimentRole {
    CounterfactualResearchOnly,
}

impl EvidenceRange {
    pub(super) fn from_bars(bars: &[replay::Bar], timeframe_ms: u64) -> Result<Self, String> {
        let start_ms = bars.first().ok_or("REPLAY_INPUTS_INVALID")?.time;
        let end_ms = bars
            .last()
            .and_then(|bar| bar.time.checked_add(timeframe_ms))
            .ok_or("REPLAY_INPUTS_INVALID")?;
        Ok(Self { start_ms, end_ms })
    }
}

impl ExperimentInputs {
    pub(super) fn validate(&self) -> Result<(), String> {
        let invalid = || "REPLAY_INPUTS_INVALID".to_owned();
        if self.instrument.is_empty()
            || self.timeframe_ms == 0
            || self.bar_count == 0
            || self.bar_count > 1_000_000
            || self.requested_range.start_ms >= self.requested_range.end_ms
            || self.effective_range.start_ms >= self.effective_range.end_ms
            || self
                .effective_range
                .end_ms
                .checked_sub(self.effective_range.start_ms)
                != (self.bar_count as u64).checked_mul(self.timeframe_ms)
        {
            return Err(invalid());
        }
        self.economic_basis.validate_experiment(&self.instrument)?;
        let pinned = match &self.graph_input {
            Some(GraphBacktestInput::PinnedDataset { artifact_id }) => {
                if artifact_id.as_str() != self.dataset_artifact.as_str() {
                    return Err(invalid());
                }
                true
            }
            _ => false,
        };
        let grid_leaf = match (
            &self.graph_grid_input,
            &self.variant_id,
            &self.variant_graph_hash,
        ) {
            (None, None, None) => false,
            (Some(_), Some(id), Some(hash)) if !id.is_empty() && !hash.is_empty() && pinned => true,
            _ => return Err(invalid()),
        };
        match (&self.spec, &self.graph_spec) {
            (Some(spec), None) => {
                self.economic_basis
                    .validate_execution(&replay::ReplayExecution::from(spec))?;
                if self.operation_revisions.is_some()
                    || self.variants.first() != Some(&spec.parameters)
                    || spec.timeframe_ms != self.timeframe_ms
                    || self.graph_warmup_bars.is_some()
                    || self.graph_oos_policy.is_some()
                    || self.named_graph_evidence.is_some()
                    || grid_leaf
                {
                    return Err(invalid());
                }
                if let Some(policy) = &self.selection_policy {
                    let expected =
                        replay::grid_policy(self.bar_count, &spec.strategy_id, &self.variants)
                            .map_err(|_| invalid())?;
                    if policy != &expected {
                        return Err(invalid());
                    }
                } else if self.variants.len() != 1 {
                    return Err(invalid());
                }
            }
            (None, Some(spec)) => {
                self.economic_basis.validate_execution(&spec.execution)?;
                let warmup = self.graph_warmup_bars.ok_or_else(invalid)?;
                if spec.execution.timeframe_ms != self.timeframe_ms
                    || !self.variants.is_empty()
                    || self.selection_policy.is_some()
                    || warmup >= self.bar_count
                {
                    return Err(invalid());
                }
                if let Some(policy) = self.graph_oos_policy {
                    let expected =
                        replay::graph_oos_policy(self.bar_count, warmup).map_err(|_| invalid())?;
                    if policy != expected {
                        return Err(invalid());
                    }
                } else if grid_leaf || self.named_graph_evidence.is_some() {
                    return Err(invalid());
                }
                if self.named_graph_evidence.is_some() && !pinned {
                    return Err(invalid());
                }
            }
            _ => return Err(invalid()),
        }
        Ok(())
    }

    pub(super) fn require_graph_revisions(&self) -> Result<(), &'static str> {
        if let Some(spec) = &self.graph_spec {
            CompositionRevisions::require(self.operation_revisions.as_ref(), [&spec.graph.graph])?;
            if let Some(named) = &self.named_graph_evidence {
                CompositionRevisions::require(
                    named.operation_revisions.as_ref(),
                    [&spec.graph.graph],
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn publish(
        &self,
        store: &okx_research::ResearchArtifactStore,
    ) -> Result<String, String> {
        self.validate()?;
        self.require_graph_revisions()?;
        store
            .publish_evidence(self)
            .map(|(id, _)| id)
            .map_err(|error| error.to_string())
    }
}

/// The immutable GraphGrid recipe is shared by publication and all lineage
/// readers. The selection rule and schema are closed, not arbitrary strings.
#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub(super) enum GraphGridInputSchema {
    #[serde(rename = "okx.research.graph-grid-input/v2")]
    V2,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub(super) enum GraphGridSelection {
    #[serde(rename = "train_only_common_window_sharpe_v1")]
    TrainOnlyCommonWindowSharpe,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GraphGridInputs {
    pub(super) schema: GraphGridInputSchema,
    pub(super) dataset_artifact: ArtifactId,
    pub(super) instrument: String,
    pub(super) timeframe_ms: u64,
    pub(super) range: EvidenceRange,
    pub(super) dataset_hash: String,
    pub(super) graph_signal: okx_research_protocol::strategy_contract::GraphSignalSpec,
    pub(super) variants: Vec<okx_research_protocol::strategy_contract::GraphVariant>,
    pub(super) fragment: Option<okx_research_protocol::strategy_contract::GraphFragment>,
    pub(super) execution: replay::ReplayExecution,
    pub(super) selection: GraphGridSelection,
    pub(super) historical_publication_time_verified: bool,
    pub(super) trading_authority: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) named_grid_recipe:
        Option<okx_research_protocol::named_historical::PinnedNamedGraphGridSpec>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub(super) enum GraphGridRowProof {
    #[serde(rename = "verify_on_export_with_bounded_reexecution")]
    VerifyOnExport,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct GraphGridWindow {
    pub(super) summary: replay::Summary,
    pub(super) range: EvidenceRange,
}

/// A candidate row is immutable descriptive evidence, never a proof of
/// semantic execution. Both publication and page reading use this contract.
#[derive(Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct GraphGridRow {
    pub(super) variant_id: String,
    pub(super) graph_hash: ArtifactId,
    pub(super) result_id: ArtifactId,
    pub(super) dataset_hash: ArtifactId,
    pub(super) holdout: GraphGridWindow,
    pub(super) train: GraphGridWindow,
    pub(super) semantic_reexecution_verified: bool,
    pub(super) proof: GraphGridRowProof,
}

impl GraphGridRow {
    pub(super) fn validate(&self) -> Result<(), String> {
        if self.variant_id.is_empty()
            || self.semantic_reexecution_verified
            || self.train.range.start_ms >= self.train.range.end_ms
            || self.holdout.range.start_ms >= self.holdout.range.end_ms
            || self.train.range.end_ms != self.holdout.range.start_ms
        {
            return Err("GRAPH_GRID_ROW_REFERENCE_MISMATCH".into());
        }
        Ok(())
    }
}

// Null is an explicit recorded outcome; omission is not a valid proof.
fn required_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    serde::Deserialize::deserialize(deserializer)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub(super) enum GraphGridTrainSchema {
    #[serde(rename = "okx.research.graph-grid-train-selection/v1")]
    V1,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub(super) enum GraphGridScorePolicy {
    #[serde(rename = "sharpe_desc_turnover_asc_variant_id_asc")]
    SharpeTurnoverId,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GraphGridCommonTrain {
    pub(super) start_index: usize,
    pub(super) start_ms: u64,
    pub(super) split_index: usize,
    pub(super) end_ms: u64,
    pub(super) train_dataset_hash: ArtifactId,
    pub(super) score_policy: GraphGridScorePolicy,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct GraphGridSelected {
    pub(super) variant_id: String,
    pub(super) graph_hash: ArtifactId,
    pub(super) leaf_result: ArtifactId,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GraphGridRankedCandidate {
    pub(super) variant_id: String,
    pub(super) graph_hash: ArtifactId,
    pub(super) leaf_result: ArtifactId,
    pub(super) sharpe: f64,
    pub(super) turnover: f64,
    pub(super) trades: usize,
    pub(super) train_result_hash: ArtifactId,
    pub(super) eligible: bool,
    #[serde(deserialize_with = "required_option")]
    pub(super) rank: Option<usize>,
}

impl GraphGridRankedCandidate {
    pub(super) fn identity(&self) -> GraphGridSelected {
        GraphGridSelected {
            variant_id: self.variant_id.clone(),
            graph_hash: self.graph_hash.clone(),
            leaf_result: self.leaf_result.clone(),
        }
    }

    pub(super) fn native_score(&self) -> okx_research::graph_grid::GraphGridTrainCandidate {
        okx_research::graph_grid::GraphGridTrainCandidate {
            variant_id: self.variant_id.clone(),
            graph_hash: self.graph_hash.as_str().to_owned(),
            sharpe: self.sharpe,
            turnover: self.turnover,
            trades: self.trades,
            train_result_hash: self.train_result_hash.as_str().to_owned(),
            eligible: self.eligible,
            rank: self.rank,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GraphGridTrainReport {
    pub(super) schema: GraphGridTrainSchema,
    pub(super) grid_input_artifact: ArtifactId,
    pub(super) dataset_artifact: ArtifactId,
    pub(super) dataset_hash: ArtifactId,
    pub(super) row_pages: Vec<ArtifactId>,
    pub(super) variant_artifacts: Vec<ArtifactId>,
    pub(super) total_rows: usize,
    pub(super) declared_graph_cells: u64,
    pub(super) common_train: GraphGridCommonTrain,
    pub(super) candidates: Vec<GraphGridRankedCandidate>,
    #[serde(deserialize_with = "required_option")]
    pub(super) selected: Option<GraphGridSelected>,
    #[serde(deserialize_with = "required_option")]
    pub(super) no_selection_reason: Option<String>,
    pub(super) no_holdout_inputs_used: bool,
    pub(super) semantic_reexecution_verified: bool,
    pub(super) trading_authority: bool,
}

impl GraphGridTrainReport {
    pub(super) fn frozen_selection(&self) -> okx_research::graph_grid::GraphGridTrainSelection {
        okx_research::graph_grid::GraphGridTrainSelection {
            common_train_start: self.common_train.start_index,
            split_index: self.common_train.split_index,
            train_dataset_hash: self.common_train.train_dataset_hash.as_str().to_owned(),
            ranked: self
                .candidates
                .iter()
                .map(GraphGridRankedCandidate::native_score)
                .collect(),
            selected_variant_id: self
                .selected
                .as_ref()
                .map(|selected| selected.variant_id.clone()),
            no_selection_reason: self.no_selection_reason.clone(),
        }
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub(super) enum GraphGridSchema {
    #[serde(rename = "okx.research.graph-grid/v2")]
    V2,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub(super) enum GraphGridKind {
    #[serde(rename = "graph_grid")]
    Grid,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GraphGridSummary {
    pub(super) variants_completed: usize,
    pub(super) selection: GraphGridSelection,
    #[serde(deserialize_with = "required_option")]
    pub(super) selected_variant_id: Option<String>,
    pub(super) selection_warning: String,
    pub(super) train_oos: String,
    pub(super) cross_variant_pnl_total: (),
    pub(super) historical_publication_time_verified: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GraphGridManifest {
    pub(super) schema: GraphGridSchema,
    pub(super) kind: GraphGridKind,
    pub(super) producer: Option<crate::producer::Producer>,
    pub(super) experiment_artifact: ArtifactId,
    pub(super) dataset_artifact: ArtifactId,
    pub(super) dataset_hash: ArtifactId,
    pub(super) row_pages: Vec<ArtifactId>,
    pub(super) variant_artifacts: Vec<ArtifactId>,
    pub(super) selection_artifact: ArtifactId,
    pub(super) total_rows: usize,
    pub(super) declared_graph_cells: u64,
    pub(super) summary: GraphGridSummary,
    pub(super) trading_authority: bool,
}

pub(super) const GRAPH_GRID_PAGE_CAPACITY: usize = 8;
pub(super) const GRAPH_GRID_MAX_VARIANTS: usize = 100;

impl GraphGridManifest {
    pub(super) fn validate(&self) -> Result<(), String> {
        if self.trading_authority
            || self.total_rows == 0
            || self.total_rows > GRAPH_GRID_MAX_VARIANTS
            || self.variant_artifacts.len() != self.total_rows
            || self.row_pages.len() != self.total_rows.div_ceil(GRAPH_GRID_PAGE_CAPACITY)
            || self.summary.variants_completed != self.total_rows
            || self.summary.historical_publication_time_verified
            || self.summary.train_oos != "fixed_70_30"
            || self.summary.selection_warning
                != "exploratory_multiple_comparisons_not_statistical_significance"
            || self.declared_graph_cells == 0
            || self.declared_graph_cells > okx_research::graph_grid::MAX_GRAPH_GRID_DECLARED_CELLS
        {
            return Err("GRAPH_GRID_MANIFEST_INVALID".into());
        }
        Ok(())
    }
}

// New evidence is published directly from its single typed contract.
// The store hashes the serialized bytes; no legacy JSON reconstruction.
#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct ReplayManifest {
    pub(super) summary: replay::Summary,
    pub(super) dataset_hash: String,
    pub(super) hash: String,
    pub(super) code_version: String,
    pub(super) dataset_artifact: ArtifactId,
    pub(super) experiment_artifact: Option<ArtifactId>,
    pub(super) economic_audit: Option<ReplayEconomicAudit>,
    pub(super) producer: Option<crate::producer::Producer>,
    pub(super) grid: Option<NamedGridEvidence>,
    pub(super) trade_pages: Vec<ArtifactId>,
    pub(super) equity_curve_pages: Vec<ArtifactId>,
    pub(super) total_equity_points: usize,
    pub(super) total_trades: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) graph_oos: Option<GraphOosEvidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) graph_signal: Option<okx_research::graph_signal::GraphSignalSpec>,
}

/// An independent batch never shares cash, position or risk accounting.
#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(super) enum BatchProduct {
    Spot,
    LinearSwap,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct BatchCompleted {
    pub(super) index: usize,
    pub(super) instrument: String,
    pub(super) artifact: ArtifactId,
    pub(super) quote_currency: String,
    pub(super) product: BatchProduct,
    pub(super) summary: replay::Summary,
    pub(super) economic_audit: ReplayEconomicAudit,
    pub(super) dataset_hash: String,
    pub(super) grid: Option<NamedGridEvidence>,
    pub(super) trades_cursor: String,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct BatchFailed {
    pub(super) index: usize,
    pub(super) instrument: String,
    pub(super) reason_code: String,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum BatchInstrument {
    Completed(Box<BatchCompleted>),
    Failed(BatchFailed),
}

impl BatchInstrument {
    pub(super) fn index(&self) -> usize {
        match self {
            Self::Completed(row) => row.index,
            Self::Failed(row) => row.index,
        }
    }

    pub(super) fn completed(&self) -> Option<&BatchCompleted> {
        match self {
            Self::Completed(row) => Some(row),
            Self::Failed(_) => None,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(super) enum BatchQuality {
    Complete,
    Partial,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum BatchCashflowQuality {
    ReconciledFromReplayLedger,
    LegacyOrIncompleteAudit,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct BatchCurrencyTotal {
    currency: String,
    net_pnl_exact: String,
    independent_replay_count: usize,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct BatchCashflowTotal {
    currency: String,
    contributors: usize,
    gross_exact: String,
    fees_exact: String,
    funding_cost_exact: String,
    net_exact: String,
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct BatchEconomicTotals {
    basis: String,
    by_quote_currency: Vec<BatchCurrencyTotal>,
    cashflow_by_settlement_currency: Option<Vec<BatchCashflowTotal>>,
    cashflow_quality: BatchCashflowQuality,
    completed_contributors: usize,
    fx_conversion: String,
    cross_currency_total: Option<()>,
    portfolio_sharpe: Option<()>,
    portfolio_drawdown: Option<()>,
    portfolio_risk_reason: String,
}

impl BatchEconomicTotals {
    pub(super) fn from_rows(rows: &[BatchInstrument]) -> Result<Self, String> {
        use okx_research::economics::{
            QuoteAmount, SettlementCashflow, group_quote_by_currency, group_settlement_cashflows,
        };
        let mut values = Vec::new();
        let mut cashflows = Vec::new();
        for row in rows.iter().filter_map(BatchInstrument::completed) {
            let currency = &row.quote_currency;
            let pnl = &row.summary.pnl_exact;
            let audit = &row.economic_audit;
            values.push(QuoteAmount::parse_exact(currency, pnl)?);
            if audit.schema != okx_research::economic_audit::REPLAY_ECONOMIC_AUDIT_VERSION
                || audit.settlement_currency != *currency
                || audit.net_exact != *pnl
                || audit.dataset_hash != row.dataset_hash
            {
                return Err("REPLAY_ECONOMIC_AUDIT_MISMATCH".into());
            }
            let amount = |value: &str| QuoteAmount::parse_exact(currency, value);
            let flow = SettlementCashflow::checked(
                amount(&audit.gross_exact)?,
                amount(&audit.fees_exact)?,
                amount(&audit.funding_cost_exact)?,
                amount(&audit.net_exact)?,
            )?;
            if amount(&audit.funding_income_exact)?.value
                != rust_decimal::Decimal::ZERO
                    .checked_sub(flow.funding().value)
                    .ok_or("MONEY_OVERFLOW")?
            {
                return Err("REPLAY_ECONOMIC_AUDIT_FUNDING_SIGN_MISMATCH".into());
            }
            cashflows.push(flow);
        }
        let currencies = group_quote_by_currency(&values)?
            .into_iter()
            .map(|total| BatchCurrencyTotal {
                currency: total.currency,
                net_pnl_exact: total.amount.normalize().to_string(),
                independent_replay_count: total.contributors,
            })
            .collect();
        let flows = if values.is_empty() {
            None
        } else {
            Some(
                group_settlement_cashflows(&cashflows)?
                    .into_iter()
                    .map(|total| BatchCashflowTotal {
                        currency: total.currency,
                        contributors: total.contributors,
                        gross_exact: total.gross.normalize().to_string(),
                        fees_exact: total.fees.normalize().to_string(),
                        funding_cost_exact: total.funding.normalize().to_string(),
                        net_exact: total.net.normalize().to_string(),
                    })
                    .collect(),
            )
        };
        Ok(Self {
            basis: "independent_counterfactual_replay_net_pnl".into(),
            by_quote_currency: currencies,
            cashflow_quality: if flows.is_some() {
                BatchCashflowQuality::ReconciledFromReplayLedger
            } else {
                BatchCashflowQuality::LegacyOrIncompleteAudit
            },
            cashflow_by_settlement_currency: flows,
            completed_contributors: values.len(),
            fx_conversion: "not_performed".into(),
            cross_currency_total: None,
            portfolio_sharpe: None,
            portfolio_drawdown: None,
            portfolio_risk_reason: "JOINT_VALUATION_AND_FX_NOT_AVAILABLE".into(),
        })
    }
}

#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct BatchSummary {
    pub(super) semantics: String,
    pub(super) quality: BatchQuality,
    pub(super) completed: usize,
    pub(super) failed: usize,
    pub(super) economic_totals: BatchEconomicTotals,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum BatchKind {
    #[serde(rename = "research_batch")]
    ResearchBatch,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum BatchSchema {
    #[serde(rename = "okx.research.batch/518.1")]
    V1,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BatchManifest {
    kind: BatchKind,
    schema: BatchSchema,
    pub(super) producer: Option<crate::producer::Producer>,
    pub(super) summary: BatchSummary,
    pub(super) row_pages: Vec<ArtifactId>,
    pub(super) total_rows: usize,
    pub(super) instrument_artifacts: Vec<ArtifactId>,
    pub(super) instruments: Vec<BatchInstrument>,
}

impl BatchManifest {
    pub(super) fn publish(
        store: &okx_research::ResearchArtifactStore,
        producer: Option<crate::producer::Producer>,
        instruments: Vec<BatchInstrument>,
    ) -> Result<(Vec<BatchInstrument>, String), String> {
        let summary = Self::summarize(&instruments)?;
        let instrument_artifacts = Self::references(&instruments);
        let page = store
            .publish_evidence(&instruments)
            .map_err(|error| error.to_string())?
            .0;
        let manifest = Self {
            kind: BatchKind::ResearchBatch,
            schema: BatchSchema::V1,
            producer,
            summary,
            row_pages: vec![ArtifactId::try_from(page).map_err(|error| error.to_string())?],
            total_rows: instruments.len(),
            instrument_artifacts,
            instruments,
        };
        manifest.validate()?;
        let id = store
            .publish_evidence(&manifest)
            .map_err(|error| error.to_string())?
            .0;
        Ok((manifest.instruments, id))
    }

    fn references(rows: &[BatchInstrument]) -> Vec<ArtifactId> {
        rows.iter()
            .filter_map(BatchInstrument::completed)
            .map(|row| row.artifact.clone())
            .collect()
    }

    fn summarize(rows: &[BatchInstrument]) -> Result<BatchSummary, String> {
        let completed = rows.iter().filter_map(BatchInstrument::completed).count();
        Ok(BatchSummary {
            semantics: "independent_instruments".into(),
            quality: if completed == rows.len() {
                BatchQuality::Complete
            } else {
                BatchQuality::Partial
            },
            completed,
            failed: rows.len() - completed,
            economic_totals: BatchEconomicTotals::from_rows(rows)?,
        })
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        let rows = &self.instruments;
        if !(1..=8).contains(&rows.len())
            || self.total_rows != rows.len()
            || self.row_pages.len() != 1
            || rows.iter().any(|row| row.index() >= 8)
            || rows
                .windows(2)
                .any(|pair| pair[0].index() >= pair[1].index())
            || self.instrument_artifacts != Self::references(rows)
            || self.summary != Self::summarize(rows)?
            || rows
                .iter()
                .filter_map(BatchInstrument::completed)
                .any(|row| row.trades_cursor != format!("instrument:{}:0", row.index))
        {
            return Err("BATCH_MANIFEST_MISMATCH".into());
        }
        Ok(())
    }
}

pub(super) struct ReplayPublication<'a> {
    pub(super) grid: Option<NamedGridEvidence>,
    pub(super) graph_oos: Option<GraphOosEvidence>,
    pub(super) experiment: Option<&'a str>,
    pub(super) graph_signal: Option<&'a okx_research::graph_signal::GraphSignalSpec>,
    pub(super) economic_audit: Option<ReplayEconomicAudit>,
    pub(super) producer: Option<&'a crate::producer::Producer>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn experiment_inputs_roundtrip_and_reject_inconsistent_recipe() {
        let parameters = okx_analysis::operators::StrategyParameters::Ema(
            okx_analysis::operators::EmaParameters { fast: 3, slow: 9 },
        );
        let mut input = ExperimentInputs {
            schema: ExperimentSchema::V1,
            dataset_artifact: ArtifactId::try_from(format!("sha256:{}", "a".repeat(64))).unwrap(),
            instrument: "BTC-USDT".into(),
            requested_range: EvidenceRange {
                start_ms: 0,
                end_ms: 120_000,
            },
            effective_range: EvidenceRange {
                start_ms: 0,
                end_ms: 120_000,
            },
            bar_count: 120,
            timeframe_ms: 1000,
            code_version: replay::CAUSAL_REPLAY_VERSION.into(),
            producer: None,
            spec: Some(replay::ReplaySpec {
                strategy_id: "ema_cross_v1".into(),
                parameters,
                mechanics: replay::Mechanics::Spot,
                costs: replay::Costs {
                    maker_fee_bps: 2.0,
                    taker_fee_bps: 5.0,
                    slippage_bps: 2.0,
                    observed_funding: false,
                },
                timeframe_ms: 1000,
                historical_observed: false,
                historical_rules: false,
                historical_fees: false,
                seed: 1,
                stop_fraction: None,
                take_profit_fraction: None,
            }),
            variants: vec![parameters],
            selection_policy: None,
            economic_basis: EconomicBasis::spot(
                okx_research::economics::SpotPair::from_instrument("BTC-USDT").unwrap(),
            ),
            result_role: ExperimentRole::CounterfactualResearchOnly,
            graph_input: None,
            graph_spec: None,
            operation_revisions: None,
            graph_warmup_bars: None,
            graph_oos_policy: None,
            named_graph_evidence: None,
            graph_grid_input: None,
            variant_id: None,
            variant_graph_hash: None,
        };
        input.validate().unwrap();
        let wire = serde_json::to_value(&input).unwrap();
        let decoded: ExperimentInputs = serde_json::from_value(wire.clone()).unwrap();
        decoded.validate().unwrap();
        assert_eq!(wire, serde_json::to_value(&decoded).unwrap());
        for (field, value) in [
            ("schema", serde_json::json!("unsupported")),
            ("result_role", serde_json::json!("trading")),
            ("bar_count", serde_json::json!("120")),
            ("unexpected", serde_json::json!(true)),
        ] {
            let mut invalid = wire.clone();
            invalid[field] = value;
            assert!(serde_json::from_value::<ExperimentInputs>(invalid).is_err());
        }
        let mut missing = wire.clone();
        missing.as_object_mut().unwrap().remove("dataset_artifact");
        assert!(serde_json::from_value::<ExperimentInputs>(missing).is_err());
        input.bar_count = 121;
        assert!(input.validate().is_err());
        input.bar_count = 120;
        input.variant_id = Some("orphan-variant".into());
        assert!(input.validate().is_err());
        input.variant_id = None;
        input.graph_input = Some(GraphBacktestInput::PinnedDataset {
            artifact_id: format!("sha256:{}", "b".repeat(64)),
        });
        assert!(input.validate().is_err());
        input.graph_input = None;
        input.variants.clear();
        assert!(input.validate().is_err());
    }

    #[test]
    fn manifest_has_typed_evidence_and_deterministic_identity() {
        let summary = replay::Summary {
            pnl: 1.25,
            pnl_exact: "1.25".into(),
            fees_exact: "0".into(),
            funding_exact: "0".into(),
            max_drawdown: 0.0,
            sharpe: 0.0,
            trades: 0,
            turnover: 0.0,
            fees: 0.0,
            funding: 0.0,
            benchmark: 0.0,
            assumptions: vec![],
        };
        let manifest = ReplayManifest {
            summary,
            dataset_hash: "dataset".into(),
            hash: "result".into(),
            code_version: "v1".into(),
            dataset_artifact: ArtifactId::try_from(format!("sha256:{}", "a".repeat(64))).unwrap(),
            experiment_artifact: None,
            economic_audit: None,
            producer: None,
            grid: None,
            trade_pages: vec![],
            equity_curve_pages: vec![],
            total_equity_points: 0,
            total_trades: 0,
            graph_oos: None,
            graph_signal: None,
        };
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["summary"]["pnl_exact"], "1.25");
        assert!(value["economic_audit"].is_null());
        assert!(value.get("graph_oos").is_none());
        assert_eq!(bytes, serde_json::to_vec(&manifest).unwrap());
        let root =
            std::env::temp_dir().join(format!("okx-typed-replay-contract-{}", std::process::id()));
        let store = okx_research::ResearchArtifactStore::at(&root);
        let (id, path) = store.publish_evidence(&manifest).unwrap();
        assert_eq!(id, okx_research::canonical_sha256(&manifest).unwrap());
        assert_eq!(store.read_evidence(&id).unwrap(), bytes);
        let decoded: ReplayManifest = store.read_evidence_json(&id).unwrap();
        assert!(decoded == manifest);
        let mut malformed = value;
        malformed["total_trades"] = serde_json::json!("zero");
        assert!(serde_json::from_value::<ReplayManifest>(malformed).is_err());
        let mut unknown: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        unknown["unexpected"] = serde_json::json!(true);
        assert!(serde_json::from_value::<ReplayManifest>(unknown).is_err());
        std::fs::write(path, b"corrupt").unwrap();
        assert!(store.read_evidence(&id).is_err());
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unavailable_coverage_has_no_fabricated_observations() {
        let wire = serde_json::to_value(ValidationCoverage::Unavailable {
            instrument: "BTC-USDT-SWAP".into(),
            coverage: CoverageState::Unavailable,
            reason_code: "SOURCE_UNAVAILABLE".into(),
        })
        .unwrap();
        assert_eq!(wire["coverage"], "unavailable");
        assert!(wire.get("time_evidence").is_none());
        assert!(wire.get("observed_bars").is_none());
    }
}
