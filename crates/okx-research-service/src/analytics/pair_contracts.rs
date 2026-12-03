//! Research-owned immutable paired-return evidence. The Strategy Core remains
//! the numerical owner; these DTOs are used for both publication and readback.
use super::{joint_contracts::JointGap, pair_sources::PinnedPortEvidence};
use okx_research::ArtifactId;
use okx_research_protocol::analytics::PairResidualModel;
use okx_strategy_core::{
    joint_series::PairResidualGap,
    pair_models::{
        TrainPrefixOlsApplicabilityStatus, TrainPrefixOlsFitIssue, TrainPrefixOlsRowGap,
    },
};
use serde::{Deserialize, Deserializer, Serialize};

fn required_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(deserializer)
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum HoldoutSegment {
    Holdout,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum FitIssue {
    #[serde(rename = "PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS")]
    InsufficientTrainPairs,
    #[serde(rename = "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE")]
    DegenerateSecondaryVariance,
}

impl From<TrainPrefixOlsFitIssue> for FitIssue {
    fn from(issue: TrainPrefixOlsFitIssue) -> Self {
        match issue {
            TrainPrefixOlsFitIssue::InsufficientTrainPairs => Self::InsufficientTrainPairs,
            TrainPrefixOlsFitIssue::DegenerateSecondaryVariance => {
                Self::DegenerateSecondaryVariance
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum FitStatus {
    Fitted,
    Unavailable,
}

impl FitStatus {
    pub(super) fn from_issue(issue: Option<FitIssue>) -> Self {
        if issue.is_some() {
            Self::Unavailable
        } else {
            Self::Fitted
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum HoldoutStatus {
    Available,
    ModelUnavailable,
    InsufficientHoldoutPairs,
    DegenerateBaseline,
}

impl From<TrainPrefixOlsApplicabilityStatus> for HoldoutStatus {
    fn from(status: TrainPrefixOlsApplicabilityStatus) -> Self {
        match status {
            TrainPrefixOlsApplicabilityStatus::Available => Self::Available,
            TrainPrefixOlsApplicabilityStatus::ModelUnavailable => Self::ModelUnavailable,
            TrainPrefixOlsApplicabilityStatus::InsufficientHoldoutPairs => {
                Self::InsufficientHoldoutPairs
            }
            TrainPrefixOlsApplicabilityStatus::DegenerateBaseline => Self::DegenerateBaseline,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum RowGap {
    #[serde(rename = "PAIR_RESIDUAL_FIRST_BAR")]
    FirstBar,
    #[serde(rename = "PAIR_RESIDUAL_PREVIOUS_SOURCE_UNAVAILABLE")]
    PreviousSourceUnavailable,
    #[serde(rename = "PAIR_RESIDUAL_CURRENT_SOURCE_UNAVAILABLE")]
    CurrentSourceUnavailable,
    #[serde(rename = "PAIR_RESIDUAL_INSUFFICIENT_TRAIN_PAIRS")]
    InsufficientTrainPairs,
    #[serde(rename = "PAIR_RESIDUAL_SECONDARY_VARIANCE_DEGENERATE")]
    DegenerateSecondaryVariance,
}

impl RowGap {
    pub(super) fn fit_issue(self) -> Option<FitIssue> {
        match self {
            Self::InsufficientTrainPairs => Some(FitIssue::InsufficientTrainPairs),
            Self::DegenerateSecondaryVariance => Some(FitIssue::DegenerateSecondaryVariance),
            Self::FirstBar | Self::PreviousSourceUnavailable | Self::CurrentSourceUnavailable => {
                None
            }
        }
    }
}

impl From<PairResidualGap> for RowGap {
    fn from(gap: PairResidualGap) -> Self {
        match gap {
            PairResidualGap::FirstBar => Self::FirstBar,
            PairResidualGap::PreviousSecondary(_) => Self::PreviousSourceUnavailable,
            PairResidualGap::CurrentSecondary(_) => Self::CurrentSourceUnavailable,
        }
    }
}

impl TryFrom<TrainPrefixOlsRowGap> for RowGap {
    type Error = &'static str;

    fn try_from(gap: TrainPrefixOlsRowGap) -> Result<Self, Self::Error> {
        match gap {
            TrainPrefixOlsRowGap::Source(PairResidualGap::PreviousSecondary(_)) => {
                Ok(Self::PreviousSourceUnavailable)
            }
            TrainPrefixOlsRowGap::Source(PairResidualGap::CurrentSecondary(_)) => {
                Ok(Self::CurrentSourceUnavailable)
            }
            TrainPrefixOlsRowGap::FitUnavailable(
                TrainPrefixOlsFitIssue::InsufficientTrainPairs,
            ) => Ok(Self::InsufficientTrainPairs),
            TrainPrefixOlsRowGap::FitUnavailable(
                TrainPrefixOlsFitIssue::DegenerateSecondaryVariance,
            ) => Ok(Self::DegenerateSecondaryVariance),
            _ => Err("PAIR_HOLDOUT_GAP_INVALID"),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FoldApplicability {
    #[serde(deserialize_with = "required_option")]
    pub(super) train_r_squared: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) train_mean_primary_return: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) holdout_baseline_rms: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) holdout_model_rms: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) holdout_r_squared_vs_train_mean: Option<f64>,
    pub(super) holdout_scored_pairs: usize,
    pub(super) holdout_status: HoldoutStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) stationarity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) price_cointegration: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) trading_profitability: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FoldEvidence {
    pub(super) fold_index: u8,
    pub(super) train_end_index: usize,
    pub(super) holdout_start_index: usize,
    pub(super) holdout_end_index: usize,
    pub(super) train_valid_pairs: usize,
    pub(super) holdout_paired_returns: usize,
    pub(super) holdout_unavailable_returns: usize,
    #[serde(deserialize_with = "required_option")]
    pub(super) mean_residual: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) rms_residual: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) max_abs_residual: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) fitted_alpha: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) fitted_beta: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) fit_issue: Option<FitIssue>,
    pub(super) fit_status: FitStatus,
    pub(super) sample_rows: usize,
    pub(super) applicability: FoldApplicability,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FoldSample {
    pub(super) fold_index: u8,
    pub(super) source_index: usize,
    pub(super) segment: HoldoutSegment,
    pub(super) decision_closed_ms: u64,
    #[serde(deserialize_with = "required_option")]
    pub(super) primary_return: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) secondary_return: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) residual_return: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) unavailable_reason: Option<RowGap>,
    #[serde(deserialize_with = "required_option")]
    pub(super) secondary_source_gap: Option<JointGap>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WalkForwardSummary {
    pub(super) semantics: String,
    pub(super) quality: String,
    pub(super) availability_proven: bool,
    pub(super) forecast_verified: bool,
    pub(super) stationarity: String,
    pub(super) price_cointegration: String,
    pub(super) trading_profitability: String,
    pub(super) total_decisions: usize,
    pub(super) total_bars: usize,
    pub(super) exact_closed_observations: usize,
    pub(super) missing_no_completed: usize,
    pub(super) missing_no_exact: usize,
    pub(super) missing_value: usize,
    pub(super) stale: usize,
    #[serde(deserialize_with = "required_option")]
    pub(super) first_unavailable_source_ms: Option<u64>,
    pub(super) train_fraction_bps: u16,
    pub(super) initial_split_index: usize,
    pub(super) fold_count: u8,
    pub(super) holdout_paired_returns: usize,
    pub(super) holdout_unavailable_returns: usize,
    pub(super) available_folds: usize,
    pub(super) negative_skill_folds: usize,
    #[serde(deserialize_with = "required_option")]
    pub(super) min_oos_r_squared: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) max_oos_r_squared: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) oos_r_squared_spread: Option<f64>,
    pub(super) primary_return_unit: String,
    pub(super) secondary_return_unit: String,
    pub(super) residual_unit: String,
    pub(super) alpha_unit: String,
    pub(super) beta_unit: String,
    #[serde(deserialize_with = "required_null")]
    pub(super) strategy_signal: (),
    #[serde(deserialize_with = "required_null")]
    pub(super) position_model: (),
    #[serde(deserialize_with = "required_null")]
    pub(super) trade_count: (),
    #[serde(deserialize_with = "required_null")]
    pub(super) portfolio_pnl: (),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WalkForwardRoot {
    pub(super) kind: String,
    pub(super) schema: String,
    pub(super) code_version: String,
    pub(super) quality: String,
    pub(super) data_mode: String,
    pub(super) join: String,
    pub(super) model: PairResidualModel,
    pub(super) summary: WalkForwardSummary,
    pub(super) folds: Vec<FoldEvidence>,
    pub(super) source_proof: String,
    pub(super) publication_time_verified: bool,
    pub(super) semantic_reexecution_verified: bool,
    pub(super) primary: PinnedPortEvidence,
    pub(super) secondary: PinnedPortEvidence,
    pub(super) row_pages: [ArtifactId; 1],
    pub(super) total_rows: usize,
    pub(super) sample_rows: usize,
    pub(super) sample_scope: String,
    pub(super) side_effects: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SensitivityCaseReference {
    pub(super) train_fraction_bps: u16,
    pub(super) folds: u8,
    pub(super) result_artifact: ArtifactId,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SensitivitySummary {
    pub(super) semantics: String,
    pub(super) configurations: usize,
    pub(super) comparability: String,
    pub(super) selection: String,
    pub(super) forecast_verified: bool,
    pub(super) stationarity: String,
    pub(super) price_cointegration: String,
    pub(super) trading_profitability: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SensitivityRoot {
    pub(super) kind: String,
    pub(super) schema: String,
    pub(super) code_version: String,
    pub(super) quality: String,
    pub(super) data_mode: String,
    pub(super) join: String,
    pub(super) model: PairResidualModel,
    pub(super) summary: SensitivitySummary,
    pub(super) cases: Vec<SensitivityCaseReference>,
    pub(super) source_proof: String,
    pub(super) publication_time_verified: bool,
    pub(super) semantic_reexecution_verified: bool,
    pub(super) primary: PinnedPortEvidence,
    pub(super) secondary: PinnedPortEvidence,
    pub(super) sample_scope: String,
    pub(super) side_effects: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LaggedSample {
    pub(super) source_index: usize,
    pub(super) segment: HoldoutSegment,
    pub(super) decision_closed_ms: u64,
    pub(super) predictor_closed_ms: u64,
    #[serde(deserialize_with = "required_option")]
    pub(super) primary_return: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) lagged_secondary_return: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) residual_return: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) unavailable_reason: Option<RowGap>,
    #[serde(deserialize_with = "required_option")]
    pub(super) secondary_source_gap: Option<JointGap>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LaggedPredictorCoverage {
    pub(super) total_target_bars: usize,
    pub(super) warmup_bars: usize,
    pub(super) matched_predictors: usize,
    pub(super) unavailable_predictors: usize,
    #[serde(deserialize_with = "required_option")]
    pub(super) first_unavailable_target_ms: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LaggedSummary {
    pub(super) semantics: String,
    pub(super) availability_basis: String,
    pub(super) forecast_structure_causal: bool,
    pub(super) historical_publication_verified: bool,
    pub(super) live_forecast_verified: bool,
    pub(super) stationarity: String,
    pub(super) price_cointegration: String,
    pub(super) trading_profitability: String,
    pub(super) train_fraction_bps: u16,
    pub(super) predictor_lag_bars: u8,
    pub(super) split_index: usize,
    pub(super) split_closed_ms: u64,
    pub(super) total_decisions: usize,
    pub(super) raw_source_exact_closed_observations: usize,
    pub(super) predictor_coverage: LaggedPredictorCoverage,
    pub(super) train_valid_pairs: usize,
    pub(super) holdout_decisions: usize,
    pub(super) holdout_paired_returns: usize,
    pub(super) holdout_unavailable_returns: usize,
    #[serde(deserialize_with = "required_option")]
    pub(super) mean_residual: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) rms_residual: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) max_abs_residual: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) fitted_alpha: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) fitted_beta: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) fit_issue: Option<FitIssue>,
    pub(super) fit_status: FitStatus,
    pub(super) applicability: FoldApplicability,
    pub(super) primary_return_unit: String,
    pub(super) lagged_secondary_return_unit: String,
    pub(super) residual_unit: String,
    pub(super) alpha_unit: String,
    pub(super) beta_unit: String,
    #[serde(deserialize_with = "required_null")]
    pub(super) strategy_signal: (),
    #[serde(deserialize_with = "required_null")]
    pub(super) position_model: (),
    #[serde(deserialize_with = "required_null")]
    pub(super) trade_count: (),
    #[serde(deserialize_with = "required_null")]
    pub(super) portfolio_pnl: (),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LaggedRoot {
    pub(super) kind: String,
    pub(super) schema: String,
    pub(super) code_version: String,
    pub(super) quality: String,
    pub(super) data_mode: String,
    pub(super) join: String,
    pub(super) model: PairResidualModel,
    pub(super) summary: LaggedSummary,
    pub(super) source_proof: String,
    pub(super) publication_time_verified: bool,
    pub(super) semantic_reexecution_verified: bool,
    pub(super) primary: PinnedPortEvidence,
    pub(super) secondary: PinnedPortEvidence,
    pub(super) row_pages: [ArtifactId; 1],
    pub(super) sample_rows: usize,
    pub(super) total_rows: usize,
    pub(super) holdout_rows: usize,
    pub(super) sample_scope: String,
    pub(super) side_effects: String,
}

