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

impl PortfolioRoot {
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
        let bound = |actual: &PinnedPortEvidence, expected: &JointPinnedPort| {
            actual.instrument == expected.instrument
                && actual.timeframe_ms == expected.timeframe_ms
                && actual.start_ms == expected.start_ms
                && actual.end_ms == expected.end_ms
                && actual.dataset_artifact.as_str() == expected.artifact_id
        };
        if !bound(&self.primary, primary)
            || !bound(&self.secondary, secondary)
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
