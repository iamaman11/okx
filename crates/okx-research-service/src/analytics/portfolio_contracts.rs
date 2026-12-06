//! Shared native portfolio evidence. The Decimal ledger is owned by
//! okx_research::portfolio_replay; no second money model is introduced here.
use super::{named_portfolio::NamedPortfolioEvidence, pair_sources::PinnedPortEvidence};
use crate::producer::Producer;
use okx_research::{
    ArtifactId,
    portfolio_replay::{PortfolioReplayResult, PortfolioReplaySummary},
};
use okx_research_protocol::{
    analytics::{
        JointBooleanGate, JointGatePortfolioTargets, JointPinnedPort, PortfolioSignalWeights,
        ResearchRequest, TargetExposureV1,
    },
    research_ipc::ResearchSha256Ref,
};
use okx_strategy_core::query_plan::{CompositionRevisions, SeriesOp};
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum PortfolioKind {
    PortfolioBacktest,
    JointGatePortfolioBacktest,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AchievedWeights {
    pub(super) primary_fraction: f64,
    pub(super) secondary_fraction: f64,
    pub(super) cash_fraction: f64,
    pub(super) basis: String,
}

impl AchievedWeights {
    fn valid(&self) -> bool {
        let weights = [
            self.primary_fraction,
            self.secondary_fraction,
            self.cash_fraction,
        ];
        weights.iter().all(|n| n.is_finite() && *n >= 0.0)
            && (weights.iter().sum::<f64>() - 1.0).abs() <= 1e-10
            && self.basis == "final_closed_bar_mark_to_market"
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CashBaseline {
    pub(super) train_return_fraction: f64,
    pub(super) oos_return_fraction: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BuyHoldBaseline {
    pub(super) train: PortfolioReplaySummary,
    pub(super) oos: PortfolioReplaySummary,
    pub(super) train_hash: ResearchSha256Ref,
    pub(super) oos_hash: ResearchSha256Ref,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PortfolioBaselines {
    pub(super) all_cash: CashBaseline,
    pub(super) equal_weight_50_50_buy_and_hold: BuyHoldBaseline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GateProvenance {
    pub(super) version: String,
    pub(super) gate: JointBooleanGate,
    pub(super) targets: JointGatePortfolioTargets,
    pub(super) primary_graph_sha256: ResearchSha256Ref,
    pub(super) secondary_graph_sha256: ResearchSha256Ref,
    pub(super) input_signal: String,
    pub(super) native_join: String,
    pub(super) native_graphs: String,
    pub(super) unknown_policy: String,
    pub(super) warmup_policy: String,
    pub(super) allocation_basis: String,
    pub(super) settlement: String,
}

fn required_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(deserializer)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GateDecision {
    pub(super) closed_ms: u64,
    #[serde(deserialize_with = "required_option")]
    pub(super) primary_signal: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) secondary_signal: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) combined_signal: Option<f64>,
    pub(super) target: TargetExposureV1,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PortfolioRoot {
    pub(super) kind: PortfolioKind,
    pub(super) schema: String,
    #[serde(deserialize_with = "required_option")]
    pub(super) producer: Option<Producer>,
    pub(super) request: ResearchRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) operation_revisions: Option<CompositionRevisions>,
    pub(super) primary: PinnedPortEvidence,
    pub(super) secondary: PinnedPortEvidence,
    pub(super) split_index: usize,
    pub(super) warmup_bars: usize,
    pub(super) known_decisions: usize,
    pub(super) unknown_decisions: usize,
    pub(super) no_trade_decisions: usize,
    pub(super) train_result_artifact: ArtifactId,
    pub(super) oos_result_artifact: ArtifactId,
    pub(super) train_summary: PortfolioReplaySummary,
    pub(super) oos_summary: PortfolioReplaySummary,
    pub(super) train_hash: ResearchSha256Ref,
    pub(super) oos_hash: ResearchSha256Ref,
    pub(super) train_achieved_weights: AchievedWeights,
    pub(super) oos_achieved_weights: AchievedWeights,
    pub(super) baselines: PortfolioBaselines,
    pub(super) data_mode: String,
    pub(super) historical_publication_verified: bool,
    pub(super) semantic_reexecution_supported: bool,
    pub(super) selection_uses_holdout: bool,
    pub(super) trading_authority: bool,
    pub(super) side_effects: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) gate_provenance: Option<GateProvenance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) gate_decisions_artifact: Option<ArtifactId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) gate_decisions_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) named_portfolio_evidence: Option<NamedPortfolioEvidence>,
}