fn finite(value: Option<f64>) -> bool {
    value.is_none_or(f64::is_finite)
}

fn nonnegative(value: Option<f64>) -> bool {
    value.is_none_or(|n| n.is_finite() && n >= 0.0)
}

impl FoldApplicability {
    pub(super) fn valid_for(&self, paired: usize, rms: Option<f64>, fit_available: bool) -> bool {
        let a = self;
        let scored = a.holdout_scored_pairs;
        if ![
            a.train_r_squared,
            a.train_mean_primary_return,
            a.holdout_r_squared_vs_train_mean,
        ]
        .into_iter()
        .all(finite)
            || ![a.holdout_baseline_rms, a.holdout_model_rms]
                .into_iter()
                .all(nonnegative)
            || paired != scored
            || rms != a.holdout_model_rms
            || fit_available != a.train_mean_primary_return.is_some()
            || (!fit_available && a.train_r_squared.is_some())
            || a.train_r_squared
                .is_some_and(|n| !(0.0..=1.0 + 1e-9).contains(&n))
            || (scored == 0 && (a.holdout_baseline_rms.is_some() || a.holdout_model_rms.is_some()))
            || (scored > 0 && (a.holdout_baseline_rms.is_none() || a.holdout_model_rms.is_none()))
        {
            return false;
        }
        match a.holdout_status {
            HoldoutStatus::Available => {
                let baseline = a.holdout_baseline_rms.unwrap_or(0.0);
                let model = a.holdout_model_rms.unwrap_or(0.0);
                let expected = 1.0 - (model / baseline).powi(2);
                fit_available
                    && scored >= okx_strategy_core::pair_models::MIN_HOLDOUT_APPLICABILITY_PAIRS
                    && baseline > 1e-12
                    && a.holdout_r_squared_vs_train_mean.is_some_and(|actual| {
                        actual.is_finite()
                            && actual <= 1.0 + 1e-9
                            && expected.is_finite()
                            && (actual - expected).abs() <= 1e-8 * (1.0 + expected.abs())
                    })
            }
            HoldoutStatus::InsufficientHoldoutPairs => {
                fit_available
                    && scored < okx_strategy_core::pair_models::MIN_HOLDOUT_APPLICABILITY_PAIRS
                    && a.holdout_r_squared_vs_train_mean.is_none()
            }
            HoldoutStatus::DegenerateBaseline => {
                fit_available
                    && scored >= okx_strategy_core::pair_models::MIN_HOLDOUT_APPLICABILITY_PAIRS
                    && a.holdout_baseline_rms.is_some_and(|n| n <= 1e-12)
                    && a.holdout_r_squared_vs_train_mean.is_none()
            }
            HoldoutStatus::ModelUnavailable => {
                !fit_available && scored == 0 && a.holdout_r_squared_vs_train_mean.is_none()
            }
        }
    }
    pub(super) fn claims_absent(&self) -> bool {
        self.stationarity.is_none()
            && self.price_cointegration.is_none()
            && self.trading_profitability.is_none()
    }

    pub(super) fn residual_claims_valid(&self) -> bool {
        self.stationarity.as_deref() == Some("not_tested")
            && self.price_cointegration.as_deref() == Some("not_applicable_to_return_ols")
            && self.trading_profitability.as_deref() == Some("not_tested")
    }
}

fn required_null<'de, D>(deserializer: D) -> Result<(), D::Error>
where
    D: Deserializer<'de>,
{
    <()>::deserialize(deserializer)
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FixedResidualSummary {
    pub(super) semantics: String,
    pub(super) quality: String,
    pub(super) availability_proven: bool,
    pub(super) total_decisions: usize,
    pub(super) exact_closed_observations: usize,
    pub(super) missing_no_completed: usize,
    pub(super) missing_no_exact: usize,
    pub(super) missing_value: usize,
    pub(super) stale: usize,
    #[serde(deserialize_with = "required_option")]
    pub(super) first_unavailable_source_ms: Option<u64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) first_unavailable_residual_ms: Option<u64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) first_source_unavailable_residual_ms: Option<u64>,
    pub(super) missing_first_bar: usize,
    pub(super) missing_previous_secondary: usize,
    pub(super) missing_current_secondary: usize,
    pub(super) paired_returns: usize,
    pub(super) unavailable_returns: usize,
    #[serde(deserialize_with = "required_option")]
    pub(super) mean_residual: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) rms_residual: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) max_abs_residual: Option<f64>,
    pub(super) beta: f64,
    pub(super) beta_origin: String,
    pub(super) primary_return_unit: String,
    pub(super) secondary_return_unit: String,
    pub(super) residual_unit: String,
    pub(super) beta_unit: String,
    #[serde(deserialize_with = "required_null")]
    pub(super) strategy_signal: (),
    #[serde(deserialize_with = "required_null")]
    pub(super) position_model: (),
    #[serde(deserialize_with = "required_null")]
    pub(super) trade_count: (),
    #[serde(deserialize_with = "required_null")]
    pub(super) portfolio_pnl: (),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TrainResidualSummary {
    pub(super) semantics: String,
    pub(super) quality: String,
    pub(super) availability_proven: bool,
    pub(super) total_decisions: usize,
    pub(super) exact_closed_observations: usize,
    pub(super) missing_no_completed: usize,
    pub(super) missing_no_exact: usize,
    pub(super) missing_value: usize,
    pub(super) stale: usize,
    #[serde(deserialize_with = "required_option")]
    pub(super) first_unavailable_source_ms: Option<u64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) first_unavailable_holdout_ms: Option<u64>,
    pub(super) train_fraction_bps: u16,
    pub(super) split_index: usize,
    pub(super) split_closed_ms: u64,
    pub(super) train_valid_pairs: usize,
    pub(super) holdout_decisions: usize,
    pub(super) holdout_paired_returns: usize,
    pub(super) holdout_unavailable_returns: usize,
    #[serde(deserialize_with = "required_option")]
    pub(super) mean_residual: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) rms_residual: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) max_abs_residual: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) fitted_alpha: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) fitted_beta: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) fit_issue: Option<FitIssue>,
    pub(super) fit_status: FitStatus,
    pub(super) beta_origin: String,
    pub(super) primary_return_unit: String,
    pub(super) secondary_return_unit: String,
    pub(super) residual_unit: String,
    pub(super) alpha_unit: String,
    pub(super) beta_unit: String,
    #[serde(deserialize_with = "required_null")]
    pub(super) strategy_signal: (),
    #[serde(deserialize_with = "required_null")]
    pub(super) position_model: (),
    #[serde(deserialize_with = "required_null")]
    pub(super) trade_count: (),
    #[serde(deserialize_with = "required_null")]
    pub(super) portfolio_pnl: (),
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) applicability: Option<FoldApplicability>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum ResidualSummary {
    Fixed(Box<FixedResidualSummary>),
    Train(Box<TrainResidualSummary>),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FixedResidualSample {
    pub(super) decision_closed_ms: u64,
    #[serde(deserialize_with = "required_option")]
    pub(super) primary_return: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) secondary_return: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) residual_return: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) unavailable_reason: Option<RowGap>,
    #[serde(deserialize_with = "required_option")]
    pub(super) secondary_source_gap: Option<JointGap>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TrainResidualSample {
    pub(super) source_index: usize,
    pub(super) segment: HoldoutSegment,
    pub(super) decision_closed_ms: u64,
    #[serde(deserialize_with = "required_option")]
    pub(super) primary_return: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) secondary_return: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) residual_return: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) unavailable_reason: Option<RowGap>,
    #[serde(deserialize_with = "required_option")]
    pub(super) secondary_source_gap: Option<JointGap>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ResidualRoot {
    pub(super) kind: String,
    pub(super) schema: String,
    pub(super) code_version: String,
    pub(super) quality: String,
    pub(super) data_mode: String,
    pub(super) join: String,
    pub(super) model: PairResidualModel,
    pub(super) summary: ResidualSummary,
    pub(super) source_proof: String,
    pub(super) publication_time_verified: bool,
    pub(super) semantic_reexecution_verified: bool,
    pub(super) primary: PinnedPortEvidence,
    pub(super) secondary: PinnedPortEvidence,
    pub(super) row_pages: [ArtifactId; 1],
    pub(super) total_rows: usize,
    pub(super) sample_rows: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) holdout_rows: Option<usize>,
    pub(super) sample_scope: String,
    pub(super) side_effects: String,
}