/// All two-port portfolio paths use the same graph streams and external gate.
/// Even the independent allocation route evaluates the fixed AND gate.
pub(super) fn portfolio_revisions(
    request: &ResearchRequest,
) -> Result<CompositionRevisions, String> {
    let (primary, secondary, gate) = match request {
        ResearchRequest::PortfolioBacktest {
            primary_graph,
            secondary_graph,
            ..
        } => (primary_graph, secondary_graph, SeriesOp::And),
        ResearchRequest::JointGatePortfolioBacktest {
            primary_graph,
            secondary_graph,
            gate,
            ..
        } => (
            primary_graph,
            secondary_graph,
            match gate {
                JointBooleanGate::And => SeriesOp::And,
                JointBooleanGate::Or => SeriesOp::Or,
            },
        ),
        _ => return Err("PORTFOLIO_REQUEST_KIND_MISMATCH".into()),
    };
    Ok(CompositionRevisions::capture_with_operators(
        [&primary.graph, &secondary.graph],
        [gate],
    ))
}

fn require_portfolio_revisions(
    stored: Option<&CompositionRevisions>,
    request: &ResearchRequest,
) -> Result<(), String> {
    CompositionRevisions::require_exact(stored, &portfolio_revisions(request)?)
        .map_err(str::to_owned)
}

impl PortfolioRoot {
    pub(super) fn require_revisions(&self) -> Result<(), String> {
        require_portfolio_revisions(self.operation_revisions.as_ref(), &self.request)
    }

    pub(super) fn bad_root(&self) -> &'static str {
        match self.kind {
            PortfolioKind::PortfolioBacktest => "PORTFOLIO_RESULT_MANIFEST_INVALID",
            PortfolioKind::JointGatePortfolioBacktest => {
                "JOINT_GATE_PORTFOLIO_RESULT_MANIFEST_INVALID"
            }
        }
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        let bad = self.bad_root();
        let (primary, secondary) = match (&self.kind, &self.request) {
            (
                PortfolioKind::PortfolioBacktest,
                ResearchRequest::PortfolioBacktest {
                    primary, secondary, ..
                },
            ) => {
                self.request
                    .validate_portfolio_backtest()
                    .map_err(|_| bad)?;
                if self.schema != super::portfolio_backtest::ROOT_SCHEMA
                    || self.gate_provenance.is_some()
                    || self.gate_decisions_artifact.is_some()
                    || self.gate_decisions_count.is_some()
                {
                    return Err(bad.into());
                }
                (primary, secondary)
            }
            (
                PortfolioKind::JointGatePortfolioBacktest,
                ResearchRequest::JointGatePortfolioBacktest {
                    primary, secondary, ..
                },
            ) => {
                self.request
                    .validate_joint_gate_portfolio_backtest()
                    .map_err(|_| bad)?;
                if self.schema != super::portfolio_joint_gate::ROOT_SCHEMA
                    || self.named_portfolio_evidence.is_some()
                    || self.gate_decisions_artifact.is_none()
                    || self.gate_provenance.as_ref()
                        != Some(
                            &super::portfolio_joint_gate::provenance(&self.request)
                                .map_err(|_| bad)?,
                        )
                {
                    return Err(bad.into());
                }
                (primary, secondary)
            }
            _ => return Err(bad.into()),
        };
        if !port_matches(&self.primary, primary)
            || !port_matches(&self.secondary, secondary)
            || self.primary.economic_basis.quote_currency()
                != self.secondary.economic_basis.quote_currency()
            || primary.timeframe_ms == 0
            || self.data_mode != "counterfactual"
            || self.historical_publication_verified
            || !self.semantic_reexecution_supported
            || self.selection_uses_holdout
            || self.trading_authority
            || self.side_effects != "none"
            || !self.train_achieved_weights.valid()
            || !self.oos_achieved_weights.valid()
            || self.baselines.all_cash.train_return_fraction != 0.0
            || self.baselines.all_cash.oos_return_fraction != 0.0
        {
            return Err(bad.into());
        }
        let count = usize::try_from((primary.end_ms - primary.start_ms) / primary.timeframe_ms)
            .map_err(|_| bad)?;
        if !(1..=okx_research::portfolio_replay::MAX_PORTFOLIO_BARS).contains(&count)
            || self.warmup_bars == 0
            || self.warmup_bars >= self.split_index
            || self.split_index >= count
            || self
                .known_decisions
                .checked_add(self.unknown_decisions)
                .and_then(|n| n.checked_add(self.no_trade_decisions))
                != Some(count)
            || (self.kind == PortfolioKind::JointGatePortfolioBacktest
                && self.gate_decisions_count != Some(count))
            || !summary_valid(&self.train_summary)
            || !summary_valid(&self.oos_summary)
            || !summary_valid(&self.baselines.equal_weight_50_50_buy_and_hold.train)
            || !summary_valid(&self.baselines.equal_weight_50_50_buy_and_hold.oos)
        {
            return Err(bad.into());
        }
        Ok(())
    }
}

fn required_null<'de, D>(deserializer: D) -> Result<(), D::Error>
where
    D: Deserializer<'de>,
{
    <()>::deserialize(deserializer)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StressSummary {
    pub(super) id: String,
    pub(super) taker_fee_bps: f64,
    pub(super) slippage_bps: f64,
    pub(super) oos_summary: PortfolioReplaySummary,
    pub(super) oos_hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StressEvidence {
    pub(super) id: String,
    pub(super) result: PortfolioReplayResult,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CandidateSummary {
    pub(super) id: String,
    pub(super) train_net_pnl_exact: String,
    pub(super) train_max_drawdown_fraction: f64,
    pub(super) train_hash: String,
    pub(super) train_summary: PortfolioReplaySummary,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ValidationFoldSummary {
    pub(super) fold_index: usize,
    pub(super) train_start_index: usize,
    pub(super) train_end_index: usize,
    pub(super) oos_start_index: usize,
    pub(super) oos_end_index: usize,
    pub(super) candidates: Vec<CandidateSummary>,
    pub(super) selected_id: String,
    pub(super) selected_train_hash: String,
    pub(super) selected_oos_hash: String,
    pub(super) selected_train_summary: PortfolioReplaySummary,
    pub(super) selected_oos_summary: PortfolioReplaySummary,
    pub(super) buy_hold_oos_hash: String,
    pub(super) buy_hold_oos_summary: PortfolioReplaySummary,
    pub(super) cash_oos_return_fraction: f64,
    pub(super) stress: Vec<StressSummary>,
    pub(super) selection_basis: String,
    pub(super) selection_uses_holdout: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ValidationFoldEvidence {
    pub(super) fold_index: usize,
    pub(super) selected_id: String,
    pub(super) selected_train: PortfolioReplayResult,
    pub(super) selected_oos: PortfolioReplayResult,
    pub(super) buy_hold_oos: PortfolioReplayResult,
    pub(super) stress: Vec<StressEvidence>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ValidationSummary {
    pub(super) schema: String,
    pub(super) primary: PinnedPortEvidence,
    pub(super) secondary: PinnedPortEvidence,
    pub(super) quote_currency: String,
    pub(super) warmup_bars: usize,
    pub(super) folds: Vec<ValidationFoldSummary>,
    pub(super) fold_count: usize,
    pub(super) candidate_count: usize,
    pub(super) tested_candidate_count: usize,
    pub(super) positive_oos_folds: usize,
    pub(super) beat_buy_hold_folds: usize,
    pub(super) mode: String,
    pub(super) train_selection: String,
    pub(super) fold_capital: String,
    pub(super) statistical_significance: String,
    pub(super) historical_publication_verified: bool,
    pub(super) side_effects: String,
    pub(super) trading_authority: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TransferPeriodSummary {
    pub(super) index: usize,
    pub(super) primary: PinnedPortEvidence,
    pub(super) secondary: PinnedPortEvidence,
    pub(super) start_ms: u64,
    pub(super) end_ms: u64,
    pub(super) raw_bars: usize,
    pub(super) score_start_index: usize,
    pub(super) score_end_index: usize,
    pub(super) scored_bars: usize,
    pub(super) selected_id: String,
    pub(super) selected_hash: String,
    pub(super) selected_summary: PortfolioReplaySummary,
    pub(super) buy_hold_hash: String,
    pub(super) buy_hold_summary: PortfolioReplaySummary,
    pub(super) cash_return_fraction: f64,
    pub(super) stress: Vec<StressSummary>,
    pub(super) local_selection_performed: bool,
    pub(super) initial_capital_quote: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TransferPeriodEvidence {
    pub(super) index: usize,
    pub(super) selected_id: String,
    pub(super) selected: PortfolioReplayResult,
    pub(super) buy_hold: PortfolioReplayResult,
    pub(super) stress: Vec<StressEvidence>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TransferAnchor {
    pub(super) job_id: String,
    pub(super) result_id: ArtifactId,
    pub(super) last_fold_index: usize,
    pub(super) selected_id: String,
    pub(super) primary_weights: PortfolioSignalWeights,
    pub(super) secondary_weights: PortfolioSignalWeights,
    pub(super) anchor_dataset_end_ms: u64,
    pub(super) selection_basis: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TransferSummary {
    pub(super) schema: String,
    pub(super) quote_currency: String,
    pub(super) target_count: usize,
    pub(super) targets: Vec<TransferPeriodSummary>,
    pub(super) positive_target_periods: usize,
    pub(super) beat_buy_hold_target_periods: usize,
    pub(super) selection: String,
    pub(super) target_selection_performed: bool,
    pub(super) target_period_capital: String,
    #[serde(deserialize_with = "required_null")]
    pub(super) compounded_nav: (),
    pub(super) pooled_statistical_significance: bool,
    pub(super) target_durations: String,
    pub(super) historical_publication_verified: bool,
    pub(super) trading_authority: bool,
    pub(super) side_effects: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ValidationRoot {
    pub(super) kind: String,
    pub(super) schema: String,
    #[serde(deserialize_with = "required_option")]
    pub(super) producer: Option<Producer>,
    pub(super) request: ResearchRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) operation_revisions: Option<CompositionRevisions>,
    pub(super) primary: PinnedPortEvidence,
    pub(super) secondary: PinnedPortEvidence,
    pub(super) computed: ValidationSummary,
    pub(super) fold_artifacts: Vec<ArtifactId>,
    pub(super) data_mode: String,
    pub(super) historical_publication_verified: bool,
    pub(super) semantic_reexecution_supported: bool,
    pub(super) trading_authority: bool,
    pub(super) side_effects: String,
}

fn port_matches(actual: &PinnedPortEvidence, expected: &JointPinnedPort) -> bool {
    actual.instrument == expected.instrument
        && actual.timeframe_ms == expected.timeframe_ms
        && actual.start_ms == expected.start_ms
        && actual.end_ms == expected.end_ms
        && actual.dataset_artifact.as_str() == expected.artifact_id
        && actual.economic_basis.product() == "spot"
        && actual
            .economic_basis
            .validate_experiment(&actual.instrument)
            .is_ok()
}

impl ValidationRoot {
    pub(super) fn require_revisions(&self) -> Result<(), String> {
        require_portfolio_revisions(self.operation_revisions.as_ref(), &self.request)
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        use okx_research_protocol::analytics::PortfolioValidationSpec;
        use okx_strategy_core::portfolio_validation::expanding_portfolio_folds;
        let bad = "PORTFOLIO_VALIDATION_RESULT_MANIFEST_INVALID";
        self.request
            .validate_portfolio_backtest()
            .map_err(|_| bad)?;
        let ResearchRequest::PortfolioBacktest {
            primary,
            secondary,
            validation:
                Some(PortfolioValidationSpec::ExpandingWalkForward {
                    train_fraction_bps,
                    folds,
                    candidates,
                }),
            costs,
            ..
        } = &self.request
        else {
            return Err(bad.into());
        };
        let computed = &self.computed;
        if self.kind != "portfolio_validation"
            || self.schema != super::portfolio_validation::ROOT_SCHEMA
            || self.data_mode != "counterfactual"
            || self.historical_publication_verified
            || !self.semantic_reexecution_supported
            || self.trading_authority
            || self.side_effects != "none"
            || self.primary != computed.primary
            || self.secondary != computed.secondary
            || !port_matches(&self.primary, primary)
            || !port_matches(&self.secondary, secondary)
            || computed.schema != "okx.research.spot-portfolio-validation-computed/v1"
            || computed.mode != "expanding_walk_forward"
            || computed.train_selection != "prefix_only"
            || computed.fold_capital != "independent_10000_quote_each"
            || computed.statistical_significance != "not_evaluated"
            || computed.historical_publication_verified
            || computed.trading_authority
            || computed.side_effects != "none"
            || computed.quote_currency != self.primary.economic_basis.quote_currency()
            || computed.quote_currency != self.secondary.economic_basis.quote_currency()
            || computed.fold_count != usize::from(*folds)
            || computed.folds.len() != computed.fold_count
            || self.fold_artifacts.len() != computed.fold_count
            || computed.candidate_count != candidates.len() + 1
            || computed.tested_candidate_count != computed.candidate_count
            || computed.positive_oos_folds > computed.fold_count
            || computed.beat_buy_hold_folds > computed.fold_count
        {
            return Err(bad.into());
        }
        let count = usize::try_from((primary.end_ms - primary.start_ms) / primary.timeframe_ms)
            .map_err(|_| bad)?;
        let plan =
            expanding_portfolio_folds(count, *train_fraction_bps, *folds).map_err(|_| bad)?;
        for (index, (fold, planned)) in computed.folds.iter().zip(plan).enumerate() {
            if fold.fold_index != index
                || fold.train_start_index != computed.warmup_bars
                || fold.train_end_index != planned.train_end_index
                || fold.oos_start_index != planned.oos_start_index
                || fold.oos_end_index != planned.oos_end_index
                || fold.train_end_index.saturating_sub(fold.train_start_index) < 60
                || fold.candidates.len() != computed.candidate_count
                || fold.cash_oos_return_fraction != 0.0
                || fold.selection_basis != "train_net_pnl_desc_drawdown_asc_id_asc"
                || fold.selection_uses_holdout
                || !fold_valid(fold, candidates, costs.taker_fee_bps, costs.slippage_bps)
                || self.fold_artifacts[..index].contains(&self.fold_artifacts[index])
            {
                return Err(bad.into());
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TransferRoot {
    pub(super) kind: String,
    pub(super) schema: String,
    #[serde(deserialize_with = "required_option")]
    pub(super) producer: Option<Producer>,
    pub(super) request: ResearchRequest,
    pub(super) anchor: TransferAnchor,
    pub(super) computed: TransferSummary,
    pub(super) target_artifacts: Vec<ArtifactId>,
    pub(super) data_mode: String,
    pub(super) historical_publication_verified: bool,
    pub(super) semantic_reexecution_supported: bool,
    pub(super) trading_authority: bool,
    pub(super) side_effects: String,
}

impl TransferRoot {
    pub(super) fn validate(&self) -> Result<(), String> {
        let bad = "PORTFOLIO_ANCHOR_TRANSFER_RESULT_MANIFEST_INVALID";
        self.request
            .validate_portfolio_anchor_transfer()
            .map_err(|_| bad)?;
        let ResearchRequest::PortfolioAnchorTransfer {
            anchor, targets, ..
        } = &self.request
        else {
            return Err(bad.into());
        };
        let computed = &self.computed;
        if self.kind != "portfolio_anchor_transfer"
            || self.schema != super::portfolio_anchor_transfer::ROOT_SCHEMA
            || self.data_mode != "counterfactual"
            || self.historical_publication_verified
            || !self.semantic_reexecution_supported
            || self.trading_authority
            || self.side_effects != "none"
            || self.anchor.job_id != anchor.job_id
            || self.anchor.result_id.as_str() != anchor.result_id
            || self.anchor.selection_basis != "last_fold_train_only"
            || self.anchor.last_fold_index >= 4
            || self.anchor.selected_id.is_empty()
            || self.anchor.selected_id.len() > 32
            || computed.schema != "okx.research.spot-portfolio-anchor-transfer-computed/v1"
            || computed.selection != "frozen_last_anchor_train_winner"
            || computed.target_selection_performed
            || computed.target_period_capital != "independent_10000_quote_each"
            || computed.pooled_statistical_significance
            || computed.target_durations != "reported_individually_not_normalized"
            || computed.historical_publication_verified
            || computed.trading_authority
            || computed.side_effects != "none"
            || computed.target_count != targets.len()
            || computed.targets.len() != targets.len()
            || self.target_artifacts.len() != targets.len()
            || computed.positive_target_periods > targets.len()
            || computed.beat_buy_hold_target_periods > targets.len()
        {
            return Err(bad.into());
        }
        let mut previous_end = self.anchor.anchor_dataset_end_ms;
        for (index, (period, target)) in computed.targets.iter().zip(targets).enumerate() {
            if period.index != index
                || !port_matches(&period.primary, &target.primary)
                || !port_matches(&period.secondary, &target.secondary)
                || period.primary.economic_basis.quote_currency() != computed.quote_currency
                || period.secondary.economic_basis.quote_currency() != computed.quote_currency
                || period.start_ms != target.primary.start_ms
                || period.end_ms != target.primary.end_ms
                || period.start_ms < previous_end
                || period.selected_id != self.anchor.selected_id
                || period.local_selection_performed
                || period.initial_capital_quote != "10000"
                || period.cash_return_fraction != 0.0
                || period.score_start_index == 0
                || period.score_end_index != period.raw_bars
                || period.raw_bars > okx_research::portfolio_replay::MAX_PORTFOLIO_BARS
                || period.score_end_index.checked_sub(period.score_start_index)
                    != Some(period.scored_bars)
                || period.scored_bars < 30
                || !summary_valid(&period.selected_summary)
                || !summary_valid(&period.buy_hold_summary)
                || !valid_hash(&period.selected_hash)
                || !valid_hash(&period.buy_hold_hash)
                || !stress_summaries_valid(&period.stress)
                || self.target_artifacts[..index].contains(&self.target_artifacts[index])
            {
                return Err(bad.into());
            }
            previous_end = period.end_ms;
        }
        Ok(())
    }
}

const MAX_PORTFOLIO_LEAF_BYTES: u64 = 64 * 1024 * 1024;

/// Multi-ledger leaves contain five or six complete replay windows. Keep
/// their verified byte budget separate from the 8-MiB root manifest limit.
pub(super) fn read_portfolio_leaf<T: serde::de::DeserializeOwned>(
    store: &okx_research::ResearchArtifactStore,
    id: &ArtifactId,
) -> Result<T, String> {
    let bytes = store
        .read_evidence_bounded(id, MAX_PORTFOLIO_LEAF_BYTES)
        .map_err(|error| match error {
            okx_research::ResearchError::ArtifactReadLimit => "RESULT_MANIFEST_TOO_LARGE".into(),
            _ => "ARTIFACT_CORRUPT".to_owned(),
        })?;
    serde_json::from_slice(&bytes).map_err(|_| "ARTIFACT_CORRUPT".into())
}

pub(super) fn replay_matches(
    replay: &PortfolioReplayResult,
    summary: &PortfolioReplaySummary,
    hash: &str,
    start: usize,
    end: usize,
) -> bool {
    replay.code_version == okx_research::portfolio_replay::PORTFOLIO_REPLAY_VERSION
        && replay.score_start == start
        && replay.score_end == end
        && &replay.summary == summary
        && replay.hash == hash
        && ResearchSha256Ref::new(replay.hash.clone()).is_ok()
        && end.checked_sub(start).is_some_and(|count| {
            count > 0
                && count <= okx_research::portfolio_replay::MAX_PORTFOLIO_BARS
                && replay.equity.len() == count
                && replay.trades.len() <= count.saturating_mul(2)
        })
        && replay.trades.len() == summary.trades
}

pub(super) const STRESS_IDS: [&str; 3] = ["fee_plus_5", "slip_plus_5", "joint_plus_10"];

pub(super) fn stress_matches(
    actual: &[StressEvidence],
    expected: &[StressSummary],
    start: usize,
    end: usize,
) -> bool {
    actual.len() == STRESS_IDS.len()
        && expected.len() == STRESS_IDS.len()
        && actual
            .iter()
            .zip(expected)
            .zip(STRESS_IDS)
            .all(|((actual, expected), id)| {
                actual.id == id
                    && expected.id == id
                    && replay_matches(
                        &actual.result,
                        &expected.oos_summary,
                        &expected.oos_hash,
                        start,
                        end,
                    )
            })
}

fn valid_hash(hash: &str) -> bool {
    ResearchSha256Ref::new(hash.to_owned()).is_ok()
}

/// The cheap readback must reject impossible exact accounting, without
/// pretending to have verified the source-dependent replay hash.
fn summary_valid(summary: &PortfolioReplaySummary) -> bool {
    use rust_decimal::Decimal;
    let parse = |value: &str| value.parse::<Decimal>().ok();
    let (Some(initial), Some(nav), Some(pnl)) = (
        parse(&summary.initial_nav_exact),
        parse(&summary.final_nav_exact),
        parse(&summary.net_pnl_exact),
    ) else {
        return false;
    };
    initial == Decimal::from(10_000)
        && nav >= Decimal::ZERO
        && nav.checked_sub(initial) == Some(pnl)
        && [
            &summary.final_cash_exact,
            &summary.final_primary_base_exact,
            &summary.final_secondary_base_exact,
            &summary.fees_exact,
            &summary.turnover_exact,
        ]
        .iter()
        .all(|value| parse(value).is_some_and(|number| number >= Decimal::ZERO))
        && summary.return_fraction.is_finite()
        && (0.0..=1.0).contains(&summary.max_drawdown_fraction)
}

fn stress_summaries_valid(stress: &[StressSummary]) -> bool {
    stress.len() == STRESS_IDS.len()
        && stress.iter().zip(STRESS_IDS).all(|(scenario, id)| {
            scenario.id == id
                && scenario.taker_fee_bps.is_finite()
                && scenario.slippage_bps.is_finite()
                && scenario.taker_fee_bps >= 0.0
                && scenario.slippage_bps >= 0.0
                && valid_hash(&scenario.oos_hash)
                && summary_valid(&scenario.oos_summary)
        })
}

fn fold_valid(
    fold: &ValidationFoldSummary,
    candidates: &[okx_research_protocol::analytics::PortfolioWeightCandidate],
    taker: f64,
    slippage: f64,
) -> bool {
    use okx_strategy_core::portfolio_validation::{
        PortfolioCandidateScore, selected_portfolio_index,
    };
    let expected_ids =
        std::iter::once("base").chain(candidates.iter().map(|candidate| candidate.id.as_str()));
    if !fold
        .candidates
        .iter()
        .zip(expected_ids)
        .all(|(candidate, id)| {
            candidate.id == id
                && candidate.train_net_pnl_exact == candidate.train_summary.net_pnl_exact
                && candidate.train_max_drawdown_fraction
                    == candidate.train_summary.max_drawdown_fraction
                && valid_hash(&candidate.train_hash)
                && summary_valid(&candidate.train_summary)
        })
        || !stress_summaries_valid(&fold.stress)
        || !fold
            .stress
            .iter()
            .zip([
                (taker + 5.0, slippage),
                (taker, slippage + 5.0),
                (taker + 10.0, slippage + 10.0),
            ])
            .all(|(scenario, (fee, slip))| {
                scenario.taker_fee_bps == fee && scenario.slippage_bps == slip
            })
        || !summary_valid(&fold.selected_oos_summary)
        || !summary_valid(&fold.buy_hold_oos_summary)
        || !valid_hash(&fold.selected_oos_hash)
        || !valid_hash(&fold.buy_hold_oos_hash)
    {
        return false;
    }
    let ranking = fold
        .candidates
        .iter()
        .map(|candidate| PortfolioCandidateScore {
            id: &candidate.id,
            train_pnl_exact: &candidate.train_net_pnl_exact,
            train_max_drawdown_fraction: candidate.train_max_drawdown_fraction,
        })
        .collect::<Vec<_>>();
    selected_portfolio_index(&ranking).is_ok_and(|index| {
        let winner = &fold.candidates[index];
        winner.id == fold.selected_id
            && winner.train_hash == fold.selected_train_hash
            && winner.train_summary == fold.selected_train_summary
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use okx_research::{
        ResearchArtifactStore,
        portfolio_replay::{
            MAX_PORTFOLIO_BARS, PORTFOLIO_REPLAY_VERSION, PortfolioReplayEquity,
            PortfolioReplayTrade, PortfolioTradeSide,
        },
    };

    #[test]
    fn maximum_portfolio_transfer_leaf_fits_bounded_native_read() {
        // Deliberately adversarial serialized-size envelope, not a financial
        // oracle. Every window has the maximum native grid, two fills per
        // scored bar and long exact monetary strings. A real admitted
        // validation fold has fewer total rows than these five full windows.
        let count = MAX_PORTFOLIO_BARS - 1;
        let exact = "0.1234567890123456789012345678".to_owned();
        let hash = format!("sha256:{}", "a".repeat(64));
        let summary = PortfolioReplaySummary {
            initial_nav_exact: "10000".into(),
            final_cash_exact: exact.clone(),
            final_primary_base_exact: exact.clone(),
            final_secondary_base_exact: exact.clone(),
            final_nav_exact: "10000".into(),
            net_pnl_exact: "0".into(),
            fees_exact: exact.clone(),
            turnover_exact: exact.clone(),
            return_fraction: 0.0,
            max_drawdown_fraction: 0.5,
            trades: count * 2,
            rebalances: count,
            unknown_decisions: 0,
            no_trade_decisions: 0,
            below_min_notional: 0,
            cash_limited_buys: 0,
        };
        let equity = PortfolioReplayEquity {
            time_ms: 9_000_000_000_000_000_000,
            cash_exact: exact.clone(),
            primary_base_exact: exact.clone(),
            secondary_base_exact: exact.clone(),
            nav_exact: exact.clone(),
            drawdown_fraction: 0.12345678901234567,
        };
        let trade = PortfolioReplayTrade {
            time_ms: equity.time_ms,
            asset_index: 0,
            side: PortfolioTradeSide::Buy,
            quantity_exact: exact.clone(),
            execution_price_exact: exact.clone(),
            notional_exact: exact.clone(),
            fee_exact: exact,
            reason: "changed_target_next_open".into(),
        };
        let replay = PortfolioReplayResult {
            code_version: PORTFOLIO_REPLAY_VERSION.into(),
            score_start: 1,
            score_end: MAX_PORTFOLIO_BARS,
            summary,
            equity: vec![equity; count],
            trades: vec![trade; count * 2],
            hash,
        };
        let leaf = TransferPeriodEvidence {
            index: 0,
            selected_id: "base".into(),
            selected: replay.clone(),
            buy_hold: replay.clone(),
            stress: STRESS_IDS
                .iter()
                .map(|id| StressEvidence {
                    id: (*id).into(),
                    result: replay.clone(),
                })
                .collect(),
        };
        let encoded = serde_json::to_vec(&leaf).unwrap();
        let bytes = encoded.len() as u64;
        assert!(bytes > 8 * 1024 * 1024);
        assert!(bytes <= MAX_PORTFOLIO_LEAF_BYTES);
        drop(encoded);
        let temp = tempfile::tempdir().unwrap();
        let store = ResearchArtifactStore::at(temp.path());
        let id = ArtifactId::try_from(store.publish_evidence(&leaf).unwrap().0).unwrap();
        drop(leaf);
        drop(replay);
        let decoded: TransferPeriodEvidence = read_portfolio_leaf(&store, &id).unwrap();
        assert_eq!(decoded.selected.equity.len(), count);
        assert_eq!(decoded.selected.trades.len(), count * 2);
        assert_eq!(decoded.stress.len(), 3);
        assert!(decoded.stress.iter().all(|scenario| {
            scenario.result.equity.len() == count && scenario.result.trades.len() == count * 2
        }));
        println!("portfolio maximum-size envelope: {bytes} verified artifact bytes");
    }
}
